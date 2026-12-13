//! 配る物の供給の検査（ADR 0069 §4.1、ADR 0066 §6.2 の層 1、ADR 0076 §9）。どちらもファイルと `cargo tree` を読むだけで、
//! 道具もネットワークも要らない。
//!   - 配る対象（Windows、macOS）の依存に、通信の手段（HTTP・TLS・ソケットの crate）が無いこと。
//!     通常版の例外は取得する部品 `ikari-data`（ADR 0076）の下だけ（`ONLY_UNDER_DATA`）。オフライン版（ADR 0080 §7.4）は
//!     例外なし（`ikari-data` も入らない）。
//!   - `.github/workflows` の Action が、すべてコミットの SHA で固定されていること

use std::collections::BTreeSet;
use std::path::Path;

use crate::data::run::{Failure, capture, cargo, git, log};

const WORKFLOW_DIR: &str = ".github/workflows";
const SHA_LEN: usize = 40;

/// 配る対象（`deny.toml` の `[graph] targets` と同じ）。`Cargo.lock` は対象の OS を区別せず、`native-tls` の Linux 向けの
/// 依存（`openssl` など）も載るので、対象ごとの `cargo tree --target` で見る（ADR 0076 §9）
const DIST_TARGETS: &[&str] = &["aarch64-apple-darwin", "x86_64-pc-windows-msvc"];

/// 取得する部品の crate。通信の手段は、この crate の下にしか置けない
const DATA_CRATE: &str = "ikari-data";

/// 製品に入れない crate（HTTP・TLS・ソケット・非同期の実行環境、根の証明書の埋め込み、暗号の実装）。
/// `deny.toml` の `bans.deny` と同じ一覧にする。
const NET_CRATES: &[&str] = &[
    "reqwest",
    "ureq",
    "hyper",
    "hyper-util",
    "h2",
    "isahc",
    "attohttpc",
    "surf",
    "curl",
    "curl-sys",
    "tiny_http",
    "rustls",
    "native-tls",
    "openssl",
    "openssl-sys",
    "schannel",
    "security-framework",
    "webpki-roots",
    "webpki-root-certs",
    "ring",
    "tokio",
    "mio",
    "socket2",
    "async-std",
    "smol",
    "tungstenite",
    "tokio-tungstenite",
    "quinn",
    "hickory-resolver",
    "trust-dns-resolver",
    "axum",
    "warp",
    "actix-web",
];
/// 上の一覧のうち、`ikari-data` の下（このワークスペースの crate で、これに依存するのが `ikari-data` だけ）なら許すもの。
/// OS の TLS への橋（ADR 0076 §9）。`deny.toml` の `wrappers` と同じ
const ONLY_UNDER_DATA: &[&str] = &["ureq", "native-tls", "schannel", "security-framework"];

/// `cargo tree --prefix none --format "{p}"` の出力にある crate の名前
fn tree_names(out: &str) -> BTreeSet<&str> {
    out.lines()
        .filter_map(|l| l.split_whitespace().next())
        .collect()
}

/// `cargo tree --prefix depth --invert …` の出力で、このワークスペースの crate（パス依存。`name v0.1.0 (/path)`）の名前。
/// 深さ 0（逆向きの起点の crate 自身）は数えない
fn member_dependents(inverted: &str) -> BTreeSet<String> {
    inverted
        .lines()
        .filter_map(|l| {
            let rest = l.trim_start_matches(|c: char| c.is_ascii_digit());
            let depth: &str = &l[..l.len() - rest.len()];
            if depth == "0" {
                return None;
            }
            let (name, source) = rest.split_once(' ')?;
            // `(*)`（重複の印）と `(proc-macro)` はパス依存ではない
            let is_path = source
                .split_once('(')
                .is_some_and(|(_, tail)| !tail.starts_with('*') && !tail.starts_with("proc-macro"));
            is_path.then(|| name.to_owned())
        })
        .collect()
}

