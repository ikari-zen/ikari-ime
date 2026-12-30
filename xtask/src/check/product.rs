//! 製品のビルドの検査のうち、ソースと設定を読むだけでできるもの（ADR 0067 §4.4・§6）。
//!   - Windows（MSVC）で C ランタイムを静的に取り込む設定（`crt-static`）が、`.cargo/config.toml` と、
//!     `RUSTFLAGS` を設定する workflow（設定すると config の rustflags は無視される）にあること
//!   - `dev-knobs` を、CLI と評価の依存以外の `Cargo.toml` が付けていないこと（既定の feature にも入れない）
//!   - 開発用の文字列が、`dev-knobs` の feature の中（かテスト）にしか書かれていないこと
//!
//! 成果物（exe、DLL）の検査は `cargo xtask scan-product`（Windows の成果物ができたあと）。

use std::path::Path;

use crate::data::run::{Failure, git, log};
use crate::scan::DEV_STRINGS;

const CARGO_CONFIG: &str = ".cargo/config.toml";
const WORKFLOW_DIR: &str = ".github/workflows";
const CRT_STATIC: &str = "target-feature=+crt-static";
const FEATURE_NAME: &str = "dev-knobs";
/// `dev-knobs` を依存の feature に付けてよい `Cargo.toml`（開発の道具。製品に入らない）。
/// `engine/Cargo.toml` は `[dev-dependencies]`（テストだけ。単体の `cargo test -p ikari-engine` で lm_host のテストが要る。#491）に限る
const KNOB_USERS: &[&str] = &["cli/Cargo.toml", "eval/Cargo.toml", "engine/Cargo.toml"];
/// `KNOB_USERS` のうち、依存に付けてよい節を限るもの（`engine/Cargo.toml` は開発用の依存だけ）
const KNOB_USER_SECTION: &[(&str, &str)] = &[("engine/Cargo.toml", "[dev-dependencies]")];
/// `[features]` の中で、`dev-knobs` を有効にしてよい feature（`dev-knobs` 自身のほかは、この表だけ）
const KNOB_FEATURE_USERS: &[(&str, &str)] = &[("eval/Cargo.toml", "replay-dev")];
const FEATURES_SECTION: &str = "[features]";
/// 製品として出す crate。`dev-knobs` が、この crate だけを入口にした依存の木（通常・ビルド）に入っていないことを見る
const PRODUCT_PACKAGES: &[&str] = &[
    "ikari-engine-ffi",
    "ikari-shell-ffi",
    "ikari-engine-host",
    "ikari-tip",
    "ikari-candidate",
    "ikari-settings-core",
    "ikari-lm",
];
/// 開発用の文字列を調べるソースの置き場（先頭のディレクトリ）。xtask、CLI、評価、macOS の殻は対象外
const SOURCE_ROOTS: &[&str] = &[
    "core/",
    "lm/",
    "pipe/",
    "stack/",
    "engine/",
    "engine-ffi/",
    "shell-ffi/",
    "windows/",
];
/// ソースに書いた形で調べる語（`scan::DEV_STRINGS` のうち、引用符で書くもの）に足す、呼び出し
const EXTRA_SOURCE_WORDS: &[&str] = &["OutputDebugStringW("];
/// 空行をまたがず、直前のこの行数のうちに `dev-knobs` の条件があれば、囲まれているとみなす
const GATE_LOOKBACK: usize = 6;
const TEST_MODULE_MARK: &str = "#[cfg(test)]";

