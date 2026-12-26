//! 取得した Core AI の tar の約束（ADR 0091 §5.2・§6.3）。取る側（`ikari-data`）、渡す側（エンジン）、置く側（檻役）、
//! 表に入れる前の検査（`cargo xtask model verify-coreai`）が使う。
//!
//! tar の最初の項目は `manifest.json` で、ほかは `files/0001` からの連番の名前だけ（ustar の名前は 100 バイトまで）。
//! 展開先の相対パスは manifest が決める。manifest は、アプリの表（[`crate::ManifestPin`]）の sha256 と大きさに合った
//! バイト列だけを解釈し、**合っていても、行は信じずに検査する**（[`parse_manifest`]）。判断の置き場所: Rust。

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::path::Path;

use serde::Deserialize;

use crate::models::{CoreAiPackage, ModelSpec};
use crate::sha256::{is_sha256_hex, sha256_reader};
use crate::ustar::{self, Expected, UstarError};

/// tar の中と、置き場（`core-ai-<機種>/`）の中の manifest の名前。行の `path` には使えない（大文字と小文字の違いも）
pub const MANIFEST_NAME: &str = "manifest.json";
/// 埋め込みの表（ADR 0091 §6.2）。必ずある
pub const TABLE_FILE: &str = "embedding.fp16.bin";
/// 読み込みのたびに子が採点する見本（ADR 0091 §5.3）。必ずある
pub const GOLDEN_FILE: &str = "golden.json";
/// Core AI の形を使う macOS の下限（主、副、修正）。**暫定**: 27.0〜27.2 で読めると確かめるまで（ADR 0091 §3）。
/// manifest の `min_macos` がこれより新しい tar は受けない
pub const CORE_AI_MIN_MACOS: (u32, u32, u32) = (27, 3, 0);

/// manifest の大きさの上限（檻役がメモリに読む量）
pub const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
/// 行の数の上限。**以下の 4 つは暫定**（実物の最大は、`.aimodelc` 1 つで 10 ファイル、185 字、深さ 7、成分 52 字）
const MAX_FILES: usize = 256;
/// 相対パスの長さの上限（バイト）
const MAX_PATH_BYTES: usize = 255;
/// 相対パスの成分の数の上限
const MAX_PATH_DEPTH: usize = 12;
/// 成分 1 つの長さの上限（バイト）
const MAX_COMPONENT_BYTES: usize = 100;

/// `format` は [`FORMAT_NAME`] + [`FORMAT_VERSION`] と完全一致。識別子の全体の文字列はこの crate に書かない（`models` の説明）
const FORMAT_NAME: &str = "ikari-reranker-coreai";
const FORMAT_VERSION: &str = "-manifest/1";
/// 埋め込みの表の型の語
const TABLE_DTYPE: &str = "fp16-le";
/// 機種の語の長さの上限
const MAX_ARCH_LEN: usize = 32;

const INBOX_PREFIX: &str = "core-ai.";
const INBOX_SUFFIX: &str = ".tar";

/// 機種の語の形か（ASCII の英数字と `-` `_`、長さ 1〜32）。通っても、パスと URL には表の語だけを使う
pub fn is_arch_word(word: &str) -> bool {
    (1..=MAX_ARCH_LEN).contains(&word.len())
        && word
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// inbox に置く tar の名前（表の語だけから作る）。ディレクトリではないので、エンジンのモデルの取り込み
/// （束のディレクトリだけを見る）は触れない
pub fn inbox_file_name(spec: &ModelSpec, package: &CoreAiPackage) -> String {
    format!("{INBOX_PREFIX}{}.{}{INBOX_SUFFIX}", spec.id, package.arch)
}

/// inbox の Core AI の tar の名前の形か（前の取得の残りの片づけ）
pub fn is_inbox_file_name(name: &str) -> bool {
    name.starts_with(INBOX_PREFIX) && name.ends_with(INBOX_SUFFIX)
}

/// 相対パスの形: ASCII の英数字と `. _ -` と区切りの `/` だけ。成分は、空でなく（絶対パスは空の成分になる）、`.` で
/// 始まらない（`.`、`..`、`.DS_Store`）。長さ、深さ、成分の長さの上限
fn check_path(path: &str) -> Result<(), &'static str> {
    if path.len() > MAX_PATH_BYTES {
        return Err("path is too long");
    }
    if !path
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/'))
    {
        return Err("bad character in path");
    }
    if path
        .split('/')
        .any(|c| c.is_empty() || c.starts_with('.') || c.len() > MAX_COMPONENT_BYTES)
    {
        return Err("bad path component");
    }
    if path.split('/').count() > MAX_PATH_DEPTH {
        return Err("path is too deep");
    }
    Ok(())
}

