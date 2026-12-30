//! Mozc の辞書に足す語彙（ABR の町名と住所の連なり、ウェブの外来語）。
//!
//! 語の選び方は Sudachi 版と同じ `build_town_lex`（ADR 0030）と `webwords::lex`（ADR 0055）を使う。どちらも「既知の語」と左右 ID を
//! Sudachi の形の lex.csv から読むので、Mozc の辞書の行をその形に書き出して渡す（`write_known_lex`）。こうすると、Mozc に無い語だけが、
//! Mozc の左右 ID で出てくる。できた lex.csv は、辞書のビルドで `--notcore-lex` と `--chain-lex` に渡す（`add_rows`）。

use std::collections::{HashMap, HashSet};
use std::fmt::{self, Write as _};
use std::fs;
use std::path::{Path, PathBuf};

use ikari_dict_format::reading::{is_indexable_with_digits, normalize_key};

use super::id_def::IdTable;
use super::lex::{IdClass, MozcLexicon, MozcRow, fidelity_skip_reason, skip_reason};
use super::unread::{lacks_term_reading, mismatches_reading};
use super::{ID_DEF_FILE, id_classes, lex};
use crate::lex::{is_short_proper_noun, unescape_unicode};
use crate::webwords::{self, LexConfig};
use crate::{
    BuildError, ChainConfig, PostalConfig, SKIP_DUPLICATE, SKIP_NOTCORE_PROPER_HOMOPHONE,
    SKIP_NOTCORE_PROPER_SHORT, SKIP_READING_NOT_INDEXABLE, TownConfig, TownReport, build_town_lex,
    input_error, open_reader, read_line_at,
};

// コストの既定は 2026-12-27 の掃引で選んだ暫定値（ユーザー確認待ち）。表と条件は docs/mozc-trial-sweeps.md の「足す語彙のコスト」。
// 辞書だけ（LM なし）で、評価セット・AJIMEE・乱数の句の 1 位が悪化しない最小の値に 1000 を足した。ADR 0055 §4.5 が見た
// LM あり・leave-one-out・df の下限は測っていない。既存の同じ読みの語を 1 位から落とす例が少し残り、コストを上げても消えない。
/// 町名の行のコスト。評価セットの 1 位が 9500 で 1 件悪化し、10000 以上で 0。同じ読みの既存語は 6/1000 件が落ちる（異体字の町名）
pub const DEFAULT_TOWN_COST: i16 = 11_000;
/// 住所の連なりの行のコスト。4000〜13000 のどこでも悪化 0。足した連なりが 1 位になる件数は 4000 と 7000 が同じで、10000 から減る
pub const DEFAULT_CHAIN_COST: i16 = 7_000;
/// 「都道府県 + 市区町村」だけの連なりの行のコスト。連なりと同じ値で測った
pub const DEFAULT_MUNICIPALITY_CHAIN_COST: i16 = 7_000;
/// 外来語の行のコストの基準（df の段の差は Sudachi 版と同じ）。乱数の句が 10000 で 1 件悪化し、10500 以上で 0。同じ読みの既存語は
/// 1/1000 件が落ちる。11000 以下なら評価セットの 1 位が 2 件増え、11500 以上では増えない
pub const DEFAULT_WEBWORDS_COST: i16 = 11_500;

/// 出力するファイルの名前（Sudachi 版の `data/build/` と同じ）
pub const TOWN_LEX_FILE: &str = "town_lex.csv";
pub const CHAIN_LEX_FILE: &str = "chain_lex.csv";
pub const WEBWORDS_LEX_FILE: &str = "webwords_lex.csv";
/// Mozc の辞書の行を Sudachi の形に書き出した、作業用のファイル（終わったら消す）
const KNOWN_LEX_FILE: &str = "mozc_known_lex.csv.tmp";

/// id.def の品詞名と、同じ意味の Sudachi の品詞名。町名と外来語の選び方が見る品詞だけ（ほかは id.def の名前の先頭 6 列のまま渡す。
/// 固有名詞の人名・一般は、どちらの体系でも同じ名前）
const POS_TO_SUDACHI: [(&str, &str); 3] = [
    ("名詞,一般,*,*,*,*,*", "名詞,普通名詞,一般,*,*,*"),
    ("名詞,サ変接続,*,*,*,*,*", "名詞,普通名詞,サ変可能,*,*,*"),
    (
        "名詞,固有名詞,地域,一般,*,*,*",
        "名詞,固有名詞,地名,一般,*,*",
    ),
];

