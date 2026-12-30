//! 書き戻しのキーの解決（`ikari-eval resolve-keys`。`ikari-eval align` が出した語を、辞書の行へ戻す確認用）。
//!
//! 入力は TSV（ヘッダ行あり、`#` 始まりはコメント）。列は `reading`、`surface`、`left_id`、`right_id`、`pos_id`
//! （`align` の JSONL の各語が持つ同名のフィールドで足りる。`align` の出力にフィールドは足していない）。
//! 出力は、1 行目が `align` と同じメタ行、2 行目からが入力 1 行ごとの JSON:
//! `{"line": n, "reading", "surface", "left_id", "right_id", "pos_id", "status": "unique" | "not_found" | "ambiguous",
//! "dict", "index", "excluded", "candidates": [{"dict", "index"}]}`。
//! `dict` と `index` は unique のときだけ（それ以外は null）、`candidates` は ambiguous のときだけ（それ以外は空）。
//! `reading` は正規化せずに辞書の読みと照合する。`ikari-eval align` の出力の reading をそのまま使う
//! （手書きのカタカナなどは not_found になる）。
//! `excluded` が真の行は除外済み（`IME_EXCLUDED`）で、学習の対象外。解決するのはシステム辞書（slot 0）の行だけ。

use std::collections::HashMap;
use std::fmt;
use std::io::{self, Write};

use ikari_core::{Converter, KeyResolution, WordKey};
use serde_json::{Value, json};

use crate::align::meta_json;

const COMMENT_PREFIX: char = '#';
const CELL_SEPARATOR: char = '\t';
const COL_READING: &str = "reading";
const COL_SURFACE: &str = "surface";
const COL_LEFT_ID: &str = "left_id";
const COL_RIGHT_ID: &str = "right_id";
const COL_POS_ID: &str = "pos_id";
const COL_TARGET_TOTAL: &str = "target_total";
const KEY_COLS: [&str; 5] = [
    COL_READING,
    COL_SURFACE,
    COL_LEFT_ID,
    COL_RIGHT_ID,
    COL_POS_ID,
];

#[derive(Debug)]
pub struct KeyInputError {
    /// 1 始まりの行番号（0 はヘッダの問題）
    pub line: usize,
    pub message: String,
}

impl fmt::Display for KeyInputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for KeyInputError {}

/// 入力の 1 行（行番号つき）
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyRow {
    /// 1 始まりの行番号（コメントと空行を数える）
    pub line: usize,
    pub key: WordKey,
    /// `target_total` 列があるとき（`--overrides` の入力）。なければ None
    pub target_total: Option<i32>,
}

/// キーの列（必須）と、`with_target` のとき `target_total` 列を読む。列の順は問わない
pub fn load_key_rows(tsv: &str, with_target: bool) -> Result<Vec<KeyRow>, KeyInputError> {
    let mut header: Option<HashMap<String, usize>> = None;
    let mut out = Vec::new();
    for (i, raw) in tsv.lines().enumerate() {
        let line_no = i + 1;
        let line = raw.trim_end_matches('\r');
        if line.starts_with(COMMENT_PREFIX) || line.trim().is_empty() {
            continue;
        }
        let cells: Vec<&str> = line.split(CELL_SEPARATOR).collect();
        let Some(cols) = &header else {
            let cols: HashMap<String, usize> = cells
                .iter()
                .enumerate()
                .map(|(i, c)| ((*c).to_owned(), i))
                .collect();
            let required = KEY_COLS
                .iter()
                .copied()
                .chain(with_target.then_some(COL_TARGET_TOTAL));
            for c in required {
                if !cols.contains_key(c) {
                    return Err(KeyInputError {
                        line: line_no,
                        message: format!("missing column `{c}`"),
                    });
                }
            }
            header = Some(cols);
            continue;
        };
        let get = |name: &str| cols.get(name).and_then(|&i| cells.get(i)).copied();
        let text = |name: &str| -> Result<String, KeyInputError> {
            match get(name) {
                Some(v) if !v.is_empty() => Ok(v.to_owned()),
                _ => Err(KeyInputError {
                    line: line_no,
                    message: format!("empty `{name}`"),
                }),
            }
        };
        let num = |name: &str| -> Result<u16, KeyInputError> {
            get(name)
                .and_then(|v| v.trim().parse::<u16>().ok())
                .ok_or_else(|| KeyInputError {
                    line: line_no,
                    message: format!("`{name}` is not an integer in 0..=65535"),
                })
        };
        let target_total = if with_target {
            let v = get(COL_TARGET_TOTAL).unwrap_or("");
            Some(v.trim().parse::<i32>().map_err(|_| KeyInputError {
                line: line_no,
                message: format!("`{COL_TARGET_TOTAL}` is not an integer"),
            })?)
        } else {
            None
        };
        out.push(KeyRow {
            line: line_no,
            key: WordKey {
                reading: text(COL_READING)?,
                surface: text(COL_SURFACE)?,
                left_id: num(COL_LEFT_ID)?,
                right_id: num(COL_RIGHT_ID)?,
                pos_id: num(COL_POS_ID)?,
            },
            target_total,
        });
    }
    if header.is_none() {
        return Err(KeyInputError {
            line: 0,
            message: "no header row".to_owned(),
        });
    }
    Ok(out)
}

