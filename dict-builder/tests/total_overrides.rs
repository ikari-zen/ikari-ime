//! 総額の書き戻し（ADR 0087。feature `dev-knobs`）の結合テスト。小さな固定の辞書で、
//! 上書きが指定した行の penalty だけを `目標 − cost` にし、ほかの行・cost・grammar.bin を変えないことと、
//! 表の誤りが行番号つきで止まり、何も書かないことを確かめる。表の値はすべて人工のもの（学習した値ではない）。
//!
//! 「キーが複数の行に当たる」誤り（`key matches N rows`）は、重複除去（`finish`）のあとの
//! `(読み, 表記, left_id, right_id, pos_id)` が一意なので（ADR 0087 §1.3）、辞書を作る経路では起こせない。
//! 起きないはずの場合に黙って 1 つを選ばないための防御で、テストでは作れない。

#![cfg(feature = "dev-knobs")]

use std::fs;
use std::path::{Path, PathBuf};

use ikari_dict_builder::{
    BuildConfig, BuildError, BuildOptions, BuildReport, ChiveVocab, Policy, TotalOverrideTable,
    TotalOverridesBuild, build_with, build_with_total_overrides,
};
use ikari_dict_format::{
    GRAMMAR_FILE_NAME, IME_EXCLUDED, SYSTEM_DICT_FILE_NAME, index_for_each, parse_dict_layout,
    read_raw_entry, read_surface, unpack_index_value,
};

const NOUN: &str = "名詞,普通名詞,一般,*,*,*";
const SAHEN: &str = "名詞,普通名詞,サ変可能,*,*,*";
const COUNTER_NOUN: &str = "名詞,普通名詞,助数詞可能,*,*,*";
const PLACE: &str = "名詞,固有名詞,地名,一般,*,*";
const CASE_PARTICLE: &str = "助詞,格助詞,*,*,*,*";
const RENTAI: &str = "連体詞,*,*,*,*,*";

// ID の割り当て（cost(a, b) = a * 10 + b の連接表）
const SIZE: u16 = 7;
const NO_ID: u16 = 1;
const VERB_ID: u16 = 2;
const PREFECTURE_ID: u16 = 3;
const MATTER_ID: u16 = 4;
const RENTAI_ID: u16 = 5;
const OTHER_ID: u16 = 6;
const BOS_EOS: u16 = 0;
const MATTER_COST: i32 = 100;
const PREFECTURE_COST: i32 = 10;
const VOCAB_SIZE: usize = 40_000;
const BASE_HEADER: &str = "#! base_system_dict_id=";
const TABLE_HEADER: &str = "reading\tsurface\tleft_id\tright_id\tpos_id\ttarget_total";

fn row(surface: &str, left: u16, right: u16, cost: i32, pos: &str, reading: &str) -> String {
    format!("{surface},{left},{right},{cost},{surface},{pos},{reading},{surface},*,A,*,*,*,*")
}

fn verb(surface: &str, cost: i32, reading: &str, dict_form: usize) -> String {
    format!(
        "{surface},{VERB_ID},{VERB_ID},{cost},{surface},動詞,一般,*,*,下一段-マ行,終止形-一般,{reading},取る,{dict_form},A,*,*,*,*"
    )
}

fn matrix_text() -> String {
    let mut s = format!("{SIZE} {SIZE}\n");
    for a in 0..SIZE {
        for b in 0..SIZE {
            s.push_str(&format!("{a} {b} {}\n", i32::from(a) * 10 + i32::from(b)));
        }
    }
    s
}

/// 閾値 T = (の → 件 → EOS) − (の → 県 → EOS)（件と県の penalty が 0 のとき）
fn threshold() -> i32 {
    let path = |left: u16, right: u16, cost: i32| {
        i32::from(NO_ID) * 10 + i32::from(left) + cost + i32::from(right) * 10 + i32::from(BOS_EOS)
    };
    path(MATTER_ID, MATTER_ID, MATTER_COST) - path(PREFECTURE_ID, PREFECTURE_ID, PREFECTURE_COST)
}

