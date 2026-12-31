//! `cargo xtask check`（ADR 0043 §2-3・段 X1。レーン L-D）。`scripts/check.sh` の移し先。
//! 記録の書式（`ikari-check/<SHA>` に `CHECK_EXIT=`・`SCOPE=` の 2 行、最後に `CHECK_EXIT=<コード>` を出す）を保つ
//! （`.claude/hooks/guard-pr-merge.sh` が読む。`scripts/check-record.sh` と同じ置き場所と挙動）。

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use crate::XtaskError;
use crate::data::consts::LibConsts;
use crate::data::mozc;
use crate::data::run::{
    Failure, capture, cargo, log, repo_root, run as exec, succeeds_quietly, warn,
};

mod docs;
mod frameworks;
mod installer;
mod notices;
mod product;
mod public_clone;
mod record;
mod supply;

const SWIFT_TEST_TIMEOUT_ENV: &str = "IKARI_SWIFT_TEST_TIMEOUT";
/// 暫定値（計測なし。通常は数分）。swift test が終わらずに固まることがあったため（check.sh から引き継ぐ）
const SWIFT_TEST_TIMEOUT_SECS: u64 = 900;
const SWIFT_POLL: Duration = Duration::from_millis(500);
/// Windows 向けの型・借用の検査の対象（ADR 0040 §2.6）
const WINDOWS_TARGET: &str = "x86_64-pc-windows-msvc";
/// Windows ターゲットの check から外す crate。C/C++ をビルドする feature（LM）は付けないので、今は外すものがない。
/// 増やすときは理由を書き、出力にも出る（W0-c の実測: LM なしの workspace 全体が Mac から通る）
const WINDOWS_CHECK_EXCLUDES: &[&str] = &[];
const EDGE_MODEL_FILE: &str = "kanakanji-edge-33m-Q8_0.gguf";

/// fmt、clippy、cargo test、swift test（macOS のみ）、文書とスクリプトの検査。結果を記録する（コミット前に流す門）
#[derive(Debug, clap::Args)]
pub struct Args {
    /// ikari-lm / ikari-engine / ikari-stack を feature つきで clippy と test（cmake が要る）
    #[arg(long)]
    lm: bool,
    /// 実データの #[ignore] テスト（辞書とモデルを使う。--lm を含む）
    #[arg(long)]
    real: bool,
    /// 性能の #[ignore] テスト（release）
    #[arg(long)]
    perf: bool,
    /// cargo xtask eval snapshot --compare <基準>（振る舞いが変わっていないことの確認）
    #[arg(long, value_name = "基準のディレクトリ")]
    eval: Option<PathBuf>,
    /// 文書とスクリプトの検査だけ（数秒。記録しない）
    #[arg(long)]
    docs_only: bool,
    /// swift test を飛ばす（macOS 以外では常に飛ばす）
    #[arg(long)]
    no_swift: bool,
    /// Rust 側（文書の検査、ライセンス、fmt、clippy、cargo test）だけ流す。CI の ubuntu の job 用（記録しない）
    #[arg(long, conflicts_with_all = ["swift_only", "docs_only"])]
    rust_only: bool,
    /// XCFramework の鮮度の検査と swift test だけ流す。CI の macOS の job 用（macOS のみ。記録しない）
    #[arg(long, conflicts_with_all = ["rust_only", "docs_only", "no_swift"])]
    swift_only: bool,
}

struct Plan {
    lm: bool,
    real: bool,
    perf: bool,
    eval: Option<PathBuf>,
    docs_only: bool,
    swift: bool,
    rust_only: bool,
    swift_only: bool,
}

