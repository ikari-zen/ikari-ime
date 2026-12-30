//! 辞書の温め直し（#808）が走る条件と走らない条件。

use std::sync::mpsc;

use ikari_core::WordVectors;

use super::*;
use crate::rewarm::{ACTIVE_WINDOW, Cause, INTERVAL, InputState, QUIET, is_due};

const TICK: Duration = Duration::from_millis(1);

/// 裏のスレッドを待つ上限（ふつうはすぐ届く）
fn limit() -> Duration {
    ikari_testtime::scaled(Duration::from_secs(10))
}

#[derive(Debug, PartialEq)]
enum Pass {
    Started,
    /// 最後まで読んだか
    Ended(bool),
}

/// 読み込みの始めと終わりを送るベクトル。`hold` の間は、止められるまで読み込みを終えない
struct Probe {
    events: Mutex<mpsc::Sender<Pass>>,
    hold: Arc<AtomicBool>,
}

impl WordVectors for Probe {
    fn dims(&self) -> usize {
        0
    }
    fn vector(&self, _: u32) -> Option<&[i8]> {
        None
    }
    fn nearest_cluster(&self, _: &[f32]) -> Option<u16> {
        None
    }
    fn cluster_fingerprint(&self, _: u16) -> Option<u64> {
        None
    }
    fn rank(&self, _: u32) -> Option<u32> {
        None
    }
    fn prefault(&self, keep_going: &dyn Fn() -> bool) -> bool {
        let events = self.events.lock().unwrap();
        let _ = events.send(Pass::Started);
        let began = Instant::now();
        while self.hold.load(Ordering::Acquire) && keep_going() && began.elapsed() < limit() {
            std::thread::sleep(TICK);
        }
        let done = keep_going();
        let _ = events.send(Pass::Ended(done));
        done
    }
}

struct Probed {
    engine: Engine,
    mock: Arc<MockLm>,
    events: mpsc::Receiver<Pass>,
    hold: Arc<AtomicBool>,
}

impl Probed {
    fn open(hold: bool, data_dir: Option<PathBuf>) -> Probed {
        let (tx, events) = mpsc::channel();
        let hold = Arc::new(AtomicBool::new(hold));
        let mock = MockLm::new(Duration::ZERO);
        let mut stack = mock_stack(&mock, None);
        stack.vectors = Some(Arc::new(Probe {
            events: Mutex::new(tx),
            hold: Arc::clone(&hold),
        }));
        let engine = Engine::from_parts(EngineParts {
            stack,
            rebuild: None,
            data_dir,
            lm_requested: true,
            lm_budget: test_budget(),
            convert_wait: test_wait(),
            lock: None,
        });
        Probed {
            engine,
            mock,
            events,
            hold,
        }
    }

    /// 起動時の読み込みが済んだエンジン
    fn warmed() -> Probed {
        let p = Probed::open(false, None);
        p.expect_pass(true);
        p.wait_idle();
        assert!(p.engine.inner.rewarm.last_done().is_some());
        p
    }

    fn next(&self) -> Pass {
        self.events.recv_timeout(limit()).expect("a pass")
    }

    fn expect_pass(&self, done: bool) {
        assert_eq!(self.next(), Pass::Started);
        assert_eq!(self.next(), Pass::Ended(done));
    }

    fn wait_idle(&self) {
        let began = Instant::now();
        while self.engine.inner.rewarm.is_running() {
            assert!(began.elapsed() < limit(), "the pass did not end");
            std::thread::sleep(TICK);
        }
    }

    fn set_hold(&self, hold: bool) {
        self.hold.store(hold, Ordering::Release);
    }

    /// 入力のあと、間隔が過ぎた時刻の見回り
    fn tick_after_interval(&self) {
        self.engine.inner.maybe_rewarm(Instant::now() + INTERVAL);
    }
}

fn convert_body(session: u64) -> envelope::Body {
    envelope::Body::Convert(pb::Convert {
        session_id: session,
        reading: READING.into(),
        ..pb::Convert::default()
    })
}

fn idle_since(last: Instant) -> InputState {
    InputState {
        in_flight: 0,
        seen: 1,
        last: Some(last),
    }
}

#[test]
fn it_is_due_only_in_a_pause_after_recent_input() {
    let start = Instant::now();
    let last = start + INTERVAL;
    let due = |after: Duration| is_due(last + after, idle_since(last), Some(start));
    assert!(!due(QUIET - TICK), "still typing");
    assert!(due(QUIET));
    assert!(due(ACTIVE_WINDOW));
    assert!(!due(ACTIVE_WINDOW + TICK), "not in use");
}

#[test]
fn it_waits_for_the_interval_since_the_last_pass() {
    let start = Instant::now();
    let done = Some(start);
    assert!(!is_due(start + INTERVAL - TICK, idle_since(start), done));
    assert!(is_due(start + INTERVAL, idle_since(start), done));
    // まだ読み終えていなければ、途切れだけを待つ
    assert!(is_due(start + QUIET, idle_since(start), None));
}

#[test]
fn it_is_not_due_before_any_input_or_during_a_request() {
    let now = Instant::now();
    let none = InputState {
        in_flight: 0,
        seen: 0,
        last: None,
    };
    assert!(!is_due(now + INTERVAL, none, None));
    let busy = InputState {
        in_flight: 1,
        ..idle_since(now)
    };
    assert!(!is_due(now + INTERVAL, busy, None));
}

