//! `cargo xtask scan-product --macos-app <ikari.app> --edition normal|offline`: 配る macOS の束（dmg に入れる `ikari.app`）の検査
//! （ADR 0080 §7.4 の「配る物の中身」と「実行ファイルの文字列」、ADR 0069 §4.1・§6）。ファイルのバイト列を読むだけで、道具は要らない。
//!   - 束の全ファイルが「あってよい物」の表（`ALLOWED_FILES`、`ALLOWED_RESOURCE_DIRS`）に載っていて、シンボリックリンクが無いこと
//!     （データの場所とモデルの場所は、それぞれ下の専用の検査が持つ。#744 D-14）
//!   - 束のどこにも `ikari-smoke`（開発用の確認の道具。ADR 0069 §6）が無いこと
//!   - 通常版は取得の部品（`Contents/Helpers/ikari-data`）があり、オフライン版は束のどこにも無く、殻の署名も指していないこと
//!   - 取得の印（`FETCH_MARKS`）: オフライン版は、束の中のどの実行ファイル（Mach-O）にも無いこと（通信の部品が入っていないことの直接の検査）。
//!     通常版は、印のそれぞれが、どれかの実行ファイルにあること（印の表が古くなって、検査が空振りしていないことの確かめ）
//!   - OS の通信の部品の印（`OS_NETWORK_MARKS`。Swift の `URLSession`、`Network.framework` など）: 通常版の `ikari-data` のほかは、
//!     どの版のどの実行ファイルにも無いこと（Swift の殻や設定アプリが直接通信するコードの検査）
//!   - 実行ファイルに、開発用の文字列と測定ツールの印が無く、LM の子を含めてどこにも llama.cpp の印が無いこと（ADR 0089 §9）。
//!     エンジンは Core ML をリンクせず、reranker の形式の識別子も持たないこと
//!   - 同梱のデータ（ADR 0080 §3.1）: 決まった名前のファイルだけがあり、`models/` に zenz の gguf が無く（配る束は空。ADR 0089 §7.1・§9）、
//!     データの全ファイルがエンジンの署名（`CodeResources`）に載っていること
//!
//! 封印の検査の分け方: 署名そのものの検証（署名のあとに中身が変わっていないか）は `codesign --verify --deep --strict` が持つ
//! （`build.sh` と `make-dmg.sh` が流す。ここでは道具を使わない）。ビルドのときの一覧との照合は `macos/scripts/lib-data.sh` の
//! `bundled_data_seal_error`（`build.sh` の中だけで使える。一覧は束の外に置く）。ここは、配る物（dmg の中の束）だけを見て、
//! 「決まった物が、決まった名前で、署名に載っている」ことを独立に確かめる。名前の表は `lib-data.sh` と同じ物を持つ（テストで照らす）。

use std::path::{Path, PathBuf};

use super::models::CAGE_MODELS_REL;
use super::{find_dev_lm, find_dev_strings, find_llama, find_probe};

/// 版（ADR 0080 §7.3。`build.sh --edition` と同じ名前）
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Edition {
    Normal,
    Offline,
}

