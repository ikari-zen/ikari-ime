//! 総額を指定して penalty を書き戻す（ADR 0087。feature `dev-knobs` のときだけ）。
//!
//! 上書き表（TSV）の各行は、辞書の 1 行のキー（`reading`、`surface`、`left_id`、`right_id`、`pos_id`）と目標の総額
//! `target_total`（= cost + penalty。複合語の加点と辺の規則は含まない）を持つ。cost は変えず、
//! `penalty = target_total − cost`（負も許す）を書く。`ikari-eval align --overrides` と同じ形式のファイルをそのまま読める。
//!
//! 適用の位置は `connection::apply` のあと、`entries` を作る前（ADR 0087 §3.3）。ポリシーの前処理
//! （`place_peer_totals`、規則 H、件の閾値、品詞の統計）はすべてポリシーが導いた値のまま計算済みなので、
//! 指定のない行の penalty は構造上変わらない。キーは件の付け替え後の `lexicon.rows` で引く。
//!
//! 表の誤りは、行番号つきの `BuildError::Input` で止める。1 件でも失敗したら何も書かない（書き出しは最後の 1 回だけ）。

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use ikari_dict_format::{IME_EXCLUDED, penalty_for_target_total};
use sha2::{Digest, Sha256};

use crate::connection::{ConnectionReport, SideReport};
use crate::lex::Lexicon;
use crate::matrix::Matrix;
use crate::{BOS_EOS_ID, BuildConfig, BuildError, BuildOptions, BuildReport, build_impl};

const COMMENT_PREFIX: char = '#';
/// ヘッダより前に置く指示行の先頭（`eval` の解析器は `#` 始まりとして飛ばす）
const DIRECTIVE_PREFIX: &str = "#!";
const BASE_KEY: &str = "base_system_dict_id=";
const HEX_PREFIX: &str = "0x";
const BASE_HEX_DIGITS: usize = 16;
const CELL_SEPARATOR: char = '\t';
const COL_READING: &str = "reading";
const COL_SURFACE: &str = "surface";
const COL_LEFT_ID: &str = "left_id";
const COL_RIGHT_ID: &str = "right_id";
const COL_POS_ID: &str = "pos_id";
const COL_TARGET_TOTAL: &str = "target_total";
const REQUIRED_COLS: [&str; 6] = [
    COL_READING,
    COL_SURFACE,
    COL_LEFT_ID,
    COL_RIGHT_ID,
    COL_POS_ID,
    COL_TARGET_TOTAL,
];
/// メタの `total_overrides` に入れる sha256 の 16 進の桁数
const SHA_HEX_DIGITS: usize = 16;
/// レポートに出す「差の大きい行」の数
const LARGEST_CHANGES: usize = 20;

// 件の補正（ADR 0054）の閾値の再計算に使う。`connection.rs` の規則と同じ（同じ値になることはテストで確かめる）
const KEN_SURFACE: &str = "件";
const KEN_READING: &str = "けん";
const RIVAL_POS1: &str = "名詞";
const SIDE_AFTER_NO: &str = "after_no";
const SIDE_AFTER_RENTAI: &str = "after_rentai";

type Key = (String, String, u16, u16, u16);

/// 上書き表の 1 行
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TotalOverrideRow {
    /// 1 始まりの行番号（コメントと空行を数える）
    pub line: usize,
    pub reading: String,
    pub surface: String,
    pub left_id: u16,
    pub right_id: u16,
    pub pos_id: u16,
    pub target_total: i32,
}

impl TotalOverrideRow {
    fn key(&self) -> Key {
        (
            self.reading.clone(),
            self.surface.clone(),
            self.left_id,
            self.right_id,
            self.pos_id,
        )
    }
}

/// 読み込み済みの上書き表。`parse` と `from_file` だけが作る（形の検査を通ったものだけ）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TotalOverrideTable {
    /// 誤りの表示に使う入力の名前（ファイルのパス）
    pub source: String,
    /// `#! base_system_dict_id=0x…`。上書きなしで作った辞書の `dict_id`
    pub base_system_dict_id: u64,
    /// 印の行の行番号
    pub base_line: usize,
    pub rows: Vec<TotalOverrideRow>,
    /// 表のファイル内容の sha256 の先頭 16 桁（メタと記録用）
    pub sha256_prefix: String,
}