/// 通常版の feature（ADR 0080 §7.1）。`online` を持つ crate をすべて並べる（`cargo test --workspace` などに渡す形）。
/// 通常版を作る手段（`macos/scripts/build.sh`、`release.yml`、`ci.yml`、`xtask check`）はこれと同じ物を付ける
pub const ONLINE_FEATURES: &str =
    "ikari-shell-core/online,ikari-shell-ffi/online,ikari-settings-core/online";

/// 調べる版（ADR 0080 §7.4 の「依存」の検査）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edition {
    /// 通常版（`ONLINE_FEATURES` を付ける）。通信の手段は `ikari-data` の下だけ
    Normal,
    /// オフライン版（feature なし、`ikari-data` を除く）。通信の手段も `ikari-data` も 1 つも無い
    Offline,
}

impl Edition {
    fn label(self) -> &'static str {
        match self {
            Edition::Normal => "通常版",
            Edition::Offline => "オフライン版",
        }
    }

    /// 版ごとの `cargo tree` の引数（どの crate を、どの feature で見るか）
    fn tree_args(self) -> &'static [&'static str] {
        match self {
            Edition::Normal => &["--features", ONLINE_FEATURES],
            Edition::Offline => &["--exclude", DATA_CRATE],
        }
    }
}

/// 版で、木に出た通信の手段の crate のうち、どこにも置けないものの文
fn misplaced(edition: Edition, target: &str, names: &BTreeSet<&str>) -> Vec<String> {
    let mut problems: Vec<String> = NET_CRATES
        .iter()
        .filter(|n| names.contains(*n))
        .filter(|n| edition == Edition::Offline || !ONLY_UNDER_DATA.contains(n))
        .map(|n| format!("{target}（{}）: {n}（どこにも置けない）", edition.label()))
        .collect();
    if edition == Edition::Offline && names.contains(DATA_CRATE) {
        problems.push(format!(
            "{target}（{}）: {DATA_CRATE} に依存している（オフライン版には入れない）",
            edition.label()
        ));
    }
    problems
}

/// 1 つの対象の依存の木を調べて、問題の文を返す
fn check_target(root: &Path, target: &str, edition: Edition) -> Result<Vec<String>, Failure> {
    let tree = |extra: &[&str]| {
        let mut cmd = cargo(root);
        cmd.args([
            "tree",
            "--locked",
            "--workspace",
            "-e",
            "normal,build",
            "--target",
            target,
        ]);
        cmd.args(edition.tree_args());
        cmd.args(extra);
        capture(&mut cmd).ok_or_else(|| {
            Failure::new(format!(
                "cargo tree（{target}、{}）に失敗しました",
                edition.label()
            ))
        })
    };
    let all = tree(&["--prefix", "none", "--format", "{p}"])?;
    let names = tree_names(&all);
    let mut problems = misplaced(edition, target, &names);
    if edition == Edition::Offline {
        return Ok(problems);
    }
    let present: Vec<&str> = NET_CRATES
        .iter()
        .copied()
        .filter(|n| names.contains(n))
        .collect();
    let allowed: Vec<&str> = present
        .iter()
        .copied()
        .filter(|n| ONLY_UNDER_DATA.contains(n))
        .collect();
    if !allowed.is_empty() {
        let mut args = vec!["--prefix", "depth"];
        for name in &allowed {
            args.push("-i");
            args.push(name);
        }
        let inverted = tree(&args)?;
        for member in member_dependents(&inverted) {
            if member != DATA_CRATE {
                problems.push(format!(
                    "{target}（{}）: {member} が通信の手段（{}）に依存している（{DATA_CRATE} の下にだけ置ける）",
                    edition.label(),
                    allowed.join(", ")
                ));
            }
        }
    }
    Ok(problems)
}

