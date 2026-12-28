//! `cargo xtask model pack`（ADR 0089 §5.1）。自前の小さな ustar の書き手で、決まった並び・決まったヘッダの tar を作る
//! （並びはパスの昇順、mtime 0、uid・gid 0、名前は空、モード 0644、ディレクトリの項目なし、圧縮なし）。
//! 止めるもの: 並びが違う、manifest の一覧と実物が合わない、リンクや通常のファイル以外、内部名・ホームのパス・非公開の語。
//!
//! 入力は `from/ikari-reranker-<版>/`（1 つだけ）。出力は `out/ikari-reranker-<版>-<精度>.tar`。精度は
//! `manifest.json` の `precision`（`int8`・`fp16`）で、`compiled/ikari-reranker-<精度>.mlmodelc/` の名前と合うこと。
//! 通信しない。入力を書き換えない。

use std::fs::File;
use std::io::{BufWriter, Read};
use std::path::{Path, PathBuf};

use ikari_resource::sha256::is_sha256_hex;
use ikari_resource::{RERANKER_FILES, sha256_file};

use super::ustar::Writer;
use crate::XtaskError;
use crate::scan::{DEV_LM_MARKS, find};

/// manifest の名前（tar に入れるが、自分自身の sha256 は一覧に持たない）
const MANIFEST_NAME: &str = "manifest.json";
/// 表の `RERANKER_FILES` が持つ精度の語（`compiled/` の下の名前の部分）
const TABLE_PRECISION: &str = "int8";
/// 受ける精度の語
const PRECISIONS: [&str; 2] = ["int8", "fp16"];
/// 最上位のディレクトリの名前の前置き
const TOP_PREFIX: &str = "ikari-reranker-";
/// 書き出しに残っていてはいけない、手元の場所の印（ホームと作業の場所。ADR 0089 §5.1）。
/// 大小は区別する（`/users/` のような URL の道を誤って止めないため。大小の同一視は非公開の語だけ、それも ASCII だけ。
/// ASCII 以外の文字の大小は同一視しない）
const PATH_MARKS: [&str; 9] = [
    "/Users/",
    "/home/",
    "/root/",
    "/mnt/",
    "/private/",
    "/var/folders/",
    "/tmp/",
    "/Volumes/",
    "C:\\Users\\",
];
/// JSON のファイルの拡張子（パースした文字列も走査する。`\/` や `\uXXXX` のエスケープで走査をすり抜けさせない）
const JSON_EXT: &str = ".json";

/// `pack` の入力
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackRequest {
    /// 学習側の書き出しのディレクトリ
    pub from: PathBuf,
    /// tar を書くディレクトリ
    pub out: PathBuf,
    /// 非公開の語の走査（公開すると取り消せないので、省略できない）
    pub deny: DenyWords,
}

/// 非公開の語の走査の指定。一覧を渡すか、飛ばすと明示するかのどちらか（付け忘れで黙って飛ばさない）
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DenyWords {
    /// 一覧のファイル（リポジトリの外）
    File(PathBuf),
    /// 一覧なし（`--no-deny-words`。試験用。内部名の印とパスの走査は残る）
    Skip,
}

/// tar に入れたファイル 1 つ（表の `ModelFile` に貼る値）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackedFile {
    /// モデルのディレクトリからの相対（区切りは `/`）
    pub path: String,
    pub sha256: String,
    pub size: u64,
}

/// `pack` の出力（表の `ModelSource::Tar` と `files` に貼る値）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackOutput {
    /// 書いた tar
    pub tar: PathBuf,
    pub tar_sha256: String,
    pub tar_size: u64,
    /// パスの昇順
    pub files: Vec<PackedFile>,
}