fn input_error(source: &str, line: usize, message: impl Into<String>) -> BuildError {
    BuildError::Input {
        file: PathBuf::from(source),
        line,
        message: message.into(),
    }
}

/// `0x` + 16 桁の 16 進
fn parse_base_id(value: &str) -> Option<u64> {
    let digits = value.trim().strip_prefix(HEX_PREFIX)?;
    if digits.len() != BASE_HEX_DIGITS || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(digits, 16).ok()
}

impl TotalOverrideTable {
    pub fn from_file(path: &Path) -> Result<Self, BuildError> {
        let text = fs::read_to_string(path).map_err(|e| {
            BuildError::Io(std::io::Error::new(
                e.kind(),
                format!("cannot read {}: {e}", path.display()),
            ))
        })?;
        Self::parse(&text, &path.display().to_string())
    }

    /// TSV を読む。規則は `ikari-eval` の `load_key_rows`（`--overrides`）と同じ: ヘッダ行あり、列の順は自由、
    /// `#` 始まりと空行は飛ばす、行番号は 1 始まり（コメントを数える）。加えて、ヘッダより前に
    /// `#! base_system_dict_id=0x…`（16 桁）の行を必須にする（ADR 0087 §3.2）
    pub fn parse(text: &str, source: &str) -> Result<Self, BuildError> {
        let mut header: Option<HashMap<&str, usize>> = None;
        let mut base: Option<(usize, u64)> = None;
        let mut rows: Vec<TotalOverrideRow> = Vec::new();
        let mut seen: HashMap<Key, usize> = HashMap::new();
        for (i, raw) in text.lines().enumerate() {
            let line_no = i + 1;
            let line = raw.trim_end_matches('\r');
            if let Some(directive) = line.strip_prefix(DIRECTIVE_PREFIX) {
                let Some(value) = directive.trim().strip_prefix(BASE_KEY) else {
                    continue;
                };
                if header.is_some() {
                    return Err(input_error(
                        source,
                        line_no,
                        format!("`{BASE_KEY}` must come before the header row"),
                    ));
                }
                if base.is_some() {
                    return Err(input_error(
                        source,
                        line_no,
                        format!("duplicate `{BASE_KEY}` line"),
                    ));
                }
                let id = parse_base_id(value).ok_or_else(|| {
                    input_error(
                        source,
                        line_no,
                        format!(
                            "`{BASE_KEY}` must be `0x` followed by {BASE_HEX_DIGITS} hex digits, got `{}`",
                            value.trim()
                        ),
                    )
                })?;
                base = Some((line_no, id));
                continue;
            }
            if line.starts_with(COMMENT_PREFIX) || line.trim().is_empty() {
                continue;
            }
            let cells: Vec<&str> = line.split(CELL_SEPARATOR).collect();
            let Some(cols) = &header else {
                let cols: HashMap<&str, usize> =
                    cells.iter().enumerate().map(|(i, c)| (*c, i)).collect();
                for name in REQUIRED_COLS {
                    if !cols.contains_key(name) {
                        return Err(input_error(
                            source,
                            line_no,
                            format!("missing column `{name}`"),
                        ));
                    }
                }
                header = Some(cols);
                continue;
            };
            let get = |name: &str| cols.get(name).and_then(|&i| cells.get(i)).copied();
            let text = |name: &str| -> Result<String, BuildError> {
                match get(name) {
                    Some(v) if !v.is_empty() => Ok(v.to_owned()),
                    _ => Err(input_error(source, line_no, format!("empty `{name}`"))),
                }
            };
            let num = |name: &str| -> Result<u16, BuildError> {
                get(name)
                    .and_then(|v| v.trim().parse::<u16>().ok())
                    .ok_or_else(|| {
                        input_error(
                            source,
                            line_no,
                            format!("`{name}` is not an integer in 0..=65535"),
                        )
                    })
            };
            let target_total = get(COL_TARGET_TOTAL)
                .unwrap_or("")
                .trim()
                .parse::<i32>()
                .map_err(|_| {
                    input_error(
                        source,
                        line_no,
                        format!("`{COL_TARGET_TOTAL}` is not an integer"),
                    )
                })?;
            let row = TotalOverrideRow {
                line: line_no,
                reading: text(COL_READING)?,
                surface: text(COL_SURFACE)?,
                left_id: num(COL_LEFT_ID)?,
                right_id: num(COL_RIGHT_ID)?,
                pos_id: num(COL_POS_ID)?,
                target_total,
            };
            if let Some(first) = seen.insert(row.key(), line_no) {
                return Err(input_error(
                    source,
                    line_no,
                    format!("duplicate key (first at line {first})"),
                ));
            }
            rows.push(row);
        }
        if header.is_none() {
            return Err(input_error(source, 0, "no header row"));
        }
        let Some((base_line, base_system_dict_id)) = base else {
            return Err(input_error(
                source,
                0,
                format!(
                    "missing `#! {BASE_KEY}0x…` line before the header (the dict_id of the base dictionary the values were learned on)"
                ),
            ));
        };
        if rows.is_empty() {
            return Err(input_error(source, 0, "no data rows"));
        }
        let digest = Sha256::digest(text.as_bytes());
        let mut sha256_prefix = String::new();
        for byte in digest.iter().take(SHA_HEX_DIGITS / 2) {
            let _ = write!(sha256_prefix, "{byte:02x}");
        }
        Ok(Self {
            source: source.to_owned(),
            base_system_dict_id,
            base_line,
            rows,
            sha256_prefix,
        })
    }
}

