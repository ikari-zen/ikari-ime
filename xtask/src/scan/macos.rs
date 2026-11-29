//! `cargo xtask scan-product --macos-app <ikari.app> --edition normal|offline`: 配る macOS の束（dmg に入れる `ikari.app`）の検査
//! （ADR 0080 §7.4 の「配る物の中身」と「実行ファイルの文字列」、ADR 0069 §4.1・§6）。ファイルのバイト列を読むだけで、道具は要らない。
//!   - 束のどこにも `ikari-smoke`（開発用の確認の道具。ADR 0069 §6）が無いこと
//!   - 通常版は取得の部品（`Contents/Helpers/ikari-data`）があり、オフライン版は束のどこにも無く、殻の署名も指していないこと
//!   - 取得の印（`FETCH_MARKS`）: オフライン版は、束の中のどの実行ファイル（Mach-O）にも無いこと（通信の部品が入っていないことの直接の検査）。
//!     通常版は、印のそれぞれが、どれかの実行ファイルにあること（印の表が古くなって、検査が空振りしていないことの確かめ）
//!   - OS の通信の部品の印（`OS_NETWORK_MARKS`。Swift の `URLSession`、`Network.framework` など）: 通常版の `ikari-data` のほかは、
//!     どの版のどの実行ファイルにも無いこと（Swift の殻や設定アプリが直接通信するコードの検査）
//!   - 実行ファイルに、開発用の文字列と測定ツールの印が無く、LM の子のほかに llama.cpp の印が無いこと（`scan-product` と同じ語）
//!   - 同梱のデータ（ADR 0080 §3.1）: 決まった名前のファイルだけがあり、モデルが表の sha256（`ikari_resource::ZENZ_SMALL_SHA256`）と合い、
//!     データの全ファイルがエンジンの署名（`CodeResources`）に載っていること
//!
//! 封印の検査の分け方: 署名そのものの検証（署名のあとに中身が変わっていないか）は `codesign --verify --deep --strict` が持つ
//! （`build.sh` と `make-dmg.sh` が流す。ここでは道具を使わない）。ビルドのときの一覧との照合は `macos/scripts/lib-data.sh` の
//! `bundled_data_seal_error`（`build.sh` の中だけで使える。一覧は束の外に置く）。ここは、配る物（dmg の中の束）だけを見て、
//! 「決まった物が、決まった名前で、署名に載っている」ことを独立に確かめる。名前の表は `lib-data.sh` と同じ物を持つ（テストで照らす）。

use std::path::Path;

pub use super::{Edition, FETCH_MARKS, find_fetch_marks};
use super::{
    PINNED, Pinned, WalkEntry as Entry, WalkKind as Kind, at, check_bundled_data_dir, contains,
    find_dev_strings, find_llama, find_probe, walk_entries as walk,
};

/// 開発用の確認の道具の名前（ファイルやフォルダの名前の一部。大文字小文字を区別しない）
const SMOKE_NAME_PART: &str = "ikari-smoke";
/// 取得の部品の名前と、束の中の置き場所（ADR 0079）
const DATA_NAME: &str = "ikari-data";
const DATA_HELPER: &str = "Contents/Helpers/ikari-data";
/// 殻の署名（取得の部品はこれが封印する）
const APP_CODE_RESOURCES: &str = "Contents/_CodeSignature/CodeResources";
/// LM の子（llama.cpp が入っていて正しい。ADR 0072 §5）
const LM_HOST_NAME: &str = "ikari-lm-host";
/// Mach-O として見たことを確かめる実行ファイル（殻、エンジン、設定アプリ）。見ていなければ、検査が空振りしている
const REQUIRED_EXECUTABLES: &[&str] = &[
    "Contents/MacOS/ikari",
    "Contents/XPCServices/IkariEngine.xpc/Contents/MacOS/IkariEngine",
    "Contents/Helpers/IkariSettings.app/Contents/MacOS/IkariSettings",
];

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

/// Mach-O の先頭の 4 バイト（64 ビット、32 ビット、fat、fat 64）
const MACHO_MAGICS: &[[u8; 4]] = &[
    [0xcf, 0xfa, 0xed, 0xfe],
    [0xce, 0xfa, 0xed, 0xfe],
    [0xca, 0xfe, 0xba, 0xbe],
    [0xca, 0xfe, 0xba, 0xbf],
];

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
    problems.extend(data_helper_problems(app, edition, &entries)?);
    problems.extend(executable_problems(app, edition, &entries)?);
    problems.extend(bundled_data_problems(app, pinned)?);
    Ok(problems)
}

/// 束の中の 1 項目（束からの相対パス。区切りは `/`）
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
        if entry.name() != LM_HOST_NAME {
            for word in find_llama(&bytes) {
                problems.push(format!(
                    "{file}: llama.cpp の印 `{word}` が入っています（LM は別プロセスの {LM_HOST_NAME} だけが持つ。ADR 0072 §5）"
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

/// 同梱のデータ（ADR 0080 §3.1、§3.4）
fn bundled_data_problems(app: &Path, pinned: &Pinned<'_>) -> Result<Vec<String>, String> {
    let data = at(app, DATA_REL);
    let (mut problems, entries) = check_bundled_data_dir(&data, pinned, false)?;
    if !data.is_dir() {
        return Ok(problems);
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

#[cfg(test)]
mod tests;
