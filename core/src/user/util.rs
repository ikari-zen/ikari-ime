//! ユーザーデータの共通部品（ハッシュ、TSV の補助、原子的な書き込み、日付）。

use std::fs;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use ikari_dict_format::Fnv1a64;

use super::UserDataError;

const SECONDS_PER_DAY: u64 = 86_400;
/// 書き込み途中のファイルの拡張子（rename で置き換える）
pub const TMP_SUFFIX: &str = "tmp";
/// ユーザーデータのフォルダの権限（本人だけ。Unix のみ。Windows は `acl.rs` の ACL）
pub const PRIVATE_DIR_MODE: u32 = 0o700;
/// ユーザーデータのファイルの権限（本人だけ）
pub const PRIVATE_FILE_MODE: u32 = 0o600;
pub const FIELD_SEPARATOR: char = '\t';
/// 学習、ユーザー辞書、プロファイルなどの TSV を読む量の上限（バイト。ADR 0073 §5）。
/// 仮置き（計測なし）。学習を書く側の上限（`MAX_LEARNING_BYTES`）は、これより小さくする
pub const MAX_USER_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// FNV-1a 64。ソルト付きの特徴量、取り込み元のハッシュ、評価用の選別に使う（暗号用ではない）。
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h = Fnv1a64::new();
    h.update(bytes);
    h.finish()
}

/// 続きから計算する（`fnv1a64_continue(fnv1a64(a), b) == fnv1a64(a ++ b)`）。
pub fn fnv1a64_continue(state: u64, bytes: &[u8]) -> u64 {
    let mut h = Fnv1a64::from_state(state);
    h.update(bytes);
    h.finish()
}

/// 読みの正規化（カタカナをひらがなにする。`ikari_dict_format::reading::normalize_key` と同じ）。
pub fn normalize_reading(s: &str) -> String {
    ikari_dict_format::reading::normalize_key(s)
}

/// 現在の UNIX 日（1970-01-01 からの日数）。
pub fn today_unix_day() -> u32 {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    u32::try_from(secs / SECONDS_PER_DAY).unwrap_or(u32::MAX)
}

/// TSV のセルに入れられない文字（タブ、改行）を含むか。
pub fn has_cell_breaker(s: &str) -> bool {
    s.contains(['\t', '\n', '\r'])
}

pub fn tmp_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".");
    name.push(TMP_SUFFIX);
    path.with_file_name(name)
}

/// 一時ファイルに書いてから rename で置き換える。親ディレクトリがなければ作る。
pub fn write_atomic(path: &Path, contents: &str) -> Result<(), UserDataError> {
    let tmp = prepare_tmp(path, contents)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

/// `write_atomic` と同じ置き換えで、中身を `write` が少しずつ書く（全体をメモリに持たない）。
/// `write` が None を返したら置き換えず、一時ファイルを消して None を返す（元のファイルは変わらない）。
pub fn write_atomic_with<T>(
    path: &Path,
    write: impl FnOnce(&mut fs::File) -> std::io::Result<Option<T>>,
) -> Result<Option<T>, UserDataError> {
    let Some((tmp, value)) = prepare_tmp_with(path, write)? else {
        return Ok(None);
    };
    fs::rename(&tmp, path)?;
    Ok(Some(value))
}

/// `write_atomic` の前半。一時ファイルを書いて、そのパスを返す。
pub fn prepare_tmp(path: &Path, contents: &str) -> Result<PathBuf, UserDataError> {
    let prepared = prepare_tmp_with(path, |f| f.write_all(contents.as_bytes()).map(Some))?;
    // 上の `write` は None を返さない
    Ok(prepared.map_or_else(|| tmp_path(path), |(tmp, ())| tmp))
}

/// 一時ファイルに `write` で書き、ディスクに届いてから返す。失敗と None では一時ファイルを消す。
fn prepare_tmp_with<T>(
    path: &Path,
    write: impl FnOnce(&mut fs::File) -> std::io::Result<Option<T>>,
) -> Result<Option<(PathBuf, T)>, UserDataError> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        create_private_dir_all(parent)?;
    }
    let tmp = tmp_path(path);
    let result: std::io::Result<Option<T>> = (|| {
        let mut f = create_private_new(&tmp)?;
        let written = write(&mut f)?;
        if written.is_some() {
            f.sync_all()?;
        }
        Ok(written)
    })();
    if !matches!(result, Ok(Some(_))) {
        let _ = fs::remove_file(&tmp);
    }
    Ok(result?.map(|value| (tmp, value)))
}

