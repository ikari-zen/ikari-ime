//! オフラインリソース導入・更新・復旧・rebuild 再選択のテスト（ADR 0058、ADR 0080 §3.2、#246）。

use std::collections::BTreeMap;

use ikari_core::{EMOJI_TSV_FILE_NAME, POSTAL_TSV_FILE_NAME};
use ikari_resource::{
    BundleOutcome, Component, ComponentKind, Created, FileEntry, InboxStatus, Journal, JournalOp,
    JournalStage, MANIFEST_FILE_NAME, Manifest, Origin, REASON_FILE_NAME, REJECTED_DIR_NAME,
    ResourceError, SupportedFormats, ZENZ_SMALL_FILE_NAME, sha256_file, sha256_reader,
};

use super::*;
use crate::data_location::{DataLocations, LocationKind};
use crate::model_import::INBOX_DIR_NAME;
use crate::resource_inbox::{
    DICT_MANIFEST_FILE_NAME, DICT_NEW_DIR_NAME, DICT_PREV_DIR_NAME, StackTemplate, recover_journal,
    test_process_bundle_with_space,
};

fn add_vectors(dict_dir: &Path, word: &str) {
    let chive = dict_dir.join("_chive.txt");
    std::fs::write(&chive, format!("1 2\n{word} 1.0 0.0\n")).unwrap();
    let mut cfg = ikari_dict_builder::VectorsConfig::new(
        chive.clone(),
        dict_dir.to_path_buf(),
        dict_dir.join("vectors.bin"),
    );
    cfg.clusters = 1;
    cfg.kmeans_iters = 1;
    ikari_dict_builder::build_vectors(&cfg).expect("build vectors.bin");
    let _ = std::fs::remove_file(&chive);
}

fn fixture_dict_with_vectors() -> &'static Path {
    static DICT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DICT.get_or_init(|| {
        let out = temp_dir("fixture-dict-vec");
        copy_dir_files(fixture_dict_dir(), &out);
        add_vectors(&out, "変換");
        out
    })
}

fn build_custom_dict(out_dir: &Path, extra_lex_line: Option<&str>, date: Option<&str>) {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../testdata/sudachi-mini");
    let mut lex_text = std::fs::read_to_string(src.join("lex.csv")).unwrap();
    if let Some(extra) = extra_lex_line {
        if !lex_text.ends_with('\n') {
            lex_text.push('\n');
        }
        lex_text.push_str(extra.trim());
        lex_text.push('\n');
    }
    let tmp_lex = out_dir.join("_lex.csv");
    std::fs::create_dir_all(out_dir).unwrap();
    std::fs::write(&tmp_lex, lex_text).unwrap();
    ikari_dict_builder::build(&ikari_dict_builder::BuildConfig {
        lex: vec![tmp_lex.clone()],
        matrix: src.join("matrix.def"),
        out_dir: out_dir.to_path_buf(),
        unk_pos: "名詞,普通名詞,一般,*,*,*".to_owned(),
        unk_cost: 10_000,
        label: "inbox-test".to_owned(),
    })
    .expect("build custom dictionary");
    let _ = std::fs::remove_file(&tmp_lex);
    add_vectors(out_dir, "変換");
    if let Some(d) = date {
        std::fs::write(out_dir.join("BUILD_INFO"), format!("format=1\ndate={d}\n")).unwrap();
    }
}

fn copy_dir_files(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).unwrap();
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_file() {
            // 稼働中の mmap（ikari-dict-warm 等）で SIGBUS しないよう既存 inode を truncate せず差し替える
            let dest = dst.join(entry.file_name());
            let _ = std::fs::remove_file(&dest);
            std::fs::copy(entry.path(), dest).unwrap();
        }
    }
}

fn replace_file_without_truncating(path: &Path, bytes: &[u8]) {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes).unwrap();
    std::fs::rename(tmp, path).unwrap();
}

fn file_entry(dir: &Path, name: &str) -> FileEntry {
    let p = dir.join(name);
    let size = std::fs::metadata(&p).unwrap().len();
    let sha256 = sha256_file(&p).unwrap();
    FileEntry {
        name: name.to_owned(),
        size,
        sha256,
    }
}