/// `.cargo/config.toml` と、`RUSTFLAGS` を設定する workflow に `crt-static` があること
pub fn crt_static(root: &Path) -> Result<(), Failure> {
    log("Windows の C ランタイムを静的に取り込む設定（crt-static。ADR 0067 §4.4）");
    let config = read(root, CARGO_CONFIG)?;
    let mut problems = Vec::new();
    if !config_has_crt_static(&config) {
        problems.push(format!(
            "{CARGO_CONFIG} の [target.x86_64-pc-windows-msvc] に rustflags = [\"-C\", \"{CRT_STATIC}\"] がありません"
        ));
    }
    for file in tracked(root, WORKFLOW_DIR)? {
        let text = read(root, &file)?;
        for line in workflow_rustflags_without_crt_static(&text) {
            problems.push(format!(
                "{file}: Windows の RUSTFLAGS に `{CRT_STATIC}` がありません（RUSTFLAGS を設定すると config の rustflags は無視される）: {line}"
            ));
        }
    }
    finish(problems)
}

/// C# の製品（.csproj）の一覧と、どれにも要る指定
const CSPROJ_FILES: &[&str] = &[
    "windows/candidate-ui/IkariCandidate.csproj",
    "windows/settings-ui/IkariSettings.csproj",
];
const STARTUP_HOOK_OFF: &str = "<StartupHookSupport>false</StartupHookSupport>";

/// C# の製品の csproj に、.NET の起動のフックを切る指定があること
pub fn startup_hook_off(root: &Path) -> Result<(), Failure> {
    log(".NET の起動のフックを切る指定（StartupHookSupport=false）");
    let mut problems = Vec::new();
    for file in CSPROJ_FILES {
        if !read(root, file)?.contains(STARTUP_HOOK_OFF) {
            problems.push(format!("{file} に {STARTUP_HOOK_OFF} がありません"));
        }
    }
    finish(problems)
}

/// `dev-knobs` の付け方（依存の feature と既定の feature）が、製品のビルドに入らない形であること
pub fn dev_knobs_wiring(root: &Path) -> Result<(), Failure> {
    log("dev-knobs が製品の依存と既定の feature に入っていないこと（ADR 0067 §6）");
    let mut problems = Vec::new();
    for file in tracked(root, "")? {
        if !file.ends_with("Cargo.toml") {
            continue;
        }
        let text = read(root, &file)?;
        for line in knob_wiring_problems(&text, &file) {
            problems.push(format!("{file}: {line}"));
        }
    }
    finish(problems)
}

