//! `cargo xtask scan-product --stage <フォルダ> --edition normal|offline`: インストーラに入れる前の、配置の形
//! （ADR 0067 §3.1、ADR 0080 §7.4）に並べたフォルダの検査。
//! インストーラ（`windows/installer/ikari.iss`）は、このフォルダの中身をそのまま入れるので、入れる物の全部にここで検査を効かせる。
//!   - あるべきファイルがあること（エンジン、LM の子と llama の DLL、Vulkan のバックエンド、候補窓、設定画面、通常版は取得の子、TIP とリソース、helper、ライセンス、同梱データ）
//!   - ikari の Rust の製品（エンジン、helper、通常版の取得の子、TIP、候補窓と設定画面の核）に、`scan-product` の検査の全部を効かせる
//!   - LM の子は、開発用の文字列と測定ツールの印だけを見る（llama.cpp と動的な C ランタイムは入っていて正しい。ADR 0067 §4.4・§4.5）
//!   - 直下の exe は決まった名前だけ（評価ツールや開発用の exe を入れない）。直下の DLL に ikari の DLL を置かない
//!     （`ikari.iss` は直下の `*.dll` をすべてインストール先の直下に入れる）。`tip\` には TIP の DLL とリソースだけ
//!   - 測定ツール（`tools/npu-probe`。ADR 0075 §4）の名前のファイルが、どこにも無いこと
//!   - 版の検査（ADR 0080 §7.4）: 通常版は `ikari-data.exe` と取得の印・設定画面の核の `online` の印があること。
//!     オフライン版は `ikari-data` の実行ファイルがどこにも無く、実行ファイル・核の DLL・UI のアセンブリに取得の印が無いこと
//!   - 同梱のデータ（ADR 0080 §3.1・§4・§6）: 決まった名前のファイルだけがあり、モデルが表の sha256（`ikari_resource::ZENZ_SMALL_SHA256`）と合うこと
//!
//! 他社の部品（llama と ggml の DLL、.NET と Windows App SDK の一式）の中身は見ない（開発用の語の検査は ikari の口のためのもので、
//! 他社の DLL には当てはまらない。たとえば .NET の実行環境は `OutputDebugString` を呼ぶ）。

use std::path::Path;

use super::{
    DATA_NAME_MARK, Edition, FETCH_MARKS, LAUNCH_FETCH_MARK, PINNED, Pinned, at,
    check_bundled_data_dir, check_bytes, contains_ascii_or_utf16le, find_dev_strings,
    find_fetch_marks, find_probe, network_problems,
};

/// 取得の子
const DATA_EXE: &str = "ikari-data.exe";
const SETTINGS_CORE_DLL: &str = "settings/ikari_settings_core.dll";
const HELPER_EXE: &str = "ikari-setup-helper.exe";
/// どちらの版でも `scan-product` の検査を効かせる、ikari の Rust の製品（配置の形の中の相対パス。区切りは `/`）
const BASE_PRODUCT_FILES: &[&str] = &[
    "ikari-engine-host.exe",
    HELPER_EXE,
    "tip/ikari_tip.dll",
    "candidate/ikari_candidate.dll",
    SETTINGS_CORE_DLL,
];
/// C# のマネージドアセンブリ（あれば取得の印が無いことを調べる）
const UI_ASSEMBLIES: &[&str] = &[
    "candidate/ikari-candidate.dll",
    "settings/ikari-settings.dll",
];
/// LM の子。開発用の文字列と測定ツールの印だけを見る
const LM_CHILD: &str = "ikari-lm-host.exe";
/// あるべきもの（中身はここでは見ない）
const REQUIRED_FILES: &[&str] = &[
    "candidate/ikari-candidate.exe",
    "settings/ikari-settings.exe",
    "LICENSE",
    "NOTICE",
    "THIRD_PARTY_NOTICES.md",
    "THIRD_PARTY_LICENSES_RUST.md",
];
/// あるべきフォルダ（TIP が DLL の隣の `resources` を読む。windows/tip/src/deploy.rs）
const REQUIRED_DIRS: &[&str] = &["tip/resources/keymap"];
/// 1 つ以上あるべきもの（フォルダ、名前の前置き、名前の後置き）。LM の子は llama の DLL と、Vulkan のバックエンドを読む（ADR 0059）
const REQUIRED_PATTERNS: &[(&str, &str, &str)] =
    &[("", "llama", ".dll"), ("backends", "ggml-vulkan", ".dll")];