pub fn run(args: Args) -> Result<(), XtaskError> {
    let root = repo_root();
    let swift = !args.no_swift && cfg!(target_os = "macos");
    if !args.no_swift && !swift {
        warn("macOS ではないので swift test を飛ばします（SCOPE=no-swift）");
    }
    if args.swift_only && !swift {
        eprintln!("error: --swift-only は macOS でだけ使えます");
        std::process::exit(2);
    }
    let plan = Plan {
        lm: args.lm || args.real,
        real: args.real,
        perf: args.perf,
        eval: args.eval,
        docs_only: args.docs_only,
        swift: swift && !args.rust_only,
        rust_only: args.rust_only,
        swift_only: args.swift_only,
    };
    let result = steps(&root, &plan);
    let code = match &result {
        Ok(()) => 0,
        Err(failure) => {
            eprintln!("error: {}", failure.message);
            failure.code
        }
    };
    // --docs-only、--rust-only、--swift-only は一部の検査しか流さないので記録しない（フルの記録と取り違えさせない）
    if !plan.docs_only && !plan.rust_only && !plan.swift_only {
        let scope = if plan.swift { "full" } else { "no-swift" };
        record::write(&root, code, scope);
    }
    println!("CHECK_EXIT={code}");
    if code == 0 {
        Ok(())
    } else {
        std::process::exit(code)
    }
}

/// ikari-data の entitlement の検査のテスト（#489）
const ENTITLEMENTS_TEST: &str = "macos/scripts/test-data-entitlements.sh";
/// 同梱のデータの封印の検査と build.sh の引数のテスト（#583。codesign が無い OS では飛ばす）
const PACKAGE_TEST: &str = "macos/scripts/test-package.sh";

fn steps(root: &Path, plan: &Plan) -> Result<(), Failure> {
    if plan.swift_only {
        // 古い XCFramework のまま swift test が通ったり落ちたりしないよう、先に鮮度を確かめる（#148）
        frameworks::verify(root)?;
        swift_test(root)?;
        // ikari-data の entitlement の検査（plutil だけで足りる。署名は要らない）。rust の job（Ubuntu）は plutil が無く飛ばすので、macOS の job で流す（#266）
        docs::run_script(root, ENTITLEMENTS_TEST)?;
        docs::run_script(root, PACKAGE_TEST)?;
        log("完了（--swift-only）");
        return Ok(());
    }
    let consts = LibConsts::load(root).map_err(|e| Failure::new(e.to_string()))?;
    docs::links(root)?;
    docs::model_name(root, &consts)?;
    docs::identity(root)?;
    docs::leaks(root)?;
    docs::adr_status(root)?;
    notices::cpp_parts(root)?;
    notices::dist_dictionary(root, &consts)?;
    supply::net_crates(root, supply::Edition::Normal)?;
    supply::net_crates(root, supply::Edition::Offline)?;
    supply::actions_pinned(root)?;
    supply::nuget_locked(root)?;
    public_clone::run(root)?;
    product::crt_static(root)?;
    product::dev_knobs_wiring(root)?;
    product::dev_knobs_resolved(root)?;
    product::startup_hook_off(root)?;
    product::dev_strings_gated(root)?;
    product::lm_spawn_single(root)?;
    product::mac_direct_spawn_closed(root)?;
    product::net_call_single(root)?;
    product::fetch_child_has_no_place(root)?;
    installer::lint(root)?;
    docs::shell_syntax(root)?;
    docs::powershell_syntax(root)?;
    for script in [
        "scripts/test-diag-report.sh",
        "scripts/test-hooks.sh",
        "scripts/test-clean.sh",
        "scripts/test-ci-wait.sh",
        // ANE のタイムアウトを数える道具の数え方（固定のログ。log は呼ばない）
        "scripts/test-ane-timeouts.sh",
        // ikari-data の entitlement の検査が外れ方を落とすか（#489。plutil が無い OS では飛ばす）
        ENTITLEMENTS_TEST,
        PACKAGE_TEST,
    ] {
        docs::run_script(root, script)?;
    }
    if plan.docs_only {
        log("完了（--docs-only）");
        return Ok(());
    }

    audit(root)?;
    rust_licenses(root)?;
    rust_base(root)?;
    if plan.lm {
        rust_lm(root)?;
    }
    if plan.swift {
        // 古い XCFramework のまま swift test が通ったり落ちたりしないよう、先に鮮度を確かめる（#148）
        frameworks::verify(root)?;
        swift_test(root)?;
    }
    if plan.real {
        real(root, &consts)?;
    }
    if plan.perf {
        perf(root)?;
    }
    if let Some(base) = &plan.eval {
        log(&format!("eval の比較: {}", base.display()));
        // 自分自身（cargo xtask eval snapshot）を呼ぶ。シェルを挟まない
        let exe = std::env::current_exe()
            .map_err(|e| Failure::new(format!("xtask の実行ファイルの場所を取れません: {e}")))?;
        let mut command = Command::new(exe);
        command
            .current_dir(root)
            .args(["eval", "snapshot", "--compare"])
            .arg(base);
        exec(&mut command)?;
    }
    log("完了");
    Ok(())
}