/// 配る対象の依存に、通信の手段の crate が置ける場所の外に無いこと（ADR 0066 §6.2 の L1、ADR 0076 §9、ADR 0080 §7.4）。
/// 通常版は `ikari-data` の下だけ。オフライン版は、通信の手段の crate も `ikari-data` も 1 つも無い
pub fn net_crates(root: &Path, edition: Edition) -> Result<(), Failure> {
    log(&match edition {
        Edition::Normal => "依存の通信の手段の crate が ikari-data の下だけにあること（通常版。cargo tree。ADR 0066 §6.2、0076 §9）".to_owned(),
        Edition::Offline => format!(
            "依存に通信の手段の crate と {DATA_CRATE} が無いこと（オフライン版。cargo tree。ADR 0080 §7.4）"
        ),
    });
    let mut problems = Vec::new();
    for target in DIST_TARGETS {
        problems.extend(check_target(root, target, edition)?);
    }
    if problems.is_empty() {
        return Ok(());
    }
    Err(Failure::new(format!(
        "通信の手段の crate が許した場所の外にあります:\n  {}",
        problems.join("\n  ")
    )))
}

/// workflow の 1 行が `uses:` なら、その参照（`owner/repo@ref`）を返す。コメントと `with:` の中は見ない。
fn uses_reference(line: &str) -> Option<&str> {
    let trimmed = line.trim_start();
    let body = trimmed.strip_prefix("- ").unwrap_or(trimmed);
    let value = body.strip_prefix("uses:")?.trim();
    // 行末のコメントを外す。引用符も外す
    let value = value.split(" #").next().unwrap_or(value).trim();
    Some(value.trim_matches(|c| c == '"' || c == '\''))
}

/// 参照が、コミットの SHA で固定されているか。リポジトリの中の Action（`./`）は対象外。
fn is_pinned(reference: &str) -> bool {
    if reference.starts_with("./") {
        return true;
    }
    match reference.split_once('@') {
        Some((_, rev)) => rev.len() == SHA_LEN && rev.bytes().all(|b| b.is_ascii_hexdigit()),
        None => false,
    }
}

fn unpinned_in(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(uses_reference)
        .filter(|r| !is_pinned(r))
        .map(str::to_string)
        .collect()
}

/// workflow の Action が、すべてコミットの SHA で固定されていること（ADR 0069 §4.1）
pub fn actions_pinned(root: &Path) -> Result<(), Failure> {
    log("workflow の Action が SHA で固定されていること（ADR 0069 §4.1）");
    let dir = root.join(WORKFLOW_DIR);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Ok(());
    };
    let mut bad = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let is_yaml = path.extension().is_some_and(|e| e == "yml" || e == "yaml");
        if !is_yaml {
            continue;
        }
        let text = std::fs::read_to_string(&path)
            .map_err(|e| Failure::new(format!("{} を読めません: {e}", path.display())))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        bad.extend(
            unpinned_in(&text)
                .into_iter()
                .map(|r| format!("{name}: {r}")),
        );
    }
    if bad.is_empty() {
        return Ok(());
    }
    bad.sort();
    Err(Failure::new(format!(
        "SHA で固定されていない Action があります（40 桁のコミットの SHA にする）:\n  {}",
        bad.join("\n  ")
    )))
}

/// csproj の本文が NuGet のロックの設定を持つか。足りない設定の説明を返す。
fn csproj_lock_problems(text: &str, has_lock_file: bool) -> Vec<String> {
    let squeezed: String = text.split_whitespace().collect();
    let mut out = Vec::new();
    if !squeezed.contains("<RestorePackagesWithLockFile>true</RestorePackagesWithLockFile>") {
        out.push("RestorePackagesWithLockFile が true でない".to_string());
    }
    if !squeezed.contains("<RestoreLockedMode") || !squeezed.contains(">true</RestoreLockedMode>") {
        out.push("RestoreLockedMode（CI=true で true）が無い".to_string());
    }
    if !has_lock_file {
        out.push("隣に packages.lock.json が無い".to_string());
    }
    out
}

