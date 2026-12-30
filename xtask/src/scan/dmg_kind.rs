//! `scan-product --macos-app <束> --dmg macos26|macos27`: 束の子の Core AI のリンクと、束の最低の OS が、dmg の種類と
//! 合うかを見る（ADR 0092 §3.2・§4）。束の中の実行ファイルは別々にビルドするので、一部だけ指定が違う束を作れてしまう。それを止める。
//!
//! - `macos26`（26 以降向けとオフライン版）: Core AI のリンクが 1 つも無い。`LSMinimumSystemVersion` はどれも 26.0
//! - `macos27`: Core AI の弱いリンクが 1 つ以上ある（強いリンクは `scan-links` が止める）。`LSMinimumSystemVersion` はどれも 27.0
//!
//! 27 向けも、実行ファイルの minos は 26 以下のまま（弱いリンクを保つ。ADR 0092 §4.1 の (a) の案 2）。minos は `scan-links` が
//! どちらの dmg にも同じ規則で見る。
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

impl DmgKind {
    /// 束の `LSMinimumSystemVersion`（build.sh の `CORE_AI_MIN_OS` と、templates/ の値）
    fn min_os(self) -> &'static str {
        match self {
            DmgKind::Macos26 => "26.0",
            DmgKind::Macos27 => "27.0",
        }
    }
}

const MIN_OS_KEY: &str = "<key>LSMinimumSystemVersion</key>";

/// 最低の OS を書いた物（束からの相対パス）。どれも要る
const INFO_PLISTS: [&str; 4] = [
    "Contents/Info.plist",
    "Contents/Helpers/IkariSettings.app/Contents/Info.plist",
    "Contents/XPCServices/IkariEngine.xpc/Contents/Info.plist",
    "Contents/XPCServices/IkariLMCage.xpc/Contents/Info.plist",
];

/// Info.plist を実行ファイルに埋めた取得の部品。オフライン版には無い（あるべきかは `macos.rs` が見る）
const DATA_HELPER: &str = "Contents/Helpers/ikari-data";

/// 食い違いの文（空なら合格）。束が読めなければ Err
pub fn check(app: &Path, kind: DmgKind) -> Result<Vec<String>, XtaskError> {
    let weak = crate::scan_links::core_ai_weak_links(app)?;
    let mut problems: Vec<String> = mismatch(kind, weak).into_iter().collect();
    problems.extend(min_os_problems(app, kind)?);
    Ok(problems)
}

fn min_os_problems(app: &Path, kind: DmgKind) -> Result<Vec<String>, XtaskError> {
    let mut files: Vec<_> = INFO_PLISTS.iter().map(|rel| app.join(rel)).collect();
    let helper = app.join(DATA_HELPER);
    if helper.exists() {
        files.push(helper);
    }
    let want = kind.min_os();
    let mut problems = Vec::new();
    for file in files {
        let bytes = std::fs::read(&file)
            .map_err(|e| XtaskError(format!("{} を読めません: {e}", file.display())))?;
        let found = min_os_values(&bytes);
        if found != [want] {
            problems.push(format!(
                "{}: LSMinimumSystemVersion が {want} の 1 つだけではありません（{found:?}。{kind:?} の dmg）",
                file.display()
            ));
        }
    }
    Ok(problems)
}

/// XML の plist（ファイル、または実行ファイルに埋めた物）の `LSMinimumSystemVersion` の値。
/// 読めない形（バイナリの plist など）は空になり、呼ぶ側で落ちる
fn min_os_values(bytes: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(bytes)
        .split(MIN_OS_KEY)
        .skip(1)
        .filter_map(|rest| {
            let value = rest.trim_start().strip_prefix("<string>")?;
            Some(value.split_once("</string>")?.0.to_owned())
        })
        .collect()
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

    fn plist(min_os: &str) -> String {
        format!("<dict>\n    {MIN_OS_KEY}\n    <string>{min_os}</string>\n</dict>")
    }

    fn app_with_min_os(min_os: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for rel in INFO_PLISTS {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, plist(min_os)).unwrap();
        }
        dir
    }

    #[test]
    fn min_os_must_match_the_dmg_kind() {
        for (min_os, kind, other) in [
            ("26.0", DmgKind::Macos26, DmgKind::Macos27),
            ("27.0", DmgKind::Macos27, DmgKind::Macos26),
        ] {
            let app = app_with_min_os(min_os);
            assert!(min_os_problems(app.path(), kind).unwrap().is_empty());
            assert_eq!(
                min_os_problems(app.path(), other).unwrap().len(),
                INFO_PLISTS.len()
            );
        }
    }

    #[test]
    fn one_plist_left_at_the_old_min_os_is_reported() {
        let app = app_with_min_os("27.0");
        std::fs::write(app.path().join(INFO_PLISTS[2]), plist("26.0")).unwrap();
        let problems = min_os_problems(app.path(), DmgKind::Macos27).unwrap();
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("IkariEngine.xpc"), "{problems:?}");
    }

    /// 取得の部品は、実行ファイルに埋めた plist を読む
    #[test]
    fn the_plist_embedded_in_the_data_helper_is_checked() {
        let app = app_with_min_os("27.0");
        let mut bytes = b"\xcf\xfa\xed\xfe\x00\xff".to_vec();
        bytes.extend(plist("26.0").as_bytes());
        std::fs::write(app.path().join(DATA_HELPER), bytes).unwrap();
        let problems = min_os_problems(app.path(), DmgKind::Macos27).unwrap();
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("ikari-data"), "{problems:?}");
    }

    #[test]
    fn a_missing_key_or_plist_does_not_pass() {
        let app = app_with_min_os("26.0");
        std::fs::write(app.path().join(INFO_PLISTS[0]), "bplist00").unwrap();
        assert_eq!(
            min_os_problems(app.path(), DmgKind::Macos26).unwrap().len(),
            1
        );
        std::fs::remove_file(app.path().join(INFO_PLISTS[3])).unwrap();
        assert!(min_os_problems(app.path(), DmgKind::Macos26).is_err());
    }

    /// build.sh が 27 向けに書く値と、テンプレートの値が、この検査と同じ
    #[test]
    fn the_build_script_and_the_templates_use_the_same_values() {
        let scripts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../macos/scripts");
        let build = std::fs::read_to_string(scripts.join("build.sh")).unwrap();
        let line = format!("CORE_AI_MIN_OS=\"{}\"", DmgKind::Macos27.min_os());
        assert!(build.contains(&line), "{line}");
        let mut templates = 0;
        for entry in std::fs::read_dir(scripts.join("templates")).unwrap() {
            let path = entry.unwrap().path();
            if path.to_string_lossy().ends_with("Info.plist") {
                let bytes = std::fs::read(&path).unwrap();
                assert_eq!(
                    min_os_values(&bytes),
                    [DmgKind::Macos26.min_os()],
                    "{}",
                    path.display()
                );
                templates += 1;
            }
        }
        assert_eq!(templates, INFO_PLISTS.len() + 1); // + ikari-data
    }

    #[test]
    fn an_app_without_macho_files_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("x.txt"), b"text").unwrap();
        assert!(check(dir.path(), DmgKind::Macos26).is_err());
    }
}