/// manifest が決めるファイル 1 つ
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackedFile {
    /// tar の中の名前（`files/0001` から）
    pub name: String,
    /// 展開先（置き場からの相対。区切りは `/`）
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTable {
    rows: usize,
    cols: usize,
    dtype: String,
}

/// 欄はこれだけ。知らない欄と重複したキーは断る（自由な欄は、公開物に余計な物が入る口になる）。足すときは版を上げる
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawManifest {
    format: String,
    id: String,
    arch: String,
    min_macos: String,
    table: RawTable,
    files: Vec<PackedFile>,
}

/// `27`、`27.0`、`27.3.1` の形（数字の成分が 1〜3 個）。[`CORE_AI_MIN_MACOS`] と比べる
pub fn parse_macos(text: &str) -> Option<(u32, u32, u32)> {
    let mut parts = [0u32; 3];
    for (i, part) in text.split('.').enumerate() {
        let digits = !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
        *parts.get_mut(i)? = digits.then(|| part.parse().ok())??;
    }
    Some((parts[0], parts[1], parts[2]))
}

/// manifest を読んで検査し、manifest のほかの全ファイルを返す（パスの昇順。tar の項目もこの順）。`bytes` は、呼ぶ側が表の
/// sha256 と照らした、そのバイト列。1 つでも外れたら全部を断る。誤りは固定の語（中身を含めない）
pub fn parse_manifest(
    bytes: &[u8],
    spec: &ModelSpec,
    package: &CoreAiPackage,
) -> Result<Vec<PackedFile>, &'static str> {
    let raw: RawManifest = serde_json::from_slice(bytes).map_err(|_| "malformed manifest")?;
    if raw.format.strip_prefix(FORMAT_NAME) != Some(FORMAT_VERSION) {
        return Err("unknown manifest format");
    }
    if raw.id != spec.id || raw.arch != package.arch {
        return Err("manifest is for another model or arch");
    }
    if parse_macos(&raw.min_macos).is_none_or(|v| v > CORE_AI_MIN_MACOS) {
        return Err("manifest needs a newer macos");
    }
    let table = &package.table;
    if raw.table.dtype != TABLE_DTYPE || raw.table.rows != table.rows || raw.table.cols != table.dim
    {
        return Err("table shape differs");
    }
    check_rows(&raw.files)?;
    let row = |path| raw.files.iter().find(|f| f.path == path);
    if row(GOLDEN_FILE).is_none() {
        return Err("no golden file");
    }
    if row(TABLE_FILE).map(|f| Some(f.size)) != Some(table.byte_len()) {
        return Err("table size differs from rows and dim");
    }
    Ok(raw.files)
}

/// 行の形と重なり（大文字と小文字を区別しない置き場でも、ファイルどうし・ファイルとディレクトリが重ならない）
fn check_rows(files: &[PackedFile]) -> Result<(), &'static str> {
    if files.is_empty() || files.len() > MAX_FILES {
        return Err("bad number of files");
    }
    // 小文字にしたパス → 元のつづりと、ディレクトリか
    let mut nodes = BTreeMap::from([(MANIFEST_NAME.to_owned(), (MANIFEST_NAME, false))]);
    for (i, f) in files.iter().enumerate() {
        if f.name != format!("files/{:04}", i + 1) {
            return Err("bad name");
        }
        check_path(&f.path)?;
        if !is_sha256_hex(&f.sha256) {
            return Err("malformed sha256");
        }
        if i > 0 && files[i - 1].path >= f.path {
            return Err("paths not sorted or duplicated");
        }
        for (end, _) in f.path.match_indices('/') {
            let dir = &f.path[..end];
            let node = nodes.entry(dir.to_ascii_lowercase()).or_insert((dir, true));
            if *node != (dir, true) {
                return Err("overlapping paths");
            }
        }
        if nodes
            .insert(f.path.to_ascii_lowercase(), (&f.path, false))
            .is_some()
        {
            return Err("overlapping paths");
        }
    }
    Ok(())
}

