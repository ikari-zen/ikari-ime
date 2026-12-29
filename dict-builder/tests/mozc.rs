//! `--source mozc` の全体のテスト（手で作った `testdata/mozc-mini`）。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use ikari_dict_builder::{
    BuildConfig, BuildError, BuildOptions, BuildReport, DictSource, build_with, mozc, verify,
};
use ikari_dict_format::{
    GRAMMAR_FILE_NAME, PosRecord, PosScheme, SYSTEM_DICT_FILE_NAME, index_get, matrix_cost,
    parse_dict_layout, parse_grammar_layout, read_lemma, read_lemma_id, read_pos_record,
    read_raw_entry, read_surface, unpack_index_value,
};

const NOUN: u16 = 1;
const PARTICLE_NI: u16 = 2;
const KURU: u16 = 3;
const TA: u16 = 4;

fn raw_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../testdata/mozc-mini")
}

fn config(out_dir: &Path) -> BuildConfig {
    BuildConfig {
        lex: Vec::new(),
        matrix: PathBuf::new(),
        out_dir: out_dir.to_path_buf(),
        unk_pos: mozc::DEFAULT_UNK_POS.to_string(),
        unk_cost: 10_000,
        label: "mozc-mini".to_string(),
    }
}

fn options(raw: PathBuf) -> BuildOptions {
    BuildOptions {
        source: DictSource::Mozc,
        mozc_raw: Some(raw),
        ..BuildOptions::default()
    }
}

fn build(out_dir: &Path) -> BuildReport {
    build_with(&config(out_dir), &options(raw_dir())).unwrap()
}

/// (表記, 左 ID, 右 ID, コスト, 品詞名, lemma)
type Entry = (String, u16, u16, i16, String, String);

fn lookup(dir: &Path, reading: &str) -> Vec<Entry> {
    let grammar = fs::read(dir.join(GRAMMAR_FILE_NAME)).unwrap();
    let g = parse_grammar_layout(&grammar).unwrap();
    let bytes = fs::read(dir.join(SYSTEM_DICT_FILE_NAME)).unwrap();
    let d = parse_dict_layout(&bytes).unwrap();
    let Some(value) = index_get(&bytes[d.index.clone()], reading).unwrap() else {
        return Vec::new();
    };
    let (first, count) = unpack_index_value(value);
    (first..first + count)
        .map(|i| {
            let e = read_raw_entry(&bytes[d.entries.clone()], i).unwrap();
            let lemma_id = read_lemma_id(&bytes[d.lemma_ids.clone()], i).unwrap();
            let lemma = read_lemma(&bytes[d.lemma_table.clone()], d.lemma_count, lemma_id);
            let pos = read_pos_record(&grammar[g.pos.clone()], g.pos_count, e.pos_id).unwrap();
            (
                read_surface(&bytes[d.strings.clone()], &e)
                    .unwrap()
                    .to_string(),
                e.left_id,
                e.right_id,
                e.cost,
                pos.name.to_string(),
                lemma.unwrap().to_string(),
            )
        })
        .collect()
}

#[test]
fn builds_a_verified_dictionary() {
    let out = tempfile::tempdir().unwrap();
    let report = build(out.path());
    assert_eq!(report.rows_read, 16);
    assert_eq!(report.entries, 12);
    let skipped: Vec<(&str, usize)> = report.skipped.iter().map(|(k, v)| (*k, *v)).collect();
    assert_eq!(
        skipped,
        [
            ("duplicate", 1),
            ("mozc_digit_in_reading", 1),
            ("mozc_spelling_correction", 1),
            ("reading_not_indexable", 1),
        ]
    );
    // id.def の 7 件と、左右が違う 1 組
    assert_eq!(report.pos_count, 8);

    let verified = verify(out.path()).unwrap();
    assert_eq!(verified.entries, report.entries);
    assert_eq!(verified.readings, report.readings);
    assert_eq!(verified.pos_count, report.pos_count);
    assert_eq!(verified.lemmas, report.lemma_count);
}

#[test]
fn grammar_has_the_ipadic_scheme_and_pairs() {
    let out = tempfile::tempdir().unwrap();
    build(out.path());
    let bytes = fs::read(out.path().join(GRAMMAR_FILE_NAME)).unwrap();
    let g = parse_grammar_layout(&bytes).unwrap();
    assert_eq!(g.pos_scheme, PosScheme::IpaDic);
    assert_eq!(g.bos_eos_id, 0);
    assert_eq!((g.unk_left_id, g.unk_right_id), (NOUN, NOUN));

    let pos = &bytes[g.pos.clone()];
    let records: Vec<PosRecord<'_>> = (0..g.pos_count)
        .map(|id| read_pos_record(pos, g.pos_count, u16::try_from(id).unwrap()).unwrap())
        .collect();
    assert_eq!(
        records[usize::from(g.unk_pos_id)].name,
        mozc::DEFAULT_UNK_POS
    );
    let pair = records.iter().find(|r| r.name.contains('>')).unwrap();
    assert_eq!(
        pair.name,
        "動詞,自立,*,*,カ変・来ル,連用形,来る>助動詞,*,*,*,特殊・タ,基本形,た"
    );
    assert_eq!((pair.rep_left_id, pair.rep_right_id), (KURU, TA));
    assert_eq!((pair.user_cost, pair.rep_share_permille), (2500, 1000));

    // 向き: matrix_cost は (前の語の右 ID, 次の語の左 ID)
    let cost = |prev, next| {
        matrix_cost(
            &bytes[g.matrix.clone()],
            g.prev_right_size,
            g.next_left_size,
            prev,
            next,
        )
    };
    assert_eq!(cost(NOUN, PARTICLE_NI), 100);
    assert_eq!(cost(PARTICLE_NI, NOUN), 9000);
}

