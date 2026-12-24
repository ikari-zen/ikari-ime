//! 先行計算が文節 0 まで作ること、`Convert` のあとの文節の先読み（ADR 0006 §3.4、§5.3）。

use super::resize::resize_body;
use super::segment_page::{choice, seg_page, seg_page_body, two_segments};
use super::*;
use crate::cache::{CacheEntry, CacheKey, PrefetchContext, SharedConversion};
use crate::segments::{LookJob, LookaheadQueue, SegEntry, SegmentSeam};
use ikari_stack::{CancelToken, LmTrace};

fn chunk_calls(seam: &MockSeam, seg: usize) -> Vec<crate::mock_seam::Call> {
    seam.calls()
        .into_iter()
        .filter(|c| c.what == "chunk" && c.seg == seg)
        .collect()
}

#[test]
fn the_prefetch_job_builds_segment_zero_with_the_lm_deadline() {
    let (e, seam, _mock) = seg_engine();
    seam.split(READING, &[2]);
    begin(&e, 1, false);
    prefetch(&e, 1, READING, 0);
    // 先行計算は読み全体で Ready にし、文節 0 は裏で（先読みとして）作る（#753）
    wait_until(|| !lock_mutex(&e.inner.cache).any_computing());
    wait_until(|| !chunk_calls(&seam, 0).is_empty() && e.inner.lookahead.is_idle(sk(1)));
    let made = chunk_calls(&seam, 0);
    assert!(
        !made.is_empty(),
        "segment 0 was made after the prefetch job"
    );
    assert!(
        made.iter().all(|c| !c.without_waiting()),
        "the job waits for the LM like the whole conversion: {made:?}"
    );
    // Convert はキャッシュに当たり、文節 0 を作り直さない
    let r = convert(&e, 1, READING, 0);
    let page0 = layout_of(&r).focused_page.as_ref().unwrap();
    assert_eq!(page0.candidates[0].surface, mock_surface("ひん", 0));
    assert_eq!(chunk_calls(&seam, 0).len(), made.len());
}

#[test]
fn a_one_segment_prefetch_does_not_build_segment_pages_ahead() {
    let (e, seam, _mock) = seg_engine();
    begin(&e, 1, false);
    prefetch(&e, 1, READING, 0);
    wait_until(|| !lock_mutex(&e.inner.cache).any_computing());
    assert!(seam.calls().is_empty());
}

#[test]
fn convert_looks_ahead_at_the_first_page_of_the_later_segments() {
    let (e, seam, _mock) = seg_engine();
    seam.split(READING, &[1, 2]);
    begin(&e, 1, false);
    let r = convert(&e, 1, READING, 0);
    // 文節 2 の列が 10 件まで揃うと、先読みは終わる
    wait_until(|| chunk_calls(&seam, 2).iter().any(|c| c.index == 1));
    let ahead = chunk_calls(&seam, 1);
    assert_eq!(ahead[0].index, 0);
    assert!(!ahead[0].without_waiting(), "the lookahead uses the LM");
    assert_eq!(ahead[0].left, [ikari_core::SegmentChoice::Candidate(0)]);
    let third = chunk_calls(&seam, 2);
    assert_eq!(third[0].left.len(), 2);
    // 移動の要求は、できているものをそのまま返す（作り直さない）
    let before = seam.calls().len();
    let page = seg_page(&e, r.conversion_id, 1, 0);
    assert_eq!(page.candidates[0].surface, mock_surface("ん", 0));
    assert_eq!(seam.calls().len(), before);
}

#[test]
fn a_request_during_the_lookahead_waits_for_it_instead_of_making_it_twice() {
    let (e, seam, _mock) = seg_engine();
    seam.set_delay(Duration::from_millis(120));
    seam.split(READING, &[2]);
    begin(&e, 1, false);
    let r = convert(&e, 1, READING, 0);
    let page = seg_page(&e, r.conversion_id, 1, 0);
    assert_eq!(page.candidates[0].surface, mock_surface("し", 0));
    assert_eq!(
        chunk_calls(&seam, 1)
            .iter()
            .filter(|c| c.index == 0)
            .count(),
        1,
        "made once"
    );
}

