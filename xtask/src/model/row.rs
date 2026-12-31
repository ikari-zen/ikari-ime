//! `cargo xtask model row`（docs/reranker-release-swap.md）。学習側の公開用の束のディレクトリから、モデルの表の製品の行の
//! うち束で決まる値（`resource/src/models/product_reranker.rs`）を作る。sha256 を手で書き写さないための道具。
//!
//! 束の中: `bundle.json`（版と asset の sha256・大きさ）、`files.tsv`（tar の中のファイルごとの値）、`<版>-int8.tar`。
//! 書かれた値は信じず、tar の実物を読んで照らし、合ったときだけ出す。束は書き換えない。通信しない。
//! 束に無い値（`alpha`、締め切り）は扱わない（`resource/src/models.rs`）。

use std::cell::RefCell;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufReader, Write};
use std::path::{Path, PathBuf};

use ikari_resource::models::check_reranker_id;
use ikari_resource::sha256::is_sha256_hex;
use ikari_resource::ustar::read_archive;
use ikari_resource::{RERANKER_FILES, RERANKER_MAX_CANDIDATES_LIMIT, sha256_file};

use super::ustar::Expected;
use crate::XtaskError;
use crate::data::run::repo_root;

const BUNDLE_JSON: &str = "bundle.json";
const FILES_TSV: &str = "files.tsv";
const FILES_TSV_HEADER: &str = "form\tpath\tsize\tsha256";
/// `files.tsv` の `form` の列のうち、Core ML の tar の分
const FORM_CORE_ML: &str = "coreml";
/// 候補の上限と入力の版を読むファイル（tar の中）
const MODEL_JSON: &str = "ikari-reranker-model.json";
const ID_PREFIX: &str = "ikari-reranker-";
/// Release の置き場（ADR 0089 §4。タグは版、asset は tar の名前）
const RELEASE_URL_BASE: &str = "https://github.com/ikari-zen/ikari-reranker/releases/download";
/// 生成物の場所（リポジトリの根から）
const GENERATED: &str = "resource/src/models/product_reranker.rs";

/// `row` の引数
#[derive(Debug, clap::Args)]
pub struct Args {
    /// 公開用の束のディレクトリ（読むだけ）
    #[arg(long)]
    bundle: PathBuf,
    /// 標準出力に出す代わりに、表のファイル（resource/src/models/product_reranker.rs）を書き換える
    #[arg(long)]
    write: bool,
}

/// 照らし終えた値
#[derive(Debug, PartialEq, Eq)]
struct Row {
    id: String,
    tar_sha256: String,
    tar_size: u64,
    inputs_version: u32,
    /// 表の並び（パスの昇順）
    files: Vec<FileRow>,
}

#[derive(Debug, PartialEq, Eq)]
struct FileRow {
    path: String,
    size: u64,
    sha256: String,
}

fn err(message: impl Into<String>) -> XtaskError {
    XtaskError(message.into())
}

fn io_err(path: &Path, e: std::io::Error) -> XtaskError {
    err(format!("{}: {e}", path.display()))
}

pub fn run(args: &Args) -> Result<(), XtaskError> {
    let row = read_bundle(&args.bundle)?;
    let text = render(&row)?;
    if args.write {
        let path = repo_root().join(GENERATED);
        std::fs::write(&path, text).map_err(|e| io_err(&path, e))?;
        println!("{}: {}", row.id, path.display());
    } else {
        print!("{text}");
    }
    Ok(())
}