fn audit(root: &Path) -> Result<(), Failure> {
    log("依存パッケージの脆弱性（cargo audit。RustSec のデータベースで Cargo.lock を調べる）");
    if !succeeds_quietly(cargo(root).args(["audit", "--version"])) {
        warn("cargo-audit がありません。検査を飛ばします（cargo install cargo-audit --locked）");
        return Ok(());
    }
    exec(cargo(root).args(["audit", "-q"])).map_err(|_| {
        Failure::new(
            "cargo audit が脆弱性を見つけたか、データベースの取得に失敗しました（cargo audit で確かめてください）",
        )
    })
}

/// 配るバイナリの Rust 依存のライセンス一覧が最新か（cargo-about。issue #242。数秒）
fn rust_licenses(root: &Path) -> Result<(), Failure> {
    log("Rust 依存のライセンス一覧が最新か（cargo xtask licenses --check）");
    if !crate::licenses::available() {
        warn(
            "cargo-about がありません。検査を飛ばします（cargo install cargo-about --locked --features cli）",
        );
        return Ok(());
    }
    let exe = std::env::current_exe()
        .map_err(|e| Failure::new(format!("xtask の実行ファイルの場所を取れません: {e}")))?;
    exec(
        Command::new(exe)
            .current_dir(root)
            .args(["licenses", "--check"]),
    )
}

fn rust_base(root: &Path) -> Result<(), Failure> {
    log("cargo fmt --check");
    exec(cargo(root).args(["fmt", "--all", "--", "--check"]))?;
    // 通常版（取得の核を持つ。ADR 0080 §7.1）で流す。オフライン版は `offline_edition` が別に見る
    log("cargo clippy --workspace --all-targets -D warnings（通常版: online）");
    exec(cargo(root).args([
        "clippy",
        "--workspace",
        "--all-targets",
        "--features",
        supply::ONLINE_FEATURES,
        "--",
        "-D",
        "warnings",
    ]))?;
    log("cargo test --workspace（通常版: online）");
    exec(cargo(root).args(["test", "--workspace", "--features", supply::ONLINE_FEATURES]))?;
    offline_edition(root)?;
    product_build(root)?;
    dict_builder_plain(root)?;
    windows_check(root)
}

/// `online` を持つ crate（`supply::ONLINE_FEATURES` の `crate/online` の crate の側）
fn edition_crates() -> impl Iterator<Item = &'static str> {
    supply::ONLINE_FEATURES
        .split(',')
        .filter_map(|f| f.split_once('/').map(|(krate, _)| krate))
}

/// オフライン版（`online` なし。ADR 0080 §7.1）でも、版で分けた crate が警告なしに通り、テストが通ること。
/// Windows 向けの clippy も流す（`windows/settings` の Windows だけの部分が `online` で消えるため）
fn offline_edition(root: &Path) -> Result<(), Failure> {
    log("オフライン版（online なし）の cargo clippy と cargo test");
    let mut clippy = cargo(root);
    clippy.args(["clippy", "--all-targets"]);
    for krate in edition_crates() {
        clippy.args(["-p", krate]);
    }
    clippy.args(["--", "-D", "warnings"]);
    exec(&mut clippy)?;
    let mut test = cargo(root);
    test.arg("test");
    for krate in edition_crates() {
        test.args(["-p", krate]);
    }
    exec(&mut test)?;
    if cfg!(windows) || !target_installed(WINDOWS_TARGET) {
        return Ok(());
    }
    log(&format!(
        "オフライン版（online なし）の cargo clippy --target {WINDOWS_TARGET}"
    ));
    let mut clippy = cargo(root);
    clippy.args(["clippy", "--all-targets", "--target", WINDOWS_TARGET]);
    for krate in edition_crates() {
        clippy.args(["-p", krate]);
    }
    clippy.args(["--", "-D", "warnings"]);
    exec(&mut clippy)
}