#[test]
fn a_new_convert_cancels_the_old_lookahead() {
    let queue = LookaheadQueue::default();
    let (e, seam, _mock) = seg_engine();
    seam.split(READING, &[2]);
    begin(&e, 1, false);
    let r = convert(&e, 1, READING, 0);
    let (conv, page_size, _) = lock_mutex(&e.inner.conversions)
        .get(ConnectionId::DEFAULT, r.conversion_id)
        .unwrap();
    let first = LookJob::new(sk(1), Arc::clone(&conv), page_size, 0);
    let first_cancel = Arc::clone(&first.ctl);
    queue.submit(first);
    let second = LookJob::new(sk(1), conv, page_size, 0);
    let second_cancel = Arc::clone(&second.ctl);
    queue.submit(second);
    assert!(first_cancel.is_cancelled());
    assert!(!second_cancel.is_cancelled());
    let next = queue.next().unwrap();
    assert!(Arc::ptr_eq(&next.ctl, &second_cancel));
    // 処理中でも、同じセッションの新しい依頼や forget で止まる
    queue.forget_session(sk(1));
    assert!(second_cancel.is_cancelled());
    queue.close();
    assert!(queue.next().is_none());
}

#[test]
fn secure_sessions_do_not_look_ahead() {
    let (e, seam, _mock) = seg_engine();
    seam.split(READING, &[1, 2]);
    begin(&e, 1, true);
    let _ = convert(&e, 1, READING, 0);
    std::thread::sleep(Duration::from_millis(60));
    assert!(chunk_calls(&seam, 1).is_empty());
    assert!(chunk_calls(&seam, 2).is_empty());
}

#[test]
fn a_one_segment_convert_has_no_lookahead() {
    let (e, seam, _mock) = seg_engine();
    begin(&e, 1, false);
    let _ = convert(&e, 1, READING, 0);
    std::thread::sleep(Duration::from_millis(40));
    assert!(chunk_calls(&seam, 1).is_empty());
}

#[test]
fn ending_the_session_and_dropping_the_engine_stop_the_lookahead_thread() {
    let (e, seam, _mock) = seg_engine();
    seam.set_delay(Duration::from_millis(30));
    seam.split(READING, &[1, 2]);
    let _ = two_segments(&e, &seam);
    send(
        &e,
        envelope::Body::EndSession(pb::EndSession { session_id: 1 }),
    );
    // Drop は処理中の先読みを待ってからスレッドを閉じる。ここで固まらなければよい
    drop(e);
}

/// 見立ての LM の待ち（先読みがロックを持つ時間）。止めなければ要求はこれだけ待つ
const SLOW_LM: Duration = Duration::from_millis(400);
/// 先読みを止めたときの、要求の往復の上限（見立ての LM の待ちより十分短い）
const PREEMPTED_LIMIT: Duration = Duration::from_millis(200);

/// 先読みが文節 `seg` の LM を待ち始めるまで待つ
fn wait_for_lookahead_on(seam: &MockSeam, seg: usize) {
    wait_until(|| chunk_calls(seam, seg).iter().any(|c| !c.without_waiting()));
}

