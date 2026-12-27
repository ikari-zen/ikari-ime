//! 先行計算、変換、ページ

use super::*;
use crate::convert::DEFAULT_CONVERT_WAIT;

#[test]
fn prefetch_then_convert_hits_the_cache() {
    let (e, _mock) = engine(0);
    begin(&e, 1, false);
    prefetch(&e, 1, READING, 7);
    wait_until(|| !lock_mutex(&e.inner.cache).any_computing());
    let r = convert(&e, 1, READING, 7);
    assert_eq!(
        surfaces(&r)[0],
        BOOSTED,
        "the LM result computed ahead is used"
    );
    assert!(r.lm_applied);
    let limit_micros = ikari_testtime::ms(5).as_micros() as u32;
    assert!(
        r.engine_micros < limit_micros,
        "engine_micros={} expected=< {limit_micros} {}={}",
        r.engine_micros,
        ikari_testtime::TIME_SCALE_ENV,
        ikari_testtime::scale()
    );
    assert!(matches!(
        r.candidates[0].kind,
        k if k == pb::CandidateKind::Dictionary as i32
    ));
    assert!(
        r.candidates
            .iter()
            .any(|c| c.kind == pb::CandidateKind::Hiragana as i32 || r.has_next)
    );
}

/// 文脈の中身も違う（周辺テキストなし）ので、番号が違えば外れる。中身で当てる ADR 0038 の当て方の対象外
#[test]
fn different_context_rev_misses_the_cache() {
    let (e, _mock) = engine(0);
    begin(&e, 1, false);
    prefetch(&e, 1, READING, 1);
    wait_until(|| !lock_mutex(&e.inner.cache).any_computing());
    let r = convert(&e, 1, READING, 2);
    assert_eq!(surfaces(&r)[0], BASE_TOP);
    assert!(!r.lm_applied);
}

#[test]
fn convert_waits_for_a_running_prefetch_until_the_budget() {
    // 15ms で終わる計算は、待ち時間の内に間に合う
    let (e, mock) = engine(15);
    begin(&e, 1, false);
    prefetch_in_flight(&e, &mock, 1, READING, 0);
    let started = Instant::now();
    let r = convert(&e, 1, READING, 0);
    let waited = started.elapsed();
    assert_eq!(surfaces(&r)[0], BOOSTED);
    assert!(
        r.lm_applied,
        "report={:?} {}",
        r.lm_report,
        ikari_testtime::report(waited, format_args!("< {:?}", test_wait()))
    );
    let limit = ikari_testtime::ms(200);
    assert!(
        waited < limit,
        "{}",
        ikari_testtime::report(waited, format_args!("< {limit:?}"))
    );
}

#[test]
fn convert_falls_back_without_the_lm_when_the_prefetch_is_too_slow() {
    // 200ms かかる計算は、待ち時間に間に合わない
    let (e, mock) = engine(200);
    begin(&e, 1, false);
    prefetch_in_flight(&e, &mock, 1, READING, 0);
    let started = Instant::now();
    let r = convert(&e, 1, READING, 0);
    let waited = started.elapsed();
    assert_eq!(surfaces(&r)[0], BASE_TOP);
    assert!(!r.lm_applied);
    let (upper, lower) = (ikari_testtime::ms(190), test_wait());
    assert!(
        waited < upper,
        "{}",
        ikari_testtime::report(waited, format_args!("< {upper:?}"))
    );
    assert!(
        waited >= lower,
        "waits for the budget: {}",
        ikari_testtime::report(waited, format_args!(">= {lower:?}"))
    );
}

#[test]
fn only_the_latest_prefetch_per_session_is_computed() {
    let (e, mock) = engine(30);
    begin(&e, 1, false);
    mock.hold_while(|| {
        for (i, reading) in ["ひ", "ひん", "ひんし"].iter().enumerate() {
            prefetch(&e, 1, reading, i as u64);
        }
    });
    wait_until(|| !lock_mutex(&e.inner.cache).any_computing() && e.inner.queue.pending() == 0);
    // 先頭の依頼はワーカーが取る前に置き換えられるか、取られても 1 件だけ
    assert!(
        mock.calls.load(Ordering::Relaxed) <= 2,
        "{}",
        mock.calls.load(Ordering::Relaxed)
    );
    let r = convert(&e, 1, "ひんし", 2);
    assert_eq!(surfaces(&r)[0], BOOSTED);
}

#[test]
fn displayed_pages_are_never_replaced() {
    let (e, mock) = engine(0);
    begin(&e, 1, false);
    prefetch(&e, 1, READING, 0);
    wait_until(|| !lock_mutex(&e.inner.cache).any_computing());
    let first = convert(&e, 1, READING, 0);
    assert_eq!(surfaces(&first)[0], BOOSTED);
    // LM の結果が変わっても、表示済みのページは同じ
    mock.boost.store(false, Ordering::Relaxed);
    let again = match page(&e, first.conversion_id, 0) {
        envelope::Body::PageReply(r) => r,
        other => panic!("{other:?}"),
    };
    assert_eq!(surfaces(&again), surfaces(&first));
    assert_eq!(again.page_index, 0);
    assert_eq!(again.conversion_id, first.conversion_id);
    let second = match page(&e, first.conversion_id, 1) {
        envelope::Body::PageReply(r) => r,
        other => panic!("{other:?}"),
    };
    assert_eq!(second.page_index, 1);
    assert!(!second.candidates.is_empty());
    assert!(
        !second.has_next,
        "16 candidates + kana fit in two pages: {}",
        second.candidates.len()
    );
    // 範囲外のページ
    assert_eq!(
        error_code(&page(&e, first.conversion_id, 50)),
        ErrorCode::BadRequest
    );
}

#[test]
fn page_size_slices_the_generated_list() {
    let (e, _mock) = engine(0);
    begin(&e, 1, false);
    let all: Vec<String> = {
        let r = convert(&e, 1, READING, 0);
        let p1 = match page(&e, r.conversion_id, 1) {
            envelope::Body::PageReply(p) => p,
            other => panic!("{other:?}"),
        };
        surfaces(&r)
            .into_iter()
            .chain(surfaces(&p1))
            .map(str::to_owned)
            .collect()
    };
    let envelope::Body::ConvertReply(small) = send(&e, convert_req(1, READING, 0, 4)) else {
        panic!();
    };
    assert_eq!(small.candidates.len(), 4);
    assert!(small.has_next);
    let mut joined: Vec<String> = surfaces(&small).into_iter().map(str::to_owned).collect();
    let mut index = 1;
    loop {
        let envelope::Body::PageReply(p) = page(&e, small.conversion_id, index) else {
            panic!();
        };
        joined.extend(surfaces(&p).into_iter().map(str::to_owned));
        if !p.has_next {
            break;
        }
        index += 1;
    }
    assert_eq!(joined, all);
}

