//! Mozc の出所で作った辞書（IPA 品詞体系）で、語彙集とユーザー辞書が使えることの確認。
//! 合成の辞書は毎回、実物は `IKARI_MOZC_RAW` に元データのディレクトリを指定して `--release -- --ignored`。

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use ikari_core::{Grammar, open_dir};
use ikari_dict_builder::{BuildConfig, BuildOptions, DictSource, build_with, mozc};

const RAW_ENV: &str = "IKARI_MOZC_RAW";
const DICTIONARY_FILES: usize = 10;
const TA: &str = "助動詞,*,*,*,特殊・タ,基本形,た";
const NAI: &str = "助動詞,*,*,*,特殊・ナイ,基本形,ない";
const ROW_COST: i16 = 3000;

/// (読み, 表記, 品詞)
const WORDS: [(&str, &str, &str); 16] = [
    ("ぐぐる", "ググる", "動詞:五段-ラ行"),
    ("ぴよす", "ピヨす", "動詞:五段-サ行"),
    ("ふがむ", "フガむ", "動詞:五段-マ行"),
    ("ふがく", "フガく", "動詞:五段-カ行"),
    ("ふがっていく", "フガっていく", "動詞:五段-カ行"),
    ("ぴよたり", "ピヨたり", "動詞:文語ラ行変格"),
    ("ふがう", "フガう", "動詞:五段-ワア行"),
    ("ばずれる", "バズれる", "動詞:下一段-ラ行"),
    ("ぐぐする", "ググする", "動詞:サ行変格"),
    ("ぴよずる", "ピヨずる", "動詞:サ行変格"),
    ("ふがくる", "フガくる", "動詞:カ行変格"),
    ("えもい", "エモい", "形容詞"),
    ("なうしい", "ナウしい", "形容詞"),
    ("ぴよぴよ", "ピヨ世", "名詞"),
    ("いかりいめ", "ikari-ime", "固有名詞"),
    ("ふがほげ", "フガ法解", "組織"),
];

/// (読み, 1 位の表記)。語の後ろの「た」「ない」は辞書の語
const EXPECTED: [(&str, &str); 31] = [
    ("ぐぐる", "ググる"),
    ("ぐぐった", "ググった"),
    ("ぐぐらない", "ググらない"),
    ("ぐぐれ", "ググれ"),
    ("ぴよした", "ピヨした"),
    ("ぴよさない", "ピヨさない"),
    ("ふがんだ", "フガんだ"),
    ("ふがまない", "フガまない"),
    ("ふがいた", "フガいた"),
    ("ふがかない", "フガかない"),
    ("ふがっていった", "フガっていった"),
    ("ふがっていかない", "フガっていかない"),
    ("ふがっていく", "フガっていく"),
    ("ぴよたり", "ピヨたり"),
    ("ぴよたら", "ピヨたら"),
    ("ぴよたる", "ピヨたる"),
    ("ふがった", "フガった"),
    ("ふがわない", "フガわない"),
    ("ばずれた", "バズれた"),
    ("ばずれない", "バズれない"),
    ("ぐぐした", "ググした"),
    ("ぐぐしない", "ググしない"),
    ("ぴよじた", "ピヨじた"),
    ("ふがこない", "フガこない"),
    ("えもかった", "エモかった"),
    ("えもくない", "エモくない"),
    ("なうしかった", "ナウしかった"),
    ("なうしくない", "ナウしくない"),
    ("ぴよぴよ", "ピヨ世"),
    ("いかりいめ", "ikari-ime"),
    ("ふがほげ", "フガ法解"),
];

fn build_dict(raw: &Path, out_dir: &Path) {
    let cfg = BuildConfig {
        lex: Vec::new(),
        matrix: PathBuf::new(),
        out_dir: out_dir.to_path_buf(),
        unk_pos: mozc::DEFAULT_UNK_POS.to_string(),
        unk_cost: 10_000,
        label: "mozc-user".to_string(),
    };
    let opts = BuildOptions {
        source: DictSource::Mozc,
        mozc_raw: Some(raw.to_path_buf()),
        ..BuildOptions::default()
    };
    build_with(&cfg, &opts).expect("build the Mozc dictionary");
}

