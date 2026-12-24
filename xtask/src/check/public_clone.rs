//! 公開の clone を壊さない検査（ADR 0088 §4）。ファイルを読むだけで、道具もネットワークも要らない。
//!   - どの `Cargo.toml` も、リポジトリの外を指す依存（`path`、`git`、`[patch]`、`[replace]`）を持たないこと。
//!     optional でも、解決はその場所を読みにいくので、公開の clone では失敗する
//!   - `[package] workspace` が、リポジトリの外の workspace を指さないこと
//!   - `.cargo/config.toml`（と `.cargo/config`）に、`[patch]`、`[replace]`、`[registries]`、`[registry]`、`[source]`、
//!     `paths` が無いこと（どれも外の場所を指せるので、置かない）
//!   - `Cargo.lock` に、開発用の非公開の採点の crate の名前（`scan::DEV_LM_MARKS` の crate の語）が無いこと

use std::path::{Component, Path, PathBuf};

use crate::data::run::{Failure, git, log};
use crate::scan::DEV_LM_CRATE_WORD;

const MANIFEST: &str = "Cargo.toml";
const LOCKFILE: &str = "Cargo.lock";
const CONFIG_DIR: &str = ".cargo";
const CONFIG_FILES: &[&str] = &["config.toml", "config"];
const PATCH_SECTIONS: &[&str] = &["patch", "replace"];
/// `.cargo/config.toml` に置かない節（patch と replace に加え、外の registry や source を指せるもの）
const CONFIG_FORBIDDEN_SECTIONS: &[&str] =
    &["patch", "replace", "registries", "registry", "source"];

/// すべての `Cargo.toml` と `Cargo.lock` が、外を指さないこと
pub fn run(root: &Path) -> Result<(), Failure> {
    log("外を指す依存が無く、Cargo.lock に開発用の非公開の名前が無いこと（ADR 0088 §4）");
    let mut problems = Vec::new();
    for file in manifests(root)? {
        let text = std::fs::read_to_string(root.join(&file))
            .map_err(|e| Failure::new(format!("{file} を読めません: {e}")))?;
        let dir = Path::new(&file).parent().unwrap_or(Path::new(""));
        if is_cargo_config(&file) {
            problems.extend(config_problems(&file, &text));
        } else {
            problems.extend(manifest_problems(&file, dir, &text));
        }
    }
    let lock = std::fs::read(root.join(LOCKFILE))
        .map_err(|e| Failure::new(format!("{LOCKFILE} を読めません: {e}")))?;
    if lock_has_dev_name(&lock) {
        problems.push(format!(
            "{LOCKFILE} に開発用の非公開の crate の名前が入っています（公開の clone では解決できません）"
        ));
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(Failure::new(problems.join("\n")))
    }
}

/// `.cargo/config.toml`（または `.cargo/config`）か
fn is_cargo_config(file: &str) -> bool {
    let path = Path::new(file);
    path.file_name()
        .is_some_and(|n| CONFIG_FILES.iter().any(|c| n == *c))
        && path
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|d| d == CONFIG_DIR)
}

/// git が管理する（と、まだ add していない）`Cargo.toml` と `.cargo/config.toml` の、リポジトリの根からの相対パス
fn manifests(root: &Path) -> Result<Vec<String>, Failure> {
    let output = git(root)
        .args([
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "--",
        ])
        .arg(MANIFEST)
        .arg(format!("*/{MANIFEST}"))
        .args(
            CONFIG_FILES
                .iter()
                .flat_map(|c| [format!("{CONFIG_DIR}/{c}"), format!("*/{CONFIG_DIR}/{c}")]),
        )
        .output()
        .map_err(|e| Failure::new(format!("git ls-files を起動できません: {e}")))?;
    if !output.status.success() {
        return Err(Failure::new("git ls-files が失敗しました"));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|l| Path::new(l).file_name().is_some_and(|n| n == MANIFEST) || is_cargo_config(l))
        .map(str::to_owned)
        .collect())
}

/// `Cargo.lock` に開発用の非公開の crate の名前の語が入っているか（大文字小文字を区別しない）
fn lock_has_dev_name(lock: &[u8]) -> bool {
    let word = DEV_LM_CRATE_WORD.as_bytes();
    lock.windows(word.len())
        .any(|w| w.eq_ignore_ascii_case(word))
}

