//! 当たった語の一覧の書き出し（ADR 0090 段 2b。feature `dev-knobs`）の結合テスト。
//! 守ること: 由来の分け方と TSV の形、辞書（grammar.bin、system.dict）が書き出しの有無でバイト単位で同じこと。
#![cfg(feature = "dev-knobs")]

use std::fs;
use std::path::{Path, PathBuf};

use ikari_dict_builder::{
    BuildConfig, BuildOptions, ChiveVocab, Policy, build_with, build_with_mark_list,
};
use ikari_dict_format::{GRAMMAR_FILE_NAME, SYSTEM_DICT_FILE_NAME};

const NOUN: &str = "名詞,普通名詞,一般,*,*,*";
const PROPER: &str = "名詞,固有名詞,一般,*,*,*";
const MATRIX: &str = "3 3\n0 0 0\n0 1 0\n0 2 0\n1 0 0\n1 1 0\n1 2 0\n2 0 0\n2 1 0\n2 2 0\n";

fn row(surface: &str, pos: &str, reading: &str, cost: i32) -> String {
    format!("{surface},1,1,{cost},{surface},{pos},{reading},{surface},*,A,*,*,*,*")
}

fn write(dir: &Path, name: &str, lines: &[String]) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, lines.join("\n") + "\n").unwrap();
    path
}

fn setup(dir: &Path) -> (BuildConfig, BuildOptions) {
    let core = write(
        dir,
        "core.csv",
        &[
            row("体制", NOUN, "タイセイ", 5712),
            row("形態素", NOUN, "ケイタイソ", 5000),
            row("大阪", PROPER, "オオサカ", 4000),
        ],
    );
    let notcore = write(dir, "notcore_lex.csv", &[row("沼", NOUN, "ヌマ", 1)]);
    let town = write(
        dir,
        "town_lex.csv",
        &[row("大坂町", PROPER, "オオサカチョウ", 3000)],
    );
    let webwords = write(
        dir,
        "webwords_lex.csv",
        &[row("メロい", NOUN, "メロイ", 3000)],
    );
    let chain = write(
        dir,
        "chain_lex.csv",
        &[row(
            "大阪府大坂町",
            PROPER,
            "オオサカフオオサカチョウ",
            2000,
        )],
    );
    let matrix = dir.join("matrix.def");
    fs::write(&matrix, MATRIX).unwrap();
    let cfg = BuildConfig {
        lex: vec![core],
        matrix,
        out_dir: dir.join("out"),
        unk_pos: NOUN.to_string(),
        unk_cost: 10000,
        label: "test".to_string(),
    };
    let opts = BuildOptions {
        policy: Policy::parse("frequent_compound\t-8000\n").unwrap(),
        chive_vocab: Some(ChiveVocab::from_keys(
            ["体制", "形態素"].map(str::to_string),
        )),
        notcore_lex: vec![notcore, town, webwords],
        chain_lex: vec![chain],
        ..BuildOptions::default()
    };
    (cfg, opts)
}

fn dict_bytes(dir: &Path) -> (Vec<u8>, Vec<u8>) {
    (
        fs::read(dir.join("out").join(GRAMMAR_FILE_NAME)).unwrap(),
        fs::read(dir.join("out").join(SYSTEM_DICT_FILE_NAME)).unwrap(),
    )
}

#[test]
fn mark_list_has_origins_and_does_not_change_the_dict() {
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, opts) = setup(tmp.path());
    build_with(&cfg, &opts).unwrap();
    let plain = dict_bytes(tmp.path());
    fs::remove_dir_all(tmp.path().join("out")).unwrap();

    let list = tmp.path().join("marks.tsv");
    build_with_mark_list(&cfg, &opts, &list).unwrap();
    assert_eq!(
        dict_bytes(tmp.path()),
        plain,
        "the dict must be byte-identical"
    );

    let text = fs::read_to_string(&list).unwrap();
    let mut lines = text.lines();
    assert!(lines.next().unwrap().starts_with("# reading\t"));
    let body: Vec<Vec<&str>> = lines.map(|l| l.split('\t').collect()).collect();
    assert!(body.iter().all(|c| c.len() == 6), "{text}");
    let has = |surface: &str, origin: &str| body.iter().any(|c| c[1] == surface && c[5] == origin);
    assert!(has("沼", "new_word"), "{text}");
    assert!(has("大坂町", "town"), "{text}");
    assert!(has("メロい", "webwords"), "{text}");
    assert!(has("大阪府大坂町", "chain"), "{text}");
    assert!(has("形態素", "frequent_compound"), "{text}");
    // Core の 2 文字の語、由来のない語は載らない
    assert!(!body.iter().any(|c| c[1] == "体制"), "{text}");
}

#[test]
fn mark_list_output_is_deterministic() {
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, opts) = setup(tmp.path());
    let a = tmp.path().join("a.tsv");
    let b = tmp.path().join("b.tsv");
    build_with_mark_list(&cfg, &opts, &a).unwrap();
    build_with_mark_list(&cfg, &opts, &b).unwrap();
    assert_eq!(fs::read(a).unwrap(), fs::read(b).unwrap());
}
