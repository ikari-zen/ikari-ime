//! セッション、確定、学習の保存、確定履歴

use super::*;
use crate::workers::SaveWork;

#[test]
fn commit_learns_and_end_session_saves() {
    let dir = temp_dir("learn");
    let mock = MockLm::new(Duration::ZERO);
    let path = dir.join("learning.tsv");
    let e = engine_with(&mock, Some(&path));
    begin(&e, 1, false);
    let r = convert(&e, 1, READING, 0);
    let index = surfaces(&r).iter().position(|s| *s == BOOSTED).unwrap();
    let ack = send(
        &e,
        envelope::Body::Commit(pb::Commit {
            conversion_id: r.conversion_id,
            candidate_index: index as u32,
        }),
    );
    assert!(matches!(ack, envelope::Body::Ack(_)));
    assert!(!e.inner.stack().learning.as_ref().unwrap().is_empty());
    assert!(
        !path.exists(),
        "saving is deferred to the 5 second timer or EndSession"
    );
    // 確定した変換はもう引けない
    assert_eq!(
        error_code(&page(&e, r.conversion_id, 0)),
        ErrorCode::UnknownConversion
    );
    // 確定は履歴になる
    assert_eq!(lock_mutex(&e.inner.sessions)[&sk(1)].history.len(), 1);
    // 範囲外の候補
    let r2 = convert(&e, 1, READING, 1);
    let bad = send(
        &e,
        envelope::Body::Commit(pb::Commit {
            conversion_id: r2.conversion_id,
            candidate_index: 9999,
        }),
    );
    assert_eq!(error_code(&bad), ErrorCode::BadRequest);

    send(
        &e,
        envelope::Body::EndSession(pb::EndSession { session_id: 1 }),
    );
    // 書くのは見回りのスレッド（EndSession の返事は待たない）
    wait_until(|| path.exists());
    let reopened = LearningStore::open(&path).unwrap();
    assert!(!reopened.is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn dropping_the_engine_saves_pending_learning() {
    let dir = temp_dir("drop-save");
    let mock = MockLm::new(Duration::ZERO);
    let path = dir.join("learning.tsv");
    let e = engine_with(&mock, Some(&path));
    begin(&e, 1, false);
    let r = convert(&e, 1, READING, 0);
    send(
        &e,
        envelope::Body::Commit(pb::Commit {
            conversion_id: r.conversion_id,
            candidate_index: 0,
        }),
    );
    assert!(!path.exists());
    drop(e);
    assert!(path.exists());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_save_timer_writes_after_the_interval() {
    let dir = temp_dir("timer");
    let mock = MockLm::new(Duration::ZERO);
    let path = dir.join("learning.tsv");
    let e = engine_with(&mock, Some(&path));
    begin(&e, 1, false);
    let r = convert(&e, 1, READING, 0);
    send(
        &e,
        envelope::Body::Commit(pb::Commit {
            conversion_id: r.conversion_id,
            candidate_index: 0,
        }),
    );
    // 5 秒待たずに、最後の保存を過去にして後始末を 1 回回す
    lock_mutex(&e.inner.save).last_save = Instant::now() - SAVE_INTERVAL - Duration::from_secs(1);
    e.inner.tick();
    // 書くのは保存のスレッド
    wait_until(|| path.exists());
    assert!(!lock_mutex(&e.inner.save).dirty);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn end_session_drops_its_conversions_and_cache() {
    let (e, _mock) = engine(0);
    begin(&e, 1, false);
    prefetch(&e, 1, READING, 0);
    let r = convert(&e, 1, READING, 0);
    send(
        &e,
        envelope::Body::EndSession(pb::EndSession { session_id: 1 }),
    );
    assert_eq!(lock_mutex(&e.inner.cache).len(), 0);
    assert_eq!(
        error_code(&page(&e, r.conversion_id, 0)),
        ErrorCode::UnknownConversion
    );
    assert_eq!(
        error_code(&send(&e, convert_req(1, READING, 0, 0))),
        ErrorCode::UnknownSession
    );
}

#[test]
fn cancel_forgets_the_conversion() {
    let (e, _mock) = engine(0);
    begin(&e, 1, false);
    let r = convert(&e, 1, READING, 0);
    send(
        &e,
        envelope::Body::Cancel(pb::Cancel {
            conversion_id: r.conversion_id,
        }),
    );
    assert_eq!(
        error_code(&page(&e, r.conversion_id, 0)),
        ErrorCode::UnknownConversion
    );
}

#[test]
fn commit_text_feeds_the_history_up_to_its_char_limit() {
    let (e, _mock) = engine(0);
    *e.inner.limits.write().unwrap() = crate::context_limits::ContextLimits {
        history_max_chars: 30,
        ..Default::default()
    };
    begin(&e, 1, false);
    for i in 0..40 {
        send(
            &e,
            envelope::Body::CommitText(pb::CommitText {
                session_id: 1,
                reading: "あ".into(),
                surface: format!("文{i}"),
            }),
        );
    }
    let sessions = lock_mutex(&e.inner.sessions);
    let history = &sessions[&sk(1)].history;
    let total: usize = history.iter().map(|c| c.surface.chars().count()).sum();
    assert!(total <= 30 && history.len() < 40, "{total}");
    assert_eq!(history.last().unwrap().surface, "文39");
    drop(sessions);
    let too_long = send(
        &e,
        envelope::Body::CommitText(pb::CommitText {
            session_id: 1,
            reading: "あ".repeat(MAX_READING_CHARS + 1),
            surface: "x".into(),
        }),
    );
    assert_eq!(error_code(&too_long), ErrorCode::BadRequest);
}

#[test]
fn history_is_the_left_context_when_the_surrounding_text_is_unavailable() {
    let stack = mock_stack(&MockLm::new(Duration::ZERO), None);
    let history = vec![
        ikari_core::Commit {
            reading: "あ".into(),
            surface: "今日は".into(),
        },
        ikari_core::Commit {
            reading: "い".into(),
            surface: "晴れ".into(),
        },
    ];
    let unavailable = pb::SurroundingText {
        left: "ignored".into(),
        right: String::new(),
        available: false,
    };
    let carry = crate::context_limits::ContextLimits::DEFAULT.carry;
    let ctx = Inner::build_context(&stack, false, history.clone(), Some(&unavailable), &carry);
    assert_eq!(ctx.left_text, "今日は晴れ");
    assert_eq!(ctx.history.len(), 2);
    let available = pb::SurroundingText {
        left: "本文".into(),
        right: "後ろ".into(),
        available: true,
    };
    let ctx = Inner::build_context(&stack, false, history.clone(), Some(&available), &carry);
    assert_eq!(
        (ctx.left_text.as_str(), ctx.right_text.as_str()),
        ("本文", "後ろ")
    );
    let ctx = Inner::build_context(&stack, true, history, Some(&available), &carry);
    assert!(ctx.secure && ctx.left_text.is_empty() && ctx.history.is_empty());
}

#[test]
fn char_helpers_cut_on_char_boundaries() {
    assert_eq!(tail_chars("あいうえお", 2), "えお");
    assert_eq!(tail_chars("あい", 5), "あい");
    assert_eq!(tail_chars("", 3), "");
    assert_eq!(head_chars("あいうえお", 2), "あい");
    assert_eq!(head_chars("あい", 5), "あい");
    assert!(char_count_exceeds("あい", 1));
    assert!(!char_count_exceeds("あい", 2));
}

#[test]
fn user_data_change_rebuilds_the_stack_and_keeps_the_learning_store() {
    let dir = temp_dir("reload");
    let mock = MockLm::new(Duration::ZERO);
    let learning_path = dir.join("learning.tsv");
    let rebuilds = Arc::new(AtomicUsize::new(0));
    let rebuild: StackBuilder = {
        let (mock, rebuilds, learning_path) =
            (mock.clone(), rebuilds.clone(), learning_path.clone());
        Box::new(move |reuse| {
            rebuilds.fetch_add(1, Ordering::Relaxed);
            let mut stack = mock_stack(&mock, Some(&learning_path));
            if let Some(store) = &reuse.learning {
                stack.learning = Some(Arc::clone(store));
            }
            Ok(stack)
        })
    };
    let e = Engine::from_parts(EngineParts {
        stack: mock_stack(&mock, Some(&learning_path)),
        rebuild: Some(rebuild),
        data_dir: Some(dir.clone()),
        lm_requested: true,
        lm_budget: LmBudget::default(),
        convert_wait: DEFAULT_CONVERT_WAIT,
        lock: None,
    });
    begin(&e, 1, false);
    let before = e.inner.stack().learning.clone().unwrap();
    let force_check = |e: &Engine| {
        let watch = e.inner.watch.as_ref().unwrap();
        lock_mutex(watch).last_check = Instant::now() - DATA_CHECK_INTERVAL * 2;
    };
    // 変更がなければ組み立て直さない
    force_check(&e);
    e.inner.tick();
    assert_eq!(rebuilds.load(Ordering::Relaxed), 0);
    // 1 秒に 1 回まで。変換の経路は確認も組み立て直しもしない（見回りの `tick` だけが見る）
    convert(&e, 1, READING, 0);
    assert_eq!(rebuilds.load(Ordering::Relaxed), 0);
    std::fs::write(UserDir::new(&dir).user_dict_tsv(), "ひんし\t品詞\t名詞\n").unwrap();
    e.inner.tick();
    assert_eq!(
        rebuilds.load(Ordering::Relaxed),
        0,
        "checked within the last second"
    );
    force_check(&e);
    e.inner.tick();
    assert_eq!(rebuilds.load(Ordering::Relaxed), 1);
    assert!(Arc::ptr_eq(
        &before,
        e.inner.stack().learning.as_ref().unwrap()
    ));
    // 同じ内容のまま確認しても、組み立て直さない
    force_check(&e);
    e.inner.tick();
    assert_eq!(rebuilds.load(Ordering::Relaxed), 1);
    // プロファイルの変更も検出する
    std::fs::write(UserDir::new(&dir).profile_tsv(), "it\toften\n").unwrap();
    force_check(&e);
    e.inner.tick();
    assert_eq!(rebuilds.load(Ordering::Relaxed), 2);
    drop(e);
    let _ = std::fs::remove_dir_all(dir);
}

/// 学習を 1 件持ち、まだ保存していないエンジン
fn engine_with_unsaved_learning(tag: &str) -> (Engine, PathBuf, PathBuf) {
    let dir = temp_dir(tag);
    let path = dir.join("learning.tsv");
    let e = engine_with(&MockLm::new(Duration::ZERO), Some(&path));
    begin(&e, 1, false);
    commit_first(&e, 1, READING);
    assert!(!path.exists());
    (e, dir, path)
}

fn end_session(e: &Engine) {
    send(
        e,
        envelope::Body::EndSession(pb::EndSession { session_id: 1 }),
    );
}

/// 書き込みが終わらない間も、EndSession と次の要求は返る
#[test]
fn requests_after_end_session_do_not_wait_for_the_save() {
    let (e, dir, path) = engine_with_unsaved_learning("end-no-wait");
    std::thread::scope(|scope| {
        // 書き込みの最中のまねをする（書き込みはこの錠の中で行う）
        let writing = lock_mutex(&e.inner.save_io);
        let (done, answered) = std::sync::mpsc::channel();
        let e = &e;
        scope.spawn(move || {
            end_session(e);
            begin(e, 2, false);
            convert(e, 2, READING, 0);
            let _ = done.send(());
        });
        // 上限は、待ってしまう不具合のときに固まらないためだけのもの
        let answered = answered.recv_timeout(rank_sync_limit());
        assert!(!path.exists(), "the save is still blocked");
        drop(writing);
        assert!(answered.is_ok(), "the requests waited for the save");
    });
    wait_until(|| path.exists());
    let _ = std::fs::remove_dir_all(dir);
}

/// 書いていない学習があり、保存の間隔が過ぎた状態にする
fn make_save_due(e: &Engine) {
    let mut state = lock_mutex(&e.inner.save);
    state.dirty = true;
    state.last_save = Instant::now() - SAVE_INTERVAL - Duration::from_secs(1);
}

/// 書き込みが終わらない間も、見回りは止まらない
#[test]
fn the_tick_does_not_wait_for_the_save() {
    let (e, dir, path) = engine_with_unsaved_learning("tick-no-wait");
    std::thread::scope(|scope| {
        let writing = lock_mutex(&e.inner.save_io);
        make_save_due(&e);
        let (done, ticked) = std::sync::mpsc::channel();
        let e = &e;
        scope.spawn(move || {
            e.inner.tick();
            e.inner.tick();
            let _ = done.send(());
        });
        // 上限は、待ってしまう不具合のときに固まらないためだけのもの
        let ticked = ticked.recv_timeout(rank_sync_limit());
        assert!(!path.exists(), "the save is still blocked");
        drop(writing);
        assert!(ticked.is_ok(), "the tick waited for the save");
    });
    wait_until(|| path.exists());
    let _ = std::fs::remove_dir_all(dir);
}

/// 保存が長引いた間に見回りが出した依頼では、終わった直後に続けて書かない（書く回数を増やさない）
#[test]
fn a_due_save_is_checked_again_before_writing() {
    let (e, dir, path) = engine_with_unsaved_learning("due-again");
    // 自動の保存と競わないよう、スレッドは止めて手で回す
    e.inner.stop();
    lock_mutex(&e.inner.save).last_save = Instant::now();
    e.inner.run_save_work(SaveWork::Due);
    assert!(!path.exists());
    assert!(lock_mutex(&e.inner.save).dirty);
    // EndSession の依頼は間隔を見ない
    e.inner.run_save_work(SaveWork::Requested);
    assert!(path.exists());
    assert!(!lock_mutex(&e.inner.save).dirty);
    // 間隔が過ぎていれば書く
    std::fs::remove_file(&path).unwrap();
    make_save_due(&e);
    e.inner.run_save_work(SaveWork::Due);
    assert!(path.exists());
    drop(e);
    let _ = std::fs::remove_dir_all(dir);
}

/// 保存が失敗しても、学習は書いていないまま残り、次の試しは保存の間隔のあとになる（毎回すぐ再試行しない）
#[test]
fn a_failed_save_waits_for_the_interval_before_retrying() {
    let (e, dir, path) = engine_with_unsaved_learning("save-fail-retry");
    // 自動の保存と競わないよう、スレッドは止めて手で回す
    e.inner.stop();
    // 保存先がディレクトリだと、書き込みは失敗する
    std::fs::create_dir(&path).unwrap();
    make_save_due(&e);
    e.inner.run_save_work(SaveWork::Due);
    assert!(
        lock_mutex(&e.inner.save).dirty,
        "the learning is still unsaved"
    );
    assert!(
        !e.inner.save_is_due(),
        "a failed save must not be retried at once"
    );
    // 間隔が過ぎれば、また試す
    lock_mutex(&e.inner.save).last_save = Instant::now() - SAVE_INTERVAL - Duration::from_secs(1);
    assert!(e.inner.save_is_due());
    drop(e);
    let _ = std::fs::remove_dir_all(dir);
}

/// 保存中に確定と EndSession が来て、そのままエンジンが落ちても、保存は 1 つずつ走り、確定を失わない
#[test]
fn a_commit_during_a_save_is_written_before_the_engine_is_gone() {
    // EndSession があると保存のスレッドか `Drop` が、なければ `Drop` が、残りを書く
    for ends_session in [true, false] {
        let (e, dir, path) = engine_with_unsaved_learning("commit-while-saving");
        let store = e.inner.stack().learning.clone().unwrap();
        let (written_tx, written) = std::sync::mpsc::channel();
        let (proceed_tx, proceed) = std::sync::mpsc::channel::<()>();
        *lock_mutex(&e.inner.after_save_write) = Some(Box::new(move || {
            let _ = written_tx.send(());
            let _ = proceed.recv_timeout(rank_sync_limit());
        }));
        end_session(&e);
        // 1 回目の中身を書き終え、保存のスレッドがまだ終えていない
        written.recv_timeout(rank_sync_limit()).unwrap();
        assert!(e.inner.save_io.try_lock().is_err(), "one save at a time");
        assert!(!lock_mutex(&e.inner.save).dirty);
        begin(&e, 1, false);
        commit_first(&e, 1, "ひんし");
        assert!(lock_mutex(&e.inner.save).dirty);
        if ends_session {
            end_session(&e);
        }
        let first = LearningStore::open(&path).unwrap().records();
        assert_ne!(first, store.records(), "the commit missed the first save");
        proceed_tx.send(()).unwrap();
        drop(e);
        assert_eq!(
            LearningStore::open(&path).unwrap().records(),
            store.records()
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// `Shutdown` の返事は、保存のスレッドの途中の保存と、そのあとの確定の保存が終わってから返る
/// （macOS の殻は、返事を送ってからプロセスを終わらせる）
#[test]
fn shutdown_replies_after_the_running_save_and_the_rest() {
    let (e, dir, path) = engine_with_unsaved_learning("shutdown-while-saving");
    let store = e.inner.stack().learning.clone().unwrap();
    let (written_tx, written) = std::sync::mpsc::channel();
    let (proceed_tx, proceed) = std::sync::mpsc::channel::<()>();
    *lock_mutex(&e.inner.after_save_write) = Some(Box::new(move || {
        let _ = written_tx.send(());
        let _ = proceed.recv_timeout(rank_sync_limit());
    }));
    end_session(&e);
    written.recv_timeout(rank_sync_limit()).unwrap();
    begin(&e, 1, false);
    commit_first(&e, 1, "ひんし");
    std::thread::scope(|scope| {
        let shutdown = scope.spawn(|| {
            send(&e, envelope::Body::Shutdown(pb::Shutdown::default()));
            // 返事の時点のファイル（このあとプロセスが終わっても残るもの）
            LearningStore::open(&path).unwrap().records()
        });
        proceed_tx.send(()).unwrap();
        assert_eq!(shutdown.join().unwrap(), store.records());
    });
    assert!(!lock_mutex(&e.inner.save).dirty);
    drop(e);
    let _ = std::fs::remove_dir_all(dir);
}

/// EndSession の保存が始まる前にエンジンが落ちても、学習を失わない
#[test]
fn dropping_the_engine_right_after_end_session_keeps_the_learning() {
    let (e, dir, path) = engine_with_unsaved_learning("end-drop");
    end_session(&e);
    drop(e);
    assert!(!LearningStore::open(&path).unwrap().is_empty());

    // 見回りのスレッドが依頼を見る前に止まった順
    let (e, dir2, path) = engine_with_unsaved_learning("end-drop-stopped");
    e.inner.stop();
    e.inner.request_save();
    assert!(lock_mutex(&e.inner.save).dirty);
    drop(e);
    assert!(!LearningStore::open(&path).unwrap().is_empty());
    for dir in [dir, dir2] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[test]
fn a_save_writes_one_line_with_numbers() {
    let t = Real::new();
    begin(t.e(), 1, false);
    commit_first(t.e(), 1, "いかり");
    t.e().inner.save_now();
    let log = t.log();
    let line = log
        .lines()
        .find(|l| l.split_whitespace().nth(1) == Some("save"))
        .unwrap_or_else(|| panic!("no save line in {log}"));
    let numbers: Vec<(&str, u64)> = line
        .split_whitespace()
        .skip(5)
        .map(|t| t.split_once('=').unwrap())
        .map(|(k, v)| (k, v.parse().unwrap()))
        .collect();
    let keys: Vec<&str> = numbers.iter().map(|(k, _)| *k).collect();
    assert_eq!(keys, ["rows", "bytes", "pruned", "us"], "{line}");
    assert!(numbers[0].1 > 0 && numbers[1].1 > 0, "{line}");
    // 変わっていなければ書かず、行も増えない
    t.e().inner.save_now();
    assert_eq!(count_lines(&t.log(), " save "), 1);
}

/// 同じ ID で secure が変わったら、前の変換と先行計算を引けない（どちら向きでも）
#[test]
fn changing_secure_drops_the_conversions_and_the_cache() {
    for secure in [false, true] {
        let (e, _mock) = engine(0);
        begin(&e, 1, secure);
        prefetch(&e, 1, READING, 0);
        let r = convert(&e, 1, READING, 0);
        // 変わらなければ残る
        begin(&e, 1, secure);
        assert!(matches!(
            page(&e, r.conversion_id, 0),
            envelope::Body::PageReply(_)
        ));
        begin(&e, 1, !secure);
        assert_eq!(
            error_code(&page(&e, r.conversion_id, 0)),
            ErrorCode::UnknownConversion
        );
        assert_eq!(lock_mutex(&e.inner.cache).len(), 0);
    }
}

/// 製品の既定の記録の重み（1 位の確定は数えず、`last_day` だけ更新する）にして、確定の記録で保存が要るかを見る
fn use_product_record_policy(e: &Engine) {
    let stack = e.inner.stack();
    stack
        .learning
        .as_ref()
        .unwrap()
        .set_record_policy(RecordPolicy::default());
}

fn commit_top(e: &Engine, session: u64, reading: &str) {
    let conv = convert(e, session, reading, 0);
    let r = send(
        e,
        envelope::Body::Commit(pb::Commit {
            conversion_id: conv.conversion_id,
            candidate_index: 0,
        }),
    );
    assert!(matches!(r, envelope::Body::Ack(_)), "{r:?}");
}

/// 何も変わらない確定（1 位のまま、同じ日）は dirty を立てず、EndSession も書かない。変わる確定では立つ
#[test]
fn an_unchanged_top_commit_does_not_mark_dirty_or_save() {
    let dir = temp_dir("unchanged-top");
    let path = dir.join("learning.tsv");
    let e = engine_with(&MockLm::new(Duration::ZERO), Some(&path));
    use_product_record_policy(&e);
    begin(&e, 1, false);
    // 記録のない 1 位の確定は何も作らない
    commit_top(&e, 1, READING);
    assert!(!lock_mutex(&e.inner.save).dirty);
    // 1 位以外の確定は行を作る（dirty）
    commit_first(&e, 1, READING);
    assert!(lock_mutex(&e.inner.save).dirty);
    e.inner.run_save_work(SaveWork::Requested);
    assert!(path.exists());
    assert!(!lock_mutex(&e.inner.save).dirty);
    // 同じ日の 1 位の確定: 行の内容は変わらない
    std::fs::remove_file(&path).unwrap();
    commit_top(&e, 1, READING);
    assert!(!lock_mutex(&e.inner.save).dirty);
    // EndSession の保存の依頼も、書くものがないので書かない
    end_session(&e);
    e.inner.run_save_work(SaveWork::Requested);
    assert!(!path.exists(), "nothing changed, nothing written");
    let _ = std::fs::remove_dir_all(dir);
}
