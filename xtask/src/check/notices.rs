//! 配る物の通知文の検査（#899）: C++ の部品の一覧 `reranker-spm/cpp/sources.tsv` に固定した名前が、
//! `THIRD_PARTY_NOTICES.md` と配る束の `docs/dist-notices/NOTICE.txt` に載っていること。
//! 部品を足したのに表示を足し忘れる抜けを、人の読みでなく機械で見つける。
//!
//! 配る辞書も同じ（#879、ADR 0093 §12.3）: 2 つの通知文に、取得の表に固定したコミットと sha256 が載っていること、
//! `release.yml` が通知文のとおり Mozc 版の辞書を作ること。元データの版だけを上げて表示が古いまま残る抜けを見つける。
//!
//! 判断の置き場所: Rust（Windows でも動く `cargo xtask check` の一段。文書の読み取りだけ）。

use std::path::Path;

use crate::data::consts::LibConsts;
use crate::data::run::{Failure, log};
use crate::data::{fetch, mozc};

const SOURCES_TSV: &str = "reranker-spm/cpp/sources.tsv";
const THIRD_PARTY_NOTICES: &str = "THIRD_PARTY_NOTICES.md";
const DIST_NOTICE: &str = "docs/dist-notices/NOTICE.txt";
const RELEASE_WORKFLOW: &str = ".github/workflows/release.yml";
/// `release.yml` のコマンドにあるべき引数（配る辞書を Mozc 版で作る）
const DIST_DICT_ARGS: [&str; 2] = ["--only mozc", "--source mozc --require-extra"];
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

/// 通知文に載せる、配る辞書の元データの固定値（名前と、コミットか sha256）
fn dictionary_pins(consts: &LibConsts) -> Result<Vec<(&str, String)>, Failure> {
    let webwords = consts
        .webwords_list()
        .map_err(|e| Failure::new(e.to_string()))?
        .ok_or_else(|| Failure::new("外来語の一覧の取得元が空です（配る辞書に要る）"))?;
    let mut pins = vec![
        ("Mozc のコミット", mozc::COMMIT.to_owned()),
        ("boundary.def", mozc::BOUNDARY_DEF_SHA256.to_owned()),
        ("町字マスターの zip", fetch::SHA_ABR_ZIP.to_owned()),
        ("郵便番号変換表の zip", fetch::SHA_POSTAL_ZIP.to_owned()),
        ("外来語の一覧", webwords.sha256),
    ];
    pins.extend(mozc::DICTIONARY_FILES.map(|(name, sha256)| (name, sha256.to_owned())));
    Ok(pins)
}

/// 通知文に無い固定値の一覧（空なら合格）
fn missing_pins(pins: &[(&str, String)], notices: &[(&str, String)]) -> Vec<String> {
    let mut out = Vec::new();
    for (file, text) in notices {
        for (name, value) in pins {
            if !text.contains(value.as_str()) {
                out.push(format!("{file}: {name}（{value}）が載っていません"));
            }
        }
    }
    out
}

/// `release.yml` のコマンド（コメントの行を除く）に無い引数の一覧（空なら合格）
fn missing_dict_args(workflow: &str) -> Vec<String> {
    let commands: Vec<&str> = workflow
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .collect();
    DIST_DICT_ARGS
        .iter()
        .filter(|arg| !commands.iter().any(|l| l.contains(*arg)))
        .map(|arg| {
            format!(
                "{RELEASE_WORKFLOW}: `{arg}` がありません（{DIST_NOTICE} は Mozc 版の辞書の表示）"
            )
        })
        .collect()
}

/// 配る辞書の元データの版が、取得の表・通知文・`release.yml` で合っていること
pub fn dist_dictionary(root: &Path, consts: &LibConsts) -> Result<(), Failure> {
    log("配る辞書の元データと通知文の突き合わせ（取得の表、release.yml。#879）");
    let notices = [
        (THIRD_PARTY_NOTICES, read(root, THIRD_PARTY_NOTICES)?),
        (DIST_NOTICE, read(root, DIST_NOTICE)?),
    ];
    let mut found = missing_pins(&dictionary_pins(consts)?, &notices);
    found.extend(missing_dict_args(&read(root, RELEASE_WORKFLOW)?));
    if found.is_empty() {
        return Ok(());
    }
    for p in &found {
        eprintln!("{p}");
    }
    Err(Failure::new(format!(
        "配る辞書の元データと通知文が合いません（{} 件）",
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
        let consts = LibConsts::load(&root).unwrap();
        assert!(dist_dictionary(&root, &consts).is_ok());
    }

    #[test]
    fn a_pin_missing_from_either_notice_is_reported() {
        let pins = [("a.txt", "aaa".to_owned()), ("b.txt", "bbb".to_owned())];
        let notices = |x: &str, y: &str| [("X", x.to_owned()), ("Y", y.to_owned())];
        assert!(missing_pins(&pins, &notices("aaa bbb", "bbb\naaa")).is_empty());
        let found = missing_pins(&pins, &notices("aaa bbb", "aaa"));
        assert_eq!(found.len(), 1);
        assert!(found[0].starts_with("Y: b.txt"), "{found:?}");
    }

    #[test]
    fn dict_args_in_comments_do_not_count() {
        let good = "run: x data fetch --only mozc\n  x dict --source mozc --require-extra\n";
        assert!(missing_dict_args(good).is_empty());
        let commented = good.replace("  x dict", "  # x dict");
        assert_eq!(missing_dict_args(&commented).len(), 1);
        assert_eq!(
            missing_dict_args("run: x dict\n").len(),
            DIST_DICT_ARGS.len()
        );
    }
}
