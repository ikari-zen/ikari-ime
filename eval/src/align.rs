//! 強制アラインメントの入出力（`ikari-eval align`。辞書の識別学習の材料づくり）。
//!
//! 入力は TSV（ヘッダ行あり、`#` 始まりはコメント）。列は `id`、`left`、`reading`、`right`、`gold`。
//! `right`（右文脈）は 1 段目のコストに効かないので読むだけで使わない。
//! 出力は 1 件 1 行の JSON（`ikari_core::AlignReport` のフィールド名に `id` を足したもの）。

use std::collections::HashMap;
use std::fmt;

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

/// TSV を読む。空行とコメント行は飛ばす。列の順は問わない（必須: id、left、reading、gold）
pub fn load_align_cases(tsv: &str) -> Result<Vec<AlignCase>, AlignInputError> {
    let mut header: Option<HashMap<String, usize>> = None;
    let mut out = Vec::new();
    for (i, raw) in tsv.lines().enumerate() {
        let line = raw.trim_end_matches('\r');
        if line.trim().is_empty() || line.starts_with(COMMENT_PREFIX) {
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
    Ok(out)
}

fn status_name(s: AlignStatus) -> &'static str {
    match s {
        AlignStatus::Found => "found",
        AlignStatus::NoLatticePath => "no_lattice_path",
        AlignStatus::Budget => "budget",
    }
}

fn path_json(p: &PathReport) -> Value {
    json!({
        "total": p.total,
        "bos": {
            "right_id": p.bos.right_id,
            "extra": p.bos.extra,
            "connection": p.bos.connection,
        },
        "words": p.words.iter().map(|w| json!({
            "word_id": w.word_id,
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
    })
}

/// 1 件の結果を JSON にする（`id` を足す）
pub fn report_json(id: &str, r: &AlignReport) -> Value {
    json!({
        "id": id,
        "status": status_name(r.status),
        "key": r.key,
        "top1": r.top1.as_ref().map(path_json),
        "gold": r.gold.as_ref().map(path_json),
        "diff": r.diff,
        "non_lattice_origin": r.non_lattice_origin,
    })
}

/// 全件を流して、1 件 1 行の JSON を返す（学習なし。`left` だけを左文脈にする）
pub fn align_lines(converter: &Converter, cases: &[AlignCase]) -> Vec<String> {
    cases
        .iter()
        .map(|c| {
            let ctx = Context::new().with_left_text(c.left.clone());
            let report = converter.align(&c.reading, &ctx, &c.gold);
            report_json(&c.id, &report).to_string()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_cases_skipping_comments_and_blank_lines() {
        let tsv =
            "# memo\nid\tleft\treading\tright\tgold\n\na\t川に\tはし\tを渡る\t橋\nb\t\tあ\t\tア\n";
        let cases = load_align_cases(tsv).unwrap();
        assert_eq!(cases.len(), 2);
        assert_eq!(cases[0].left, "川に");
        assert_eq!(cases[0].right, "を渡る");
        assert_eq!(cases[1].left, "");
        assert_eq!(cases[1].gold, "ア");
    }

    #[test]
    fn right_column_is_optional_and_columns_may_be_reordered() {
        let tsv = "gold\treading\tleft\tid\n橋\tはし\t\tx\n";
        let c = &load_align_cases(tsv).unwrap()[0];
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
            gold: None,
            diff: None,
            non_lattice_origin: Some("Katakana".to_owned()),
        };
        let v = report_json("id-1", &r);
        assert_eq!(v["id"], "id-1");
        assert_eq!(v["status"], "no_lattice_path");
        assert_eq!(v["key"], "あ");
        assert!(v["top1"].is_null() && v["gold"].is_null() && v["diff"].is_null());
        assert_eq!(v["non_lattice_origin"], "Katakana");
    }
}