impl PackOutput {
    /// 表に貼る値（人が読む。語は含まない）
    pub fn report(&self) -> String {
        let mut out = format!(
            "tar: {}\n  sha256: {}\n  size: {}\nfiles:\n",
            self.tar.display(),
            self.tar_sha256,
            self.tar_size
        );
        for f in &self.files {
            out.push_str(&format!(
                "  ModelFile {{ path: \"{}\", sha256: \"{}\", size: {} }},\n",
                f.path, f.sha256, f.size
            ));
        }
        out
    }
}

fn err(message: impl Into<String>) -> XtaskError {
    XtaskError(message.into())
}

fn io_err(path: &Path, e: std::io::Error) -> XtaskError {
    err(format!("{}: {e}", path.display()))
}

/// 最上位のディレクトリの名前から版を取り出す（`ikari-reranker-130m-r1` → `130m-r1`、`ikari-reranker-130m-20261231-0930` → `130m-20261231-0930`）
fn version_of(top: &str) -> Option<&str> {
    // 名前の決まりは表と同じ検査（`<大きさ>-r<N>` か `<大きさ>-YYYYMMDD-HHMM`。ADR 0091 §0 の 6）
    ikari_resource::models::check_reranker_id(top).ok()?;
    top.strip_prefix(TOP_PREFIX)
}

/// `dir` の下の通常のファイルを、`/` 区切りの相対パスで集める。リンクとそのほか（ソケットなど）は誤り
fn walk(dir: &Path, rel: &str, out: &mut Vec<String>) -> Result<(), XtaskError> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| io_err(dir, e))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| io_err(dir, e))?;
    names.sort_by_key(|e| e.file_name());
    for entry in names {
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| err(format!("UTF-8 でない名前があります: {}", dir.display())))?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path).map_err(|e| io_err(&path, e))?;
        let relative = if rel.is_empty() {
            name
        } else {
            format!("{rel}/{name}")
        };
        if meta.is_dir() {
            walk(&path, &relative, out)?;
        } else if meta.is_file() {
            out.push(relative);
        } else {
            return Err(err(format!(
                "通常のファイルでもディレクトリでもないものがあります（リンクなど）: {relative}"
            )));
        }
    }
    Ok(())
}

/// 非公開の語の一覧を読む（1 行 1 語。空行と `#` の行は読み飛ばす）
fn read_deny_words(path: &Path) -> Result<Vec<String>, XtaskError> {
    let text = std::fs::read_to_string(path).map_err(|e| io_err(path, e))?;
    // 先頭の BOM は外す（付いていると 1 語目が当たらない）
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let words: Vec<String> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_owned)
        .collect();
    if words.is_empty() {
        return Err(err(format!(
            "{} に語がありません（走査を飛ばすときは --no-deny-words）",
            path.display()
        )));
    }
    Ok(words)
}

/// 探す語の並び（UTF-8、UTF-16LE、UTF-16BE の順）。UTF-16 の文書の中の語も見逃さない
fn encodings(word: &str) -> [Vec<u8>; 3] {
    [
        word.as_bytes().to_vec(),
        word.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        word.encode_utf16().flat_map(u16::to_be_bytes).collect(),
    ]
}

fn find_any_encoding(bytes: &[u8], word: &str, ignore_case: bool) -> bool {
    encodings(word)
        .iter()
        .any(|needle| find(bytes, needle, ignore_case))
}

/// 1 つのバイト列に残っていてはいけないもの。語そのものは誤りの文に書かない（非公開の語の一覧の中身を漏らさない）
fn leaks(bytes: &[u8], deny: &[String]) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for mark in DEV_LM_MARKS {
        if find_any_encoding(bytes, mark, true) {
            found.push(format!("内部名の印 `{mark}`"));
        }
    }
    for mark in PATH_MARKS {
        if find_any_encoding(bytes, mark, false) {
            found.push(format!("手元の場所のパス `{mark}`"));
        }
    }
    for (i, word) in deny.iter().enumerate() {
        if find_any_encoding(bytes, word, true) {
            found.push(format!("非公開の語（一覧の {} 語目）", i + 1));
        }
    }
    found
}

