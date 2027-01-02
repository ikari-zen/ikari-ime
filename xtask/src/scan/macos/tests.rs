//! `macos.rs` のテスト。偽の束（Mach-O の先頭を持つ小さなファイル、署名の代わりの `CodeResources`）で、
//! 正しい束は通り、悪い束は理由の文つきで落ちることを確かめる

use super::*;

/// 64 ビットの Mach-O の先頭
const MACHO: &[u8] = &[0xcf, 0xfa, 0xed, 0xfe, 0x0c, 0x00, 0x00, 0x01];
const MODEL_FILE: &str = "model.gguf";
const SETTINGS_EXE: &str = "Contents/Helpers/IkariSettings.app/Contents/MacOS/IkariSettings";
const ENGINE_EXE: &str = "Contents/XPCServices/IkariEngine.xpc/Contents/MacOS/IkariEngine";
/// 偽の ikari-data の中身（取得の印の 3 つと、通常版の ikari-data にだけ許す OS の通信の部品）
const DATA_CHILD_BODY: &[u8] =
    b"ureq/2 HTTPS_PROXY https://github.com/x/y/releases/latest getaddrinfo SecTrust";

/// 偽の LM の子（reranker の形式を読むコードの印を持つ）
const RERANKER_HOST_BODY: &[u8] = b"reranker x: unknown format";

fn exe(body: &[u8]) -> Vec<u8> {
    [MACHO, body].concat()
}

fn write(root: &Path, relative: &str, bytes: &[u8]) {
    let path = at(root, relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

/// 偽の束（署名の代わりに、CodeResources にデータの鍵を書く）。通常版は取得の部品と、取得の印を持つ実行ファイルを置く
struct Fake {
    dir: tempfile::TempDir,
}

impl Fake {
    fn new(edition: Edition) -> Fake {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("ikari.app");
        write(&app, "Contents/Info.plist", b"<plist/>");
        write(&app, "Contents/MacOS/ikari", &exe(b"shell"));
        write(&app, ENGINE_EXE, &exe(b"engine"));
        write(
            &app,
            "Contents/XPCServices/IkariLMCage.xpc/Contents/MacOS/ikari-lm-cage",
            &exe(b"cage"),
        );
        // 配る束の LM の子は llama.cpp を持たない（Core ML の子。ADR 0089 §9）
        write(
            &app,
            "Contents/XPCServices/IkariLMCage.xpc/Contents/MacOS/ikari-lm-host",
            &exe(RERANKER_HOST_BODY),
        );
        write(&app, "Contents/Resources/keymap/ms-ime.tsv", b"a\tb\n");
        // 今の実物と同じく、取得の印は ikari-data にだけある（設定アプリは取得の核をリンクしていない）
        write(&app, SETTINGS_EXE, &exe(b"settings"));
        let mut app_seal = b"<key>files2</key>".to_vec();
        if edition == Edition::Normal {
            write(&app, DATA_HELPER, &exe(DATA_CHILD_BODY));
            app_seal.extend_from_slice(b"<key>Helpers/ikari-data</key>");
        }
        write(&app, APP_CODE_RESOURCES, &app_seal);
        let data = at(&app, DATA_REL);
        for name in DICT_REQUIRED.iter().chain(&["BUILD_INFO"]) {
            write(&data, &format!("dict/{name}"), b"dict");
        }
        write(
            &data,
            "NOTICE.txt",
            b"ikari-reranker CC BY-SA 4.0 modernbert-ja",
        );
        write(&data, "licenses/Apache-2.0.txt", b"license");
        let fake = Fake { dir };
        fake.reseal();
        fake
    }

    fn app(&self) -> PathBuf {
        self.dir.path().join("ikari.app")
    }

    fn data(&self) -> PathBuf {
        at(&self.app(), DATA_REL)
    }

    /// データの今のファイルを、すべてエンジンの署名に載せる（署名し直しに当たる）
    fn reseal(&self) {
        let mut seal = String::from("<plist><dict><key>files2</key><dict>");
        for entry in walk(&self.data())
            .unwrap()
            .iter()
            .filter(|e| e.kind == Kind::File)
        {
            seal.push_str(&format!("<key>{SEAL_KEY_PREFIX}{}</key><dict/>", entry.rel));
        }
        write(&self.app(), XPC_CODE_RESOURCES, seal.as_bytes());
    }

    fn check(&self, edition: Edition) -> Result<Vec<String>, String> {
        let pinned = Pinned {
            require_cage_models: false,
            check_layout: false,
        };
        check_with(&self.app(), edition, &pinned)
    }

    /// 置き場所の表の検査だけを入れた検査
    fn layout_problems(&self) -> Vec<String> {
        let pinned = Pinned {
            require_cage_models: false,
            check_layout: true,
        };
        check_with(&self.app(), Edition::Normal, &pinned).unwrap()
    }

    fn problems(&self, edition: Edition) -> Vec<String> {
        self.check(edition).unwrap()
    }
}

fn assert_one(found: &[String], want: &str) {
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains(want), "'{want}' を含まない: {found:?}");
}

#[test]
fn good_bundles_pass() {
    for edition in [Edition::Normal, Edition::Offline] {
        let fake = Fake::new(edition);
        assert_eq!(fake.problems(edition), Vec::<String>::new(), "{edition:?}");
    }
}

/// 配る束（本番の設定）は、檻役にモデルが無いと通らない（同じ偽の束が、同梱の要らない設定では通る）
#[test]
fn a_distribution_bundle_without_the_reranker_fails() {
    const { assert!(PINNED.require_cage_models) };
    let fake = Fake::new(Edition::Normal);
    let pinned = Pinned {
        require_cage_models: true,
        check_layout: false,
    };
    let problems = check_with(&fake.app(), Edition::Normal, &pinned).unwrap();
    assert_one(&problems, "製品のモデルがありません");
}

#[test]
fn not_a_bundle_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    assert!(check_macos_app(&dir.path().join("none.app"), Edition::Normal).is_err());
    assert!(check_macos_app(dir.path(), Edition::Offline).is_err());
}

