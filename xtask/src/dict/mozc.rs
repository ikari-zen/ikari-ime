//! `cargo xtask dict --source mozc`。Mozc の元データから `data/build/dict-mozc/` に辞書を作る。
//!
//! Sudachi の辞書（`data/build/dict/`）とは入力も出力も別で、互いに触らない。ビルドは短いので、最新かの判定はせず毎回作り直す。

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::{Args, BUILD_INFO_FORMAT, BUILDER_PACKAGE, OUTPUT_PREFIX, RemoveOnDrop, mk};
use crate::data::consts::LibConsts;
use crate::data::run::{Failure, cargo, log, repo_root, run as exec};
use crate::data::sha256::sha256_file;

const OUT_DIR: &str = "dict-mozc";
const DICTIONARY_FILES: usize = 10;
const VECTORS_FILE: &str = "vectors.bin";

/// 元データのファイル（BUILD_INFO の並び）
fn input_files(raw: &Path) -> Vec<PathBuf> {
    ["id.def", "connection_single_column.txt"]
        .into_iter()
        .map(str::to_owned)
        .chain((0..DICTIONARY_FILES).map(|i| format!("dictionary{i:02}.txt")))
        .map(|name| raw.join(name))
        .collect()
}

/// Sudachi だけの引数が指定されていれば、黙って無視せずエラーにする
fn check_args(args: &Args) -> Result<&Path, Failure> {
    let sudachi_only = args.town_cost.is_some()
        || args.chain_cost.is_some()
        || args.chain_municipality_cost.is_some()
        || args.no_chain
        || args.policy.is_some()
        || args.no_webwords
        || args.webwords_overrides_given()
        || args.total_overrides.is_some()
        || args.mark_list_out.is_some();
    if sudachi_only {
        return Err(Failure::new(
            "--source mozc では、Sudachi 用の引数（地名、連なり、ポリシー、外来語、上書き表）は使えません",
        ));
    }
    args.mozc_raw.as_deref().ok_or_else(|| {
        Failure::new("--source mozc には --mozc-raw <元データのディレクトリ> が要ります")
    })
}

fn builder_args(raw: &Path, out: &Path) -> Vec<OsString> {
    vec![
        "--source".into(),
        "mozc".into(),
        "--mozc-raw".into(),
        raw.into(),
        "--out".into(),
        out.into(),
    ]
}

/// `<key>.<ファイル名>=<大きさ> <sha256>`
fn info_line(key: &str, path: &Path) -> Result<String, Failure> {
    let fail = |e: std::io::Error| Failure::new(format!("{}: {e}", path.display()));
    let size = std::fs::metadata(path).map_err(fail)?.len();
    let sha = sha256_file(path).map_err(|e| Failure::new(format!("{}: {e}", path.display())))?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    Ok(format!("{key}{name}={size} {sha}\n"))
}