/// `dict` 部品を含む束を `inbox/<bundle_name>` に作成する
fn write_dict_bundle(
    inbox: &Path,
    bundle_name: &str,
    dict_src: &Path,
    created: &str,
    postal: Option<&str>,
    emoji: Option<&str>,
) -> PathBuf {
    let bundle = inbox.join(bundle_name);
    std::fs::create_dir_all(&bundle).unwrap();
    let mut dict_files = Vec::new();
    for name in ["grammar.bin", "system.dict", "vectors.bin"] {
        std::fs::copy(dict_src.join(name), bundle.join(name)).unwrap();
        dict_files.push(file_entry(&bundle, name));
    }
    if dict_src.join("BUILD_INFO").is_file() {
        std::fs::copy(dict_src.join("BUILD_INFO"), bundle.join("BUILD_INFO")).unwrap();
        dict_files.push(file_entry(&bundle, "BUILD_INFO"));
    }
    let mut components = BTreeMap::new();
    components.insert(
        "dict".to_owned(),
        Component {
            kind: ComponentKind::Dict,
            format: SupportedFormats::current().dict,
            files: dict_files,
            builder: None,
            sources: None,
            profile: None,
        },
    );
    if let Some(p_text) = postal {
        std::fs::write(bundle.join(POSTAL_TSV_FILE_NAME), p_text).unwrap();
        components.insert(
            "postal".to_owned(),
            Component {
                kind: ComponentKind::Table,
                format: SupportedFormats::current().table,
                files: vec![file_entry(&bundle, POSTAL_TSV_FILE_NAME)],
                builder: None,
                sources: None,
                profile: None,
            },
        );
    }
    if let Some(e_text) = emoji {
        std::fs::write(bundle.join(EMOJI_TSV_FILE_NAME), e_text).unwrap();
        components.insert(
            "emoji".to_owned(),
            Component {
                kind: ComponentKind::Table,
                format: SupportedFormats::current().table,
                files: vec![file_entry(&bundle, EMOJI_TSV_FILE_NAME)],
                builder: None,
                sources: None,
                profile: None,
            },
        );
    }
    let manifest = Manifest::new(Created::parse(created).unwrap(), Origin::Export, components);
    manifest.write(&bundle.join(MANIFEST_FILE_NAME)).unwrap();
    bundle
}

fn force_watch_check(e: &Engine) {
    let watch = e.inner.watch.as_ref().unwrap();
    lock_mutex(watch).last_check = Instant::now() - DATA_CHECK_INTERVAL * 2;
}

fn open_cfg(dir: &Path) -> EngineConfig {
    EngineConfig {
        data_dir: dir.to_string_lossy().into_owned(),
        enable_lm: false,
        idle_unload_secs: 300,
    }
}

fn read_log(e: &Engine, dir: &Path) -> String {
    e.inner.log.flush_for_test();
    std::fs::read_to_string(dir.join("logs").join("engine.log")).unwrap_or_default()
}

const POSTAL_SAMPLE: &str = include_str!("../../../dict-format/tests/fixtures/postal.sample.tsv");

// ---- 1. 起動時の初回導入 ----

#[test]
fn startup_installs_dict_bundle_when_no_dictionary_exists() {
    let dir = temp_dir("inbox-startup-install");
    let inbox = dir.join(INBOX_DIR_NAME);
    let dict_v1 = temp_dir("inbox-v1-src");
    build_custom_dict(
        &dict_v1,
        Some("テスト語,16,16,1000,テスト語,名詞,普通名詞,一般,*,*,*,テストゴ,テスト語,*,A,*,*,*,*"),
        Some("2026-11-28"),
    );
    let bundle = write_dict_bundle(
        &inbox,
        "ikari-resources-20261128",
        &dict_v1,
        "2026-11-28T00:00:00Z",
        Some(POSTAL_SAMPLE),
        Some("s\tanchor\t⚓\n"),
    );

    let e = Engine::open_in(&open_cfg(&dir), &LmHostChoice::InProcess, None).unwrap();
    assert!(!bundle.exists());
    assert!(
        UserDir::new(&dir)
            .dict_dir()
            .join(DICT_MANIFEST_FILE_NAME)
            .is_file()
    );
    assert_eq!(e.data_status().unwrap().dict, LocationKind::User);

    begin(&e, 1, false);
    let r = convert(&e, 1, "てすとご", 0);
    assert!(surfaces(&r).contains(&"テスト語"), "{:?}", surfaces(&r));

    let postal = send(
        &e,
        envelope::Body::PostalLookup(pb::PostalLookupRequest {
            code: "1000001".into(),
        }),
    );
    assert!(matches!(
        postal,
        envelope::Body::PostalLookupReply(ref p) if !p.addresses.is_empty()
    ));

    let emoji = send(&e, envelope::Body::EmojiTable(pb::EmojiTableRequest {}));
    assert!(matches!(
        emoji,
        envelope::Body::EmojiTableReply(ref r) if r.entries.iter().any(|x| x.name == "anchor")
    ));

    let status = InboxStatus::read(&inbox).unwrap();
    assert_eq!(status.bundles.len(), 1);
    assert_eq!(status.bundles[0].outcome, BundleOutcome::Installed);
    assert_eq!(status.bundles[0].bundle, "ikari-resources-20261128");

    drop(e);
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(dict_v1);
}