/// 直下に置いてよい exe（通常版）
const TOP_LEVEL_EXES_NORMAL: &[&str] = &["ikari-engine-host.exe", HELPER_EXE, DATA_EXE, LM_CHILD];
/// 直下に置いてよい exe（オフライン版）
const TOP_LEVEL_EXES_OFFLINE: &[&str] = &["ikari-engine-host.exe", HELPER_EXE, LM_CHILD];
/// 直下に置いてよい DLL の名前の前置き（llama.cpp と ggml の部品だけ。ikari の DLL は各フォルダに置く）
const TOP_LEVEL_DLL_PREFIXES: &[&str] = &["llama", "ggml"];
/// サブフォルダに置いてよい exe（配置の形の中の小文字の相対パス。.NET の自己完結の配布が持つ `createdump.exe` と、
/// Windows App SDK の自己完結の出力が持つ `RestartAgent.exe`（通知の再起動の部品。microsoft/WindowsAppSDK#3843）を含む）
const SUBDIR_EXES: &[&str] = &[
    "candidate/ikari-candidate.exe",
    "candidate/createdump.exe",
    "candidate/restartagent.exe",
    "settings/ikari-settings.exe",
    "settings/createdump.exe",
    "settings/restartagent.exe",
];
/// 直下の DLL に使ってはいけない名前の前置き（ikari の DLL は、それぞれのフォルダに置く）
const TOP_LEVEL_DLL_FORBIDDEN_PREFIX: &str = "ikari";
/// `tip\` の直下に置いてよいもの
const TIP_DIR: &str = "tip";
const TIP_ENTRIES: &[&str] = &["ikari_tip.dll", "resources"];
const DATA_DIR: &str = "data";
/// どこにも置いてはいけない名前（大文字小文字を区別しない部分の一致）。測定ツール（ADR 0075 §4）
const FORBIDDEN_NAME_PARTS: &[&str] = &["npu-probe", "npu_probe", "openvino"];

/// 配置の形のフォルダの問題の文を返す（空なら合格）
pub fn check_stage(stage: &Path, edition: Edition) -> Result<Vec<String>, String> {
    check_stage_with(stage, edition, &PINNED)
}

fn check_stage_with(
    stage: &Path,
    edition: Edition,
    pinned: &Pinned<'_>,
) -> Result<Vec<String>, String> {
    if !stage.is_dir() {
        return Err(format!("{} はフォルダではありません", stage.display()));
    }
    let mut problems = Vec::new();
    for relative in BASE_PRODUCT_FILES {
        let path = at(stage, relative);
        match std::fs::read(&path) {
            Ok(bytes) => {
                problems.extend(check_bytes(&path, &bytes));
                problems.extend(edition_binary_problems(&path, relative, &bytes, edition));
            }
            Err(e) => problems.push(format!("{}: ありません（{e}）", path.display())),
        }
    }
    if edition == Edition::Normal {
        let data_path = at(stage, DATA_EXE);
        match std::fs::read(&data_path) {
            Ok(bytes) => {
                problems.extend(check_bytes(&data_path, &bytes));
                problems.extend(normal_data_exe_problems(&data_path, &bytes));
            }
            Err(e) => problems.push(format!(
                "{}: 通常版に取得の子（{DATA_EXE}）がありません（{e}。ADR 0080 §7.3）",
                data_path.display()
            )),
        }
    }
    let lm = at(stage, LM_CHILD);
    match std::fs::read(&lm) {
        Ok(bytes) => {
            problems.extend(check_lm_child(&lm, &bytes));
            problems.extend(edition_binary_problems(&lm, LM_CHILD, &bytes, edition));
        }
        Err(e) => problems.push(format!("{}: ありません（{e}）", lm.display())),
    }
    for relative in UI_ASSEMBLIES {
        let path = at(stage, relative);
        if path.is_file()
            && let Ok(bytes) = std::fs::read(&path)
        {
            problems.extend(edition_binary_problems(&path, relative, &bytes, edition));
        }
    }
    for relative in REQUIRED_FILES {
        let path = at(stage, relative);
        if !path.is_file() {
            problems.push(format!("{}: ありません", path.display()));
        }
    }
    for relative in REQUIRED_DIRS {
        let path = at(stage, relative);
        if !path.is_dir() {
            problems.push(format!("{}: フォルダがありません", path.display()));
        }
    }
    for (dir, prefix, suffix) in REQUIRED_PATTERNS {
        let names = file_names(&at(stage, dir));
        if !names.iter().any(|n| matches(n, prefix, suffix)) {
            problems.push(format!(
                "{}: {prefix}*{suffix} がありません",
                at(stage, dir).display()
            ));
        }
    }
    problems.extend(top_level_problems(stage, edition));
    problems.extend(tip_dir_problems(stage));
    problems.extend(forbidden_names(stage, edition));
    let (data_problems, _) = check_bundled_data_dir(&stage.join(DATA_DIR), pinned, true)?;
    problems.extend(data_problems);
    Ok(problems)
}