const CSV_SEPARATOR: char = ',';
/// lex.csv のカンマの書き方（`unescape_unicode` が戻す）
const ESCAPED_COMMA: &str = "\\u002C";
const COLUMNS: usize = 19;
const COL_LEFT: usize = 1;
const COL_RIGHT: usize = 2;
const COL_COST: usize = 3;
const COL_SURFACE: usize = 4;
const COL_POS_FIRST: usize = 5;
const COL_POS_LAST: usize = 10;
const POS_COLUMNS: usize = COL_POS_LAST - COL_POS_FIRST + 1;
const COL_READING: usize = 11;

/// 足す語彙の lex.csv を作る設定
pub struct ExtraConfig {
    /// Mozc の元データのディレクトリ
    pub mozc_raw: PathBuf,
    /// ABR の mt_town_all.csv。`None` なら町名と連なりを作らない
    pub town_csv: Option<PathBuf>,
    /// 住所と郵便番号の表 `postal.tsv` の入出力（`town_csv` が要る）。Sudachi 版と同じ内容になる
    pub postal: Option<PostalConfig>,
    /// 外来語の一覧（schema=2）。`None` なら作らない
    pub webwords_list: Option<PathBuf>,
    /// 出力先のディレクトリ
    pub out_dir: PathBuf,
    pub town_cost: i16,
    pub chain_cost: i16,
    pub chain_municipality_cost: i16,
    pub webwords_cost: i16,
}

#[derive(Debug, Default)]
pub struct ExtraReport {
    pub town: Option<TownReport>,
    /// 読みと表記が合わないので除いた（`unread`）、町名と連なりの行数
    pub unread_towns: usize,
    pub unread_chains: usize,
    /// 外来語の行数
    pub webwords: Option<u64>,
}

impl fmt::Display for ExtraReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(town) = &self.town {
            writeln!(f, "{town}")?;
            writeln!(
                f,
                "  dropped (surface does not match the reading): town {} / chain {}",
                self.unread_towns, self.unread_chains
            )?;
        }
        if let Some(rows) = self.webwords {
            writeln!(f, "webwords lex rows: {rows}")?;
        }
        Ok(())
    }
}