/// 製品のビルドで開発用の口に頼る crate（`dev-knobs` を付けない）。`--workspace` は feature が統合されて
/// 開発用の口が有効になるので、`-p` で単独に調べる（ADR 0067 §6）
const PRODUCT_CRATES: &[&str] = &["ikari-core", "ikari-lm", "ikari-pipe", "ikari-tip"];
/// 製品のビルドを Windows 向けに型検査する crate
const PRODUCT_WINDOWS_CRATES: &[&str] = &[
    "ikari-pipe",
    "ikari-tip",
    "ikari-engine-host",
    "ikari-setup-helper",
];

/// `dev-knobs` を付けない（製品の）ビルドで、テストと Windows 向けの clippy が通ること
fn product_build(root: &Path) -> Result<(), Failure> {
    log("製品のビルド（dev-knobs なし）のテスト");
    let mut test = cargo(root);
    test.arg("test");
    for krate in PRODUCT_CRATES {
        test.args(["-p", krate]);
    }
    exec(&mut test)?;
    if cfg!(windows) || !target_installed(WINDOWS_TARGET) {
        return Ok(());
    }
    log(&format!(
        "製品のビルド（dev-knobs なし）の cargo clippy --target {WINDOWS_TARGET}"
    ));
    let mut clippy = cargo(root);
    clippy.args(["clippy", "--target", WINDOWS_TARGET]);
    for krate in PRODUCT_WINDOWS_CRATES {
        clippy.args(["-p", krate]);
    }
    clippy.args(["--", "-D", "warnings"]);
    exec(&mut clippy)
}

/// dict-builder を `dev-knobs` なしで clippy と test する（ADR 0087 §8 の 4）。`--workspace` では eval の dev-dependency が
/// dict-builder の `dev-knobs`（総額の書き戻しの口）を有効にするので、製品の辞書を作る形（feature なし）が検査から漏れる。
/// `-p` で単独に調べる
fn dict_builder_plain(root: &Path) -> Result<(), Failure> {
    log("dict-builder（dev-knobs なし）の cargo clippy と cargo test（製品の辞書を作る形）");
    exec(cargo(root).args([
        "clippy",
        "-p",
        "ikari-dict-builder",
        "--all-targets",
        "--",
        "-D",
        "warnings",
    ]))?;
    exec(cargo(root).args(["test", "-p", "ikari-dict-builder"]))
}

/// `rustup target add` したか（標準ライブラリの置き場所があるか）
fn target_installed(target: &str) -> bool {
    capture(Command::new("rustc").args(["--print", "target-libdir", "--target", target]))
        .is_some_and(|dir| Path::new(dir.trim()).is_dir())
}

/// Windows（msvc）向けに、テストも含めて型と借用を検査する（LM なし。リンクと実行はしない。ADR 0040 §2.6）。
/// Windows 自体では cargo test が同じ範囲を見るので飛ばす。
fn windows_check(root: &Path) -> Result<(), Failure> {
    if cfg!(windows) {
        return Ok(());
    }
    log(&format!(
        "cargo check --workspace --tests --target {WINDOWS_TARGET}（LM なし）"
    ));
    if !target_installed(WINDOWS_TARGET) {
        return Err(Failure::new(format!(
            "ターゲットがありません。rustup target add {WINDOWS_TARGET} を実行してください"
        )));
    }
    let mut command = cargo(root);
    command.args([
        "check",
        "--workspace",
        "--tests",
        "--target",
        WINDOWS_TARGET,
        "--features",
        supply::ONLINE_FEATURES,
    ]);
    for krate in WINDOWS_CHECK_EXCLUDES {
        command.args(["--exclude", krate]);
    }
    if !WINDOWS_CHECK_EXCLUDES.is_empty() {
        warn(&format!(
            "Windows の check から外した crate: {}",
            WINDOWS_CHECK_EXCLUDES.join(", ")
        ));
    }
    exec(&mut command)
}

