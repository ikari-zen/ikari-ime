//! Mozc の辞書の元データの固定（ADR 0093 §11 の Q5）。取得元のコミットと、ファイルごとの sha256 の表。
//!
//! 取得（`cargo xtask data fetch --only mozc`）と、辞書のビルド（`cargo xtask dict --source mozc`）の両方がこの表で照らす。
//! 合わないファイルでは辞書を作らない。版を上げるときは、コミットと sha256 を一緒に直し、評価をやり直す。
//! 通知文（THIRD_PARTY_NOTICES.md、NOTICE.txt）も一緒に直す（`xtask/src/check/notices.rs` がこの表と照らす）。

use std::path::{Path, PathBuf};

use super::run::Failure;
use super::sha256::sha256_file;

/// 取得元（google/mozc）のコミット
pub(crate) const COMMIT: &str = "83e3c2bc7dd937cdfaeefc12dffce68a1e4a58bb";
const RAW_URL_BASE: &str = "https://raw.githubusercontent.com/google/mozc";
const DICTIONARY_DIR: &str = "src/data/dictionary_oss";
/// 置き場所のディレクトリ名に使う、コミットの先頭の桁数
const SHORT_COMMIT_LEN: usize = 8;

/// 取得するファイル（`src/data/dictionary_oss/` の名前と sha256）。並びは BUILD_INFO の並び
pub(crate) const DICTIONARY_FILES: [(&str, &str); 12] = [
    (
        "id.def",
        "07a05a268c3783b7e02b36e4aa591555a2dd19a1f3c93891576740761c154f2d",
    ),
    (
        "connection_single_column.txt",
        "07aa59453223ecbff74739b5219da7bfdc6a3691a6f8a13a56fc2d4d509432c5",
    ),
    (
        "dictionary00.txt",
        "5b81c3daccdb4cd61606d61f136ed1f553df64ffde3f3ebcb586e389fb298f83",
    ),
    (
        "dictionary01.txt",
        "1cc98c17fb138adacfa380074519923b3509fa6b153eb2bb71ca0889e090c80a",
    ),
    (
        "dictionary02.txt",
        "5541d559213a80dfd63c81b1e6976f20d5321342103cdb1e3b8aeb727fb4f99f",
    ),
    (
        "dictionary03.txt",
        "2f40116c3fc09edea0989f2856f556a34d25f1cc239b56e7243e175c30290a8f",
    ),
    (
        "dictionary04.txt",
        "1b08889c527afc3dad403f89452d1fc60187fed8131eb1101ffadb0ecb82bc9a",
    ),
    (
        "dictionary05.txt",
        "614b4b8246173e68d80bfaae897dfb4990eac3ee9c8bb2eedc3c1f2a3d681d00",
    ),
    (
        "dictionary06.txt",
        "f22dd6184e46e49ec302b42746626af3d4e0ecd269b3b96316e57343af777c34",
    ),
    (
        "dictionary07.txt",
        "d05ecfb3d4e4ae721637dba56ff63057255ebb8e350b0e2996796df9323a5755",
    ),
    (
        "dictionary08.txt",
        "b5446c22b68efed2f8b070abd8b127d352a74c21398e59ab40dbf5b4f8ae8906",
    ),
    (
        "dictionary09.txt",
        "1258bf824c44186917a6501884f336b7c04aad1983e7d7e60573800ef39aa886",
    ),
];

/// 文頭のペナルティの規則。取得せず、リポジトリの写し（builder に組み込まれる）を使う
const BOUNDARY_DEF_PATH: &str = "dict-builder/third_party/mozc/boundary.def";
pub(crate) const BOUNDARY_DEF_SHA256: &str =
    "756608fa8359c9a8c0af5661522412db860939f32833a4cb75ff63219d8dbd14";

/// 取得したものの置き場所。`data/raw/` には置かない
pub(crate) fn default_dir(data: &Path) -> PathBuf {
    data.join("build")
        .join(format!("mozc-raw-{}", &COMMIT[..SHORT_COMMIT_LEN]))
}

pub(crate) fn url(name: &str) -> String {
    format!("{RAW_URL_BASE}/{COMMIT}/{DICTIONARY_DIR}/{name}")
}

pub(crate) fn boundary_def(root: &Path) -> PathBuf {
    root.join(BOUNDARY_DEF_PATH)
}

/// `raw` の元データと、リポジトリの `boundary.def` が、固定した sha256 と合うか。合わないものと読めないものをすべて挙げる
pub(crate) fn verify(raw: &Path, root: &Path) -> Result<(), Failure> {
    let files = DICTIONARY_FILES
        .iter()
        .map(|(name, sha256)| (raw.join(name), *sha256))
        .chain([(boundary_def(root), BOUNDARY_DEF_SHA256)]);
    verify_files(files)
}

fn verify_files<'a>(files: impl Iterator<Item = (PathBuf, &'a str)>) -> Result<(), Failure> {
    let problems: Vec<String> = files
        .filter_map(|(path, want)| match sha256_file(&path) {
            Ok(got) if got == want => None,
            Ok(got) => Some(format!("{}（期待 {want}、実際 {got}）", path.display())),
            Err(e) => Some(format!("{}: {e}", path.display())),
        })
        .collect();
    if problems.is_empty() {
        return Ok(());
    }
    Err(Failure::new(format!(
        "Mozc の元データが、固定した版（{COMMIT}）と合いません。取得は cargo xtask data fetch --only mozc\n  {}",
        problems.join("\n  ")
    )))
}

#[cfg(test)]
mod tests {
    use super::super::run::repo_root;
    use super::*;

    const ABC_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn urls_are_pinned_to_the_commit() {
        assert_eq!(
            url("id.def"),
            "https://raw.githubusercontent.com/google/mozc/83e3c2bc7dd937cdfaeefc12dffce68a1e4a58bb/src/data/dictionary_oss/id.def"
        );
        assert_eq!(
            default_dir(Path::new("data")),
            Path::new("data/build/mozc-raw-83e3c2bc")
        );
    }

    #[test]
    fn the_copy_of_boundary_def_in_the_repository_is_the_pinned_one() {
        verify_files([(boundary_def(&repo_root()), BOUNDARY_DEF_SHA256)].into_iter()).unwrap();
    }

    #[test]
    fn every_changed_or_missing_file_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name);
        std::fs::write(path("good"), "abc").unwrap();
        std::fs::write(path("changed"), "abd").unwrap();
        let check = |names: &[&str]| verify_files(names.iter().map(|n| (path(n), ABC_SHA256)));
        assert!(check(&["good"]).is_ok());
        let error = check(&["good", "changed", "missing"]).unwrap_err().message;
        assert!(!error.contains("good"), "{error}");
        assert!(
            error.contains("changed") && error.contains("missing"),
            "{error}"
        );
    }
}