/// 終わったら（失敗しても）作業用のファイルを消す
struct RemoveOnDrop(PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Mozc に無い町名・住所の連なり・外来語の lex.csv を `out_dir` に書く。
pub fn build_extra_lex(cfg: ExtraConfig) -> Result<ExtraReport, BuildError> {
    if cfg.town_csv.is_none() && cfg.postal.is_some() {
        return Err(BuildError::Config(
            "the postal table needs the town master".into(),
        ));
    }
    if cfg.town_csv.is_none() && cfg.webwords_list.is_none() {
        return Err(BuildError::Config(
            "nothing to add: give the town master and/or the web word list".into(),
        ));
    }
    let ids = IdTable::read(&cfg.mozc_raw.join(ID_DEF_FILE))?;
    let lexicon = lex::read_dictionaries(&cfg.mozc_raw, &id_classes(&ids)?)?;
    fs::create_dir_all(&cfg.out_dir)?;
    let known = RemoveOnDrop(cfg.out_dir.join(KNOWN_LEX_FILE));
    write_known_lex(&lexicon.rows, &ids, &known.0)?;
    drop(lexicon);

    let mut report = ExtraReport::default();
    let mut known_files = vec![known.0.clone()];
    if let Some(csv) = &cfg.town_csv {
        let out = cfg.out_dir.join(TOWN_LEX_FILE);
        let chain_out = cfg.out_dir.join(CHAIN_LEX_FILE);
        report.town = Some(build_town_lex(&TownConfig {
            csv: csv.clone(),
            sudachi_lex: known_files.clone(),
            out: out.clone(),
            cost: cfg.town_cost,
            chain: Some(ChainConfig {
                out: chain_out.clone(),
                cost: cfg.chain_cost,
                municipality_cost: cfg.chain_municipality_cost,
            }),
            postal: cfg.postal,
        })?);
        // 町名の lex.csv には Mozc に無い組だけがある。ここで当たった町名の連なりも除く
        let mut unread: Vec<(String, String)> = Vec::new();
        report.unread_towns = retain_rows(&out, |reading, surface| {
            let drop = mismatches_reading(reading, surface);
            if drop {
                unread.push((reading.to_owned(), surface.to_owned()));
            }
            !drop
        })?;
        report.unread_chains = retain_rows(&chain_out, |reading, surface| {
            !lacks_term_reading(reading, surface)
                && !unread
                    .iter()
                    .any(|(r, s)| surface.ends_with(s.as_str()) && reading.ends_with(r.as_str()))
        })?;
        known_files.push(out);
    }
    if let Some(list) = &cfg.webwords_list {
        let rows = webwords::lex(&LexConfig {
            list: list.clone(),
            lex: known_files,
            out: cfg.out_dir.join(WEBWORDS_LEX_FILE),
            report: None,
            min_df: None,
            cost: Some(cfg.webwords_cost),
            proper_offsets: Vec::new(),
            no_f5: false,
        })
        .map_err(|e| BuildError::Config(e.to_string()))?;
        report.webwords = Some(rows);
    }
    Ok(report)
}

/// Mozc の語彙を Sudachi の lex.csv の形に書き出す（`webwords classify` の既知の語の照合元にする。ADR 0055 の Mozc 基準）。
/// `build_extra_lex` が内部で作る作業用のファイルと同じ中身。書いた行数を返す。
pub fn write_mozc_known_lex(mozc_raw: &Path, out: &Path) -> Result<usize, BuildError> {
    let ids = IdTable::read(&mozc_raw.join(ID_DEF_FILE))?;
    let lexicon = lex::read_dictionaries(mozc_raw, &id_classes(&ids)?)?;
    write_known_lex(&lexicon.rows, &ids, out)?;
    Ok(lexicon.rows.len())
}

/// lex.csv の行を（読み, 表記）で選んで書き直す。除いた行数を返す
fn retain_rows(path: &Path, mut keep: impl FnMut(&str, &str) -> bool) -> Result<usize, BuildError> {
    let text = fs::read_to_string(path)?;
    let mut kept = String::with_capacity(text.len());
    let mut dropped = 0;
    for line in text.split_inclusive('\n') {
        let cols: Vec<&str> = line.trim_end().split(CSV_SEPARATOR).collect();
        if cols.len() != COLUMNS {
            return Err(BuildError::Config(format!(
                "{}: expected {COLUMNS} columns, found {}",
                path.display(),
                cols.len()
            )));
        }
        if keep(&normalize_key(cols[COL_READING]), cols[COL_SURFACE]) {
            kept.push_str(line);
        } else {
            dropped += 1;
        }
    }
    fs::write(path, kept)?;
    Ok(dropped)
}

/// id.def の品詞名を、lex.csv の 6 列の品詞にする
fn sudachi_pos(name: &str) -> String {
    match POS_TO_SUDACHI.iter().find(|(mozc, _)| *mozc == name) {
        Some((_, pos)) => (*pos).to_owned(),
        None => name
            .split(CSV_SEPARATOR)
            .take(POS_COLUMNS)
            .collect::<Vec<_>>()
            .join(","),
    }
}

/// Mozc の行を Sudachi の lex.csv の形に書き出す。品詞は左 ID のもの
fn write_known_lex(rows: &[MozcRow], ids: &IdTable, out: &Path) -> Result<(), BuildError> {
    let mut pos: HashMap<u16, String> = HashMap::new();
    let mut text = String::new();
    for row in rows {
        let pos = pos
            .entry(row.left_id)
            .or_insert_with(|| sudachi_pos(ids.name(row.left_id)));
        let surface = row.surface.replace(CSV_SEPARATOR, ESCAPED_COMMA);
        let MozcRow {
            reading,
            left_id,
            right_id,
            cost,
            ..
        } = row;
        writeln!(
            text,
            "{surface},{left_id},{right_id},{cost},{surface},{pos},{reading},{surface},*,A,*,*,*,*"
        )
        .map_err(|e| BuildError::Config(e.to_string()))?;
    }
    fs::write(out, text)?;
    Ok(())
}

/// 足す行の種類。使い分けは Sudachi 版の `--notcore-lex` と `--chain-lex` と同じ
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtraKind {
    /// 町名、外来語。辞書に同じ（読み, 表記）の行があれば足さない
    Word,
    /// 住所の連なり。数字を含む読み（`きた1じょうにし`）も入れる
    Chain,
}

/// 足す語彙の lex.csv を読み、`lexicon`（整列済み）に足して整列し直す。足した行数を返す。
///
/// Mozc の行と同じ、入力に忠実の規則（`fidelity_skip_reason`）を通す。固有名詞は Sudachi 版の notcore と同じく、同じ読みに
/// 固有名詞以外の語があるときと、読みが短いときは足さない（ADR 0012 §3.5）。
pub fn add_rows(
    lexicon: &mut MozcLexicon,
    ids: &IdTable,
    classes: &[IdClass],
    files: &[(ExtraKind, &Path)],
) -> Result<usize, BuildError> {
    let mut extra: Vec<(ExtraKind, MozcRow)> = Vec::new();
    for &(kind, path) in files {
        let mut reader = open_reader(path)?;
        let mut line = String::new();
        let mut lineno = 1;
        while read_line_at(&mut reader, &mut line, path, lineno)? > 0 {
            lexicon.rows_read += 1;
            let row = parse_row(&line, ids).map_err(|m| input_error(path, lineno, m))?;
            match row_skip_reason(&row, kind, classes) {
                Some(reason) => lexicon.skip(reason, 1),
                None => extra.push((kind, row)),
            }
            lineno += 1;
        }
    }

    let is_proper = |row: &MozcRow| class_of(row, classes).proper_noun;
    let extra_common: HashSet<String> = extra
        .iter()
        .filter(|(_, row)| !is_proper(row))
        .map(|(_, row)| row.reading.clone())
        .collect();
    let mut kept = Vec::with_capacity(extra.len());
    for (kind, row) in extra {
        let same_reading = rows_of(&lexicon.rows, &row.reading);
        let reason = if kind == ExtraKind::Word
            && same_reading.iter().any(|r| r.surface == row.surface)
        {
            Some(SKIP_DUPLICATE)
        } else if !is_proper(&row) {
            None
        } else if extra_common.contains(&row.reading) || same_reading.iter().any(|r| !is_proper(r))
        {
            Some(SKIP_NOTCORE_PROPER_HOMOPHONE)
        } else if is_short_proper_noun(&row.surface, &row.reading) {
            Some(SKIP_NOTCORE_PROPER_SHORT)
        } else {
            None
        };
        match reason {
            Some(reason) => lexicon.skip(reason, 1),
            None => kept.push(row),
        }
    }
    let before = lexicon.rows.len();
    lexicon.rows.append(&mut kept);
    lexicon.finish();
    Ok(lexicon.rows.len() - before)
}

/// 読みが同じ行（`rows` は読みで整列済み）
fn rows_of<'a>(rows: &'a [MozcRow], reading: &str) -> &'a [MozcRow] {
    let start = rows.partition_point(|r| r.reading.as_str() < reading);
    let len = rows[start..].partition_point(|r| r.reading == reading);
    &rows[start..start + len]
}