#[test]
fn a_normal_bundle_checked_as_offline_fails_for_the_data_child_and_every_mark() {
    let fake = Fake::new(Edition::Normal);
    let found = fake.problems(Edition::Offline);
    // ikari-data の実行ファイル、殻の署名、ikari-data の取得の印 3 つ、OS の通信の部品（getaddrinfo。オフライン版では許さない）
    assert_eq!(found.len(), 6, "{found:?}");
    assert!(
        found
            .iter()
            .any(|p| p.contains("オフライン版の束に取得の部品（ikari-data）があります"))
    );
    assert!(
        found
            .iter()
            .any(|p| p.contains("Helpers/ikari-data を指しています"))
    );
    for mark in FETCH_MARKS {
        assert!(
            found
                .iter()
                .any(|p| p.contains(&format!("取得の印 `{mark}`"))),
            "{mark}: {found:?}"
        );
    }
}

#[test]
fn an_offline_bundle_with_a_fetch_mark_in_any_executable_fails() {
    // 名前を変えて置いた取得の部品（ikari-data の名前の検査をすり抜ける）も、印で落ちる
    let fake = Fake::new(Edition::Offline);
    write(&fake.app(), "Contents/Helpers/fetcher", &exe(b"ureq/2.12"));
    assert_one(&fake.problems(Edition::Offline), "取得の印 `ureq`");

    // 設定アプリに取得の起こし方（子に渡すプロキシの環境の表）が入った
    let fake = Fake::new(Edition::Offline);
    write(
        &fake.app(),
        SETTINGS_EXE,
        &exe(b"settings HTTPS_PROXY https_proxy"),
    );
    assert_one(&fake.problems(Edition::Offline), "取得の印 `HTTPS_PROXY`");
}