/// JSON の中の文字列（キーと値。エスケープを戻したもの）を改行でつなぐ。JSON として読めなければ空
fn json_strings(bytes: &[u8]) -> Vec<u8> {
    fn walk(value: &serde_json::Value, out: &mut Vec<u8>) {
        match value {
            serde_json::Value::String(s) => {
                out.extend_from_slice(s.as_bytes());
                out.push(b'\n');
            }
            serde_json::Value::Array(items) => items.iter().for_each(|v| walk(v, out)),
            serde_json::Value::Object(map) => {
                for (k, v) in map {
                    out.extend_from_slice(k.as_bytes());
                    out.push(b'\n');
                    walk(v, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    if let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes) {
        walk(&value, &mut out);
    }
    out
}

/// 1 つのファイルの中身の問題の文（生のバイト列と、JSON ならパースした文字列の両方を走査する。重複は除く）
fn file_leaks(path: &str, bytes: &[u8], deny: &[String]) -> Vec<String> {
    let mut found = leaks(bytes, deny);
    if path.ends_with(JSON_EXT) {
        found.extend(leaks(&json_strings(bytes), deny));
    }
    found.sort();
    found.dedup();
    found
}

/// 表の `RERANKER_FILES`（int8）から、精度の語を置き換えた、あるべきパスの並び
fn expected_paths(precision: &str) -> Vec<String> {
    RERANKER_FILES
        .iter()
        .map(|p| {
            p.replace(
                &format!("ikari-reranker-{TABLE_PRECISION}.mlmodelc"),
                &format!("ikari-reranker-{precision}.mlmodelc"),
            )
        })
        .collect()
}

/// manifest の `files` を読む（`path`・`sha256`・`size`）。manifest 自身は一覧に持たない
fn manifest_files(manifest: &serde_json::Value) -> Result<Vec<PackedFile>, XtaskError> {
    let list = manifest
        .get("files")
        .and_then(|v| v.as_array())
        .ok_or_else(|| err("manifest.json に files の一覧がありません"))?;
    list.iter()
        .map(|item| {
            let path = item.get("path").and_then(|v| v.as_str());
            let sha256 = item.get("sha256").and_then(|v| v.as_str());
            let size = item.get("size").and_then(|v| v.as_u64());
            match (path, sha256, size) {
                (Some(path), Some(sha256), Some(size)) if is_sha256_hex(sha256) => Ok(PackedFile {
                    path: path.to_owned(),
                    sha256: sha256.to_owned(),
                    size,
                }),
                _ => Err(err("manifest.json の files の項目の形が違います")),
            }
        })
        .collect()
}

/// tar を作る
pub fn pack(request: &PackRequest) -> Result<PackOutput, XtaskError> {
    // 1. 入力は、最上位のディレクトリ 1 つだけ
    let mut tops = Vec::new();
    walk_top(&request.from, &mut tops)?;
    let [top] = tops.as_slice() else {
        return Err(err(
            "--from の下には、ikari-reranker-<版>/ のディレクトリが 1 つだけ必要です",
        ));
    };
    let version = version_of(top).ok_or_else(|| {
        err(format!(
            "最上位のディレクトリの名前が ikari-reranker-<版> ではありません: {top}"
        ))
    })?;
    let root = request.from.join(top);

    // 2. 実物の一覧
    let mut found = Vec::new();
    walk(&root, "", &mut found)?;
    found.sort();

    // 3. manifest: 名前、精度、一覧が実物と合う
    let manifest_path = root.join(MANIFEST_NAME);
    // 1 回だけ読む。検査した一覧と tar に入る manifest は、このバイト列で同じ
    let manifest_bytes = std::fs::read(&manifest_path).map_err(|e| io_err(&manifest_path, e))?;
    let manifest: serde_json::Value = serde_json::from_slice(&manifest_bytes)
        .map_err(|e| err(format!("manifest.json を読めません: {e}")))?;
    if manifest.get("name").and_then(|v| v.as_str()) != Some(top.as_str()) {
        return Err(err(
            "manifest.json の name が最上位のディレクトリの名前と違います",
        ));
    }
    let precision = manifest
        .get("precision")
        .and_then(|v| v.as_str())
        .filter(|p| PRECISIONS.contains(p))
        .ok_or_else(|| err("manifest.json の precision は int8 か fp16 です"))?;
    let want_paths = expected_paths(precision);
    if found != want_paths {
        return Err(err(format!(
            "書き出しのファイルの並びが ADR 0089 §4 と違います（あるべき {} 個、実物 {} 個）。差: {}",
            want_paths.len(),
            found.len(),
            diff(&want_paths, &found)
        )));
    }
    let declared = manifest_files(&manifest)?;
    let deny = match &request.deny {
        DenyWords::File(path) => read_deny_words(path)?,
        DenyWords::Skip => Vec::new(),
    };

    // 4. 各ファイルを 1 回だけ読み（メモリには 1 ファイルずつ。最大でも weight.bin の約 130 MB）、同じバイト列で
    //    sha256 の計算、走査、tar への書き込みをする（読むたびに差し替えられても、走査していない中身は入らない）。
    //    tar は一時のファイルに書き、すべての検査が通ってから置く
    std::fs::create_dir_all(&request.out).map_err(|e| io_err(&request.out, e))?;
    let tar = request
        .out
        .join(format!("{TOP_PREFIX}{version}-{precision}.tar"));
    let tmp = request
        .out
        .join(format!(".pack.{}.tmp", std::process::id()));
    let built = build_tar(&tmp, top, &root, &found, &declared, &manifest_bytes, &deny);
    let files = match built {
        Ok(files) => files,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
    };
    std::fs::rename(&tmp, &tar).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        io_err(&tar, e)
    })?;
    let tar_sha256 = sha256_file(&tar).map_err(|e| io_err(&tar, e))?;
    let tar_size = std::fs::metadata(&tar).map_err(|e| io_err(&tar, e))?.len();
    Ok(PackOutput {
        tar,
        tar_sha256,
        tar_size,
        files,
    })
}

/// 一時の tar を書く。manifest の一覧と合わない、または走査に当たったときは Err（呼び出し側が一時のファイルを消す）
fn build_tar(
    tmp: &Path,
    top: &str,
    root: &Path,
    found: &[String],
    declared: &[PackedFile],
    manifest_bytes: &[u8],
    deny: &[String],
) -> Result<Vec<PackedFile>, XtaskError> {
    // 同名の残りやリンクは（たどらず）消し、新しく作るときだけ開く
    super::fetch::remove_leftover(tmp)?;
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(tmp)
        .map_err(|e| io_err(tmp, e))?;
    let mut writer = Writer::new(BufWriter::new(file));
    let mut files = Vec::new();
    let mut problems = Vec::new();
    for path in found {
        let full = root.join(path);
        let mut bytes = Vec::new();
        if path == MANIFEST_NAME {
            // 検査に使った 1 回目のバイト列をそのまま tar に入れる
            bytes.extend_from_slice(manifest_bytes);
        } else {
            File::open(&full)
                .and_then(|mut f| f.read_to_end(&mut bytes))
                .map_err(|e| io_err(&full, e))?;
        }
        for what in leaks(path.as_bytes(), deny) {
            problems.push(format!("{path}（ファイル名）: {what}"));
        }
        for what in file_leaks(path, &bytes, deny) {
            problems.push(format!("{path}: {what}"));
        }
        files.push(PackedFile {
            path: path.clone(),
            sha256: ikari_resource::sha256_reader(&bytes[..]).map_err(|e| io_err(&full, e))?,
            size: bytes.len() as u64,
        });
        writer.append_bytes(&format!("{top}/{path}"), &bytes)?;
    }
    writer.finish()?;
    // manifest 自身は一覧に持たない。それ以外が実物と一致すること
    let listed: Vec<&PackedFile> = files.iter().filter(|f| f.path != MANIFEST_NAME).collect();
    let mut declared_sorted = declared.to_vec();
    declared_sorted.sort_by(|a, b| a.path.cmp(&b.path));
    if declared_sorted.len() != listed.len()
        || declared_sorted.iter().zip(&listed).any(|(d, r)| d != *r)
    {
        return Err(err(
            "manifest.json の files の一覧が実物（パス・sha256・大きさ）と合いません",
        ));
    }
    if !problems.is_empty() {
        return Err(err(format!(
            "書き出しに公開してはいけないものが残っています:\n  {}",
            problems.join("\n  ")
        )));
    }
    Ok(files)
}

/// `from` の直下の項目の名前を集める（ディレクトリ以外があれば誤り）
fn walk_top(from: &Path, out: &mut Vec<String>) -> Result<(), XtaskError> {
    for entry in std::fs::read_dir(from).map_err(|e| io_err(from, e))? {
        let entry = entry.map_err(|e| io_err(from, e))?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| err("UTF-8 でない名前があります"))?;
        let meta = std::fs::symlink_metadata(entry.path()).map_err(|e| io_err(from, e))?;
        if !meta.is_dir() {
            return Err(err(format!(
                "--from の直下にディレクトリでないものがあります: {name}"
            )));
        }
        out.push(name);
    }
    Ok(())
}

/// 並びの差（足りないものと余分なもの。最初の数件）
fn diff(want: &[String], got: &[String]) -> String {
    const SHOWN: usize = 5;
    let missing: Vec<&String> = want
        .iter()
        .filter(|w| !got.contains(w))
        .take(SHOWN)
        .collect();
    let extra: Vec<&String> = got
        .iter()
        .filter(|g| !want.contains(g))
        .take(SHOWN)
        .collect();
    format!("足りない {missing:?}、余分 {extra:?}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const TOP: &str = "ikari-reranker-test-r1";

    #[test]
    fn version_of_takes_both_name_forms_and_rejects_others() {
        assert_eq!(version_of("ikari-reranker-130m-r1"), Some("130m-r1"));
        assert_eq!(
            version_of("ikari-reranker-130m-20261231-0930"),
            Some("130m-20261231-0930")
        );
        assert_eq!(version_of("ikari-reranker-130m-20261231"), None);
        assert_eq!(version_of("ikari-reranker-130m-2026-1231"), None);
        assert_eq!(version_of("ikari-reranker-"), None);
    }

    /// 偽の小さな書き出し（`from/<TOP>/`）を作る。`manifest` を直す口を持つ
    fn fake_export(from: &Path, precision: &str, tweak: impl Fn(&str, &mut Vec<u8>)) {
        let root = from.join(TOP);
        let mut listed = Vec::new();
        let paths = expected_paths(precision);
        for path in &paths {
            if path == MANIFEST_NAME {
                continue;
            }
            let mut bytes = format!("fake content of {path}").into_bytes();
            tweak(path, &mut bytes);
            let full = root.join(path);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(&full, &bytes).unwrap();
            listed.push(serde_json::json!({
                "path": path,
                "sha256": ikari_resource::sha256_reader(&bytes[..]).unwrap(),
                "size": bytes.len(),
            }));
        }
        let manifest = serde_json::json!({
            "name": TOP, "precision": precision, "files": listed,
        });
        fs::write(root.join(MANIFEST_NAME), manifest.to_string()).unwrap();
    }

    fn request(dir: &Path, out: &str) -> PackRequest {
        PackRequest {
            from: dir.join("from"),
            out: dir.join(out),
            deny: DenyWords::Skip,
        }
    }

    #[test]
    fn same_input_gives_the_same_tar_and_a_precision_name() {
        let dir = tempfile::tempdir().unwrap();
        fake_export(&dir.path().join("from"), "int8", |_, _| {});
        let a = pack(&request(dir.path(), "out1")).unwrap();
        let b = pack(&request(dir.path(), "out2")).unwrap();
        assert_eq!(a.tar_sha256, b.tar_sha256);
        assert_eq!(a.tar_size, b.tar_size);
        assert_eq!(
            a.tar.file_name().unwrap().to_str().unwrap(),
            "ikari-reranker-test-r1-int8.tar"
        );
        assert_eq!(a.files.len(), RERANKER_FILES.len());
        assert!(a.files.windows(2).all(|w| w[0].path < w[1].path));
        assert_eq!(fs::read(&a.tar).unwrap(), fs::read(&b.tar).unwrap());
        // ディレクトリの項目を持たず、最上位の名前から始まる
        let out = std::process::Command::new("tar")
            .arg("-tf")
            .arg(&a.tar)
            .output()
            .unwrap();
        let listing = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(
            listing
                .lines()
                .all(|l| l.starts_with(&format!("{TOP}/")) && !l.ends_with('/'))
        );
        assert!(a.report().contains(&a.tar_sha256));
    }

    #[test]
    fn fp16_uses_its_own_directory_name_and_file_name() {
        let dir = tempfile::tempdir().unwrap();
        fake_export(&dir.path().join("from"), "fp16", |_, _| {});
        let out = pack(&request(dir.path(), "out")).unwrap();
        assert!(out.tar.to_str().unwrap().ends_with("-fp16.tar"));
        assert!(
            out.files
                .iter()
                .any(|f| f.path.contains("ikari-reranker-fp16.mlmodelc"))
        );
    }

    #[test]
    fn extract_of_a_packed_tar_matches_the_packed_values() {
        let dir = tempfile::tempdir().unwrap();
        fake_export(&dir.path().join("from"), "int8", |_, _| {});
        let packed = pack(&request(dir.path(), "out")).unwrap();
        let want: Vec<_> = packed
            .files
            .iter()
            .map(|f| super::super::ustar::Expected {
                name: format!("{TOP}/{}", f.path),
                path: &f.path,
                size: f.size,
                sha256: &f.sha256,
            })
            .collect();
        let dest = dir.path().join("dest");
        super::super::ustar::extract(&packed.tar, &want, &dest).unwrap();
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 8);
    }

    #[test]
    fn leaks_stop_the_pack_without_naming_private_words() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("from");
        fake_export(&from, "int8", |path, bytes| {
            if path == "README.md" {
                bytes.extend_from_slice(b" Acme-Secret-Org");
            }
        });
        let words = dir.path().join("deny.txt");
        fs::write(&words, "# comment\n\nacme-secret-org\n").unwrap();
        let mut req = request(dir.path(), "out");
        req.deny = DenyWords::File(words);
        let message = pack(&req).unwrap_err().to_string();
        assert!(message.contains("README.md") && message.contains("1 語目"));
        assert!(!message.to_lowercase().contains("acme"));
        assert!(
            !dir.path()
                .join("out")
                .join("ikari-reranker-test-r1-int8.tar")
                .exists()
        );
    }

    #[test]
    fn internal_names_and_home_paths_stop_the_pack() {
        for needle in [
            "a Susanoo b",
            "/Users/someone/x",
            "/home/u",
            "/mnt/c",
            "/root/",
        ] {
            let dir = tempfile::tempdir().unwrap();
            fake_export(&dir.path().join("from"), "int8", |path, bytes| {
                if path == "NOTICE.txt" {
                    bytes.extend_from_slice(needle.as_bytes());
                }
            });
            let message = pack(&request(dir.path(), "out")).unwrap_err().to_string();
            assert!(message.contains("NOTICE.txt"), "{needle}: {message}");
        }
    }

    fn leak_stops(path: &str, tail: Vec<u8>, deny: Option<&str>) {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("from");
        fake_export(&from, "int8", |p, bytes| {
            if p == path {
                *bytes = tail.clone();
            }
        });
        let mut req = request(dir.path(), "out");
        if let Some(word) = deny {
            let words = dir.path().join("deny.txt");
            fs::write(&words, word).unwrap();
            req.deny = DenyWords::File(words);
        }
        let message = pack(&req).unwrap_err().to_string();
        assert!(message.contains(path), "{message}");
        assert!(
            !dir.path()
                .join("out/ikari-reranker-test-r1-int8.tar")
                .exists()
        );
        assert!(
            fs::read_dir(dir.path().join("out"))
                .unwrap()
                .next()
                .is_none()
        );
    }

    #[test]
    fn more_path_marks_and_utf16_are_scanned() {
        for needle in [
            "/private/x",
            "/var/folders/zz",
            "/tmp/a",
            "/Volumes/D",
            "C:\\Users\\a",
        ] {
            leak_stops("NOTICE.txt", format!("x {needle}").into_bytes(), None);
        }
        let utf16le: Vec<u8> = "/Users/u"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let utf16be: Vec<u8> = "/Users/u"
            .encode_utf16()
            .flat_map(u16::to_be_bytes)
            .collect();
        leak_stops("NOTICE.txt", utf16le, None);
        leak_stops("NOTICE.txt", utf16be, None);
        let word: Vec<u8> = "Acme".encode_utf16().flat_map(u16::to_be_bytes).collect();
        leak_stops("README.md", word, Some("acme"));
        let internal: Vec<u8> = "susanoo"
            .encode_utf16()
            .flat_map(u16::to_be_bytes)
            .collect();
        leak_stops("README.md", internal, None);
    }

    #[test]
    fn json_escapes_do_not_hide_a_leak() {
        // `\/Users\/` と `\u0055sers` は生のバイト列には当たらないが、パースすると当たる
        leak_stops(
            "ikari-reranker-model.json",
            br#"{"a": "\/Users\/x"}"#.to_vec(),
            None,
        );
        leak_stops(
            "ikari-reranker-model.json",
            br#"{"a": "\u0053usanoo"}"#.to_vec(),
            None,
        );
        leak_stops(
            "ikari-reranker-model.json",
            br#"{"a": "\u0061cme"}"#.to_vec(),
            Some("acme"),
        );
    }

    #[test]
    fn the_manifest_in_the_tar_is_the_one_that_was_checked() {
        let dir = tempfile::tempdir().unwrap();
        fake_export(&dir.path().join("from"), "int8", |_, _| {});
        let packed = pack(&request(dir.path(), "out")).unwrap();
        let on_disk = fs::read(dir.path().join("from").join(TOP).join(MANIFEST_NAME)).unwrap();
        let tar = fs::read(&packed.tar).unwrap();
        assert!(tar.windows(on_disk.len()).any(|w| w == on_disk.as_slice()));
    }

    #[test]
    fn an_empty_deny_list_is_an_error_and_a_bom_is_stripped() {
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("empty.txt");
        fs::write(&empty, "# only a comment\n\n").unwrap();
        assert!(read_deny_words(&empty).is_err());
        let bom = dir.path().join("bom.txt");
        fs::write(&bom, "\u{feff}acme\nother\n").unwrap();
        assert_eq!(read_deny_words(&bom).unwrap(), ["acme", "other"]);
        // 1 語目が BOM 付きでも当たる
        let from = dir.path().join("from");
        fake_export(&from, "int8", |p, b| {
            if p == "README.md" {
                b.extend_from_slice(b" Acme");
            }
        });
        let mut req = request(dir.path(), "out");
        req.deny = DenyWords::File(bom);
        assert!(pack(&req).unwrap_err().to_string().contains("1 語目"));
        req.deny = DenyWords::File(empty);
        assert!(pack(&req).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_at_the_temporary_tar_name_is_replaced_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        fake_export(&dir.path().join("from"), "int8", |_, _| {});
        let out = dir.path().join("out");
        fs::create_dir_all(&out).unwrap();
        let outside = dir.path().join("outside.txt");
        fs::write(&outside, "keep").unwrap();
        std::os::unix::fs::symlink(
            &outside,
            out.join(format!(".pack.{}.tmp", std::process::id())),
        )
        .unwrap();
        pack(&request(dir.path(), "out")).unwrap();
        assert_eq!(fs::read_to_string(&outside).unwrap(), "keep");
    }

    #[test]
    fn the_packed_tar_holds_the_same_bytes_that_were_hashed() {
        let dir = tempfile::tempdir().unwrap();
        fake_export(&dir.path().join("from"), "int8", |_, _| {});
        let packed = pack(&request(dir.path(), "out")).unwrap();
        let tar = fs::read(&packed.tar).unwrap();
        for f in &packed.files {
            let body = format!("fake content of {}", f.path);
            if f.path != MANIFEST_NAME {
                assert_eq!(
                    f.sha256,
                    ikari_resource::sha256_reader(body.as_bytes()).unwrap()
                );
                assert!(tar.windows(body.len()).any(|w| w == body.as_bytes()));
            }
        }
    }

    #[test]
    fn an_internal_name_in_a_file_name_stops_the_pack() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("from");
        fake_export(&from, "int8", |_, _| {});
        fs::write(from.join(TOP).join("extra-susanoo.txt"), "x").unwrap();
        assert!(pack(&request(dir.path(), "out")).is_err());
    }

    #[test]
    fn mismatched_manifest_or_layout_stops_the_pack() {
        // 実物が manifest の一覧と違う
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("from");
        fake_export(&from, "int8", |_, _| {});
        fs::write(from.join(TOP).join("tokenizer.model"), "changed").unwrap();
        assert!(
            pack(&request(dir.path(), "out"))
                .unwrap_err()
                .to_string()
                .contains("manifest")
        );
        // 余分なファイル
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("from");
        fake_export(&from, "int8", |_, _| {});
        fs::write(from.join(TOP).join("extra.txt"), "x").unwrap();
        assert!(
            pack(&request(dir.path(), "out"))
                .unwrap_err()
                .to_string()
                .contains("並び")
        );
        // 足りないファイル
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("from");
        fake_export(&from, "int8", |_, _| {});
        fs::remove_file(from.join(TOP).join("LICENSE.txt")).unwrap();
        assert!(pack(&request(dir.path(), "out")).is_err());
    }

    #[test]
    fn links_and_loose_files_stop_the_pack() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("from");
        fake_export(&from, "int8", |_, _| {});
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc/hosts", from.join(TOP).join("link")).unwrap();
            assert!(pack(&request(dir.path(), "out")).is_err());
            fs::remove_file(from.join(TOP).join("link")).unwrap();
        }
        fs::write(from.join("stray.txt"), "x").unwrap();
        assert!(pack(&request(dir.path(), "out")).is_err());
    }

    #[test]
    fn name_and_precision_must_agree_with_the_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("from");
        fake_export(&from, "int8", |_, _| {});
        let path = from.join(TOP).join(MANIFEST_NAME);
        let text = fs::read_to_string(&path).unwrap();
        fs::write(
            &path,
            text.replace("\"precision\":\"int8\"", "\"precision\":\"fp16\""),
        )
        .unwrap();
        assert!(pack(&request(dir.path(), "out")).is_err());
        fs::write(
            &path,
            text.replace(&format!("\"name\":\"{TOP}\""), "\"name\":\"other\""),
        )
        .unwrap();
        assert!(pack(&request(dir.path(), "out")).is_err());
    }
}
