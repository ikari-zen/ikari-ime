//! 辞書の温め直し（#808）が走る条件と走らない条件。

use std::sync::mpsc;

use ikari_core::WordVectors;

use super::*;
use crate::rewarm::{ACTIVE_WINDOW, INTERVAL, InputState, QUIET, is_due};

const TICK: Duration = Duration::from_millis(1);
/// 裏のスレッドを待つ上限（ふつうはすぐ届く）
const LIMIT: Duration = Duration::from_secs(10);

/// 読み込みを頼まれた回の結果を送るだけのベクトル
struct Probe(Mutex<mpsc::Sender<bool>>);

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
    fn rank(&self, _: u32) -> Option<u32> {
        None
    }
    fn prefault(&self, keep_going: &dyn Fn() -> bool) -> bool {
        let done = keep_going();
        let _ = self.0.lock().unwrap().send(done);
        done
    }
}

/// 起動時の読み込み（`warm_dictionary`）が済んだエンジン
fn probed_engine() -> (Engine, mpsc::Receiver<bool>) {
    let (tx, rx) = mpsc::channel();
    let mut stack = mock_stack(&MockLm::new(Duration::ZERO), None);
    stack.vectors = Some(Arc::new(Probe(Mutex::new(tx))));
    let e = Engine::from_parts(EngineParts {
        stack,
        rebuild: None,
        data_dir: None,
        lm_requested: true,
        lm_budget: test_budget(),
        convert_wait: test_wait(),
        lock: None,
    });
    assert_eq!(rx.recv_timeout(LIMIT), Ok(true), "warmed at start");
    (e, rx)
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
    let due = |after: Duration| is_due(last + after, idle_since(last), start);
    assert!(!due(QUIET - TICK), "still typing");
    assert!(due(QUIET));
    assert!(due(ACTIVE_WINDOW));
    assert!(!due(ACTIVE_WINDOW + TICK), "not in use");
}

#[test]
fn it_waits_for_the_interval_since_the_last_pass() {
    let start = Instant::now();
    assert!(!is_due(start + INTERVAL - TICK, idle_since(start), start));
    assert!(is_due(start + INTERVAL, idle_since(start), start));
}

#[test]
fn it_is_not_due_before_any_input_or_during_a_request() {
    let start = Instant::now();
    let now = start + INTERVAL;
    let none = InputState {
        in_flight: 0,
        seen: 0,
        last: None,
    };
    assert!(!is_due(now, none, start));
    let busy = InputState {
        in_flight: 1,
        ..idle_since(start)
    };
    assert!(!is_due(now, busy, start));
}

#[test]
fn a_pause_after_a_convert_reads_the_dictionary_again() {
    let (e, rx) = probed_engine();
    begin(&e, 1, false);
    send(&e, convert_body(1));
    e.inner.maybe_rewarm(Instant::now() + INTERVAL);
    assert_eq!(rx.recv_timeout(LIMIT), Ok(true));
}

#[test]
fn it_does_not_start_while_a_convert_is_running() {
    let (e, rx) = probed_engine();
    let running = e.inner.rewarm.begin_input(&convert_body(1));
    assert!(running.is_some());
    e.inner.maybe_rewarm(Instant::now() + INTERVAL);
    assert!(!e.inner.rewarm.is_running());
    assert!(rx.try_recv().is_err());
}

#[test]
fn a_convert_stops_a_pass_that_is_running() {
    let (e, rx) = probed_engine();
    let seen = e.inner.rewarm.input().seen;
    assert!(e.inner.rewarm_dictionary(seen));
    assert_eq!(rx.recv_timeout(LIMIT), Ok(true));

    let running = e.inner.rewarm.begin_input(&convert_body(1));
    assert!(!e.inner.rewarm_dictionary(seen), "during the request");
    drop(running);
    assert!(!e.inner.rewarm_dictionary(seen), "a request came and went");
    assert_eq!(e.inner.rewarm.input().in_flight, 0);
}

#[test]
fn only_input_requests_count() {
    let (e, _rx) = probed_engine();
    send(&e, envelope::Body::Hello(pb::Hello::default()));
    assert!(e.inner.rewarm.input().last.is_none());
    begin(&e, 1, false);
    assert!(e.inner.rewarm.input().last.is_some());
}