/// SentencePiece の C++ のソースの場所（`ikari-reranker-spm` の build.rs と同じ）
const SPM_SRC_ENV: &str = "IKARI_SPM_SRC";
const SPM_SRC_UNDER_HOME: &str = "Library/Caches/ikari-ime-build/spm-0.2.3/src";

fn rust_lm(root: &Path) -> Result<(), Failure> {
    log("LM つきの clippy と test（llama.cpp をビルドする。cmake が要る）");
    if !succeeds_quietly(Command::new("cmake").arg("--version")) {
        return Err(Failure::new("cmake がありません（brew install cmake）"));
    }
    let clippy = [
        ("ikari-lm", "metal"),
        ("ikari-stack", "lm-metal"),
        ("ikari-engine", "lm-metal"),
        ("ikari-eval", "lm-metal"),
    ];
    for (package, feature) in clippy {
        exec(cargo(root).args([
            "clippy",
            "-p",
            package,
            "--features",
            feature,
            "--all-targets",
            "--",
            "-D",
            "warnings",
        ]))?;
    }
    for (package, feature) in &clippy[..3] {
        exec(cargo(root).args(["test", "-p", package, "--features", feature]))?;
    }
    rust_reranker(root)
}

/// 製品の LM の子（ikari-reranker。Core ML。ADR 0089）の clippy と test。SentencePiece の C++ のソースが要る
/// （`reranker-spm/fetch.sh` で取る。ビルド中は通信しない）。実物のモデルの試験は環境変数があるときだけ走る
fn rust_reranker(root: &Path) -> Result<(), Failure> {
    log("ikari-reranker つきの clippy と test（SentencePiece の C++ をビルドする）");
    let src = std::env::var_os(SPM_SRC_ENV)
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|home| PathBuf::from(home).join(SPM_SRC_UNDER_HOME))
        });
    if !src.as_deref().is_some_and(Path::is_dir) {
        return Err(Failure::new(
            "SentencePiece のソースがありません（reranker-spm/fetch.sh で取る。場所は IKARI_SPM_SRC）",
        ));
    }
    exec(cargo(root).args([
        "clippy",
        "-p",
        "ikari-lm",
        "-p",
        "ikari-reranker",
        "--features",
        "ikari-lm/reranker",
        "--all-targets",
        "--",
        "-D",
        "warnings",
    ]))?;
    exec(cargo(root).args([
        "test",
        "-p",
        "ikari-lm",
        "-p",
        "ikari-reranker",
        "--features",
        "ikari-lm/reranker",
    ]))
}

fn swift_timeout() -> u64 {
    std::env::var(SWIFT_TEST_TIMEOUT_ENV)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(SWIFT_TEST_TIMEOUT_SECS)
}

/// 子プロセスの木を止める（swift test は子を作る）。
fn kill_tree(pid: u32) {
    if let Some(children) = capture(Command::new("pgrep").args(["-P", &pid.to_string()])) {
        for child in children.split_whitespace().filter_map(|s| s.parse().ok()) {
            kill_tree(child);
        }
    }
    let _ = Command::new("kill").arg(pid.to_string()).status();
}