#[test]
fn startup_rejects_broken_dict_bundle_and_moves_to_rejected() {
    let dir = temp_dir("inbox-startup-reject");
    let inbox = dir.join(INBOX_DIR_NAME);
    let bundle = write_dict_bundle(
        &inbox,
        "bad-bundle",
        fixture_dict_with_vectors(),
        "2026-11-28T00:00:00Z",
        None,
        None,
    );
    // system.dict を壊す（sha256 不一致）
    let sys_path = bundle.join("system.dict");
    let mut bytes = std::fs::read(&sys_path).unwrap();
    bytes[0] ^= 0xff;
    std::fs::write(&sys_path, bytes).unwrap();

    assert!(matches!(
        Engine::open_in(&open_cfg(&dir), &LmHostChoice::InProcess, None),
        Err(EngineError::Open(_))
    ));
    assert!(!bundle.exists());
    let status = InboxStatus::read(&inbox).unwrap();
    assert_eq!(status.bundles[0].outcome, BundleOutcome::Rejected);
    let rejected: Vec<_> = std::fs::read_dir(inbox.join(REJECTED_DIR_NAME))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(rejected.len(), 1);
    assert!(rejected[0].join(REASON_FILE_NAME).is_file());

    let _ = std::fs::remove_dir_all(dir);
}

// ---- 2. ランタイムの見回り・裏スレッドでの取り込み ----

#[cfg(not(windows))] // Windows ではアクティブな mmap 中に dict/ を差し替えられない (ADR 0058 §14)
#[test]
fn runtime_inbox_imports_new_dict_without_restart_and_preserves_conversion() {
    let dir = temp_dir("inbox-runtime-dict");
    copy_dir_files(fixture_dict_dir(), &UserDir::new(&dir).dict_dir());
    std::fs::write(
        UserDir::new(&dir).dict_dir().join(POSTAL_TSV_FILE_NAME),
        POSTAL_SAMPLE,
    )
    .unwrap();

    let e = Engine::open_in(&open_cfg(&dir), &LmHostChoice::InProcess, None).unwrap();
    e.inner
        .set_inbox_stability_window_for_test(Duration::from_millis(20));
    begin(&e, 1, false);
    // 更新前の辞書で変換を開始しておく（mmap 中の入れ替えでも既存ページが読める）
    let old_conv = convert(&e, 1, "この", 0);
    assert!(!surfaces(&old_conv).is_empty());

    let dict_v2 = temp_dir("inbox-v2-src");
    build_custom_dict(
        &dict_v2,
        Some("新単語,16,16,500,新単語,名詞,普通名詞,一般,*,*,*,シンタンゴ,新単語,*,A,*,*,*,*"),
        Some("2026-11-29"),
    );
    let inbox = dir.join(INBOX_DIR_NAME);
    let bundle = write_dict_bundle(
        &inbox,
        "bundle-v2",
        &dict_v2,
        "2026-11-29T00:00:00Z",
        None,
        None,
    );

    // 1 回目の見回りで登録、安定時間後に 2 回目の見回りで裏スレッド起動
    force_watch_check(&e);
    e.inner.refresh_data();
    std::thread::sleep(Duration::from_millis(35));
    force_watch_check(&e);
    e.inner.refresh_data();

    wait_until(|| {
        InboxStatus::read(&inbox)
            .ok()
            .is_some_and(|s| s.active.is_none() && !s.bundles.is_empty())
    });

    assert!(!bundle.exists());
    assert!(dir.join(DICT_PREV_DIR_NAME).is_dir());
    assert!(
        UserDir::new(&dir)
            .dict_dir()
            .join(POSTAL_TSV_FILE_NAME)
            .is_file(),
        "existing postal.tsv should be hardlinked/copied into new dict"
    );

    // 古い変換IDのページ送りも動き続ける
    let _ = page(&e, old_conv.conversion_id, 0);

    // 新しい辞書の語が再起動なしで引ける
    let new_conv = convert(&e, 1, "しんたんご", 1);
    assert!(
        surfaces(&new_conv).contains(&"新単語"),
        "{:?}",
        surfaces(&new_conv)
    );

    // HelloReply の日付も新しい BUILD_INFO になる
    let envelope::Body::HelloReply(hello) = send(&e, envelope::Body::Hello(pb::Hello::default()))
    else {
        panic!()
    };
    assert_eq!(hello.dict_source, pb::DictSource::User as i32);
    assert_eq!(hello.dict_date, "2026-11-29");

    // 同じ束をもう一度置くと Same として片付けられる
    let dup = write_dict_bundle(
        &inbox,
        "bundle-v2-dup",
        &dict_v2,
        "2026-11-30T00:00:00Z",
        None,
        None,
    );
    force_watch_check(&e);
    e.inner.refresh_data();
    std::thread::sleep(Duration::from_millis(35));
    force_watch_check(&e);
    e.inner.refresh_data();
    wait_until(|| {
        InboxStatus::read(&inbox)
            .ok()
            .is_some_and(|s| s.bundles.len() == 2)
    });
    assert!(!dup.exists());
    let status = InboxStatus::read(&inbox).unwrap();
    assert_eq!(status.bundles[0].outcome, BundleOutcome::Same);

    // 前の版より古い束（中身は異なる）を置くと Rejected
    let older = write_dict_bundle(
        &inbox,
        "bundle-older",
        fixture_dict_with_vectors(),
        "2026-11-20T00:00:00Z",
        None,
        None,
    );
    force_watch_check(&e);
    e.inner.refresh_data();
    std::thread::sleep(Duration::from_millis(35));
    force_watch_check(&e);
    e.inner.refresh_data();
    wait_until(|| {
        InboxStatus::read(&inbox)
            .ok()
            .is_some_and(|s| s.bundles.len() == 3)
    });
    assert!(!older.exists());
    let status = InboxStatus::read(&inbox).unwrap();
    assert_eq!(status.bundles[0].outcome, BundleOutcome::Rejected);

    let log = read_log(&e, &dir);
    assert!(log.contains("inbox_import"), "{log}");
    assert!(
        !log.contains("bundle-v2"),
        "bundle names must not be logged"
    );

    drop(e);
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(dict_v2);
}

