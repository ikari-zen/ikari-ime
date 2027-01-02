//! 組み立て直しでの使い回し: 辞書の組（`DictFiles`）と、郵便番号の表

use std::cell::RefCell;

use ikari_core::{POSTAL_TSV_FILE_NAME, PostalError, PostalTable};

use super::*;
use crate::data::{postal_for_rebuild, select_postal_table};
use crate::data_location::{DataLocations, LocationKind};

const POSTAL_SAMPLE: &str = include_str!("../../../dict-format/tests/fixtures/postal.sample.tsv");
const BROKEN_TABLE: &str = "あ\tア\t123\tf\n";
const DICT_FILES: [&str; 3] = ["system.dict", "grammar.bin", "vectors.bin"];

/// 利用者の場所と同梱の場所に、郵便番号の表を置く（None は置かない）
fn table_locations(
    user: Option<&str>,
    bundled: Option<&str>,
) -> ([tempfile::TempDir; 2], DataLocations) {
    let dirs = [user, bundled].map(|text| {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("dict")).unwrap();
        if let Some(text) = text {
            std::fs::write(dir.path().join("dict").join(POSTAL_TSV_FILE_NAME), text).unwrap();
        }
        dir
    });
    let locations = DataLocations::new(dirs[0].path(), Some(dirs[1].path()));
    (dirs, locations)
}

/// 読んだパスを数える読み込み
fn counting(
    loads: &RefCell<Vec<PathBuf>>,
) -> impl Fn(&Path) -> Result<PostalTable, PostalError> + '_ {
    |path| {
        loads.borrow_mut().push(path.to_path_buf());
        PostalTable::load(path)
    }
}

#[test]
fn the_checked_postal_table_is_handed_over_after_one_load() {
    let (_dirs, locations) = table_locations(Some(POSTAL_SAMPLE), Some(POSTAL_SAMPLE));
    let loads = RefCell::default();
    let (choice, table) = select_postal_table(&locations, counting(&loads));
    assert_eq!(*loads.borrow(), vec![choice.path]);
    assert!(table.is_some());
}

#[test]
fn a_broken_postal_table_still_falls_back_and_both_broken_gives_none() {
    let (_dirs, locations) = table_locations(Some(BROKEN_TABLE), Some(POSTAL_SAMPLE));
    let (choice, table) = select_postal_table(&locations, PostalTable::load);
    assert_eq!(choice.rejects, vec![LocationKind::User]);
    assert!(choice.path.starts_with(&locations.bundled().unwrap().dir));
    assert!(table.is_some());

    // 後の場所が落ちたとき、前の場所の表が残らない
    let (_dirs, locations) = table_locations(Some(BROKEN_TABLE), Some(BROKEN_TABLE));
    let (choice, table) = select_postal_table(&locations, PostalTable::load);
    assert_eq!(
        choice.rejects,
        vec![LocationKind::User, LocationKind::Bundled]
    );
    assert!(choice.path.starts_with(&locations.user().dir));
    assert!(table.is_none());
}

#[test]
fn a_rebuild_reads_the_postal_table_only_when_it_was_dropped() {
    let (_dirs, locations) = table_locations(Some(POSTAL_SAMPLE), None);
    let loads = RefCell::default();
    let mut opts = StackOptions::default();
    let kept = Arc::new(PostalTable::empty());
    let reuse = Reuse {
        postal: Some(Arc::clone(&kept)),
        ..Reuse::default()
    };
    let next = postal_for_rebuild(&locations, &mut opts, &reuse, counting(&loads));
    assert!(Arc::ptr_eq(next.postal.as_ref().unwrap(), &kept));
    assert!(loads.borrow().is_empty());

    let next = postal_for_rebuild(&locations, &mut opts, &Reuse::default(), counting(&loads));
    assert!(next.postal.is_some());
    assert_eq!(loads.borrow().len(), 1);
    assert_eq!(opts.postal_tsv.as_ref(), loads.borrow().first());
}