#[test]
fn secure_sessions_are_not_prefetched_learned_or_remembered() {
    let dir = temp_dir("secure");
    let mock = MockLm::new(Duration::ZERO);
    let path = dir.join("learning.tsv");
    let e = engine_with(&mock, Some(&path));
    begin(&e, 1, true);
    prefetch(&e, 1, READING, 0);
    assert_eq!(lock_mutex(&e.inner.cache).len(), 0, "nothing is cached");
    let r = convert(&e, 1, READING, 0);
    assert!(!r.candidates.is_empty());
    assert!(matches!(
        send(
            &e,
            envelope::Body::Commit(pb::Commit {
                conversion_id: r.conversion_id,
                candidate_index: 1
            })
        ),
        envelope::Body::Ack(_)
    ));
    send(
        &e,
        envelope::Body::CommitText(pb::CommitText {
            session_id: 1,
            reading: "あ".into(),
            surface: "secret".into(),
        }),
    );
    let stack = e.inner.stack();
    assert!(stack.learning.as_ref().unwrap().is_empty());
    assert!(lock_mutex(&e.inner.sessions)[&sk(1)].history.is_empty());
    assert!(!lock_mutex(&e.inner.save).dirty);
    drop(e);
    assert!(!path.exists(), "nothing was saved");
    let _ = std::fs::remove_dir_all(dir);
}

// ---- L0: ログの注記（ADR 0021）、L1: Space から `convert_wait` まで先行計算を待つ ----

/// ログを `data_dir/logs/engine.log` に書くエンジン
fn logged_engine(delay_ms: u64, budget: LmBudget, tag: &str) -> (Engine, PathBuf) {
    let (e, _mock, dir) = logged_engine_with_mock(delay_ms, budget, tag);
    (e, dir)
}

fn logged_engine_with_mock(
    delay_ms: u64,
    budget: LmBudget,
    tag: &str,
) -> (Engine, Arc<MockLm>, PathBuf) {
    let dir = temp_dir(tag);
    let mock = MockLm::new(ikari_testtime::ms(delay_ms));
    let e = Engine::from_parts(EngineParts {
        stack: mock_stack(&mock, None),
        rebuild: None,
        data_dir: Some(dir.clone()),
        lm_requested: true,
        lm_budget: budget,
        convert_wait: test_wait(),
        lock: None,
    });
    (e, mock, dir)
}

/// 書き込みのスレッドが書き終えるのを待ってから読む（ログは非同期。ADR 0034 §3.1）
fn log_text(e: &Engine, dir: &Path) -> String {
    e.inner.log.flush_for_test();
    std::fs::read_to_string(dir.join("logs").join("engine.log")).unwrap_or_default()
}

fn log_lines(e: &Engine, dir: &Path, kind: &str) -> Vec<String> {
    log_text(e, dir)
        .lines()
        .filter(|l| l.split_whitespace().nth(1) == Some(kind))
        .map(str::to_owned)
        .collect()
}

fn last_convert_line(e: &Engine, dir: &Path) -> String {
    log_lines(e, dir, "convert").pop().expect("a convert line")
}

fn prefetch_and_settle(e: &Engine, dir: &Path, reading: &str, rev: u64) {
    prefetch(e, 1, reading, rev);
    wait_until(|| !lock_mutex(&e.inner.cache).any_computing());
    wait_until(|| !log_lines(e, dir, "prefetch_done").is_empty());
}