/// 束を読み、書かれた値と tar の実物が合うことを確かめる
fn read_bundle(dir: &Path) -> Result<Row, XtaskError> {
    let read = |name: &str| {
        let path = dir.join(name);
        std::fs::read_to_string(&path).map_err(|e| io_err(&path, e))
    };
    let bundle: serde_json::Value = serde_json::from_str(&read(BUNDLE_JSON)?)
        .map_err(|e| err(format!("{BUNDLE_JSON} を読めません: {e}")))?;
    let id = bundle["release"]
        .as_str()
        .ok_or_else(|| err(format!("{BUNDLE_JSON} に release がありません")))?
        .to_owned();
    check_reranker_id(&id).map_err(err)?;

    let tar_name = tar_name(&id);
    let asset = &bundle["assets"][tar_name.as_str()];
    let (Some(tar_sha256), Some(tar_size)) = (asset["sha256"].as_str(), asset["bytes"].as_u64())
    else {
        return Err(err(format!(
            "{BUNDLE_JSON} の assets に {tar_name} がありません"
        )));
    };
    let tar = dir.join(&tar_name);
    let got_size = std::fs::metadata(&tar).map_err(|e| io_err(&tar, e))?.len();
    let got_sha256 = sha256_file(&tar).map_err(|e| io_err(&tar, e))?;
    if (got_size, got_sha256.as_str()) != (tar_size, tar_sha256) {
        return Err(err(format!(
            "{tar_name} の実物が {BUNDLE_JSON} の値と違います"
        )));
    }

    let files = parse_files(&read(FILES_TSV)?)?;
    let model_json = check_tar(&tar, &id, &files)?;
    Ok(Row {
        inputs_version: inputs_version(&model_json)?,
        id,
        tar_sha256: got_sha256,
        tar_size,
        files,
    })
}

fn tar_name(id: &str) -> String {
    format!("{id}-int8.tar")
}

/// `files.tsv` の Core ML の行（パスの昇順）。並びは表の [`RERANKER_FILES`] と同じであること
fn parse_files(tsv: &str) -> Result<Vec<FileRow>, XtaskError> {
    let mut lines = tsv.lines();
    if lines.next() != Some(FILES_TSV_HEADER) {
        return Err(err(format!("{FILES_TSV} の見出しが違います")));
    }
    let mut files = Vec::new();
    for line in lines {
        let bad = || err(format!("{FILES_TSV} の行の形が違います: {line}"));
        let columns: Vec<&str> = line.split('\t').collect();
        let [form, path, size, sha256] = columns[..] else {
            return Err(bad());
        };
        if form != FORM_CORE_ML {
            continue;
        }
        if !is_sha256_hex(sha256) {
            return Err(bad());
        }
        files.push(FileRow {
            path: path.to_owned(),
            size: size.parse().map_err(|_| bad())?,
            sha256: sha256.to_owned(),
        });
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    if !files.iter().map(|f| f.path.as_str()).eq(RERANKER_FILES) {
        return Err(err(format!(
            "{FILES_TSV} の {FORM_CORE_ML} のファイルが、表の RERANKER_FILES と違います"
        )));
    }
    Ok(files)
}

/// tar の中身を数えるだけの書き先。`keep` があれば、中身をそこへ写す
struct Sink<'a> {
    keep: Option<&'a RefCell<Vec<u8>>>,
}