#[test]
fn os_network_parts_outside_the_normal_data_child_fail() {
    // オフライン版の設定アプリが Swift で直接通信する（URLSession と、その framework の道）
    let fake = Fake::new(Edition::Offline);
    write(
        &fake.app(),
        SETTINGS_EXE,
        &exe(b"settings _OBJC_CLASS_$_NSURLSession /System/Library/Frameworks/CFNetwork.framework/CFNetwork"),
    );
    let found = fake.problems(Edition::Offline);
    // CFNetwork の framework の道は Network.framework にも当たる
    assert_eq!(found.len(), 3, "{found:?}");
    assert!(
        found
            .iter()
            .any(|p| p.contains("OS の通信の部品（`URLSession`）")),
        "{found:?}"
    );
    assert!(
        found
            .iter()
            .any(|p| p.contains("OS の通信の部品（`CFNetwork`）")),
        "{found:?}"
    );

    // 通常版でも、殻やエンジンは通信しない（Network.framework の NWConnection）
    let fake = Fake::new(Edition::Normal);
    write(
        &fake.app(),
        "Contents/MacOS/ikari",
        &exe(b"shell 7Network12NWConnectionC"),
    );
    assert_one(
        &fake.problems(Edition::Normal),
        "OS の通信の部品（`NWConnection`）",
    );
    let fake = Fake::new(Edition::Normal);
    write(
        &fake.app(),
        ENGINE_EXE,
        &exe(b"engine /System/Library/Frameworks/Network.framework/Network"),
    );
    assert_one(
        &fake.problems(Edition::Normal),
        "OS の通信の部品（`Network.framework`）",
    );

    // 許すのは通常版の Contents/Helpers/ikari-data だけ。名前を変えて置いた物は落ちる
    let fake = Fake::new(Edition::Normal);
    write(
        &fake.app(),
        "Contents/Helpers/fetcher",
        &exe(b"getaddrinfo"),
    );
    assert_one(
        &fake.problems(Edition::Normal),
        "OS の通信の部品（`getaddrinfo`）",
    );
}

#[test]
fn marks_in_non_executables_are_not_counted() {
    // 文書（README の URL など）は実行ファイルではない
    let fake = Fake::new(Edition::Offline);
    write(
        &fake.app(),
        "Contents/Resources/README.md",
        b"https://github.com/x/y/releases/latest ureq",
    );
    assert_eq!(fake.problems(Edition::Offline), Vec::<String>::new());
}

#[test]
fn an_offline_bundle_with_a_renamed_or_unsealed_data_child_fails() {
    let fake = Fake::new(Edition::Offline);
    write(
        &fake.app(),
        "Contents/Resources/IKARI-DATA",
        b"not even mach-o",
    );
    assert_one(
        &fake.problems(Edition::Offline),
        "オフライン版の束に取得の部品",
    );

    let fake = Fake::new(Edition::Offline);
    write(
        &fake.app(),
        APP_CODE_RESOURCES,
        b"<key>Helpers/ikari-data</key>",
    );
    assert_one(
        &fake.problems(Edition::Offline),
        "Helpers/ikari-data を指しています",
    );

    // 殻の署名が無い束は、読めないので通さない
    let fake = Fake::new(Edition::Offline);
    std::fs::remove_file(at(&fake.app(), APP_CODE_RESOURCES)).unwrap();
    assert!(fake.check(Edition::Offline).is_err());
}

#[test]
fn a_normal_bundle_without_the_data_child_fails() {
    let fake = Fake::new(Edition::Normal);
    std::fs::remove_file(at(&fake.app(), DATA_HELPER)).unwrap();
    let found = fake.problems(Edition::Normal);
    // 部品が無い、ikari-data にしかない印の 3 つがどこにも無い
    assert_eq!(found.len(), 4, "{found:?}");
    assert!(
        found
            .iter()
            .any(|p| p.contains("通常版に取得の部品（ikari-data の実行ファイル）がありません")),
        "{found:?}"
    );

    // Mach-O でない物を置いても通らない
    let fake = Fake::new(Edition::Normal);
    write(
        &fake.app(),
        DATA_HELPER,
        b"#!/bin/sh\nureq HTTPS_PROXY /releases/latest\n",
    );
    let found = fake.problems(Edition::Normal);
    assert!(
        found.iter().any(|p| p.contains("通常版に取得の部品")),
        "{found:?}"
    );
}

