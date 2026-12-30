//! LM の 1 回ごとの時間を TSV に書き出す計測の枠組み（ADR 0088 §3。**feature `dev-knobs` のときだけ**あり、製品のビルドには入らない）。
//!
//! 環境変数 [`TIMING_LOG_ENV`] があるときだけ、`<値>.<pid>.tsv` に 1 行ずつ足す。無ければ何もしない。
//! 時刻は、このプロセスで最初に使った時点からのナノ秒（プロセスをまたいで比べない）。
//! 書き込みは測った区間の外で行う。
//!
//! **書いてよいのは、時間・件数・文字数・固定の語だけ**。読み・左文脈・候補の文字列や、その指紋は書かない（ADR 0088 §6.3、NFR-19）。
//! 呼び出す側が、本文を `fields` に入れない。

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// 書き出し先の基の名前を渡す環境変数（feature `dev-knobs` だけ。`xtask` の `DEV_STRINGS` の印と同じ名前）
pub const TIMING_LOG_ENV: &str = "IKARI_LM_TIMING_LOG";
/// 回ごとの記録の拡張子
const TSV_EXT: &str = "tsv";
/// 回ごとでない記録の拡張子
const META_EXT: &str = "meta";
/// 欄の区切り
const FIELD_SEP: char = '\t';

static EPOCH: OnceLock<Instant> = OnceLock::new();
static FILE: OnceLock<Option<Mutex<File>>> = OnceLock::new();

/// `<base>.<pid>.<ext>` のパス
fn path_for(base: &Path, pid: u32, ext: &str) -> PathBuf {
    let mut p = base.as_os_str().to_owned();
    p.push(format!(".{pid}.{ext}"));
    PathBuf::from(p)
}

/// 1 行（末尾の改行つき）。`kind` のあとに `fields` をタブでつなぐ
fn join_line(head: &[&str], fields: &[String]) -> String {
    let mut line = head.join(&FIELD_SEP.to_string());
    for x in fields {
        line.push(FIELD_SEP);
        line.push_str(x);
    }
    line.push('\n');
    line
}

fn open_append(path: &Path) -> Option<File> {
    OpenOptions::new().create(true).append(true).open(path).ok()
}

fn file() -> Option<&'static Mutex<File>> {
    FILE.get_or_init(|| {
        let base = std::env::var_os(TIMING_LOG_ENV)?;
        open_append(&path_for(Path::new(&base), std::process::id(), TSV_EXT)).map(Mutex::new)
    })
    .as_ref()
}

/// 書き出しが有効か（無効なら測らなくてよい）
pub fn enabled() -> bool {
    let on = file().is_some();
    if on {
        EPOCH.get_or_init(Instant::now);
    }
    on
}

/// `t` の、このプロセスの基準からのナノ秒
pub fn ns(t: Instant) -> u128 {
    t.saturating_duration_since(*EPOCH.get_or_init(Instant::now))
        .as_nanos()
}

/// 回ごとでない記録（読み込み、設定、終わりの数）を `<値>.<pid>.meta` に足す。回ごとの TSV の行数を要求の数と
/// 同じに保つため、別のファイルにする。LM 1 回の時間の外で呼ぶ。本文は入れない
pub fn write_meta(kind: &str, fields: &[String]) {
    let Some(base) = std::env::var_os(TIMING_LOG_ENV) else {
        return;
    };
    let path = path_for(Path::new(&base), std::process::id(), META_EXT);
    if let Some(mut f) = open_append(&path) {
        let _ = f.write_all(join_line(&[kind], fields).as_bytes());
    }
}

/// 1 行を書く（`kind`、pid、`fields` の順にタブでつなぐ）。無効なら何もしない
pub fn write(kind: &str, fields: &[String]) {
    let Some(f) = file() else {
        return;
    };
    let pid = std::process::id().to_string();
    let line = join_line(&[kind, &pid], fields);
    if let Ok(mut g) = f.lock() {
        let _ = g.write_all(line.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_has_pid_and_extension() {
        assert_eq!(
            path_for(Path::new("/x/log"), 42, TSV_EXT),
            PathBuf::from("/x/log.42.tsv")
        );
        assert_eq!(
            path_for(Path::new("log"), 7, META_EXT),
            PathBuf::from("log.7.meta")
        );
    }

    #[test]
    fn line_is_tab_separated_with_trailing_newline() {
        let fields = vec!["1".to_owned(), "23".to_owned()];
        assert_eq!(join_line(&["k", "9"], &fields), "k\t9\t1\t23\n");
        assert_eq!(join_line(&["k"], &[]), "k\n");
    }

    #[test]
    fn open_append_adds_lines_without_truncating() {
        let base = std::env::temp_dir().join(format!("ikari-timing-test-{}", std::process::id()));
        let path = path_for(&base, 1, TSV_EXT);
        let _ = std::fs::remove_file(&path);
        for n in ["a", "b"] {
            let mut f = open_append(&path).unwrap();
            f.write_all(join_line(&["k"], &[n.to_owned()]).as_bytes())
                .unwrap();
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "k\ta\nk\tb\n");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn ns_is_monotonic_from_the_epoch() {
        let a = Instant::now();
        let b = Instant::now();
        assert!(ns(b) >= ns(a));
    }
}
