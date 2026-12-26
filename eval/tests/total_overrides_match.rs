//! 突き合わせ（ADR 0087 §3.6 の 3）: 辞書 A に総額の表を `Converter::with_penalty_overrides`（項目 4 の層）で被せて
//! align した結果と、同じ表で `build_with_total_overrides` により作り直した辞書 B を層なしで align した結果が、
//! top1・gold・competitor の total と、各語の cost・penalty・node_cost で一致すること。
//! 同じ表のテキストを、eval の解析器（`load_key_rows`）と dict-builder の解析器（`TotalOverrideTable::parse`）の両方に読ませるので、
//! 表の形式のずれもここで止まる。辞書と表の値は人工のもの（学習した値ではない）。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ikari_core::{
    AlignReport, Context, ConvertOptions, Converter, CostRanker, PathReport, WordKey, open_dir,
};
use ikari_dict_builder::{
    BuildConfig, BuildOptions, Policy, TotalOverrideTable, build_with, build_with_total_overrides,
};
use ikari_dict_format::{SYSTEM_DICT_FILE_NAME, parse_dict_layout};
use ikari_eval::align::build_overrides;
use ikari_eval::resolve_keys::load_key_rows;

const NOUN: &str = "名詞,普通名詞,一般,*,*,*";
const PARTICLE: &str = "助詞,格助詞,*,*,*,*";
/// ID 0 が BOS/EOS、1 が名詞、2 が格助詞「の」（連接コストはすべて 0）
const MATRIX: &str = "3 3\n0 0 0\n0 1 0\n0 2 0\n1 0 0\n1 1 0\n1 2 0\n2 0 0\n2 1 0\n2 2 0\n";
const COUNTER_NOUN: &str = "名詞,普通名詞,助数詞可能,*,*,*";
const NO_ID: u16 = 2;
/// 件の補正（ADR 0054）の δ。閾値 T = 件 − 県 = 3000 を超える
const KEN_DELTA: i32 = 6000;
const TABLE_NAME: &str = "learned.tsv";
const TABLE_HEADER: &str = "reading\tsurface\tleft_id\tright_id\tpos_id\ttarget_total";
/// (読み, 正解の表記)。1 語の同音語と、助詞をはさむ複数語
const CASES: [(&str, &str); 7] = [
    ("はし", "箸"),
    ("はし", "橋"),
    ("かわのはし", "川の端"),
    ("かわのはし", "河の橋"),
    ("はしのかわ", "橋の川"),
    // 件は、補正で左 ID が付け替わる行（align が報告する付け替え後の ID で表を作る）
    ("かわのけん", "川の件"),
    ("かわのけん", "川の県"),
];

fn row(surface: &str, cost: i32, pos: &str, reading: &str) -> String {
    row_with_id(surface, 1, cost, pos, reading)
}

fn row_with_id(surface: &str, id: u16, cost: i32, pos: &str, reading: &str) -> String {
    format!("{surface},{id},{id},{cost},{surface},{pos},{reading},{surface},*,A,*,*,*,*")
}

fn config(dir: &Path, name: &str) -> BuildConfig {
    let lex = dir.join("lex.csv");
    let lines = [
        row("橋", 3000, NOUN, "ハシ"),
        row("箸", 3500, NOUN, "ハシ"),
        row("端", 4000, NOUN, "ハシ"),
        row("川", 2000, NOUN, "カワ"),
        row("河", 3000, NOUN, "カワ"),
        row_with_id("の", NO_ID, 500, PARTICLE, "ノ"),
        row("県", 1000, NOUN, "ケン"),
        row("件", 4000, COUNTER_NOUN, "ケン"),
    ];
    fs::write(&lex, lines.join("\n") + "\n").unwrap();
    let matrix = dir.join("matrix.def");
    fs::write(&matrix, MATRIX).unwrap();
    BuildConfig {
        lex: vec![lex],
        matrix,
        out_dir: dir.join(name),
        unk_pos: NOUN.to_owned(),
        unk_cost: 10_000,
        label: "match".to_owned(),
    }
}

fn converter(dir: &Path) -> Converter {
    let loaded = open_dir(dir).unwrap();
    Converter::new(
        loaded.dict,
        loaded.grammar,
        Arc::new(CostRanker),
        ConvertOptions::default(),
    )
    .unwrap()
}

fn align_all(converter: &Converter) -> Vec<AlignReport> {
    CASES
        .iter()
        .map(|(reading, gold)| converter.align(reading, &Context::new(), gold))
        .collect()
}

fn paths(report: &AlignReport) -> [Option<&PathReport>; 3] {
    [
        report.top1.as_ref(),
        report.gold.as_ref(),
        report.competitor.as_ref(),
    ]
}

/// 目標の総額。負の総額、i16 の両端（penalty が下端になる / 総額が 32766）、cost と同じ（penalty 0）、ふつうの値を割り当てる
fn target_for(index: usize, cost: i32) -> i32 {
    match index % 5 {
        0 => -2000,
        1 => 32_766,
        2 => cost - i32::from(i16::MAX) - 1,
        3 => cost + 500,
        _ => cost,
    }
}