#[test]
fn a_normal_bundle_missing_a_mark_reports_a_stale_mark_table() {
    // 取得の部品の中身が変わって、印の 1 つが残らなくなった
    let fake = Fake::new(Edition::Normal);
    write(
        &fake.app(),
        DATA_HELPER,
        &exe(b"ureq/2 https://github.com/x/y/releases/latest"),
    );
    assert_one(
        &fake.problems(Edition::Normal),
        "取得の印 `HTTPS_PROXY` がありません（印の表が古く",
    );
}

#[test]
fn unexpected_files_and_symlinks_anywhere_in_the_bundle_fail() {
    let fake = Fake::new(Edition::Normal);
    // Mach-O でない余分なファイル（スクリプトなど）、表にない場所、拡張子違いの Resources の物
    write(&fake.app(), "Contents/Resources/extra.sh", b"#!/bin/sh");
    write(&fake.app(), "Contents/Helpers/tool.py", b"print(1)");
    write(&fake.app(), "Contents/Resources/keymap/notes.txt", b"x");
    let found = fake.layout_problems();
    assert_eq!(found.len(), 3, "{found:?}");
    assert!(
        found.iter().all(|p| p.contains("置く物ではありません")),
        "{found:?}"
    );
    // 余分な Mach-O も、表にない場所なら落ちる
    let fake = Fake::new(Edition::Normal);
    write(&fake.app(), "Contents/MacOS/other", &exe(b"x"));
    assert_one(&fake.layout_problems(), "置く物ではありません");
    // データの場所の外のシンボリックリンク
    #[cfg(unix)]
    {
        let fake = Fake::new(Edition::Normal);
        std::os::unix::fs::symlink("/etc/hosts", at(&fake.app(), "Contents/Resources/link.tsv"))
            .unwrap();
        assert_one(&fake.layout_problems(), "シンボリックリンクを置かない");
    }
}

#[test]
fn the_allowed_file_table_lists_only_files_of_the_real_layout() {
    // 表の各行は束からの相対で、重複が無く、専用の検査の場所と重ならない
    let mut seen = std::collections::HashSet::new();
    for rel in ALLOWED_FILES {
        assert!(seen.insert(*rel), "重複: {rel}");
        assert!(
            SEPARATELY_CHECKED_DIRS.iter().all(|d| !rel.starts_with(d)),
            "{rel}"
        );
    }
}

#[test]
fn smoke_anywhere_fails() {
    let fake = Fake::new(Edition::Normal);
    write(&fake.app(), "Contents/MacOS/ikari-smoke", &exe(b"smoke"));
    write(&fake.app(), "Contents/Resources/Ikari-Smoke.dSYM/x", b"x");
    let found = fake.problems(Edition::Normal);
    // 実行ファイル、フォルダ（.dSYM）の 2 つ
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(
        found
            .iter()
            .all(|p| p.contains("開発用の確認の道具（ikari-smoke）")),
        "{found:?}"
    );
}

#[test]
fn dev_strings_probe_and_llama_outside_the_lm_host_fail() {
    let fake = Fake::new(Edition::Offline);
    write(
        &fake.app(),
        ENGINE_EXE,
        &exe(b"engine IKARI_USER_DIR llama_model_load ikari_npu_probe"),
    );
    let found = fake.problems(Edition::Offline);
    assert_eq!(found.len(), 3, "{found:?}");
    assert!(
        found
            .iter()
            .any(|p| p.contains("開発用の文字列 `IKARI_USER_DIR`"))
    );
    assert!(
        found
            .iter()
            .any(|p| p.contains("llama.cpp の印 `llama_model_load`"))
    );
    assert!(
        found
            .iter()
            .any(|p| p.contains("測定ツールの印 `ikari_npu_probe`"))
    );
}