/// `Cargo.toml` 1 つの問題の文。`dir` はこの `Cargo.toml` のあるフォルダ（根からの相対）
fn manifest_problems(file: &str, dir: &Path, text: &str) -> Vec<String> {
    let mut problems = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim();
        let at = index + 1;
        if line.starts_with('#') {
            continue;
        }
        if let Some(header) = line.strip_prefix('[') {
            let name = header.trim_start_matches('[');
            let section = name.split(['.', ']']).next().unwrap_or("").trim();
            if PATCH_SECTIONS.contains(&section) {
                problems.push(format!("{file}:{at}: `[{section}]` は置けません: {line}"));
            }
            continue;
        }
        if has_key(line, "git") {
            problems.push(format!("{file}:{at}: git の依存は置けません: {line}"));
        }
        if let Some(target) = key_string(line, "path")
            && !stays_inside(dir, &target)
        {
            problems.push(format!(
                "{file}:{at}: リポジトリの外を指す path 依存です（`{target}`）"
            ));
        }
        // `version.workspace = true` は文字列ではないので対象外。`workspace = "../.."` だけを見る
        if let Some(target) = key_string(line, "workspace")
            && !stays_inside(dir, &target)
        {
            problems.push(format!(
                "{file}:{at}: リポジトリの外の workspace を指しています（`{target}`）"
            ));
        }
    }
    problems
}

/// `.cargo/config.toml` 1 つの問題の文。外を指せる節と `paths` を置かせない
fn config_problems(file: &str, text: &str) -> Vec<String> {
    let mut problems = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim();
        let at = index + 1;
        if line.starts_with('#') {
            continue;
        }
        if let Some(header) = line.strip_prefix('[') {
            let name = header.trim_start_matches('[');
            let section = name.split(['.', ']']).next().unwrap_or("").trim();
            if CONFIG_FORBIDDEN_SECTIONS.contains(&section) {
                problems.push(format!("{file}:{at}: `[{section}]` は置けません: {line}"));
            }
            continue;
        }
        if has_key(line, "paths") {
            problems.push(format!("{file}:{at}: `paths` は置けません: {line}"));
        }
    }
    problems
}

/// 行の中に `key =` の形（行頭、空白、`{`、`,`、`.` の直後）があるか
fn has_key(line: &str, key: &str) -> bool {
    key_value(line, key).is_some()
}

/// `key = "..."` または `key = '...'` の `...`。無い、または値が文字列でなければ None
fn key_string(line: &str, key: &str) -> Option<String> {
    let value = key_value(line, key)?;
    let quote = value.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let inner = &value[quote.len_utf8()..];
    Some(inner.split(quote).next().unwrap_or("").to_owned())
}

/// `key` の `=` の右側（前の空白を除く）
fn key_value<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let mut from = 0;
    while let Some(pos) = line[from..].find(key) {
        let start = from + pos;
        let before_ok = line[..start]
            .chars()
            .next_back()
            .is_none_or(|c| c.is_whitespace() || matches!(c, '{' | ',' | '.'));
        let rest = line[start + key.len()..].trim_start();
        if before_ok && let Some(value) = rest.strip_prefix('=') {
            return Some(value.trim_start());
        }
        from = start + key.len();
    }
    None
}