#[test]
fn a_resize_during_the_lookahead_stops_it_instead_of_waiting_for_the_lm() {
    let (e, seam, _mock) = seg_engine();
    seam.set_delay(SLOW_LM);
    let r = two_segments(&e, &seam);
    wait_for_lookahead_on(&seam, 1);
    let started = Instant::now();
    let reply = send(&e, resize_body(r.conversion_id, 0, 0, -1, vec![]));
    assert!(
        matches!(reply, envelope::Body::SegmentLayout(_)),
        "{reply:?}"
    );
    assert!(
        started.elapsed() < PREEMPTED_LIMIT,
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn a_commit_during_the_lookahead_stops_it_instead_of_waiting_for_the_lm() {
    let (e, seam, _mock) = seg_engine();
    seam.set_delay(SLOW_LM);
    let r = two_segments(&e, &seam);
    wait_for_lookahead_on(&seam, 1);
    let started = Instant::now();
    let reply = send(
        &e,
        envelope::Body::CommitSegments(pb::CommitSegments {
            conversion_id: r.conversion_id,
            layout_rev: 0,
            choices: vec![choice(0), choice(0)],
        }),
    );
    assert!(matches!(reply, envelope::Body::Ack(_)), "{reply:?}");
    assert!(
        started.elapsed() < PREEMPTED_LIMIT,
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn moving_to_another_segment_stops_the_lookahead_and_then_resumes_it() {
    let (e, seam, _mock) = seg_engine();
    seam.split(READING, &[1, 2]);
    begin(&e, 1, false);
    seam.set_delay(SLOW_LM);
    let r = convert(&e, 1, READING, 0);
    wait_for_lookahead_on(&seam, 1);
    // 走っている先読みの待ちはそのままで、出し直した先読みだけ待たせない
    seam.set_delay(Duration::ZERO);
    // 文節 2 を先に開く（先読みは文節 1 の LM を待っている）。待たずに返る
    let started = Instant::now();
    let page = seg_page(&e, r.conversion_id, 2, 0);
    assert!(
        started.elapsed() < PREEMPTED_LIMIT,
        "{:?}",
        started.elapsed()
    );
    assert_eq!(page.candidates[0].surface, mock_surface("し", 0));
    // 止めた先読みは改めて依頼される。返した文節 2 は作り直さず、止めたとき LM なしで作りかけた文節 1 は
    // 捨てて、LM つきで作り直す
    wait_until(|| e.inner.lookahead.is_idle(sk(1)));
    let made = |seg| {
        chunk_calls(&seam, seg)
            .iter()
            .filter(|c| c.index == 0)
            .count()
    };
    assert_eq!(made(1), 2);
    assert!(
        chunk_calls(&seam, 1).iter().all(|c| !c.without_waiting()),
        "only the lookahead made segment 1"
    );
    assert_eq!(made(2), 1);
}

#[test]
fn moving_to_the_segment_being_looked_ahead_waits_for_it() {
    let (e, seam, _mock) = seg_engine();
    seam.set_delay(Duration::from_millis(120));
    let r = two_segments(&e, &seam);
    wait_for_lookahead_on(&seam, 1);
    let page = seg_page(&e, r.conversion_id, 1, 0);
    assert_eq!(page.candidates[0].surface, mock_surface("し", 0));
    // 先読み（LM を待つ呼び出し）が作った 1 回だけ。止めて作り直していない
    let made: Vec<_> = chunk_calls(&seam, 1)
        .into_iter()
        .filter(|c| c.index == 0)
        .collect();
    assert_eq!(made.len(), 1);
    assert!(!made[0].without_waiting());
}

#[test]
fn a_prefetch_is_ready_before_segment_zero_is_made() {
    let (e, seam, _mock) = seg_engine();
    seam.split(READING, &[2]);
    seam.set_delay(SLOW_LM);
    begin(&e, 1, false);
    prefetch(&e, 1, READING, 0);
    // 文節 0 の LM を待っている間に、読み全体は Ready になっている
    wait_for_lookahead_on(&seam, 0);
    assert!(!lock_mutex(&e.inner.cache).any_computing());
    // Space は文節 0 を待たずに当たる（文節 0 は止めて、LM なしで作る）
    let started = Instant::now();
    let r = convert(&e, 1, READING, 0);
    assert!(
        started.elapsed() < PREEMPTED_LIMIT,
        "{:?}",
        started.elapsed()
    );
    let page0 = layout_of(&r).focused_page.as_ref().unwrap();
    assert_eq!(page0.candidates[0].surface, mock_surface("ひん", 0));
    assert!(r.lm_report.is_some());
}

#[test]
fn a_new_reading_stops_segment_zero_of_the_old_prefetch() {
    let (e, seam, _mock) = seg_engine();
    seam.split(READING, &[2]);
    seam.set_delay(SLOW_LM);
    begin(&e, 1, false);
    prefetch(&e, 1, READING, 0);
    wait_for_lookahead_on(&seam, 0);
    let started = Instant::now();
    prefetch(&e, 1, "ひ", 0);
    wait_until(|| e.inner.lookahead.is_idle(sk(1)));
    assert!(
        started.elapsed() < PREEMPTED_LIMIT,
        "{:?}",
        started.elapsed()
    );
}

/// 先行計算が Ready にした（文節 0 はまだ依頼していない）変換を、キャッシュに置く
fn ready_without_segment_zero(e: &Engine, seam: &MockSeam, rev: u64) -> SharedConversion {
    let whole = e.inner.stack().converter.convert_until(
        READING,
        &ikari_core::Context::default(),
        Some(Instant::now()),
    );
    let conv = Arc::new(Mutex::new(SegEntry::new(seam.segment(whole))));
    let entry = CacheEntry::with_context(
        CacheKey {
            session: sk(1),
            reading: READING.to_owned(),
            context_rev: rev,
        },
        PrefetchContext::new(None, 0),
    );
    entry.set_ready(Arc::clone(&conv), false, LmTrace::default());
    lock_mutex(&e.inner.cache).insert(entry);
    conv
}

/// 競合の再現を繰り返す回数（ロックを放した短い間に、ほかのスレッドが取れるかは決まらないので）
const RACE_ROUNDS: u64 = 100;

#[test]
fn convert_keeps_the_conversion_locked_until_segment_zero_is_made() {
    let (e, seam, _mock) = seg_engine();
    seam.split(READING, &[2]);
    begin(&e, 1, false);
    for round in 0..RACE_ROUNDS {
        let conv = ready_without_segment_zero(&e, &seam, round);
        let before = chunk_calls(&seam, 0).len();
        let (tell, told) = std::sync::mpsc::channel();
        // Convert がロックを取ったら、Ready の直後に来た文節 0 の先読みに見立てたスレッドがロックを狙う。
        // 途中で取れると、先読みが文節 0 の LM を待つ間、Convert も待つことになる
        let watcher = Arc::clone(&seam);
        seam.on_next_whole_mut(move || {
            let (ready, started) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = ready.send(());
                let held = loop {
                    if let Ok(held) = conv.try_lock() {
                        break held;
                    }
                    std::hint::spin_loop();
                };
                let made = chunk_calls(&watcher, 0).len() > before;
                drop(held);
                let _ = tell.send(made);
            });
            let _ = started.recv();
        });
        let _ = convert(&e, 1, READING, round);
        assert!(
            told.recv().expect("the watcher answers"),
            "round {round}: Convert let go of the conversion before segment 0 was made"
        );
    }
}

#[test]
fn a_late_segment_zero_job_does_not_displace_the_lookahead_of_convert() {
    let (e, seam, _mock) = seg_engine();
    let r = two_segments(&e, &seam);
    let (conv, page_size, _) = lock_mutex(&e.inner.conversions)
        .get(ConnectionId::DEFAULT, r.conversion_id)
        .unwrap();
    let first =
        || LookJob::first_segment(sk(1), Arc::clone(&conv), page_size, 0, CancelToken::new());
    let queue = LookaheadQueue::default();
    // 待っている依頼も、処理中の依頼も、文節 0 の依頼では止まらない（Space が先行計算を待ちきれなかったとき、
    // 先行計算は Convert のあとに終わって文節 0 を依頼する）
    let rest = LookJob::new(sk(1), Arc::clone(&conv), page_size, 0);
    let ctl = Arc::clone(&rest.ctl);
    queue.submit(rest);
    queue.submit(first());
    assert!(!ctl.is_cancelled());
    let running = queue.next().unwrap();
    assert!(Arc::ptr_eq(&running.ctl, &ctl));
    queue.submit(first());
    assert!(!ctl.is_cancelled());
    // 終わったあとなら受け取る
    queue.finish(&running);
    assert!(queue.is_idle(sk(1)));
    queue.submit(first());
    assert!(!queue.is_idle(sk(1)));
}

/// 文節 1 を作っている先読みを `body` の要求で止め、その失敗・成功にかかわらず、先読みが出し直されて
/// 文節 1 が LM つきで作り直されることを確かめる
fn assert_resumed_after(body: impl Fn(u64) -> envelope::Body, fails: bool) {
    let (e, seam, _mock) = seg_engine();
    seam.set_delay(SLOW_LM);
    let r = two_segments(&e, &seam);
    wait_for_lookahead_on(&seam, 1);
    // 走っている先読みの待ちはそのままで、出し直した先読みだけ待たせない
    seam.set_delay(Duration::ZERO);
    let reply = send(&e, body(r.conversion_id));
    assert_eq!(
        matches!(reply, envelope::Body::Error(_)),
        fails,
        "{reply:?}"
    );
    wait_until(|| e.inner.lookahead.is_idle(sk(1)));
    let firsts = chunk_calls(&seam, 1)
        .into_iter()
        .filter(|c| c.index == 0)
        .collect::<Vec<_>>();
    assert_eq!(firsts.len(), 2, "stopped once and made again: {firsts:?}");
    assert!(firsts.iter().all(|c| !c.without_waiting()));
}

fn whole_page_body(conversion_id: u64, index: u32) -> envelope::Body {
    envelope::Body::Page(pb::PageRequest {
        conversion_id,
        index,
    })
}

#[test]
fn paging_the_whole_conversion_resumes_the_stopped_lookahead() {
    assert_resumed_after(|id| whole_page_body(id, 1), false);
}

#[test]
fn a_failed_page_request_resumes_the_stopped_lookahead() {
    let far = MAX_PAGE_INDEX as u32;
    assert_resumed_after(|id| whole_page_body(id, far), true);
    // 文節のページ: 範囲外のページ、範囲外の文節、古い版
    assert_resumed_after(|id| seg_page_body(id, 0, 0, far, vec![]), true);
    assert_resumed_after(|id| seg_page_body(id, 0, 9, 0, vec![]), true);
    assert_resumed_after(|id| seg_page_body(id, 7, 0, 0, vec![]), true);
}

#[test]
fn segment_zero_reports_its_own_lm_use_not_the_one_of_the_whole() {
    let run = |finish: bool| {
        let (e, seam, mock) = seg_engine();
        seam.split(READING, &[2]);
        seam.set_delay(if finish {
            Duration::from_millis(50)
        } else {
            SLOW_LM
        });
        begin(&e, 1, false);
        prefetch(&e, 1, READING, 0);
        wait_for_lookahead_on(&seam, 0);
        // seam のモックは LM を呼ばないので、文節 0 を作っている間に採点が 1 回済んだことにする
        mock.calls.fetch_add(1, Ordering::Relaxed);
        if finish {
            wait_until(|| e.inner.lookahead.is_idle(sk(1)));
        }
        let r = convert(&e, 1, READING, 0);
        assert!(r.lm_applied, "the whole conversion used the LM");
        layout_of(&r).focused_page.as_ref().unwrap().lm_applied
    };
    assert!(run(true), "segment 0 was made with the LM");
    assert!(!run(false), "segment 0 was stopped and made without the LM");
}

/// 文節 `seg` を作り始めた（塊 0 の）呼び出し
fn first_chunks(seam: &MockSeam, seg: usize) -> Vec<crate::mock_seam::Call> {
    chunk_calls(seam, seg)
        .into_iter()
        .filter(|c| c.index == 0)
        .collect()
}

#[test]
fn a_resize_that_changes_nothing_resumes_the_stopped_lookahead() {
    let (e, seam, _mock) = seg_engine();
    seam.split(READING, &[1, 2]);
    begin(&e, 1, false);
    seam.set_delay(SLOW_LM);
    let r = convert(&e, 1, READING, 0);
    wait_for_lookahead_on(&seam, 1);
    seam.set_delay(Duration::ZERO);
    // 1 文字の文節は縮められない（版は変わらない）
    let reply = send(&e, resize_body(r.conversion_id, 0, 1, -1, vec![choice(0)]));
    let envelope::Body::SegmentLayout(layout) = reply else {
        panic!("{reply:?}");
    };
    assert_eq!(layout.layout_rev, 0);
    wait_until(|| e.inner.lookahead.is_idle(sk(1)));
    let made = first_chunks(&seam, 2);
    assert_eq!(made.len(), 1, "{made:?}");
    assert!(!made[0].without_waiting(), "made by the lookahead");
}

fn remove_body(conversion_id: u64, layout_rev: u32, first: u32) -> envelope::Body {
    envelope::Body::RemoveSegments(pb::RemoveSegments {
        conversion_id,
        layout_rev,
        first,
        count: 1,
    })
}

fn commit_segments_body(conversion_id: u64, layout_rev: u32, count: usize) -> envelope::Body {
    envelope::Body::CommitSegments(pb::CommitSegments {
        conversion_id,
        layout_rev,
        choices: vec![choice(0); count],
    })
}

#[test]
fn a_failed_edit_or_commit_resumes_the_stopped_lookahead() {
    // 区切り直し: 古い版、範囲外の文節
    assert_resumed_after(|id| resize_body(id, 7, 0, -1, vec![]), true);
    assert_resumed_after(|id| resize_body(id, 0, 9, -1, vec![]), true);
    // 文節の取り除き: 古い版、範囲外の文節
    assert_resumed_after(|id| remove_body(id, 7, 0), true);
    assert_resumed_after(|id| remove_body(id, 0, 9), true);
    // 確定: 古い版、選択の数の違い、範囲外の候補
    assert_resumed_after(|id| commit_segments_body(id, 7, 2), true);
    assert_resumed_after(|id| commit_segments_body(id, 0, 1), true);
    assert_resumed_after(
        |id| {
            envelope::Body::Commit(pb::Commit {
                conversion_id: id,
                candidate_index: u32::MAX,
            })
        },
        true,
    );
}

#[test]
fn a_finished_edit_or_commit_does_not_resume_the_lookahead() {
    let bodies: [fn(u64) -> envelope::Body; 3] = [
        |id| resize_body(id, 0, 0, -1, vec![]),
        |id| remove_body(id, 0, 0),
        |id| commit_segments_body(id, 0, 2),
    ];
    for body in bodies {
        let (e, seam, _mock) = seg_engine();
        seam.set_delay(SLOW_LM);
        let r = two_segments(&e, &seam);
        wait_for_lookahead_on(&seam, 1);
        seam.set_delay(Duration::ZERO);
        let reply = send(&e, body(r.conversion_id));
        assert!(!matches!(reply, envelope::Body::Error(_)), "{reply:?}");
        wait_until(|| e.inner.lookahead.is_idle(sk(1)));
        assert_eq!(first_chunks(&seam, 1).len(), 1);
    }
}

#[test]
fn going_back_to_a_cached_reading_makes_segment_zero_again() {
    let (e, seam, _mock) = seg_engine();
    seam.split(READING, &[2]);
    seam.set_delay(SLOW_LM);
    begin(&e, 1, false);
    prefetch(&e, 1, READING, 0);
    wait_for_lookahead_on(&seam, 0);
    seam.set_delay(Duration::ZERO);
    // 1 文字打って（または消して）戻る。読み全体はキャッシュに残っている
    prefetch(&e, 1, "ひ", 0);
    prefetch(&e, 1, READING, 0);
    wait_until(|| first_chunks(&seam, 0).len() == 2 && e.inner.lookahead.is_idle(sk(1)));
    let _ = convert(&e, 1, READING, 0);
    let made = first_chunks(&seam, 0);
    assert_eq!(made.len(), 2, "Convert uses the remade list: {made:?}");
    assert!(made.iter().all(|c| !c.without_waiting()));
    // もう作ってあれば、もう一度来ても作り直さない
    prefetch(&e, 1, READING, 0);
    wait_until(|| e.inner.lookahead.is_idle(sk(1)));
    assert_eq!(first_chunks(&seam, 0).len(), 2);
}

#[test]
fn a_cached_one_segment_reading_is_not_looked_ahead() {
    let (e, seam, _mock) = seg_engine();
    begin(&e, 1, false);
    prefetch(&e, 1, READING, 0);
    wait_until(|| !lock_mutex(&e.inner.cache).any_computing());
    prefetch(&e, 1, READING, 0);
    wait_until(|| e.inner.lookahead.is_idle(sk(1)));
    assert!(seam.calls().is_empty());
}