/// 差の大きい行（上書き − ポリシー）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LargeChange {
    pub line: usize,
    pub reading: String,
    pub surface: String,
    pub policy_penalty: i16,
    pub new_penalty: i16,
}

impl LargeChange {
    pub fn diff(&self) -> i32 {
        i32::from(self.new_penalty) - i32::from(self.policy_penalty)
    }
}

/// 上書き後の値で件の補正の閾値を計算し直した結果（ADR 0087 §3.4。効かなくなっても止めない）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionRecheck {
    /// `after_no` / `after_rentai`
    pub side: &'static str,
    pub delta: i32,
    /// ポリシーの値での閾値（ビルドの検査と同じ）
    pub threshold_policy: Option<i32>,
    /// 上書き後の値での閾値
    pub threshold_after: Option<i32>,
    /// δ が上書き後の閾値を超えているか（競合がなければ真）
    pub effective: bool,
}

/// 上書きの記録（`dict-policy-report.md` の節と、メタ・`BUILD_INFO` の元）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TotalOverridesReport {
    pub source: String,
    pub sha256_prefix: String,
    pub base_system_dict_id: u64,
    pub rows: usize,
    /// 上書き後の penalty の正・負・0 の件数
    pub penalty_positive: usize,
    pub penalty_negative: usize,
    pub penalty_zero: usize,
    /// 差（上書き − ポリシー）の最小・中央値（偶数個なら小さいほうの真ん中）・最大
    pub diff_min: i32,
    pub diff_median: i32,
    pub diff_max: i32,
    /// 差の絶対値が大きい上位（同じなら表の行番号の順）
    pub largest: Vec<LargeChange>,
    pub connection: Vec<ConnectionRecheck>,
}

impl TotalOverridesReport {
    /// `system.dict` のメタ `total_overrides` の値: `<sha256 の先頭 16 桁>:<行数>:<base_system_dict_id>`
    pub fn meta_value(&self) -> String {
        format!(
            "{}:{}:{HEX_PREFIX}{:016x}",
            self.sha256_prefix, self.rows, self.base_system_dict_id
        )
    }