#[test]
fn runtime_inbox_updates_tables_and_rejects_partial_or_broken_tables() {
    let dir = temp_dir("inbox-tables");
    copy_dir_files(fixture_dict_dir(), &UserDir::new(&dir).dict_dir());
    let e = Engine::open_in(&open_cfg(&dir), &LmHostChoice::InProcess, None).unwrap();
    e.inner
        .set_inbox_stability_window_for_test(Duration::from_millis(20));
    let inbox = dir.join(INBOX_DIR_NAME);

    // .partial は見ない
    let partial = inbox.join("tables.partial");
    std::fs::create_dir_all(&partial).unwrap();
    std::fs::write(partial.join("dummy"), b"x").unwrap();

    // 正常な表だけの束
    let bundle = inbox.join("tables-1");
    std::fs::create_dir_all(&bundle).unwrap();
    std::fs::write(bundle.join(POSTAL_TSV_FILE_NAME), POSTAL_SAMPLE).unwrap();
    std::fs::write(bundle.join(EMOJI_TSV_FILE_NAME), "s\twave\t👋\n").unwrap();
    let mut comps = BTreeMap::new();
    comps.insert(
        "postal".to_owned(),
        Component {
            kind: ComponentKind::Table,
            format: SupportedFormats::current().table,
            files: vec![file_entry(&bundle, POSTAL_TSV_FILE_NAME)],
            builder: None,
            sources: None,
            profile: None,
        },
    );
    comps.insert(
        "emoji".to_owned(),
        Component {
            kind: ComponentKind::Table,
            format: SupportedFormats::current().table,
            files: vec![file_entry(&bundle, EMOJI_TSV_FILE_NAME)],
            builder: None,
            sources: None,
            profile: None,
        },
    );
    Manifest::new(
        Created::parse("2026-11-29T00:00:00Z").unwrap(),
        Origin::Export,
        comps,
    )
    .write(&bundle.join(MANIFEST_FILE_NAME))
    .unwrap();

    force_watch_check(&e);
    e.inner.refresh_data();
    std::thread::sleep(Duration::from_millis(35));
    force_watch_check(&e);
    e.inner.refresh_data();
    wait_until(|| {
        InboxStatus::read(&inbox)
            .ok()
            .is_some_and(|s| s.bundles.len() == 1)
    });
    assert!(
        partial.exists(),
        ".partial directory must be left untouched"
    );
    assert_eq!(
        InboxStatus::read(&inbox).unwrap().bundles[0].outcome,
        BundleOutcome::Installed
    );
    let emoji = send(&e, envelope::Body::EmojiTable(pb::EmojiTableRequest {}));
    assert!(matches!(
        emoji,
        envelope::Body::EmojiTableReply(ref r) if r.entries.iter().any(|x| x.name == "wave")
    ));

    // 壊れた postal.tsv の束は拒まれる（今の postal.tsv は壊れない）
    let bad = inbox.join("tables-bad");
    std::fs::create_dir_all(&bad).unwrap();
    std::fs::write(bad.join(POSTAL_TSV_FILE_NAME), "bad\tline\t123\tf\n").unwrap();
    let mut bad_comps = BTreeMap::new();
    bad_comps.insert(
        "postal".to_owned(),
        Component {
            kind: ComponentKind::Table,
            format: SupportedFormats::current().table,
            files: vec![file_entry(&bad, POSTAL_TSV_FILE_NAME)],
            builder: None,
            sources: None,
            profile: None,
        },
    );
    Manifest::new(
        Created::parse("2026-11-29T01:00:00Z").unwrap(),
        Origin::Export,
        bad_comps,
    )
    .write(&bad.join(MANIFEST_FILE_NAME))
    .unwrap();

    force_watch_check(&e);
    e.inner.refresh_data();
    std::thread::sleep(Duration::from_millis(35));
    force_watch_check(&e);
    e.inner.refresh_data();
    wait_until(|| {
        InboxStatus::read(&inbox)
            .ok()
            .is_some_and(|s| s.bundles.len() == 2)
    });
    assert_eq!(
        InboxStatus::read(&inbox).unwrap().bundles[0].outcome,
        BundleOutcome::Rejected
    );
    let postal = send(
        &e,
        envelope::Body::PostalLookup(pb::PostalLookupRequest {
            code: "1000001".into(),
        }),
    );
    assert!(matches!(
        postal,
        envelope::Body::PostalLookupReply(ref p) if !p.addresses.is_empty()
    ));

    drop(e);
    let _ = std::fs::remove_dir_all(dir);
}