impl Write for Sink<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if let Some(keep) = self.keep {
            keep.borrow_mut().extend_from_slice(buf);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// tar の項目が `files` と（名前・順・大きさ・sha256 まで）合うことを、展開せずに確かめ、[`MODEL_JSON`] の中身を返す
fn check_tar(tar: &Path, id: &str, files: &[FileRow]) -> Result<Vec<u8>, XtaskError> {
    let expected: Vec<Expected<'_>> = files
        .iter()
        .map(|f| Expected {
            name: format!("{id}/{}", f.path),
            path: &f.path,
            size: f.size,
            sha256: &f.sha256,
        })
        .collect();
    let model_json = RefCell::new(Vec::new());
    let file = File::open(tar).map_err(|e| io_err(tar, e))?;
    read_archive(&mut BufReader::new(file), &expected, |want| {
        Ok(Sink {
            keep: (want.path == MODEL_JSON).then_some(&model_json),
        })
    })?;
    Ok(model_json.into_inner())
}

/// 入力の仕様の版（`inputs_spec` の末尾の数）。候補の上限 `k` が表の上限と違うモデルは、行を作らない
fn inputs_version(model_json: &[u8]) -> Result<u32, XtaskError> {
    let model: serde_json::Value = serde_json::from_slice(model_json)
        .map_err(|e| err(format!("{MODEL_JSON} を読めません: {e}")))?;
    if model["k"].as_u64() != Some(RERANKER_MAX_CANDIDATES_LIMIT as u64) {
        return Err(err(format!(
            "{MODEL_JSON} の k が RERANKER_MAX_CANDIDATES_LIMIT（{RERANKER_MAX_CANDIDATES_LIMIT}）と違います"
        )));
    }
    model["inputs_spec"]
        .as_str()
        .and_then(|s| s.rsplit_once('/'))
        .and_then(|(_, n)| n.parse().ok())
        .ok_or_else(|| err(format!("{MODEL_JSON} の inputs_spec の版を読めません")))
}

/// 3 桁ごとに `_` で区切る（リポジトリの数の書き方）
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push('_');
        }
        out.push(c);
    }
    out
}