fn class_of(row: &MozcRow, classes: &[IdClass]) -> IdClass {
    classes[usize::from(row.left_id)].either(classes[usize::from(row.right_id)])
}

fn row_skip_reason(row: &MozcRow, kind: ExtraKind, classes: &[IdClass]) -> Option<&'static str> {
    let reading_reason = match kind {
        ExtraKind::Word => skip_reason(&row.reading),
        ExtraKind::Chain if is_indexable_with_digits(&row.reading) => None,
        ExtraKind::Chain => skip_reason(&row.reading).or(Some(SKIP_READING_NOT_INDEXABLE)),
    };
    reading_reason.or_else(|| fidelity_skip_reason(row, class_of(row, classes)))
}

/// lex.csv の 1 行。左右 ID が Mozc のものであることを、品詞の列と id.def の名前が合うかで確かめる
/// （Sudachi の ID で作った lex.csv を渡すと、別の品詞の語として黙って入ってしまうため）。
fn parse_row(line: &str, ids: &IdTable) -> Result<MozcRow, String> {
    let cols: Vec<&str> = line.split(CSV_SEPARATOR).collect();
    if cols.len() != COLUMNS {
        return Err(format!("expected {COLUMNS} columns, found {}", cols.len()));
    }
    let pos = cols[COL_POS_FIRST..=COL_POS_LAST].join(",");
    let parse_id = |text: &str| {
        text.parse::<u16>()
            .ok()
            .filter(|&id| usize::from(id) < ids.len() && sudachi_pos(ids.name(id)) == pos)
            .ok_or_else(|| {
                format!(
                    "id `{text}` is not `{pos}` in {ID_DEF_FILE}; make the file with `mozc-extra`"
                )
            })
    };
    let surface = unescape_unicode(cols[COL_SURFACE]).into_owned();
    if surface.is_empty() {
        return Err("empty surface".into());
    }
    Ok(MozcRow {
        reading: normalize_key(&unescape_unicode(cols[COL_READING])),
        left_id: parse_id(cols[COL_LEFT])?,
        right_id: parse_id(cols[COL_RIGHT])?,
        cost: cols[COL_COST]
            .parse()
            .map_err(|_| format!("cost `{}` does not fit in i16", cols[COL_COST]))?,
        surface,
    })
}