/// swift test が固まることがあるので、時間を見て、超えたら子ごと止めて失敗にする。
fn swift_test(root: &Path) -> Result<(), Failure> {
    log("swift test");
    let timeout = swift_timeout();
    let mut child = Command::new("swift")
        .current_dir(root)
        .args([
            "test",
            "--manifest-cache",
            "none",
            "--package-path",
            "macos",
        ])
        .spawn()
        .map_err(|e| Failure::new(format!("swift を起動できません: {e}")))?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return if status.success() {
                    Ok(())
                } else {
                    Err(Failure {
                        code: status.code().unwrap_or(1),
                        message: format!("swift test が失敗しました（{status}）"),
                    })
                };
            }
            Ok(None) => {}
            Err(e) => return Err(Failure::new(format!("swift test の状態を読めません: {e}"))),
        }
        if started.elapsed() >= Duration::from_secs(timeout) {
            kill_tree(child.id());
            let _ = child.wait();
            return Err(Failure::new(format!(
                "swift test が {timeout} 秒で終わらなかったので止めた（固まった疑い）"
            )));
        }
        std::thread::sleep(SWIFT_POLL);
    }
}

/// 実物の Mozc のテストが元データの場所を読む環境変数
pub(crate) const MOZC_RAW_ENV: &str = "IKARI_MOZC_RAW";

fn env_path(name: &str, default: PathBuf) -> PathBuf {
    std::env::var_os(name).map_or(default, PathBuf::from)
}

/// 実データのテストが使う場所（環境変数で変えられる。`cargo xtask cov --real` も同じものを使う）
pub(crate) struct RealInputs {
    pub dict: PathBuf,
    pub zenz: PathBuf,
    pub edge: PathBuf,
}

/// 実データ（辞書、モデル）の場所を決め、そろっているか確かめる。なければ黙って成功せず失敗させる
pub(crate) fn real_inputs(root: &Path, consts: &LibConsts) -> Result<RealInputs, Failure> {
    let zenz_file = consts
        .get("ZENZ_MODEL_FILE")
        .map_err(|e| Failure::new(e.to_string()))?;
    let dict = env_path("IKARI_DICT_DIR", root.join("data/build/dict"));
    let zenz = env_path(
        "IKARI_ZENZ_MODEL",
        root.join("data/raw/zenz").join(zenz_file),
    );
    let edge = env_path(
        "IKARI_EDGE_MODEL",
        root.join("data/raw/kanakanji-edge").join(EDGE_MODEL_FILE),
    );
    let required = [
        dict.join("grammar.bin"),
        dict.join("system.dict"),
        dict.join("vectors.bin"),
        zenz.clone(),
        edge.clone(),
    ];
    for file in &required {
        if !file.is_file() {
            return Err(Failure::new(format!(
                "{} がありません（scripts/setup.sh --fetch で辞書とモデルを用意する。kanakanji-edge は data/raw/kanakanji-edge/ に手で置く）",
                file.display()
            )));
        }
    }
    Ok(RealInputs { dict, zenz, edge })
}

/// 実物の Mozc のテストが読む元データの場所。製品の辞書は Sudachi 版なので、無ければ知らせて飛ばす。
/// 既定の置き場所は、固定した版の sha256 と合うときだけ使う（取得の途中のものは、無いのと同じに扱う）。
/// 環境変数で名指しされたときは照らさずに渡すので、中身が足りなければテストが失敗する。空文字は未設定とみなす
pub(crate) fn mozc_raw(root: &Path) -> Option<PathBuf> {
    let env = std::env::var_os(MOZC_RAW_ENV);
    let default = mozc::default_dir(&root.join("data"));
    match find_mozc_raw(env, default, |dir| mozc::verify(dir, root)) {
        Ok(dir) => Some(dir),
        Err(failure) => {
            log(&format!(
                "実物の Mozc のテストを飛ばします（元データの場所は {MOZC_RAW_ENV} でも指定できる）。{}",
                failure.message
            ));
            None
        }
    }
}

/// 名指しされた場所か、`verify` に通った既定の場所
fn find_mozc_raw(
    env: Option<std::ffi::OsString>,
    default: PathBuf,
    verify: impl Fn(&Path) -> Result<(), Failure>,
) -> Result<PathBuf, Failure> {
    if let Some(named) = env.filter(|value| !value.is_empty()) {
        return Ok(named.into());
    }
    verify(&default)?;
    Ok(default)
}