/// 利用者の語に要る品詞だけを持つ、合成の元データ。行は、どの品詞にも 1 つ（コストの統計のため）と、た・だ・ない。
fn write_synthetic_raw(dir: &Path) {
    let mut names: BTreeSet<String> = [
        "名詞,一般,*,*,*,*,*",
        "名詞,サ変接続,*,*,*,*,*",
        "名詞,形容動詞語幹,*,*,*,*,*",
        "名詞,固有名詞,一般,*,*,*,*",
        "名詞,固有名詞,組織,*,*,*,*",
        "名詞,固有名詞,人名,一般,*,*,*",
        "名詞,固有名詞,人名,姓,*,*,*",
        "名詞,固有名詞,人名,名,*,*,*",
        "名詞,固有名詞,地域,一般,*,*,*",
        "副詞,一般,*,*,*,*,*",
        "感動詞,*,*,*,*,*,*",
        "形容詞,自立,*,*,*,文語基本形,*",
        TA,
        NAI,
    ]
    .map(String::from)
    .into();
    for conj_type in [
        "五段動詞",
        "五段・カ行イ音便",
        "五段・ワ行促音便",
        "一段",
        "サ変",
        "カ変・クル",
        "ラ変",
        "文語",
    ] {
        for form in ["基本形", "仮定形", "未然形", "未然ウ接続", "連用形"] {
            names.insert(format!("動詞,自立,*,*,{conj_type},{form},*"));
        }
        if conj_type.starts_with("五段") {
            names.insert(format!("動詞,自立,*,*,{conj_type},連用タ接続,*"));
        }
    }
    names.insert("動詞,自立,*,*,ラ変,体言接続,*".to_owned());
    for conj_type in ["形容詞・アウオ段", "形容詞・イ段"] {
        for form in ["基本形", "仮定形", "未然ヌ接続", "連用タ接続", "連用テ接続"]
        {
            names.insert(format!("形容詞,自立,*,*,{conj_type},{form},*"));
        }
    }
    let names: Vec<String> = std::iter::once("BOS/EOS,*,*,*,*,*,*".to_owned())
        .chain(names)
        .collect();

    let id_def: String = names
        .iter()
        .enumerate()
        .map(|(id, name)| format!("{id} {name}\n"))
        .collect();
    fs::write(dir.join("id.def"), id_def).unwrap();
    let n = names.len();
    fs::write(
        dir.join("connection_single_column.txt"),
        format!("{n}\n{}", "1000\n".repeat(n * n)),
    )
    .unwrap();

    let id = |name: &str| names.iter().position(|n| n == name).unwrap();
    let mut rows: String = (1..n)
        .map(|id| format!("ん\t{id}\t{id}\t{ROW_COST}\t印{id}\n"))
        .collect();
    for (reading, name) in [("た", TA), ("だ", TA), ("ない", NAI)] {
        let id = id(name);
        rows.push_str(&format!("{reading}\t{id}\t{id}\t0\t{reading}\n"));
    }
    for i in 0..DICTIONARY_FILES {
        let text = if i == 0 { rows.as_str() } else { "" };
        fs::write(dir.join(format!("dictionary{i:02}.txt")), text).unwrap();
    }
}

fn ikari(user: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_ikari"))
        .env("IKARI_USER_DIR", user)
        .args(args)
        .output()
        .expect("spawn ikari");
    let stdout = String::from_utf8(out.stdout).unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{args:?}: {stdout}\n{stderr}");
    // 語彙集やユーザー辞書が読めないときは、変換は続けて警告だけを出す
    assert!(!stderr.contains("warning"), "{args:?}: {stderr}");
    stdout
}

/// 1 位の表記
fn convert(dict: &str, user: &Path, reading: &str) -> String {
    let stdout = ikari(
        user,
        &[
            "--dict", dict, "--input", "kana", "--ranker", "cost", "--format", "tsv", "-n", "1",
            reading,
        ],
    );
    stdout.split('\t').nth(1).unwrap_or_default().to_owned()
}

fn check_user_words(dict: &Path) {
    let user = tempfile::tempdir().unwrap();
    let dict_arg = dict.to_str().unwrap();
    for (reading, surface, pos) in WORDS {
        ikari(user.path(), &["user-dict", "add", reading, surface, pos]);
    }
    let report = ikari(user.path(), &["user-dict", "--dict", dict_arg, "check"]);
    assert!(report.contains("エラー 0、警告 0"), "{report}");

    for (reading, expected) in EXPECTED {
        assert_eq!(convert(dict_arg, user.path(), reading), expected);
    }
    // 同梱の語彙集
    assert_eq!(convert(dict_arg, user.path(), "えーだぶりゅーえす"), "AWS");
}

#[test]
fn user_words_and_packs_work_with_a_synthetic_ipadic_dictionary() {
    let (raw, dict) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    write_synthetic_raw(raw.path());
    build_dict(raw.path(), dict.path());
    check_user_words(dict.path());
}

/// この辞書で使えない品詞の語があっても、ほかの語は使える
#[test]
fn an_unusable_word_does_not_disable_the_others() {
    let (raw, dict) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    write_synthetic_raw(raw.path());
    build_dict(raw.path(), dict.path());
    let user = tempfile::tempdir().unwrap();
    for (reading, surface, pos) in [
        ("ふがく", "フガく", "動詞:文語下二段-カ行"),
        ("ぐぐる", "ググる", "動詞:五段-ラ行"),
    ] {
        ikari(user.path(), &["user-dict", "add", reading, surface, pos]);
    }
    let out = Command::new(env!("CARGO_BIN_EXE_ikari"))
        .env("IKARI_USER_DIR", user.path())
        .arg("--dict")
        .arg(dict.path())
        .args(["--ranker", "cost", "--format", "tsv", "-n", "1", "ぐぐった"])
        .output()
        .expect("spawn ikari");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stdout.contains("ググった"), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("ユーザー辞書の 1 語を使えません"),
        "{stderr}"
    );
    assert!(stderr.contains("文語下二段-カ行"), "{stderr}");
}

#[test]
#[ignore = "needs the real Mozc dictionary (IKARI_MOZC_RAW)"]
fn user_words_and_packs_work_with_the_real_mozc_dictionary() {
    let raw = PathBuf::from(std::env::var_os(RAW_ENV).expect("set IKARI_MOZC_RAW"));
    let dict = tempfile::tempdir().unwrap();
    build_dict(&raw, dict.path());
    check_user_words(dict.path());

    // コストの統計が無い（0 の）品詞を、利用者の語に使わない
    let loaded = open_dir(dict.path()).unwrap();
    let rules = loaded.grammar.conj_rules();
    assert!(!rules.is_empty());
    for pos_id in rules.iter().flat_map(|r| [r.base_pos, r.target_pos]) {
        let cost = loaded.grammar.pos_info(pos_id).unwrap().user_cost;
        assert!(cost > 0, "{:?}", loaded.grammar.pos_name(pos_id));
    }
}