/// 通常版の `ikari-data.exe` が、期待の取得の印をすべて持つこと（印の表が空振りしていないことの確かめ）
fn normal_data_exe_problems(path: &Path, bytes: &[u8]) -> Vec<String> {
    let mut problems = Vec::new();
    let seen = find_fetch_marks(bytes);
    for mark in FETCH_MARKS.iter().filter(|m| !seen.contains(m)) {
        problems.push(format!(
            "{}: 通常版の {DATA_EXE} に取得の印 `{mark}` がありません（印の表が古く、オフライン版の検査が空振りしうる）",
            path.display()
        ));
    }
    if !contains_ascii_or_utf16le(bytes, LAUNCH_FETCH_MARK) {
        problems.push(format!(
            "{}: 通常版の {DATA_EXE} に取得の印 `{LAUNCH_FETCH_MARK}` がありません（印の表が古い）",
            path.display()
        ));
    }
    problems
}

/// `ikari-data.exe` 以外の各バイナリに、版に応じた取得の印が入っていないか（通常版の設定画面の核は `online` の印が必須）
fn edition_binary_problems(
    path: &Path,
    relative: &str,
    bytes: &[u8],
    edition: Edition,
) -> Vec<String> {
    let mut problems = Vec::new();
    for mark in find_fetch_marks(bytes) {
        problems.push(format!(
            "{}: 取得の印 `{mark}` が入っています（通信の部品は {DATA_EXE} だけ。ADR 0080 §7.4）",
            path.display()
        ));
    }
    let has_launch_mark = contains_ascii_or_utf16le(bytes, LAUNCH_FETCH_MARK);
    let has_data_name = contains_ascii_or_utf16le(bytes, DATA_NAME_MARK);
    match (edition, relative) {
        (Edition::Normal, SETTINGS_CORE_DLL) => {
            if !has_launch_mark {
                problems.push(format!(
                    "{}: 通常版の設定画面の核に取得の印 `{LAUNCH_FETCH_MARK}` がありません（`online` の feature が付いていません）",
                    path.display()
                ));
            }
            if !contains_ascii_or_utf16le(bytes, DATA_EXE) {
                problems.push(format!(
                    "{}: 通常版の設定画面の核に `{DATA_EXE}` がありません（`online` の feature が付いていません）",
                    path.display()
                ));
            }
        }
        (Edition::Offline, SETTINGS_CORE_DLL) => {
            if has_launch_mark {
                problems.push(format!(
                    "{}: オフライン版の設定画面の核に取得の印 `{LAUNCH_FETCH_MARK}` が入っています（`online` の feature が付いている。ADR 0080 §7.4）",
                    path.display()
                ));
            }
            if has_data_name {
                problems.push(format!(
                    "{}: オフライン版の設定画面の核に `{DATA_NAME_MARK}` が入っています（`online` の feature が付いている。ADR 0080 §7.4）",
                    path.display()
                ));
            }
        }
        (_, _) => {
            if has_launch_mark {
                problems.push(format!(
                    "{}: 取得の印 `{LAUNCH_FETCH_MARK}` が入っています（ADR 0080 §7.4）",
                    path.display()
                ));
            }
            // `ikari-setup-helper.exe` は停止対象（STOP_CHILD_EXES）として `ikari-data.exe` の文字列を意図して持つ
            if relative != HELPER_EXE && has_data_name {
                problems.push(format!(
                    "{}: `{DATA_NAME_MARK}` の文字列が入っています（ADR 0080 §7.4）",
                    path.display()
                ));
            }
        }
    }
    problems
}