/// 開発用の確認の道具の名前（ファイルやフォルダの名前の一部。大文字小文字を区別しない）
const SMOKE_NAME_PART: &str = "ikari-smoke";
/// 取得の部品の名前と、束の中の置き場所（ADR 0079）
const DATA_NAME: &str = "ikari-data";
const DATA_HELPER: &str = "Contents/Helpers/ikari-data";
/// 殻の署名（取得の部品はこれが封印する）
const APP_CODE_RESOURCES: &str = "Contents/_CodeSignature/CodeResources";
/// LM の子（配る束では llama.cpp が無く、Core ML の reranker を持つ。ADR 0089 §9）
const LM_HOST_NAME: &str = "ikari-lm-host";
/// エンジン（推論を持たない。ADR 0089 §9）の実行ファイル
const ENGINE_EXECUTABLE: &str = "Contents/XPCServices/IkariEngine.xpc/Contents/MacOS/IkariEngine";
/// エンジンがリンクしてはいけない Core ML（`otool -L` の行にある framework の名前。Mach-O のバイト列にも残る）
const COREML_MARK: &str = "CoreML.framework";
/// エンジンがリンクしてはいけない Core AI（Windows では動かず、推論は子だけが持つ。ADR 0089 §9・ADR 0091 §4。2026-12-28 ユーザー決定）
const COREAI_MARK: &str = "CoreAI.framework";
/// reranker の形式の識別子（`ikari-reranker-coreml/1`）を照合する読み手のコードの印（`reranker/src/reranker.rs` の誤りの文）。
/// 識別子そのものは短い定数で、命令の即値になって文字列として残らない（実物の束の子で 0 件）ので、読み手の文を印にする。
/// エンジンに無く、LM の子にあること（無ければ印が古く、エンジンの検査が空振りしうる）。`build.sh` の `RERANKER_READER_MARK` と同じ（テストで照らす）
const RERANKER_READER_MARK: &str = ": unknown format";
/// 束の中にあってよい固定のファイル（束からの相対。実物の束の一覧から作った。Resources の物は下の `ALLOWED_RESOURCE_DIRS`）。
/// 増やすときは、ビルドの手順（`build.sh`）と一緒にこの表を直す（余分な物が混ざっても通ってしまうのを防ぐ表）
const ALLOWED_FILES: &[&str] = &[
    "Contents/Info.plist",
    APP_CODE_RESOURCES,
    "Contents/MacOS/ikari",
    DATA_HELPER,
    "Contents/Helpers/IkariSettings.app/Contents/Info.plist",
    "Contents/Helpers/IkariSettings.app/Contents/MacOS/IkariSettings",
    "Contents/Helpers/IkariSettings.app/Contents/_CodeSignature/CodeResources",
    "Contents/XPCServices/IkariEngine.xpc/Contents/Info.plist",
    ENGINE_EXECUTABLE,
    XPC_CODE_RESOURCES,
    "Contents/XPCServices/IkariLMCage.xpc/Contents/Info.plist",
    "Contents/XPCServices/IkariLMCage.xpc/Contents/MacOS/ikari-lm-cage",
    "Contents/XPCServices/IkariLMCage.xpc/Contents/MacOS/ikari-lm-host",
    "Contents/XPCServices/IkariLMCage.xpc/Contents/_CodeSignature/CodeResources",
];
/// Resources の下（深さは問わない）に置いてよいファイルの拡張子。(フォルダ, 拡張子の一覧)。
/// 殻は PDF のアイコン・キー割り当て(tsv)・Info.plist の文言(strings)、設定アプリはアイコン(icns)・ライセンス表示(md)・キー割り当て
const ALLOWED_RESOURCE_DIRS: &[(&str, &[&str])] = &[
    ("Contents/Resources", &["pdf", "tsv", "strings"]),
    (
        "Contents/Helpers/IkariSettings.app/Contents/Resources",
        &["icns", "md", "tsv"],
    ),
];
/// 専用の検査が持つ場所（置き場の中は、この表では見ない）。同梱のデータと、檻役のモデル
const SEPARATELY_CHECKED_DIRS: &[&str] = &[DATA_REL, CAGE_MODELS_REL];
/// Mach-O として見たことを確かめる実行ファイル（殻、エンジン、設定アプリ）。見ていなければ、検査が空振りしている
const REQUIRED_EXECUTABLES: &[&str] = &[
    "Contents/MacOS/ikari",
    "Contents/XPCServices/IkariEngine.xpc/Contents/MacOS/IkariEngine",
    "Contents/Helpers/IkariSettings.app/Contents/MacOS/IkariSettings",
];

