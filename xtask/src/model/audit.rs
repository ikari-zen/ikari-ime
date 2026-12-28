//! `cargo xtask model audit-strings <パス>...`: `.aimodelc`・tar・書き出しのディレクトリに、手元の場所と内部の語が残っていないかを
//! 調べる（ADR 0091 §10.1 の条件 7、§10.3 の L5。docs/publish-checklist.md の個人情報の再走査と同じ方針）。
//!
//! - 調べる語: ホームなどの場所のパス（`/Users/` ほか）、内部のリポジトリ名（`susanoo`。大小を区別しない）、
//!   `--deny-words` の非公開の語の一覧（人名など。1 行 1 語。リポジトリの外に置く）
//! - 符号化: UTF-8、UTF-16 LE、UTF-16 BE のどれで入っていても見つける（`strings` が見落とす UTF-16 の対策）
//! - 出力: 見つけた位置（ファイルと先頭からのバイト位置）。非公開の語そのものは出さない（一覧の何語目かだけ）
//! - 圧縮（gzip・zip・xz・zstd）の中は読めない。見つけたら、それ自体を問題にする（展開してから調べる）
//! - 終了コード: 1 つでも見つかる・読めない・圧縮があれば失敗（0 以外）

use std::path::{Path, PathBuf};

use crate::XtaskError;

/// 手元の場所の印（大小を区別する）。`pack` の同名の表と同じ内容（ADR 0089 §5.1）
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
/// 内部の語（大小を区別しない）
const INTERNAL_WORDS: [&str; 1] = ["susanoo"];
/// 圧縮の先頭（中を読めない）
const COMPRESSED_MAGICS: [(&str, &[u8]); 4] = [
    ("gzip", &[0x1f, 0x8b]),
    ("zip", b"PK\x03\x04"),
    ("xz", &[0xfd, b'7', b'z', b'X', b'Z', 0]),
    ("zstd", &[0x28, 0xb5, 0x2f, 0xfd]),
];

