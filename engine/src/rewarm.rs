//! 辞書の温め直し（#808）。
//!
//! 辞書の mmap のページは、メモリが足りなくなると OS に捨てられ、次の変換がディスクからの読み戻しを待つ。
//! 見回りのスレッドが 1 秒ごとに見て、入力が少し途切れている間に、別のスレッドで読み直しておく。
//! 載っているページに触れるだけなら 1 ms もかからないので、費用が出るのは捨てられていたときだけ。
//!
//! - 走らせない: 入力の要求の処理中、先行計算が残っている間、最後の入力から `QUIET` 未満、
//!   前に読み終えてから `INTERVAL` 未満、最後の入力から `ACTIVE_WINDOW` を過ぎたあと（使っていない間は
//!   メモリを取り戻さない）。
//! - 走っている間に入力の要求が来たら、次の塊の前で止める（次の途切れで初めからやり直す。載っている分はすぐ済む）。

use ikari_core::{Dictionary, Grammar, WordVectors};

use super::*;
use crate::rss::Usage;
use crate::thread_qos::ThreadQos;

/// 入力がこれだけ途切れたら読み直してよい。暫定（計測で決める。`docs/unmeasured-values.md`）
pub(crate) const QUIET: Duration = Duration::from_millis(500);
/// 読み終えてから、次に読み直すまでの間隔。暫定（同上）
pub(crate) const INTERVAL: Duration = Duration::from_secs(30);
/// 最後の入力からこれを過ぎたら、次の入力まで読み直さない。暫定（同上）
pub(crate) const ACTIVE_WINDOW: Duration = Duration::from_secs(600);
/// 読み直しの行（所要、`done=0|1`、使った量。固定の語と数だけ）
const KIND_DICT_REWARM: &str = "dict_rewarm";

#[derive(Clone, Copy)]
pub(crate) struct InputState {
    /// 処理中の入力の要求の数
    pub(crate) in_flight: usize,
    /// 今までに受けた入力の要求の数（走っている間に新しく来たかを見る）
    pub(crate) seen: u64,
    /// 最後に入力の要求が来た、または終わった時刻
    pub(crate) last: Option<Instant>,
}

/// 温め直しの状態
pub(crate) struct Rewarm {
    input: Mutex<InputState>,
    /// 最後に読み終えた時刻（起動時は、エンジンを作った時刻）
    last_done: Mutex<Instant>,
    running: AtomicBool,
}

/// 処理中の入力の要求 1 件。落とすと終わる（panic でも数が残らない）
pub(crate) struct InputGuard<'a>(&'a Rewarm);

impl Drop for InputGuard<'_> {
    fn drop(&mut self) {
        let mut input = lock_mutex(&self.0.input);
        input.in_flight = input.in_flight.saturating_sub(1);
        input.last = Some(Instant::now());
    }
}

/// 走っている印。落とすと消える
struct Running<'a>(&'a AtomicBool);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl Rewarm {
    pub(crate) fn new(now: Instant) -> Rewarm {
        Rewarm {
            input: Mutex::new(InputState {
                in_flight: 0,
                seen: 0,
                last: None,
            }),
            last_done: Mutex::new(now),
            running: AtomicBool::new(false),
        }
    }

    /// 入力の要求なら、処理が終わるまで持つ印を返す
    pub(crate) fn begin_input(&self, body: &envelope::Body) -> Option<InputGuard<'_>> {
        is_input(body).then(|| {
            let mut input = lock_mutex(&self.input);
            input.in_flight += 1;
            input.seen = input.seen.wrapping_add(1);
            input.last = Some(Instant::now());
            InputGuard(self)
        })
    }

    pub(crate) fn input(&self) -> InputState {
        *lock_mutex(&self.input)
    }

    #[cfg(test)]
    pub(crate) fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }
}

