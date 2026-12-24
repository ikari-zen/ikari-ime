//! feature `cpp` のときだけ、固定した本家 SentencePiece（`cpp/sources.tsv`）と `cpp/bridge.cc` を静的にビルドしてリンクする。
//! macOS だけ。ソースは `cargo xtask fetch-spm` が sha256 を照らして展開したもの。ビルド中は何も取りに行かない。
//!
//! ソースの場所: 環境変数 [`SRC_ENV`] があればそこ、無ければ `$HOME/` の下の [`DEFAULT_SRC_UNDER_HOME`]
//! （`cargo xtask fetch-spm` の既定と同じ。リポジトリの外に置き、worktree の間で共有する）。

use std::path::{Path, PathBuf};

/// ソースの場所を変える環境変数
const SRC_ENV: &str = "IKARI_SPM_SRC";
/// ホームの下の既定の場所（`xtask/src/spm.rs` の `DEFAULT_SRC_UNDER_HOME` と同じ）
const DEFAULT_SRC_UNDER_HOME: &str = "Library/Caches/ikari-ime-build/spm-0.2.3/src";

/// `fetch.sh` が展開済みのソースに書く、固定の印のファイル名（`src/` の直下）
const PIN_FILE: &str = ".sources.pin";

/// protoc だけが使うライブラリ。実行ファイルには protobuf-lite を使う
const SKIP: [&str; 2] = ["protoc", "protobuf"];

fn static_libs(dir: &Path, found: &mut Vec<(PathBuf, String)>) {
    for entry in std::fs::read_dir(dir).expect("ビルドの出力を読めない") {
        let path = entry.expect("ビルドの出力を読めない").path();
        if path.is_dir() {
            static_libs(&path, found);
        } else if path.extension().is_some_and(|e| e == "a") {
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            if let Some(name) = stem.strip_prefix("lib")
                && !SKIP.contains(&name)
            {
                found.push((dir.to_path_buf(), name.to_owned()));
            }
        }
    }
}

/// 展開されている SentencePiece の版が `cpp/sources.tsv` の版と同じかを見る（別の版の取り違えを止める）。
/// archive の sha256 の照合は `cargo xtask fetch-spm` がする
fn check_version(sentencepiece: &Path) {
    let tsv = std::fs::read_to_string("cpp/sources.tsv").expect("cpp/sources.tsv を読めない");
    let want = tsv
        .lines()
        .filter_map(|l| l.strip_prefix("sentencepiece\t"))
        .find_map(|l| l.split('\t').next())
        .expect("cpp/sources.tsv に sentencepiece が無い");
    let file = sentencepiece.join("VERSION.txt");
    println!("cargo:rerun-if-changed={}", file.display());
    let got = std::fs::read_to_string(&file).expect("VERSION.txt を読めない");
    assert_eq!(
        format!("v{}", got.trim()),
        want,
        "SentencePiece の版が cpp/sources.tsv と違う"
    );
}

/// 展開済みのソースが、今の `cpp/sources.tsv` の固定（commit と archive の sha256）で展開されたものかを見る。
/// `fetch.sh` が展開のときに書く印（`src/.sources.pin`。コメント以外の行）と照らす。印が無い・違うなら、取り直す
fn check_pin(src: &Path) {
    let pin_of = |text: &str| -> Vec<String> {
        text.lines()
            .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
            .map(str::to_owned)
            .collect()
    };
    let tsv = std::fs::read_to_string("cpp/sources.tsv").expect("cpp/sources.tsv を読めない");
    let mark = src.join(PIN_FILE);
    println!("cargo:rerun-if-changed={}", mark.display());
    let got = std::fs::read_to_string(&mark).unwrap_or_default();
    assert!(
        !got.is_empty() && pin_of(&got) == pin_of(&tsv),
        "展開済みの SentencePiece のソース（{}）が cpp/sources.tsv の固定と合わない（印 {PIN_FILE} が無いか古い）。\
         reranker-spm/fetch.sh で取り直す",
        src.display()
    );
}

fn source_root() -> PathBuf {
    if let Some(dir) = std::env::var_os(SRC_ENV) {
        return PathBuf::from(dir);
    }
    let home = std::env::var_os("HOME").expect("HOME が無い（IKARI_SPM_SRC でソースの場所を指す）");
    PathBuf::from(home).join(DEFAULT_SRC_UNDER_HOME)
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var_os("CARGO_FEATURE_CPP").is_none()
        || std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos")
    {
        return;
    }
    println!("cargo:rerun-if-env-changed={SRC_ENV}");
    println!("cargo:rerun-if-changed=cpp");
    let src = source_root();
    let dir = |name: &str| {
        let p = src.join(name);
        assert!(
            p.join("CMakeLists.txt").is_file(),
            "SentencePiece のソースが無い（`cargo xtask fetch-spm` で取る。場所は {SRC_ENV} か ~/{DEFAULT_SRC_UNDER_HOME}）: {name}"
        );
        p
    };
    check_pin(&src);
    check_version(&dir("sentencepiece"));

    // 利用者のシェルの旗（別のライブラリの -I など）を C++ のビルドに混ぜない
    for name in ["CFLAGS", "CXXFLAGS", "CPPFLAGS", "LDFLAGS"] {
        println!("cargo:rerun-if-env-changed={name}");
        // SAFETY: build script はこの時点で 1 スレッド
        unsafe { std::env::remove_var(name) };
    }

    let dst = cmake::Config::new("cpp")
        .profile("Release")
        .define("SPM_SOURCE_DIR", dir("sentencepiece"))
        .define("FETCHCONTENT_FULLY_DISCONNECTED", "ON")
        .define("FETCHCONTENT_SOURCE_DIR_ABSEIL-CPP", dir("abseil-cpp"))
        .define("FETCHCONTENT_SOURCE_DIR_PROTOBUF", dir("protobuf"))
        .define("FETCHCONTENT_SOURCE_DIR_FLATBUFFERS", dir("flatbuffers"))
        .define("SPM_ABSL_PROVIDER", "module")
        .define("SPM_PROTOBUF_PROVIDER", "module")
        .define("SPM_ENABLE_SHARED", "OFF")
        .define("SPM_ENABLE_TCMALLOC", "OFF")
        .define("SPM_ENABLE_NFKC_COMPILE", "OFF")
        .define("CMAKE_DISABLE_FIND_PACKAGE_OpenMP", "ON")
        .build_target("spm_bridge")
        .build();

    let mut libs = Vec::new();
    static_libs(&dst.join("build"), &mut libs);
    libs.sort();
    assert!(libs.iter().any(|(_, n)| n == "sentencepiece"));
    for (path, name) in libs {
        println!("cargo:rustc-link-search=native={}", path.display());
        println!("cargo:rustc-link-lib=static={name}");
    }
    println!("cargo:rustc-link-lib=dylib=c++");
    println!("cargo:rustc-link-lib=framework=CoreFoundation");
}