pub(super) fn run(args: &Args) -> Result<(), Failure> {
    let raw = check_args(args)?;
    let inputs = input_files(raw);
    let mut info = format!("{BUILD_INFO_FORMAT}\nsource=mozc\n");
    for input in &inputs {
        info.push_str(&info_line("input.", input)?);
    }

    let root = repo_root();
    let consts = LibConsts::load(&root).map_err(|e| Failure::new(e.to_string()))?;
    let chive_name = consts
        .get("CHIVE_NAME")
        .map_err(|e| Failure::new(e.to_string()))?;
    let data = args.data.clone().unwrap_or_else(|| root.join("data"));
    if data.as_os_str().is_empty() {
        return Err(Failure::new("--data が空です"));
    }
    let build = data.join("build");
    let chive = data
        .join("raw/chive")
        .join(chive_name)
        .join(format!("{chive_name}.txt"));

    log("ikari-dict-builder をビルド");
    exec(cargo(&root).args(["build", "--release", "--locked", "-p", BUILDER_PACKAGE]))?;
    let builder = root
        .join("target")
        .join("release")
        .join(format!("{BUILDER_PACKAGE}{}", std::env::consts::EXE_SUFFIX));

    let new = build.join(format!("{OUT_DIR}.new"));
    let _ = std::fs::remove_dir_all(&new);
    mk(&build)?;
    // 失敗したら途中のものを残さない
    let mut guard = RemoveOnDrop(Some(new.clone()));
    log(&format!("Mozc の辞書を作る -> {}", new.display()));
    exec(Command::new(&builder).args(builder_args(raw, &new)))?;
    let mut outputs = vec!["grammar.bin", "system.dict"];
    if chive.is_file() {
        info.push_str(&info_line("input.", &chive)?);
        log("vectors.bin を作る");
        exec(
            Command::new(&builder)
                .arg("vectors")
                .arg("--chive")
                .arg(&chive)
                .arg("--dict")
                .arg(&new)
                .arg("--out")
                .arg(new.join(VECTORS_FILE)),
        )?;
        outputs.push(VECTORS_FILE);
    } else {
        log(&format!(
            "chiVe がないので {VECTORS_FILE} は作りません（{}）",
            chive.display()
        ));
    }
    log("検証");
    exec(Command::new(&builder).arg("--verify").arg(&new))?;
    for file in outputs {
        info.push_str(&info_line(OUTPUT_PREFIX, &new.join(file))?);
    }
    std::fs::write(new.join("BUILD_INFO"), &info)
        .map_err(|e| Failure::new(format!("BUILD_INFO を書けません: {e}")))?;

    let dict = build.join(OUT_DIR);
    swap(&new, &dict, &build.join(format!("{OUT_DIR}.prev")))?;
    guard.0 = None;
    log(&format!("完了: {}", dict.display()));
    Ok(())
}

/// dict -> prev、new -> dict に入れ替える（旧版を 1 世代残す）
fn swap(new: &Path, dict: &Path, prev: &Path) -> Result<(), Failure> {
    let rename = |from: &Path, to: &Path| {
        std::fs::rename(from, to).map_err(|e| {
            Failure::new(format!(
                "{} を {} にできません: {e}",
                from.display(),
                to.display()
            ))
        })
    };
    if dict.is_dir() {
        let _ = std::fs::remove_dir_all(prev);
        rename(dict, prev)?;
    }
    rename(new, dict)
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::super::{Source, run_command};
    use super::*;

    #[derive(Debug, Parser)]
    struct Cli {
        #[command(flatten)]
        args: Args,
    }

    fn parse(extra: &[&str]) -> Args {
        Cli::try_parse_from([&["x"], extra].concat()).unwrap().args
    }

    #[test]
    fn source_defaults_to_sudachi() {
        assert_eq!(parse(&[]).source, Source::Sudachi);
        assert_eq!(parse(&["--source", "mozc"]).source, Source::Mozc);
    }

    #[test]
    fn mismatched_arguments_stop_before_building() {
        let raw = ["--source", "mozc", "--mozc-raw", "raw"];
        assert_eq!(check_args(&parse(&raw)).unwrap(), Path::new("raw"));
        assert!(run_command(parse(&["--mozc-raw", "raw"])).is_err());
        assert!(check_args(&parse(&raw[..2])).is_err());
        for extra in [
            &["--no-chain"][..],
            &["--policy", "p"],
            &["--webwords-cost", "1"],
        ] {
            assert!(
                check_args(&parse(&[&raw, extra].concat())).is_err(),
                "{extra:?}"
            );
        }
    }

    #[test]
    fn missing_raw_files_stop_before_building() {
        let raw = tempfile::tempdir().unwrap();
        let raw = raw.path().to_string_lossy().into_owned();
        let error = run_command(parse(&["--source", "mozc", "--mozc-raw", &raw])).unwrap_err();
        assert!(error.message.contains("id.def"), "{error}");
    }

    #[test]
    fn swap_keeps_one_previous_generation() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name);
        for generation in ["1", "2", "3"] {
            std::fs::create_dir(path("new")).unwrap();
            std::fs::write(path("new").join("g"), generation).unwrap();
            swap(&path("new"), &path("dict"), &path("prev")).unwrap();
        }
        let read = |name: &str| std::fs::read_to_string(path(name).join("g")).unwrap();
        assert_eq!((read("dict"), read("prev")), ("3".into(), "2".into()));
        assert!(!path("new").exists());
    }
}
