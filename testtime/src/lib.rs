//! 時間に依存するテストの時間の倍率。
//!
//! 遅い CI のランナーでは、「8ms の計算が 30ms の待ちに間に合う」のようなテストが揺れる。
//! 環境変数 `IKARI_TEST_TIME_SCALE`（正の有限の数。既定 1）で、計算の長さ、待ち時間、
//! 上限と下限の値を同じ比率で伸ばす。不正な値（0、負、数でない、無限）は 1 として扱う。
//! 倍率が 1 のときは、渡した値をそのまま返す。
//! テストが起こす子のプロセスを、期限つきで待つ口（[`TestChild`]）と、起こすスクリプトを書く口
//! （`write_executable`。Unix だけ）も持つ。

use std::io::Read;
#[cfg(unix)]
use std::io::Write;
#[cfg(unix)]
use std::path::Path;
use std::process::{Child, ChildStdout, Command, ExitStatus, Output, Stdio};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

/// 倍率を指定する環境変数
pub const TIME_SCALE_ENV: &str = "IKARI_TEST_TIME_SCALE";

const DEFAULT_SCALE: f64 = 1.0;

fn parse_scale(raw: Option<&str>) -> f64 {
    raw.and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(DEFAULT_SCALE)
}

/// 倍率（プロセスの中で 1 回だけ読む）
pub fn scale() -> f64 {
    static SCALE: OnceLock<f64> = OnceLock::new();
    *SCALE.get_or_init(|| parse_scale(std::env::var(TIME_SCALE_ENV).ok().as_deref()))
}

fn scale_by(d: Duration, factor: f64) -> Duration {
    if factor == DEFAULT_SCALE {
        return d;
    }
    Duration::try_from_secs_f64(d.as_secs_f64() * factor).unwrap_or(Duration::MAX)
}

/// `d` に倍率を掛ける
pub fn scaled(d: Duration) -> Duration {
    scale_by(d, scale())
}

/// `n` ミリ秒に倍率を掛ける
pub fn ms(n: u64) -> Duration {
    scaled(Duration::from_millis(n))
}

/// 時間のアサーションの失敗メッセージ用。待ちの実測値、期待の範囲、倍率を 1 行にする。
/// 再発したとき、CI の log だけで「どれだけ遅れたか」が分かるようにする（判定には使わない）
pub fn report(elapsed: Duration, expected: impl std::fmt::Display) -> String {
    format!(
        "elapsed={elapsed:?} expected={expected} {TIME_SCALE_ENV}={}",
        scale()
    )
}