#[derive(Debug, clap::Args)]
pub struct AuditArgs {
    /// 調べるファイルかディレクトリ（`.aimodelc`、tar、書き出しのディレクトリ）
    #[arg(required = true)]
    paths: Vec<PathBuf>,
    /// 非公開の語の一覧（1 行 1 語。人名など。リポジトリの外に置く）
    #[arg(long)]
    deny_words: Option<PathBuf>,
    /// 非公開の語を 1 つ直接渡す（ユーザー名など。何度でも指定できる。履歴に残るので、実際の名前はシェルの変数から渡す）
    #[arg(long = "name")]
    names: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Hit {
    pub offset: usize,
    pub what: String,
}

fn encodings(word: &str) -> [Vec<u8>; 3] {
    [
        word.as_bytes().to_vec(),
        word.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        word.encode_utf16().flat_map(u16::to_be_bytes).collect(),
    ]
}

fn find_all(hay: &[u8], needle: &[u8], ignore_case: bool, limit: usize) -> Vec<usize> {
    let mut out = Vec::new();
    if needle.is_empty() || hay.len() < needle.len() {
        return out;
    }
    for i in 0..=hay.len() - needle.len() {
        let w = &hay[i..i + needle.len()];
        let eq = if ignore_case {
            w.eq_ignore_ascii_case(needle)
        } else {
            w == needle
        };
        if eq {
            out.push(i);
            if out.len() >= limit {
                break;
            }
        }
    }
    out
}

/// 1 つのバイト列の中の問題（語ごとに最初の数か所まで）
pub(crate) fn audit_bytes(bytes: &[u8], deny: &[String]) -> Vec<Hit> {
    const PER_WORD: usize = 5;
    let mut hits = Vec::new();
    let mut scan = |label: String, word: &str, ignore_case: bool| {
        for needle in encodings(word) {
            for offset in find_all(bytes, &needle, ignore_case, PER_WORD) {
                hits.push(Hit {
                    offset,
                    what: label.clone(),
                });
            }
        }
    };
    for mark in PATH_MARKS {
        scan(format!("手元の場所のパス `{mark}`"), mark, false);
    }
    for word in INTERNAL_WORDS {
        scan(format!("内部の語 `{word}`"), word, true);
    }
    for (i, word) in deny.iter().enumerate() {
        scan(format!("非公開の語（一覧の {} 語目）", i + 1), word, true);
    }
    for (name, magic) in COMPRESSED_MAGICS {
        if bytes.starts_with(magic) {
            hits.push(Hit {
                offset: 0,
                what: format!("{name} で圧縮されていて中を調べられません（展開してから調べる）"),
            });
        }
    }
    hits.sort_by_key(|h| h.offset);
    hits
}

fn collect(path: &Path, out: &mut Vec<PathBuf>) -> Result<(), XtaskError> {
    let meta = std::fs::symlink_metadata(path)
        .map_err(|e| XtaskError(format!("{}: {e}", path.display())))?;
    if meta.is_dir() {
        let mut entries: Vec<_> = std::fs::read_dir(path)
            .map_err(|e| XtaskError(format!("{}: {e}", path.display())))?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .collect();
        entries.sort();
        for e in entries {
            collect(&e, out)?;
        }
    } else if meta.is_file() {
        out.push(path.to_owned());
    }
    Ok(())
}

/// JSON の文字列（キーと値。エスケープを戻したもの）を改行でつなぐ。JSON として読めなければ空
fn json_strings(bytes: &[u8]) -> Vec<u8> {
    fn walk(v: &serde_json::Value, out: &mut Vec<u8>) {
        match v {
            serde_json::Value::String(s) => {
                out.extend_from_slice(s.as_bytes());
                out.push(b'\n');
            }
            serde_json::Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            serde_json::Value::Object(m) => {
                for (k, x) in m {
                    out.extend_from_slice(k.as_bytes());
                    out.push(b'\n');
                    walk(x, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    if let Ok(v) = serde_json::from_slice::<serde_json::Value>(bytes) {
        walk(&v, &mut out);
    }
    out
}

pub(crate) fn run_audit(args: AuditArgs) -> Result<(), XtaskError> {
    let deny: Vec<String> = match &args.deny_words {
        Some(p) => std::fs::read_to_string(p)
            .map_err(|e| XtaskError(format!("{}: {e}", p.display())))?
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(str::to_owned)
            .collect(),
        None => Vec::new(),
    };
    let deny: Vec<String> = deny.into_iter().chain(args.names.iter().cloned()).collect();
    // (ファイル, 名前の検査に使う、渡されたパスからの相対の名前)
    let mut files: Vec<(PathBuf, String)> = Vec::new();
    for p in &args.paths {
        let mut found = Vec::new();
        collect(p, &mut found)?;
        for f in found {
            let rel = f.strip_prefix(p).ok().filter(|r| !r.as_os_str().is_empty());
            let rel = rel.or_else(|| f.file_name().map(Path::new)).unwrap_or(&f);
            let rel = rel.to_string_lossy().into_owned();
            files.push((f, rel));
        }
    }
    if files.is_empty() {
        return Err(XtaskError("調べるファイルがありません".into()));
    }
    let mut problems = Vec::new();
    // ファイル名（パス）そのものも調べる
    for (file, name) in &files {
        for hit in audit_bytes(name.as_bytes(), &deny) {
            problems.push(format!("{}: ファイル名に {}", file.display(), hit.what));
        }
        match std::fs::read(file) {
            Ok(bytes) => {
                for hit in audit_bytes(&bytes, &deny) {
                    problems.push(format!(
                        "{}: バイト位置 {}: {}",
                        file.display(),
                        hit.offset,
                        hit.what
                    ));
                }
                // JSON（manifest の相対パスなど）は、`\/` や `\uXXXX` のエスケープで走査をすり抜けないよう、戻した文字列も調べる
                if name.ends_with(".json") {
                    for hit in audit_bytes(&json_strings(&bytes), &deny) {
                        problems.push(format!(
                            "{}: JSON の文字列の中（位置は戻した文字列の中）: {}",
                            file.display(),
                            hit.what
                        ));
                    }
                }
            }
            Err(e) => problems.push(format!("{}: 読めません: {e}", file.display())),
        }
    }
    if problems.is_empty() {
        println!(
            "audit-strings: {} 個のファイルに問題はありません",
            files.len()
        );
        Ok(())
    } else {
        Err(XtaskError(problems.join("\n")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn whats(bytes: &[u8], deny: &[&str]) -> Vec<String> {
        let deny: Vec<String> = deny.iter().map(|s| (*s).to_owned()).collect();
        audit_bytes(bytes, &deny)
            .into_iter()
            .map(|h| h.what)
            .collect()
    }

    #[test]
    fn clean_bytes_pass() {
        assert!(whats(b"model weights \x00\x01\x02 fp16", &["alice"]).is_empty());
    }

    #[test]
    fn finds_paths_and_internal_words_with_offsets() {
        let mut b = vec![0u8; 10];
        b.extend(format!("/{}/x/work", "Users").as_bytes());
        let hits = audit_bytes(&b, &[]);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].offset, 10);
        assert_eq!(whats(b"..SuSaNoO..", &[]).len(), 1);
    }

    #[test]
    fn finds_utf16_in_both_orders_and_does_not_print_deny_words() {
        let le: Vec<u8> = "Alice".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let be: Vec<u8> = "Alice".encode_utf16().flat_map(u16::to_be_bytes).collect();
        for b in [le, be, b"alice".to_vec()] {
            let w = whats(&b, &["alice"]);
            assert_eq!(w.len(), 1);
            assert!(!w[0].contains("alice") && w[0].contains("1 語目"), "{w:?}");
        }
    }

    #[test]
    fn var_folders_and_escaped_json_paths_are_found() {
        assert_eq!(whats(b"/var/folders/ab/cd", &[]).len(), 1);
        let j = br#"{"path":"\u002fvar\u002ffolders\u002fx"}"#;
        assert!(audit_bytes(j, &[]).is_empty()); // 生のバイト列では見えない
        assert_eq!(audit_bytes(&json_strings(j), &[]).len(), 1);
    }

    #[test]
    fn compressed_input_is_a_problem() {
        assert_eq!(whats(&[0x1f, 0x8b, 8, 0], &[]).len(), 1);
    }

    #[test]
    fn run_walks_directories_and_checks_file_names() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ok.bin"), b"fine").unwrap();
        let args = |p: &Path| AuditArgs {
            paths: vec![p.to_owned()],
            deny_words: None,
            names: vec![],
        };
        assert!(run_audit(args(dir.path())).is_ok());
        std::fs::write(dir.path().join("susanoo-x.bin"), b"fine").unwrap();
        assert!(run_audit(args(dir.path())).is_err());
    }
}
