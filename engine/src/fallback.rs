//! LM を待たないその場の変換と、計算中の先行計算との競走（#808）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::sync_channel;

use ikari_core::Context;

use super::*;
use crate::cache::ReadyPrefetch;
use crate::rss::Usage;
use crate::thread_qos::ThreadQos;

/// その場の変換の入力。先行計算の結果がないときに使う
pub(crate) struct FallbackJob {
    pub stack: Arc<Stack>,
    pub seam: Arc<dyn SegmentSeam>,
    pub reading: String,
    pub context: Context,
}

/// その場の変換の結果
pub(crate) struct Fallback {
    pub entry: SegEntry,
    pub took: Duration,
    /// 別のスレッドで作ったときの、そのスレッドの CPU 時間（呼んだスレッドの分には入らない）
    pub helper_cpu_us: Option<u64>,
}

impl FallbackJob {
    /// LM を使わずに変換する（遅れて届いていた LM の結果があれば使う）
    pub(crate) fn run(&self) -> Fallback {
        let started = Instant::now();
        let conv =
            self.stack
                .converter
                .convert_until(&self.reading, &self.context, Some(Instant::now()));
        Fallback {
            entry: SegEntry::new(self.seam.segment(conv)),
            took: started.elapsed(),
            helper_cpu_us: None,
        }
    }
}

/// 計算中の先行計算 `prefetch` を `until` まで待ちながら、その場の変換を別のスレッドで進める。
/// 先行計算が先に届けば `Ok`（その場の変換は捨てる）。`until` を過ぎ、その場の変換ができていれば `Err`。
/// その場の変換が先に終わっても `until` までは待つ（LM が付くかどうかを、待ちの長さだけで決める）
pub(crate) fn race(
    prefetch: &Arc<CacheEntry>,
    job: FallbackJob,
    until: Instant,
) -> Result<ReadyPrefetch, Fallback> {
    let job = Arc::new(job);
    let done = Arc::new(AtomicBool::new(false));
    let (tx, rx) = sync_channel(1);
    let helper = {
        let (job, done, prefetch) = (Arc::clone(&job), Arc::clone(&done), Arc::clone(prefetch));
        let qos = ThreadQos::current();
        std::thread::Builder::new()
            .name("ikari-fallback".to_owned())
            .spawn(move || {
                qos.apply();
                let usage = Usage::now();
                // panic しても `done` を立てて、待っている側を起こす
                if let Ok(mut made) = catch_unwind(AssertUnwindSafe(|| job.run())) {
                    made.helper_cpu_us = usage.cpu_us();
                    let _ = tx.send(made);
                }
                done.store(true, Ordering::Release);
                prefetch.wake();
            })
    };
    if helper.is_err() {
        // スレッドを作れない。待ってから、このスレッドで変換する
        return prefetch.wait_ready(until).ok_or_else(|| job.run());
    }
    if let Some(ready) = prefetch.wait_ready_unless(until, || done.load(Ordering::Acquire)) {
        return Ok(ready);
    }
    // 先行計算が捨てられたときは、まだ終わっていないことがある。panic したなら、このスレッドでやり直す
    Err(rx.recv().unwrap_or_else(|_| job.run()))
}