/// 取得の印。取得のコード（`ikari-data` と、設定アプリがそれを起こす部分）にしか無い文字列（ASCII）。
///   - `/releases/latest`: 版の確認の固定の URL（`fetch/src/version.rs`。`ikari-data` だけ）
///   - `ureq`: 通信の crate の名前（`ikari-data` だけが依る。`xtask/src/check/supply.rs` の `net_crates`）
///   - `HTTPS_PROXY`: プロキシの環境変数（`ikari-data` の通信の crate と、設定アプリが子に渡す環境の表
///     `shell-ffi/src/fetch_launcher.rs` の `PROXY_VARS`。どちらも feature `online` か `ikari-data` だけ）
///
/// 2026-11-23 の実物の束（main 9a38399 + この変更）で測った: 通常版では 3 つとも `ikari-data` にだけあり、
/// オフライン版のどの実行ファイルにも無い。今の macOS の設定アプリ（Swift）は取得の FFI を呼ばないので、
/// 取得の核（`shell-core` の `settings::fetch`、`shell-ffi` の `fetch_launcher`）はリンクで落ち、通常版の設定アプリにも入っていない。
/// 短い語（`version-check` など）は、命令の即値に埋められて文字列として残らないことがある（実物で見つからなかった）ので、印にしない
pub const FETCH_MARKS: &[&str] = &["/releases/latest", "ureq", "HTTPS_PROXY"];

/// OS の通信の部品の印（Swift や C から直接通信するコードの参照。クラスとシンボルの名前、リンクする framework の道）。
/// 通常版の取得の部品（`ikari-data`）のほかは、どの版のどの実行ファイルにも無いこと（殻・設定アプリ・エンジンは通信しない。ADR 0066 §6.2）。
/// 2026-11-23 に測った:
///   - 今の通常版・オフライン版の束では、`ikari-data` を除くどの実行ファイルにも、どの語も無い（偽陽性なし）。
///     `ikari-data` には `getaddrinfo` がある（Rust の通信）。
///   - `URLSession` を使う小さな Swift の実行ファイルには `URLSession`、`CFNetwork`、`Network.framework` が残り、
///     `NWConnection` を使うと `NWConnection` も残る（swiftc -O。実物で確かめた語）。
///   - `URLConnection`、`nw_connection`、`CFSocket`、`WebKit`、`getaddrinfo` は、今の束に無いことだけを確かめた（残るかは未確認）。
///
/// 短すぎる語（`_connect`、`_socket`）は、今の束の殻・エンジン・檻役にもあるので入れない
pub const OS_NETWORK_MARKS: &[&str] = &[
    "URLSession",
    "URLConnection",
    "CFNetwork",
    "Network.framework",
    "NWConnection",
    "nw_connection",
    "CFSocket",
    "WebKit",
    "getaddrinfo",
];

/// 同梱のデータの置き場所（`macos/scripts/lib-data.sh` の `BUNDLED_DATA_REL`、`engine/src/data_location.rs`）
const DATA_REL: &str = "Contents/XPCServices/IkariEngine.xpc/Contents/Resources/data";
/// エンジンの束の署名（同梱のデータはこれが封印する。ADR 0080 §3.4）
const XPC_CODE_RESOURCES: &str =
    "Contents/XPCServices/IkariEngine.xpc/Contents/_CodeSignature/CodeResources";
/// `CodeResources` の中の、データのファイルの鍵の前置き（エンジンの束の `Contents/` からの相対）
const SEAL_KEY_PREFIX: &str = "Resources/data/";
/// 辞書（`lib-data.sh` の `BUNDLED_DICT_REQUIRED` と `BUNDLED_DICT_OPTIONAL`）
pub const DICT_REQUIRED: &[&str] = &["grammar.bin", "system.dict", "vectors.bin"];
pub const DICT_OPTIONAL: &[&str] = &["emoji.tsv", "postal.tsv", "BUILD_INFO"];
const DICT_DIR: &str = "dict";
/// zenz の gguf の置き場。配る束では空（あれば止める。ADR 0089 §7.1・§9）
const MODELS_DIR: &str = "models";
/// データの場所の直下に置いてよいもの（`NOTICE.txt` と `licenses/` は配布の条件なので必須。下の `bundled_data_problems`）
const DATA_TOP_DIRS: &[&str] = &[DICT_DIR, "licenses"];
const DATA_TOP_FILES: &[&str] = &["NOTICE.txt"];