/// 順位 = 並びの位置。ほかは埋め草。語彙の 1000 位までの語の `lemma_rank` は 0
fn vocab() -> ChiveVocab {
    let mut keys: Vec<String> = (0..VOCAB_SIZE).map(|i| format!("k{i}")).collect();
    for (rank, word) in [
        (5, "県"),
        (6, "件"),
        (10, "看守"),
        (500, "看取"),
        (20, "取る"),
        (30, "捕る"),
        (100, "渋谷"),
        (30_000, "シブヤ"),
    ] {
        keys[rank] = word.to_string();
    }
    ChiveVocab::from_keys(keys)
}

fn policy_text(delta: i32, with_peers: bool) -> String {
    let mut text =
        format!("lemma_rank\t2000\nkun_lemma_default\t-50\nmatter_ken_after_no\t{delta}\n");
    if with_peers {
        text.push_str("katakana_place_peer\t600\ndefault_cost_homophone\t600\n");
    }
    text
}

struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// 入力を書いて、(設定, オプション) を返す。出力先は `out/<name>`
    fn inputs(&self, name: &str, delta: i32, with_peers: bool) -> (BuildConfig, BuildOptions) {
        self.inputs_with_policy(name, &policy_text(delta, with_peers))
    }

    fn inputs_with_policy(&self, name: &str, policy: &str) -> (BuildConfig, BuildOptions) {
        let core_rows = vec![
            // 取る系は dict_form が入力の行番号（先頭の 3 行）
            verb("取る", 7000, "トル", 0),
            verb("捕る", 5266, "トル", 1),
            verb("摂る", 7876, "トル", 2),
            row("の", NO_ID, NO_ID, 50, CASE_PARTICLE, "ノ"),
            row(
                "県",
                PREFECTURE_ID,
                PREFECTURE_ID,
                PREFECTURE_COST,
                NOUN,
                "ケン",
            ),
            row(
                "件",
                MATTER_ID,
                MATTER_ID,
                MATTER_COST,
                COUNTER_NOUN,
                "ケン",
            ),
            row("この", RENTAI_ID, RENTAI_ID, 30, RENTAI, "コノ"),
            row("語", OTHER_ID, OTHER_ID, 70, NOUN, "ゴ"),
            // 規則 H（同じ読みで頻度の高い 看守 の総額を、まれな 看取 の総額 − 余白まで下げる）
            row("看守", OTHER_ID, OTHER_ID, 7401, NOUN, "カンシュ"),
            row("看取", OTHER_ID, OTHER_ID, 6519, SAHEN, "カンシュ"),
            // katakana_place_peer（漢字の地名 渋谷 の総額に、カタカナの シブヤ をそろえる）
            row("渋谷", OTHER_ID, OTHER_ID, 5000, PLACE, "シブヤ"),
            row("シブヤ", OTHER_ID, OTHER_ID, 2000, PLACE, "シブヤ"),
            // 総額 0 と cost 0 の行（penalty 32767 の誤りを作る）
            row("無", OTHER_ID, OTHER_ID, 0, NOUN, "ム"),
            // 固定の規則で変換に使わない行（波ダッシュで、読みに長音がない）
            row("あ\u{301C}い", OTHER_ID, OTHER_ID, 4000, NOUN, "アイ"),
        ];
        let write = |file: &str, lines: &[String]| {
            let p = self.path(file);
            fs::write(&p, lines.join("\n") + "\n").unwrap();
            p
        };
        let lex = write("lex.csv", &core_rows);
        let notcore = write(
            "notcore.csv",
            &[row("新語", OTHER_ID, OTHER_ID, 6000, NOUN, "シンゴ")],
        );
        let chain = write(
            "chain.csv",
            &[row("連なり", OTHER_ID, OTHER_ID, 2000, NOUN, "ツラナリ")],
        );
        let matrix = self.path("matrix.def");
        fs::write(&matrix, matrix_text()).unwrap();
        let cfg = BuildConfig {
            lex: vec![lex],
            matrix,
            out_dir: self.path(name),
            unk_pos: NOUN.to_string(),
            unk_cost: 10000,
            label: "test".to_string(),
        };
        let opts = BuildOptions {
            policy: Policy::parse(policy).unwrap(),
            chive_vocab: Some(vocab()),
            notcore_lex: vec![notcore],
            chain_lex: vec![chain],
            ..BuildOptions::default()
        };
        (cfg, opts)
    }
}