/// 生成物の本文（rustfmt を通した形）
fn render(row: &Row) -> Result<String, XtaskError> {
    let version = row
        .id
        .strip_prefix(ID_PREFIX)
        .ok_or_else(|| err("ID の前置きが違います"))?;
    let size_word = version.split('-').next().unwrap_or(version);
    let mut out = format!(
        "//! 製品の ikari-reranker の行のうち、公開用の束から決まる値。**生成物。手で直さない**
//! （`cargo xtask model row --bundle <束> --write` が、束の実物と照らして書く。docs/reranker-release-swap.md）

use super::ModelFile;

pub(super) const ID: &str = \"{id}\";
pub(super) const DISPLAY_NAME: &str = \"ikari-reranker {size_word}\";
pub(super) const TAR_URL: &str = \"{RELEASE_URL_BASE}/{version}/{tar}\";
pub(super) const TAR_SHA256: &str =
    \"{tar_sha256}\";
pub(super) const TAR_SIZE: u64 = {tar_size};
pub(super) const INPUTS_VERSION: u32 = {inputs_version};
pub(super) const FILES: &[ModelFile] = &[
",
        id = row.id,
        tar = tar_name(&row.id),
        tar_sha256 = row.tar_sha256,
        tar_size = grouped(row.tar_size),
        inputs_version = row.inputs_version,
    );
    for f in &row.files {
        // String への書き込みは失敗しない
        let _ = write!(
            out,
            "    ModelFile {{\n        path: \"{}\",\n        sha256: \"{}\",\n        size: {},\n    }},\n",
            f.path,
            f.sha256,
            grouped(f.size)
        );
    }
    out.push_str("];\n");
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ustar::Writer;
    use ikari_resource::models::PRODUCT_RERANKER_ID;
    use ikari_resource::{ModelSource, model_by_id, sha256_reader};

    const ID: &str = "ikari-reranker-310m-20270101-0000";

    /// 小さな束を作る（`model_json` は tar の中のモデルの記述）
    fn write_bundle(dir: &Path, model_json: &str) {
        let sha = |b: &[u8]| sha256_reader(b).unwrap();
        let mut tar = Writer::new(Vec::new());
        // Core AI の行は読み飛ばす
        let mut tsv = format!("{FILES_TSV_HEADER}\ncoreai\tmanifest.json\t1\tx\n");
        for path in RERANKER_FILES {
            let body = if path == MODEL_JSON { model_json } else { path };
            tar.append_bytes(&format!("{ID}/{path}"), body.as_bytes())
                .unwrap();
            let (size, sha) = (body.len(), sha(body.as_bytes()));
            tsv.push_str(&format!("{FORM_CORE_ML}\t{path}\t{size}\t{sha}\n"));
        }
        let tar = tar.finish().unwrap();
        let bundle = serde_json::json!({
            "release": ID,
            "assets": { tar_name(ID): { "sha256": sha(&tar), "bytes": tar.len() } },
        });
        std::fs::write(dir.join(tar_name(ID)), tar).unwrap();
        std::fs::write(dir.join(FILES_TSV), tsv).unwrap();
        std::fs::write(dir.join(BUNDLE_JSON), bundle.to_string()).unwrap();
    }

    const GOOD_MODEL: &str = r#"{"k":32,"inputs_spec":"x/2"}"#;

    #[test]
    fn a_good_bundle_gives_the_row() {
        let dir = tempfile::tempdir().unwrap();
        write_bundle(dir.path(), GOOD_MODEL);
        let row = read_bundle(dir.path()).unwrap();
        assert_eq!((row.id.as_str(), row.inputs_version), (ID, 2));
        let text = render(&row).unwrap();
        assert!(text.contains("\"ikari-reranker 310m\""), "{text}");
        assert!(
            text.contains(
                "/download/310m-20270101-0000/ikari-reranker-310m-20270101-0000-int8.tar\""
            ),
            "{text}"
        );
    }

    #[test]
    fn values_that_differ_from_the_real_tar_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        write_bundle(dir.path(), GOOD_MODEL);
        // files.tsv の 1 つの sha256 だけが違う
        let tsv_path = dir.path().join(FILES_TSV);
        let tsv = std::fs::read_to_string(&tsv_path).unwrap();
        let sha = sha256_reader("README.md".as_bytes()).unwrap();
        std::fs::write(&tsv_path, tsv.replace(&sha, &"0".repeat(64))).unwrap();
        assert!(read_bundle(dir.path()).is_err());
        // ファイルが足りない
        let short: Vec<&str> = tsv.lines().filter(|l| !l.contains("README.md")).collect();
        std::fs::write(&tsv_path, short.join("\n")).unwrap();
        assert!(read_bundle(dir.path()).is_err());
        std::fs::write(&tsv_path, tsv).unwrap();
        assert!(read_bundle(dir.path()).is_ok());
        // tar の実物が bundle.json と違う
        let tar = dir.path().join(tar_name(ID));
        let mut bytes = std::fs::read(&tar).unwrap();
        bytes.push(0);
        std::fs::write(&tar, bytes).unwrap();
        assert!(read_bundle(dir.path()).is_err());
    }

    #[test]
    fn a_model_with_another_candidate_limit_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        write_bundle(dir.path(), r#"{"k":16,"inputs_spec":"x/2"}"#);
        assert!(read_bundle(dir.path()).is_err());
    }

    /// 生成物が、今の道具の出す形のまま（手で直していない）
    #[test]
    fn the_checked_in_file_is_what_this_command_writes() {
        let spec = model_by_id(PRODUCT_RERANKER_ID).unwrap();
        let Some(ModelSource::Tar { sha256, size, .. }) = spec.source else {
            panic!("the reranker row has a tar source");
        };
        let ikari_resource::ModelProfileKind::Reranker(profile) = spec.profile else {
            panic!("the reranker row has a reranker profile");
        };
        let row = Row {
            id: spec.id.to_owned(),
            tar_sha256: sha256.to_owned(),
            tar_size: size,
            inputs_version: profile.inputs_version,
            files: spec
                .files
                .iter()
                .map(|f| FileRow {
                    path: f.path.to_owned(),
                    size: f.size,
                    sha256: f.sha256.to_owned(),
                })
                .collect(),
        };
        // Windows の checkout は改行を CRLF にすることがある。中身の比較なので改行は揃える
        let text = std::fs::read_to_string(repo_root().join(GENERATED))
            .unwrap()
            .replace("\r\n", "\n");
        assert_eq!(render(&row).unwrap(), text);
    }
}
