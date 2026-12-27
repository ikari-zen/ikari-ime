//! 辞書の温め直し（#808）。
//!
//! 辞書の mmap のページは、メモリが足りなくなると OS に捨てられ、次の変換がディスクからの読み戻しを待つ。
//! 見回りのスレッドが 1 秒ごとに見て、入力が少し途切れている間に、別のスレッドで読み直しておく。
//! 起動時と Stack の差し替えのあとの最初の読み込みも、ここを通る（途中で止まった分は、次の途切れに引き継ぐ）。
//!
//! - 走らせない: 入力の要求の処理中、先行計算が残っている間、最後の入力から `QUIET` 未満、
//!   前に読み終えてから `INTERVAL` 未満、最後の入力から `ACTIVE_WINDOW` を過ぎたあと（使っていない間は
//!   メモリを取り戻さない）。
//! - 走っている間に入力の要求が来たら、次の塊の前で止める（次の途切れで初めからやり直す）。
//! - 文節の先読み（`lookahead`）は見ない。入力の要求から始まり、多くは `QUIET` のうちに終わるため。
//! - secure のセッションの要求では止めるが、読み直しのきっかけにはしない。secure の間は行も書かない（NFR-18）。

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
    /// 最後に入力の要求が来た、または終わった時刻（secure の要求は含めない）
    pub(crate) last: Option<Instant>,
}

/// 温め直しの状態
pub(crate) struct Rewarm {
    input: Mutex<InputState>,
    /// 今の Stack の辞書を最後に読み終えた時刻。まだなら None（間隔を待たずに読む）
    last_done: Mutex<Option<Instant>>,
    running: AtomicBool,
}

/// 処理中の入力の要求 1 件。落とすと終わる（panic でも数が残らない）
pub(crate) struct InputGuard<'a> {
    rewarm: &'a Rewarm,
    secure: bool,
}

impl Drop for InputGuard<'_> {
    fn drop(&mut self) {
        let mut input = lock_mutex(&self.rewarm.input);
        input.in_flight = input.in_flight.saturating_sub(1);
        if !self.secure {
            input.last = Some(Instant::now());
        }
    }
}

/// 読み込みのきっかけ（ログの `cause=` の語）
#[derive(Clone, Copy)]
pub(crate) enum Cause {
    /// 起動、Stack の差し替え
    Load,
    /// 入力の途切れ
    Pause,
}

impl Cause {
    fn word(self) -> &'static str {
        match self {
            Cause::Load => "load",
            Cause::Pause => "pause",
        }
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
    pub(crate) fn new() -> Rewarm {
        Rewarm {
            input: Mutex::new(InputState {
                in_flight: 0,
                seen: 0,
                last: None,
            }),
            last_done: Mutex::new(None),
            running: AtomicBool::new(false),
        }
    }

    /// 入力の要求なら、処理が終わるまで持つ印を返す
    pub(crate) fn begin_input(
        &self,
        body: &envelope::Body,
        secure: bool,
    ) -> Option<InputGuard<'_>> {
        is_input(body).then(|| {
            let mut input = lock_mutex(&self.input);
            input.in_flight += 1;
            input.seen = input.seen.wrapping_add(1);
            if !secure {
                input.last = Some(Instant::now());
            }
            InputGuard {
                rewarm: self,
                secure,
            }
        })
    }

    pub(crate) fn input(&self) -> InputState {
        *lock_mutex(&self.input)
    }

    pub(crate) fn last_done(&self) -> Option<Instant> {
        *lock_mutex(&self.last_done)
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
pub(crate) fn is_due(now: Instant, input: InputState, last_done: Option<Instant>) -> bool {
    let Some(last_input) = input.last.filter(|_| input.in_flight == 0) else {
        return false;
    };
    let idle = now.saturating_duration_since(last_input);
    (QUIET..=ACTIVE_WINDOW).contains(&idle)
        && last_done.is_none_or(|at| now.saturating_duration_since(at) >= INTERVAL)
}

impl Inner {
    /// 再変換の読みの逆引き表を作り、辞書のページを読み込んでおく（別スレッド。ADR 0006 §9.3。
    /// 表は約 100ms。ページを読まないと、最初の再変換がページフォールトで 1〜8ms かかる）。起動時と、
    /// Stack の差し替えのあとに呼ぶ。入力が来たらページの読み込みは止め、残りは入力の途切れ（`maybe_rewarm`）に任せる
    pub(crate) fn warm_dictionary(&self) {
        // 差し替えた辞書は、まだ読んでいない
        *lock_mutex(&self.rewarm.last_done) = None;
        let seen = self.rewarm.input().seen;
        let dict = Arc::clone(&self.stack().dict);
        let me = self.me.clone();
        let _ = std::thread::Builder::new()
            .name("ikari-dict-warm".to_owned())
            .spawn(move || {
                // 再変換がこの表の完成を待つことがあるので、優先度は下げない（途中でも止めない）
                let _ = catch_unwind(AssertUnwindSafe(|| dict.warm_reading_index()));
                if let Some(inner) = me.upgrade() {
                    inner.run_rewarm(seen, Cause::Load);
                }
            });
    }

    /// 時機なら、別スレッドで読み直しを始める（重ねて始めない）。見回りのスレッドから呼ぶ
    pub(crate) fn maybe_rewarm(&self, now: Instant) {
        let input = self.rewarm.input();
        if !is_due(now, input, self.rewarm.last_done())
            || self.queue.pending() > 0
            || self.rewarm.running.load(Ordering::Acquire)
        {
            return;
        }
        let me = self.me.clone();
        // 起こせなければ、次の見回りで試す
        let _ = std::thread::Builder::new()
            .name("ikari-dict-rewarm".to_owned())
            .spawn(move || {
                if let Some(inner) = me.upgrade() {
                    inner.run_rewarm(input.seen, Cause::Pause);
                }
            });
    }

    /// 裏のスレッドの本体。優先度を下げて 1 回読む。ほかで走っていれば何もしない
    fn run_rewarm(&self, seen: u64, cause: Cause) {
        if self.rewarm.running.swap(true, Ordering::AcqRel) {
            return;
        }
        let _running = Running(&self.rewarm.running);
        ThreadQos::utility().apply();
        let _ = catch_unwind(AssertUnwindSafe(|| self.rewarm_dictionary(seen, cause)));
    }

    /// 辞書のページを読み込む。`seen` のあとに入力の要求が来たら（またはエンジンが止まったら）途中で止める。
    /// 返すのは、最後まで読んだか
    pub(crate) fn rewarm_dictionary(&self, seen: u64, cause: Cause) -> bool {
        let began = Instant::now();
        let usage = Usage::now();
        let secure_at_start = self.has_active_secure_session();
        let keep_going = || {
            let input = self.rewarm.input();
            input.in_flight == 0 && input.seen == seen && !self.is_stopped()
        };
        let pages = DictPages::of(&self.stack());
        let done = pages.prefault(&keep_going);
        if done {
            let mut last_done = lock_mutex(&self.rewarm.last_done);
            // 読んでいる間に差し替わっていたら、新しい辞書はまだ読んでいない
            if Arc::ptr_eq(&pages.dict, &self.stack().dict) {
                *last_done = Some(Instant::now());
            }
        }
        if secure_at_start || self.has_active_secure_session() {
            return done;
        }
        let note = format!(
            "cause={} done={}{}",
            cause.word(),
            u8::from(done),
            usage.log_fields()
        );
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
