//! feature `cpp` のときだけ、固定した本家 SentencePiece（`cpp/sources.tsv`）と `cpp/bridge.cc` を静的にビルドしてリンクする。
//! macOS だけ。ソースは `reranker-spm/fetch.sh` が sha256 を照らして展開したもの。ビルド中は何も取りに行かない。
//!
//! ソースの場所: 環境変数 [`SRC_ENV`] があればそこ、無ければ `$HOME/` の下の [`DEFAULT_SRC_UNDER_HOME`]
//! （`fetch.sh` の既定と同じ。リポジトリの外に置き、worktree の間で共有する）。

use std::fs::File;
use std::path::{Path, PathBuf};

/// ソースの場所を変える環境変数
const SRC_ENV: &str = "IKARI_SPM_SRC";
/// ホームの下の既定の場所（`fetch.sh` の置き場の既定の `src` と同じ）
const DEFAULT_SRC_UNDER_HOME: &str = "Library/Caches/ikari-ime-build/spm-0.2.3/src";

/// 共有のビルドの置き場（ホームの下。`src` の隣）。worktree と profile をまたいで C++ の成果物を使い回す
const SHARED_BUILD_UNDER_HOME: &str = "Library/Caches/ikari-ime-build/spm-0.2.3/build";
/// 共有のビルドを使わず、cargo の `OUT_DIR` の中でビルドする（従来どおり）ようにする環境変数。`0` で無効
const SHARED_ENV: &str = "IKARI_SPM_SHARED_BUILD";
/// 共有のビルドの鍵に混ぜる、ビルドの結果を変えうる環境変数（cmake と cc が読むもの）
const KEY_ENVS: &[&str] = &[
    "OPT_LEVEL",
    "DEBUG",
    "TARGET",
    "HOST",
    "CFLAGS",
    "CXXFLAGS",
    "CMAKE_TOOLCHAIN_FILE",
    "CMAKE_PREFIX_PATH",
    "MACOSX_DEPLOYMENT_TARGET",
    "SDKROOT",
    "CC",
    "CXX",
    "CMAKE_GENERATOR",
];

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
/// archive の sha256 の照合は `fetch.sh` がする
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

/// 鍵に混ぜる道具の版（名前、コマンド、引数）
const TOOL_VERSIONS: &[(&str, &str, &[&str])] = &[
    ("cc", "cc", &["--version"]),
    ("c++", "c++", &["--version"]),
    ("cmake", "cmake", &["--version"]),
    ("sdk", "xcrun", &["--show-sdk-version"]),
];
/// 共有の置き場の使用の印（`scripts/clean.sh` が古さを見る。cargo の再実行の印には使わない）
const LAST_USED_FILE: &str = ".last-used";
/// 置き場の中の、cmake が作る `build/`（消されたら流し直すため `rerun-if-changed` に出す）
const BUILD_SUBDIR: &str = "build";

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

fn fnv(mut h: u64, bytes: &[u8]) -> u64 {
    for b in bytes {
        h = (h ^ u64::from(*b)).wrapping_mul(FNV_PRIME);
    }
    h
}

/// 道具を流した出力（流せなければ空。版が取れないことも鍵の一部）
fn tool_output(cmd: &str, args: &[&str]) -> Vec<u8> {
    std::process::Command::new(cmd)
        .args(args)
        .output()
        .map(|o| o.stdout)
        .unwrap_or_default()
}

/// 共有のビルドの置き場の名前。成果物を変えうるものを全部混ぜる: 固定の印（ソースの commit と sha256）、
/// `cpp/` の中身、この build.rs（define の一覧）、ソースの場所、旗に効く環境変数。
/// どれか 1 つでも違えば別の置き場になる（古い成果物を誤って使わない）
fn shared_key(src: &Path) -> String {
    let mut h = FNV_OFFSET;
    let mut feed = |label: &str, bytes: &[u8]| {
        h = fnv(h, label.as_bytes());
        h = fnv(h, &(bytes.len() as u64).to_le_bytes());
        h = fnv(h, bytes);
    };
    feed("src", src.to_string_lossy().as_bytes());
    feed(
        "pin",
        &std::fs::read(src.join(PIN_FILE)).expect("印を読めない"),
    );
    feed("build.rs", include_bytes!("build.rs"));
    for file in ["CMakeLists.txt", "bridge.cc", "sources.tsv"] {
        let bytes = std::fs::read(Path::new("cpp").join(file)).expect("cpp/ を読めない");
        feed(file, &bytes);
    }
    for name in KEY_ENVS {
        println!("cargo:rerun-if-env-changed={name}");
        let v = std::env::var(name).unwrap_or_default();
        feed(name, v.as_bytes());
    }
    // cc クレートが読む、ターゲットごとの旗（`CFLAGS_aarch64_apple_darwin` など）
    let target = std::env::var("TARGET").unwrap_or_default();
    for base in ["CFLAGS", "CXXFLAGS"] {
        for suffix in [target.clone(), target.replace('-', "_")] {
            let name = format!("{base}_{suffix}");
            println!("cargo:rerun-if-env-changed={name}");
            feed(&name, std::env::var(&name).unwrap_or_default().as_bytes());
        }
    }
    // コンパイラ・cmake・SDK の版（入れ替わったら別の置き場にする）
    for (label, cmd, args) in TOOL_VERSIONS {
        feed(label, &tool_output(cmd, args));
    }
    format!("{h:016x}")
}

/// 共有のビルドの置き場と、同時に 2 つの cargo が同じ置き場で cmake を流さないための排他（返す `File` を持つ間、ロック）。
/// 使わない設定なら `None`（`OUT_DIR` でビルドする）
fn shared_build(src: &Path) -> Option<(PathBuf, File)> {
    println!("cargo:rerun-if-env-changed={SHARED_ENV}");
    if std::env::var(SHARED_ENV).as_deref() == Ok("0") {
        return None;
    }
    let home = std::env::var_os("HOME")?;
    let root = PathBuf::from(home).join(SHARED_BUILD_UNDER_HOME);
    let dir = root.join(shared_key(src));
    create_private_dir(&dir)?;
    // 置き場を消されたら、次のビルドで流し直す
    println!(
        "cargo:rerun-if-changed={}",
        dir.join(BUILD_SUBDIR).display()
    );
    let lock = File::options()
        .create(true)
        .append(true)
        .open(root.join(format!("{}.lock", dir.file_name()?.to_string_lossy())))
        .ok()?;
    lock.lock().ok()?;
    let _ = std::fs::write(dir.join(LAST_USED_FILE), b"");
    // ロックは cmake が終わるまで。リンクの間に別の cargo が同じ置き場を流し直すのは、鍵が同じ（入力が同一）なので
    // 同じ内容の成果物を作るだけで、リンクの結果は変わらない（鍵の強化で足りるとして、リンクまでは持たない）
    Some((dir, lock))
}

/// 自分だけが読み書きできる（0700）ディレクトリを作る（共有の置き場を他のユーザーに差し替えさせない）
fn create_private_dir(dir: &Path) -> Option<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir).ok()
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
            "SentencePiece のソースが無い（`reranker-spm/fetch.sh` で取る。場所は {SRC_ENV} か ~/{DEFAULT_SRC_UNDER_HOME}）: {name}"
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

    // 共有の置き場が使えなければ、従来どおり cargo の OUT_DIR の中でビルドする
    let shared = shared_build(&src);
    let mut config = cmake::Config::new("cpp");
    if let Some((dir, _)) = &shared {
        config.out_dir(dir);
    }
    let dst = config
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
    // ロックはここまで持つ（cmake が終わったら放す）
    drop(shared);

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