/// 辞書の 1 エントリ（キーと値）
#[derive(Clone, Debug, PartialEq, Eq)]
struct Entry {
    reading: String,
    surface: String,
    left: u16,
    right: u16,
    pos: u16,
    cost: i16,
    penalty: i16,
}

impl Entry {
    fn key(&self) -> (String, String, u16, u16, u16) {
        (
            self.reading.clone(),
            self.surface.clone(),
            self.left,
            self.right,
            self.pos,
        )
    }
}

fn read_entries(dir: &Path) -> Vec<Entry> {
    let dict = fs::read(dir.join(SYSTEM_DICT_FILE_NAME)).unwrap();
    let l = parse_dict_layout(&dict).unwrap();
    let mut ranges = Vec::new();
    index_for_each(&dict[l.index.clone()], &mut |key, value| {
        ranges.push((String::from_utf8(key.to_vec()).unwrap(), value));
    })
    .unwrap();
    let mut out = Vec::new();
    for (reading, value) in ranges {
        let (first, count) = unpack_index_value(value);
        for i in first..first + count {
            let e = read_raw_entry(&dict[l.entries.clone()], i).unwrap();
            out.push(Entry {
                reading: reading.clone(),
                surface: read_surface(&dict[l.strings.clone()], &e)
                    .unwrap()
                    .to_string(),
                left: e.left_id,
                right: e.right_id,
                pos: e.pos_id,
                cost: e.cost,
                penalty: e.ime_penalty,
            });
        }
    }
    out
}

fn find<'a>(entries: &'a [Entry], reading: &str, surface: &str) -> &'a Entry {
    entries
        .iter()
        .find(|e| e.reading == reading && e.surface == surface)
        .unwrap_or_else(|| panic!("no entry {reading} {surface}"))
}

fn dict_id(dir: &Path) -> u64 {
    parse_dict_layout(&fs::read(dir.join(SYSTEM_DICT_FILE_NAME)).unwrap())
        .unwrap()
        .dict_id
}

fn dict_bytes(dir: &Path) -> Vec<u8> {
    fs::read(dir.join(SYSTEM_DICT_FILE_NAME)).unwrap()
}

fn grammar_bytes(dir: &Path) -> Vec<u8> {
    fs::read(dir.join(GRAMMAR_FILE_NAME)).unwrap()
}

/// 表のテキスト。`rows` は (行の 5 つのキー, 目標)
fn table_text(base: u64, rows: &[(&Entry, i32)]) -> String {
    let mut s = format!("{BASE_HEADER}{base:#018x}\n# comment\n{TABLE_HEADER}\n");
    for (e, target) in rows {
        s.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{target}\n",
            e.reading, e.surface, e.left, e.right, e.pos
        ));
    }
    s
}

fn table(text: &str) -> TotalOverrideTable {
    TotalOverrideTable::parse(text, "table.tsv").unwrap()
}

/// 上書きなしで作る（ベースの辞書）。`(エントリ, dict_id, レポート)`
fn base_build(fx: &Fixture, name: &str, delta: i32, peers: bool) -> (Vec<Entry>, u64, BuildReport) {
    let (cfg, opts) = fx.inputs(name, delta, peers);
    let report = build_with(&cfg, &opts).unwrap();
    (read_entries(&cfg.out_dir), dict_id(&cfg.out_dir), report)
}

fn over_build(
    fx: &Fixture,
    name: &str,
    delta: i32,
    peers: bool,
    text: &str,
) -> Result<TotalOverridesBuild, BuildError> {
    let (cfg, opts) = fx.inputs(name, delta, peers);
    build_with_total_overrides(&cfg, &opts, &table(text))
}

const DELTA_OFFSET: i32 = 100;

fn delta() -> i32 {
    threshold() + DELTA_OFFSET
}