    pub fn to_markdown(&self) -> String {
        let mut out = String::from("\n## 総額の上書き（ADR 0087）\n\n");
        let _ = writeln!(
            out,
            "- 表: {}（sha256 先頭 {SHA_HEX_DIGITS} 桁 {}、{} 行、ベース {HEX_PREFIX}{:016x}）",
            self.source, self.sha256_prefix, self.rows, self.base_system_dict_id
        );
        let _ = writeln!(
            out,
            "- 上書き後の penalty: 正 {}、負 {}、0 が {}",
            self.penalty_positive, self.penalty_negative, self.penalty_zero
        );
        let _ = writeln!(
            out,
            "- ポリシーの値との差（上書き − ポリシー）: 最小 {}、中央値 {}、最大 {}",
            self.diff_min, self.diff_median, self.diff_max
        );
        if !self.connection.is_empty() {
            out.push_str("- 件の補正（ADR 0054）を上書き後の値で計算し直した閾値:\n");
            for c in &self.connection {
                let t = |v: Option<i32>| v.map_or_else(|| "競合なし".to_owned(), |v| v.to_string());
                let _ = writeln!(
                    out,
                    "  - {}: δ = {}、閾値 T = {}（ポリシーの値では {}）{}",
                    c.side,
                    c.delta,
                    t(c.threshold_after),
                    t(c.threshold_policy),
                    if c.effective {
                        ""
                    } else {
                        "。**δ が T 以下で、補正は効かなくなった**"
                    }
                );
            }
        }
        let _ = writeln!(out, "\n差の絶対値が大きい上位 {} 行:\n", self.largest.len());
        out.push_str("| 表の行 | 読み | 表記 | ポリシーの penalty | 上書き後 | 差 |\n| ---: | --- | --- | ---: | ---: | ---: |\n");
        for l in &self.largest {
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} | {} | {} |",
                l.line,
                l.reading,
                l.surface,
                l.policy_penalty,
                l.new_penalty,
                l.diff()
            );
        }
        out
    }
}

/// 上書きありのビルドの結果
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TotalOverridesBuild {
    pub report: BuildReport,
    pub overrides: TotalOverridesReport,
}

/// `build_with` に、総額の上書き表を足したビルド（`dev-knobs` のときだけ。ADR 0087 §3.1）。
/// 上書きなしの `build_with` と同じ流れで、`connection::apply` のあと・`entries` を作る前に 1 段だけ penalty を差し替える。
/// 表の誤りがあれば何も書かずに失敗する
pub fn build_with_total_overrides(
    cfg: &BuildConfig,
    opts: &BuildOptions,
    table: &TotalOverrideTable,
) -> Result<TotalOverridesBuild, BuildError> {
    let (report, overrides) = build_impl(cfg, opts, Some(table), crate::NO_MARK_LIST)?;
    let overrides = overrides.ok_or_else(|| {
        BuildError::Config("internal error: total overrides were not applied".into())
    })?;
    Ok(TotalOverridesBuild { report, overrides })
}

pub(crate) struct Applied {
    pub penalties: Vec<i16>,
    pub report: TotalOverridesReport,
}

