//! 裏のスレッド（先行計算、見回り、学習の保存）の本体と停止。

use ikari_stack::{LmDevice, lm_cancel, lm_trace};

use super::*;
use crate::convert::device_word;
use crate::rss::Usage;

/// 保存のスレッドの仕事
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SaveWork {
    /// すぐ保存する（`EndSession`）
    Requested,
    /// 保存の間隔が過ぎていれば保存する（見回り）
    Due,
}

impl Inner {
    pub(crate) fn stop(&self) {
        lock_mutex(&self.janitor.0).stopped = true;
        self.janitor.1.notify_all();
        self.queue.close();
        self.lookahead.close();
    }

    /// `stop` のあとか（`Engine` が落ちた。ADR 0064 §4 の `Connection` との順序）
    pub(crate) fn is_stopped(&self) -> bool {
        lock_mutex(&self.janitor.0).stopped
    }

    pub(crate) fn prefetch_loop(&self) {
        while let Some(job) = self.queue.next() {
            let entry = Arc::clone(&job.entry);
            let ran = catch_unwind(AssertUnwindSafe(|| self.run_job(job)));
            self.queue.finish();
            if ran.is_err() {
                entry.abandon();
            }
        }
    }

    /// 先行計算 1 件。`convert_until` と最初のページを、変換の上限の締め切りまで LM を待って作る。
    /// 取り消しの印（ADR 0074 §6）は、このスレッドの範囲として LM に渡し、段の間でも見る。立っていれば
    /// `entry` を捨てて戻る（待っている Convert は LM なしでその場で変換する）。
    /// 2 文節以上なら、読み全体の 1 ページ目で Ready にしてから、文節 0 の 1 ページ目を文節の先読みに任せる
    /// （#753。Space の待ちが文節 0 の LM まで待たない。間に合わなければ Convert が文節 0 を LM なしで作る）
    pub(crate) fn run_job(&self, job: Job) {
        let Job {
            entry,
            context,
            cancel,
            submitted,
            ..
        } = job;
        if !entry.is_computing() {
            return;
        }
        // 置いてから始めるまで（前の計算の終わりと、スレッドが動き出すのを待った時間）
        let queued_us = micros_u64(submitted);
        let started = Instant::now();
        let usage = Usage::now();
        let stack = self.stack();
        lm_trace::begin();
        let _cancel_scope = lm_cancel::scope(cancel.clone());
        let deadline = started + self.lm_budget.max;
        let built = (|| {
            let mut conv =
                stack
                    .converter
                    .convert_until(&entry.key.reading, &context, Some(deadline));
            if cancel.is_cancelled() {
                return None;
            }
            let _ = conv.page_until(0, Some(deadline));
            if cancel.is_cancelled() {
                return None;
            }
            Some(SegEntry::new(self.seam(&stack).segment(conv)))
        })();
        let trace = lm_trace::take();
        let applied = trace.applied();
        let calls = trace.calls;
        let micros = micros_u64(started);
        let load = format!("queued_us={queued_us}{}", usage.log_fields());
        let Some(seg) = built else {
            entry.abandon();
            // 固定の語と数だけ（NFR-19）
            let note = format!(
                "cancelled=1 lm_calls={calls} lm_cancel={} {load}",
                trace.cancelled
            );
            self.log.record_note(
                "prefetch_done",
                micros,
                self.lm_state_name(),
                None,
                Some(&note),
            );
            return;
        };
        let segments = seg.layout().spans.len();
        let rev = seg.layout().rev;
        let shared = Arc::new(Mutex::new(seg));
        entry.set_ready(Arc::clone(&shared), applied, trace);
        // 2 文節以上なら、文節 0 の 1 ページ目を裏で LM つきで作る（ADR 0006 §3.4、§5.3。#753）
        if segments >= 2 && !cancel.is_cancelled() {
            self.lookahead.submit(LookJob::first_segment(
                entry.key.session,
                shared,
                MAX_PAGE_SIZE as usize,
                rev,
                cancel,
            ));
        }
        // 固定の語と数だけ（読み・候補は書かない。NFR-19）
        let device = match trace.device {
            LmDevice::Unknown => self.lm_device(),
            d => d,
        };
        let note = format!(
            "lm_applied={} lm_calls={calls} lm_us={} lm_infer_us={} lm_deadline_us={} lm_dev={} lm_to={} lm_cancel={} segments={segments} {load}",
            u8::from(applied),
            trace.wait_micros,
            trace.infer_micros,
            self.lm_budget.max.as_micros(),
            device_word(device),
            trace.timeouts,
            trace.cancelled
        );
        self.log.record_note(
            "prefetch_done",
            micros,
            self.lm_state_name(),
            None,
            Some(&note),
        );
    }

    /// 見回りのスレッド。`JANITOR_TICK` ごとに `tick`。学習の保存は待たない（`saver_loop` がする）
    pub(crate) fn janitor_loop(&self) {
        while self.wait_for_next_tick(Instant::now() + JANITOR_TICK) {
            self.tick();
        }
    }

    /// `until` まで待つ。止まるときは false
    fn wait_for_next_tick(&self, until: Instant) -> bool {
        let (signal, wake) = &self.janitor;
        let mut signal = lock_mutex(signal);
        loop {
            if signal.stopped {
                return false;
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return true;
            }
            signal = wake
                .wait_timeout(signal, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// 学習の保存のスレッド。頼まれるたびに 1 つずつ保存する。保存中に来た依頼は、終わってから見る。
    /// 優先度は下げない: 保存が長引くと、落ちたときに失う学習が増え、`save_io` や学習の行の錠を待つ要求も遅れる
    pub(crate) fn saver_loop(&self) {
        while let Some(work) = self.wait_for_save_work() {
            self.run_save_work(work);
        }
    }

    /// 間隔による依頼は、書く前に確かめ直す（保存が長引いた間に来た分で、続けて書かない）
    pub(crate) fn run_save_work(&self, work: SaveWork) {
        if work == SaveWork::Requested || self.save_is_due() {
            self.save_now();
        }
    }

    /// 保存の依頼まで待つ。止まるときは None（残りの保存は `Drop` がする）
    fn wait_for_save_work(&self) -> Option<SaveWork> {
        let (signal, wake) = &self.janitor;
        let mut signal = lock_mutex(signal);
        loop {
            if signal.stopped {
                return None;
            }
            let requested = std::mem::take(&mut signal.save_requested);
            let due = std::mem::take(&mut signal.save_due);
            if requested {
                return Some(SaveWork::Requested);
            }
            if due {
                return Some(SaveWork::Due);
            }
            signal = wake.wait(signal).unwrap_or_else(|e| e.into_inner());
        }
    }

    pub(crate) fn tick(&self) {
        self.refresh_data();
        let now = Instant::now();
        self.tick_diag(now);
        lock_mutex(&self.cache).expire(now);
        lock_mutex(&self.conversions).expire(now);
        self.expire_context(now);
        if self.save_is_due() {
            lock_mutex(&self.janitor.0).save_due = true;
            self.janitor.1.notify_all();
        }
        self.maybe_rewarm(Instant::now());
    }
}
