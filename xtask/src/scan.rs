//! `cargo xtask scan-product <ファイル>...`: 配る物（製品のビルドの exe と DLL）の検査（ADR 0067 §4.4・§6）。
//! ファイルのバイト列を読むだけで、道具は要らない（Windows の成果物ができたあとに、CI で流す）。
//!   - 開発用の口の文字列（環境変数の名前、計測の印、デバッグ出力の語）が入っていないこと
//!   - llama.cpp が入っていないこと（LM は別プロセスの `ikari-lm-host` だけが持つ。ADR 0072 §5）
//!   - 測定ツール（`tools/npu-probe`。ADR 0075 §4）の印が入っていないこと（製品の外の道具）
//!   - 通信の DLL（`ws2_32`、`winhttp` など）を取り込んでいないこと（`ikari-data.exe` だけ名前で外す）。PE の import 表の解析は 2 歩目
//!   - 動的な C ランタイムを取り込んでいないこと（`crt-static` が効いていること。取り込む DLL の名前は、
//!     PE の import 表に ASCII で入っているので、名前の有無で見る）
//!
//! 開発用の口を付けたビルド（`dev-knobs`）には流さない（入っていて正しい）。
//!
//! `--stage <フォルダ> --edition normal|offline` は、インストーラに入れる配置の形（ADR 0067 §3.1）のフォルダを、
//! 版と置き場所ごとの検査で調べる（`stage.rs`。ADR 0080 §7.4）。
//! `--macos-app <ikari.app> --edition normal|offline` は、配る macOS の束を、版ごとに調べる（`macos.rs`。ADR 0080 §7.4）。

mod macos;
mod stage;

use std::path::{Path, PathBuf};

use ikari_resource::{ZENZ_SMALL_FILE_NAME, ZENZ_SMALL_SHA256};

use crate::XtaskError;
use crate::data::run::log;
use crate::data::sha256::sha256_file;

/// 版（ADR 0080 §7.3。`build.sh --edition`・`ISCC /DEdition` と同じ名前）
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Edition {
    Normal,
    Offline,
}

/// 取得の印。取得のコード（`ikari-data` と、設定アプリがそれを起こす部分）にしか無い文字列。
///   - `/releases/latest`: 版の確認の固定の URL（`fetch/src/version.rs`。`ikari-data` だけ）
///   - `ureq`: 通信の crate の名前（`ikari-data` だけが依る。`xtask/src/check/supply.rs` の `net_crates`）
///   - `HTTPS_PROXY`: プロキシの環境変数（`ikari-data` と macOS の `shell-ffi` の `PROXY_VARS`）
pub const FETCH_MARKS: &[&str] = &["/releases/latest", "ureq", "HTTPS_PROXY"];

/// 取得の子を起こす核（`shell-core` の `settings::fetch` と `fetch`）にだけある引数文字列
pub const LAUNCH_FETCH_MARK: &str = "version-check";

/// 取得の子の名前（設定画面の核が通常版で起こす相手）
pub const DATA_NAME_MARK: &str = "ikari-data";

const DICT_DIR: &str = "dict";
const MODELS_DIR: &str = "models";
const DATA_TOP_DIRS: &[&str] = &[DICT_DIR, MODELS_DIR, "licenses"];
const DATA_TOP_FILES: &[&str] = &["NOTICE.txt"];

/// プリセットのモデルの名前と sha256（表の値。テストでは差し替える）
pub(super) struct Pinned<'a> {
    pub(super) model_file: &'a str,
    pub(super) model_sha256: &'a str,
}

pub(super) const PINNED: Pinned<'static> = Pinned {
    model_file: ZENZ_SMALL_FILE_NAME,
    model_sha256: ZENZ_SMALL_SHA256,
};

/// 製品のビルドに入れてはいけない文字列。`check/product.rs` の、ソースの検査の対象と同じ語を持つ
pub const DEV_STRINGS: &[&str] = &[
    "IKARI_USER_DIR",
    "IKARI_TIP_LATENCY",
    "IKARI_LM_GPU",
    "IKARI_LM_LOG",
    "IKARI_LM_LOW_INTEGRITY",
    "latency.on",
    "tip-latency.log",
    "OutputDebugString",
    "ikari-tip: ",
    "--data-dir",
];