/// 実データのテスト。前提（辞書、モデル）がなければ、黙って成功せずここで失敗させる
fn real(root: &Path, consts: &LibConsts) -> Result<(), Failure> {
    let RealInputs { dict, zenz, edge } = real_inputs(root, consts)?;
    log("実データのテスト（--ignored）");
    let mozc_raw = mozc_raw(root);
    let mozc_tests = mozc_raw.iter().flat_map(|_| mozc_real_tests());
    for test in real_tests().into_iter().chain(mozc_tests) {
        let mut command = cargo(root);
        if let Some(raw) = &mozc_raw {
            command.env(MOZC_RAW_ENV, raw);
        }
        command
            .args(test)
            .env("IKARI_DICT_DIR", &dict)
            .env("IKARI_ZENZ_MODEL", &zenz)
            .env("IKARI_EDGE_MODEL", &edge);
        // テスト名で絞っているものは、改名すると 0 件のまま成功してしまう。実行した件数を数えて、0 件なら失敗にする
        if run_counting_tests(&mut command)? == 0 {
            return Err(Failure::new(format!(
                "実データのテストが 1 件も実行されませんでした（テスト名を変えていないか）: {}",
                test.join(" ")
            )));
        }
    }
    Ok(())
}

/// `cargo test` を実行し、通ったテストの件数（`test result: ok. N passed` の合計）を返す。
/// 標準出力は終わってからそのまま流す（標準エラーは実行中に流れる）。
fn run_counting_tests(command: &mut Command) -> Result<u64, Failure> {
    let shown = format!("{command:?}");
    let output = command
        .stderr(std::process::Stdio::inherit())
        .output()
        .map_err(|e| Failure::new(format!("{shown} を起動できません: {e}")))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    print!("{stdout}");
    if !output.status.success() {
        return Err(Failure {
            code: output.status.code().unwrap_or(1),
            message: format!("{shown} が失敗しました（{}）", output.status),
        });
    }
    Ok(count_passed_tests(&stdout))
}

/// libtest の `test result: ok. N passed; …` の行から、通った件数の合計を数える。
fn count_passed_tests(stdout: &str) -> u64 {
    stdout
        .lines()
        .filter_map(|line| line.strip_prefix("test result: ok. "))
        .filter_map(|rest| rest.split_whitespace().next()?.parse::<u64>().ok())
        .sum()
}

/// 実物の Mozc の `#[ignore]` テスト（`mozc_raw` があるときだけ流す）
pub(crate) fn mozc_real_tests() -> [&'static [&'static str]; 5] {
    [
        &[
            "test",
            "--release",
            "-p",
            "ikari-core",
            "--lib",
            "real_id_def",
            "--",
            "--ignored",
        ],
        &[
            "test",
            "--release",
            "-p",
            "ikari-core",
            "--lib",
            "real_dictionary_words",
            "--",
            "--ignored",
        ],
        &[
            "test",
            "--release",
            "-p",
            "ikari-dict-builder",
            "--lib",
            "real_lemma",
            "--",
            "--ignored",
        ],
        &[
            "test",
            "--release",
            "-p",
            "ikari-dict-builder",
            "--test",
            "mozc_real",
            "--",
            "--ignored",
        ],
        &[
            "test",
            "--release",
            "-p",
            "ikari-cli",
            "--test",
            "mozc_user",
            "--",
            "--ignored",
        ],
    ]
}