/// TSV を読む（キーの列だけ。`target_total` 列があっても読まない）
pub fn load_keys(tsv: &str) -> Result<Vec<KeyRow>, KeyInputError> {
    load_key_rows(tsv, false)
}

fn word_json(dict: u8, index: u32) -> Value {
    json!({"dict": dict, "index": index})
}

/// 1 行の結果を JSON にする
pub fn resolve_json(converter: &Converter, row: &KeyRow) -> Value {
    let lookup = converter.resolve_key(&row.key);
    let (status, unique, candidates) = match &lookup.resolution {
        KeyResolution::Unique(id) => ("unique", Some(*id), Vec::new()),
        KeyResolution::NotFound => ("not_found", None, Vec::new()),
        KeyResolution::Ambiguous(ids) => ("ambiguous", None, ids.clone()),
    };
    json!({
        "line": row.line,
        "reading": row.key.reading,
        "surface": row.key.surface,
        "left_id": row.key.left_id,
        "right_id": row.key.right_id,
        "pos_id": row.key.pos_id,
        "status": status,
        "dict": unique.map(|w| w.dict),
        "index": unique.map(|w| w.index),
        "excluded": lookup.excluded,
        "candidates": candidates.iter().map(|w| word_json(w.dict, w.index)).collect::<Vec<_>>(),
    })
}

/// メタ行のあと、1 行ずつ書く（順序は入力のまま）
pub fn write_resolve_keys<W: Write>(
    converter: &Converter,
    dict_sources: &[(u8, String)],
    system_dict_id: Option<u64>,
    grammar_id: u64,
    rows: &[KeyRow],
    out: &mut W,
) -> io::Result<()> {
    writeln!(
        out,
        "{}",
        meta_json(dict_sources, system_dict_id, grammar_id)
    )?;
    for row in rows {
        writeln!(out, "{}", resolve_json(converter, row))?;
    }
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = "reading\tsurface\tleft_id\tright_id\tpos_id";

    #[test]
    fn loads_rows_with_line_numbers_skipping_comments() {
        let tsv = format!("# memo\n{HEADER}\n\nはし\t橋\t1\t2\t3\n");
        let rows = load_keys(&tsv).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].line, 4);
        assert_eq!(rows[0].key.surface, "橋");
        assert_eq!(
            (
                rows[0].key.left_id,
                rows[0].key.right_id,
                rows[0].key.pos_id
            ),
            (1, 2, 3)
        );
        assert_eq!(rows[0].target_total, None);
    }

    #[test]
    fn bad_input_is_an_error_with_a_line_number() {
        assert!(load_keys("").is_err());
        assert!(load_keys("reading\tsurface\n").is_err());
        let e = load_keys(&format!("{HEADER}\nはし\t橋\tx\t2\t3\n")).unwrap_err();
        assert_eq!(e.line, 2);
        let e = load_keys(&format!("{HEADER}\nはし\t橋\t1\t2\t70000\n")).unwrap_err();
        assert_eq!(e.line, 2);
        let e = load_keys(&format!("{HEADER}\n\t橋\t1\t2\t3\n")).unwrap_err();
        assert_eq!(e.line, 2);
    }

    #[test]
    fn target_total_column_is_required_only_when_asked() {
        let tsv = format!("{HEADER}\ttarget_total\nはし\t橋\t1\t2\t3\t-500\n");
        let rows = load_key_rows(&tsv, true).unwrap();
        assert_eq!(rows[0].target_total, Some(-500));
        assert!(load_key_rows(&format!("{HEADER}\nはし\t橋\t1\t2\t3\n"), true).is_err());
        let e = load_key_rows(
            &format!("{HEADER}\ttarget_total\nはし\t橋\t1\t2\t3\tx\n"),
            true,
        )
        .unwrap_err();
        assert_eq!(e.line, 2);
    }

    #[test]
    fn writes_meta_then_one_json_per_row() {
        let conv = crate::testutil::mock_converter();
        let tsv = format!("{HEADER}\nひんし\t瀕死\t1\t1\t0\nひんし\t存在しない\t1\t1\t0\n");
        let rows = load_keys(&tsv).unwrap();
        let mut buf = Vec::new();
        write_resolve_keys(
            &conv,
            &[(0, "system".to_owned())],
            Some(1),
            2,
            &rows,
            &mut buf,
        )
        .unwrap();
        let lines: Vec<Value> = String::from_utf8(buf)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0]["meta"].is_object());
        assert_eq!(lines[1]["status"], "unique");
        assert_eq!(
            (lines[1]["dict"].as_u64(), lines[1]["index"].as_u64()),
            (Some(0), Some(1))
        );
        assert_eq!(lines[1]["excluded"], false);
        assert_eq!(lines[1]["line"], 2);
        assert_eq!(lines[2]["status"], "not_found");
        assert!(lines[2]["index"].is_null());
        assert_eq!(lines[2]["candidates"].as_array().unwrap().len(), 0);
    }
}