#[test]
fn entries_keep_mozc_costs_and_take_inflected_lemmas_from_id_def() {
    let out = tempfile::tempdir().unwrap();
    build(out.path());
    let rows = |reading| -> Vec<(String, i16, String)> {
        lookup(out.path(), reading)
            .into_iter()
            .map(|(surface, _, _, cost, _, lemma)| (surface, cost, lemma))
            .collect()
    };
    let row = |s: &str, c: i16, l: &str| (s.to_string(), c, l.to_string());
    // 重複は安いほう
    assert_eq!(rows("いぬ"), [row("犬", 3000, "犬"), row("戌", 5000, "戌")]);
    assert_eq!(rows("き"), [row("来", 3000, "来る"), row("木", 3500, "木")]);
    // 左右が違う行でも、活用語 + 付属語なら、左の活用語の辞書形
    assert_eq!(rows("きた")[0], row("来た", 2500, "来る"));
    // 活用しない語の語彙（県名）は使わない
    assert_eq!(rows("あおもり"), [row("青森", 3000, "青森")]);
    for absent in ["10がつ", "くど", "ぎぶす"] {
        assert!(rows(absent).is_empty(), "{absent}");
    }
}

#[test]
fn output_is_deterministic() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    build(a.path());
    build(b.path());
    for name in [GRAMMAR_FILE_NAME, SYSTEM_DICT_FILE_NAME] {
        assert!(fs::read(a.path().join(name)).unwrap() == fs::read(b.path().join(name)).unwrap());
    }
}

#[test]
fn bad_inputs_write_nothing() {
    let out = tempfile::tempdir().unwrap();
    // 辞書のファイルが 1 つ欠けた元データ
    let raw = tempfile::tempdir().unwrap();
    for file in fs::read_dir(raw_dir()).unwrap() {
        let file = file.unwrap();
        fs::copy(file.path(), raw.path().join(file.file_name())).unwrap();
    }
    fs::remove_file(raw.path().join("dictionary09.txt")).unwrap();
    let missing = build_with(&config(out.path()), &options(raw.path().to_path_buf()));
    assert!(matches!(missing, Err(BuildError::Io(_))), "{missing:?}");

    let mut unknown = config(out.path());
    unknown.unk_pos = "名詞,普通名詞,一般,*,*,*".into();
    let unknown = build_with(&unknown, &options(raw_dir()));
    assert!(matches!(unknown, Err(BuildError::Config(_))), "{unknown:?}");

    let mut mixed = config(out.path());
    mixed.lex.push("lex.csv".into());
    let mixed = build_with(&mixed, &options(raw_dir()));
    assert!(matches!(mixed, Err(BuildError::Config(_))), "{mixed:?}");
    assert_eq!(fs::read_dir(out.path()).unwrap().count(), 0);
}

#[test]
fn command_line_builds_the_same_dictionary() {
    let (lib, cli) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    build(lib.path());
    let output = Command::new(env!("CARGO_BIN_EXE_ikari-dict-builder"))
        .args(["--source", "mozc", "--label", "mozc-mini", "--mozc-raw"])
        .arg(raw_dir())
        .arg("--out")
        .arg(cli.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    for name in [GRAMMAR_FILE_NAME, SYSTEM_DICT_FILE_NAME] {
        let read = |dir: &Path| fs::read(dir.join(name)).unwrap();
        assert!(read(lib.path()) == read(cli.path()), "{name}");
    }
}

/// 月の行を足した fixture（一時フォルダの写し）で、ビルドの結果のコストを見る
#[test]
fn kana_readings_prefer_kanji_numerals_except_in_titles() {
    let raw = tempfile::tempdir().unwrap();
    for entry in fs::read_dir(raw_dir()).unwrap() {
        let path = entry.unwrap().path();
        fs::copy(&path, raw.path().join(path.file_name().unwrap())).unwrap();
    }
    let dictionary = raw.path().join("dictionary00.txt");
    let mut text = fs::read_to_string(&dictionary).unwrap();
    if !text.ends_with('\n') {
        text.push('\n');
    }
    for (reading, cost, surface) in [
        ("にがつ", 2775, "2月"),
        ("にがつ", 3275, "二月"),
        ("さんがつのらいおん", 5638, "3月のライオン"),
        ("さんがつのらいおん", 6138, "三月のライオン"),
    ] {
        text.push_str(&format!("{reading}\t{NOUN}\t{NOUN}\t{cost}\t{surface}\n"));
    }
    fs::write(&dictionary, text).unwrap();

    let out = tempfile::tempdir().unwrap();
    build_with(&config(out.path()), &options(raw.path().to_path_buf())).unwrap();
    let cost_of = |reading: &str, surface: &str| {
        lookup(out.path(), reading)
            .into_iter()
            .find(|e| e.0 == surface)
            .unwrap()
            .3
    };
    assert_eq!(cost_of("にがつ", "二月"), 2775);
    assert_eq!(cost_of("にがつ", "2月"), 3275);
    assert_eq!(cost_of("さんがつのらいおん", "3月のライオン"), 5638);
    assert_eq!(cost_of("さんがつのらいおん", "三月のライオン"), 6138);
}