/// 表を辞書の行に当てて、差し替えた penalty を返す。
/// `policy_penalties` は `lexicon.rows` と同じ並びの、ポリシーが導いた値。
/// `base_dict_id` は、その値で辞書を作ったときの `dict_id` を返す（ベースの印との照合用）
pub(crate) fn apply(
    table: &TotalOverrideTable,
    lexicon: &Lexicon,
    matrix: &Matrix,
    connection: Option<&ConnectionReport>,
    policy_penalties: &[i16],
    base_dict_id: &mut dyn FnMut(&[i16]) -> Result<u64, BuildError>,
) -> Result<Applied, BuildError> {
    let source = table.source.as_str();
    let actual_base = base_dict_id(policy_penalties)?;
    if actual_base != table.base_system_dict_id {
        return Err(input_error(
            source,
            table.base_line,
            format!(
                "base dictionary mismatch: the table was made for {HEX_PREFIX}{:016x}, but this build without overrides gives {HEX_PREFIX}{actual_base:016x} (learn again on this dictionary)",
                table.base_system_dict_id
            ),
        ));
    }

    // 読みで引いて、ほかの列を比べる（行ごとに文字列を作らない）
    let mut by_reading: HashMap<&str, Vec<usize>> = HashMap::new();
    for (t, row) in table.rows.iter().enumerate() {
        by_reading.entry(row.reading.as_str()).or_default().push(t);
    }
    let mut hits: Vec<Vec<usize>> = vec![Vec::new(); table.rows.len()];
    for (i, (row, pos_id)) in lexicon.rows.iter().enumerate() {
        let Some(candidates) = by_reading.get(row.reading.as_str()) else {
            continue;
        };
        for &t in candidates {
            let want = &table.rows[t];
            if want.surface == row.surface
                && want.left_id == row.left_id
                && want.right_id == row.right_id
                && want.pos_id == *pos_id
            {
                hits[t].push(i);
            }
        }
    }

    let mut penalties = policy_penalties.to_vec();
    let mut changes: Vec<LargeChange> = Vec::with_capacity(table.rows.len());
    for (want, found) in table.rows.iter().zip(&hits) {
        let at = |message: String| input_error(source, want.line, message);
        let [i] = found.as_slice() else {
            return Err(at(if found.is_empty() {
                format!(
                    "key not found ({}, {}, left {}, right {}, pos {}); rows dropped by the dedup, or a 件 row keyed by its left_id before the ADR 0054 correction, do not match",
                    want.reading, want.surface, want.left_id, want.right_id, want.pos_id
                )
            } else {
                format!(
                    "key matches {} rows ({}, {}, left {}, right {}, pos {})",
                    found.len(),
                    want.reading,
                    want.surface,
                    want.left_id,
                    want.right_id,
                    want.pos_id
                )
            }));
        };
        let i = *i;
        if policy_penalties[i] == IME_EXCLUDED {
            return Err(at(format!(
                "the row ({}, {}) is excluded from conversion by the policy",
                want.reading, want.surface
            )));
        }
        let penalty = penalty_for_target_total(lexicon.rows[i].0.cost, want.target_total)
            .map_err(|e| at(e.to_string()))?;
        penalties[i] = penalty;
        changes.push(LargeChange {
            line: want.line,
            reading: want.reading.clone(),
            surface: want.surface.clone(),
            policy_penalty: policy_penalties[i],
            new_penalty: penalty,
        });
    }

    let mut diffs: Vec<i32> = changes.iter().map(LargeChange::diff).collect();
    diffs.sort_unstable();
    let count = |f: fn(i16) -> bool| changes.iter().filter(|c| f(c.new_penalty)).count();
    let penalty_positive = count(|p| p > 0);
    let penalty_negative = count(|p| p < 0);
    let penalty_zero = changes.len() - penalty_positive - penalty_negative;
    let mut largest = changes;
    largest.sort_by_key(|c| (std::cmp::Reverse(c.diff().unsigned_abs()), c.line));
    largest.truncate(LARGEST_CHANGES);

    let connection = match connection {
        Some(c) => recheck_connection(lexicon, matrix, c, policy_penalties, &penalties, source)?,
        None => Vec::new(),
    };

    let report = TotalOverridesReport {
        source: source.to_owned(),
        sha256_prefix: table.sha256_prefix.clone(),
        base_system_dict_id: table.base_system_dict_id,
        rows: table.rows.len(),
        penalty_positive,
        penalty_negative,
        penalty_zero,
        diff_min: diffs.first().copied().unwrap_or(0),
        diff_median: diffs
            .get(diffs.len().saturating_sub(1) / 2)
            .copied()
            .unwrap_or(0),
        diff_max: diffs.last().copied().unwrap_or(0),
        largest,
        connection,
    };
    Ok(Applied { penalties, report })
}

fn pos1(pos: &str) -> &str {
    pos.split(',').next().unwrap_or("")
}