/// 製品の crate ごとに、解決した feature の木（通常・ビルドの依存）に `dev-knobs` が入っていないこと。
/// 成果物の文字列からは見分けられない口（文字列を持たない関数）も、ここで漏れを見つけられる
pub fn dev_knobs_resolved(root: &Path) -> Result<(), Failure> {
    log("製品の crate の依存の木に dev-knobs が入っていないこと（ADR 0067 §6）");
    let mut problems = Vec::new();
    for package in PRODUCT_PACKAGES {
        let output = crate::data::run::cargo(root)
            .args([
                "tree",
                "-p",
                package,
                "-e",
                "normal,build",
                "--target",
                "all",
            ])
            .args(["--prefix", "none", "-f", "{p} [{f}]"])
            .output()
            .map_err(|e| Failure::new(format!("cargo tree を起動できません: {e}")))?;
        if !output.status.success() {
            return Err(Failure::new(format!(
                "cargo tree -p {package} が失敗しました"
            )));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        for crate_name in resolved_knob_crates(&text) {
            problems.push(format!(
                "{package}: 依存の木の `{crate_name}` に `{FEATURE_NAME}` が入っています（製品のビルドに入ります）"
            ));
        }
    }
    finish(problems)
}

/// `cargo tree -f "{p} [{f}]"` の出力から、`dev-knobs` を有効にしている crate の名前（重複なし）
fn resolved_knob_crates(tree: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for line in tree.lines() {
        let Some((head, rest)) = line.split_once(" [") else {
            continue;
        };
        let features = rest.split(']').next().unwrap_or("");
        if features.split(',').any(|f| f.trim() == FEATURE_NAME) {
            let name = head.split_whitespace().next().unwrap_or(head).to_owned();
            if !found.contains(&name) {
                found.push(name);
            }
        }
    }
    found
}

/// 開発用の文字列が、`dev-knobs` の feature の中（かテスト）にしか書かれていないこと
pub fn dev_strings_gated(root: &Path) -> Result<(), Failure> {
    log("開発用の文字列が dev-knobs の feature の中にだけあること（ADR 0067 §6）");
    let mut problems = Vec::new();
    for file in tracked(root, "")? {
        let is_source = file.ends_with(".rs")
            && SOURCE_ROOTS.iter().any(|r| file.starts_with(r))
            && !file.contains("/tests/")
            && !file.ends_with("/tests.rs")
            && !file.ends_with("_tests.rs");
        if !is_source {
            continue;
        }
        let text = read(root, &file)?;
        for (line_no, word) in ungated_words(&text) {
            problems.push(format!(
                "{file}:{line_no}: `{word}` が `dev-knobs` の feature の外にあります（製品のビルドに入ります）"
            ));
        }
    }
    finish(problems)
}

/// LM の子の起動の入口（`host_loader(`）を呼んでよいソース。ここ（`ikari-stack`。エンジンと engine-host が通る）の
/// 1 か所だけにして、引数・環境・権限の方針を 1 か所に保つ（ADR 0072）。`lm/` の中（定義、テスト）は対象外
const LM_SPAWN_ENTRY: &str = "stack/src/lm.rs";
const LM_SPAWN_CALL: &str = "host_loader(";

/// LM の子の起動の入口が、`LM_SPAWN_ENTRY` の 1 か所だけであること
pub fn lm_spawn_single(root: &Path) -> Result<(), Failure> {
    log("LM の子の起動が 1 か所だけを通ること（ADR 0072）");
    let mut problems = Vec::new();
    for file in tracked(root, "")? {
        let is_source = file.ends_with(".rs")
            && SOURCE_ROOTS.iter().any(|r| file.starts_with(r))
            && !file.starts_with("lm/")
            && file != LM_SPAWN_ENTRY
            && !file.contains("/tests/")
            && !file.ends_with("/tests.rs")
            && !file.ends_with("_tests.rs");
        if !is_source {
            continue;
        }
        let text = read(root, &file)?;
        if let Some(line_no) = spawn_calls_outside_tests(&text).first() {
            problems.push(format!(
                "{file}:{line_no}: `{LM_SPAWN_CALL}` を呼んでいます（LM の子の起動は {LM_SPAWN_ENTRY} だけを通す）"
            ));
        }
    }
    finish(problems)
}

/// テストの前（`#[cfg(test)]` より前）で、コメントでない行に `host_loader(` がある行番号
fn spawn_calls_outside_tests(text: &str) -> Vec<usize> {
    let mut found = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with(TEST_MODULE_MARK) {
            break;
        }
        if !trimmed.starts_with("//") && trimmed.contains(LM_SPAWN_CALL) {
            found.push(index + 1);
        }
    }
    found
}

/// macOS の LM の子を、エンジンが自分で起こす口（ADR 0077 §6。FC-4）
const MAC_DIRECT_SPAWN_FILE: &str = "lm/src/host/os/apple.rs";
const MAC_SPAWN_FN: &str = "pub(super) fn spawn(";
const MAC_GATE_FN: &str = "pub(super) fn direct_spawn_allowed() -> bool {";
const MAC_GATE_CALL: &str = "if !direct_spawn_allowed() {";
/// 自分で起こしてよいのは、テストと開発用のビルドだけ
const MAC_GATE_BODY: &str = "cfg!(any(test, feature = \"dev-knobs\"))";

/// 製品の macOS で、エンジンが自分で LM の子を起こす口が、テストと開発用のビルドに閉じていること（FC-4）
pub fn mac_direct_spawn_closed(root: &Path) -> Result<(), Failure> {
    log("macOS の製品のビルドで、エンジンが自分で LM の子を起こさないこと（ADR 0077 §6）");
    let text = read(root, MAC_DIRECT_SPAWN_FILE)?;
    finish(
        mac_direct_spawn_problems(&text)
            .into_iter()
            .map(|p| format!("{MAC_DIRECT_SPAWN_FILE}: {p}"))
            .collect(),
    )
}