#[test]
fn fixture_exercises_the_peer_dependent_rules() {
    // 試験の前提: 規則 H、katakana_place_peer、kun_lemma_default、件の付け替え、除外が、この固定データで実際に効いている
    let fx = Fixture::new();
    let (with, _, report) = base_build(&fx, "with", delta(), true);
    let (without, _, _) = base_build(&fx, "without", delta(), false);
    assert_eq!(find(&with, "かんしゅ", "看守").penalty, 5919 - 7401);
    assert_ne!(
        find(&with, "しぶや", "シブヤ").penalty,
        find(&without, "しぶや", "シブヤ").penalty
    );
    assert_eq!(find(&with, "とる", "取る").penalty, -1784);
    assert_eq!(find(&with, "あい", "あ\u{301C}い").penalty, IME_EXCLUDED);
    let matter = find(&with, "けん", "件");
    assert_ne!(matter.left, MATTER_ID, "件の左 ID は付け替わっている");
    assert_eq!(
        report.connection.as_ref().unwrap().ken_left_after,
        matter.left
    );
}

#[test]
fn overrides_change_only_the_specified_rows() {
    let fx = Fixture::new();
    let (base, base_id, base_report) = base_build(&fx, "base", delta(), true);
    let pick = |reading: &str, surface: &str| find(&base, reading, surface).clone();
    let (mitori, shibuya_kanji, shibuya_kana) = (
        pick("かんしゅ", "看取"),
        pick("しぶや", "渋谷"),
        pick("しぶや", "シブヤ"),
    );
    // 規則 H の V（看取）、katakana_place_peer の基準（渋谷）、付け替え後の左 ID の 件、notcore、連なり、負の目標、i16 の両端
    let specified = [
        (mitori.clone(), 6000),
        (shibuya_kanji.clone(), 1000),
        (pick("けん", "件"), 777),
        (pick("しんご", "新語"), 6001),
        (pick("つらなり", "連なり"), 1999),
        (pick("ご", "語"), -5),
        (pick("む", "無"), i32::from(i16::MAX) - 1),
        // penalty が i16 の下端になる目標（cost 5266 − 32768）
        (pick("とる", "捕る"), 5266 - 32768),
    ];
    let rows: Vec<(&Entry, i32)> = specified.iter().map(|(e, t)| (e, *t)).collect();
    let text = table_text(base_id, &rows);
    let built = over_build(&fx, "over", delta(), true, &text).unwrap();
    let over = read_entries(&fx.path("over"));

    assert_eq!(over.len(), base.len());
    for (b, o) in base.iter().zip(&over) {
        assert_eq!(b.key(), o.key());
        assert_eq!(b.cost, o.cost, "cost は動かさない: {}", b.surface);
        match specified.iter().find(|(e, _)| e.key() == b.key()) {
            Some((_, target)) => assert_eq!(
                i32::from(o.penalty),
                target - i32::from(b.cost),
                "{}",
                b.surface
            ),
            None => assert_eq!(
                b.penalty, o.penalty,
                "指定のない行は変わらない: {}",
                b.surface
            ),
        }
    }
    // 依存する行は、基準を上書きしても動かない（W の 看守、カタカナの シブヤ、規則の除外）
    assert_eq!(
        find(&over, "かんしゅ", "看守").penalty,
        find(&base, "かんしゅ", "看守").penalty
    );
    assert_eq!(find(&over, "しぶや", "シブヤ"), &shibuya_kana);
    assert_eq!(find(&over, "あい", "あ\u{301C}い").penalty, IME_EXCLUDED);
    // 負の penalty と下端
    assert!(find(&over, "ご", "語").penalty < 0);
    assert_eq!(find(&over, "とる", "捕る").penalty, i16::MIN);
    // grammar.bin はバイト単位で同じ。ポリシーの統計は上書き前の値
    assert!(grammar_bytes(&fx.path("base")) == grammar_bytes(&fx.path("over")));
    assert_eq!(built.report.policy, base_report.policy);
    assert_eq!(built.overrides.rows, specified.len());
    assert_eq!(built.overrides.base_system_dict_id, base_id);
    // 件の補正は、ポリシーの値でのビルドの検査と同じ閾値で再計算される
    let side = &built.overrides.connection[0];
    assert_eq!(side.threshold_policy, Some(threshold()));
    // （件の総額を上げたので `effective` は見ない。効かなくなる場合は別のテストで見る）
    // 上書きしたので dict_id は変わり、メタに記録が入る
    assert_ne!(dict_id(&fx.path("over")), base_id);
    let meta_line = format!("total_overrides={}", built.overrides.meta_value());
    let bytes = dict_bytes(&fx.path("over"));
    assert!(
        String::from_utf8_lossy(&bytes).contains(&meta_line),
        "{meta_line}"
    );
    assert!(meta_line.ends_with(&format!(":{}:{base_id:#018x}", specified.len())));
    // 書き戻し後の記録
    let md = built.overrides.to_markdown();
    assert!(md.contains("総額の上書き"), "{md}");
    assert!(built.overrides.penalty_negative >= 2);
}

