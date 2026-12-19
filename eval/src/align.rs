//! 強制アラインメントの入出力（`ikari-eval align`。辞書の識別学習の材料づくり）。
//!
//! 入力は TSV（ヘッダ行あり、`#` 始まりはコメント）。列は `id`、`left`、`reading`、`right`、`gold`。
//! `right`（右文脈）は 1 段目のコストに効かないので読むだけで使わない。
//! 出力は、1 行目がメタ行（辞書番号と出どころの対応と、書き戻し先が同じビルドかを確かめる印）、2 行目からが 1 件 1 行の JSON（`ikari_core::AlignReport` のフィールド名に `id` を足したもの）。
//!
//! 語は `"word": {"dict": d, "index": i}`（未知語は null。`"unknown": true`）。書き戻せるのはシステム辞書
//! （source が system）だけで、それ以外の語は学習しない。未知語の cost は unknown.cost_per_char であって辞書の cost ではない。
//! メタ行: `{"meta": {"dicts": [{"dict": 0, "source": "system"}, {"dict": 1, "source": "packs:<id>"}, ...],
//! "system_dict_id": "0x…", "grammar_id": "0x…"}}`。source は system / `packs:<語彙集の id>` / user（ユーザー辞書は id を持たない）。
//! `system_dict_id` はシステム辞書のビルドごとの識別子（`Dictionary::dict_id`。取れない辞書では null）、`grammar_id` は連接表の識別子。
//! 語彙集の中身の版やユーザー辞書の中身を表す値は取れない。どちらも 16 進の文字列（u64 を JSON の数にすると桁が落ちるため）。
//!
//! `diff` は gold − top1 で常に 0 以上。0 なのに表記が違うときは同点（実際の順は A* の順）。`top1_missing` のとき diff は null。
//! `node_cost` は i16 に飽和した後の値で、`saturated` が真の語は勾配が 0（書き戻す値は i16 に切る）。
//! 辺の規則名と ADR の呼び名: adverb_noun = 副詞 → 名詞（ADR 0008）、noun_suru = 規則 S（ADR 0016 §2）、
//! noun_suffix = 規則 B25（ADR 0008 §13）、numeral_cover = 規則 N（ADR 0019）、volitional = 規則 V（ADR 0016 §10）、
//! numeral_counter = 数詞 → 助数詞（#219。ADR 0019 §15）。
//! 未知語を含む gold は、未知語の部分を定数として扱えば、同じ経路の辞書の語は学習に使える（文ごと捨てる選択もある）。
//!
//! `competitor` は、表記が `gold` と違う経路のうち、ラティスで最良のもの（候補にできる経路だけ。内訳は `top1`・`gold` と同じ形）。
//! 1 位の表記が `gold` と同じとき、比べる相手になる。キーは常にあり、null になるのは次の場合:
//! `gold` と違う表記の経路がない / `gold` が空 / status が budget（gold の DP が上限超過で、対抗は探さない）/
//! 対抗の DP だけが上限を超えた（`competitor_missing` が `"budget"`。status・gold・diff は変わらない）。
//! 表記が同じで分割だけ違う経路は `gold` と同じ表記なので対抗にならない。
//! 同点のとき `competitor` の表記が `top1` の表記と一致するとは限らない（top1 は A* の順、competitor は DP の処理順）。
//! 一致が保証されるのは、gold がラティスの最良と違うときの total だけ。
//!
//! `--overrides <tsv>`（列: reading, surface, left_id, right_id, pos_id, target_total）: 辞書を作り直さずに、行ごとの総額
//! （cost + penalty）を上書きして align する。penalty = target_total − cost（負も可。i16 に収まらない、除外の印と同じ値になる、
//! 除外済みの行、キーが見つからない・複数に当たる、同じ行が 2 回、は行番号つきで止める）。上書きは `cost`・文脈解析に影響しない。
//! 上書きがあるときだけ、メタ行に `"overrides": {"file"（basename）, "content_fnv1a64"（ファイル内容の FNV-1a 64。16 進）, "rows", "penalty_positive", "penalty_negative", "penalty_zero"}` が付く。
//! 上書きなしの出力は従来と完全に同じ。
//!
//! `--timing`: 各行に `"elapsed_ns"`（`Converter::align` 1 回の壁時計、ナノ秒。u64 に飽和）、メタ行に `"timing": true` を足す。
//! TSV の読み込み・JSON の組み立て・出力の時間は含めない。なしの出力は従来と完全に同じ。
//! - elapsed は align 全体の合計: ラティス構築、文脈解析（analyze）、top1 の A*、gold の DP、competitor の DP。
//!   gold がラティスにないとき（`non_lattice_origin`）は LM なしの通常変換をもう 1 回走らせるので、status によって
//!   時間の分布が二山になりうる。集計は status 別に分けること。
//! - 壁時計なので、辞書は mmap で最初の数件はページフォルトの分だけ遅い。ウォームアップの数件を捨てること。
//!   並列で流すと CPU の取り合いも含む。
//! - `write_align` は 1 スレッドで順に処理する。並列の伸びは、TSV を分けた複数プロセスで測る。
//!
//! `reading` は正規化せずに辞書の読みと照合する。`align` の出力の reading をそのまま使う（手書きのカタカナなどは not found になる）。
//!
//! 同じ総額で再ビルドした辞書（dict-builder の `--total-overrides`）との突き合わせは、ADR 0087 §3.6 の 3 で確かめた
//! （`eval/tests/total_overrides_match.rs` の `rebuilt_dictionary_and_the_override_layer_agree_on_every_total`）。
//!
//! `top1` はラティスの 1 位（候補にできる経路の最小。Ranker・LM・Rewriter の前。画面の 1 位ではない）。
//! `bos` に connection は出さない（`words[0].connection_in` が BOS からの連接コストで、total には 1 回だけ入る）。

