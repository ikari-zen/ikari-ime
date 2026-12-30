//! 当たった語の一覧の書き出し（開発用。feature `dev-knobs` のときだけ。ADR 0090 段 2b）。
//!
//! 辞書を作るときに、`NEW_WORD`・`TOWN`・`FREQUENT_COMPOUND` の印の候補になる語を TSV に書く。
//! 辞書そのもの（`system.dict`、`grammar.bin`）には一切影響しない。読むのは `ikari-eval --mark-list` だけ。
//!
//! 形式（先頭に `#` の説明行、あとは TAB 区切りで 1 語 1 行）:
//! `reading  surface  left_id  right_id  pos_id  origin`
//! `origin` は次のどれか。同じ語が複数の由来を持つときは、由来ごとに別の行にする。
//! - `new_word`: Sudachi の notcore の行
//! - `webwords`: 外来語の一覧（ADR 0055）の行。評価側では `new_word` と同じ印にする
//! - `town`: ABR の大字・町名の行（ADR 0030）
//! - `chain`: 住所の連なりの行。評価側では `town` と同じ印にする
//! - `frequent_compound`: ポリシーの `frequent_compound` に当たった行（Core でもよい）

use std::path::{Path, PathBuf};

use crate::{BuildConfig, BuildError, BuildOptions, BuildReport, build_impl};

/// 由来の名前
pub const ORIGIN_NEW_WORD: &str = "new_word";
pub const ORIGIN_WEBWORDS: &str = "webwords";
pub const ORIGIN_TOWN: &str = "town";
pub const ORIGIN_CHAIN: &str = "chain";
pub const ORIGIN_FREQUENT_COMPOUND: &str = "frequent_compound";

/// 入力ファイル名に含まれる語から由来を決める（`scripts/lib.sh` の `town_lex.csv`・`chain_lex.csv`・`webwords_lex.csv`）。
/// どれにも当たらない追加の入力（Sudachi の notcore）は `new_word`
const FILE_NAME_ORIGINS: [(&str, &str); 3] = [
    ("webwords", ORIGIN_WEBWORDS),
    ("chain", ORIGIN_CHAIN),
    ("town", ORIGIN_TOWN),
];

const HEADER: &str = "# reading\tsurface\tleft_id\tright_id\tpos_id\torigin\n";

/// 追加の入力のファイルから由来の名前を決める
pub(crate) fn origin_of_path(path: &Path) -> &'static str {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    FILE_NAME_ORIGINS
        .iter()
        .find(|(word, _)| name.contains(word))
        .map_or(ORIGIN_NEW_WORD, |(_, origin)| origin)
}

/// 書き出す 1 行
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MarkRow {
    pub reading: String,
    pub surface: String,
    pub left_id: u16,
    pub right_id: u16,
    pub pos_id: u16,
    pub origin: &'static str,
}

/// 一覧の本文を作る。並びは決定的（読み、表記、ID、由来の順）
pub(crate) fn render(mut rows: Vec<MarkRow>) -> String {
    rows.sort_by(|a, b| {
        (
            &a.reading, &a.surface, a.left_id, a.right_id, a.pos_id, a.origin,
        )
            .cmp(&(
                &b.reading, &b.surface, b.left_id, b.right_id, b.pos_id, b.origin,
            ))
    });
    rows.dedup();
    let mut out = String::from(HEADER);
    for r in rows {
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\n",
            r.reading, r.surface, r.left_id, r.right_id, r.pos_id, r.origin
        ));
    }
    out
}

/// 一覧を書き出す先（`build_impl` に渡す）
pub(crate) type MarkListOut<'a> = Option<&'a Path>;

/// `build_with` に、当たった語の一覧の書き出しを足したビルド。辞書の出力は `build_with` とバイト単位で同じ
pub fn build_with_mark_list(
    cfg: &BuildConfig,
    opts: &BuildOptions,
    out: &Path,
) -> Result<BuildReport, BuildError> {
    build_impl(cfg, opts, crate::NO_TOTAL_OVERRIDES, Some(out)).map(|(report, _)| report)
}

/// 追加の入力の並び（`notcore_lex`、`chain_lex` の順。`RawRow::source` の番号と同じ）の由来
pub(crate) fn source_origins(opts: &BuildOptions) -> Vec<&'static str> {
    let paths: Vec<&PathBuf> = opts.notcore_lex.iter().chain(&opts.chain_lex).collect();
    paths.into_iter().map(|p| origin_of_path(p)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins_follow_the_file_names() {
        assert_eq!(origin_of_path(Path::new("/x/notcore_lex.csv")), "new_word");
        assert_eq!(origin_of_path(Path::new("/x/town_lex.csv")), "town");
        assert_eq!(origin_of_path(Path::new("/x/chain_lex.csv")), "chain");
        assert_eq!(origin_of_path(Path::new("/x/webwords_lex.csv")), "webwords");
    }

    #[test]
    fn render_is_sorted_and_deduplicated() {
        let row = |reading: &str, origin| MarkRow {
            reading: reading.into(),
            surface: "x".into(),
            left_id: 1,
            right_id: 2,
            pos_id: 3,
            origin,
        };
        let text = render(vec![row("b", "town"), row("a", "town"), row("a", "town")]);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], HEADER.trim_end());
        assert_eq!(lines[1], "a\tx\t1\t2\t3\ttown");
        assert_eq!(lines[2], "b\tx\t1\t2\t3\ttown");
        assert_eq!(lines.len(), 3);
    }
}
