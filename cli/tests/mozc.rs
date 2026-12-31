//! Mozc の出所で作った辞書（手で作った `testdata/mozc-mini`）を `ikari` で開いて変換できることの確認。

use std::path::{Path, PathBuf};
use std::process::Command;

use ikari_dict_builder::{BuildConfig, BuildOptions, DictSource, build_with, mozc};

fn build_mini_dict(out_dir: &Path) {
    let cfg = BuildConfig {
        lex: Vec::new(),
        matrix: PathBuf::new(),
        out_dir: out_dir.to_path_buf(),
        unk_pos: mozc::DEFAULT_UNK_POS.to_string(),
        unk_cost: 10_000,
        label: "mozc-mini".to_string(),
    };
    let opts = BuildOptions {
        source: DictSource::Mozc,
        mozc_raw: Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../testdata/mozc-mini")),
        ..BuildOptions::default()
    };
    build_with(&cfg, &opts).expect("build the Mozc fixture dictionary");
}

/// 1 位の候補。実機のユーザーデータを読まないよう、空の一時フォルダを `IKARI_USER_DIR` に指定する
fn first_candidate(dict: &Path, reading: &str) -> String {
    let user = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_ikari"))
        .env("IKARI_USER_DIR", user.path())
        .arg("--dict")
        .arg(dict)
        .args(["--format", "tsv", "-n", "5", reading])
        .output()
        .expect("spawn ikari");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        out.status.success(),
        "stdout: {stdout}\nstderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    stdout.lines().next().unwrap_or_default().to_owned()
}

#[test]
fn converts_with_the_mozc_dictionary() {
    let dict = tempfile::tempdir().unwrap();
    build_mini_dict(dict.path());
    // 連接表の向きが逆だと 犬荷 が勝つ
    let first = first_candidate(dict.path(), "いぬに");
    assert!(first.contains("犬に"), "{first}");
    // 左右の ID が違う 1 語と、その前の助詞
    let first = first_candidate(dict.path(), "いぬにきた");
    assert!(first.contains("犬に来た"), "{first}");
}