use std::collections::HashMap;
use std::fmt;
use std::io::{self, Write};
use std::path::Path;
use std::time::Instant;

use ikari_core::{
    AlignReport, AlignStatus, Context, Converter, PathReport, PenaltyOverrides, WordKey,
};
use ikari_dict_format::Fnv1a64;
use serde_json::{Value, json};

use crate::resolve_keys::KeyRow;

const COMMENT_PREFIX: char = '#';
const CELL_SEPARATOR: char = '\t';
const COL_ID: &str = "id";
const COL_LEFT: &str = "left";
const COL_READING: &str = "reading";
const COL_RIGHT: &str = "right";
const COL_GOLD: &str = "gold";
const REQUIRED_COLS: [&str; 4] = [COL_ID, COL_LEFT, COL_READING, COL_GOLD];

/// 入力の 1 行
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlignCase {
    pub id: String,
    pub left: String,
    pub reading: String,
    /// 読むだけで使わない
    pub right: String,
    pub gold: String,
}

#[derive(Debug)]
pub struct AlignInputError {
    /// 1 始まりの行番号（0 はヘッダの問題）
    pub line: usize,
    pub message: String,
}

impl fmt::Display for AlignInputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for AlignInputError {}

/// 読み込みの結果
#[derive(Debug)]
pub struct AlignInput {
    pub cases: Vec<AlignCase>,
    /// 行頭が `#` で飛ばした行の数（id が `#` で始まる行も、ここに入って飛ばされる）
    pub skipped_comments: usize,
}