#[test]
fn required_executables_must_be_seen_as_macho() {
    let fake = Fake::new(Edition::Offline);
    write(&fake.app(), "Contents/MacOS/ikari", b"#!/bin/sh\n");
    assert_one(
        &fake.problems(Edition::Offline),
        "Mach-O）として見ていません",
    );
    std::fs::remove_file(at(&fake.app(), "Contents/MacOS/ikari")).unwrap();
    assert_one(
        &fake.problems(Edition::Offline),
        "Mach-O）として見ていません",
    );
}

#[test]
fn missing_or_wrong_bundled_data_fails() {
    let fake = Fake::new(Edition::Normal);
    std::fs::remove_file(at(&fake.data(), "dict/vectors.bin")).unwrap();
    fake.reseal();
    assert_one(&fake.problems(Edition::Normal), "辞書がありません");

    let fake = Fake::new(Edition::Normal);
    std::fs::remove_file(at(&fake.data(), "NOTICE.txt")).unwrap();
    fake.reseal();
    assert_one(
        &fake.problems(Edition::Normal),
        "表示（NOTICE.txt）がない、または空",
    );

    let fake = Fake::new(Edition::Normal);
    write(&fake.data(), "NOTICE.txt", b"");
    fake.reseal();
    assert_one(
        &fake.problems(Edition::Normal),
        "表示（NOTICE.txt）がない、または空",
    );

    let fake = Fake::new(Edition::Normal);
    write(&fake.data(), "licenses/Apache-2.0.txt", b"");
    fake.reseal();
    assert_one(&fake.problems(Edition::Normal), "許諾文（licenses/");

    let fake = Fake::new(Edition::Normal);
    std::fs::remove_dir_all(at(&fake.data(), "licenses")).unwrap();
    fake.reseal();
    assert_one(&fake.problems(Edition::Normal), "許諾文（licenses/");

    let fake = Fake::new(Edition::Offline);
    std::fs::remove_dir_all(fake.data()).unwrap();
    assert_one(
        &fake.problems(Edition::Offline),
        "同梱のデータの場所がありません",
    );
}

#[test]
fn unexpected_data_entries_fail() {
    let fake = Fake::new(Edition::Normal);
    write(&fake.data(), "dict/extra.bin", b"x");
    write(&fake.data(), "run.sh", b"x");
    // フォルダ（cache/）と、その中のファイルの 2 つ
    write(&fake.data(), "cache/x", b"x");
    #[cfg(unix)]
    std::os::unix::fs::symlink("system.dict", at(&fake.data(), "dict/link")).unwrap();
    fake.reseal();
    let found = fake.problems(Edition::Normal);
    let not_allowed = found
        .iter()
        .filter(|p| p.contains("同梱のデータに置く物ではありません"))
        .count();
    assert_eq!(not_allowed, 4, "{found:?}");
    let links = found
        .iter()
        .filter(|p| p.contains("シンボリックリンクを置かない"))
        .count();
    assert_eq!(links, usize::from(cfg!(unix)), "{found:?}");
    assert_eq!(found.len(), not_allowed + links, "{found:?}");
}

#[test]
fn data_not_in_the_engine_seal_fails() {
    // 署名のあとに足した物（署名し直していない）
    let fake = Fake::new(Edition::Normal);
    write(&fake.data(), "dict/emoji.tsv", b"x");
    assert_one(&fake.problems(Edition::Normal), "エンジンの署名");

    // エンジンの署名が無い束は、読めないので通さない
    let fake = Fake::new(Edition::Offline);
    std::fs::remove_file(at(&fake.app(), XPC_CODE_RESOURCES)).unwrap();
    assert!(fake.check(Edition::Offline).is_err());
}