fn mac_direct_spawn_problems(text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let first_after = |head: &str| {
        let at = lines.iter().position(|l| l.starts_with(head))?;
        // 宣言の `{` の行の次の、空でない最初の行
        let open = (at..lines.len()).find(|&i| lines[i].ends_with('{'))?;
        lines[open + 1..].iter().find(|l| !l.is_empty()).copied()
    };
    let mut problems = Vec::new();
    if first_after(MAC_SPAWN_FN) != Some(MAC_GATE_CALL) {
        problems.push(format!(
            "`{MAC_SPAWN_FN}` の最初の行が `{MAC_GATE_CALL}` ではありません"
        ));
    }
    let body = first_after(MAC_GATE_FN);
    if body != Some(MAC_GATE_BODY) {
        problems.push(format!(
            "`{MAC_GATE_FN}` の中身が `{MAC_GATE_BODY}` ではありません: {}",
            body.unwrap_or("（見つからない）")
        ));
    }
    problems
}

/// 通信の呼び出しを書いてよい、唯一のファイル（ADR 0076 §10）
const NET_ENTRY: &str = "fetch/src/transfer.rs";
/// 製品のソースに書かない語（通信の呼び出し）。`NET_ENTRY` だけが使う
const NET_WORDS: &[&str] = &["ureq::", "native_tls", "std::net", "TcpStream", "UdpSocket"];
/// 通信の呼び出しを調べるソースの置き場（`SOURCE_ROOTS` のほかの製品の crate。`ikari-data` の `fetch/` を含む）
const NET_SOURCE_ROOTS: &[&str] = &[
    "resource/",
    "dict-format/",
    "input/",
    "import/",
    "textfile/",
    "runmark/",
    "proto/",
    "shell-core/",
    "fetch/",
];

/// 通信の呼び出し（`ureq`、`native_tls`、`std::net`）が、`NET_ENTRY` の 1 か所だけにあること（ADR 0076 §10）
pub fn net_call_single(root: &Path) -> Result<(), Failure> {
    log("通信の呼び出しが 1 か所だけにあること（ADR 0076 §10）");
    let mut problems = Vec::new();
    for file in tracked(root, "")? {
        let in_scope = SOURCE_ROOTS
            .iter()
            .chain(NET_SOURCE_ROOTS)
            .any(|r| file.starts_with(r));
        let is_source = file.ends_with(".rs")
            && in_scope
            && file != NET_ENTRY
            && !file.contains("/tests/")
            && !file.ends_with("/tests.rs")
            && !file.ends_with("_tests.rs");
        if !is_source {
            continue;
        }
        let text = read(root, &file)?;
        if let Some((line_no, word)) = net_words_outside_tests(&text).first() {
            problems.push(format!(
                "{file}:{line_no}: `{word}` を書いています（通信の呼び出しは {NET_ENTRY} だけ）"
            ));
        }
    }
    finish(problems)
}

/// テストの前で、コメントでない行にある通信の語（行番号と語）
fn net_words_outside_tests(text: &str) -> Vec<(usize, &'static str)> {
    words_outside_tests(text, NET_WORDS)
}

/// テストの前（`#[cfg(test)]` より前）で、コメントでない行にある `words` の語（行番号と語）
fn words_outside_tests(text: &str, words: &[&'static str]) -> Vec<(usize, &'static str)> {
    let mut found = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with(TEST_MODULE_MARK) {
            break;
        }
        if trimmed.starts_with("//") {
            continue;
        }
        if let Some(word) = words.iter().find(|w| trimmed.contains(**w)) {
            found.push((index + 1, *word));
        }
    }
    found
}