/// `dir` から `target` をたどった先が、リポジトリの根の下にあること（絶対パスと、根より上へ出る `..` は偽）
fn stays_inside(dir: &Path, target: &str) -> bool {
    let mut resolved = PathBuf::new();
    for part in dir.join(target).components() {
        match part {
            Component::Normal(name) => resolved.push(name),
            Component::CurDir => {}
            Component::ParentDir => {
                if !resolved.pop() {
                    return false;
                }
            }
            Component::RootDir | Component::Prefix(_) => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn problems(dir: &str, text: &str) -> Vec<String> {
        manifest_problems("x/Cargo.toml", Path::new(dir), text)
    }

    #[test]
    fn paths_inside_the_repository_pass() {
        let text = "[dependencies]\na = { path = \"core\" }\n\n[[bin]]\nname = \"b\"\npath = \"src/main.rs\"\n";
        assert!(problems("", text).is_empty());
        assert!(problems("windows/tip", "b = { path = \"../engine-host\" }\n").is_empty());
    }

    #[test]
    fn paths_leaving_the_repository_are_found() {
        assert_eq!(
            problems("lm", "a = { path = \"../../x\", optional = true }").len(),
            1
        );
        assert_eq!(problems("", "a = { path = \"../x\" }").len(), 1);
        assert_eq!(
            problems("lm", "[dependencies.a]\npath = \"/abs/x\"\n").len(),
            1
        );
        assert_eq!(
            problems("lm", "a = { optional = true,path=\"../..\" }").len(),
            1
        );
    }

    #[test]
    fn git_and_patch_sections_are_found() {
        assert_eq!(
            problems("", "a = { git = \"https://example.invalid/a\" }").len(),
            1
        );
        assert_eq!(problems("", "[dependencies.a]\ngit = \"u\"\n").len(), 1);
        assert_eq!(
            problems("", "[patch.crates-io]\na = { path = \"b\" }\n").len(),
            1
        );
        assert_eq!(problems("", "[replace]\n").len(), 1);
        assert_eq!(problems("", "[[patch.unused]]\n").len(), 1);
    }

    #[test]
    fn single_quoted_and_dotted_keys_are_found() {
        assert_eq!(problems("", "a = { path = '../x' }").len(), 1);
        assert_eq!(problems("", "[dependencies.a]\npath = '../x'\n").len(), 1);
        assert_eq!(
            problems("", "a = { git = 'https://example.invalid/a' }").len(),
            1
        );
        assert_eq!(problems("", "a.path = \"../x\"").len(), 1);
        assert_eq!(problems("", "a.path = '../x'").len(), 1);
        assert_eq!(problems("", "a.git = \"u\"").len(), 1);
        assert!(problems("windows/tip", "a.path = '../engine-host'\n").is_empty());
    }

    #[test]
    fn workspace_key_pointing_outside_is_found() {
        assert_eq!(problems("a", "[package]\nworkspace = \"../..\"\n").len(), 1);
        assert_eq!(problems("a", "[package]\nworkspace = '../../x'\n").len(), 1);
        assert!(problems("a", "[package]\nworkspace = \"..\"\n").is_empty());
        assert!(
            problems(
                "a",
                "version.workspace = true\nikari-proto.workspace = true\n"
            )
            .is_empty()
        );
    }

    #[test]
    fn cargo_config_hazards_are_found() {
        let c = |t: &str| config_problems(".cargo/config.toml", t).len();
        assert_eq!(c("[patch.crates-io]\na = { path = \"../x\" }\n"), 1);
        assert_eq!(c("paths = [\"../x\"]\n"), 1);
        assert_eq!(
            c("[registries.r]\nindex = \"https://example.invalid/i\"\n"),
            1
        );
        assert_eq!(c("[registry]\ndefault = \"r\"\n"), 1);
        assert_eq!(c("[source.crates-io]\nreplace-with = \"v\"\n"), 1);
        assert_eq!(
            c("[alias]\nxtask = \"run\"\n[target.x]\nrustflags = [\"-C\"]\n"),
            0
        );
        assert!(is_cargo_config(".cargo/config.toml"));
        assert!(is_cargo_config("a/.cargo/config"));
        assert!(!is_cargo_config("a/config.toml"));
    }

    #[test]
    fn similar_words_and_comments_are_not_found() {
        let text = "# a = { path = \"../x\" }\ngithub = \"x\"\nlicense = \"MIT\"\nrepository-path = \"..\"\n";
        assert!(problems("", text).is_empty());
    }

    #[test]
    fn the_real_workspace_passes() {
        run(&crate::data::run::repo_root()).unwrap_or_else(|e| panic!("{}", e.message));
    }

    #[test]
    fn lock_is_checked_ignoring_case() {
        assert!(!lock_has_dev_name(b"name = \"ikari-lm\"\n"));
        assert!(lock_has_dev_name(b"name = \"ikari-SusaNoo-x\"\n"));
    }
}