/// すぐあとに起動するスクリプトを `path` に書き、実行できるようにする。
///
/// このプロセスで `path` を書き込み用に開かない（別のシェルに書かせる）。開くと、その間に別のテストのスレッドが
/// 起こした子が書き込み用の fd を引き継ぎ、子が exec するまで残る。その間に `path` を起動すると、Linux では
/// 「Text file busy」（ETXTBSY）で失敗する（#886）
#[cfg(unix)]
pub fn write_executable(path: &Path, body: &str) {
    let mut writer = Command::new("/bin/sh")
        .args(["-c", r#"cat >"$1" && chmod 755 "$1""#, "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .expect("spawn the script writer");
    // 書いたら捨てて、入力の終わりを知らせる
    let mut stdin = writer.stdin.take().expect("the script writer has a stdin");
    stdin
        .write_all(body.as_bytes())
        .expect("send the script to the writer");
    drop(stdin);
    let status = writer.wait().expect("wait for the script writer");
    assert!(status.success(), "write {}: {status}", path.display());
}

/// 子の終わりを見に行く間隔
const CHILD_POLL_INTERVAL: Duration = Duration::from_millis(5);

/// テストが起こす子のプロセス。起動から `limit`（倍率を掛ける）を過ぎたら、止めてテストを失敗にする。
/// 捨てるときも止めて回収する（テストが途中で失敗しても、子を残さない）
pub struct TestChild {
    child: Child,
    started: Instant,
    limit: Duration,
}

impl TestChild {
    /// 標準出力と標準エラーをパイプにして起こす
    pub fn spawn(command: &mut Command, limit: Duration) -> TestChild {
        let child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn the test child");
        TestChild {
            child,
            started: Instant::now(),
            limit: scaled(limit),
        }
    }

    pub fn id(&self) -> u32 {
        self.child.id()
    }

    /// 標準出力を取り出す（1 回だけ）
    pub fn take_stdout(&mut self) -> ChildStdout {
        self.child.stdout.take().expect("stdout is already taken")
    }

    /// 期限までの残り
    pub fn remaining(&self) -> Duration {
        self.limit.saturating_sub(self.started.elapsed())
    }

    /// 期限まで終わりを待つ。過ぎたら panic する（子は `Drop` が止める）
    pub fn wait(&mut self) -> ExitStatus {
        loop {
            if let Some(status) = self.child.try_wait().expect("wait for the test child") {
                return status;
            }
            assert!(
                !self.remaining().is_zero(),
                "the test child did not exit in time: {}",
                report(self.started.elapsed(), format_args!("< {:?}", self.limit))
            );
            thread::sleep(CHILD_POLL_INTERVAL);
        }
    }

    /// 期限まで待って、終わり方と、まだ取り出していない出力を返す
    pub fn output(mut self) -> Output {
        // 読みながら待つ（パイプが満杯になると、子が終われない）
        let stdout = self.child.stdout.take().map(read_in_background);
        let stderr = self.child.stderr.take().map(read_in_background);
        let status = self.wait();
        let collect = |reader: Option<thread::JoinHandle<Vec<u8>>>| {
            reader.map_or_else(Vec::new, |r| r.join().expect("read the child output"))
        };
        Output {
            status,
            stdout: collect(stdout),
            stderr: collect(stderr),
        }
    }
}

impl Drop for TestChild {
    fn drop(&mut self) {
        // すでに終わっていれば、どちらも何もしない
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn read_in_background(mut from: impl Read + Send + 'static) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = from.read_to_end(&mut bytes);
        bytes
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHILD_ENV: &str = "IKARI_TESTTIME_CHILD";

    /// 子の本体（親から起動されたときだけ動く）
    #[test]
    fn child_entry() {
        match std::env::var(CHILD_ENV).as_deref() {
            Ok("print") => eprintln!("from the child"),
            Ok("hang") => loop {
                thread::sleep(Duration::from_secs(1));
            },
            _ => {}
        }
    }

    fn spawn_self(mode: &str, limit: Duration) -> TestChild {
        TestChild::spawn(
            Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "tests::child_entry", "--nocapture"])
                .env(CHILD_ENV, mode),
            limit,
        )
    }

    #[test]
    fn child_output_is_collected() {
        let output = spawn_self("print", Duration::from_secs(30)).output();
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("from the child"));
    }

    #[test]
    #[should_panic(expected = "did not exit in time")]
    fn a_hanging_child_fails_the_test_at_the_limit() {
        spawn_self("hang", Duration::from_millis(50)).output();
    }

    #[cfg(unix)]
    #[test]
    fn a_written_script_runs_at_once() {
        let path = std::env::temp_dir().join(format!("ikari-testtime-{}.sh", std::process::id()));
        write_executable(&path, "#!/bin/sh\necho \"got $1\"\n");
        let output = Command::new(&path).arg("it").output();
        let _ = std::fs::remove_file(&path);
        assert_eq!(output.unwrap().stdout, b"got it\n");
    }

    #[test]
    fn invalid_values_fall_back_to_one() {
        for raw in [
            None,
            Some(""),
            Some("abc"),
            Some("0"),
            Some("-2"),
            Some("inf"),
            Some("NaN"),
        ] {
            assert_eq!(parse_scale(raw), 1.0, "{raw:?}");
        }
        assert_eq!(parse_scale(Some(" 2.5 ")), 2.5);
    }

    #[test]
    fn report_has_elapsed_expected_and_scale() {
        let m = report(Duration::from_millis(7), "< 10ms");
        assert!(m.contains("elapsed=7ms expected=< 10ms"), "{m}");
        assert!(m.contains("IKARI_TEST_TIME_SCALE="), "{m}");
    }

    #[test]
    fn scaling_keeps_the_ratio_and_one_is_identity() {
        let d = Duration::from_millis(30);
        assert_eq!(scale_by(d, 1.0), d);
        assert_eq!(scale_by(d, 5.0), Duration::from_millis(150));
        assert_eq!(scale_by(Duration::ZERO, 5.0), Duration::ZERO);
    }
}