/// LM の子の検査（開発用の文字列、測定ツールの印、通信の DLL）
fn check_lm_child(path: &Path, bytes: &[u8]) -> Vec<String> {
    let dev = find_dev_strings(bytes).into_iter().map(|word| {
        format!(
            "{}: 開発用の文字列 `{word}` が入っています（LM の子を feature `dev-knobs` つきで作っています）",
            path.display()
        )
    });
    let probe = find_probe(bytes).into_iter().map(|word| {
        format!(
            "{}: 測定ツールの印 `{word}` が入っています（tools/npu-probe は製品に入れない。ADR 0075 §4）",
            path.display()
        )
    });
    dev.chain(probe)
        .chain(network_problems(path, bytes))
        .collect()
}

/// 直下の exe と DLL の名前
fn top_level_problems(stage: &Path, edition: Edition) -> Vec<String> {
    let allowed_exes = match edition {
        Edition::Normal => TOP_LEVEL_EXES_NORMAL,
        Edition::Offline => TOP_LEVEL_EXES_OFFLINE,
    };
    let mut problems = Vec::new();
    for name in file_names(stage) {
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".exe") && !allowed_exes.contains(&lower.as_str()) {
            // オフライン版の `ikari-data.exe` は `forbidden_names` が専用の理由で落とす
            if edition == Edition::Offline && lower == DATA_EXE {
                continue;
            }
            problems.push(format!(
                "{}: 直下に置いてよい exe ではありません（{}）",
                stage.join(&name).display(),
                allowed_exes.join("、")
            ));
        }
        if lower.ends_with(".dll") && lower.starts_with(TOP_LEVEL_DLL_FORBIDDEN_PREFIX) {
            problems.push(format!(
                "{}: ikari の DLL は直下に置かない（インストール先の直下に入ってしまう）",
                stage.join(&name).display()
            ));
        } else if lower.ends_with(".dll")
            && !TOP_LEVEL_DLL_PREFIXES.iter().any(|p| lower.starts_with(p))
        {
            problems.push(format!(
                "{}: 直下に置いてよい DLL ではありません（{} で始まる名前だけ）",
                stage.join(&name).display(),
                TOP_LEVEL_DLL_PREFIXES.join("、")
            ));
        }
    }
    problems
}

/// `tip\` には、TIP の DLL とリソースだけ
fn tip_dir_problems(stage: &Path) -> Vec<String> {
    let dir = stage.join(TIP_DIR);
    entry_names(&dir)
        .into_iter()
        .filter(|name| !TIP_ENTRIES.contains(&name.as_str()))
        .map(|name| {
            format!(
                "{}: tip には {} だけを置く",
                dir.join(name).display(),
                TIP_ENTRIES.join("、")
            )
        })
        .collect()
}

/// どこにも置いてはいけない名前のファイルとフォルダ（測定ツールの部品、`.pdb`、オフライン版の `ikari-data`）と、サブフォルダの余分な exe
fn forbidden_names(stage: &Path, edition: Edition) -> Vec<String> {
    let mut problems = Vec::new();
    let mut pending = vec![stage.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let lower = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if edition == Edition::Offline && (lower == DATA_EXE || lower == DATA_NAME_MARK) {
                problems.push(format!(
                    "{}: オフライン版の stage に取得の子（{DATA_NAME_MARK}）があります（ADR 0080 §7.3・§7.4）",
                    path.display()
                ));
            }
            if let Some(part) = FORBIDDEN_NAME_PARTS.iter().find(|p| lower.contains(*p)) {
                problems.push(format!(
                    "{}: 測定ツールの部品（名前に `{part}`）は製品に入れない（ADR 0075 §4）",
                    path.display()
                ));
            }
            if lower.ends_with(".pdb") {
                problems.push(format!(
                    "{}: デバッグ情報（.pdb）は製品に入れない",
                    path.display()
                ));
            }
            if path.is_file() && lower.ends_with(".exe") && dir != stage {
                let relative = path
                    .strip_prefix(stage)
                    .map(|r| r.to_string_lossy().replace('\\', "/").to_ascii_lowercase())
                    .unwrap_or_default();
                if !SUBDIR_EXES.contains(&relative.as_str()) {
                    problems.push(format!(
                        "{}: サブフォルダに置いてよい exe ではありません（{}）",
                        path.display(),
                        SUBDIR_EXES.join("、")
                    ));
                }
            }
            if path.is_dir() {
                pending.push(path);
            }
        }
    }
    problems.sort();
    problems
}