/// 取得の部品のソース（ADR 0078 §6 の段 1 のソースの検査）
const FETCH_SOURCE_ROOT: &str = "fetch/src/";
/// 取得の部品のソースに書かない語。作業の場所を低い整合性の場所（`LocalLow`）に置かない、`transfer` に書く先の
/// 場所（`--out`）を渡さない（書く先は、親が作ったファイルのハンドルだけ。ADR 0078 §3.1 の 1・4）
const FETCH_PLACE_WORDS: &[&str] = &["LocalLow", "FOLDERID_LocalAppDataLow", "\"--out\""];

/// 取得の子が場所を持たないこと: `fetch/src/` に `LocalLow` と、`transfer` の `--out` が無い（ADR 0078 §6）
pub fn fetch_child_has_no_place(root: &Path) -> Result<(), Failure> {
    log("取得の子が場所を持たないこと（LocalLow と --out が無い。ADR 0078 §6）");
    let mut problems = Vec::new();
    for file in tracked(root, FETCH_SOURCE_ROOT)? {
        let is_source = file.ends_with(".rs")
            && !file.contains("/tests/")
            && !file.ends_with("/tests.rs")
            && !file.ends_with("_tests.rs");
        if !is_source {
            continue;
        }
        let text = read(root, &file)?;
        for (line_no, word) in words_outside_tests(&text, FETCH_PLACE_WORDS) {
            problems.push(format!(
                "{file}:{line_no}: `{word}` を書いています（作業の場所はデータの場所の下、子には書く先のハンドルだけを渡す）"
            ));
        }
    }
    finish(problems)
}

fn finish(problems: Vec<String>) -> Result<(), Failure> {
    if problems.is_empty() {
        Ok(())
    } else {
        Err(Failure::new(problems.join("\n")))
    }
}

fn read(root: &Path, relative: &str) -> Result<String, Failure> {
    std::fs::read_to_string(root.join(relative))
        .map_err(|e| Failure::new(format!("{relative} を読めません: {e}")))
}

/// git が管理するファイル（と、まだ add していないもの）のうち、`prefix` の下のもの
fn tracked(root: &Path, prefix: &str) -> Result<Vec<String>, Failure> {
    let output = git(root)
        .args([
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "--",
        ])
        .arg(if prefix.is_empty() { "." } else { prefix })
        .output()
        .map_err(|e| Failure::new(format!("git ls-files を起動できません: {e}")))?;
    if !output.status.success() {
        return Err(Failure::new("git ls-files が失敗しました"));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::to_owned)
        .collect())
}

fn config_has_crt_static(config: &str) -> bool {
    let mut in_section = false;
    for line in config.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_section = line == "[target.x86_64-pc-windows-msvc]";
        } else if in_section && !line.starts_with('#') && line.contains(CRT_STATIC) {
            return true;
        }
    }
    false
}

/// Windows のビルド機（`USERPROFILE` を使う行）で `RUSTFLAGS` を設定していて、`crt-static` が無い行
fn workflow_rustflags_without_crt_static(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.starts_with('#'))
        .filter(|l| {
            l.contains("RUSTFLAGS=") && l.contains("USERPROFILE") && !l.contains(CRT_STATIC)
        })
        .map(str::to_owned)
        .collect()
}

