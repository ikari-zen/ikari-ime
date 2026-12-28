//! feature `coreai` の macOS のビルドだけ、薄い Swift の層（`coreai/IkariCoreAI.swift`）を静的ライブラリにしてリンクする
//! （ADR 0091 §4）。ほかのビルドでは何もしない。
//!
//! 止めるもの（黙って外すと、Core AI の無い配布物や起動しない実行ファイルができても気づけない。ADR 0091 §4.1）:
//!
//! - macOS 27 以降の SDK が無い
//! - `MACOSX_DEPLOYMENT_TARGET` が 26.0 でない。無いと rustc は 11.0 向けにリンクし、`libswift_Concurrency` が
//!   `@rpath` の参照になって起動で落ちる。27 以上だと Core AI が強いリンクになり、macOS 26 で起動しない。
//!   リンクするのは rustc なので、ここからは設定できない（`rustc-link-arg` は使う側の実行ファイルに届かない）

use std::path::Path;
use std::process::{Command, Output};

/// 対応する最も古い macOS（ほかの束の `LSMinimumSystemVersion` と同じ）。これより新しい Core AI の口は弱リンクになる
const DEPLOYMENT_TARGET: &str = "26.0";
/// rustc がリンクの対象の OS に使う環境変数
const DEPLOYMENT_ENV: &str = "MACOSX_DEPLOYMENT_TARGET";
/// Core AI のある最初の SDK
const MIN_SDK_MAJOR: u32 = 27;
const SOURCE: &str = "coreai/IkariCoreAI.swift";
const HEADER: &str = "coreai/ikari_coreai.h";
const LIB: &str = "ikari_coreai";

/// `xcrun --sdk macosx <args>` を流す
fn xcrun(args: &[&str]) -> Output {
    let out = Command::new("xcrun")
        .args(["--sdk", "macosx"])
        .args(args)
        .output()
        .expect("xcrun を起動できない（Xcode が要る）");
    assert!(
        out.status.success(),
        "xcrun {args:?} が失敗した:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn xcrun_line(arg: &str) -> String {
    String::from_utf8(xcrun(&[arg]).stdout)
        .expect("xcrun の出力が UTF-8 でない")
        .trim()
        .to_owned()
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var_os("CARGO_FEATURE_COREAI").is_none()
        || std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos")
    {
        return;
    }
    println!("cargo:rerun-if-changed={SOURCE}");
    println!("cargo:rerun-if-changed={HEADER}");
    for name in ["DEVELOPER_DIR", "SDKROOT", "TOOLCHAINS"] {
        println!("cargo:rerun-if-env-changed={name}");
    }

    println!("cargo:rerun-if-env-changed={DEPLOYMENT_ENV}");
    assert_eq!(
        std::env::var(DEPLOYMENT_ENV).as_deref(),
        Ok(DEPLOYMENT_TARGET),
        "feature `coreai` は {DEPLOYMENT_ENV}={DEPLOYMENT_TARGET} を付けてビルドする"
    );

    let version = xcrun_line("--show-sdk-version");
    let major: u32 = version
        .split('.')
        .next()
        .and_then(|v| v.parse().ok())
        .expect("SDK の版を読めない");
    assert!(
        major >= MIN_SDK_MAJOR,
        "feature `coreai` には macOS {MIN_SDK_MAJOR} 以降の SDK が要る（今は {version}）。Xcode を替えるか、feature を外す"
    );

    let sdk = xcrun_line("--show-sdk-path");
    // SDK が替わったら（Xcode の更新）作り直す
    println!("cargo:rerun-if-changed={sdk}/SDKSettings.json");
    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86_64") => "x86_64",
        other => panic!("知らないアーキテクチャ: {other:?}"),
    };
    let target = format!("{arch}-apple-macosx{DEPLOYMENT_TARGET}");
    let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR が無い");
    let lib = Path::new(&out_dir).join(format!("lib{LIB}.a"));
    let lib = lib.to_str().expect("OUT_DIR が UTF-8 でない");
    xcrun(&[
        "swiftc",
        "-emit-library",
        "-static",
        "-parse-as-library",
        "-O",
        "-whole-module-optimization",
        "-swift-version",
        "6",
        "-warnings-as-errors",
        "-module-name",
        "IkariCoreAI",
        "-target",
        &target,
        "-sdk",
        &sdk,
        "-import-objc-header",
        HEADER,
        "-o",
        lib,
        SOURCE,
    ]);

    println!("cargo:rustc-link-search=native={out_dir}");
    println!("cargo:rustc-link-lib=static={LIB}");
    // Swift のランタイム（OS にあるもの）と Core AI は、オブジェクトの中の指定（autolink）でリンクされる。探す場所だけ渡す
    println!("cargo:rustc-link-search=native={sdk}/usr/lib/swift");
}