/// 配る束は zenz の gguf を要求しない（無くて通る。good_bundles_pass）。入っていれば、署名に載せていても落ちる
#[test]
fn a_gguf_in_a_distribution_bundle_fails() {
    let fake = Fake::new(Edition::Normal);
    write(&fake.data(), &format!("models/{MODEL_FILE}"), b"fake-model");
    fake.reseal();
    // フォルダとファイルの 2 つ
    let found = fake.problems(Edition::Normal);
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found.iter().all(|p| p.contains("zenz の gguf を置かない")));

    // 空の models/ フォルダも置かない
    let fake = Fake::new(Edition::Normal);
    std::fs::create_dir_all(at(&fake.data(), "models")).unwrap();
    fake.reseal();
    assert_one(&fake.problems(Edition::Normal), "zenz の gguf を置かない");
}

/// 表示が zenz の gguf を載せていると止まる。教師の名前だけなら通る（#867）
#[test]
fn a_notice_that_names_a_shipped_zenz_gguf_fails() {
    let fake = Fake::new(Edition::Normal);
    write(
        &fake.data(),
        "NOTICE.txt",
        b"ikari-reranker\nzenz-v3.2-small-Q5_K_M.gguf",
    );
    fake.reseal();
    let found = fake.problems(Edition::Normal);
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found.iter().all(|p| p.contains("表示に配る束にないもの")));
    // 教師の名前は重みの出どころとして載せてよい
    write(
        &fake.data(),
        "NOTICE.txt",
        b"ikari-reranker teacher: zenz-small",
    );
    fake.reseal();
    assert!(fake.problems(Edition::Normal).is_empty());
}

/// 配る束の設定（require_cage_models: true）では、同梱のモデルの記載がない表示は落ちる。
/// `Fake::check` は設定を偽にするので、この試験は設定を真にして直接流す
#[test]
fn a_distribution_notice_without_the_model_words_fails() {
    let fake = Fake::new(Edition::Normal);
    write(&fake.data(), "NOTICE.txt", b"ikari-reranker");
    let path = at(&fake.data(), "NOTICE.txt");
    let found = notice_text_problems(&path, true);
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found.iter().any(|p| p.contains("CC BY-SA 4.0")));
    assert!(found.iter().any(|p| p.contains("modernbert-ja")));
}

/// リポジトリの `docs/dist-notices/NOTICE.txt`（束に入る元）が、配る束の検査に通る
#[test]
fn the_shipped_notice_text_matches_the_distribution_bundle() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../docs/dist-notices/NOTICE.txt");
    assert_eq!(notice_text_problems(&path, true), Vec::<String>::new());
}

/// 名前の表は lib-data.sh と同じ（build.sh が置く物と、ここが許す物が食い違わない）
#[test]
fn data_names_match_lib_data_sh() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let text = std::fs::read_to_string(root.join("macos/scripts/lib-data.sh")).unwrap();
    let array = |name: &str| -> Vec<String> {
        let line = text
            .lines()
            .find(|l| l.starts_with(&format!("readonly {name}=(")))
            .unwrap_or_else(|| panic!("lib-data.sh に {name} がありません"));
        let inner = line.split_once('(').unwrap().1.trim_end_matches(')');
        inner.split_whitespace().map(str::to_owned).collect()
    };
    assert_eq!(array("BUNDLED_DICT_REQUIRED"), DICT_REQUIRED);
    assert_eq!(array("BUNDLED_DICT_OPTIONAL"), DICT_OPTIONAL);
    assert!(text.contains(&format!("readonly BUNDLED_DATA_REL=\"{DATA_REL}\"")));
}

