//! ログには種類、所要時間、文節の数、区切り直しの向きだけを書く（ADR 0006 §5.3。NFR-19）。

use super::commit::commit_body;
use super::resize::{remove_body, resize_body};
use super::segment_page::{choice, seg_page, two_segments, two_segments_without_lookahead};
use super::*;

#[test]
fn segment_log_lines_have_counts_and_directions_but_never_text() {
    let dir = temp_dir("seg-log");
    let mock = MockLm::new(Duration::ZERO);
    let stack = mock_stack(&mock, None);
    let seam = MockSeam::new(Arc::clone(&stack.converter));
    let e = Engine::from_parts_seam(
        EngineParts {
            stack,
            rebuild: None,
            data_dir: Some(dir.clone()),
            lm_requested: true,
            lm_budget: LmBudget::default(),
            convert_wait: DEFAULT_CONVERT_WAIT,
            lock: None,
        },
        Some(seam.clone()),
    );
    let r = two_segments(&e, &seam);
    let id = r.conversion_id;
    let _ = seg_page(&e, id, 1, 0);
    let shrunk = send(&e, resize_body(id, 0, 0, -1, vec![]));
    assert!(matches!(shrunk, envelope::Body::SegmentLayout(_)));
    let grown = send(&e, resize_body(id, 1, 0, 1, vec![]));
    assert!(matches!(grown, envelope::Body::SegmentLayout(_)));
    send(&e, commit_body(id, 2, vec![choice(1), choice(0)]));
    let _ = send(
        &e,
        envelope::Body::Reconvert(pb::Reconvert {
            session_id: 1,
            surface: READING.into(),
            context: None,
            page_size: 0,
        }),
    );
    drop(e);
    let log = std::fs::read_to_string(dir.join("logs").join("engine.log")).unwrap();
    let line = |kind: &str| -> String {
        log.lines()
            .find(|l| l.contains(&format!(" {kind} ")))
            .unwrap_or_else(|| panic!("no {kind} line in {log}"))
            .to_owned()
    };
    assert!(line("convert").contains("segments=2 cache="), "{log}");
    assert!(line("segment_page").contains("err=-"), "{log}");
    let resizes: Vec<&str> = log
        .lines()
        .filter(|l| l.contains(" resize_segment "))
        .collect();
    assert!(resizes[0].ends_with("segments=2 dir=shrink"), "{log}");
    assert!(resizes[1].ends_with("segments=2 dir=expand"), "{log}");
    assert!(line("commit_segments").contains("err=-"), "{log}");
    // 再変換も同じ読みなので、モックは同じ位置で区切る
    assert!(line("reconvert").ends_with("segments=2"), "{log}");
    for secret in [READING, "ひん", BASE_TOP, BOOSTED, "#"] {
        assert!(!log.contains(secret), "{secret} leaked into the log: {log}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// secure のセッションの変換は、番号だけで来る文節の要求の行も書かない（成功も失敗も）
#[test]
fn secure_segment_requests_write_no_lines() {
    let dir = temp_dir("seg-log-secure");
    let mock = MockLm::new(Duration::ZERO);
    let stack = mock_stack(&mock, None);
    let seam = MockSeam::new(Arc::clone(&stack.converter));
    let e = Engine::from_parts_seam(
        EngineParts {
            stack,
            rebuild: None,
            data_dir: Some(dir.clone()),
            lm_requested: true,
            lm_budget: LmBudget::default(),
            convert_wait: DEFAULT_CONVERT_WAIT,
            lock: None,
        },
        Some(seam.clone()),
    );
    let id = two_segments_without_lookahead(&e, &seam).conversion_id;
    let _ = seg_page(&e, id, 1, 0);
    let resized = send(&e, resize_body(id, 0, 0, -1, vec![]));
    assert!(matches!(resized, envelope::Body::SegmentLayout(_)));
    let stale = send(&e, resize_body(id, 0, 0, -1, vec![]));
    assert_eq!(error_code(&stale), ErrorCode::StaleLayout);
    let _ = send(&e, remove_body(id, 1, 0, 1));
    // 数の合わない選択は断られ、変換は残る
    let bad = send(&e, commit_body(id, 0, vec![]));
    assert!(matches!(bad, envelope::Body::Error(_)), "{bad:?}");
    let id = convert(&e, 1, READING, 0).conversion_id;
    let done = send(&e, commit_body(id, 0, vec![choice(0), choice(0)]));
    assert!(matches!(done, envelope::Body::Ack(_)), "{done:?}");
    drop(e);
    let log = std::fs::read_to_string(dir.join("logs").join("engine.log")).unwrap_or_default();
    for kind in [
        "convert",
        "segment_page",
        "resize_segment",
        "remove_segments",
        "commit_segments",
    ] {
        assert!(!log.contains(&format!(" {kind} ")), "{kind}: {log}");
    }
    let _ = std::fs::remove_dir_all(dir);
}
