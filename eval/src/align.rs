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
//! `top1` はラティスの 1 位（候補にできる経路の最小。Ranker・LM・Rewriter の前。画面の 1 位ではない）。
//! `bos` に connection は出さない（`words[0].connection_in` が BOS からの連接コストで、total には 1 回だけ入る）。

use std::collections::HashMap;
use std::fmt;
use std::io::{self, Write};

use ikari_core::{AlignReport, AlignStatus, Context, Converter, PathReport};
use serde_json::{Value, json};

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
pub fn write_align<W: Write>(
    converter: &Converter,
    dict_sources: &[(u8, String)],
    system_dict_id: Option<u64>,
    grammar_id: u64,
    cases: &[AlignCase],
    out: &mut W,
) -> io::Result<()> {
    writeln!(
        out,
        "{}",
        meta_json(dict_sources, system_dict_id, grammar_id)
    )?;
    for c in cases {
        let ctx = Context::new().with_left_text(c.left.clone());
        let report = converter.align(&c.reading, &ctx, &c.gold);
        writeln!(out, "{}", report_json(&c.id, &report))?;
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
}