#[test]
fn the_ken_row_is_keyed_by_its_new_left_id() {
    let fx = Fixture::new();
    let (base, base_id, _) = base_build(&fx, "base", delta(), false);
    let mut old_key = find(&base, "けん", "件").clone();
    old_key.left = MATTER_ID;
    let text = table_text(base_id, &[(&old_key, 500)]);
    let err = over_build(&fx, "over", delta(), false, &text).unwrap_err();
    assert_input_error(&err, 4, "key not found");
}

#[test]
fn unspecified_rows_and_grammar_are_identical_when_the_table_keeps_every_total() {
    // (b) 上書きなしのバイト一致。表の総額をそのままにすると、エントリの全部が元と同じ
    let fx = Fixture::new();
    let (base, base_id, _) = base_build(&fx, "base", delta(), true);
    let again = {
        let (cfg, opts) = fx.inputs("again", delta(), true);
        build_with(&cfg, &opts).unwrap();
        cfg.out_dir
    };
    assert!(dict_bytes(&fx.path("base")) == dict_bytes(&again));
    assert!(grammar_bytes(&fx.path("base")) == grammar_bytes(&again));

    let keep: Vec<(&Entry, i32)> = base
        .iter()
        .filter(|e| e.penalty != IME_EXCLUDED)
        .map(|e| (e, i32::from(e.cost) + i32::from(e.penalty)))
        .collect();
    let text = table_text(base_id, &keep);
    over_build(&fx, "same1", delta(), true, &text).unwrap();
    assert_eq!(read_entries(&fx.path("same1")), base);
    assert_eq!(dict_id(&fx.path("same1")), base_id);
    assert!(grammar_bytes(&fx.path("same1")) == grammar_bytes(&fx.path("base")));

    // 同じ表で 2 回作って同じバイト。表の行の順は出力に影響しない
    over_build(&fx, "same2", delta(), true, &text).unwrap();
    assert!(dict_bytes(&fx.path("same1")) == dict_bytes(&fx.path("same2")));
    let mut reversed: Vec<(&Entry, i32)> = keep.clone();
    reversed.reverse();
    let rev_text = table_text(base_id, &reversed);
    over_build(&fx, "same3", delta(), true, &rev_text).unwrap();
    let strip = |name: &str| {
        let e = read_entries(&fx.path(name));
        (e, dict_id(&fx.path(name)), grammar_bytes(&fx.path(name)))
    };
    assert!(strip("same1") == strip("same3"));
    // メタの sha256 は表のファイルの内容なので、行を並べ替えるとそこだけ変わる（エントリと dict_id は同じ）
}

fn assert_input_error(err: &BuildError, line: usize, needle: &str) {
    match err {
        BuildError::Input {
            line: l, message, ..
        } => {
            assert_eq!(*l, line, "{message}");
            assert!(message.contains(needle), "{message}");
        }
        other => panic!("expected an input error containing `{needle}`, got {other}"),
    }
}

fn parse_err(text: &str) -> BuildError {
    TotalOverrideTable::parse(text, "table.tsv").unwrap_err()
}