/// 製品に入れてはいけない測定ツール（`tools/npu-probe`。ADR 0075 §4）の印。crate の名前（ASCII と UTF-16LE）と、
/// 測定ツールだけが読む OpenVINO の DLL の名前。製品の crate はこの crate に依存しない
pub const PROBE_MARKS: &[&str] = &["ikari-npu-probe", "ikari_npu_probe", "openvino_c"];

/// エンジンに入れてはいけない llama.cpp の印（C の関数名。`ikari-lm-host` には入る。エンジンと TIP の検査にだけ使う）
const LLAMA_MARKS: &[&str] = &["llama_model_load", "ggml_backend"];

/// 取り込んではいけない DLL の名前の前置き（大文字小文字を区別しない。`.dll` で終わる名前のときだけ数える）。`crt-static` なら、どれも入らない
const DYNAMIC_CRT: &[&str] = &[
    "vcruntime",
    "msvcp",
    "msvcr",
    "ucrtbase",
    "api-ms-win-crt-",
    "concrt",
    "vcomp",
];

/// 取り込んではいけない通信の DLL の名前の前置き（ADR 0066 §6.2 の L1。`.dll` で終わる名前のときだけ数える）。
/// 取得の子（`ikari-data.exe`。ADR 0076）だけは、名前で検査から外す
const NETWORK_DLLS: &[&str] = &[
    "ws2_32",
    "wsock32",
    "mswsock",
    "winhttp",
    "wininet",
    "dnsapi",
    "websocket",
    "secur32",
];

/// 通信の DLL の検査から外すファイル名（取得の子だけ。大文字小文字を区別しない）
pub const NETWORK_EXEMPT_FILE: &str = "ikari-data.exe";

/// 製品のビルドの exe と DLL に、開発用の文字列と動的な C ランタイムが無いことを調べる
#[derive(Debug, clap::Args)]
pub struct Args {
    /// 調べるファイル（TIP の DLL、エンジンの exe など）
    #[arg(required_unless_present_any = ["stage", "macos_app"])]
    files: Vec<PathBuf>,
    /// インストーラに入れる配置の形（ADR 0067 §3.1）に並べたフォルダ。--edition と一緒に使う（ADR 0080 §7.4）
    #[arg(long, value_name = "フォルダ", requires = "edition")]
    stage: Option<PathBuf>,
    /// 配る macOS の束（ikari.app。dmg の中の物）。--edition と一緒に使う（ADR 0080 §7.4）
    #[arg(long, value_name = "ikari.app", requires = "edition")]
    macos_app: Option<PathBuf>,
    /// --stage または --macos-app の版（build.sh --edition / ISCC /DEdition と同じ）
    #[arg(long, value_enum)]
    edition: Option<Edition>,
}

pub fn run(args: Args) -> Result<(), XtaskError> {
    if args.edition.is_some() && args.stage.is_none() && args.macos_app.is_none() {
        return Err(XtaskError(
            "--edition は --stage または --macos-app と一緒に使います".to_owned(),
        ));
    }
    let mut problems = Vec::new();
    if let (Some(dir), Some(edition)) = (&args.stage, args.edition) {
        log(&format!(
            "配置の形 {}（{edition:?}）を調べる（ADR 0067 §3.1、ADR 0080 §7.4）",
            dir.display()
        ));
        problems.extend(stage::check_stage(dir, edition).map_err(XtaskError)?);
    }
    if let (Some(app), Some(edition)) = (&args.macos_app, args.edition) {
        log(&format!(
            "macOS の束 {}（{edition:?}）を調べる（ADR 0080 §7.4）",
            app.display()
        ));
        problems.extend(macos::check_macos_app(app, edition).map_err(XtaskError)?);
    }
    for file in &args.files {
        log(&format!("{} を調べる", file.display()));
        let bytes = std::fs::read(file)
            .map_err(|e| XtaskError(format!("{} を読めません: {e}", file.display())))?;
        problems.extend(check_bytes(file, &bytes));
    }
    if problems.is_empty() {
        return Ok(());
    }
    Err(XtaskError(problems.join("\n")))
}