/// tar の全体を読む: 最初の項目の manifest を表の大きさまでメモリに読み、sha256 が表と一致したら検査し、残りの項目を
/// manifest の行のとおりに照らしながら、`open` が返す書き先（引数は展開先の相対パス。最初は manifest）へ書く
pub fn unpack_with<W: Write>(
    input: &mut impl Read,
    spec: &ModelSpec,
    package: &CoreAiPackage,
    mut open: impl FnMut(&str) -> io::Result<W>,
) -> Result<Vec<PackedFile>, UstarError> {
    let rejected = |what: &str| UstarError::Rejected(what.to_owned());
    let write = |source| UstarError::Io {
        what: "書けません",
        source,
    };
    let bytes = ustar::read_first(input, MANIFEST_NAME, package.manifest.size)?;
    if sha256_reader(bytes.as_slice()).map_err(write)? != package.manifest.sha256 {
        return Err(rejected("manifest differs from the table"));
    }
    let files = parse_manifest(&bytes, spec, package).map_err(rejected)?;
    let mut out = open(MANIFEST_NAME).map_err(write)?;
    out.write_all(&bytes)
        .and_then(|()| out.flush())
        .map_err(write)?;
    drop(out);
    let expected: Vec<Expected<'_>> = files
        .iter()
        .map(|f| Expected {
            name: f.name.clone(),
            path: &f.path,
            size: f.size,
            sha256: &f.sha256,
        })
        .collect();
    ustar::read_archive(input, &expected, |want| open(want.path))?;
    Ok(files)
}