/// `Cargo.toml` の 1 ファイル（`file` は相対パス）の、`dev-knobs` の付け方の問題（行の文）。
/// 節を見て判断する: `[features]` の中では `dev-knobs` 自身の定義だけ（`default` と、ほかの feature からの有効化は、
/// `KNOB_FEATURE_USERS` のほかは断る）、依存の節では `KNOB_USERS` だけ（節の限りは `KNOB_USER_SECTION`）
fn knob_wiring_problems(text: &str, file: &str) -> Vec<String> {
    let allowed = KNOB_USERS.contains(&file);
    let section_limit = KNOB_USER_SECTION
        .iter()
        .find(|(f, _)| *f == file)
        .map(|(_, s)| *s);
    let mut problems = Vec::new();
    let mut section = "";
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            section = line;
            continue;
        }
        if line.starts_with('#') || !line.contains(FEATURE_NAME) {
            continue;
        }
        let key = line.split('=').next().unwrap_or("").trim();
        if section == FEATURES_SECTION {
            if key == "default" {
                problems.push(format!(
                    "既定の feature に `{FEATURE_NAME}` があります: {line}"
                ));
            } else if key != FEATURE_NAME && !KNOB_FEATURE_USERS.contains(&(file, key)) {
                problems.push(format!(
                    "別の feature が `{FEATURE_NAME}` を有効にしています（許すのは {} だけ）: {line}",
                    KNOB_FEATURE_USERS
                        .iter()
                        .map(|(f, k)| format!("{f} の {k}"))
                        .collect::<Vec<_>>()
                        .join("、")
                ));
            }
        } else if key.starts_with("default") {
            problems.push(format!(
                "既定の feature に `{FEATURE_NAME}` があります: {line}"
            ));
        } else if !allowed || section_limit.is_some_and(|limit| section != limit) {
            problems.push(format!(
                "依存に `{FEATURE_NAME}` を付けています（付けてよいのは {} だけ。engine は {} の中だけ）: {line}",
                KNOB_USERS.join("、"),
                KNOB_USER_SECTION.first().map_or("", |(_, s)| *s)
            ));
        }
    }
    problems
}

/// 調べる語（ソースに書く形）
fn source_words() -> Vec<String> {
    DEV_STRINGS
        .iter()
        // 語の一部が普通の文に出る（"ikari-tip: " の接頭辞）ものと、呼び出しの名前で調べるものは、別に扱う
        .filter(|w| !w.starts_with("OutputDebugString") && !w.ends_with(": "))
        .map(|w| format!("\"{w}\""))
        .chain(EXTRA_SOURCE_WORDS.iter().map(|w| (*w).to_owned()))
        .collect()
}

/// ソース 1 ファイルのうち、`dev-knobs` の外（かテストの外）にある開発用の語（行番号と語）
fn ungated_words(text: &str) -> Vec<(usize, String)> {
    let words = source_words();
    let lines: Vec<&str> = text.lines().collect();
    let mut found = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with(TEST_MODULE_MARK) {
            // この先はテスト（ファイルの末尾に置く流儀）
            break;
        }
        if trimmed.starts_with("//") {
            continue;
        }
        let Some(word) = words.iter().find(|w| line.contains(w.as_str())) else {
            continue;
        };
        if !is_gated(&lines, index) {
            found.push((index + 1, word.clone()));
        }
    }
    found
}