fn check_bytes(file: &Path, bytes: &[u8]) -> Vec<String> {
    let mut problems = Vec::new();
    for word in find_dev_strings(bytes) {
        problems.push(format!(
            "{}: 開発用の文字列 `{word}` が入っています（feature `dev-knobs` の外に出ています）",
            file.display()
        ));
    }
    for word in find_llama(bytes) {
        problems.push(format!(
            "{}: llama.cpp の印 `{word}` が入っています（LM は別プロセスだけが持つ。ADR 0072 §5）",
            file.display()
        ));
    }
    for word in find_probe(bytes) {
        problems.push(format!(
            "{}: 測定ツールの印 `{word}` が入っています（tools/npu-probe は製品に入れない。ADR 0075 §4）",
            file.display()
        ));
    }
    for name in find_dynamic_crt(bytes) {
        problems.push(format!(
            "{}: 動的な C ランタイム（`{name}`）を取り込んでいます（crt-static が効いていません）",
            file.display()
        ));
    }
    problems.extend(network_problems(file, bytes));
    problems
}

/// 通信の DLL を取り込んでいる問題の文（取得の子は外す）
pub fn network_problems(file: &Path, bytes: &[u8]) -> Vec<String> {
    let exempt = file.file_name().is_some_and(|n| {
        n.to_string_lossy()
            .eq_ignore_ascii_case(NETWORK_EXEMPT_FILE)
    });
    if exempt {
        return Vec::new();
    }
    find_network_dll(bytes)
        .into_iter()
        .map(|name| {
            format!(
                "{}: 通信の DLL（`{name}`）を取り込んでいます（通信は取得の子だけが持つ。ADR 0066 §6.2・ADR 0076）",
                file.display()
            )
        })
        .collect()
}

/// 開発用の文字列のうち、`bytes` に（ASCII か UTF-16LE で）入っているもの
pub fn find_dev_strings(bytes: &[u8]) -> Vec<&'static str> {
    DEV_STRINGS
        .iter()
        .copied()
        .filter(|word| contains(bytes, word.as_bytes()) || contains(bytes, &utf16le(word)))
        .collect()
}

/// 測定ツールの印のうち、`bytes` に（ASCII か UTF-16LE で）入っているもの
pub fn find_probe(bytes: &[u8]) -> Vec<&'static str> {
    PROBE_MARKS
        .iter()
        .copied()
        .filter(|word| contains(bytes, word.as_bytes()) || contains(bytes, &utf16le(word)))
        .collect()
}

/// llama.cpp の印のうち、`bytes` に入っているもの
pub fn find_llama(bytes: &[u8]) -> Vec<&'static str> {
    LLAMA_MARKS
        .iter()
        .copied()
        .filter(|word| contains(bytes, word.as_bytes()))
        .collect()
}

/// 動的な C ランタイムの DLL 名（`vcruntime140.dll` など）で、`bytes` に（大文字小文字を区別せず）入っているもの。
/// 名前の前置きに続く名前の文字が `.dll` で終わるときだけ数える（ほかの文字列の一部には当たらない）
pub fn find_dynamic_crt(bytes: &[u8]) -> Vec<String> {
    find_dll_names(bytes, DYNAMIC_CRT)
}

/// 通信の DLL の名前（`ws2_32.dll` など）で、`bytes` に入っているもの（探し方は `find_dynamic_crt` と同じ）
pub fn find_network_dll(bytes: &[u8]) -> Vec<String> {
    find_dll_names(bytes, NETWORK_DLLS)
}