/// 利用者の入力で来る要求か（管理、診断、挨拶は含めない）
fn is_input(body: &envelope::Body) -> bool {
    matches!(
        body,
        envelope::Body::BeginSession(_)
            | envelope::Body::Prefetch(_)
            | envelope::Body::Convert(_)
            | envelope::Body::Page(_)
            | envelope::Body::Commit(_)
            | envelope::Body::CommitText(_)
            | envelope::Body::Cancel(_)
            | envelope::Body::SegmentPage(_)
            | envelope::Body::ResizeSegment(_)
            | envelope::Body::RemoveSegments(_)
            | envelope::Body::CommitSegments(_)
            | envelope::Body::Reconvert(_)
    )
}

/// 今、読み直しを始めてよいか（時刻だけの判断）
pub(crate) fn is_due(now: Instant, input: InputState, last_done: Instant) -> bool {
    let Some(last_input) = input.last.filter(|_| input.in_flight == 0) else {
        return false;
    };
    let idle = now.saturating_duration_since(last_input);
    (QUIET..=ACTIVE_WINDOW).contains(&idle) && now.saturating_duration_since(last_done) >= INTERVAL
}

impl Inner {
    /// 時機なら、別スレッドで読み直しを始める（重ねて始めない）。見回りのスレッドから呼ぶ
    pub(crate) fn maybe_rewarm(&self, now: Instant) {
        let input = self.rewarm.input();
        let last_done = *lock_mutex(&self.rewarm.last_done);
        if !is_due(now, input, last_done) || self.queue.pending() > 0 {
            return;
        }
        if self.rewarm.running.swap(true, Ordering::AcqRel) {
            return;
        }
        let me = self.me.clone();
        let started = std::thread::Builder::new()
            .name("ikari-dict-rewarm".to_owned())
            .spawn(move || {
                if let Some(inner) = me.upgrade() {
                    let _running = Running(&inner.rewarm.running);
                    ThreadQos::utility().apply();
                    let _ = catch_unwind(AssertUnwindSafe(|| inner.rewarm_dictionary(input.seen)));
                }
            });
        if started.is_err() {
            self.rewarm.running.store(false, Ordering::Release);
        }
    }

    /// 辞書のページを読み直す。`seen` のあとに入力の要求が来たら（またはエンジンが止まったら）途中で止める。
    /// 返すのは、最後まで読んだか
    pub(crate) fn rewarm_dictionary(&self, seen: u64) -> bool {
        let began = Instant::now();
        let usage = Usage::now();
        let keep_going = || {
            let input = self.rewarm.input();
            input.in_flight == 0 && input.seen == seen && !self.is_stopped()
        };
        let done = DictPages::of(&self.stack()).prefault(&keep_going);
        if done {
            *lock_mutex(&self.rewarm.last_done) = Instant::now();
        }
        let note = format!("done={}{}", u8::from(done), usage.log_fields());
        self.log.record_note(
            KIND_DICT_REWARM,
            micros_u64(began),
            self.lm_state_name(),
            None,
            Some(&note),
        );
        done
    }
}

/// 変換が読む mmap を持つもの（system.dict、grammar.bin、vectors.bin）。
/// `Stack` ごと持つと、差し替えや終了のときに LM まで生かし続けるので、要るものだけを持つ
pub(crate) struct DictPages {
    dict: Arc<dyn Dictionary>,
    grammar: Arc<dyn Grammar>,
    vectors: Option<Arc<dyn WordVectors>>,
}

impl DictPages {
    pub(crate) fn of(stack: &Stack) -> DictPages {
        DictPages {
            dict: Arc::clone(&stack.dict),
            grammar: Arc::clone(&stack.grammar),
            vectors: stack.vectors.clone(),
        }
    }

    /// ページを読み込む。`keep_going` が false を返したら途中で止める。返すのは、最後まで読んだか
    pub(crate) fn prefault(&self, keep_going: &dyn Fn() -> bool) -> bool {
        self.dict.prefault(keep_going)
            && self.grammar.prefault(keep_going)
            && self.vectors.as_ref().is_none_or(|v| v.prefault(keep_going))
    }
}