#[test]
fn a_pause_after_a_convert_reads_the_dictionary_again() {
    let p = Probed::warmed();
    begin(&p.engine, 1, false);
    send(&p.engine, convert_body(1));
    p.tick_after_interval();
    p.expect_pass(true);
}

#[test]
fn it_does_not_start_while_a_prefetch_is_pending() {
    let p = Probed::warmed();
    begin(&p.engine, 1, false);
    p.mock.hold_while(|| {
        prefetch(&p.engine, 1, READING, 1);
        p.tick_after_interval();
        // 始めていれば、ここで届く
        let early = p.events.recv_timeout(ikari_testtime::ms(100));
        assert!(early.is_err(), "{early:?}");
    });
}

#[test]
fn it_does_not_start_twice() {
    let p = Probed::warmed();
    begin(&p.engine, 1, false);
    p.set_hold(true);
    p.tick_after_interval();
    assert_eq!(p.next(), Pass::Started);
    p.tick_after_interval();
    // 走っている間の起動・差し替えの読み込みも、重ならない
    p.engine.inner.warm_dictionary();
    let second = p.events.recv_timeout(ikari_testtime::ms(100));
    assert!(second.is_err(), "{second:?}");
}

#[test]
fn a_convert_stops_a_running_pass_and_it_is_not_counted_as_done() {
    let p = Probed::warmed();
    begin(&p.engine, 1, false);
    let before = p.engine.inner.rewarm.last_done();
    p.set_hold(true);
    p.tick_after_interval();
    assert_eq!(p.next(), Pass::Started);
    send(&p.engine, convert_body(1));
    assert_eq!(p.next(), Pass::Ended(false));
    p.wait_idle();
    assert_eq!(p.engine.inner.rewarm.last_done(), before);
}

#[test]
fn stopping_the_engine_stops_a_running_pass() {
    let p = Probed::warmed();
    begin(&p.engine, 1, false);
    p.set_hold(true);
    p.tick_after_interval();
    assert_eq!(p.next(), Pass::Started);
    p.engine.inner.stop();
    assert_eq!(p.next(), Pass::Ended(false));
}

/// 起動時の読み込みは入力で止まり、残りは 30 秒を待たずに次の途切れで読む
#[test]
fn a_stopped_first_load_is_handed_to_the_next_pause() {
    let p = Probed::open(true, None);
    assert_eq!(p.next(), Pass::Started);
    begin(&p.engine, 1, false);
    assert_eq!(p.next(), Pass::Ended(false));
    p.wait_idle();
    assert_eq!(p.engine.inner.rewarm.last_done(), None);
    p.set_hold(false);
    p.engine.inner.maybe_rewarm(Instant::now() + QUIET);
    p.expect_pass(true);
}

#[test]
fn only_input_requests_count() {
    let p = Probed::warmed();
    let input = || p.engine.inner.rewarm.input();
    send(&p.engine, envelope::Body::Hello(pb::Hello::default()));
    assert!(input().last.is_none());
    begin(&p.engine, 1, false);
    assert!(input().last.is_some());
    assert_eq!(input().in_flight, 0);
}

/// secure の要求は、走っている読み込みを止めるが、きっかけにはならない
#[test]
fn secure_requests_stop_a_pass_but_do_not_cause_one() {
    let p = Probed::open(true, None);
    assert_eq!(p.next(), Pass::Started);
    begin(&p.engine, 1, true);
    assert_eq!(p.next(), Pass::Ended(false));
    send(&p.engine, convert_body(1));
    let input = p.engine.inner.rewarm.input();
    assert!(input.last.is_none());
    assert_eq!((input.in_flight, input.seen), (0, 2));
}

#[test]
fn no_line_is_written_while_a_secure_session_is_active() {
    let dir = temp_dir("rewarm-secure");
    let p = Probed::open(false, Some(dir.clone()));
    p.expect_pass(true);
    p.wait_idle();
    let pass = || {
        let seen = p.engine.inner.rewarm.input().seen;
        assert!(p.engine.inner.rewarm_dictionary(seen, Cause::Pause));
    };
    begin(&p.engine, 1, true);
    pass();
    send(
        &p.engine,
        envelope::Body::EndSession(pb::EndSession { session_id: 1 }),
    );
    let Probed { engine, .. } = p;
    drop(engine);
    let read = || std::fs::read_to_string(dir.join("logs").join("engine.log")).unwrap();
    let log = read();
    assert!(log.contains(" dict_rewarm "), "the first load: {log}");
    assert!(!log.contains("cause=pause"), "{log}");

    // 対照: secure でなければ書く
    let p = Probed::open(false, Some(dir.clone()));
    p.expect_pass(true);
    p.wait_idle();
    begin(&p.engine, 1, false);
    let seen = p.engine.inner.rewarm.input().seen;
    assert!(p.engine.inner.rewarm_dictionary(seen, Cause::Pause));
    let Probed { engine, .. } = p;
    drop(engine);
    let log = read();
    assert!(log.contains("cause=pause done=1"), "{log}");
    let _ = std::fs::remove_dir_all(dir);
}