// ---- 3. 各種拒否ケース（切れた・版違い・未知モデル・symlink・試し変換失敗・空き不足・掃除）----

fn make_template(data_dir: &Path) -> (StackTemplate, DataLocations) {
    let locations = DataLocations::new(data_dir, None);
    let template = StackTemplate {
        paths: StackPaths {
            dict_dir: locations.user().dict_dir(),
            user_dir: Some(data_dir.to_path_buf()),
            vectors: None,
            lm_model: None,
            lm_host: None,
            no_packs: false,
        },
        opts: stack_options(300, LmBudget::default()),
        settings: Settings::default(),
    };
    (template, locations)
}

#[test]
fn rejects_broken_bundles_trial_failures_and_disk_full() {
    let dir = temp_dir("inbox-reject-cases");
    copy_dir_files(fixture_dict_dir(), &UserDir::new(&dir).dict_dir());
    let inbox = dir.join(INBOX_DIR_NAME);
    std::fs::create_dir_all(&inbox).unwrap();
    let (template, locations) = make_template(&dir);
    let ok_space = |_: &Path| Ok(10 * 1024 * 1024 * 1024);

    // 1) 空の（または試しの読みを持たない）辞書の束 → sha256 は合っても試しの変換で落ち、dict.new/ が残らず rejected/ に行く
    let empty_dict_src = temp_dir("inbox-empty-dict");
    {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../testdata/sudachi-mini");
        let lex = empty_dict_src.join("_empty.csv");
        std::fs::write(
            &lex,
            "ぽよ,16,16,1000,ぽよ,名詞,普通名詞,一般,*,*,*,ポヨ,ぽよ,*,A,*,*,*,*\n",
        )
        .unwrap();
        ikari_dict_builder::build(&ikari_dict_builder::BuildConfig {
            lex: vec![lex],
            matrix: src.join("matrix.def"),
            out_dir: empty_dict_src.clone(),
            unk_pos: "名詞,普通名詞,一般,*,*,*".to_owned(),
            unk_cost: 10_000,
            label: "empty-trial".to_owned(),
        })
        .unwrap();
        add_vectors(&empty_dict_src, "ぽよ");
    }
    write_dict_bundle(
        &inbox,
        "trial-fail",
        &empty_dict_src,
        "2026-11-29T00:00:00Z",
        None,
        None,
    );
    let st = test_process_bundle_with_space(&dir, &template, &locations, "trial-fail", &ok_space);
    assert_eq!(st.outcome, BundleOutcome::Rejected);
    assert!(!dir.join(DICT_NEW_DIR_NAME).exists());
    assert!(!inbox.join("trial-fail").exists());

    // 2) 途中で切れたファイル
    let b_trunc = write_dict_bundle(
        &inbox,
        "truncated",
        fixture_dict_with_vectors(),
        "2026-11-29T00:00:01Z",
        None,
        None,
    );
    let f = std::fs::OpenOptions::new()
        .write(true)
        .open(b_trunc.join("system.dict"))
        .unwrap();
    f.set_len(10).unwrap();
    assert_eq!(
        test_process_bundle_with_space(&dir, &template, &locations, "truncated", &ok_space).outcome,
        BundleOutcome::Rejected
    );

    // 3) 古い形式の版（format = 1）
    let b_fmt = write_dict_bundle(
        &inbox,
        "old-format",
        fixture_dict_with_vectors(),
        "2026-11-29T00:00:02Z",
        None,
        None,
    );
    let mut m = Manifest::read(&b_fmt.join(MANIFEST_FILE_NAME)).unwrap();
    m.components.get_mut("dict").unwrap().format = 1;
    m.write(&b_fmt.join(MANIFEST_FILE_NAME)).unwrap();
    assert_eq!(
        test_process_bundle_with_space(&dir, &template, &locations, "old-format", &ok_space)
            .outcome,
        BundleOutcome::Rejected
    );

    // 4) 未知のモデル
    let b_model = inbox.join("unknown-model");
    std::fs::create_dir_all(&b_model).unwrap();
    std::fs::write(b_model.join(ZENZ_SMALL_FILE_NAME), b"fake gguf").unwrap();
    let mut m_comps = BTreeMap::new();
    m_comps.insert(
        "model".to_owned(),
        Component {
            kind: ComponentKind::Model,
            format: 1,
            files: vec![file_entry(&b_model, ZENZ_SMALL_FILE_NAME)],
            builder: None,
            sources: None,
            profile: None,
        },
    );
    Manifest::new(
        Created::parse("2026-11-29T00:00:03Z").unwrap(),
        Origin::Export,
        m_comps,
    )
    .write(&b_model.join(MANIFEST_FILE_NAME))
    .unwrap();
    assert_eq!(
        test_process_bundle_with_space(&dir, &template, &locations, "unknown-model", &ok_space)
            .outcome,
        BundleOutcome::Rejected
    );

    // 5) ディスク空き容量不足
    write_dict_bundle(
        &inbox,
        "no-space",
        fixture_dict_with_vectors(),
        "2026-11-29T00:00:04Z",
        None,
        None,
    );
    let low_space = |_: &Path| Ok(128u64);
    let st = test_process_bundle_with_space(&dir, &template, &locations, "no-space", &low_space);
    assert_eq!(st.outcome, BundleOutcome::Rejected);
    assert!(
        st.reason.unwrap().contains("空き"),
        "expected disk space error"
    );

    // 6) symlink 拒否（Unix）
    #[cfg(unix)]
    {
        let b_sym = write_dict_bundle(
            &inbox,
            "symlink-bundle",
            fixture_dict_with_vectors(),
            "2026-11-29T00:00:05Z",
            None,
            None,
        );
        std::fs::remove_file(b_sym.join("vectors.bin")).unwrap();
        std::os::unix::fs::symlink(
            fixture_dict_with_vectors().join("vectors.bin"),
            b_sym.join("vectors.bin"),
        )
        .unwrap();
        assert_eq!(
            test_process_bundle_with_space(
                &dir,
                &template,
                &locations,
                "symlink-bundle",
                &ok_space
            )
            .outcome,
            BundleOutcome::Rejected
        );
    }

    // 7) rejected/ の古い世代の掃除（上限 10 件）
    for i in 0..12 {
        let b_name = format!("prune-{i:02}");
        let b = inbox.join(&b_name);
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(b.join(MANIFEST_FILE_NAME), "{").unwrap();
        assert_eq!(
            test_process_bundle_with_space(&dir, &template, &locations, &b_name, &ok_space).outcome,
            BundleOutcome::Rejected
        );
    }
    let kept = std::fs::read_dir(inbox.join(REJECTED_DIR_NAME))
        .unwrap()
        .count();
    assert!(kept <= 10, "expected <= 10 rejected dirs, got {kept}");

    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(empty_dict_src);
}