/// 実データの `#[ignore]` テスト（cargo の引数。時間の上限を測るテストを含むものは `--release`。`cargo xtask cov --real` も同じものを流す）
pub(crate) fn real_tests() -> [&'static [&'static str]; 10] {
    [
        // 品詞の属性が、実物の品詞表の全件で旧来の判定と一致すること
        &[
            "test",
            "-p",
            "ikari-core",
            "--lib",
            "real_attributes_agree_with_the_name_functions",
            "--",
            "--ignored",
        ],
        &[
            "test",
            "-p",
            "ikari-core",
            "--test",
            "dict_real",
            "--",
            "--ignored",
        ],
        &[
            "test",
            "--release",
            "-p",
            "ikari-core",
            "--test",
            "segment_real",
            "--",
            "--ignored",
        ],
        &[
            "test",
            "--release",
            "-p",
            "ikari-core",
            "--test",
            "left_context_real",
            "--",
            "--ignored",
        ],
        &[
            "test",
            "-p",
            "ikari-eval",
            "--test",
            "flags",
            "--",
            "--ignored",
        ],
        &[
            "test",
            "--release",
            "-p",
            "ikari-eval",
            "--test",
            "it_pack_real",
            "--",
            "--ignored",
        ],
        &[
            "test",
            "--release",
            "-p",
            "ikari-eval",
            "--test",
            "rare_homophones_real",
            "--",
            "--ignored",
        ],
        &[
            "test",
            "--release",
            "-p",
            "ikari-engine",
            "--features",
            "lm-metal",
            "--",
            "--ignored",
            // 時間の上限を測るテストがあるので、並べて流さない（並列だと p99 が上限を超える）
            "--test-threads=1",
        ],
        &[
            "test",
            "-p",
            "ikari-lm",
            "--features",
            "metal",
            "--test",
            "real_model",
            "--test",
            "real_model_edge",
            "--",
            "--ignored",
            // 締め切り（30ms）の中で LM が使われることを測るテストがあるので、並べて流さない
            "--test-threads=1",
        ],
        &[
            "test",
            "-p",
            "ikari-eval",
            "--features",
            "lm-metal",
            "--test",
            "scenario_lm",
            "--",
            "--ignored",
        ],
    ]
}

fn perf(root: &Path) -> Result<(), Failure> {
    log("性能のテスト（release、--ignored）");
    exec(cargo(root).args([
        "test",
        "--release",
        "-p",
        "ikari-core",
        "--",
        "--ignored",
        "--nocapture",
        "perf",
    ]))?;
    // エンジン内の文節と再変換（p99 ≤ 2ms、LM なし）。実辞書が要る
    let dict = env_path("IKARI_DICT_DIR", root.join("data/build/dict"));
    if !dict.join("system.dict").is_file() {
        return Err(Failure::new(format!(
            "{}/system.dict がありません（scripts/setup.sh --fetch で辞書を用意する）",
            dict.display()
        )));
    }
    exec(
        cargo(root)
            .args([
                "test",
                "--release",
                "-p",
                "ikari-engine",
                "--",
                "--ignored",
                "--nocapture",
                "segment_perf",
            ])
            .env("IKARI_DICT_DIR", &dict),
    )
}

#[cfg(test)]
mod count_tests {
    use std::path::Path;

    use super::{Failure, count_passed_tests, find_mozc_raw};

    #[test]
    fn mozc_raw_is_the_named_directory_or_the_verified_default() {
        let find = |env: Option<&str>, valid: bool| {
            let verify = |_: &Path| {
                valid
                    .then_some(())
                    .ok_or_else(|| Failure::new("incomplete"))
            };
            find_mozc_raw(env.map(Into::into), "default".into(), verify).ok()
        };
        assert_eq!(find(None, true), Some("default".into()));
        // 取得の途中のものは使わない
        assert_eq!(find(None, false), None);
        // 名指しは照らさない。空文字は未設定と同じ
        assert_eq!(find(Some("named"), false), Some("named".into()));
        assert_eq!(find(Some(""), true), Some("default".into()));
        assert_eq!(find(Some(""), false), None);
    }

    #[test]
    fn counts_passed_tests_over_all_binaries() {
        let out = "running 1 test\ntest a ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 3 filtered out\n\nrunning 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n";
        assert_eq!(count_passed_tests(out), 1);
    }

    #[test]
    fn a_filter_that_matches_nothing_counts_zero() {
        let out = "running 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 9 filtered out\n";
        assert_eq!(count_passed_tests(out), 0);
    }
}
