//! 配る物の通知文の検査（#899）: C++ の部品の一覧 `reranker-spm/cpp/sources.tsv` に固定した名前が、
//! `THIRD_PARTY_NOTICES.md` と配る束の `docs/dist-notices/NOTICE.txt` に載っていること。
//! 部品を足したのに表示を足し忘れる抜けを、人の読みでなく機械で見つける。
//!
//! 判断の置き場所: Rust（Windows でも動く `cargo xtask check` の一段。文書の読み取りだけ）。

use std::path::Path;

use crate::data::run::{Failure, log};

const SOURCES_TSV: &str = "reranker-spm/cpp/sources.tsv";
const THIRD_PARTY_NOTICES: &str = "THIRD_PARTY_NOTICES.md";
const DIST_NOTICE: &str = "docs/dist-notices/NOTICE.txt";
/// 配る束の `NOTICE.txt` に載せなくてよい部品（名前と理由）。`THIRD_PARTY_NOTICES.md` の表には必ず名前を載せる。
/// 足すときは、実行ファイルに入らない理由を書く（入るなら著作権表示と許諾文を `NOTICE.txt` に足す）
const NOT_IN_DIST_NOTICE: &[(&str, &str)] = &[(
    "flatbuffers",
    "ビルドの依存として取得するが、SentencePiece の `src/` は参照せず、実行ファイルに入らない見込み",
)];

/// `sources.tsv` の部品名（空行と `#` の行を除いた各行の先頭の欄）
fn source_names(tsv: &str) -> Vec<&str> {
    tsv.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| l.split('\t').next())
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .collect()
}

/// 名前（大文字小文字を区別しない）が文書の中にあるか
fn mentions(text: &str, name: &str) -> bool {
    text.to_lowercase().contains(&name.to_lowercase())
}

/// 抜けと古い許可の一覧（空なら合格）
fn problems(tsv: &str, third_party: &str, dist_notice: &str) -> Vec<String> {
    let names = source_names(tsv);
    let mut out = Vec::new();
    if names.is_empty() {
        out.push(format!("{SOURCES_TSV} に部品の行がありません"));
    }
    for name in &names {
        if !mentions(third_party, name) {
            out.push(format!("{name}: {THIRD_PARTY_NOTICES} に載っていません"));
        }
        let allowed = NOT_IN_DIST_NOTICE.iter().any(|(n, _)| n == name);
        if !allowed && !mentions(dist_notice, name) {
            out.push(format!(
                "{name}: {DIST_NOTICE} に載っていません（実行ファイルに入らないなら、理由つきで NOT_IN_DIST_NOTICE に足す）"
            ));
        }
    }
    for (name, _) in NOT_IN_DIST_NOTICE {
        if !names.contains(name) {
            out.push(format!(
                "{name}: NOT_IN_DIST_NOTICE にあるが {SOURCES_TSV} にありません（許可を消す）"
            ));
        }
    }
    out
}

fn read(root: &Path, rel: &str) -> Result<String, Failure> {
    std::fs::read_to_string(root.join(rel))
        .map_err(|e| Failure::new(format!("{rel} を読めません: {e}")))
}

/// C++ の部品が、通知文に載っていること
pub fn cpp_parts(root: &Path) -> Result<(), Failure> {
    log("C++ の部品と通知文の突き合わせ（sources.tsv。#899）");
    let found = problems(
        &read(root, SOURCES_TSV)?,
        &read(root, THIRD_PARTY_NOTICES)?,
        &read(root, DIST_NOTICE)?,
    );
    if found.is_empty() {
        return Ok(());
    }
    for p in &found {
        eprintln!("{p}");
    }
    Err(Failure::new(format!(
        "C++ の部品の通知文に抜けがあります（{} 件）",
        found.len()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TSV: &str = "# 名前\t版\nsentencepiece\tv1\tc\ts\tu\nflatbuffers\tv2\tc\ts\tu\n";

    #[test]
    fn names_skip_comments_and_blank_lines() {
        assert_eq!(source_names(TSV), ["sentencepiece", "flatbuffers"]);
        assert!(source_names("# だけ\n\n").is_empty());
    }

    #[test]
    fn complete_notices_pass() {
        let third = "SentencePiece と FlatBuffers";
        let dist = "SentencePiece v1";
        assert!(problems(TSV, third, dist).is_empty());
    }

    #[test]
    fn missing_in_either_file_fails() {
        assert_eq!(
            problems(TSV, "flatbuffers", "x").len(),
            2,
            "third_party にも dist にも sentencepiece が無い"
        );
        let only_dist = problems(TSV, "sentencepiece", "sentencepiece");
        assert_eq!(only_dist.len(), 1);
        assert!(only_dist[0].starts_with("flatbuffers"));
    }

    #[test]
    fn allowlisted_part_needs_no_dist_notice() {
        assert!(problems(TSV, "sentencepiece flatbuffers", "sentencepiece").is_empty());
    }

    #[test]
    fn stale_allowance_fails() {
        let found = problems("sentencepiece\tv\n", "sentencepiece", "sentencepiece");
        assert_eq!(found.len(), 1);
        assert!(found[0].contains("NOT_IN_DIST_NOTICE"));
    }

    #[test]
    fn empty_tsv_fails() {
        assert!(!problems("# だけ\n", "", "").is_empty());
    }

    #[test]
    fn real_files_pass() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        assert!(cpp_parts(&root).is_ok());
    }
}