fn find_dll_names(bytes: &[u8], prefixes: &[&str]) -> Vec<String> {
    let is_name_byte = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.');
    let mut found: Vec<String> = Vec::new();
    for prefix in prefixes {
        let needle = prefix.as_bytes();
        if bytes.len() < needle.len() {
            continue;
        }
        for i in 0..=bytes.len() - needle.len() {
            if !bytes[i..i + needle.len()].eq_ignore_ascii_case(needle) {
                continue;
            }
            // 名前の途中から始まる当たり（`xvcomp...`）は数えない
            if i > 0 && is_name_byte(bytes[i - 1]) {
                continue;
            }
            let run_end = bytes[i..]
                .iter()
                .take(64)
                .position(|&b| !is_name_byte(b))
                .unwrap_or((bytes.len() - i).min(64));
            let token = &bytes[i..i + run_end];
            let lower = String::from_utf8_lossy(token).to_ascii_lowercase();
            if let Some(end) = lower.find(".dll") {
                let name = lower[..end + 4].to_string();
                if !found.contains(&name) {
                    found.push(name);
                }
            }
        }
    }
    found
}

/// 取得の印のうち、`bytes` に（ASCII か UTF-16LE で）入っているもの
pub fn find_fetch_marks(bytes: &[u8]) -> Vec<&'static str> {
    FETCH_MARKS
        .iter()
        .copied()
        .filter(|mark| contains_ascii_or_utf16le(bytes, mark))
        .collect()
}

pub(super) fn contains_ascii_or_utf16le(bytes: &[u8], word: &str) -> bool {
    contains(bytes, word.as_bytes()) || contains(bytes, &utf16le(word))
}

fn utf16le(word: &str) -> Vec<u8> {
    word.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

pub(super) fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    find(haystack, needle, false)
}

/// 同梱データの 1 項目（基点からの相対パス。区切りは `/`）
pub(super) struct WalkEntry {
    pub(super) rel: String,
    pub(super) path: PathBuf,
    pub(super) kind: WalkKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WalkKind {
    File,
    Dir,
    Symlink,
}

impl WalkEntry {
    pub(super) fn name(&self) -> &str {
        self.rel.rsplit('/').next().unwrap_or(&self.rel)
    }
}

/// `root` の下の全項目（シンボリックリンクはたどらない）。読めないところがあれば Err（通さない）
pub(super) fn walk_entries(root: &Path) -> Result<Vec<WalkEntry>, String> {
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
                WalkKind::Symlink
            } else if meta.is_dir() {
                pending.push((path.clone(), rel.clone()));
                WalkKind::Dir
            } else {
                WalkKind::File
            };
            entries.push(WalkEntry { rel, path, kind });
        }
    }
    entries.sort_by(|a, b| a.rel.cmp(&b.rel));
    Ok(entries)
}

/// 同梱データのディレクトリ（`data/`）の共通検査（ADR 0080 §3.1・§4・§11）。
/// 問題文の一覧と、配置内の全ファイル項目を返す（macOS は続けて署名封印を照らす）
pub(super) fn check_bundled_data_dir(
    data: &Path,
    pinned: &Pinned<'_>,
    require_notices: bool,
) -> Result<(Vec<String>, Vec<WalkEntry>), String> {
    if !data.is_dir() {
        return Ok((
            vec![format!(
                "{}: 同梱のデータの場所がありません（配る物は辞書とモデルを同梱する。ADR 0080 §0）",
                data.display()
            )],
            Vec::new(),
        ));
    }
    let mut problems = Vec::new();
    let entries = walk_entries(data)?;
    for entry in &entries {
        if let Some(problem) = data_entry_problem(entry, pinned) {
            problems.push(format!("{}: {problem}", entry.path.display()));
        }
    }
    for name in macos::DICT_REQUIRED {
        let rel = format!("{DICT_DIR}/{name}");
        if !entries
            .iter()
            .any(|e| e.rel == rel && e.kind == WalkKind::File)
        {
            problems.push(format!("{}: 辞書がありません", at(data, &rel).display()));
        }
    }
    let model = at(data, &format!("{MODELS_DIR}/{}", pinned.model_file));
    match model.is_file() {
        false => problems.push(format!("{}: モデルがありません", model.display())),
        true => {
            let got = sha256_file(&model)
                .map_err(|e| format!("{} を読めません: {e}", model.display()))?;
            if got != pinned.model_sha256 {
                problems.push(format!(
                    "{}: モデルの sha256 が表の値と違います（{got}。表は {}。resource/src/models.rs）",
                    model.display(),
                    pinned.model_sha256
                ));
            }
        }
    }
    if require_notices {
        let notice = at(data, "NOTICE.txt");
        if !entries
            .iter()
            .any(|e| e.rel == "NOTICE.txt" && e.kind == WalkKind::File)
        {
            problems.push(format!("{}: NOTICE.txt がありません", notice.display()));
        }
        let has_license = entries
            .iter()
            .any(|e| e.rel.starts_with("licenses/") && e.kind == WalkKind::File);
        if !has_license {
            problems.push(format!(
                "{}: licenses の中にライセンス表記ファイルがありません",
                at(data, "licenses").display()
            ));
        }
    }
    Ok((problems, entries))
}