/// [`unpack_with`] で、`out_dir` の下へ書く（`out_dir` は呼び出し側が新しく作る。誤りなら呼び出し側が捨てる）
pub fn unpack(
    input: &mut impl Read,
    spec: &ModelSpec,
    package: &CoreAiPackage,
    out_dir: &Path,
) -> Result<Vec<PackedFile>, UstarError> {
    unpack_with(input, spec, package, |path| {
        ustar::create_new_under(out_dir, path)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{EmbeddingTable, MODELS, ManifestPin, ModelSource};

    const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    const PACKAGE: CoreAiPackage = CoreAiPackage {
        arch: "h16g",
        source: ModelSource::File { url: "", host: "" },
        manifest: ManifestPin {
            sha256: SHA,
            size: 1,
        },
        table: EmbeddingTable {
            path: TABLE_FILE,
            rows: 3,
            dim: 2,
        },
    };

    /// `paths` の行を持つ manifest（表の大きさは 12。パスは JSON の文字列の中身のまま入れる）
    fn manifest(paths: &[&str]) -> String {
        let files: Vec<String> = paths
            .iter()
            .enumerate()
            .map(|(i, path)| {
                let size = if *path == TABLE_FILE { 12 } else { 1 };
                format!(
                    r#"{{"name":"files/{:04}","path":"{path}","size":{size},"sha256":"{SHA}"}}"#,
                    i + 1
                )
            })
            .collect();
        format!(
            r#"{{"format":"{FORMAT_NAME}{FORMAT_VERSION}","id":"{}","arch":"h16g","min_macos":"27.0","table":{{"rows":3,"cols":2,"dtype":"fp16-le"}},"files":[{}]}}"#,
            MODELS[0].id,
            files.join(",")
        )
    }

    fn parse(text: &str) -> Result<Vec<PackedFile>, &'static str> {
        parse_manifest(text.as_bytes(), &MODELS[0], &PACKAGE)
    }

    /// 必ずある 2 つと `extra` を昇順に並べて読む
    fn parse_with(extra: &[&str]) -> Result<Vec<PackedFile>, &'static str> {
        let mut paths = vec![TABLE_FILE, GOLDEN_FILE];
        paths.extend(extra);
        paths.sort_unstable();
        parse(&manifest(&paths))
    }

    #[test]
    fn a_good_manifest_is_read_in_path_order() {
        let got = parse_with(&["compiled/M.aimodelc/main.hash"]).unwrap();
        let rows: Vec<(&str, &str)> = got
            .iter()
            .map(|f| (f.name.as_str(), f.path.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                ("files/0001", "compiled/M.aimodelc/main.hash"),
                ("files/0002", TABLE_FILE),
                ("files/0003", GOLDEN_FILE),
            ]
        );
    }

    #[test]
    fn unsafe_paths_are_rejected() {
        let long = ["abcdefghi"; 26].join("/");
        let component = "a".repeat(MAX_COMPONENT_BYTES + 1);
        let deep = ["a"; MAX_PATH_DEPTH + 1].join("/");
        for path in [
            "../x",
            "/x",
            "a/../b",
            "a//b",
            "a/",
            "",
            ".",
            "./a",
            ".DS_Store",
            "a/.DS_Store",
            "a/.b/c",
            "%2e%2e/x",
            r"a\\b",
            r"\u002e\u002e/x",
            r"a\u0000",
            r"a\nb",
            "a b",
            "あ",
            "a:b",
            &long,
            &component,
            &deep,
        ] {
            let got = parse_with(&[path]);
            assert!(
                got.is_err() && got != Err("malformed manifest"),
                "{path}: {got:?}"
            );
        }
        // 上限ちょうどは受ける
        assert!(parse_with(&[&"a".repeat(MAX_COMPONENT_BYTES)]).is_ok());
        assert!(parse_with(&[&["a"; MAX_PATH_DEPTH].join("/")]).is_ok());
    }

    #[test]
    fn overlapping_paths_are_rejected() {
        for extra in [
            &["Dir/x", "dir/y"][..],
            &["a/Dir/x", "a/dir/y"],
            &["a", "a/b"],
            &["A", "a/b"],
            &["a/x", "A/x"],
            &["embedding.fp16.bin/x"],
            &["Embedding.fp16.bin"],
            &["manifest.json"],
            &["Manifest.JSON"],
            &["manifest.json/x"],
        ] {
            assert_eq!(parse_with(extra), Err("overlapping paths"), "{extra:?}");
        }
        let order = Err("paths not sorted or duplicated");
        assert_eq!(parse_with(&["a", "a"]), order);
        assert_eq!(parse(&manifest(&[GOLDEN_FILE, TABLE_FILE])), order);
        assert!(parse_with(&["Dir/x", "Dir/y"]).is_ok());
    }

    #[test]
    fn the_required_files_and_the_row_count_are_checked() {
        assert!(parse(&manifest(&[TABLE_FILE])).is_err());
        assert!(parse(&manifest(&[GOLDEN_FILE])).is_err());
        assert!(parse(&manifest(&[])).is_err());
        let many: Vec<String> = (0..MAX_FILES).map(|i| format!("a{i:04}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        assert_eq!(parse_with(&many), Err("bad number of files"));
        assert!(parse_with(&many[2..]).is_ok());
    }

    #[test]
    fn other_fields_values_and_names_are_rejected() {
        let good = manifest(&[TABLE_FILE, GOLDEN_FILE]);
        assert!(parse(&good).is_ok());
        let id = format!("\"id\":\"{}\"", MODELS[0].id);
        for (from, to) in [
            ("-manifest/1", "-manifest/2"),
            ("ikari-reranker-coreai", "x-ikari-reranker-coreai"),
            (id.as_str(), "\"id\":\"other\""),
            ("h16g", "h17g"),
            ("h16g", "H16g"),
            ("27.0", "27.3.1"),
            ("27.0", "28"),
            ("27.0", "27."),
            ("27.0", "27.0.0.0"),
            ("27.0", "v27"),
            ("27.0", ""),
            ("\"min_macos\":\"27.0\",", ""),
            ("\"rows\":3", "\"rows\":4"),
            ("\"cols\":2", "\"cols\":3"),
            ("fp16-le", "fp32-le"),
            ("\"size\":12", "\"size\":13"),
            ("\"size\":12", "\"size\":-12"),
            ("aaaa", "AAAA"),
            ("files/0001", "files/1"),
            ("files/0001", "files/0002"),
            ("files/0001", "../0001"),
            ("}]}", "}]"),
            ("}]}", "}]} x"),
            // 知らない欄、重複したキー（最上位、表、行）
            ("\"arch\"", "\"note\":\"\",\"arch\""),
            ("\"rows\"", "\"note\":1,\"rows\""),
            ("\"path\"", "\"mode\":1,\"path\""),
            ("\"arch\"", "\"arch\":\"h16g\",\"arch\""),
            ("\"rows\"", "\"rows\":3,\"rows\""),
            ("\"size\"", "\"size\":12,\"size\""),
        ] {
            let bad = good.replacen(from, to, 1);
            assert_ne!(bad, good, "{from}");
            assert!(parse(&bad).is_err(), "{from} -> {to}");
        }
        for ok in ["27", "26.5", "27.3", "27.3.0"] {
            assert!(parse(&good.replacen("27.0", ok, 1)).is_ok(), "{ok}");
        }
    }

    #[test]
    fn arch_words_are_short_ascii_words() {
        for ok in ["h16g", "H17-p_1", "a", &"a".repeat(MAX_ARCH_LEN)] {
            assert!(is_arch_word(ok), "{ok}");
        }
        for ng in ["", "a/b", "..", "a b", "a.b", "あ", "a\0", &"a".repeat(33)] {
            assert!(!is_arch_word(ng), "{ng}");
        }
    }

    #[test]
    fn the_inbox_name_is_recognised() {
        let name = inbox_file_name(&MODELS[1], &PACKAGE);
        assert_eq!(name, format!("core-ai.{}.h16g.tar", MODELS[1].id));
        assert!(is_inbox_file_name(&name));
        assert!(crate::manifest::check_file_name(&name).is_ok());
        for other in ["user-0123", "status.json", "core-ai.x.tar.partial"] {
            assert!(!is_inbox_file_name(other), "{other}");
        }
    }

    /// 中身つきの tar と、それに合う組（manifest の値は中身から）
    fn sample_tar(edit: impl Fn(String) -> String) -> (Vec<u8>, CoreAiPackage) {
        let bodies: [(&str, &[u8]); 3] = [
            ("a/M.aimodelc/x", b"model"),
            (TABLE_FILE, &[7; 12]),
            (GOLDEN_FILE, b"{}"),
        ];
        let rows: Vec<String> = bodies
            .iter()
            .enumerate()
            .map(|(i, (path, body))| {
                let sha = sha256_reader(*body).unwrap();
                format!(
                    r#"{{"name":"files/{:04}","path":"{path}","size":{},"sha256":"{sha}"}}"#,
                    i + 1,
                    body.len()
                )
            })
            .collect();
        let empty = manifest(&[]);
        let text = edit(empty.replace("[]", &format!("[{}]", rows.join(","))));
        let mut tar = ustar::Writer::new(Vec::new());
        tar.append_bytes(MANIFEST_NAME, text.as_bytes()).unwrap();
        for (i, (_, body)) in bodies.iter().enumerate() {
            tar.append_bytes(&format!("files/{:04}", i + 1), body)
                .unwrap();
        }
        let package = CoreAiPackage {
            manifest: ManifestPin {
                sha256: sha256_reader(text.as_bytes()).unwrap().leak(),
                size: text.len() as u64,
            },
            ..PACKAGE
        };
        (tar.finish().unwrap(), package)
    }

    #[test]
    fn a_tar_is_unpacked_only_with_the_pinned_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let (tar, package) = sample_tar(|t| t);
        let good = dir.path().join("good");
        let files = unpack(&mut tar.as_slice(), &MODELS[0], &package, &good).unwrap();
        assert_eq!(files.len(), 3);
        assert_eq!(
            std::fs::read(good.join("a/M.aimodelc/x")).unwrap(),
            b"model"
        );
        assert!(good.join(MANIFEST_NAME).is_file());
        // 表と違う manifest（同じ大きさ、違う大きさ）は、解釈も展開もしない
        for (i, manifest) in [
            ManifestPin {
                sha256: SHA,
                ..package.manifest
            },
            ManifestPin {
                size: package.manifest.size + 1,
                ..package.manifest
            },
        ]
        .into_iter()
        .enumerate()
        {
            let other = CoreAiPackage {
                manifest,
                ..package
            };
            let out = dir.path().join(i.to_string());
            assert!(unpack(&mut tar.as_slice(), &MODELS[0], &other, &out).is_err());
            assert!(!out.exists());
        }
        // 表に固定した manifest でも、行が悪ければ何も書かない
        let (tar, package) = sample_tar(|t| t.replace("a/M.aimodelc/x", "../M.aimodelc/x"));
        let out = dir.path().join("bad");
        assert!(unpack(&mut tar.as_slice(), &MODELS[0], &package, &out).is_err());
        assert!(!out.exists());
        // 中身が manifest と違う
        let (mut tar, package) = sample_tar(|t| t);
        let at = tar.windows(5).rposition(|w| w == b"model").unwrap();
        tar[at] = b'M';
        let out = dir.path().join("changed");
        assert!(unpack(&mut tar.as_slice(), &MODELS[0], &package, &out).is_err());
    }
}