/// 配る束の `NOTICE.txt` に載せない語（小文字で照らす。zenz の gguf と llama.cpp は配る束に入らない。ADR 0089 §7.1・§13）。
/// 教師のモデルの名前（zenz-small）は重みの出どころとして載せるので、`zenz` だけは禁じない
const NOTICE_FORBIDDEN_WORDS: &[&str] = &["gguf", "llama.cpp", "zenz-v3.2-small-q5_k_m"];
/// ikari-reranker を同梱する束の `NOTICE.txt` に必ず載せる語（モデルの名前、重みのライセンス、元のモデル）
const NOTICE_REQUIRED_WORDS: &[&str] = &["ikari-reranker", "CC BY-SA 4.0", "modernbert-ja"];

/// Mach-O の先頭の 4 バイト（64 ビット、32 ビット、fat、fat 64）
const MACHO_MAGICS: &[[u8; 4]] = &[
    [0xcf, 0xfa, 0xed, 0xfe],
    [0xce, 0xfa, 0xed, 0xfe],
    [0xca, 0xfe, 0xba, 0xbe],
    [0xca, 0xfe, 0xba, 0xbf],
];

/// 検査の設定（テストでは差し替える）。配る束には zenz の gguf を置かない（ADR 0089 §7.1・§9）ので、zenz の名前や sha256 は持たない
struct Pinned {
    /// 檻役の束に ikari-reranker の同梱が必須か。配る束（この検査の用途）は真。試験の偽の束は偽にできる
    require_cage_models: bool,
    /// 束全体の「あってよい物」の表で照らすか。配る束は真。試験の偽の束は、置き場所の決まりと関係ない検査では偽にできる
    check_layout: bool,
}

const PINNED: Pinned = Pinned {
    require_cage_models: true,
    check_layout: true,
};

/// 束の問題の文を返す（空なら合格）。束として読めなければ Err
pub fn check_macos_app(app: &Path, edition: Edition) -> Result<Vec<String>, String> {
    check_with(app, edition, &PINNED)
}

fn check_with(app: &Path, edition: Edition, pinned: &Pinned) -> Result<Vec<String>, String> {
    if !app.join("Contents").join("Info.plist").is_file() {
        return Err(format!(
            "{} は束ではありません（Contents/Info.plist がない）",
            app.display()
        ));
    }
    let entries = walk(app)?;
    let mut problems = Vec::new();
    problems.extend(smoke_problems(&entries));
    if pinned.check_layout {
        problems.extend(unexpected_entry_problems(&entries));
    }
    problems.extend(data_helper_problems(app, edition, &entries)?);
    problems.extend(executable_problems(app, edition, &entries)?);
    problems.extend(bundled_data_problems(app, pinned.require_cage_models)?);
    // 檻役の束の ikari-reranker は、表と完全に合うこと。この検査は配る束（dmg の中）に使うので、同梱が無ければ誤り
    // （ADR 0089 §9・§17。開発の束は `--no-lm` や `--lm-zenz` で作るが、`scan-product --macos-app` には渡さない）
    let reranker_rows = crate::model::stage::models_for(None).map_err(|e| e.to_string())?;
    problems.extend(super::models::cage_models_problems(
        &super::models::cage_models_path(app),
        &reranker_rows,
        pinned.require_cage_models,
    )?);
    Ok(problems)
}

/// 束の中の 1 項目（束からの相対パス。区切りは `/`）
struct Entry {
    rel: String,
    path: PathBuf,
    kind: Kind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    File,
    Dir,
    Symlink,
}

impl Entry {
    fn name(&self) -> &str {
        self.rel.rsplit('/').next().unwrap_or(&self.rel)
    }
}