#[test]
fn macho_magic_is_detected() {
    let dir = tempfile::tempdir().unwrap();
    let cases: [(&str, &[u8], bool); 4] = [
        ("thin", MACHO, true),
        ("fat", &[0xca, 0xfe, 0xba, 0xbe, 0, 0], true),
        ("script", b"#!/bin/sh\n", false),
        ("short", b"\xcf\xfa", false),
    ];
    for (name, bytes, want) in cases {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        assert_eq!(is_macho(&path).unwrap(), want, "{name}");
    }
    assert!(!is_macho(&dir.path().join("none")).unwrap());
    assert!(!is_macho(dir.path()).unwrap());
}

const LM_HOST_EXE: &str = "Contents/XPCServices/IkariLMCage.xpc/Contents/MacOS/ikari-lm-host";

/// 配る束は LM の子にも llama.cpp が無いこと（zenz を入れた子は通さない）
#[test]
fn llama_in_the_lm_host_of_a_distribution_bundle_fails() {
    let fake = Fake::new(Edition::Offline);
    write(
        &fake.app(),
        LM_HOST_EXE,
        &exe(&[RERANKER_HOST_BODY, b" llama_model_load ggml_backend"].concat()),
    );
    let found = fake.problems(Edition::Offline);
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(
        found
            .iter()
            .all(|p| p.contains("ikari-lm-host") && p.contains("llama.cpp の印"))
    );
}

/// エンジンが Core ML をリンクしていたら落ちる（子は持ってよい）
#[test]
fn an_engine_linking_core_ml_fails() {
    let fake = Fake::new(Edition::Offline);
    let load = b"/System/Library/Frameworks/CoreML.framework/Versions/A/CoreML";
    write(
        &fake.app(),
        LM_HOST_EXE,
        &exe(&[RERANKER_HOST_BODY, &load[..]].concat()),
    );
    assert_eq!(fake.problems(Edition::Offline), Vec::<String>::new());
    write(
        &fake.app(),
        ENGINE_EXE,
        &exe(&[b"engine ", &load[..]].concat()),
    );
    let found = fake.problems(Edition::Offline);
    assert_one(&found, "CoreML.framework");
    assert!(found[0].contains("IkariEngine"));
}

/// エンジンが Core AI をリンクしていたら落ちる（子は持ってよい）
#[test]
fn an_engine_linking_core_ai_fails() {
    let fake = Fake::new(Edition::Offline);
    let load = b"/System/Library/Frameworks/CoreAI.framework/Versions/A/CoreAI";
    write(
        &fake.app(),
        LM_HOST_EXE,
        &exe(&[RERANKER_HOST_BODY, &load[..]].concat()),
    );
    assert_eq!(fake.problems(Edition::Offline), Vec::<String>::new());
    write(
        &fake.app(),
        ENGINE_EXE,
        &exe(&[b"engine ", &load[..]].concat()),
    );
    let found = fake.problems(Edition::Offline);
    assert_one(&found, "CoreAI.framework");
    assert!(found[0].contains("IkariEngine"));
}

/// エンジンに形式を読むコードの印があったら落ち、子に無ければ（印が古い）落ちる
#[test]
fn the_reranker_reader_mark_is_absent_in_the_engine_and_present_in_the_host() {
    let fake = Fake::new(Edition::Offline);
    write(&fake.app(), ENGINE_EXE, &exe(b"engine y: unknown format"));
    assert_one(&fake.problems(Edition::Offline), "形式を読むコードの印");
    write(&fake.app(), ENGINE_EXE, &exe(b"engine"));
    write(&fake.app(), LM_HOST_EXE, &exe(b"reranker"));
    assert_one(&fake.problems(Edition::Offline), "空振りしうる");
}

/// build.sh（配る束の作りと検査）が、この検査と同じ印を使う（排他などは test-package.sh が実行して見る）
#[test]
fn build_sh_uses_the_same_reader_mark_and_checks_otool() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../macos/scripts/build.sh");
    let script = std::fs::read_to_string(path).unwrap();
    assert!(script.contains(&format!("RERANKER_READER_MARK=\"{RERANKER_READER_MARK}\"")));
    assert!(script.contains("otool -L"));
    assert!(script.contains("CoreAI.framework"));
}