/// 本人だけが入れるフォルダを作る（途中のフォルダも）。既にあれば権限を直す。
/// Unix は 0700。Windows は、継承を受けない ACL（本人、SYSTEM、管理者。ADR 0073 §3。`acl.rs`）。
pub fn create_private_dir_all(path: &Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(PRIVATE_DIR_MODE);
    builder.create(path)?;
    #[cfg(unix)]
    fs::set_permissions(path, fs::Permissions::from_mode(PRIVATE_DIR_MODE))?;
    #[cfg(windows)]
    super::acl::secure_dir(path)?;
    Ok(())
}

/// 一時ファイル用。0600 で新しく作る（O_EXCL。前回の残りは先に消す）。
pub fn create_private_new(path: &Path) -> std::io::Result<fs::File> {
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(PRIVATE_FILE_MODE);
    options.open(path)
}

/// フォルダと直下の通常ファイル・サブフォルダの権限を本人だけに直す（best effort。起動時に既存ファイルを閉じる）。
/// Windows では、フォルダと直下の通常ファイル・サブフォルダに保護済み DACL を付け直す（既存に残る余分な明示的 ACE も除く）。
#[cfg(windows)]
pub fn tighten_files(dir: &Path) {
    super::acl::tighten_dir(dir);
}

/// 何もしない（Unix でも Windows でもない環境）。
#[cfg(not(any(unix, windows)))]
pub fn tighten_files(_dir: &Path) {}

/// フォルダの中の通常ファイルの権限を 0600 に直す（best effort。起動時に既存ファイルを閉じる）。
#[cfg(unix)]
pub fn tighten_files(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|t| t.is_file()) {
            let _ =
                fs::set_permissions(entry.path(), fs::Permissions::from_mode(PRIVATE_FILE_MODE));
        }
    }
}

/// ファイルを読む（先頭の BOM は外す。ADR 0040 §2.9）。なければ None。
pub fn read_optional(path: &Path) -> Result<Option<String>, UserDataError> {
    match ikari_textfile::read_to_string_limited(path, MAX_USER_FILE_BYTES) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// `#name<TAB>key=value<TAB>...` 形式のヘッダ行を解析する。`name` が違えば None。
pub fn parse_header<'a>(line: &'a str, name: &str) -> Option<Vec<(&'a str, &'a str)>> {
    let mut parts = line.trim_end_matches(['\r', '\n']).split(FIELD_SEPARATOR);
    if parts.next()? != name {
        return None;
    }
    let mut kv = Vec::new();
    for p in parts {
        let (k, v) = p.split_once('=')?;
        kv.push((k, v));
    }
    Some(kv)
}

/// ヘッダの `schema=<n>` を検査する。`n` が `expected` と違えば `Schema` エラー。
pub fn check_schema(file: &Path, kv: &[(&str, &str)], expected: u32) -> Result<(), UserDataError> {
    let found = kv
        .iter()
        .find(|(k, _)| *k == "schema")
        .and_then(|(_, v)| v.parse::<u32>().ok())
        .ok_or_else(|| UserDataError::Parse {
            file: file.to_path_buf(),
            line: 1,
            message: "ヘッダに schema=<番号> がありません".to_string(),
        })?;
    if found != expected {
        return Err(UserDataError::Schema { found, expected });
    }
    Ok(())
}

