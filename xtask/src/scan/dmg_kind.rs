//! `scan-product --macos-app <束> --dmg macos26|macos27`: 束の子の Core AI のリンクが、dmg の種類と合うかを見る
//! （ADR 0092 §3.2）。束の中の実行ファイルは別々にビルドするので、一部だけ指定が違う束を作れてしまう。それを止める。
//!
//! - `macos26`（26 以降向けとオフライン版）: Core AI のリンクが 1 つも無い
//! - `macos27`: Core AI の弱いリンクが 1 つ以上ある（強いリンクは `scan-links` が止める）
//!
//! 表の `core-ai` の行の有無は、まだ見ない（実行ファイルのバイト列から表の中身を確かめる印が無い。PR の「未決」）。
//!
//! 判断の置き場所: Rust（ビルドの検査。シェルは呼ぶだけ）。

use std::path::Path;

use crate::XtaskError;

/// 配る dmg の種類（ADR 0092 §3）。オフライン版は `macos26` と同じ検査
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum DmgKind {
    Macos26,
    Macos27,
}

/// 食い違いの文（空なら合格）。束が読めなければ Err
pub fn check(app: &Path, kind: DmgKind) -> Result<Vec<String>, XtaskError> {
    let weak = crate::scan_links::core_ai_weak_links(app)?;
    Ok(mismatch(kind, weak).into_iter().collect())
}

fn mismatch(kind: DmgKind, weak_core_ai_links: usize) -> Option<String> {
    match kind {
        DmgKind::Macos26 if weak_core_ai_links > 0 => Some(format!(
            "Core AI なしの dmg（macos26）の束に、Core AI のリンクが {weak_core_ai_links} 個あります（`coreai` なしで作り直す）"
        )),
        DmgKind::Macos27 if weak_core_ai_links == 0 => Some(
            "Core AI つきの dmg（macos27）の束に、Core AI の弱いリンクがありません（`coreai` つきで作る）".into(),
        ),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos26_rejects_any_core_ai_link() {
        assert!(mismatch(DmgKind::Macos26, 0).is_none());
        assert!(mismatch(DmgKind::Macos26, 1).unwrap().contains("macos26"));
    }

    #[test]
    fn macos27_requires_a_weak_core_ai_link() {
        assert!(mismatch(DmgKind::Macos27, 0).unwrap().contains("macos27"));
        assert!(mismatch(DmgKind::Macos27, 3).is_none());
    }

    #[test]
    fn an_app_without_macho_files_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("x.txt"), b"text").unwrap();
        assert!(check(dir.path(), DmgKind::Macos26).is_err());
    }
}