/// 束の下の全項目（シンボリックリンクはたどらない）。読めないところがあれば Err（通さない）
fn walk(root: &Path) -> Result<Vec<Entry>, String> {
    let mut entries = Vec::new();
    let mut pending = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = pending.pop() {
        let read =
            std::fs::read_dir(&dir).map_err(|e| format!("{} を読めません: {e}", dir.display()))?;
        for entry in read {
            let entry = entry.map_err(|e| format!("{} を読めません: {e}", dir.display()))?;
            let path = entry.path();
            let meta = std::fs::symlink_metadata(&path)
                .map_err(|e| format!("{} を読めません: {e}", path.display()))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let rel = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            let kind = if meta.file_type().is_symlink() {
                Kind::Symlink
            } else if meta.is_dir() {
                pending.push((path.clone(), rel.clone()));
                Kind::Dir
            } else {
                Kind::File
            };
            entries.push(Entry { rel, path, kind });
        }
    }
    entries.sort_by(|a, b| a.rel.cmp(&b.rel));
    Ok(entries)
}

/// 束のどこにも Smoke が無い
fn smoke_problems(entries: &[Entry]) -> Vec<String> {
    entries
        .iter()
        .filter(|e| e.name().to_ascii_lowercase().contains(SMOKE_NAME_PART))
        .map(|e| {
            format!(
                "{}: 配る束に開発用の確認の道具（{SMOKE_NAME_PART}）があります（--distribution でビルドする。ADR 0069 §6）",
                e.path.display()
            )
        })
        .collect()
}

/// 束の中の 1 項目が、表にある物か（`rel` は束からの相対）。無ければ理由の文
fn unexpected_entry_problem(rel: &str, kind: Kind) -> Option<String> {
    if SEPARATELY_CHECKED_DIRS
        .iter()
        .any(|dir| rel == *dir || rel.strip_prefix(dir).is_some_and(|r| r.starts_with('/')))
    {
        return None;
    }
    if kind == Kind::Symlink {
        return Some("配る束にシンボリックリンクを置かない".to_owned());
    }
    if kind != Kind::File {
        return None;
    }
    if ALLOWED_FILES.contains(&rel) {
        return None;
    }
    let extension = rel.rsplit_once('.').map(|(_, ext)| ext);
    let in_allowed_resource = ALLOWED_RESOURCE_DIRS.iter().any(|(dir, extensions)| {
        rel.strip_prefix(dir).is_some_and(|r| r.starts_with('/'))
            && extension.is_some_and(|ext| extensions.contains(&ext))
    });
    (!in_allowed_resource).then(|| {
        "配る束に置く物ではありません（表にない。余分な物が混ざっていないか。xtask/src/scan/macos.rs の ALLOWED_FILES）"
            .to_owned()
    })
}

/// 束全体の「あってよい物」の検査（#744 D-14）。Smoke は `smoke_problems` が報告するので重ねない
fn unexpected_entry_problems(entries: &[Entry]) -> Vec<String> {
    entries
        .iter()
        .filter(|e| !e.rel.to_ascii_lowercase().contains(SMOKE_NAME_PART))
        .filter_map(|e| {
            unexpected_entry_problem(&e.rel, e.kind).map(|p| format!("{}: {p}", e.path.display()))
        })
        .collect()
}

/// 通常版は取得の部品がある。オフライン版は、束のどこにも無く、殻の署名も指していない
fn data_helper_problems(
    app: &Path,
    edition: Edition,
    entries: &[Entry],
) -> Result<Vec<String>, String> {
    let mut problems = Vec::new();
    match edition {
        Edition::Normal => {
            let helper = at(app, DATA_HELPER);
            if !is_macho(&helper)? {
                problems.push(format!(
                    "{}: 通常版に取得の部品（{DATA_NAME} の実行ファイル）がありません（ADR 0080 §7.3）",
                    helper.display()
                ));
            }
        }
        Edition::Offline => {
            for entry in entries
                .iter()
                .filter(|e| e.name().eq_ignore_ascii_case(DATA_NAME))
            {
                problems.push(format!(
                    "{}: オフライン版の束に取得の部品（{DATA_NAME}）があります（ADR 0080 §7.3）",
                    entry.path.display()
                ));
            }
            let resources = at(app, APP_CODE_RESOURCES);
            let text = std::fs::read(&resources).map_err(|e| {
                format!(
                    "{} を読めません（署名していない束）: {e}",
                    resources.display()
                )
            })?;
            if contains(&text, format!("Helpers/{DATA_NAME}").as_bytes()) {
                problems.push(format!(
                    "{}: オフライン版の殻の署名が Helpers/{DATA_NAME} を指しています",
                    resources.display()
                ));
            }
        }
    }
    Ok(problems)
}