// ---- 4. journal 復旧と前の版へのロールバック ----

#[test]
fn journal_recovery_recovers_mid_swap_crashes_and_preserves_corrupt_journal() {
    // (a) CurrentMovedToPrev（dict/ が無く dict.new/ がある状態）→ 先に進めて dict/ を復旧
    let dir = temp_dir("inbox-journal-advance");
    let inbox = dir.join(INBOX_DIR_NAME);
    let dict_dir = UserDir::new(&dir).dict_dir();
    let dict_new = dir.join(DICT_NEW_DIR_NAME);
    let dict_prev = dir.join(DICT_PREV_DIR_NAME);
    std::fs::create_dir_all(&inbox).unwrap();
    copy_dir_files(fixture_dict_with_vectors(), &dict_prev);
    copy_dir_files(fixture_dict_with_vectors(), &dict_new);
    let bundle = write_dict_bundle(
        &inbox,
        "crash-bundle",
        fixture_dict_with_vectors(),
        "2026-11-29T00:00:00Z",
        None,
        None,
    );
    let mut j = Journal::new("dict", JournalOp::Install, Some("crash-bundle"));
    j.stage = JournalStage::CurrentMovedToPrev;
    j.save(&inbox).unwrap();

    recover_journal(&dir).unwrap();
    assert!(dict_dir.is_dir());
    assert!(dict_dir.join(DICT_MANIFEST_FILE_NAME).is_file());
    assert!(!dict_new.exists());
    assert!(!bundle.exists());
    assert_eq!(Journal::load(&inbox).unwrap(), None);
    // Engine も開ける
    let e = Engine::open_in(&open_cfg(&dir), &LmHostChoice::InProcess, None).unwrap();
    drop(e);
    let _ = std::fs::remove_dir_all(dir);

    // (b) Swapping（dict/ も dict.new/ もある状態）→ 束に戻して dict/ を守る
    let dir = temp_dir("inbox-journal-revert");
    let inbox = dir.join(INBOX_DIR_NAME);
    let dict_dir = UserDir::new(&dir).dict_dir();
    let dict_new = dir.join(DICT_NEW_DIR_NAME);
    std::fs::create_dir_all(&inbox).unwrap();
    copy_dir_files(fixture_dict_with_vectors(), &dict_dir);
    let bundle = write_dict_bundle(
        &inbox,
        "revert-bundle",
        fixture_dict_with_vectors(),
        "2026-11-29T00:00:00Z",
        None,
        None,
    );
    std::fs::create_dir_all(&dict_new).unwrap();
    std::fs::rename(bundle.join("system.dict"), dict_new.join("system.dict")).unwrap();
    Journal::new("dict", JournalOp::Install, Some("revert-bundle"))
        .save(&inbox)
        .unwrap();

    recover_journal(&dir).unwrap();
    assert!(dict_dir.is_dir());
    assert!(!dict_new.exists());
    assert!(bundle.join("system.dict").is_file());
    assert_eq!(Journal::load(&inbox).unwrap(), None);
    let _ = std::fs::remove_dir_all(dir);

    // (c) 壊れた .journal.json は消さず status.json に残し、bundled があれば起動する（起動時取り込みは走らせず error を保持する）
    let dir = temp_dir("inbox-journal-corrupt");
    let bundled = temp_dir("inbox-journal-bundled");
    copy_dir_files(fixture_dict_dir(), &UserDir::new(&bundled).dict_dir());
    let inbox = dir.join(INBOX_DIR_NAME);
    std::fs::create_dir_all(&inbox).unwrap();
    let pending = write_dict_bundle(
        &inbox,
        "pending-skipped",
        fixture_dict_with_vectors(),
        "2026-11-29T00:00:00Z",
        None,
        None,
    );
    std::fs::write(Journal::path_in(&inbox), "{not json").unwrap();

    let e = Engine::open_in(&open_cfg(&dir), &LmHostChoice::InProcess, Some(&bundled)).unwrap();
    assert!(
        Journal::path_in(&inbox).exists(),
        "corrupt journal must be preserved"
    );
    assert!(
        pending.exists(),
        "startup inbox import must be skipped when journal recovery fails"
    );
    let status = InboxStatus::read(&inbox).unwrap();
    assert!(status.error.is_some());
    let log = read_log(&e, &dir);
    assert!(
        log.contains("inbox_journal") && log.contains("journal_error"),
        "{log}"
    );

    drop(e);
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(bundled);
}

