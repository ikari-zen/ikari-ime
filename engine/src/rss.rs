//! 常駐エンジンの RSS（ADR 0034 §3.4）と、処理の間に使った CPU 時間・ページフォルト（#776）。
//!
//! 以前は外部コマンド `ps` を起動していたが、App Sandbox のエンジンでは `ps` を起動できず、実機の
//! `stat` 行に `rss_kb` が一度も出なかった（#238）。Mach の `task_info` は自プロセスの情報なので
//! Sandbox のなかでも取れる。この crate の unsafe はここと `thread_qos`（スレッドの優先度の宣言）だけ。

/// 自プロセスの RSS（KB）。取れなければ None。見回りのスレッドからだけ呼ぶ
#[cfg(target_os = "macos")]
pub(crate) fn rss_kb() -> Option<u64> {
    use std::mem::MaybeUninit;

    let mut info = MaybeUninit::<libc::mach_task_basic_info>::zeroed();
    let mut count = libc::MACH_TASK_BASIC_INFO_COUNT;
    // SAFETY: `info` は `mach_task_basic_info` 1 つ分の書き込み先で、`count` はその語数。
    // `task_info` は自タスクの情報を `count` 語まで書き、成功（KERN_SUCCESS）のときだけ `info` を読む
    // `mach_task_self` は libc で deprecated（mach2 を勧める）だが、依存を足さずここで足りる
    #[allow(deprecated)]
    let kr = unsafe {
        libc::task_info(
            libc::mach_task_self(),
            libc::MACH_TASK_BASIC_INFO,
            info.as_mut_ptr().cast(),
            &mut count,
        )
    };
    if kr != libc::KERN_SUCCESS {
        return None;
    }
    // SAFETY: 上で成功を確かめた
    let resident = unsafe { info.assume_init() }.resident_size;
    Some(resident / 1024)
}

/// macOS 以外では取らない（`rss_kb` を省く）
#[cfg(not(target_os = "macos"))]
pub(crate) fn rss_kb() -> Option<u64> {
    None
}

/// ある時点までに使った量。取れない OS（Windows）では None で、ログの欄を省く
pub(crate) struct Usage {
    cpu_us: Option<u64>,
    /// 代わりに動いたほかのスレッドの CPU 時間（`add_cpu`）
    helper_cpu_us: u64,
    faults: Option<PageFaults>,
}

/// プロセス全体のページフォルトの累計。スレッド別の口（`RUSAGE_THREAD`）は macOS にない
#[derive(Clone, Copy)]
struct PageFaults {
    /// 読み書きなしで済んだもの
    minor: u64,
    /// ディスクから読んだもの
    major: u64,
}

impl Usage {
    /// 今の値。`log_fields` は同じスレッドで呼ぶ（CPU 時間は呼んだスレッドのもの）
    pub(crate) fn now() -> Usage {
        Usage {
            cpu_us: thread_cpu_us(),
            helper_cpu_us: 0,
            faults: page_faults(),
        }
    }

    /// `now` から今までに、呼んだスレッドが使った CPU 時間（`now` と同じスレッドで呼ぶ）
    pub(crate) fn cpu_us(&self) -> Option<u64> {
        Some(thread_cpu_us()?.saturating_sub(self.cpu_us?))
    }

    /// この処理のためにほかのスレッドが使った CPU 時間を足す
    pub(crate) fn add_cpu(&mut self, us: u64) {
        self.helper_cpu_us = self.helper_cpu_us.saturating_add(us);
    }

    /// `now` からの差分のログの欄（` cpu_us=N minflt=N majflt=N`。先頭に空白。数だけ）
    pub(crate) fn log_fields(&self) -> String {
        let mut out = String::new();
        if let Some(us) = self.cpu_us() {
            out.push_str(&format!(" cpu_us={}", us + self.helper_cpu_us));
        }
        if let (Some(from), Some(to)) = (self.faults, page_faults()) {
            out.push_str(&format!(
                " minflt={} majflt={}",
                to.minor.saturating_sub(from.minor),
                to.major.saturating_sub(from.major)
            ));
        }
        out
    }
}

/// 呼んだスレッドが使った CPU 時間（マイクロ秒）
#[cfg(unix)]
fn thread_cpu_us() -> Option<u64> {
    use std::mem::MaybeUninit;

    let mut time = MaybeUninit::<libc::timespec>::zeroed();
    // SAFETY: `time` は `timespec` 1 つ分の書き込み先。成功（0）のときだけ読む
    let time = unsafe {
        if libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, time.as_mut_ptr()) != 0 {
            return None;
        }
        time.assume_init()
    };
    let secs = u64::try_from(time.tv_sec).ok()?;
    let nanos = u64::try_from(time.tv_nsec).ok()?;
    Some(secs * 1_000_000 + nanos / 1_000)
}

#[cfg(unix)]
fn page_faults() -> Option<PageFaults> {
    use std::mem::MaybeUninit;

    let mut usage = MaybeUninit::<libc::rusage>::zeroed();
    // SAFETY: `usage` は `rusage` 1 つ分の書き込み先。成功（0）のときだけ読む
    let usage = unsafe {
        if libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) != 0 {
            return None;
        }
        usage.assume_init()
    };
    Some(PageFaults {
        minor: u64::try_from(usage.ru_minflt).ok()?,
        major: u64::try_from(usage.ru_majflt).ok()?,
    })
}

#[cfg(not(unix))]
fn thread_cpu_us() -> Option<u64> {
    None
}

#[cfg(not(unix))]
fn page_faults() -> Option<PageFaults> {
    None
}

#[cfg(all(test, unix))]
mod usage_tests {
    use super::Usage;

    #[test]
    fn log_fields_are_numbers_in_a_fixed_order() {
        let fields = Usage::now().log_fields();
        let keys: Vec<&str> = fields
            .split_whitespace()
            .map(|token| {
                let (key, value) = token.split_once('=').expect("key=value");
                assert!(value.parse::<u64>().is_ok(), "{token}");
                key
            })
            .collect();
        assert_eq!(keys, ["cpu_us", "minflt", "majflt"]);
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::rss_kb;

    #[test]
    fn rss_is_positive_on_macos() {
        let kb = rss_kb().expect("task_info は自プロセスで成功する");
        assert!(kb > 0);
    }
}