#[test]
fn malformed_tables_are_rejected_with_line_numbers() {
    let id = "0x00000000000000ab";
    let head = format!("{BASE_HEADER}{id}\n{TABLE_HEADER}\n");
    let row = |extra: &str| format!("{head}{extra}\n");
    // 空の表
    assert_input_error(&parse_err(&head), 0, "no data rows");
    assert_input_error(&parse_err(""), 0, "no header");
    // ベースの印: なし、形が違う、ヘッダのあと、2 回
    let body = "しぶや\t渋谷\t6\t6\t1\t100\n";
    assert_input_error(&parse_err(&format!("{TABLE_HEADER}\n{body}")), 0, "missing");
    for bad in ["0x12", "ab", "0xzzzzzzzzzzzzzzzz", "0x00000000000000abc"] {
        let text = format!("{BASE_HEADER}{bad}\n{TABLE_HEADER}\n{body}");
        assert_input_error(&parse_err(&text), 1, "hex digits");
    }
    let after = format!("{TABLE_HEADER}\n{BASE_HEADER}{id}\n{body}");
    assert_input_error(&parse_err(&after), 2, "before the header");
    let twice = format!("{BASE_HEADER}{id}\n{BASE_HEADER}{id}\n{TABLE_HEADER}\n{body}");
    assert_input_error(&parse_err(&twice), 2, "duplicate");
    // 必須の列がない
    let no_col = format!("{BASE_HEADER}{id}\nreading\tsurface\tleft_id\tright_id\tpos_id\n{body}");
    assert_input_error(&parse_err(&no_col), 2, "missing column `target_total`");
    // 数値でない、空の値
    assert_input_error(
        &parse_err(&row("しぶや\t渋谷\t6\t6\t1\tabc")),
        3,
        "target_total",
    );
    assert_input_error(&parse_err(&row("しぶや\t渋谷\tx\t6\t1\t5")), 3, "left_id");
    assert_input_error(
        &parse_err(&row("しぶや\t渋谷\t6\t6\t70000\t5")),
        3,
        "pos_id",
    );
    assert_input_error(
        &parse_err(&row("しぶや\t\t6\t6\t1\t5")),
        3,
        "empty `surface`",
    );
    // 同じキーが 2 回（前の行番号も出す）
    let dup = format!("{head}{body}{body}");
    assert_input_error(&parse_err(&dup), 4, "first at line 3");
    // 列の順は自由、コメントと空行を行番号に数える
    let shuffled = format!(
        "{BASE_HEADER}{id}\n\npos_id\tright_id\tleft_id\tsurface\treading\ttarget_total\n1\t6\t6\t渋谷\tしぶや\t100\n"
    );
    let t = table(&shuffled);
    assert_eq!(
        (t.rows[0].line, t.rows[0].left_id, t.rows[0].pos_id),
        (4, 6, 1)
    );
}

/// 辞書へ当てるときの誤り。どれも何も書かない（出力先が作られない）
fn assert_nothing_written(fx: &Fixture, name: &str) {
    assert!(!fx.path(name).join(SYSTEM_DICT_FILE_NAME).exists());
    assert!(!fx.path(name).join(GRAMMAR_FILE_NAME).exists());
}