#[cfg(not(windows))] // Windows ではアクティブな mmap 中に dict/ を差し替えられない (ADR 0058 §14)
#[test]
fn rollback_dict_switches_between_current_and_prev() {
    let dir = temp_dir("inbox-rollback");
    let dict_v1 = temp_dir("inbox-rb-v1");
    let dict_v2 = temp_dir("inbox-rb-v2");
    build_custom_dict(
        &dict_v1,
        Some("壱版,16,16,500,壱版,名詞,普通名詞,一般,*,*,*,イチバン,壱版,*,A,*,*,*,*"),
        Some("2026-11-28"),
    );
    build_custom_dict(
        &dict_v2,
        Some("弐版目,16,16,500,弐版目,名詞,普通名詞,一般,*,*,*,ニバンメ,弐版目,*,A,*,*,*,*"),
        Some("2026-11-29"),
    );
    copy_dir_files(&dict_v1, &UserDir::new(&dir).dict_dir());

    let e = Engine::open_in(&open_cfg(&dir), &LmHostChoice::InProcess, None).unwrap();
    e.inner
        .set_inbox_stability_window_for_test(Duration::from_millis(20));
    begin(&e, 1, false);
    assert!(surfaces(&convert(&e, 1, "いちばん", 0)).contains(&"壱版"));

    let inbox = dir.join(INBOX_DIR_NAME);
    write_dict_bundle(
        &inbox,
        "rb-v2",
        &dict_v2,
        "2026-11-29T00:00:00Z",
        None,
        None,
    );
    force_watch_check(&e);
    e.inner.refresh_data();
    std::thread::sleep(Duration::from_millis(35));
    force_watch_check(&e);
    e.inner.refresh_data();
    wait_until(|| {
        InboxStatus::read(&inbox)
            .ok()
            .is_some_and(|s| s.active.is_none() && !s.bundles.is_empty())
    });

    assert!(surfaces(&convert(&e, 1, "にばんめ", 1)).contains(&"弐版目"));

    // v1 へロールバック
    e.inner.rollback_dict().unwrap();
    assert!(surfaces(&convert(&e, 1, "いちばん", 2)).contains(&"壱版"));

    // もう一度ロールバックすると v2 に戻る
    e.inner.rollback_dict().unwrap();
    assert!(surfaces(&convert(&e, 1, "にばんめ", 3)).contains(&"弐版目"));

    drop(e);
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(dict_v1);
    let _ = std::fs::remove_dir_all(dict_v2);
}