fn data_entry_problem(entry: &WalkEntry, pinned: &Pinned<'_>) -> Option<String> {
    if entry.kind == WalkKind::Symlink {
        return Some("同梱のデータにシンボリックリンクを置かない".to_owned());
    }
    let parts: Vec<&str> = entry.rel.split('/').collect();
    let allowed = match (parts.as_slice(), entry.kind) {
        ([dir], WalkKind::Dir) => DATA_TOP_DIRS.contains(dir),
        ([file], WalkKind::File) => DATA_TOP_FILES.contains(file),
        ([DICT_DIR, file], WalkKind::File) => {
            macos::DICT_REQUIRED.contains(file) || macos::DICT_OPTIONAL.contains(file)
        }
        ([MODELS_DIR, file], WalkKind::File) => *file == pinned.model_file,
        (["licenses", ..], _) => true,
        _ => false,
    };
    (!allowed).then(|| {
        format!(
            "同梱のデータに置く物ではありません（{DICT_DIR}/ の {}、{MODELS_DIR}/{}、{}、licenses/ だけ）",
            macos::DICT_REQUIRED
                .iter()
                .chain(macos::DICT_OPTIONAL)
                .copied()
                .collect::<Vec<_>>()
                .join("・"),
            pinned.model_file,
            DATA_TOP_FILES.join("・")
        )
    })
}

/// 相対パス（区切りは `/`）を、OS のパスにする
pub(super) fn at(root: &Path, relative: &str) -> PathBuf {
    relative
        .split('/')
        .filter(|part| !part.is_empty())
        .fold(root.to_path_buf(), |path, part| path.join(part))
}