/// 追跡されている全 .csproj が NuGet のロックを固定していること（ADR 0069 §4.1）
pub fn nuget_locked(root: &Path) -> Result<(), Failure> {
    log("全 csproj が NuGet のロックを固定していること（ADR 0069 §4.1）");
    let listed = capture(git(root).args(["ls-files", "*.csproj"]))
        .ok_or_else(|| Failure::new("git ls-files に失敗しました"))?;
    let mut bad = Vec::new();
    for rel in listed.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let path = root.join(rel);
        let text = std::fs::read_to_string(&path)
            .map_err(|e| Failure::new(format!("{rel} を読めません: {e}")))?;
        let has_lock = path.with_file_name("packages.lock.json").is_file();
        for p in csproj_lock_problems(&text, has_lock) {
            bad.push(format!("{rel}: {p}"));
        }
    }
    if bad.is_empty() {
        return Ok(());
    }
    Err(Failure::new(format!(
        "NuGet のロックが固定されていない csproj があります（candidate-ui の書き方に合わせ、Windows で dotnet restore を流して packages.lock.json を作る）:\n  {}",
        bad.join("\n  ")
    )))
}

const RELEASE_WORKFLOW: &str = ".github/workflows/release.yml";
const MACOS_BUILD_SCRIPT: &str = "macos/scripts/build.sh";

/// `cargo build|rustc|run|install|deny` の呼び出しに `--locked` が付いているか（コメントと `cargo --version` は除く）。
/// 複数行に折られた呼び出しは、末尾 `\` の次の行もつなげて見る
fn unlocked_cargo_lines(text: &str) -> Vec<String> {
    const SUBCMDS: &[&str] = &["build", "rustc", "run", "install", "deny"];
    let raw_lines: Vec<&str> = text.lines().collect();
    let mut joined = Vec::new();
    let mut i = 0;
    while i < raw_lines.len() {
        let trimmed = raw_lines[i].trim();
        if trimmed.starts_with('#')
            || trimmed.starts_with("- name:")
            || trimmed.starts_with("name:")
        {
            i += 1;
            continue;
        }
        let mut combined = trimmed.to_string();
        while combined.ends_with('\\') && i + 1 < raw_lines.len() {
            combined.pop();
            i += 1;
            combined.push(' ');
            combined.push_str(raw_lines[i].trim());
        }
        joined.push(combined);
        i += 1;
    }
    joined
        .into_iter()
        .filter(|line| {
            let Some(pos) = line.find("cargo ") else {
                return false;
            };
            // 直前が単語の文字（例: `mycargo `）ではない
            if pos > 0 && line.as_bytes()[pos - 1].is_ascii_alphanumeric() {
                return false;
            }
            let after = line[pos + "cargo ".len()..].trim_start();
            let sub = after.split_whitespace().next().unwrap_or("");
            SUBCMDS.contains(&sub) && !after.split_whitespace().any(|tok| tok == "--locked")
        })
        .collect()
}

fn release_problems(workflow: &str, build_sh: &str) -> Vec<String> {
    let mut problems = Vec::new();
    for cache_mark in ["Swatinem/rust-cache", "actions/cache"] {
        if workflow.contains(cache_mark) {
            problems.push(format!(
                "{RELEASE_WORKFLOW}: リリースのビルドはキャッシュを読まない（{cache_mark}。ADR 0069 §4.1）"
            ));
        }
    }
    for (file, text) in [(RELEASE_WORKFLOW, workflow), (MACOS_BUILD_SCRIPT, build_sh)] {
        for line in unlocked_cargo_lines(text) {
            problems.push(format!(
                "{file}: cargo の呼び出しに `--locked` がありません（ADR 0069 §4.1）: {line}"
            ));
        }
    }
    for (needle, why) in [
        (
            "scan-product --stage $env:STAGE_DIR --edition $env:EDITION",
            "Windows の stage 検査に `--edition` を渡す（ADR 0080 §7.4）",
        ),
        (
            "scan-product --macos-app \"$mnt/ikari.app\" --edition \"$EDITION\"",
            "macOS の束の検査に `--edition` を渡す（ADR 0080 §7.4）",
        ),
        (
            "\"/DEdition=$env:EDITION\"",
            "ISCC に `/DEdition` を渡す（ADR 0080 §7.3）",
        ),
        (
            "release-windows-normal",
            "provenance に Windows 通常版の取り込みが要る（ADR 0080 §9）",
        ),
        (
            "release-windows-offline",
            "provenance に Windows オフライン版の取り込みが要る（ADR 0080 §9）",
        ),
        (
            "windows-x64-setup-offline.exe",
            "期待成果物の一覧に Windows オフライン版が要る（ADR 0080 §9）",
        ),
    ] {
        if !workflow.contains(needle) {
            problems.push(format!("{RELEASE_WORKFLOW}: {why}（`{needle}` がない）"));
        }
    }
    problems
}