#[test]
fn table_errors_against_the_dictionary_stop_and_write_nothing() {
    let fx = Fixture::new();
    let (base, base_id, _) = base_build(&fx, "base", delta(), true);
    let pick = |reading: &str, surface: &str| find(&base, reading, surface).clone();
    let (go, zero, kanshu) = (pick("ご", "語"), pick("む", "無"), pick("かんしゅ", "看守"));
    let excluded = pick("あい", "あ\u{301C}い");
    let missing = Entry {
        surface: "存在しない".to_string(),
        ..go.clone()
    };
    let cases: Vec<(&str, String, usize, &str)> = vec![
        (
            "mismatch",
            table_text(base_id ^ 1, &[(&go, 100)]),
            1,
            "base dictionary mismatch",
        ),
        (
            "missing",
            table_text(base_id, &[(&go, 100), (&missing, 100)]),
            5,
            "key not found",
        ),
        (
            "excluded",
            table_text(base_id, &[(&excluded, 100)]),
            4,
            "excluded",
        ),
        (
            "range_hi",
            table_text(base_id, &[(&kanshu, 40_000)]),
            4,
            "does not fit",
        ),
        // 目標は i16 の範囲内だが、penalty（目標 − cost = −30000 − 7401）が i16 に収まらない
        (
            "penalty_range",
            table_text(base_id, &[(&kanshu, -30_000)]),
            4,
            "does not fit",
        ),
        (
            "range_lo",
            table_text(base_id, &[(&go, -32_769)]),
            4,
            "does not fit",
        ),
        // cost 0 で 32767 は penalty が除外の印と同じ
        (
            "marker",
            table_text(base_id, &[(&zero, 32_767)]),
            4,
            "excluded marker",
        ),
    ];
    for (name, text, line, needle) in cases {
        let err = over_build(&fx, name, delta(), true, &text).unwrap_err();
        assert_input_error(&err, line, needle);
        assert_nothing_written(&fx, name);
    }
}

#[test]
fn a_correction_that_stops_working_is_reported_not_rejected() {
    let fx = Fixture::new();
    let (base, base_id, base_report) = base_build(&fx, "base", delta(), true);
    let policy_side = base_report
        .connection
        .as_ref()
        .unwrap()
        .after_no
        .as_ref()
        .unwrap();
    assert_eq!(policy_side.threshold, Some(threshold()));
    // 競合の 県 の総額を大きく下げる → 閾値が上がり、δ が届かなくなる。ビルドは止めない
    let prefecture = find(&base, "けん", "県").clone();
    let text = table_text(base_id, &[(&prefecture, -3000)]);
    let built = over_build(&fx, "over", delta(), true, &text).unwrap();
    let side = &built.overrides.connection[0];
    assert_eq!(side.side, "after_no");
    assert_eq!(side.threshold_policy, Some(threshold()));
    let after = side.threshold_after.unwrap();
    assert!(after > delta(), "{after} > {}", delta());
    assert!(!side.effective);
    assert!(
        built
            .overrides
            .to_markdown()
            .contains("補正は効かなくなった")
    );
    // 競合に触れない上書きなら閾値は同じ
    let go = find(&base, "ご", "語").clone();
    let text = table_text(base_id, &[(&go, 5)]);
    let built = over_build(&fx, "over2", delta(), true, &text).unwrap();
    assert_eq!(
        built.overrides.connection[0].threshold_after,
        Some(threshold())
    );
    assert!(built.overrides.connection[0].effective);
}

#[test]
fn both_connection_sides_are_replayed_with_the_builders_threshold() {
    // 「の」の直後と連体詞の直後の両方を補正する。競合に触れない上書きでは、再計算した閾値がビルドの閾値と一致する
    // （一致しないと、閾値の式の写しがずれたとして止まる）
    let fx = Fixture::new();
    let text = format!(
        "{}matter_ken_after_rentai\t5000\n",
        policy_text(delta(), false)
    );
    let (cfg, opts) = fx.inputs_with_policy("base", &text);
    let base_report = build_with(&cfg, &opts).unwrap();
    let base = read_entries(&cfg.out_dir);
    let base_id = dict_id(&cfg.out_dir);
    let connection = base_report.connection.as_ref().unwrap();
    assert!(connection.after_no.is_some() && connection.after_rentai.is_some());

    let go = find(&base, "ご", "語").clone();
    let (cfg, opts) = fx.inputs_with_policy("over", &text);
    let built =
        build_with_total_overrides(&cfg, &opts, &table(&table_text(base_id, &[(&go, 5)]))).unwrap();
    let sides: Vec<_> = built
        .overrides
        .connection
        .iter()
        .map(|c| (c.side, c.threshold_policy, c.threshold_after, c.effective))
        .collect();
    let no = connection.after_no.as_ref().unwrap().threshold;
    let rentai = connection.after_rentai.as_ref().unwrap().threshold;
    assert_eq!(
        sides,
        vec![
            ("after_no", no, no, true),
            ("after_rentai", rentai, rentai, true)
        ]
    );
}