/// 束の中の実行ファイル（Mach-O）の文字列の検査
fn executable_problems(
    app: &Path,
    edition: Edition,
    entries: &[Entry],
) -> Result<Vec<String>, String> {
    let mut problems = Vec::new();
    let mut seen_marks: Vec<&str> = Vec::new();
    let mut seen_files: Vec<&str> = Vec::new();
    let mut reader_in_host = false;
    for entry in entries.iter().filter(|e| e.kind == Kind::File) {
        if !is_macho(&entry.path)? {
            continue;
        }
        seen_files.push(&entry.rel);
        let bytes = std::fs::read(&entry.path)
            .map_err(|e| format!("{} を読めません: {e}", entry.path.display()))?;
        let file = entry.path.display();
        for word in find_dev_strings(&bytes) {
            problems.push(format!(
                "{file}: 開発用の文字列 `{word}` が入っています（feature `dev-knobs` の外に出ています）"
            ));
        }
        for word in find_probe(&bytes) {
            problems.push(format!(
                "{file}: 測定ツールの印 `{word}` が入っています（tools/npu-probe は製品に入れない。ADR 0075 §4）"
            ));
        }
        for word in find_dev_lm(&bytes) {
            problems.push(format!(
                "{file}: LM の開発用の口の印 `{word}` が入っています（ADR 0088 §5）"
            ));
        }
        // 配る束は、LM の子（{LM_HOST_NAME}）を含めてどこにも llama.cpp が無い（zenz は開発用。ADR 0089 §9）
        for word in find_llama(&bytes) {
            problems.push(format!(
                "{file}: llama.cpp の印 `{word}` が入っています（配る束には、LM の子の {LM_HOST_NAME} を含めて llama.cpp を入れない。ADR 0089 §9）"
            ));
        }
        if entry.name() == LM_HOST_NAME && contains(&bytes, RERANKER_READER_MARK.as_bytes()) {
            reader_in_host = true;
        }
        // エンジンに推論が無い: Core ML をリンクせず、reranker の形式の識別子も持たない
        if entry.rel == ENGINE_EXECUTABLE {
            if contains(&bytes, COREML_MARK.as_bytes()) {
                problems.push(format!(
                    "{file}: エンジンが `{COREML_MARK}` をリンクしています（推論は LM の子だけが持つ。ADR 0089 §9）"
                ));
            }
            if contains(&bytes, COREAI_MARK.as_bytes()) {
                problems.push(format!(
                    "{file}: エンジンが `{COREAI_MARK}` をリンクしています（推論は LM の子だけが持つ。ADR 0089 §9、ADR 0091 §4）"
                ));
            }
            if contains(&bytes, RERANKER_READER_MARK.as_bytes()) {
                problems.push(format!(
                    "{file}: エンジンに reranker の形式を読むコードの印 `{RERANKER_READER_MARK}` があります（ADR 0089 §9）"
                ));
            }
        }
        for mark in find_fetch_marks(&bytes) {
            if edition == Edition::Offline {
                problems.push(format!(
                    "{file}: オフライン版の実行ファイルに取得の印 `{mark}` が入っています（通信の部品が入っている。ADR 0080 §7.4）"
                ));
            }
            if !seen_marks.contains(&mark) {
                seen_marks.push(mark);
            }
        }
        // OS の通信の部品は、通常版の取得の部品のほかは、どの版でも参照しない
        let network_allowed = edition == Edition::Normal && entry.rel == DATA_HELPER;
        if !network_allowed {
            for mark in find_os_network_marks(&bytes) {
                problems.push(format!(
                    "{file}: OS の通信の部品（`{mark}`）を参照しています（通信は取得の部品 {DATA_NAME} だけが持つ。ADR 0066 §6.2、ADR 0080 §7.4）"
                ));
            }
        }
    }
    if !reader_in_host {
        problems.push(format!(
            "{}: LM の子（{LM_HOST_NAME}）に形式を読むコードの印 `{RERANKER_READER_MARK}` がありません（印が古く、エンジンの検査が空振りしうる。xtask/src/scan/macos.rs の RERANKER_READER_MARK を直す）",
            app.display()
        ));
    }
    for required in REQUIRED_EXECUTABLES {
        if !seen_files.contains(required) {
            problems.push(format!(
                "{}: 実行ファイル（Mach-O）として見ていません（無いか、Mach-O でない。検査が空振りしている）",
                at(app, required).display()
            ));
        }
    }
    if edition == Edition::Normal {
        for mark in FETCH_MARKS.iter().filter(|m| !seen_marks.contains(m)) {
            problems.push(format!(
                "{}: 通常版のどの実行ファイルにも取得の印 `{mark}` がありません（印の表が古く、オフライン版の検査が空振りしうる。xtask/src/scan/macos.rs の FETCH_MARKS を直す）",
                app.display()
            ));
        }
    }
    Ok(problems)
}