/// 壊れた表でもエンジンは開き、空の表で続けて警告を残す
#[test]
fn an_engine_opens_with_a_broken_postal_table() {
    let mut t = Real::new();
    t.engine = None;
    std::fs::write(crate::dispatch::postal_tsv_path_in(&t.dir), BROKEN_TABLE).unwrap();
    t.open();
    assert_eq!(t.e().inner.stack().meta.warnings.len(), 1);
    assert!(
        t.log().contains("table=postal.tsv location=user"),
        "{}",
        t.log()
    );
    begin(t.e(), 1, false);
    assert!(!convert(t.e(), 1, "この", 1).candidates.is_empty());
}

/// fixture の辞書に `vectors.bin` も足して開いたエンジン
fn with_vectors() -> Real {
    let mut t = Real::new();
    t.engine = None;
    let dict = t.user().dict_dir();
    let mut cfg = ikari_dict_builder::VectorsConfig::new(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../testdata/chive-mini/vectors.txt"),
        dict.clone(),
        dict.join("vectors.bin"),
    );
    cfg.clusters = 2;
    ikari_dict_builder::build_vectors(&cfg).unwrap();
    t.open();
    assert!(t.e().inner.stack().vectors.is_some());
    t
}

/// システム辞書、連接表、ベクトルのそれぞれが、同じ物のままか
fn shared(a: &Stack, b: &Stack) -> [bool; 3] {
    let system = |s: &Stack| Arc::clone(s.dict_files.as_ref().unwrap().system());
    [
        Arc::ptr_eq(&system(a), &system(b)),
        std::ptr::addr_eq(Arc::as_ptr(&a.grammar), Arc::as_ptr(&b.grammar)),
        std::ptr::addr_eq(
            Arc::as_ptr(a.vectors.as_ref().unwrap()),
            Arc::as_ptr(b.vectors.as_ref().unwrap()),
        ),
    ]
}

/// ユーザー辞書だけが変わったら、辞書の組と郵便番号の表は開き直さない。足した語は変換に出る
#[test]
fn a_user_word_keeps_the_dictionary_files_open() {
    let t = with_vectors();
    let before = t.e().inner.stack();
    dict_add(t.e(), "いかり", "ikari-ime", "名詞");
    let after = t.e().inner.stack();
    assert!(!Arc::ptr_eq(&before, &after), "the stack is rebuilt");
    assert_eq!(shared(&before, &after), [true; 3]);
    assert!(Arc::ptr_eq(
        before.postal.as_ref().unwrap(),
        after.postal.as_ref().unwrap()
    ));
    begin(t.e(), 1, false);
    let r = convert(t.e(), 1, "いかり", 0);
    assert!(surfaces(&r).contains(&"ikari-ime"), "{:?}", surfaces(&r));
}

/// 3 ファイルのどれか 1 つでも印が変わったら、組ごと開き直す
#[test]
fn a_changed_stamp_reopens_the_whole_set() {
    let t = with_vectors();
    for (i, name) in DICT_FILES.iter().enumerate() {
        let before = t.e().inner.stack();
        let file = std::fs::File::options()
            .write(true)
            .open(t.user().dict_dir().join(name))
            .unwrap();
        file.set_modified(std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000))
            .unwrap();
        drop(file);
        dict_add(t.e(), "いかり", &format!("語{i}"), "名詞");
        assert_eq!(shared(&before, &t.e().inner.stack()), [false; 3], "{name}");
    }
}

/// 辞書が壊れた物に差し替わったら、開いてある物で隠さず、今までどおり組み立て直しが失敗する（古い Stack で続ける）
#[cfg(unix)] // Windows は、開いている（mmap の）ファイルを差し替えられない
#[test]
fn a_replaced_broken_dictionary_is_not_hidden_by_the_open_one() {
    let t = with_vectors();
    let before = t.e().inner.stack();
    let dict = t.user().dict_dir();
    std::fs::write(dict.join("new"), b"not a dictionary").unwrap();
    std::fs::rename(dict.join("new"), dict.join("system.dict")).unwrap();
    let reply = dict_add(t.e(), "いかり", "ikari-ime", "名詞");
    assert_eq!(issue_kind_of(&reply.issue), pb::DataIssueKind::Io);
    assert!(Arc::ptr_eq(&before, &t.e().inner.stack()));
}