/// フォルダの直下のファイルの名前（無ければ空）
fn file_names(dir: &Path) -> Vec<String> {
    names(dir, true)
}

/// フォルダの直下の項目（ファイルとフォルダ）の名前（無ければ空）
fn entry_names(dir: &Path) -> Vec<String> {
    names(dir, false)
}

fn names(dir: &Path, files_only: bool) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter(|e| !files_only || e.path().is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// 名前が前置きと後置きに合うか（大文字小文字を区別しない）
fn matches(name: &str, prefix: &str, suffix: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with(prefix) && lower.ends_with(suffix)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::data::sha256::sha256_file;
    use crate::scan::macos::DICT_REQUIRED;
    use crate::scan::utf16le;

    const CLEAN: &[u8] = b"MZ\x90\x00 KERNEL32.dll ntdll.dll";
    const DATA_CHILD_BODY: &[u8] =
        b"MZ WS2_32.dll ureq/3 HTTPS_PROXY https://github.com/x/y/releases/latest version-check";
    const SETTINGS_CORE_ONLINE: &[u8] = b"MZ ikari-data.exe version-check";
    const MODEL_FILE: &str = "model.gguf";

    struct FakeStage {
        dir: tempfile::TempDir,
        model_sha: String,
    }

    impl FakeStage {
        fn path(&self) -> &Path {
            self.dir.path()
        }

        fn pinned(&self) -> Pinned<'_> {
            Pinned {
                model_file: MODEL_FILE,
                model_sha256: &self.model_sha,
            }
        }
    }

    fn write(stage: &Path, relative: &str, bytes: &[u8]) {
        let path = at(stage, relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    /// 合格する配置の形（版ごと）
    fn good_stage(edition: Edition) -> FakeStage {
        let dir = tempfile::tempdir().unwrap();
        let stage = dir.path();
        for relative in BASE_PRODUCT_FILES.iter().chain(REQUIRED_FILES) {
            write(stage, relative, CLEAN);
        }
        // helper は停止対象（STOP_CHILD_EXES）として `ikari-data.exe` の文字列をどちらの版でも持つ
        write(stage, HELPER_EXE, b"MZ ikari-data.exe");
        if edition == Edition::Normal {
            write(stage, DATA_EXE, DATA_CHILD_BODY);
            write(stage, SETTINGS_CORE_DLL, SETTINGS_CORE_ONLINE);
        }
        // LM の子は llama.cpp と動的な C ランタイムを持ってよい
        write(stage, LM_CHILD, b"MZ llama.dll VCRUNTIME140.dll");
        write(stage, "llama.dll", b"llama_model_load ggml_backend");
        write(stage, "ggml-base.dll", CLEAN);
        write(stage, "backends/ggml-vulkan.dll", CLEAN);
        write(stage, "backends/ggml-cpu-haswell.dll", CLEAN);
        write(stage, "tip/resources/keymap/ms-ime.tsv", b"a\tb\n");
        write(stage, "candidate/coreclr.dll", b"OutputDebugStringW");
        write(stage, "candidate/ikari-candidate.dll", CLEAN);
        write(stage, "settings/ikari-settings.dll", CLEAN);
        // Windows App SDK の自己完結の出力の部品（名前の大文字小文字は問わない）
        write(stage, "candidate/RestartAgent.exe", CLEAN);
        write(stage, "settings/RestartAgent.exe", CLEAN);
        for name in DICT_REQUIRED.iter().chain(&["BUILD_INFO"]) {
            write(stage, &format!("data/dict/{name}"), b"dict");
        }
        write(
            stage,
            &format!("data/models/{MODEL_FILE}"),
            b"fake-model-payload",
        );
        write(stage, "data/NOTICE.txt", b"notice");
        write(stage, "data/licenses/APACHE-2.0.txt", b"license");
        let model_sha = sha256_file(&at(stage, &format!("data/models/{MODEL_FILE}"))).unwrap();
        FakeStage { dir, model_sha }
    }

    fn problems(fake: &FakeStage, edition: Edition) -> Vec<String> {
        check_stage_with(fake.path(), edition, &fake.pinned()).unwrap()
    }

    #[test]
    fn good_stages_pass_for_both_editions() {
        for edition in [Edition::Normal, Edition::Offline] {
            let fake = good_stage(edition);
            assert_eq!(
                problems(&fake, edition),
                Vec::<String>::new(),
                "{edition:?}"
            );
        }
    }

    #[test]
    fn normal_stage_checked_as_offline_fails() {
        let fake = good_stage(Edition::Normal);
        let found = problems(&fake, Edition::Offline);
        assert!(
            found
                .iter()
                .any(|p| p.contains("オフライン版の stage に取得の子（ikari-data）があります")),
            "{found:?}"
        );
        assert!(
            found
                .iter()
                .any(|p| p.contains("取得の印 `version-check` が入っています")),
            "{found:?}"
        );
        assert!(
            found
                .iter()
                .any(|p| p.contains("`ikari-data` が入っています")),
            "{found:?}"
        );
    }

    #[test]
    fn offline_stage_with_renamed_data_exe_or_fetch_marks_fails() {
        let fake = good_stage(Edition::Offline);
        write(fake.path(), "settings/ikari-data.exe", CLEAN);
        let found = problems(&fake, Edition::Offline);
        assert!(
            found
                .iter()
                .any(|p| p.contains("オフライン版の stage に取得の子")),
            "{found:?}"
        );

        let fake = good_stage(Edition::Offline);
        write(
            fake.path(),
            "settings/ikari-settings.dll",
            &utf16le("https://github.com/x/y/releases/latest"),
        );
        let found = problems(&fake, Edition::Offline);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("取得の印 `/releases/latest`"));

        let fake = good_stage(Edition::Offline);
        write(fake.path(), "candidate/ikari-candidate.dll", b"ureq/3");
        let found = problems(&fake, Edition::Offline);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("取得の印 `ureq`"));
    }

    #[test]
    fn normal_stage_missing_data_exe_or_marks_fails() {
        let fake = good_stage(Edition::Normal);
        std::fs::remove_file(at(fake.path(), DATA_EXE)).unwrap();
        let found = problems(&fake, Edition::Normal);
        assert!(
            found
                .iter()
                .any(|p| p.contains("通常版に取得の子（ikari-data.exe）がありません")),
            "{found:?}"
        );

        let fake = good_stage(Edition::Normal);
        write(
            fake.path(),
            DATA_EXE,
            b"MZ WS2_32.dll ureq/3 https://github.com/x/y/releases/latest version-check",
        );
        let found = problems(&fake, Edition::Normal);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("取得の印 `HTTPS_PROXY` がありません"));

        let fake = good_stage(Edition::Normal);
        write(fake.path(), SETTINGS_CORE_DLL, CLEAN);
        let found = problems(&fake, Edition::Normal);
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(
            found
                .iter()
                .any(|p| p.contains("`online` の feature が付いていません"))
        );
    }

    #[test]
    fn missing_or_invalid_bundled_data_fails() {
        let fake = good_stage(Edition::Offline);
        std::fs::remove_file(at(fake.path(), "data/dict/vectors.bin")).unwrap();
        let found = problems(&fake, Edition::Offline);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("辞書がありません"));

        let fake = good_stage(Edition::Offline);
        write(
            fake.path(),
            &format!("data/models/{MODEL_FILE}"),
            b"wrong-model",
        );
        let found = problems(&fake, Edition::Offline);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("モデルの sha256 が表の値と違います"));

        let fake = good_stage(Edition::Offline);
        std::fs::remove_file(at(fake.path(), "data/NOTICE.txt")).unwrap();
        let found = problems(&fake, Edition::Offline);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("NOTICE.txt がありません"));

        let fake = good_stage(Edition::Offline);
        write(fake.path(), "data/dict/extra.bin", b"x");
        let found = problems(&fake, Edition::Offline);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("同梱のデータに置く物ではありません"));

        let fake = good_stage(Edition::Offline);
        std::fs::remove_dir_all(at(fake.path(), DATA_DIR)).unwrap();
        let found = problems(&fake, Edition::Offline);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("同梱のデータの場所がありません"));
    }

    #[test]
    fn a_missing_stage_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(check_stage(&dir.path().join("none"), Edition::Normal).is_err());
    }

    #[test]
    fn missing_files_are_reported() {
        let fake = good_stage(Edition::Normal);
        std::fs::remove_file(at(fake.path(), "settings/ikari-settings.exe")).unwrap();
        std::fs::remove_file(at(fake.path(), "tip/ikari_tip.dll")).unwrap();
        std::fs::remove_file(at(fake.path(), "backends/ggml-vulkan.dll")).unwrap();
        std::fs::remove_dir_all(at(fake.path(), "tip/resources")).unwrap();
        let found = problems(&fake, Edition::Normal);
        assert_eq!(found.len(), 4, "{found:?}");
    }

    #[test]
    fn product_files_get_every_check() {
        let fake = good_stage(Edition::Normal);
        write(fake.path(), HELPER_EXE, b"MZ ikari-data.exe msvcp140.dll");
        write(
            fake.path(),
            "candidate/ikari_candidate.dll",
            b"IKARI_USER_DIR",
        );
        let found = problems(&fake, Edition::Normal);
        assert_eq!(found.len(), 2, "{found:?}");
    }

    #[test]
    fn the_lm_child_must_not_have_dev_knobs() {
        let fake = good_stage(Edition::Normal);
        write(fake.path(), LM_CHILD, b"MZ llama.dll IKARI_LM_GPU");
        let found = problems(&fake, Edition::Normal);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("IKARI_LM_GPU"));
    }

    #[test]
    fn dev_tools_and_stray_dlls_are_rejected() {
        let fake = good_stage(Edition::Normal);
        write(fake.path(), "ikari-eval.exe", CLEAN);
        write(fake.path(), "ikari_tip.dll", CLEAN);
        write(fake.path(), "tip/ikari_tip.pdb", CLEAN);
        write(fake.path(), "backends/openvino_c.dll", CLEAN);
        let found = problems(&fake, Edition::Normal);
        assert_eq!(found.len(), 5, "{found:?}");
    }

    #[test]
    fn network_dlls_are_rejected_except_in_the_data_child() {
        let fake = good_stage(Edition::Normal);
        assert_eq!(problems(&fake, Edition::Normal), Vec::<String>::new());
        write(fake.path(), HELPER_EXE, b"MZ ikari-data.exe winhttp.dll");
        write(fake.path(), LM_CHILD, b"MZ llama.dll wininet.dll");
        write(fake.path(), "tip/ikari_tip.dll", b"MZ WS2_32.dll");
        let found = problems(&fake, Edition::Normal);
        assert_eq!(found.len(), 3, "{found:?}");
    }

    #[test]
    fn stray_dlls_exes_and_pdbs_are_rejected() {
        let fake = good_stage(Edition::Normal);
        write(fake.path(), "evil.dll", CLEAN);
        write(fake.path(), "candidate/other.exe", CLEAN);
        write(fake.path(), "candidate/createdump.exe", CLEAN);
        write(fake.path(), "backends/tool.exe", CLEAN);
        write(fake.path(), "candidate/app.pdb", CLEAN);
        let found = problems(&fake, Edition::Normal);
        assert_eq!(found.len(), 4, "{found:?}");
    }

    #[test]
    fn restart_agent_is_allowed_only_in_the_ui_folders() {
        let fake = good_stage(Edition::Normal);
        write(fake.path(), "candidate/evil.exe", CLEAN);
        write(fake.path(), "settings/evil.exe", CLEAN);
        write(fake.path(), "backends/RestartAgent.exe", CLEAN);
        let found = problems(&fake, Edition::Normal);
        assert_eq!(found.len(), 3, "{found:?}");
        assert!(found.iter().all(|f| !f.starts_with(&format!(
            "{}",
            at(fake.path(), "candidate/RestartAgent.exe").display()
        ))));
    }

    #[test]
    fn relative_paths_use_the_os_separator() {
        let path: PathBuf = at(Path::new("s"), "tip/ikari_tip.dll");
        assert_eq!(path, Path::new("s").join("tip").join("ikari_tip.dll"));
    }
}