/// `lines[index]` が、`dev-knobs` の条件の直下か、その条件がついた最上位の `mod` の中にあるか
fn is_gated(lines: &[&str], index: usize) -> bool {
    let start = index.saturating_sub(GATE_LOOKBACK);
    // 空行までの、直前の数行（属性と宣言のかたまり）に条件があるか
    let block = lines[start..index]
        .iter()
        .rev()
        .take_while(|l| !l.trim().is_empty());
    if block.into_iter().any(|l| l.contains(FEATURE_NAME)) {
        return true;
    }
    // 直近の最上位（字下げなし）の宣言が `mod` で、その直前の行が条件
    let top = (0..=index).rev().find(|&i| {
        let l = lines[i];
        !l.is_empty() && !l.starts_with([' ', '\t', '}', '/', '#', ')'])
    });
    top.is_some_and(|i| {
        lines[i].trim_start().starts_with("mod ") && i > 0 && lines[i - 1].contains(FEATURE_NAME)
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn net_words_are_found_outside_tests_only() {
        let text = "// std::net の話\nlet a = ureq::get();\nuse std::net::TcpStream;\n#[cfg(test)]\nmod t { use std::net::TcpListener; }\n";
        assert_eq!(
            super::net_words_outside_tests(text),
            [(2, "ureq::"), (3, "std::net")]
        );
    }

    use super::*;

    #[test]
    fn fetch_place_words_are_found_outside_tests_only() {
        let text = "// LocalLow の話\nlet a = \"--out\";\nlet b = \"--out-handle\";\nlet c = FOLDERID_LocalAppDataLow;\n#[cfg(test)]\nmod t { const X: &str = \"--out\"; }\n";
        assert_eq!(
            words_outside_tests(text, FETCH_PLACE_WORDS),
            [(2, "\"--out\""), (4, "FOLDERID_LocalAppDataLow")]
        );
    }

    #[test]
    fn config_needs_crt_static_in_the_windows_section() {
        let ok = "[alias]\nx = \"y\"\n\n[target.x86_64-pc-windows-msvc]\nrustflags = [\"-C\", \"target-feature=+crt-static\"]\n";
        assert!(config_has_crt_static(ok));
        let wrong_section = "[alias]\nrustflags = [\"-C\", \"target-feature=+crt-static\"]\n";
        assert!(!config_has_crt_static(wrong_section));
        let commented = "[target.x86_64-pc-windows-msvc]\n# target-feature=+crt-static\n";
        assert!(!config_has_crt_static(commented));
    }

    #[test]
    fn only_windows_rustflags_lines_need_crt_static() {
        let text = "run: echo \"RUSTFLAGS=--remap-path-prefix=${HOME}=/c\" >> x\n\
                    \"RUSTFLAGS=--remap $($env:USERPROFILE)\\.cargo=/cargo\" | Out\n\
                    \"RUSTFLAGS=--remap $($env:USERPROFILE) -C target-feature=+crt-static\" | Out\n";
        let bad = workflow_rustflags_without_crt_static(text);
        assert_eq!(bad.len(), 1);
        assert!(bad[0].contains("USERPROFILE") && !bad[0].contains("crt-static"));
    }

    #[test]
    fn csproj_files_turn_startup_hooks_off() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        assert!(startup_hook_off(&root).is_ok());
    }

    #[test]
    fn knob_wiring() {
        let manifest = "[features]\ndev-knobs = [\"a/dev-knobs\"]\n[dependencies]\nikari-core = { workspace = true, features = [\"dev-knobs\"] }\n";
        assert!(knob_wiring_problems(manifest, "cli/Cargo.toml").is_empty());
        assert_eq!(
            knob_wiring_problems(manifest, "shell-ffi/Cargo.toml").len(),
            1
        );
        let default = "[features]\ndefault = [\"dev-knobs\"]\n";
        assert_eq!(knob_wiring_problems(default, "cli/Cargo.toml").len(), 1);
    }

    #[test]
    fn knob_wiring_checks_the_section_and_other_features() {
        // engine は開発用の依存の節だけ
        let in_normal =
            "[dependencies]\nikari-core = { workspace = true, features = [\"dev-knobs\"] }\n";
        assert_eq!(
            knob_wiring_problems(in_normal, "engine/Cargo.toml").len(),
            1
        );
        let in_dev =
            "[dev-dependencies]\nikari-core = { workspace = true, features = [\"dev-knobs\"] }\n";
        assert!(knob_wiring_problems(in_dev, "engine/Cargo.toml").is_empty());
        // 別の feature が dev-knobs を有効にする（わざと混ぜた写し）
        let mixed = "[features]\ndev-knobs = []\nfast = [\"ikari-core/dev-knobs\"]\n";
        assert_eq!(knob_wiring_problems(mixed, "stack/Cargo.toml").len(), 1);
        assert!(knob_wiring_problems(mixed, "eval/Cargo.toml").len() == 1);
        let replay = "[features]\nreplay-dev = [\"ikari-engine/dev-knobs\"]\n";
        assert!(knob_wiring_problems(replay, "eval/Cargo.toml").is_empty());
        assert_eq!(knob_wiring_problems(replay, "cli/Cargo.toml").len(), 1);
        // 依存の節の既定の feature
        let dep_default = "[dependencies]\ndefault = [\"dev-knobs\"]\n";
        assert_eq!(knob_wiring_problems(dep_default, "cli/Cargo.toml").len(), 1);
    }

    #[test]
    fn resolved_tree_with_knobs_is_found() {
        let tree = "ikari-engine v0.1.0 (/x) []\nikari-core v0.1.0 (/y) [dev-knobs]\nserde v1 [default,std]\nikari-core v0.1.0 (/y) [dev-knobs] (*)\n";
        assert_eq!(resolved_knob_crates(tree), ["ikari-core"]);
        assert!(resolved_knob_crates("serde v1 [default,std]\n").is_empty());
    }

    #[test]
    fn the_repository_has_no_knobs_in_product_trees() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        assert!(dev_knobs_resolved(&root).is_ok());
    }

    #[test]
    fn the_repository_manifests_pass_the_wiring_check() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        assert!(dev_knobs_wiring(&root).is_ok());
    }

    #[test]
    fn dev_strings_must_be_gated() {
        let text = "#[cfg(feature = \"dev-knobs\")]\nconst A: &str = \"IKARI_USER_DIR\";\n\nconst B: &str = \"IKARI_LM_GPU\";\n";
        let found = ungated_words(text);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, 4);
    }

    #[test]
    fn lm_spawn_calls_are_found_outside_tests_only() {
        let text = "// host_loader( の説明\nfn f() { let _ = host_loader(spec); }\n#[cfg(test)]\nmod t { fn g() { host_loader(s); } }\n";
        assert_eq!(spawn_calls_outside_tests(text), vec![2]);
    }

    #[test]
    fn module_gate_covers_the_whole_module() {
        let text = "#[cfg(feature = \"dev-knobs\")]\nmod on {\n    use x;\n\n    fn f() {\n        write(\"x\");\n        unsafe { OutputDebugStringW(&t) };\n    }\n}\n\nfn g() { OutputDebugStringW(&t); }\n";
        let found = ungated_words(text);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, 11);
    }

    const MAC_OK: &str = "pub(super) fn direct_spawn_allowed() -> bool {\n    cfg!(any(test, feature = \"dev-knobs\"))\n}\n\npub(super) fn spawn(\n    program: &Path,\n) -> io::Result<()> {\n    if !direct_spawn_allowed() {\n        return Err(e);\n    }\n";

    #[test]
    fn mac_direct_spawn_must_be_gated_to_tests_and_dev_knobs() {
        assert!(mac_direct_spawn_problems(MAC_OK).is_empty());
        let widened_gate = MAC_OK.replace(
            "\"dev-knobs\"))\n",
            "\"dev-knobs\")) || ALLOW_DIRECT_SPAWN\n",
        );
        assert_eq!(mac_direct_spawn_problems(&widened_gate).len(), 1);
        let ungated = MAC_OK.replace("    if !direct_spawn_allowed() {\n", "");
        assert_eq!(mac_direct_spawn_problems(&ungated).len(), 1);
        let widened = MAC_OK.replace("any(test, feature = \"dev-knobs\")", "any(test, unix)");
        assert_eq!(mac_direct_spawn_problems(&widened).len(), 1);
        assert_eq!(mac_direct_spawn_problems("").len(), 2);
    }

    #[test]
    fn the_repository_passes_the_mac_direct_spawn_check() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let text = read(&root, MAC_DIRECT_SPAWN_FILE).unwrap();
        assert!(mac_direct_spawn_problems(&text).is_empty());
    }

    #[test]
    fn comments_and_tests_are_skipped() {
        let text = "// \"IKARI_USER_DIR\" の説明\nfn f() {}\n#[cfg(test)]\nmod tests { const X: &str = \"IKARI_USER_DIR\"; }\n";
        assert!(ungated_words(text).is_empty());
    }
}