/// リリースのビルド（`release.yml` と `macos/scripts/build.sh`）がキャッシュを読まず、`--locked` と版別の検査を通していること
pub fn release_supply(root: &Path) -> Result<(), Failure> {
    log("リリースのビルドの供給網と版の検査（release.yml、build.sh。ADR 0069 §4.1、0080 §7.4）");
    let workflow = std::fs::read_to_string(root.join(RELEASE_WORKFLOW))
        .map_err(|e| Failure::new(format!("{RELEASE_WORKFLOW} を読めません: {e}")))?;
    let build_sh = std::fs::read_to_string(root.join(MACOS_BUILD_SCRIPT))
        .map_err(|e| Failure::new(format!("{MACOS_BUILD_SCRIPT} を読めません: {e}")))?;
    let problems = release_problems(&workflow, &build_sh);
    if problems.is_empty() {
        Ok(())
    } else {
        Err(Failure::new(problems.join("\n")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tree_names_take_the_first_word_of_each_line() {
        let out = "ikari-data v0.1.0 (/x/fetch)\nureq v3.5.2\nnative-tls v0.2.18\n";
        assert_eq!(
            tree_names(out).into_iter().collect::<Vec<_>>(),
            ["ikari-data", "native-tls", "ureq"]
        );
    }

    #[test]
    fn only_workspace_members_count_as_dependents() {
        let inverted = "0ureq v3.5.2\n1ikari-data v0.1.0 (/x/fetch)\n2other v0.1.0 (/x/o)\n1http v1.0.0\n1dup v1.0.0 (*)\n1macro v1.0.0 (proc-macro) (/x/m)\n";
        let members: Vec<String> = member_dependents(inverted).into_iter().collect();
        assert_eq!(members, ["ikari-data", "other"]);
    }

    #[test]
    fn the_starting_crate_itself_is_not_a_dependent() {
        // 起点がパス依存でも（深さ 0）、依存元には数えない
        assert!(member_dependents("0ikari-data v0.1.0 (/x/fetch)\n").is_empty());
    }

    #[test]
    fn allowed_set_is_inside_the_banned_list() {
        for name in ONLY_UNDER_DATA {
            assert!(NET_CRATES.contains(name), "{name}");
        }
        for name in [
            "ring",
            "webpki-roots",
            "webpki-root-certs",
            "rustls",
            "openssl",
            "openssl-sys",
        ] {
            assert!(
                NET_CRATES.contains(&name) && !ONLY_UNDER_DATA.contains(&name),
                "{name}"
            );
        }
    }

    #[test]
    fn offline_allows_no_network_crate_and_not_the_data_crate() {
        let names: BTreeSet<&str> = ["ikari-shell-core", "ureq", "ring", DATA_CRATE].into();
        let normal = misplaced(Edition::Normal, "t", &names);
        assert_eq!(normal, ["t（通常版）: ring（どこにも置けない）"]);
        let offline = misplaced(Edition::Offline, "t", &names);
        assert_eq!(
            offline,
            [
                "t（オフライン版）: ureq（どこにも置けない）",
                "t（オフライン版）: ring（どこにも置けない）",
                "t（オフライン版）: ikari-data に依存している（オフライン版には入れない）",
            ]
        );
        let clean: BTreeSet<&str> = ["ikari-shell-core", "prost"].into();
        assert!(misplaced(Edition::Offline, "t", &clean).is_empty());
    }

    /// `online` を宣言した crate は、すべて `ONLINE_FEATURES` に並ぶ（付け忘れの crate を作らない）。逆も同じ
    #[test]
    fn online_features_list_every_crate_that_declares_online() {
        let root = crate::data::run::repo_root();
        let mut cmd = cargo(&root);
        cmd.args(["metadata", "--no-deps", "--format-version", "1"]);
        let out = capture(&mut cmd).expect("cargo metadata");
        let meta: serde_json::Value = serde_json::from_str(&out).expect("json");
        let mut declared: Vec<String> = meta["packages"]
            .as_array()
            .expect("packages")
            .iter()
            .filter(|p| p["features"].get("online").is_some())
            .map(|p| format!("{}/online", p["name"].as_str().expect("name")))
            .collect();
        declared.sort();
        let mut listed: Vec<&str> = ONLINE_FEATURES.split(',').collect();
        listed.sort();
        assert_eq!(declared, listed);
    }

    /// 本物のワークスペースで、両方の版が通る（`cargo tree` が使える環境）
    #[test]
    fn the_real_workspace_passes() {
        let root = crate::data::run::repo_root();
        for edition in [Edition::Normal, Edition::Offline] {
            net_crates(&root, edition).unwrap_or_else(|e| panic!("{}", e.message));
        }
    }

    #[test]
    fn pinned_and_unpinned_actions() {
        let sha = "3d3c42e5aac5ba805825da76410c181273ba90b1";
        let text = format!(
            "steps:\n  - uses: actions/checkout@{sha}\n  # uses: a/b@v1\n  - uses: x/y@{sha} # v2\n  - uses: ./local\n  - uses: a/b@v4\n  - uses: c/d@main\n  - uses: e/f\n    with:\n      name: uses: not-an-action\n"
        );
        assert_eq!(unpinned_in(&text), ["a/b@v4", "c/d@main", "e/f"]);
    }

    #[test]
    fn csproj_lock_cases() {
        let ok = "<RestorePackagesWithLockFile>true</RestorePackagesWithLockFile>\n<RestoreLockedMode Condition=\"'$(CI)' == 'true'\">true</RestoreLockedMode>";
        assert!(csproj_lock_problems(ok, true).is_empty());
        assert_eq!(csproj_lock_problems("<Project/>", true).len(), 2);
        assert_eq!(csproj_lock_problems(ok, false).len(), 1);
    }

    #[test]
    fn short_sha_is_not_pinned() {
        assert!(!is_pinned("a/b@3d3c42e"));
        assert!(!is_pinned("a/b@zzzc42e5aac5ba805825da76410c181273ba90b1"));
    }

    #[test]
    fn the_real_release_passes_supply_checks() {
        let root = crate::data::run::repo_root();
        release_supply(&root).unwrap_or_else(|e| panic!("{}", e.message));
    }

    #[test]
    fn unlocked_cargo_and_cache_in_release_are_caught() {
        let root = crate::data::run::repo_root();
        let workflow = std::fs::read_to_string(root.join(RELEASE_WORKFLOW)).unwrap();
        let build_sh = std::fs::read_to_string(root.join(MACOS_BUILD_SCRIPT)).unwrap();
        assert!(release_problems(&workflow, &build_sh).is_empty());

        let with_cache = format!("{workflow}\n- uses: Swatinem/rust-cache@deadbeef\n");
        assert!(
            release_problems(&with_cache, &build_sh)
                .iter()
                .any(|p| p.contains("キャッシュ"))
        );

        let unlocked_build_sh =
            build_sh.replacen("cargo build --release --locked", "cargo build --release", 1);
        assert_ne!(unlocked_build_sh, build_sh);
        assert!(
            release_problems(&workflow, &unlocked_build_sh)
                .iter()
                .any(|p| p.contains("--locked"))
        );

        let no_stage_edition = workflow.replacen(" --edition $env:EDITION", "", 1);
        assert!(
            release_problems(&no_stage_edition, &build_sh)
                .iter()
                .any(|p| p.contains("--edition"))
        );
    }
}