pub fn parse_error(file: &Path, line: usize, message: impl Into<String>) -> UserDataError {
    UserDataError::Parse {
        file: file.to_path_buf(),
        line,
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn mode(p: &Path) -> u32 {
        fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn write_atomic_creates_private_dir_and_file() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("data");
        let file = dir.join("learning.tsv");
        // 前回の残りの一時ファイルがあっても書ける
        fs::create_dir_all(&dir).unwrap();
        fs::write(tmp_path(&file), "stale").unwrap();
        write_atomic(&file, "x\n").unwrap();
        #[cfg(unix)]
        {
            assert_eq!(mode(&dir), PRIVATE_DIR_MODE);
            assert_eq!(mode(&file), PRIVATE_FILE_MODE);
        }
        assert_eq!(fs::read_to_string(&file).unwrap(), "x\n");
    }

    #[cfg(unix)]
    #[test]
    fn tighten_files_closes_existing_files() {
        let t = tempfile::tempdir().unwrap();
        let file = t.path().join("a.tsv");
        fs::write(&file, "x").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        tighten_files(t.path());
        assert_eq!(mode(&file), PRIVATE_FILE_MODE);
    }

    #[test]
    fn fnv_matches_reference_values() {
        assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a64(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(
            fnv1a64_continue(fnv1a64(b"foo"), b"bar"),
            fnv1a64(b"foobar")
        );
    }

    /// 独立に計算した値の表。実装を `ikari_dict_format::Fnv1a64` に寄せる前後で結果が変わらないことの固定。
    #[test]
    fn fnv_known_value_table() {
        let table: [(&[u8], u64); 5] = [
            (b"", 0xcbf2_9ce4_8422_2325),
            (b"a", 0xaf63_dc4c_8601_ec8c),
            (b"foobar", 0x8594_4171_f739_67e8),
            (b"ikari", 0xbe65_cab9_4edf_8281),
            ("日本語".as_bytes(), 0xee9e_e2b5_c854_ef87),
        ];
        for (input, want) in table {
            assert_eq!(fnv1a64(input), want, "{input:?}");
        }
        // 続きからの計算も同じ値になる
        let (head, tail) = b"foobar".split_at(3);
        assert_eq!(fnv1a64_continue(fnv1a64(head), tail), 0x8594_4171_f739_67e8);
    }

    #[test]
    fn header_parsing() {
        let kv = parse_header("#x\tschema=1\tsalt=ab", "#x").unwrap();
        assert_eq!(kv, vec![("schema", "1"), ("salt", "ab")]);
        assert!(parse_header("#y\tschema=1", "#x").is_none());
        assert!(parse_header("#x\tbroken", "#x").is_none());
    }

    /// 途中でやめたとき・失敗したときは、元のファイルを変えず、一時ファイルも残さない
    #[test]
    fn an_abandoned_or_failed_write_keeps_the_old_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.tsv");
        write_atomic(&p, "old").unwrap();
        let abandoned = write_atomic_with(&p, |f| {
            f.write_all(b"new")?;
            Ok(None::<()>)
        });
        assert!(matches!(abandoned, Ok(None)));
        let failed = write_atomic_with(&p, |f| {
            f.write_all(b"new")?;
            Err::<Option<()>, _>(std::io::Error::other("disk"))
        });
        assert!(failed.is_err());
        assert_eq!(fs::read_to_string(&p).unwrap(), "old");
        assert!(!tmp_path(&p).exists());
        let written = write_atomic_with(&p, |f| f.write_all(b"new").map(|()| Some(3)));
        assert!(matches!(written, Ok(Some(3))));
        assert_eq!(fs::read_to_string(&p).unwrap(), "new");
    }

    #[test]
    fn atomic_write_replaces_and_creates_parents() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a/b/c.tsv");
        write_atomic(&p, "one").unwrap();
        write_atomic(&p, "two").unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "two");
        assert!(!tmp_path(&p).exists());
        assert_eq!(read_optional(&dir.path().join("none")).unwrap(), None);
    }
}