/// OS の通信の部品の印のうち、`bytes` に入っているもの
pub fn find_os_network_marks(bytes: &[u8]) -> Vec<&'static str> {
    OS_NETWORK_MARKS
        .iter()
        .copied()
        .filter(|mark| contains(bytes, mark.as_bytes()))
        .collect()
}

/// 取得の印のうち、`bytes` に入っているもの
pub fn find_fetch_marks(bytes: &[u8]) -> Vec<&'static str> {
    FETCH_MARKS
        .iter()
        .copied()
        .filter(|mark| contains(bytes, mark.as_bytes()))
        .collect()
}

/// 0 バイトでないファイルか（空の表示は表示にならない）
fn non_empty(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.len() > 0)
}

/// 表示（`NOTICE.txt`）の中身が束の実態と合っているか（#867）。配る束は zenz の gguf を持たないので、zenz や gguf を
/// 載せた表示は止める。ikari-reranker を同梱する束（`require_reranker`）では、ikari-reranker の記載を必須にする
fn notice_text_problems(path: &Path, require_reranker: bool) -> Vec<String> {
    // 無い・空は呼び出し側が別に報告する
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let lower = text.to_lowercase();
    let mut problems = Vec::new();
    for word in NOTICE_FORBIDDEN_WORDS {
        if lower.contains(word) {
            problems.push(format!(
                "{}: 表示に配る束にないもの（{word}）の記載があります（ADR 0089 §13）",
                path.display()
            ));
        }
    }
    if require_reranker {
        for word in NOTICE_REQUIRED_WORDS {
            if !text.contains(word) {
                problems.push(format!(
                    "{}: 表示に同梱のモデルの記載（{word}）がありません（ADR 0089 §13）",
                    path.display()
                ));
            }
        }
    }
    problems
}

