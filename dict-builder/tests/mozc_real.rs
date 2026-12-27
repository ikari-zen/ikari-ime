//! 実物の Mozc の辞書でビルドする（重い。`IKARI_MOZC_RAW` に元データのディレクトリを指定して `--release -- --ignored`）。

use std::fs;
use std::path::PathBuf;

use ikari_dict_builder::{
    BuildConfig, BuildOptions, DictSource, SKIP_DUPLICATE, build_with, mozc, verify,
};
use ikari_dict_format::{
    GRAMMAR_FILE_NAME, GrammarLayout, matrix_cost, parse_grammar_layout, read_pos_record,
};

const RAW_ENV: &str = "IKARI_MOZC_RAW";
const SURU_CONTINUATIVE: &str = "動詞,自立,*,*,サ変・スル,連用形,*";
const MASU: &str = "助動詞,*,*,*,特殊・マス,基本形,ます";

/// 左右が同じ組の品詞の ID
fn id_of(bytes: &[u8], g: &GrammarLayout, name: &str) -> u16 {
    (0..g.pos_count)
        .filter_map(|id| read_pos_record(&bytes[g.pos.clone()], g.pos_count, id as u16))
        .find(|r| r.name == name)
        .unwrap_or_else(|| panic!("{name} is not in the part-of-speech table"))
        .rep_left_id
}

#[test]
#[ignore = "needs the real Mozc dictionary (IKARI_MOZC_RAW)"]
fn real_dictionary_builds_with_the_right_matrix_direction() {
    let raw = PathBuf::from(std::env::var_os(RAW_ENV).expect("set IKARI_MOZC_RAW"));
    let out = tempfile::tempdir().unwrap();
    let cfg = BuildConfig {
        lex: Vec::new(),
        matrix: PathBuf::new(),
        out_dir: out.path().to_path_buf(),
        unk_pos: mozc::DEFAULT_UNK_POS.to_string(),
        unk_cost: 10_000,
        label: "mozc-real".to_string(),
    };
    let opts = BuildOptions {
        source: DictSource::Mozc,
        mozc_raw: Some(raw),
        ..BuildOptions::default()
    };
    let report = build_with(&cfg, &opts).unwrap();
    println!("{report}");
    assert_eq!(verify(out.path()).unwrap().entries, report.entries);
    // 読んだ行は、入れた行・重複・それ以外の除外のどれかになる（約 128 万行のうち、重複が約 6.5 万）
    let skipped = |reason: &str| report.skipped.get(reason).copied().unwrap_or(0);
    let duplicates = skipped(SKIP_DUPLICATE);
    let skipped_total: usize = report.skipped.values().sum();
    assert_eq!(report.entries + skipped_total, report.rows_read);
    assert!(duplicates > 0);
    // 重複を除いた除外（読みと印、読みに無い文字）は、読んだ行の 1% 未満
    let removed = skipped_total - duplicates;
    assert!(removed * 100 < report.rows_read, "removed {removed} rows");
    assert!(report.entries * 100 > report.rows_read * 94);

    let bytes = fs::read(out.path().join(GRAMMAR_FILE_NAME)).unwrap();
    let g = parse_grammar_layout(&bytes).unwrap();
    let cost = |prev, next| {
        matrix_cost(
            &bytes[g.matrix.clone()],
            g.prev_right_size,
            g.next_left_size,
            prev,
            next,
        )
    };
    // Mozc は文末への連接をすべて 0 にしている。向きを取り違えると、これが文頭からの連接になる
    let ids = 1..g.prev_right_size;
    assert!(ids.clone().all(|id| cost(id, g.bos_eos_id) == 0));
    assert!(ids.clone().all(|id| cost(g.bos_eos_id, id) > 0));
    // 「し → ます」は「ます → し」より安い
    let (shi, masu) = (
        id_of(&bytes, &g, SURU_CONTINUATIVE),
        id_of(&bytes, &g, MASU),
    );
    assert!(cost(shi, masu) < cost(masu, shi));
}