fn find(haystack: &[u8], needle: &[u8], ignore_case: bool) -> bool {
    let Some(&first) = needle.first() else {
        return true;
    };
    let eq = |a: u8, b: u8| {
        if ignore_case {
            a.eq_ignore_ascii_case(&b)
        } else {
            a == b
        }
    };
    if haystack.len() < needle.len() {
        return false;
    }
    let last_start = haystack.len() - needle.len();
    (0..=last_start).any(|i| {
        eq(haystack[i], first)
            && haystack[i..i + needle.len()]
                .iter()
                .zip(needle)
                .all(|(&a, &b)| eq(a, b))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_binary_passes() {
        let bytes = b"MZ\x90\x00 KERNEL32.dll ntdll.dll some text";
        assert!(find_dev_strings(bytes).is_empty());
        assert!(find_dynamic_crt(bytes).is_empty());
    }

    #[test]
    fn ascii_and_wide_dev_strings_are_found() {
        let mut bytes = b"xx IKARI_USER_DIR yy".to_vec();
        bytes.extend(utf16le("latency.on"));
        assert_eq!(find_dev_strings(&bytes), ["IKARI_USER_DIR", "latency.on"]);
    }

    #[test]
    fn llama_marks_are_found() {
        assert!(find_llama(b"MZ plain engine").is_empty());
        assert_eq!(
            find_llama(b"..llama_model_load_from_file..ggml_backend_load.."),
            ["llama_model_load", "ggml_backend"]
        );
        let problems = check_bytes(Path::new("e.exe"), b"llama_model_load_from_file");
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn probe_marks_are_found() {
        assert!(find_probe(b"MZ ikari-engine-host").is_empty());
        let mut bytes = b"..ikari_npu_probe::main..".to_vec();
        bytes.extend(utf16le("openvino_c.dll"));
        assert_eq!(find_probe(&bytes), ["ikari_npu_probe", "openvino_c"]);
        assert_eq!(check_bytes(Path::new("t.dll"), b"ikari-npu-probe").len(), 1);
    }

    #[test]
    fn dynamic_crt_is_found_ignoring_case() {
        let bytes = b"\0VCRUNTIME140.dll\0api-ms-win-crt-runtime-l1-1-0.dll\0";
        assert_eq!(
            find_dynamic_crt(bytes),
            ["vcruntime140.dll", "api-ms-win-crt-runtime-l1-1-0.dll"]
        );
    }

    #[test]
    fn dll_names_only_not_other_strings_that_contain_the_prefix() {
        // 名前の一部にたまたま当たる文字列や、`.dll` で終わらない語は数えない
        let bytes = b"\0vcompare\0 the msvcrt-like word\0 concrete\0 xvcomp140.dll\0";
        assert!(
            find_dynamic_crt(bytes).is_empty(),
            "{:?}",
            find_dynamic_crt(bytes)
        );
        assert_eq!(find_dynamic_crt(b"\0VCOMP140.DLL\0"), ["vcomp140.dll"]);
        assert_eq!(find_dynamic_crt(b"\0msvcp140_1.dll\0"), ["msvcp140_1.dll"]);
    }

    #[test]
    fn network_dlls_are_found_ignoring_case() {
        let bytes =
            b"\0WS2_32.dll\0winhttp.dll\0WinInet.DLL\0dnsapi.dll\0secur32.dll\0websocket.dll\0";
        assert_eq!(
            find_network_dll(bytes),
            [
                "ws2_32.dll",
                "winhttp.dll",
                "wininet.dll",
                "dnsapi.dll",
                "websocket.dll",
                "secur32.dll"
            ]
        );
        assert!(find_network_dll(b"\0KERNEL32.dll\0 the winhttp word\0 xws2_32.dll\0").is_empty());
    }

    #[test]
    fn only_the_data_child_may_import_network_dlls() {
        let bytes = b"MZ WS2_32.dll secur32.dll";
        assert_eq!(
            check_bytes(Path::new("ikari-engine-host.exe"), bytes).len(),
            2
        );
        assert!(check_bytes(Path::new("stage/IKARI-DATA.exe"), bytes).is_empty());
        assert_eq!(check_bytes(Path::new("data.exe"), bytes).len(), 2);
    }

    #[test]
    fn short_haystack_and_boundaries() {
        assert!(!contains(b"abc", b"abcd"));
        assert!(contains(b"abc", b"bc"));
        assert!(contains(b"abc", b""));
    }

    #[test]
    fn problems_name_the_file() {
        let problems = check_bytes(Path::new("a.dll"), b"--data-dir msvcp140.dll");
        assert_eq!(problems.len(), 2);
        assert!(problems.iter().all(|p| p.starts_with("a.dll")));
    }

    #[test]
    fn edition_requires_stage_or_macos_app() {
        use clap::Parser;

        #[derive(Parser)]
        struct Wrapper {
            #[command(flatten)]
            args: Args,
        }

        // --stage や --macos-app だけなら --edition 必須で落ちる
        assert!(Wrapper::try_parse_from(["scan-product", "--stage", "s"]).is_err());
        assert!(Wrapper::try_parse_from(["scan-product", "--macos-app", "a"]).is_err());
        // 両方とも --edition があれば通る
        assert!(
            Wrapper::try_parse_from(["scan-product", "--stage", "s", "--edition", "offline"])
                .is_ok()
        );
        // --edition だけをファイル引数に渡しても run が断る
        let parsed =
            Wrapper::try_parse_from(["scan-product", "--edition", "normal", "a.exe"]).unwrap();
        assert!(run(parsed.args).is_err());
    }
}