/// 同梱のデータ（ADR 0080 §3.1、§3.4）
fn bundled_data_problems(app: &Path, require_notice_reranker: bool) -> Result<Vec<String>, String> {
    let data = at(app, DATA_REL);
    if !data.is_dir() {
        return Ok(vec![format!(
            "{}: 同梱のデータの場所がありません（配る物は辞書とモデルを同梱する。ADR 0080 §0）",
            data.display()
        )]);
    }
    let mut problems = Vec::new();
    let entries = walk(&data)?;
    for entry in &entries {
        if let Some(problem) = data_entry_problem(entry) {
            problems.push(format!("{}: {problem}", entry.path.display()));
        }
    }
    for name in DICT_REQUIRED {
        let rel = format!("{DICT_DIR}/{name}");
        if !entries.iter().any(|e| e.rel == rel && e.kind == Kind::File) {
            problems.push(format!("{}: 辞書がありません", at(&data, &rel).display()));
        }
    }
    // 表示と許諾文は配布の条件。無いまま配る物が検査を通らないようにする
    for name in DATA_TOP_FILES {
        if !entries
            .iter()
            .any(|e| e.rel == *name && e.kind == Kind::File && non_empty(&e.path))
        {
            problems.push(format!(
                "{}: 表示（{name}）がない、または空です",
                at(&data, name).display()
            ));
        }
    }
    problems.extend(notice_text_problems(
        &at(&data, "NOTICE.txt"),
        require_notice_reranker,
    ));
    if !entries
        .iter()
        .any(|e| e.rel.starts_with("licenses/") && e.kind == Kind::File && non_empty(&e.path))
    {
        problems.push(format!(
            "{}: 許諾文（licenses/ の中身のあるファイル）がありません",
            at(&data, "licenses").display()
        ));
    }
    // データの全ファイルが、エンジンの束の署名に載っている（封印から漏れていない）
    let resources = at(app, XPC_CODE_RESOURCES);
    let seal = std::fs::read(&resources).map_err(|e| {
        format!(
            "{} を読めません（署名していない束）: {e}",
            resources.display()
        )
    })?;
    for entry in entries.iter().filter(|e| e.kind == Kind::File) {
        let key = format!("<key>{SEAL_KEY_PREFIX}{}</key>", entry.rel);
        if !contains(&seal, key.as_bytes()) {
            problems.push(format!(
                "{}: エンジンの署名（{XPC_CODE_RESOURCES}）に載っていません（封印から漏れている）",
                entry.path.display()
            ));
        }
    }
    Ok(problems)
}

/// データの場所の 1 項目が、置いてよい物か（よければ None）
fn data_entry_problem(entry: &Entry) -> Option<String> {
    if entry.kind == Kind::Symlink {
        return Some("同梱のデータにシンボリックリンクを置かない".to_owned());
    }
    let parts: Vec<&str> = entry.rel.split('/').collect();
    // zenz の gguf（開発用）は配る束に置かない。models/ は空のフォルダも含めて置かない
    if parts.first() == Some(&MODELS_DIR) {
        return Some(format!(
            "配る束に zenz の gguf を置かない（{MODELS_DIR}/ は空。ADR 0089 §7.1・§9。製品の LM のモデルは檻役の束にある）"
        ));
    }
    let allowed = match (parts.as_slice(), entry.kind) {
        ([dir], Kind::Dir) => DATA_TOP_DIRS.contains(dir),
        ([file], Kind::File) => DATA_TOP_FILES.contains(file),
        ([DICT_DIR, file], Kind::File) => {
            DICT_REQUIRED.contains(file) || DICT_OPTIONAL.contains(file)
        }
        (["licenses", ..], _) => true,
        _ => false,
    };
    (!allowed).then(|| {
        format!(
            "同梱のデータに置く物ではありません（{DICT_DIR}/ の {}、{}、licenses/ だけ）",
            DICT_REQUIRED
                .iter()
                .chain(DICT_OPTIONAL)
                .copied()
                .collect::<Vec<_>>()
                .join("・"),
            DATA_TOP_FILES.join("・")
        )
    })
}

/// Mach-O か（先頭の 4 バイト）。ファイルでなければ false。読めなければ Err（通さない）
fn is_macho(path: &Path) -> Result<bool, String> {
    use std::io::Read;
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("{} を読めません: {e}", path.display())),
    };
    if !meta.is_file() {
        return Ok(false);
    }
    let mut head = [0u8; 4];
    let mut file =
        std::fs::File::open(path).map_err(|e| format!("{} を読めません: {e}", path.display()))?;
    match file.read_exact(&mut head) {
        Ok(()) => Ok(MACHO_MAGICS.contains(&head)),
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Ok(false),
        Err(e) => Err(format!("{} を読めません: {e}", path.display())),
    }
}

/// 束の中の相対パス（区切りは `/`）を、OS のパスにする
fn at(root: &Path, relative: &str) -> PathBuf {
    relative
        .split('/')
        .filter(|part| !part.is_empty())
        .fold(root.to_path_buf(), |path, part| path.join(part))
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    super::contains(haystack, needle)
}

#[cfg(test)]
mod tests;
