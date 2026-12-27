//! 品詞の体系（`pos_scheme`）を足しても、Sudachi 版の出力がバイト単位で変わらないことの確認（Mozc 乗り換えの契約）。

use std::fs;
use std::path::Path;

use ikari_dict_builder::{BuildConfig, build};
use ikari_dict_format::{GRAMMAR_FILE_NAME, SYSTEM_DICT_FILE_NAME, parse_dict_layout};
use sha2::{Digest, Sha256};

const FIXTURE_DIR: &str = "../testdata/sudachi-mini";
/// `pos_scheme` を足す前（main 8ff526b）の builder で作った、fixture の grammar.bin の sha256 と system.dict の dict_id
/// （system.dict はメタ情報に builder の版が入るので、ファイル全体ではなく内容のハッシュで見る）。
/// 形式や fixture を意図して変えたときだけ更新する
const GRAMMAR_SHA256: &str = "4fbbf0b1276fc2a54aa863d1a06d140bbfff14f95cc89f5c6fbd877c2cec13e9";
const SYSTEM_DICT_ID: u64 = 16_747_276_134_616_340_937;

fn sha256_hex(path: &Path) -> String {
    Sha256::digest(fs::read(path).unwrap())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn sudachi_output_bytes_are_unchanged() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE_DIR);
    let out = tempfile::tempdir().unwrap();
    build(&BuildConfig {
        lex: vec![fixture.join("lex.csv")],
        matrix: fixture.join("matrix.def"),
        out_dir: out.path().to_path_buf(),
        unk_pos: "名詞,普通名詞,一般,*,*,*".to_string(),
        unk_cost: 10000,
        label: "sudachi-mini".to_string(),
    })
    .unwrap();
    assert_eq!(
        sha256_hex(&out.path().join(GRAMMAR_FILE_NAME)),
        GRAMMAR_SHA256
    );
    let dict = fs::read(out.path().join(SYSTEM_DICT_FILE_NAME)).unwrap();
    assert_eq!(parse_dict_layout(&dict).unwrap().dict_id, SYSTEM_DICT_ID);
}