#[test]
fn rebuilt_dictionary_and_the_override_layer_agree_on_every_total() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg_a = config(tmp.path(), "a");
    let opts = BuildOptions {
        policy: Policy::parse(&format!("matter_ken_after_no\t{KEN_DELTA}\n")).unwrap(),
        ..BuildOptions::default()
    };
    build_with(&cfg_a, &opts).unwrap();
    let a = converter(&cfg_a.out_dir);
    let base_id = parse_dict_layout(&fs::read(cfg_a.out_dir.join(SYSTEM_DICT_FILE_NAME)).unwrap())
        .unwrap()
        .dict_id;

    // 辞書 A を align して、top1・gold・competitor に出る辞書の語（キーと cost）を集める（学習の材料の取り方と同じ）
    let plain = align_all(&a);
    let mut keys: BTreeMap<(String, String, u16, u16, u16), i32> = BTreeMap::new();
    for report in &plain {
        for path in paths(report).into_iter().flatten() {
            for w in path.words.iter().filter(|w| !w.unknown) {
                let k: WordKey = w.key().unwrap();
                keys.insert(
                    (k.reading, k.surface, k.left_id, k.right_id, k.pos_id),
                    w.cost,
                );
            }
        }
    }
    // 件の行は、補正で付け替わった左 ID（連接表の元の ID 1 ではない）で報告される
    assert!(
        keys.keys()
            .any(|(_, surface, left, ..)| surface == "件" && *left != 1),
        "the ken row should be reached with its new left id: {keys:?}"
    );
    assert!(
        keys.len() >= 5,
        "fixture should reach several rows: {keys:?}"
    );

    let mut text =
        format!("#! base_system_dict_id={base_id:#018x}\n# artificial values\n{TABLE_HEADER}\n");
    for (i, ((reading, surface, left, right, pos), cost)) in keys.iter().enumerate() {
        let target = target_for(i, *cost);
        text.push_str(&format!(
            "{reading}\t{surface}\t{left}\t{right}\t{pos}\t{target}\n"
        ));
    }

    // 項目 4 の層: 辞書 A のまま、表を被せる
    let rows = load_key_rows(&text, true).unwrap();
    assert_eq!(rows.len(), keys.len());
    let (overrides, summary) =
        build_overrides(&a, &rows, &PathBuf::from(TABLE_NAME), &text).unwrap();
    assert!(summary.penalty_negative > 0 && summary.penalty_positive > 0);
    let layered = a.with_penalty_overrides(overrides);
    let layered_reports = align_all(&layered);

    // 項目 2: 同じ表で辞書を作り直し（B）、層なしで align する
    let table = TotalOverrideTable::parse(&text, TABLE_NAME).unwrap();
    assert_eq!(table.rows.len(), rows.len());
    let cfg_b = config(tmp.path(), "b");
    build_with_total_overrides(&cfg_b, &opts, &table).unwrap();
    let rebuilt_reports = align_all(&converter(&cfg_b.out_dir));

    // 上書きが効いていること（効かない表では、この突き合わせは何も確かめない）
    assert_ne!(
        totals(&plain),
        totals(&layered_reports),
        "the table should change at least one total"
    );
    assert_eq!(totals(&layered_reports), totals(&rebuilt_reports));
    for (case, (l, r)) in layered_reports.iter().zip(&rebuilt_reports).enumerate() {
        assert_eq!(l.status, r.status, "case {case}");
        assert_eq!(l.diff, r.diff, "case {case}");
        for (which, (lp, rp)) in paths(l).into_iter().zip(paths(r)).enumerate() {
            let (Some(lp), Some(rp)) = (lp, rp) else {
                assert_eq!(lp.is_some(), rp.is_some(), "case {case} path {which}");
                continue;
            };
            assert_eq!(lp.surface, rp.surface, "case {case} path {which}");
            assert_eq!(lp.total, rp.total, "case {case} path {which}");
            assert_eq!(lp.words.len(), rp.words.len());
            for (lw, rw) in lp.words.iter().zip(&rp.words) {
                let at = format!("case {case} path {which} word {}", lw.surface);
                assert_eq!(lw.surface, rw.surface, "{at}");
                assert_eq!(lw.cost, rw.cost, "{at}");
                assert_eq!(lw.penalty, rw.penalty, "{at}");
                assert_eq!(lw.node_cost, rw.node_cost, "{at}");
            }
        }
    }
}

/// 各件の (top1, gold, competitor) の total
fn totals(reports: &[AlignReport]) -> Vec<[Option<i32>; 3]> {
    reports
        .iter()
        .map(|r| paths(r).map(|p| p.map(|p| p.total)))
        .collect()
}

/// 表の形の揺れ（列の順、CRLF、空行、コメント行）を、2 つの解析器が同じに読むこと（行番号、キー、目標を要素ごとに比べる）
#[test]
fn both_table_parsers_read_the_same_rows_from_a_messy_table() {
    let text = "#! base_system_dict_id=0x00000000000000ab\r\n\
                \r\n\
                # a comment\r\n\
                target_total\tpos_id\treading\tright_id\tsurface\tleft_id\r\n\
                \r\n\
                -2000\t3\tはし\t1\t橋\t1\r\n\
                # between rows\r\n\
                32766\t0\tかわ\t2\t川\t4\r\n";
    let eval_rows = load_key_rows(text, true).unwrap();
    let builder_rows = TotalOverrideTable::parse(text, TABLE_NAME).unwrap().rows;
    assert_eq!(eval_rows.len(), builder_rows.len());
    assert_eq!(eval_rows.len(), 2);
    for (e, b) in eval_rows.iter().zip(&builder_rows) {
        assert_eq!(e.line, b.line);
        assert_eq!(
            (
                e.key.reading.as_str(),
                e.key.surface.as_str(),
                e.key.left_id,
                e.key.right_id,
                e.key.pos_id
            ),
            (
                b.reading.as_str(),
                b.surface.as_str(),
                b.left_id,
                b.right_id,
                b.pos_id
            )
        );
        assert_eq!(e.target_total, Some(b.target_total));
    }
    assert_eq!(
        (eval_rows[0].line, eval_rows[1].line),
        (6, 8),
        "lines count comments and blank lines"
    );
}