/// TSV を読む。空行とコメント行（行頭が `#`）は飛ばす。列の順は問わない（必須: id、left、reading、gold）
pub fn load_align_cases(tsv: &str) -> Result<AlignInput, AlignInputError> {
    let mut skipped_comments = 0;
    let mut header: Option<HashMap<String, usize>> = None;
    let mut out = Vec::new();
    for (i, raw) in tsv.lines().enumerate() {
        let line = raw.trim_end_matches('\r');
        if line.starts_with(COMMENT_PREFIX) {
            skipped_comments += 1;
            continue;
        }
        if line.trim().is_empty() {
            continue;
        }
        let cells: Vec<&str> = line.split(CELL_SEPARATOR).collect();
        let Some(cols) = &header else {
            let cols: HashMap<String, usize> = cells
                .iter()
                .enumerate()
                .map(|(i, c)| ((*c).to_owned(), i))
                .collect();
            if let Some(missing) = REQUIRED_COLS.iter().find(|c| !cols.contains_key(**c)) {
                return Err(AlignInputError {
                    line: i + 1,
                    message: format!("missing column `{missing}`"),
                });
            }
            header = Some(cols);
            continue;
        };
        let get = |name: &str| {
            cols.get(name)
                .and_then(|&i| cells.get(i))
                .copied()
                .unwrap_or("")
                .to_owned()
        };
        let case = AlignCase {
            id: get(COL_ID),
            left: get(COL_LEFT),
            reading: get(COL_READING),
            right: get(COL_RIGHT),
            gold: get(COL_GOLD),
        };
        if case.id.is_empty() {
            return Err(AlignInputError {
                line: i + 1,
                message: "empty id".to_owned(),
            });
        }
        out.push(case);
    }
    if header.is_none() {
        return Err(AlignInputError {
            line: 0,
            message: "no header row".to_owned(),
        });
    }
    Ok(AlignInput {
        cases: out,
        skipped_comments,
    })
}

fn status_name(s: AlignStatus) -> &'static str {
    match s {
        AlignStatus::Found => "found",
        AlignStatus::FoundWithUnknown => "found_with_unknown",
        AlignStatus::NoLatticePath => "no_lattice_path",
        AlignStatus::Budget => "budget",
    }
}