// ---- 5. 組み立て直し（rebuild）経路での辞書再選択とフォールバック ----

#[cfg(not(windows))]
// Windows ではアクティブな mmap 中に user/dict/ を書き換えられない (ADR 0058 §14)
#[test]
fn rebuild_reselects_dictionary_set_and_falls_back_to_bundled() {
    let user = temp_dir("rebuild-reselect-user");
    let bundled = temp_dir("rebuild-reselect-bundled");
    copy_dir_files(fixture_dict_dir(), &UserDir::new(&user).dict_dir());
    copy_dir_files(fixture_dict_dir(), &UserDir::new(&bundled).dict_dir());
    std::fs::write(
        UserDir::new(&user).dict_dir().join("BUILD_INFO"),
        "format=1\ndate=2026-11-29\n",
    )
    .unwrap();
    std::fs::write(
        UserDir::new(&bundled).dict_dir().join("BUILD_INFO"),
        "format=1\ndate=2026-11-22\n",
    )
    .unwrap();

    let e = Engine::open_in(&open_cfg(&user), &LmHostChoice::InProcess, Some(&bundled)).unwrap();
    assert_eq!(e.data_status().unwrap().dict, LocationKind::User);
    begin(&e, 1, false);

    // (a) user の辞書が壊れた状態で rebuild（user_dict.tsv 変更など）が走る → dict_reject を出し bundled に落ちる
    // Linux 等で稼働中の ikari-dict-warm が SIGBUS しないよう truncate せず rename で差し替える
    replace_file_without_truncating(
        &UserDir::new(&user).dict_dir().join("system.dict"),
        b"corrupted",
    );
    let mut udict = UserDictionary::default();
    udict
        .add(ikari_core::user::UserDictEntry {
            reading: "てすと".into(),
            surface: "テスト".into(),
            pos: "名詞".into(),
            comment: String::new(),
        })
        .unwrap();
    udict.save(&UserDir::new(&user).user_dict_tsv()).unwrap();
    force_watch_check(&e);
    e.inner.refresh_data();

    assert_eq!(e.data_status().unwrap().dict, LocationKind::Bundled);
    let envelope::Body::HelloReply(h) = send(&e, envelope::Body::Hello(pb::Hello::default()))
    else {
        panic!()
    };
    assert_eq!(h.dict_source, pb::DictSource::Bundled as i32);
    assert_eq!(h.dict_date, "2026-11-22");
    assert!(!surfaces(&convert(&e, 1, "この", 0)).is_empty());

    let log = read_log(&e, &user);
    assert!(
        log.contains("dict_reject") && log.contains("location=user reason=invalid"),
        "{log}"
    );
    assert!(
        log.contains("data_location") && log.contains("dict=bundled"),
        "{log}"
    );

    // (b) user の辞書が復活して rebuild されると再び User に戻る
    copy_dir_files(fixture_dict_dir(), &UserDir::new(&user).dict_dir());
    std::fs::write(
        UserDir::new(&user).dict_dir().join("BUILD_INFO"),
        "format=1\ndate=2026-11-29\n",
    )
    .unwrap();
    force_watch_check(&e);
    e.inner.refresh_data();
    assert_eq!(e.data_status().unwrap().dict, LocationKind::User);

    // (c) 「同梱に戻す」相当（user/dict を dict.prev へ移す）でも見回りが検知して bundled へ切り替わる
    std::fs::rename(
        UserDir::new(&user).dict_dir(),
        user.join(DICT_PREV_DIR_NAME),
    )
    .unwrap();
    force_watch_check(&e);
    e.inner.refresh_data();
    assert_eq!(e.data_status().unwrap().dict, LocationKind::Bundled);

    // (d) ユーザー辞書への追加（admin 経由の rebuild）でも、壊れた user dict を避けて bundled で動く
    copy_dir_files(fixture_dict_dir(), &UserDir::new(&user).dict_dir());
    replace_file_without_truncating(
        &UserDir::new(&user).dict_dir().join("vectors.bin"),
        b"bad vectors",
    );
    let reply = dict_add(&e, "あいう", "相生", "名詞");
    assert!(reply.issue.is_none(), "{:?}", reply.issue);
    assert_eq!(e.data_status().unwrap().dict, LocationKind::Bundled);
    let log2 = read_log(&e, &user);
    assert!(log2.contains("location=user reason=vectors"), "{log2}");

    drop(e);
    let _ = std::fs::remove_dir_all(user);
    let _ = std::fs::remove_dir_all(bundled);
}

#[test]
fn sha256_helper_sanity_used_in_tests() {
    assert!(!sha256_reader(b"x".as_slice()).unwrap().is_empty());
    assert!(matches!(
        ResourceError::ManifestMissing,
        ResourceError::ManifestMissing
    ));
}