/// 件の補正の閾値を、上書き後の penalty で計算し直す。`connection.rs` の `threshold` と同じ式
/// （件の経路は、付け替え前の列で測る。ビルドの検査は元の連接表で測っているため）。
/// 式の写しがずれていないことを、ポリシーの値で計算し直してビルドが出した閾値と比べて確かめる（合わなければ内部の誤りとして止める）
fn recheck_connection(
    lexicon: &Lexicon,
    matrix: &Matrix,
    connection: &ConnectionReport,
    policy_penalties: &[i16],
    penalties: &[i16],
    source: &str,
) -> Result<Vec<ConnectionRecheck>, BuildError> {
    let Some(ken) = lexicon.rows.iter().position(|(row, _)| {
        row.left_id == connection.ken_left_after
            && row.surface == KEN_SURFACE
            && row.reading == KEN_READING
    }) else {
        return Ok(Vec::new());
    };
    let threshold_with = |side: &SideReport, penalties: &[i16]| -> Option<i32> {
        let path_cost = |r: u16, left: u16, i: usize| {
            let row = &lexicon.rows[i].0;
            i32::from(matrix.cost(r, left))
                + i32::from(row.cost)
                + i32::from(penalties[i])
                + i32::from(matrix.cost(row.right_id, BOS_EOS_ID))
        };
        side.rights
            .iter()
            .filter_map(|&r| {
                let ken_total = path_cost(r, connection.ken_left_before, ken);
                lexicon
                    .rows
                    .iter()
                    .enumerate()
                    .filter(|(i, (row, pos_id))| {
                        *i != ken
                            && row.reading == KEN_READING
                            && penalties[*i] != IME_EXCLUDED
                            && pos1(&lexicon.pos[usize::from(*pos_id)].name) == RIVAL_POS1
                    })
                    .map(|(i, (row, _))| path_cost(r, row.left_id, i))
                    .min()
                    .map(|rival_total| ken_total - rival_total)
            })
            .max()
    };
    [
        (SIDE_AFTER_NO, &connection.after_no),
        (SIDE_AFTER_RENTAI, &connection.after_rentai),
    ]
    .into_iter()
    .filter_map(|(name, side)| side.as_ref().map(|s| (name, s)))
    .map(|(side_name, side)| {
        let replay = threshold_with(side, policy_penalties);
        if replay != side.threshold {
            return Err(input_error(
                source,
                0,
                format!(
                    "internal error: 閾値の式の写しがずれた（{side_name}: ポリシーの値での再計算 {replay:?}、ビルドの閾値 {:?}）。connection.rs の threshold と total_overrides.rs の再計算をそろえること",
                    side.threshold
                ),
            ));
        }
        let after = threshold_with(side, penalties);
        Ok(ConnectionRecheck {
            side: side_name,
            delta: side.delta,
            threshold_policy: side.threshold,
            threshold_after: after,
            effective: after.is_none_or(|t| side.delta > t),
        })
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::lex::{PosEntry, RawRow};

    fn raw_row() -> RawRow {
        RawRow {
            reading: "あ".to_owned(),
            surface: "亜".to_owned(),
            left_id: 1,
            right_id: 1,
            cost: 100,
            pos_tmp: 0,
            lemma: "亜".to_owned(),
            dict_form: None,
            notcore: false,
            priority: false,
            replaced_core_cost: None,
            source: None,
        }
    }

    /// キーが複数の行に当たる誤りは、辞書を作る経路（重複除去のあと）では起きない（ADR 0087 §1.3）。
    /// 同じキーの行を 2 つ持つ `Lexicon` を手で作って、黙って 1 つを選ばず行番号つきで止まることを確かめる
    #[test]
    fn a_key_matching_two_rows_stops_with_the_table_line() {
        let lexicon = Lexicon {
            rows_read: 2,
            skipped: BTreeMap::new(),
            pos: vec![PosEntry {
                name: "名詞,普通名詞,一般,*,*,*".to_owned(),
                rep_left_id: 1,
                rep_right_id: 1,
            }],
            rows: vec![(raw_row(), 0), (raw_row(), 0)],
            inflect: Vec::new(),
            pos_final: vec![0],
        };
        let matrix = Matrix {
            prev_right_size: 2,
            next_left_size: 2,
            costs: vec![0; 4],
        };
        let text = "#! base_system_dict_id=0x0000000000000001\n\
                    reading\tsurface\tleft_id\tright_id\tpos_id\ttarget_total\n\
                    あ\t亜\t1\t1\t0\t50\n";
        let table = TotalOverrideTable::parse(text, "t.tsv").unwrap();
        let err = apply(&table, &lexicon, &matrix, None, &[0, 0], &mut |_| Ok(1))
            .err()
            .expect("ambiguous key must fail");
        match err {
            BuildError::Input { line, message, .. } => {
                assert_eq!(line, 3);
                assert!(message.contains("matches 2 rows"), "{message}");
            }
            other => panic!("unexpected: {other}"),
        }
    }
}