#[test]
fn convert_log_says_hit_with_the_lm() {
    let (e, dir) = logged_engine(0, test_budget(), "log-hit");
    begin(&e, 1, false);
    prefetch_and_settle(&e, &dir, READING, 7);
    let r = convert(&e, 1, READING, 7);
    assert!(r.lm_applied);
    let line = last_convert_line(&e, &dir);
    assert!(line.contains("segments=1 cache=hit lm_applied=1"), "{line}");
    assert!(line.contains("lm_us="), "{line}");
    assert!(
        line.contains("lm_deadline_us=") && line.contains("lm_dev=cpu"),
        "{line}"
    );
    assert!(line.contains("lm_calls=1 lm_to=0"), "{line}");
    let done = &log_lines(&e, &dir, "prefetch_done")[0];
    assert!(done.contains("err=- lm_applied=1 lm_calls=1 "), "{done}");
    assert!(
        done.contains("lm_dev=cpu") && done.contains("lm_to=0"),
        "{done}"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn convert_and_commit_lines_share_a_conversion_number() {
    let (e, dir) = logged_engine(0, test_budget(), "log-conv");
    begin(&e, 7, false);
    let r = convert(&e, 7, READING, 0);
    let reply = send(
        &e,
        envelope::Body::Commit(pb::Commit {
            conversion_id: r.conversion_id,
            candidate_index: 0,
        }),
    );
    assert!(matches!(reply, envelope::Body::Ack(_)), "{reply:?}");
    let convert_line = last_convert_line(&e, &dir);
    let conv = format!("conv={}", r.conversion_id);
    assert!(convert_line.contains("session=7"), "{convert_line}");
    assert!(convert_line.contains(&conv), "{convert_line}");
    let commit_line = log_lines(&e, &dir, "commit").pop().expect("a commit line");
    assert!(commit_line.contains(&conv), "{commit_line}");
    assert!(!commit_line.contains("session="), "{commit_line}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn convert_log_says_wait_hit_and_wait_miss() {
    let (e, mock, dir) = logged_engine_with_mock(10, test_budget(), "log-wait-hit");
    begin(&e, 1, false);
    prefetch_in_flight(&e, &mock, 1, READING, 0);
    let started = Instant::now();
    let r = convert(&e, 1, READING, 0);
    let waited = started.elapsed();
    let text = log_text(&e, &dir);
    assert!(
        r.lm_applied,
        "{}\n{text}",
        ikari_testtime::report(waited, format_args!("< {:?}", test_wait()))
    );
    let line = last_convert_line(&e, &dir);
    assert!(
        line.contains("cache=wait_hit lm_applied=1"),
        "{line}\n{text}"
    );
    let _ = std::fs::remove_dir_all(dir);

    let (e, mock, dir) = logged_engine_with_mock(200, test_budget(), "log-wait-miss");
    begin(&e, 1, false);
    prefetch_in_flight(&e, &mock, 1, READING, 0);
    let started = Instant::now();
    let r = convert(&e, 1, READING, 0);
    let waited = started.elapsed();
    let text = log_text(&e, &dir);
    assert!(
        !r.lm_applied,
        "{}\n{text}",
        ikari_testtime::report(waited, format_args!(">= {:?}", test_wait()))
    );
    let line = last_convert_line(&e, &dir);
    assert!(
        line.contains("cache=wait_miss lm_applied=0"),
        "{line}\n{text}"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn convert_log_tells_why_the_cache_missed() {
    let (e, dir) = logged_engine(0, test_budget(), "log-miss");
    begin(&e, 1, false);
    prefetch_and_settle(&e, &dir, READING, 3);
    // 読みだけが違う
    convert(&e, 1, "ひ", 3);
    assert!(last_convert_line(&e, &dir).contains("cache=miss lm_applied=0 miss=reading"));
    // 文脈の番号だけが違う
    convert(&e, 1, READING, 4);
    assert!(last_convert_line(&e, &dir).contains("cache=miss lm_applied=0 miss=context"));
    // 近いものがない
    convert(&e, 1, "ひ", 9);
    assert!(last_convert_line(&e, &dir).contains("cache=miss lm_applied=0 miss=none"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn convert_log_has_gap_and_confident_without_text() {
    let (e, dir) = logged_engine(0, test_budget(), "log-gap");
    begin(&e, 1, false);
    let r = convert(&e, 1, READING, 0);
    let line = last_convert_line(&e, &dir);
    let gap = line
        .split_whitespace()
        .find_map(|t| t.strip_prefix("gap="))
        .expect("gap");
    let conf = u8::from(r.confident);
    assert!(line.contains(&format!("confident={conf}")), "{line}");
    assert!(gap == "na" || gap.parse::<i32>().is_ok(), "{line}");
    assert!(!line.contains(READING), "{line}");
    let _ = std::fs::remove_dir_all(dir);
}

/// secure のセッションの変換は、成功しても失敗しても行を書かない（NFR-18）。通常に戻れば書く
#[test]
fn secure_convert_writes_no_line_on_success_or_failure() {
    let (e, dir) = logged_engine(0, test_budget(), "log-secure-convert");
    begin(&e, 1, true);
    convert(&e, 1, READING, 0);
    let bad = send(&e, convert_req(1, "", 1, u32::MAX));
    assert_eq!(error_code(&bad), ErrorCode::BadRequest);
    // 版の違いで断った要求も同じ
    let old = send_raw(&e, SCHEMA_VERSION + 1, 1, convert_req(1, READING, 2, 0));
    assert_eq!(error_code(&old.body.unwrap()), ErrorCode::SchemaMismatch);
    assert!(log_lines(&e, &dir, "convert").is_empty());
    begin(&e, 1, false);
    convert(&e, 1, READING, 0);
    assert_eq!(log_lines(&e, &dir, "convert").len(), 1);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn convert_log_has_rlen_and_qlen_as_numbers_only() {
    let (e, dir) = logged_engine(0, test_budget(), "log-rlen");
    begin(&e, 1, false);
    convert(&e, 1, READING, 0);
    let line = last_convert_line(&e, &dir);
    let value = |key: &str| {
        line.split_whitespace()
            .find_map(|t| t.strip_prefix(key))
            .and_then(|v| v.parse::<usize>().ok())
    };
    assert_eq!(value("rlen="), Some(READING.chars().count()), "{line}");
    assert!(value("qlen=").is_some(), "{line}");
    assert!(!line.contains(READING), "{line}");
    // 秘密の入力は行を書かない
    begin(&e, 2, true);
    send(&e, convert_req(2, READING, 3, 0));
    assert_eq!(log_lines(&e, &dir, "convert"), [line]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn confident_threshold_boundaries() {
    use crate::convert::{CONFIDENT_GAP_WITH_LM, CONFIDENT_GAP_WITHOUT_LM, is_confident};
    assert!(is_confident(CONFIDENT_GAP_WITHOUT_LM, false));
    assert!(!is_confident(CONFIDENT_GAP_WITHOUT_LM - 1, false));
    assert!(is_confident(CONFIDENT_GAP_WITH_LM, true));
    assert!(!is_confident(CONFIDENT_GAP_WITH_LM - 1, true));
    // LM ありの閾値は LM なしの値では足りない
    assert!(!is_confident(CONFIDENT_GAP_WITHOUT_LM, true));
}

#[test]
fn engine_log_never_contains_the_text() {
    let (e, dir) = logged_engine(0, test_budget(), "log-privacy");
    begin(&e, 1, false);
    prefetch_and_settle(&e, &dir, READING, 0);
    convert(&e, 1, READING, 0);
    convert(&e, 1, "ひ", 5);
    let text = log_text(&e, &dir);
    for secret in [READING, BOOSTED, BASE_TOP, "ひ"] {
        assert!(!text.contains(secret), "{secret} leaked: {text}");
    }
    // 注記は固定の語（key=value）だけ
    const KEYS: [&str; 44] = [
        "session",
        "conv",
        "app",
        "ctx",
        "segments",
        "cache",
        "lm_applied",
        "lm_calls",
        "miss",
        "err",
        "ctx_rev",
        "rev",
        "prev_rev",
        "left",
        "right",
        "avail",
        "dleft",
        "dright",
        "req",
        "reading",
        "lext",
        "tail",
        "gap",
        "confident",
        "rlen",
        "qlen",
        "lm_us",
        "lm_infer_us",
        "lm_deadline_us",
        "lm_dev",
        "lm_to",
        "lm_cancel",
        "cancelled",
        "dev",
        "by",
        "fill",
        "fill_eq",
        "fill_tail",
        "fill_dleft",
        "queued_us",
        "cpu_us",
        "minflt",
        "majflt",
        "fallback_us",
        "cause",
        "done",
    ];
    for line in text.lines() {
        for token in line.split_whitespace().skip(4) {
            let key = token.split('=').next().unwrap();
            assert!(KEYS.contains(&key), "unexpected token {token} in {line}");
        }
    }
    let _ = std::fs::remove_dir_all(dir);
}

fn surrounding(left: &str, right: &str, available: bool) -> Option<pb::SurroundingText> {
    Some(pb::SurroundingText {
        left: left.into(),
        right: right.into(),
        available,
    })
}

fn prefetch_with(e: &Engine, session: u64, rev: u64, context: Option<pb::SurroundingText>) {
    send(
        e,
        envelope::Body::Prefetch(pb::Prefetch {
            session_id: session,
            reading: READING.into(),
            context,
            context_rev: rev,
        }),
    );
}

/// 番号が進んだ理由（どれが変わったか、文字数の差）だけが `ctx_change` の行に出て、周辺テキストは出ない
#[test]
fn ctx_change_line_has_flags_and_deltas_only() {
    let (e, dir) = logged_engine(0, test_budget(), "log-ctx-change");
    begin(&e, 1, false);
    prefetch_with(&e, 1, 1, surrounding("ひみつの左", "ひみつの右", true));
    // 番号が同じなら行は増えない
    prefetch_with(&e, 1, 1, surrounding("ひみつの左", "ひみつの右", true));
    assert!(log_lines(&e, &dir, "ctx_change").is_empty());
    // right だけが 2 文字増えた
    prefetch_with(&e, 1, 2, surrounding("ひみつの左", "ひみつの右あい", true));
    let lines = log_lines(&e, &dir, "ctx_change");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].ends_with("rev=2 prev_rev=1 left=0 right=1 avail=0 dleft=+0 dright=+2 req=prefetch reading=3 lext=0 tail=0"),
        "{}",
        lines[0]
    );
    // convert の行から対応が追える
    send(
        &e,
        envelope::Body::Convert(pb::Convert {
            session_id: 1,
            reading: READING.into(),
            context: surrounding("", "", false),
            context_rev: 3,
            page_size: 0,
        }),
    );
    let lines = log_lines(&e, &dir, "ctx_change");
    assert!(
        lines[1].ends_with("rev=3 prev_rev=2 left=1 right=1 avail=1 dleft=-5 dright=-7 req=convert reading=3 lext=0 tail=1"),
        "{}",
        lines[1]
    );
    // 周辺テキストが取れない要求には `ctx=0` が付く（ADR 0034 §4.3）
    assert!(last_convert_line(&e, &dir).ends_with("ctx_rev=3 ctx=0"));
    assert!(log_lines(&e, &dir, "prefetch")[0].ends_with("ctx_rev=1"));
    assert!(!log_text(&e, &dir).contains("ひみつ"));
    let _ = std::fs::remove_dir_all(dir);
}

/// 確定のあとに番号が進むと、`ctx_change` の行に確定からの経過 ms と確定の文字数が付く（#249）
#[test]
fn ctx_change_line_has_commit_timing_after_commit() {
    let (e, dir) = logged_engine(0, test_budget(), "log-ctx-commit");
    begin(&e, 1, false);
    prefetch_with(&e, 1, 1, surrounding("あ", "", true));
    send(
        &e,
        envelope::Body::CommitText(pb::CommitText {
            session_id: 1,
            reading: "ひみつ".into(),
            surface: "ひみつ".into(),
        }),
    );
    prefetch_with(&e, 1, 2, surrounding("あひみつ", "", true));
    let lines = log_lines(&e, &dir, "ctx_change");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains(" since_commit_ms="), "{}", lines[0]);
    assert!(lines[0].ends_with(" commit_chars=3"), "{}", lines[0]);
    let _ = std::fs::remove_dir_all(dir);
}

/// パスワード欄では、番号も周辺テキストも記録しない（NFR-18）
#[test]
fn secure_sessions_leave_no_context_trace() {
    let (e, dir) = logged_engine(0, test_budget(), "log-ctx-secure");
    begin(&e, 2, true);
    prefetch_with(&e, 2, 1, surrounding("あ", "い", true));
    prefetch_with(&e, 2, 2, surrounding("あう", "い", true));
    send(
        &e,
        envelope::Body::Convert(pb::Convert {
            session_id: 2,
            reading: READING.into(),
            context: surrounding("あうえ", "", true),
            context_rev: 3,
            page_size: 0,
        }),
    );
    assert!(log_lines(&e, &dir, "ctx_change").is_empty());
    assert!(!log_text(&e, &dir).contains("ctx_rev"));
    assert!(lock_mutex(&e.inner.ctx_trace).is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

/// Space から数えて `convert_wait` 待つ。Prefetch の受付から数える budget（ここでは 1ms）が過ぎていても待つ
#[test]
fn convert_waits_from_the_space() {
    let budget = LmBudget {
        base: ikari_testtime::ms(1),
        per_char: Duration::ZERO,
        max: ikari_testtime::ms(300),
    };
    let (e, mock, dir) = logged_engine_with_mock(8, budget, "wait-hit");
    begin(&e, 1, false);
    prefetch_in_flight(&e, &mock, 1, READING, 0);
    let started = Instant::now();
    let r = convert(&e, 1, READING, 0);
    let waited = started.elapsed();
    let text = log_text(&e, &dir);
    assert!(
        r.lm_applied,
        "an 8ms computation fits in the wait from Space: {}\n{text}",
        ikari_testtime::report(waited, format_args!("< {:?}", test_wait()))
    );
    assert_eq!(surfaces(&r)[0], BOOSTED);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn convert_does_not_wait_longer_when_the_fallback_is_ready() {
    let (e, mock, dir) = logged_engine_with_mock(200, test_budget(), "wait-miss");
    begin(&e, 1, false);
    prefetch_in_flight(&e, &mock, 1, READING, 0);
    let started = Instant::now();
    let r = convert(&e, 1, READING, 0);
    let waited = started.elapsed();
    assert!(!r.lm_applied, "{}", log_text(&e, &dir));
    assert_eq!(surfaces(&r)[0], BASE_TOP);
    assert!(
        waited >= test_wait(),
        "{}",
        ikari_testtime::report(waited, format_args!(">= {:?}", test_wait()))
    );
    // 待ちの間にその場の変換ができているので、計算の 200ms まで待たない
    let upper = ikari_testtime::ms(190);
    assert!(
        waited < upper,
        "{}",
        ikari_testtime::report(waited, format_args!("< {upper:?}"))
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// `convert_wait` を設定で変えると、その長さだけ待つ（0 なら待たずにその場の変換）
#[test]
fn convert_uses_the_configured_wait() {
    let run = |wait: Duration, tag: &str| {
        let dir = temp_dir(tag);
        let mock = MockLm::new(ikari_testtime::ms(80));
        let e = Engine::from_parts(EngineParts {
            stack: mock_stack(&mock, None),
            rebuild: None,
            data_dir: Some(dir.clone()),
            lm_requested: true,
            lm_budget: test_budget(),
            convert_wait: wait,
            lock: None,
        });
        begin(&e, 1, false);
        prefetch_in_flight(&e, &mock, 1, READING, 0);
        let r = convert(&e, 1, READING, 0);
        let _ = std::fs::remove_dir_all(dir);
        r.lm_applied
    };
    assert!(
        run(ikari_testtime::ms(200), "wait-cfg-long"),
        "waits for 80ms"
    );
    assert!(!run(Duration::ZERO, "wait-cfg-zero"), "does not wait");
}

// ---- ADR 0038: 先行計算の left に直前の確定を補い、Convert では中身で当てる ----

const FILL_BEFORE: &str = "前の文";
const FILL_SURFACE: &str = "設定";

fn convert_with(
    e: &Engine,
    session: u64,
    rev: u64,
    context: Option<pb::SurroundingText>,
) -> pb::ConvertReply {
    let body = envelope::Body::Convert(pb::Convert {
        session_id: session,
        reading: READING.into(),
        context,
        context_rev: rev,
        page_size: 0,
    });
    match send(e, body) {
        envelope::Body::ConvertReply(r) => r,
        other => panic!("unexpected: {other:?}"),
    }
}

/// 確定の前に打っていた別の読みの先行計算（同じ読みだと、確定のあとの先行計算がキーで重なる）
fn prefetch_other_reading(
    e: &Engine,
    session: u64,
    rev: u64,
    context: Option<pb::SurroundingText>,
) {
    send(
        e,
        envelope::Body::Prefetch(pb::Prefetch {
            session_id: session,
            reading: "せってい".into(),
            context,
            context_rev: rev,
        }),
    );
}

fn fill_engine(tag: &str) -> (Engine, Arc<MockLm>, PathBuf) {
    let dir = temp_dir(tag);
    let mock = MockLm::new(Duration::ZERO);
    let e = Engine::from_parts(EngineParts {
        stack: mock_stack(&mock, None),
        rebuild: None,
        data_dir: Some(dir.clone()),
        lm_requested: true,
        lm_budget: LmBudget::default(),
        convert_wait: DEFAULT_CONVERT_WAIT,
        lock: None,
    });
    (e, mock, dir)
}

fn settle(e: &Engine) {
    wait_until(|| !lock_mutex(&e.inner.cache).any_computing());
}

/// 「前の文」を見た状態で「設定」を確定する（アプリはまだ反映していない）
fn commit_setting(e: &Engine, secure: bool) {
    begin(e, 1, secure);
    prefetch_other_reading(e, 1, 1, surrounding(FILL_BEFORE, "", true));
    send(
        e,
        envelope::Body::CommitText(pb::CommitText {
            session_id: 1,
            reading: "せってい".into(),
            surface: FILL_SURFACE.into(),
        }),
    );
}

fn last_prefetch_line(e: &Engine, dir: &Path) -> String {
    log_lines(e, dir, "prefetch")
        .pop()
        .expect("a prefetch line")
}

fn joined(parts: &[&str]) -> String {
    parts.concat()
}

/// 今の `miss=context` の型: 未反映の left で先行計算 → 伸びた left と進んだ番号で Convert。LM つきで返る
#[test]
fn fill_lets_a_grown_left_hit_by_content_with_the_lm() {
    let (e, mock, dir) = fill_engine("fill-hit");
    commit_setting(&e, false);
    prefetch_with(&e, 1, 1, surrounding(FILL_BEFORE, "", true));
    settle(&e);
    assert!(
        last_prefetch_line(&e, &dir).contains(" fill=2"),
        "{}",
        last_prefetch_line(&e, &dir)
    );
    let grown = joined(&[FILL_BEFORE, FILL_SURFACE]);
    let r = convert_with(&e, 1, 2, surrounding(&grown, "", true));
    assert!(r.lm_applied);
    assert_eq!(surfaces(&r)[0], BOOSTED);
    let line = last_convert_line(&e, &dir);
    assert!(line.contains("cache=hit lm_applied=1 by=content"), "{line}");
    assert!(
        line.contains("fill=2 fill_eq=1 fill_tail=1 fill_dleft=+0"),
        "{line}"
    );
    assert_eq!(mock.last_context.lock().unwrap().clone().unwrap(), grown);
    let text = log_text(&e, &dir);
    for secret in [FILL_BEFORE, FILL_SURFACE] {
        assert!(!text.contains(secret), "{secret} leaked");
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// 補わない 4 つの型（反映済み、left が確定の前と違う、secure、available=false）
#[test]
fn fill_is_skipped_when_a_condition_fails() {
    // F4: すでに確定で終わっている
    let (e, _mock, dir) = fill_engine("fill-skip-f4");
    commit_setting(&e, false);
    let reflected = joined(&[FILL_BEFORE, FILL_SURFACE]);
    prefetch_with(&e, 1, 2, surrounding(&reflected, "", true));
    assert!(!last_prefetch_line(&e, &dir).contains("fill="));
    let _ = std::fs::remove_dir_all(dir);

    // F3: カーソルを動かして left が確定の前と違う
    let (e, _mock, dir) = fill_engine("fill-skip-f3");
    commit_setting(&e, false);
    prefetch_with(&e, 1, 2, surrounding("別の場所", "", true));
    assert!(!last_prefetch_line(&e, &dir).contains("fill="));
    let _ = std::fs::remove_dir_all(dir);

    // F1: secure
    let (e, _mock, dir) = fill_engine("fill-skip-secure");
    commit_setting(&e, true);
    prefetch_with(&e, 1, 2, surrounding(FILL_BEFORE, "", true));
    assert!(!log_text(&e, &dir).contains("fill"));
    let _ = std::fs::remove_dir_all(dir);

    // F1: available=false
    let (e, _mock, dir) = fill_engine("fill-skip-unavailable");
    commit_setting(&e, false);
    prefetch_with(&e, 1, 2, surrounding("", "", false));
    assert!(!last_prefetch_line(&e, &dir).contains("fill="));
    let _ = std::fs::remove_dir_all(dir);
}

/// 補ったが Convert の left が違う（自動整形のまね）。外れて、今どおり LM なしで返る
#[test]
fn fill_mismatch_falls_back_to_the_current_behaviour() {
    let (e, _mock, dir) = fill_engine("fill-mismatch");
    commit_setting(&e, false);
    prefetch_with(&e, 1, 1, surrounding(FILL_BEFORE, "", true));
    settle(&e);
    let formatted = joined(&[FILL_BEFORE, FILL_SURFACE, "。"]);
    let r = convert_with(&e, 1, 2, surrounding(&formatted, "", true));
    assert!(!r.lm_applied);
    assert_eq!(surfaces(&r)[0], BASE_TOP);
    let line = last_convert_line(&e, &dir);
    assert!(
        line.contains("cache=miss lm_applied=0 miss=context"),
        "{line}"
    );
    assert!(
        line.contains("fill=2 fill_eq=0 fill_tail=0 fill_dleft=+1"),
        "{line}"
    );
    assert!(!line.contains("by=content"), "{line}");
    let _ = std::fs::remove_dir_all(dir);
}

/// 補った left が 2000 字を超えるときは頭を切り、末尾 2000 字の Convert の left と一致する
#[test]
fn fill_truncates_to_the_context_limit() {
    let (e, mock, dir) = fill_engine("fill-trunc");
    begin(&e, 1, false);
    let long = "い".repeat(crate::MAX_CONTEXT_CHARS);
    prefetch_other_reading(&e, 1, 1, surrounding(&long, "", true));
    send(
        &e,
        envelope::Body::CommitText(pb::CommitText {
            session_id: 1,
            reading: "せってい".into(),
            surface: FILL_SURFACE.into(),
        }),
    );
    prefetch_with(&e, 1, 1, surrounding(&long, "", true));
    settle(&e);
    let expected = joined(&[
        &"い".repeat(crate::MAX_CONTEXT_CHARS - FILL_SURFACE.chars().count()),
        FILL_SURFACE,
    ]);
    let r = convert_with(&e, 1, 2, surrounding(&expected, "", true));
    assert!(r.lm_applied);
    let line = last_convert_line(&e, &dir);
    assert!(line.contains("by=content"), "{line}");
    assert!(
        line.contains("fill_eq=1 fill_tail=1 fill_dleft=+0"),
        "{line}"
    );
    assert_eq!(mock.last_context.lock().unwrap().clone().unwrap(), expected);
    let _ = std::fs::remove_dir_all(dir);
}

/// 番号が同じ（Space でもアプリが未反映）なら、補った先行計算がキーで当たる（`by=content` は付かない）
#[test]
fn fill_hit_by_key_when_the_rev_stays() {
    let (e, mock, dir) = fill_engine("fill-key");
    commit_setting(&e, false);
    prefetch_with(&e, 1, 1, surrounding(FILL_BEFORE, "", true));
    settle(&e);
    let r = convert_with(&e, 1, 1, surrounding(FILL_BEFORE, "", true));
    assert!(r.lm_applied);
    let line = last_convert_line(&e, &dir);
    assert!(line.contains("cache=hit lm_applied=1"), "{line}");
    assert!(!line.contains("by=content"), "{line}");
    assert!(line.contains("fill=2 fill_eq=0"), "{line}");
    assert_eq!(
        mock.last_context.lock().unwrap().clone().unwrap(),
        joined(&[FILL_BEFORE, FILL_SURFACE])
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// 中身で当てた変換を確定すると、学習に渡る文脈は Convert の文脈と同じ（先行計算の文脈が Convert のものと同一）
#[test]
fn content_hit_commit_uses_the_convert_context() {
    let (e, mock, dir) = fill_engine("fill-learn");
    commit_setting(&e, false);
    prefetch_with(&e, 1, 1, surrounding(FILL_BEFORE, "", true));
    settle(&e);
    let grown = joined(&[FILL_BEFORE, FILL_SURFACE]);
    let r = convert_with(&e, 1, 2, surrounding(&grown, "", true));
    let reply = send(
        &e,
        envelope::Body::Commit(pb::Commit {
            conversion_id: r.conversion_id,
            candidate_index: 0,
        }),
    );
    assert!(matches!(reply, envelope::Body::Ack(_)), "{reply:?}");
    // 変換を作った文脈 = Convert の文脈。確定の学習はこの変換の解析で記録される
    assert_eq!(mock.last_context.lock().unwrap().clone().unwrap(), grown);
    let _ = std::fs::remove_dir_all(dir);
}

/// ADR 0049 §5・K6: fill > 0 では左文脈が確定履歴に依る。確定の前の履歴で作った先行計算に、
/// 確定のあと（周辺テキストも番号も同じ）の変換が当たらない
#[test]
fn commit_drops_the_prefetch_built_from_the_old_history() {
    let (e, mock) = engine(0);
    let mut limits = crate::context_limits::ContextLimits::DEFAULT;
    limits.carry.fill_chars = 40;
    *e.inner.limits.write().unwrap() = limits;
    begin(&e, 1, false);
    let empty_field = || surrounding("", "", true);
    let commit = |surface: &str| {
        send(
            &e,
            envelope::Body::CommitText(pb::CommitText {
                session_id: 1,
                reading: "よみ".into(),
                surface: surface.into(),
            }),
        );
    };
    commit("旧");
    prefetch_with(&e, 1, 1, empty_field());
    settle(&e);
    assert_eq!(mock.last_context.lock().unwrap().as_deref(), Some("旧"));
    commit("新");
    *mock.last_context.lock().unwrap() = None;
    convert_with(&e, 1, 1, empty_field());
    assert_eq!(
        mock.last_context.lock().unwrap().as_deref(),
        Some("旧新"),
        "converted with the new history, not the old prefetch"
    );
}

// ---- LM の様子（ADR 0061）----

#[test]
fn verdict_follows_the_table_from_the_bottom() {
    use crate::cache::MissReason;
    use crate::convert::lm_verdict;
    let hit = CacheOutcome::Hit;
    let v =
        |state, secure, outcome, applied, calls| lm_verdict(state, secure, outcome, applied, calls);
    let ready = LmState::LmReady;
    assert_eq!(v(ready, false, hit, true, 1), pb::LmVerdict::LmApplied);
    assert_eq!(
        v(ready, false, CacheOutcome::WaitHit, true, 2),
        pb::LmVerdict::LmApplied
    );
    assert_eq!(v(ready, false, hit, false, 1), pb::LmVerdict::LmTimedOut);
    assert_eq!(v(ready, false, hit, false, 0), pb::LmVerdict::LmNotScored);
    assert_eq!(
        v(ready, false, CacheOutcome::WaitMiss, false, 0),
        pb::LmVerdict::LmPrefetchLate
    );
    assert_eq!(
        v(ready, false, CacheOutcome::Miss(MissReason::None), false, 0),
        pb::LmVerdict::LmNoPrefetch
    );
    assert_eq!(
        v(ready, true, CacheOutcome::Miss(MissReason::None), false, 0),
        pb::LmVerdict::LmSecure
    );
    // 読み込み中・無効・失敗は、ほかの条件より先に UNAVAILABLE
    for state in [LmState::LmLoading, LmState::LmDisabled, LmState::LmFailed] {
        assert_eq!(v(state, true, hit, false, 1), pb::LmVerdict::LmUnavailable);
    }
}

#[test]
fn convert_reply_carries_the_lm_report() {
    let (e, _mock) = engine(15);
    begin(&e, 1, false);
    prefetch(&e, 1, READING, 0);
    wait_until(|| !lock_mutex(&e.inner.cache).any_computing());
    let r = convert(&e, 1, READING, 0);
    let rep = r.lm_report.expect("lm_report is always returned");
    assert_eq!(rep.verdict, pb::LmVerdict::LmApplied as i32);
    assert_eq!(rep.device, pb::LmDevice::Cpu as i32);
    assert_eq!((rep.calls, rep.timeouts, rep.late_hits), (1, 0, 0));
    let floor = ikari_testtime::ms(15).as_micros() as u32;
    assert!(
        rep.infer_micros >= floor && rep.wait_micros >= floor,
        "{rep:?}"
    );
    assert_eq!(rep.lm_deadline_micros, test_budget().max.as_micros() as u32);
}

#[test]
fn lm_report_without_prefetch_has_deadlines_only() {
    let (e, _mock) = engine(0);
    begin(&e, 1, false);
    let r = convert(&e, 1, READING, 0);
    let rep = r.lm_report.expect("lm_report is always returned");
    assert_ne!(rep.verdict, pb::LmVerdict::LmApplied as i32);
    assert_eq!((rep.calls, rep.wait_micros, rep.infer_micros), (0, 0, 0));
    assert!(rep.lm_deadline_micros > 0 && rep.convert_wait_micros > 0);
}

#[test]
fn page_reply_has_no_lm_report() {
    let (e, _mock) = engine(0);
    begin(&e, 1, false);
    let r = convert(&e, 1, READING, 0);
    let page = send(
        &e,
        envelope::Body::Page(pb::PageRequest {
            conversion_id: r.conversion_id,
            index: 1,
        }),
    );
    if let envelope::Body::PageReply(p) = page {
        assert!(p.lm_report.is_none());
    }
}

// ---- 取り消された先行計算の作り直し（ADR 0074）、切り分け用の数（#776）----

/// 締め切りに当たらない LM の予算（順序だけを確かめるテスト用）
fn ample_budget() -> LmBudget {
    LmBudget {
        max: rank_sync_limit(),
        ..test_budget()
    }
}

fn cached_entry(e: &Engine, reading: &str) -> Arc<CacheEntry> {
    lock_mutex(&e.inner.cache)
        .latest(sk(1), reading)
        .expect("a cached entry")
}

/// 作り直した結果に、LM つきで当たる
fn assert_hits_with_the_lm(e: &Engine, dir: &Path) {
    settle(e);
    let r = convert(e, 1, READING, 0);
    let line = last_convert_line(e, dir);
    assert!(r.lm_applied, "{line}");
    assert!(line.contains("cache=hit lm_applied=1"), "{line}");
}

/// 取り消しの印が立ち、まだ計算が止まっていない間に同じ読みに戻る
#[test]
fn going_back_while_the_prefetch_is_being_cancelled_computes_it_again() {
    let (e, mock, dir) = logged_engine_with_mock(0, ample_budget(), "again-cancelling");
    begin(&e, 1, false);
    mock.hold_while(|| {
        prefetch(&e, 1, READING, 0);
        wait_until(|| mock.calls.load(Ordering::Relaxed) == 1);
        let old = cached_entry(&e, READING);
        prefetch(&e, 1, "ひ", 0);
        assert!(old.is_computing(), "the worker is still inside the LM");
        assert!(old.is_lost(), "but its result will be thrown away");
        prefetch(&e, 1, READING, 0);
        assert!(!Arc::ptr_eq(&old, &cached_entry(&e, READING)));
        // 作り直しは取り消されていないので、もう一度来ても増えない
        let new = cached_entry(&e, READING);
        prefetch(&e, 1, READING, 0);
        assert!(Arc::ptr_eq(&new, &cached_entry(&e, READING)));
    });
    assert_hits_with_the_lm(&e, &dir);
    let _ = std::fs::remove_dir_all(dir);
}

/// 計算が止まって捨てられたあとに同じ読みに戻る
#[test]
fn going_back_after_the_prefetch_was_cancelled_computes_it_again() {
    let (e, mock, dir) = logged_engine_with_mock(0, ample_budget(), "again-cancelled");
    begin(&e, 1, false);
    mock.hold_while(|| {
        prefetch(&e, 1, READING, 0);
        wait_until(|| mock.calls.load(Ordering::Relaxed) == 1);
        prefetch(&e, 1, "ひ", 0);
    });
    settle(&e);
    let old = cached_entry(&e, READING);
    assert!(!old.is_computing() && old.is_lost());
    prefetch(&e, 1, READING, 0);
    assert!(!Arc::ptr_eq(&old, &cached_entry(&e, READING)));
    assert_hits_with_the_lm(&e, &dir);
    let _ = std::fs::remove_dir_all(dir);
}

/// `line` の注記のキー（出た順）
fn note_keys(line: &str) -> Vec<&str> {
    line.split_whitespace()
        .skip(5)
        .map(|t| t.split('=').next().unwrap())
        .collect()
}

#[cfg(unix)]
#[test]
fn convert_and_prefetch_lines_have_the_load_numbers() {
    let (e, dir) = logged_engine(0, test_budget(), "log-load");
    begin(&e, 1, false);
    prefetch_and_settle(&e, &dir, READING, 0);
    let done = log_lines(&e, &dir, "prefetch_done").remove(0);
    assert!(
        note_keys(&done).ends_with(&["queued_us", "cpu_us", "minflt", "majflt"]),
        "{done}"
    );
    // 当たったときは、その場の変換の所要がない
    convert(&e, 1, READING, 0);
    let hit = last_convert_line(&e, &dir);
    assert!(note_keys(&hit).contains(&"cpu_us"), "{hit}");
    assert!(!hit.contains("fallback_us="), "{hit}");
    convert(&e, 1, READING, 9);
    let miss = last_convert_line(&e, &dir);
    assert!(note_keys(&miss).contains(&"fallback_us"), "{miss}");
    let _ = std::fs::remove_dir_all(dir);
}

/// secure と分かっているセッションの要求は、成功も失敗も行を書かない（NFR-18）
#[test]
fn secure_requests_write_no_lines() {
    let (e, dir) = logged_engine(0, test_budget(), "log-secure-none");
    begin(&e, 1, true);
    prefetch(&e, 1, READING, 0);
    let r = convert(&e, 1, READING, 0);
    page(&e, r.conversion_id, 0);
    let bad = page(&e, r.conversion_id, u32::MAX);
    assert_eq!(error_code(&bad), ErrorCode::BadRequest);
    let commit = |conversion_id| {
        envelope::Body::Commit(pb::Commit {
            conversion_id,
            candidate_index: 0,
        })
    };
    let cancel = |conversion_id| envelope::Body::Cancel(pb::Cancel { conversion_id });
    send(&e, commit(r.conversion_id));
    let r = convert(&e, 1, READING, 0);
    send(&e, cancel(r.conversion_id));
    send(
        &e,
        envelope::Body::CommitText(pb::CommitText {
            session_id: 1,
            surface: READING.into(),
            ..Default::default()
        }),
    );
    let refused = send(
        &e,
        envelope::Body::Reconvert(pb::Reconvert {
            session_id: 1,
            surface: READING.into(),
            context: None,
            page_size: 0,
        }),
    );
    assert_eq!(error_code(&refused), ErrorCode::BadRequest);
    let kinds = [
        "begin_session",
        "prefetch",
        "prefetch_done",
        "lookahead_done",
        "ctx_change",
        "convert",
        "page",
        "commit",
        "cancel",
        "commit_text",
        "reconvert",
    ];
    for kind in kinds {
        let lines = log_lines(&e, &dir, kind);
        assert!(lines.is_empty(), "{kind}: {lines:?}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// 変換の番号やセッションを引けない要求は、secure かどうか分からないので、今までどおり行を書く
#[test]
fn requests_with_unknown_ids_are_still_logged() {
    let (e, dir) = logged_engine(0, test_budget(), "log-unknown-ids");
    begin(&e, 1, false);
    let id = convert(&e, 1, READING, 0).conversion_id + 100;
    assert_eq!(error_code(&page(&e, id, 0)), ErrorCode::UnknownConversion);
    send(&e, envelope::Body::Cancel(pb::Cancel { conversion_id: id }));
    let unknown = send(&e, convert_req(99, READING, 0, 0));
    assert_eq!(error_code(&unknown), ErrorCode::UnknownSession);
    let pages = log_lines(&e, &dir, "page");
    assert_eq!(pages.len(), 1, "{pages:?}");
    assert!(pages[0].contains("err=UNKNOWN_CONVERSION"), "{pages:?}");
    let cancels = log_lines(&e, &dir, "cancel");
    assert_eq!(cancels.len(), 1, "{cancels:?}");
    assert_eq!(note_keys(&cancels[0]), ["conv"]);
    let line = last_convert_line(&e, &dir);
    assert!(line.contains("err=UNKNOWN_SESSION session=99"), "{line}");
    let _ = std::fs::remove_dir_all(dir);
}

// ---- 先行計算を待つ間に、その場の変換を進めておく（#808）----

/// 先行計算の LM が `lm_ms`、その場の変換が `fallback_ms` かかり、Space から `wait_ms` 待つエンジン。
/// 先行計算は LM の中にいる
fn racing_engine(
    tag: &str,
    lm_ms: u64,
    fallback_ms: u64,
    wait_ms: u64,
) -> (Engine, Arc<MockLm>, PathBuf) {
    let dir = temp_dir(tag);
    let mock = MockLm::new(ikari_testtime::ms(lm_ms));
    let e = Engine::from_parts(EngineParts {
        stack: mock_stack(&mock, None),
        rebuild: None,
        data_dir: Some(dir.clone()),
        lm_requested: true,
        lm_budget: ample_budget(),
        convert_wait: ikari_testtime::ms(wait_ms),
        lock: None,
    });
    begin(&e, 1, false);
    prefetch_in_flight(&e, &mock, 1, READING, 0);
    *mock.slow_expired.lock().unwrap() = Some(ikari_testtime::ms(fallback_ms));
    (e, mock, dir)
}

fn timed_convert(e: &Engine) -> (pb::ConvertReply, Duration) {
    let started = Instant::now();
    let r = convert(e, 1, READING, 0);
    (r, started.elapsed())
}

/// 待ちと、その場の変換が重なる（足し算にならない）。LM を待つ長さは縮めない
#[test]
fn the_fallback_runs_while_waiting_for_a_slow_prefetch() {
    let (e, _mock, dir) = racing_engine("race-slow", 900, 150, 150);
    let (r, took) = timed_convert(&e);
    let line = last_convert_line(&e, &dir);
    assert!(line.contains("cache=wait_miss lm_applied=0"), "{line}");
    assert_eq!(surfaces(&r)[0], BASE_TOP);
    let (lower, upper) = (ikari_testtime::ms(150), ikari_testtime::ms(270));
    assert!(
        took >= lower && took < upper,
        "{}\n{line}",
        ikari_testtime::report(took, format_args!("{lower:?}..{upper:?}"))
    );
    // その場の変換の所要だけで、LM を待った残りは含まない
    assert!(line.contains(" fallback_us="), "{line}");
    let _ = std::fs::remove_dir_all(dir);
}

/// 候補、順位、区切りは、先行計算なしのその場の変換と同じ
#[test]
fn the_early_fallback_gives_the_same_candidates() {
    let (e, _mock, dir) = racing_engine("race-same", 600, 0, 30);
    let (raced, _) = timed_convert(&e);
    assert!(!raced.lm_applied);
    let (plain, _mock) = engine(0);
    begin(&plain, 1, false);
    let expected = convert(&plain, 1, READING, 0);
    assert_eq!(raced.candidates, expected.candidates);
    assert_eq!(
        (raced.has_next, raced.confident),
        (expected.has_next, expected.confident)
    );
    let pages = |e: &Engine, id| match page(e, id, 1) {
        envelope::Body::PageReply(p) => p.candidates,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        pages(&e, raced.conversion_id),
        pages(&plain, expected.conversion_id)
    );
    let segments = |r: &pb::ConvertReply| r.layout.as_ref().unwrap().segments.clone();
    assert_eq!(segments(&raced), segments(&expected));
    let _ = std::fs::remove_dir_all(dir);
}

/// LM つきの結果が先に届いたら、その場の変換の終わりを待たずに返す
#[test]
fn the_prefetch_wins_when_it_is_ready_first() {
    let (e, _mock, dir) = racing_engine("race-lm-first", 20, 900, 300);
    let (r, took) = timed_convert(&e);
    let line = last_convert_line(&e, &dir);
    assert!(line.contains("cache=wait_hit lm_applied=1"), "{line}");
    assert!(r.lm_applied);
    assert_eq!(surfaces(&r)[0], BOOSTED);
    let upper = ikari_testtime::ms(600);
    assert!(
        took < upper,
        "{}",
        ikari_testtime::report(took, format_args!("< {upper:?}"))
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// 並んで走ったその場の変換の締め切り切れを、先行計算の LM の時間切れに数えない
#[test]
fn a_parallel_fallback_does_not_spoil_the_prefetch_lm_flag() {
    let (e, _mock, dir) = racing_engine("race-flag", 200, 0, 30);
    let (first, _) = timed_convert(&e);
    assert!(!first.lm_applied);
    assert_hits_with_the_lm(&e, &dir);
    let done = log_lines(&e, &dir, "prefetch_done").remove(0);
    assert!(done.contains("lm_applied=1 lm_calls=1 "), "{done}");
    let _ = std::fs::remove_dir_all(dir);
}

/// 別のスレッドで Convert し、その途中で `during` を行う。Convert が止まったまま戻らなければ、試験を失敗させる
/// （上限つきで待つ。止まったスレッドはエンジンごと置き去りにする）
fn convert_without_hanging(
    e: Engine,
    during: impl FnOnce(&Engine),
) -> (Arc<Engine>, pb::ConvertReply, Duration) {
    let e = Arc::new(e);
    let (tx, rx) = std::sync::mpsc::channel();
    let converting = Arc::clone(&e);
    std::thread::spawn(move || {
        let made = timed_convert(&converting);
        drop(converting);
        let _ = tx.send(made);
    });
    during(&e);
    match rx.recv_timeout(rank_sync_limit()) {
        Ok((r, took)) => (e, r, took),
        Err(err) => {
            // 落とすと、止まっているワーカーの終わりを待ってしまう
            std::mem::forget(e);
            panic!("Convert did not return: {err}");
        }
    }
}

/// 競走の途中で先行計算が捨てられたら、待ちの上限まで待たずに、その場の変換を返す
#[test]
fn an_abandoned_prefetch_ends_the_race_with_the_fallback() {
    // その場の変換が、捨てられたあとに終わる場合と、先に終わっている（ことが多い）場合
    for fallback_ms in [300, 0] {
        let (e, mock, dir) = racing_engine("race-abandoned", 900, fallback_ms, 4000);
        let (e, r, took) = convert_without_hanging(e, |e| {
            // その場の変換が始まってから捨てる
            wait_until(|| mock.slow_expired.lock().unwrap().is_none());
            lock_mutex(&e.inner.cache).clear();
        });
        let line = last_convert_line(&e, &dir);
        assert!(line.contains("cache=wait_miss lm_applied=0"), "{line}");
        assert_eq!(surfaces(&r)[0], BASE_TOP);
        let upper = ikari_testtime::ms(2000);
        assert!(
            took < upper,
            "{}",
            ikari_testtime::report(took, format_args!("< {upper:?}"))
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// 別のスレッドのその場の変換が panic しても、待っている Convert は起き、自分のスレッドでやり直して返す
#[test]
fn a_panicking_fallback_thread_is_retried_on_the_request_thread() {
    let (e, mock, dir) = racing_engine("race-panic", 900, 0, 30);
    mock.panic_expired.store(true, Ordering::Release);
    let (e, r, took) = convert_without_hanging(e, |_| {});
    assert!(
        !mock.panic_expired.load(Ordering::Acquire),
        "the panic happened"
    );
    let line = last_convert_line(&e, &dir);
    assert!(line.contains("cache=wait_miss lm_applied=0"), "{line}");
    assert_eq!(surfaces(&r)[0], BASE_TOP);
    // 先行計算の終わり（900ms）で起きたのではない
    let upper = ikari_testtime::ms(600);
    assert!(
        took < upper,
        "{}",
        ikari_testtime::report(took, format_args!("< {upper:?}"))
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// 製品の既定の待ち（倍率なし。`racing_engine` が倍率を掛ける）
const DEFAULT_WAIT_MS: u64 = settings::DEFAULT_CONVERT_WAIT_MS as u64;

/// 確信度の閾値が、返事の `lm_applied` で選ばれているか
fn assert_confident_follows(r: &pb::ConvertReply, line: &str) {
    let gap: i32 = line
        .split_whitespace()
        .find_map(|t| t.strip_prefix("gap="))
        .and_then(|g| g.parse().ok())
        .expect("two candidates or more");
    assert_eq!(
        r.confident,
        crate::convert::is_confident(gap, r.lm_applied),
        "{line}"
    );
}

/// 既定の待ち（100ms）より前: 辞書だけの変換が先にできていても待ち、届いた LM つきを返す
#[test]
fn within_the_wait_the_lm_result_is_used_even_if_the_dictionary_is_first() {
    let (e, _mock, dir) = racing_engine("order-within", 40, 0, DEFAULT_WAIT_MS);
    let (e, r, took) = convert_without_hanging(e, |_| {});
    let line = last_convert_line(&e, &dir);
    assert!(line.contains("cache=wait_hit lm_applied=1"), "{line}");
    assert!(r.lm_applied);
    assert_eq!(surfaces(&r)[0], BOOSTED);
    assert_confident_follows(&r, &line);
    let lower = ikari_testtime::ms(40);
    assert!(
        took >= lower,
        "{}",
        ikari_testtime::report(took, format_args!(">= {lower:?}"))
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// 待ちを過ぎて、辞書だけの変換が先にできた: それを返す。LM があとから届いても、返したものは変えない
#[test]
fn after_the_wait_the_dictionary_is_used_when_it_is_first() {
    let (e, _mock, dir) = racing_engine("order-dictionary", 900, 250, DEFAULT_WAIT_MS);
    let (e, r, took) = convert_without_hanging(e, |_| {});
    let line = last_convert_line(&e, &dir);
    assert!(line.contains("cache=wait_miss lm_applied=0"), "{line}");
    assert!(!r.lm_applied);
    assert_eq!(surfaces(&r)[0], BASE_TOP);
    assert_eq!(
        r.lm_report.as_ref().unwrap().verdict,
        pb::LmVerdict::LmPrefetchLate as i32
    );
    assert_confident_follows(&r, &line);
    let (lower, upper) = (ikari_testtime::ms(250), ikari_testtime::ms(600));
    assert!(
        took >= lower && took < upper,
        "{}",
        ikari_testtime::report(took, format_args!("{lower:?}..{upper:?}"))
    );
    settle(&e);
    let envelope::Body::PageReply(again) = page(&e, r.conversion_id, 0) else {
        panic!("a page reply");
    };
    assert_eq!(again.candidates, r.candidates);
    let _ = std::fs::remove_dir_all(dir);
}

/// 待ちを過ぎて、LM つきの結果が先に届いた: 辞書だけの変換の終わりを待たずに、それを返す
#[test]
fn after_the_wait_the_lm_result_is_used_when_it_is_first() {
    let (e, _mock, dir) = racing_engine("order-lm", 250, 900, DEFAULT_WAIT_MS);
    let (e, r, took) = convert_without_hanging(e, |_| {});
    let line = last_convert_line(&e, &dir);
    assert!(line.contains("cache=wait_hit lm_applied=1"), "{line}");
    assert!(r.lm_applied);
    assert_eq!(surfaces(&r)[0], BOOSTED);
    assert_confident_follows(&r, &line);
    let (lower, upper) = (ikari_testtime::ms(250), ikari_testtime::ms(600));
    assert!(
        took >= lower && took < upper,
        "{}",
        ikari_testtime::report(took, format_args!("{lower:?}..{upper:?}"))
    );
    let _ = std::fs::remove_dir_all(dir);
}
