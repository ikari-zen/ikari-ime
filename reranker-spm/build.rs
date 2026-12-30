//! feature `cpp` のときだけ、固定した本家 SentencePiece（`cpp/sources.tsv`）と `cpp/bridge.cc` を静的にビルドしてリンクする。
//! macOS だけ。ソースは `reranker-spm/fetch.sh` が sha256 を照らして展開したもの。ビルド中は何も取りに行かない。
//!
//! ソースの場所: 環境変数 [`SRC_ENV`] があればそこ、無ければ `$HOME/` の下の [`DEFAULT_SRC_UNDER_HOME`]
//! （`fetch.sh` の既定と同じ。リポジトリの外に置き、worktree の間で共有する）。

use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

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
    "CMAKE",
    "CMAKE_TOOLCHAIN_FILE",
    "CMAKE_PREFIX_PATH",
    "MACOSX_DEPLOYMENT_TARGET",
    "SDKROOT",
    "CC",
    "CXX",
    "CMAKE_GENERATOR",
];

/// [`KEY_ENVS`] のうち、cc と cmake のクレートがターゲットごとの名前でも読むもの
const TARGETED_ENVS: &[&str] = &[
    "CFLAGS",
    "CXXFLAGS",
    "CC",
    "CXX",
    "CMAKE",
    "CMAKE_TOOLCHAIN_FILE",
    "CMAKE_PREFIX_PATH",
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
/// `build/` の中の完成の印。cmake が成功したあと、ロックを持ったまま最後に書く。
/// 印のある `build/` は二度と書き換えない（別の cargo がロックなしでリンクしているため）。印が無ければ途中の残りなので作り直す
const COMPLETE_FILE: &str = ".complete";
/// cmake に渡すソース（`cpp/`）の、置き場の中の写し。cmake クレートは、前回と違う場所のソースを渡されると `build/` を
/// 丸ごと消す。作業コピーの `cpp/` を直接渡すと、同じ鍵でも作業コピーごとに場所が違い、互いの成果物を消し合う（#811）
const SOURCE_SUBDIR: &str = "cpp";
/// 写すファイル（鍵にも中身を混ぜる）
const CPP_FILES: &[&str] = &["CMakeLists.txt", "bridge.cc"];
/// `cpp/CMakeLists.txt` のターゲットと、その成果物
const BRIDGE_TARGET: &str = "spm_bridge";
const BRIDGE_LIB: &str = "libspm_bridge.a";

/// 別の cargo のビルドを待つ上限（空の置き場からのビルドは約 80 秒。混んだ機械を見込んで約 10 倍）。
/// 過ぎたら `OUT_DIR` でビルドする
const LOCK_WAIT_LIMIT: Duration = Duration::from_secs(15 * 60);
const LOCK_POLL: Duration = Duration::from_millis(500);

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
    for file in CPP_FILES.iter().chain(&["sources.tsv"]) {
        let bytes = std::fs::read(Path::new("cpp").join(file)).expect("cpp/ を読めない");
        feed(file, &bytes);
    }
    for name in KEY_ENVS {
        println!("cargo:rerun-if-env-changed={name}");
        let v = std::env::var(name).unwrap_or_default();
        feed(name, v.as_bytes());
    }
    // cc と cmake のクレートが読む、ターゲットごとの変数（`CFLAGS_aarch64_apple_darwin`、`HOST_CC` など）。
    // 完成した置き場では cmake を流さないので、成果物を変えうるものは鍵で見分ける
    let target = std::env::var("TARGET").unwrap_or_default();
    let target_u = target.replace('-', "_");
    for base in TARGETED_ENVS {
        for name in [
            format!("{base}_{target}"),
            format!("{base}_{target_u}"),
            format!("HOST_{base}"),
            format!("TARGET_{base}"),
        ] {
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

/// ロックを取る。別の cargo が持っていれば、完成まで（または止まるまで）待つ。プロセスが落ちたロックは OS が放す。
/// 上限を過ぎた、またはロックできないときは `None`
fn lock_shared(path: &Path) -> Option<File> {
    let lock = File::options().create(true).append(true).open(path).ok()?;
    let start = Instant::now();
    let mut waited = false;
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(TryLockError::Error(_)) => return None,
            Err(TryLockError::WouldBlock) if start.elapsed() >= LOCK_WAIT_LIMIT => {
                println!(
                    "cargo:warning=SentencePiece の共有のビルドを {} 秒待っても終わらないので、OUT_DIR でビルドする（{}）",
                    LOCK_WAIT_LIMIT.as_secs(),
                    path.display()
                );
                return None;
            }
            Err(TryLockError::WouldBlock) => {
                // cargo が warning を画面に出すのは build script が終わったあと。待っている間に見えるのは `cargo build -vv` だけ
                if !waited {
                    println!(
                        "cargo:warning=別の cargo が SentencePiece をビルド中なので待つ（{}）",
                        path.display()
                    );
                }
                waited = true;
                std::thread::sleep(LOCK_POLL);
            }
        }
    }
    if waited {
        println!(
            "cargo:warning=SentencePiece の共有のビルドを {} 秒待った",
            start.elapsed().as_secs()
        );
    }
    Some(lock)
}

/// 共有のビルドの置き場
struct SharedBuild {
    dir: PathBuf,
    /// 持っている間、ほかの cargo は同じ置き場をビルドしない
    _lock: File,
}

impl SharedBuild {
    fn build_dir(&self) -> PathBuf {
        self.dir.join(BUILD_SUBDIR)
    }

    fn is_complete(&self) -> bool {
        let build = self.build_dir();
        build.join(COMPLETE_FILE).is_file() && build.join(BRIDGE_LIB).is_file()
    }

    /// 途中で止まった `build/` を消し、`cpp/` を写す。cmake に渡すソースの場所を返す
    fn prepare(&self) -> std::io::Result<PathBuf> {
        let build = self.build_dir();
        if build.exists() {
            std::fs::remove_dir_all(&build)?;
        }
        let source = self.dir.join(SOURCE_SUBDIR);
        std::fs::create_dir_all(&source)?;
        for file in CPP_FILES {
            std::fs::copy(Path::new("cpp").join(file), source.join(file))?;
        }
        Ok(source)
    }

    fn mark_complete(&self) -> std::io::Result<()> {
        std::fs::write(self.build_dir().join(COMPLETE_FILE), b"")
    }
}

/// 共有のビルドの置き場を、ロックを取って返す。使わない設定、または使えないときは `None`（`OUT_DIR` でビルドする）。
///
/// 並行の確かめ方（C++ のビルドに数分かかるので CI には入れない。実機の置き場に触らないよう `HOME` を変える）:
/// 2 つの作業コピーで、`HOME=<同じ空のディレクトリ>`、`CARGO_HOME`・`RUSTUP_HOME`・`IKARI_SPM_SRC`（実際の場所）、
/// 別々の `CARGO_TARGET_DIR` を設定し、`cargo build -p ikari-reranker-spm --features cpp` を同時に流す。
/// どちらも成功し、片方の `output` に「待った」が出て、置き場が 1 つだけできればよい。
/// 途中の残りは、`build/.complete` と `build/libspm_bridge.a` を消し、新しい `CARGO_TARGET_DIR` で流して作り直されることを見る
fn shared_build(src: &Path) -> Option<SharedBuild> {
    println!("cargo:rerun-if-env-changed={SHARED_ENV}");
    if std::env::var(SHARED_ENV).as_deref() == Ok("0") {
        return None;
    }
    let home = std::env::var_os("HOME")?;
    let root = PathBuf::from(home).join(SHARED_BUILD_UNDER_HOME);
    let key = shared_key(src);
    let dir = root.join(&key);
    create_private_dir(&dir)?;
    let lock = lock_shared(&root.join(format!("{key}.lock")))?;
    let _ = std::fs::write(dir.join(LAST_USED_FILE), b"");
    // 置き場を消されたら、次のビルドで流し直す
    println!(
        "cargo:rerun-if-changed={}",
        dir.join(BUILD_SUBDIR).display()
    );
    Some(SharedBuild { dir, _lock: lock })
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
    let build_dir = match &shared {
        Some(s) if s.is_complete() => s.build_dir(),
        Some(s) => {
            let source = s.prepare().expect("共有のビルドの置き場を用意できない");
            let built = run_cmake(&source, Some(&s.dir), &dir);
            s.mark_complete().expect("完成の印を書けない");
            built
        }
        None => run_cmake(Path::new("cpp"), None, &dir),
    };
    // 完成した置き場はもう書き換わらないので、リンクまでロックを持つ必要はない
    drop(shared);

    let mut libs = Vec::new();
    static_libs(&build_dir, &mut libs);
    libs.sort();
    for want in ["sentencepiece", BRIDGE_TARGET] {
        assert!(
            libs.iter().any(|(_, n)| n == want),
            "lib{want}.a が {} に無い",
            build_dir.display()
        );
    }
    for (path, name) in libs {
        println!("cargo:rustc-link-search=native={}", path.display());
        println!("cargo:rustc-link-lib=static={name}");
    }
    println!("cargo:rustc-link-lib=dylib=c++");
    println!("cargo:rustc-link-lib=framework=CoreFoundation");
}

/// cmake を流し、成果物のある `build/` を返す。`out` が無ければ `OUT_DIR` の中でビルドする
fn run_cmake(source: &Path, out: Option<&Path>, dir: &dyn Fn(&str) -> PathBuf) -> PathBuf {
    let mut config = cmake::Config::new(source);
    if let Some(out) = out {
        config.out_dir(out);
    }
    config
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
        .build_target(BRIDGE_TARGET)
        .build()
        .join(BUILD_SUBDIR)
}