fn path_json(p: &PathReport) -> Value {
    json!({
        "surface": p.surface,
        "total": p.total,
        "bos": {
            "right_id": p.bos.right_id,
            "extra": p.bos.extra,
        },
        "words": p.words.iter().map(|w| json!({
            "word": w.index.map(|i| json!({"dict": w.dict, "index": i})),
            "unknown": w.unknown,
            "reading": w.reading,
            "surface": w.surface,
            "left_id": w.left_id,
            "right_id": w.right_id,
            "pos_id": w.pos_id,
            "cost": w.cost,
            "penalty": w.penalty,
            "compound_bonus": w.compound_bonus,
            "node_cost": w.node_cost,
            "saturated": w.saturated,
            "connection_in": w.connection_in,
            "edge_extra": w.edge_extra.iter()
                .map(|e| json!({"rule": e.rule, "value": e.value}))
                .collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "eos_connection": p.eos_connection,
        "unknown_words": p.unknown_words,
    })
}

/// 1 件の結果を JSON にする（`id` を足す）
pub fn report_json(id: &str, r: &AlignReport) -> Value {
    json!({
        "id": id,
        "status": status_name(r.status),
        "key": r.key,
        "top1": r.top1.as_ref().map(path_json),
        "top1_missing": r.top1_missing,
        "gold": r.gold.as_ref().map(path_json),
        "diff": r.diff,
        "non_lattice_origin": r.non_lattice_origin,
        "competitor": r.competitor.as_ref().map(path_json),
        "competitor_missing": r.competitor_missing,
    })
}

/// `--overrides` の読み込みの結果（メタ行に出す）
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OverrideSummary {
    /// 上書きファイルのファイル名（basename のみ。フルパスは書かない）
    pub file: String,
    /// 上書きファイルの内容の FNV-1a 64
    pub content_fnv1a64: u64,
    /// 上書きした語の数 = 入力の行数（コメントと空行を除く。重複は止めるので同じ）
    pub rows: usize,
    pub penalty_positive: usize,
    pub penalty_negative: usize,
    pub penalty_zero: usize,
}

/// `--overrides` の解決に失敗した行
#[derive(Debug)]
pub struct OverrideLineError {
    /// 1 始まりの行番号
    pub line: usize,
    pub message: String,
}

impl fmt::Display for OverrideLineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for OverrideLineError {}

/// 入力の各行（キーと目標の総額）を、システム辞書の行の penalty の上書きにする。1 行でも失敗したら止める
/// `path` はメタ行に basename だけを出し、`content`（ファイルの内容）の FNV-1a 64 を印にする
pub fn build_overrides(
    converter: &Converter,
    rows: &[KeyRow],
    path: &Path,
    content: &str,
) -> Result<(PenaltyOverrides, OverrideSummary), OverrideLineError> {
    let mut overrides = PenaltyOverrides::new();
    let mut hasher = Fnv1a64::new();
    hasher.update(content.as_bytes());
    let mut summary = OverrideSummary {
        file: path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
        content_fnv1a64: hasher.finish(),
        ..OverrideSummary::default()
    };
    let mut first_line: HashMap<WordKey, usize> = HashMap::new();
    for row in rows {
        let fail = |message: String| OverrideLineError {
            line: row.line,
            message,
        };
        let target = row
            .target_total
            .ok_or_else(|| fail("no target_total".to_owned()))?;
        let (id, penalty) = converter
            .penalty_override_for(&row.key, target)
            .map_err(|e| fail(e.to_string()))?;
        if let Some(prev) = first_line.insert(row.key.clone(), row.line) {
            return Err(fail(format!("same key as line {prev}")));
        }
        match overrides.insert(id, penalty) {
            Ok(None) => {}
            Ok(Some(_)) => return Err(fail(format!("row {id:?} is overridden twice"))),
            Err(e) => return Err(fail(e.to_string())),
        }
        summary.rows += 1;
        match penalty.cmp(&0) {
            std::cmp::Ordering::Greater => summary.penalty_positive += 1,
            std::cmp::Ordering::Less => summary.penalty_negative += 1,
            std::cmp::Ordering::Equal => summary.penalty_zero += 1,
        }
    }
    Ok((overrides, summary))
}

/// メタ行に付ける、上書きの件数
pub fn overrides_json(s: &OverrideSummary) -> Value {
    json!({
        "file": s.file,
        "content_fnv1a64": format!("{:#018x}", s.content_fnv1a64),
        "rows": s.rows,
        "penalty_positive": s.penalty_positive,
        "penalty_negative": s.penalty_negative,
        "penalty_zero": s.penalty_zero,
    })
}

/// メタ行（辞書番号と出どころの対応）
pub fn meta_json(
    dict_sources: &[(u8, String)],
    system_dict_id: Option<u64>,
    grammar_id: u64,
) -> Value {
    json!({"meta": {
        "dicts": dict_sources.iter()
            .map(|(dict, source)| json!({"dict": dict, "source": source}))
            .collect::<Vec<_>>(),
        "system_dict_id": system_dict_id.map(|v| format!("{v:#018x}")),
        "grammar_id": format!("{grammar_id:#018x}"),
    }})
}

/// メタ行のあと、1 件ずつ書く（全件を溜めない。順序は入力のまま）。学習なし。`left` だけを左文脈にする
#[allow(clippy::too_many_arguments)]
pub fn write_align<W: Write>(
    converter: &Converter,
    dict_sources: &[(u8, String)],
    system_dict_id: Option<u64>,
    grammar_id: u64,
    cases: &[AlignCase],
    overrides: Option<&OverrideSummary>,
    timing: bool,
    out: &mut W,
) -> io::Result<()> {
    let mut meta = meta_json(dict_sources, system_dict_id, grammar_id);
    if let Some(s) = overrides {
        meta["meta"]["overrides"] = overrides_json(s);
    }
    if timing {
        meta["meta"]["timing"] = json!(true);
    }
    writeln!(out, "{meta}")?;
    for c in cases {
        let ctx = Context::new().with_left_text(c.left.clone());
        let started = Instant::now();
        let report = converter.align(&c.reading, &ctx, &c.gold);
        let elapsed_ns = started.elapsed().as_nanos();
        let mut line = report_json(&c.id, &report);
        if timing {
            // u128 は serde_json の数にできないので u64 に収める（飽和）
            line["elapsed_ns"] = json!(u64::try_from(elapsed_ns).unwrap_or(u64::MAX));
        }
        writeln!(out, "{line}")?;
    }
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_cases_skipping_comments_and_blank_lines() {
        let tsv =
            "# memo\nid\tleft\treading\tright\tgold\n\na\t川に\tはし\tを渡る\t橋\nb\t\tあ\t\tア\n";
        let input = load_align_cases(tsv).unwrap();
        assert_eq!(input.skipped_comments, 1);
        let cases = input.cases;
        assert_eq!(cases.len(), 2);
        assert_eq!(cases[0].left, "川に");
        assert_eq!(cases[0].right, "を渡る");
        assert_eq!(cases[1].left, "");
        assert_eq!(cases[1].gold, "ア");
    }

    #[test]
    fn right_column_is_optional_and_columns_may_be_reordered() {
        let tsv = "gold\treading\tleft\tid\n橋\tはし\t\tx\n";
        let c = &load_align_cases(tsv).unwrap().cases[0];
        assert_eq!(
            (c.id.as_str(), c.reading.as_str(), c.gold.as_str()),
            ("x", "はし", "橋")
        );
        assert_eq!(c.right, "");
    }

    #[test]
    fn missing_column_and_empty_id_are_errors() {
        assert!(load_align_cases("id\tleft\treading\n").is_err());
        assert!(load_align_cases("").is_err());
        assert!(load_align_cases("id\tleft\treading\tgold\n\t\tあ\tア\n").is_err());
    }

    #[test]
    fn report_json_uses_the_field_names_and_snake_case_status() {
        let r = AlignReport {
            status: AlignStatus::NoLatticePath,
            key: "あ".to_owned(),
            top1: None,
            top1_missing: None,
            gold: None,
            diff: None,
            non_lattice_origin: Some("Katakana".to_owned()),
            competitor: None,
            competitor_missing: None,
        };
        let v = report_json("id-1", &r);
        assert_eq!(v["id"], "id-1");
        assert_eq!(v["status"], "no_lattice_path");
        assert_eq!(v["key"], "あ");
        assert!(v["top1"].is_null() && v["gold"].is_null() && v["diff"].is_null());
        assert_eq!(v["non_lattice_origin"], "Katakana");
        assert!(v["top1_missing"].is_null());
        assert!(v.get("competitor").is_some() && v["competitor"].is_null());
        assert!(v.get("competitor_missing").is_some() && v["competitor_missing"].is_null());
    }

    #[test]
    fn found_with_unknown_status_and_meta_line() {
        let r = AlignReport {
            status: AlignStatus::FoundWithUnknown,
            key: String::new(),
            top1: None,
            top1_missing: Some("pops_limit".to_owned()),
            gold: None,
            diff: None,
            non_lattice_origin: None,
            competitor: None,
            competitor_missing: None,
        };
        let v = report_json("x", &r);
        assert_eq!(v["status"], "found_with_unknown");
        assert_eq!(v["top1_missing"], "pops_limit");
        let m = meta_json(
            &[(0, "system".to_owned()), (1, "packs:it".to_owned())],
            Some(0xab),
            0x12,
        );
        assert_eq!(m["meta"]["dicts"][1]["source"], "packs:it");
        assert_eq!(m["meta"]["system_dict_id"], "0x00000000000000ab");
        assert_eq!(m["meta"]["grammar_id"], "0x0000000000000012");
        assert!(meta_json(&[], None, 0)["meta"]["system_dict_id"].is_null());
    }

    const OVERRIDE_HEADER: &str = "reading\tsurface\tleft_id\tright_id\tpos_id\ttarget_total";

    fn rows_of(body: &str) -> Vec<KeyRow> {
        crate::resolve_keys::load_key_rows(&format!("{OVERRIDE_HEADER}\n{body}"), true).unwrap()
    }

    fn run_align(conv: &Converter, summary: Option<&OverrideSummary>) -> Vec<Value> {
        run_align_timing(conv, summary, false)
    }

    fn run_align_timing(
        conv: &Converter,
        summary: Option<&OverrideSummary>,
        timing: bool,
    ) -> Vec<Value> {
        let cases = [AlignCase {
            id: "a".to_owned(),
            left: String::new(),
            reading: "ひんし".to_owned(),
            right: String::new(),
            gold: "瀕死".to_owned(),
        }];
        let mut buf = Vec::new();
        write_align(
            conv,
            &[(0, "system".to_owned())],
            Some(1),
            2,
            &cases,
            summary,
            timing,
            &mut buf,
        )
        .unwrap();
        String::from_utf8(buf)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[test]
    fn overrides_change_the_ranking_and_show_up_in_meta() {
        let conv = crate::testutil::mock_converter();
        let plain = run_align(&conv, None);
        assert!(plain[0]["meta"].get("overrides").is_none());
        // 品詞 (100) が 1 位、瀕死 (200) の diff は 100
        assert_eq!(plain[1]["top1"]["surface"], "品詞");
        assert_eq!(plain[1]["diff"], 100);

        // 瀕死を総額 -50 にする（負の総額。penalty -250）、品詞は総額 100 のまま（penalty 0）
        let rows = rows_of("ひんし\t瀕死\t1\t1\t0\t-50\nひんし\t品詞\t1\t1\t0\t100\n");
        let body = "ひんし\t瀕死\t1\t1\t0\t-50\nひんし\t品詞\t1\t1\t0\t100\n";
        let content = format!("{OVERRIDE_HEADER}\n{body}");
        let (o, summary) =
            build_overrides(&conv, &rows, Path::new("/some/dir/ov.tsv"), &content).unwrap();
        let mut h = Fnv1a64::new();
        h.update(content.as_bytes());
        assert_eq!(
            summary,
            OverrideSummary {
                file: "ov.tsv".to_owned(),
                content_fnv1a64: h.finish(),
                rows: 2,
                penalty_positive: 0,
                penalty_negative: 1,
                penalty_zero: 1
            }
        );
        let over = conv.with_penalty_overrides(o);
        let out = run_align(&over, Some(&summary));
        assert_eq!(out[0]["meta"]["overrides"]["rows"], 2);
        assert_eq!(out[0]["meta"]["overrides"]["file"], "ov.tsv");
        assert_eq!(
            out[0]["meta"]["overrides"]["content_fnv1a64"],
            format!("{:#018x}", h.finish())
        );
        assert!(out[0]["meta"]["overrides"].get("applied").is_none());
        assert_eq!(out[0]["meta"]["overrides"]["penalty_negative"], 1);
        assert_eq!(out[1]["top1"]["surface"], "瀕死");
        assert_eq!(out[1]["diff"], 0);
        let w = &out[1]["gold"]["words"][0];
        assert_eq!(
            (&w["cost"], &w["penalty"], &w["node_cost"]),
            (&json!(200), &json!(-250), &json!(-50))
        );
    }

    #[test]
    fn timing_adds_elapsed_ns_and_meta_flag_only_when_asked() {
        let conv = crate::testutil::mock_converter();
        let plain = run_align(&conv, None);
        let timed = run_align_timing(&conv, None, true);
        assert_eq!(plain.len(), timed.len());
        assert!(plain[0]["meta"].get("timing").is_none());
        assert_eq!(timed[0]["meta"]["timing"], true);
        for (p, t) in plain.iter().zip(&timed).skip(1) {
            assert!(p.get("elapsed_ns").is_none());
            assert!(t["elapsed_ns"].is_u64());
            let mut t = t.clone();
            t.as_object_mut().unwrap().remove("elapsed_ns");
            assert_eq!(p, &t);
        }
        let mut t_meta = timed[0].clone();
        t_meta["meta"].as_object_mut().unwrap().remove("timing");
        assert_eq!(plain[0], t_meta);
    }

    #[test]
    fn override_errors_stop_with_the_line_number() {
        let conv = crate::testutil::mock_converter();
        let cases = [
            // 範囲外
            ("ひんし\t品詞\t1\t1\t0\t99999\n", 3, "i16"),
            // 見つからない
            ("ひんし\t存在しない\t1\t1\t0\t10\n", 3, "not found"),
            // 同じキーが 2 回
            (
                "ひんし\t品詞\t1\t1\t0\t10\nひんし\t品詞\t1\t1\t0\t20\n",
                4,
                "same key",
            ),
        ];
        for (body, line, word) in cases {
            // 1 行目はヘッダ、2 行目は成功する行
            let rows = rows_of(&format!("ひんし\t瀕死\t1\t1\t0\t10\n{body}"));
            let e = build_overrides(&conv, &rows, Path::new("x.tsv"), "").unwrap_err();
            assert_eq!(e.line, line, "{body}");
            assert!(e.message.contains(word), "{}", e.message);
        }
    }
}
