//! `cargo xtask scan-links <パス>...`: macOS の実行ファイル（束なら中のすべての Mach-O）のリンクを調べる
//! （ADR 0091 §8・§10.3 の L5）。macOS 26 に無い Core AI を、強いリンクで引いていないことの検査。
//!
//! 規則（Mach-O のロードコマンドを直接読む。`otool` は要らない）:
//! - 強い読み込み（`LC_LOAD_DYLIB` など）は、`/usr/lib/` と `/System/Library/` の下（macOS 26 にある）か、束の中（`@rpath/` など）だけ
//! - 名前に `CoreAI` を含むものは、弱い読み込み（`LC_LOAD_WEAK_DYLIB`）でなければならない。無いのは許す
//!   （`coreai` を付けないビルド、または L1 の実装が入る前。`--require-core-ai` で「弱いリンクが 1 つある」ことを求める）
//! - 最低の OS（`LC_BUILD_VERSION` の minos）は 26 以下。macOS 27 向けの dmg も同じ（Core AI を弱いリンクに保つため。27 向けを
//!   26 で断るのは Info.plist の `LSMinimumSystemVersion` で、`scan-product --dmg` が見る。ADR 0092 §4.1）
//!
//! 判断の置き場所: Rust（ビルドの検査。シェルは呼ぶだけ）。

use std::path::{Path, PathBuf};

use crate::XtaskError;

const LC_LOAD_DYLIB: u32 = 0xc;
const LC_LOAD_WEAK_DYLIB: u32 = 0x8000_0018;
const LC_REEXPORT_DYLIB: u32 = 0x8000_001f;
const LC_LAZY_LOAD_DYLIB: u32 = 0x20;
const LC_LOAD_UPWARD_DYLIB: u32 = 0x8000_0023;
const LC_BUILD_VERSION: u32 = 0x32;
const LC_VERSION_MIN_MACOSX: u32 = 0x24;
const MH_MAGIC_64: u32 = 0xfeed_facf;
const FAT_MAGIC: u32 = 0xcafe_babe;
const MAX_MINOS: u32 = 26;
const SYSTEM_PREFIXES: [&str; 2] = ["/usr/lib/", "/System/Library/"];
const BUNDLED_PREFIXES: [&str; 3] = ["@rpath/", "@executable_path/", "@loader_path/"];

/// 実行ファイルのリンクの検査（macOS 26 で動くこと、Core AI は弱いリンクだけ）
#[derive(Debug, clap::Args)]
pub struct Args {
    /// 実行ファイル、または `.app` などのディレクトリ（中の Mach-O をすべて調べる）
    #[arg(required = true)]
    paths: Vec<PathBuf>,
    /// Core AI の弱いリンクが少なくとも 1 つあることを求める（`coreai` つきのビルド用。L1 が入ったあとに使う）
    #[arg(long)]
    require_core_ai: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Link {
    pub name: String,
    pub weak: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Slice {
    pub links: Vec<Link>,
    pub minos_major: Option<u32>,
}

fn u32_at(b: &[u8], at: usize, big: bool) -> Option<u32> {
    let raw: [u8; 4] = b.get(at..at + 4)?.try_into().ok()?;
    Some(if big {
        u32::from_be_bytes(raw)
    } else {
        u32::from_le_bytes(raw)
    })
}

/// Mach-O（薄い 64 bit little endian か fat）のスライスごとのリンク。Mach-O でなければ None
pub(crate) fn parse(bytes: &[u8]) -> Option<Vec<Slice>> {
    match u32_at(bytes, 0, false)? {
        MH_MAGIC_64 => parse_thin(bytes).map(|s| vec![s]),
        _ if u32_at(bytes, 0, true)? == FAT_MAGIC => {
            let n = u32_at(bytes, 4, true)? as usize;
            let mut out = Vec::new();
            for i in 0..n.min(16) {
                let base = 8 + i * 20;
                let off = u32_at(bytes, base + 8, true)? as usize;
                let size = u32_at(bytes, base + 12, true)? as usize;
                out.push(parse_thin(bytes.get(off..off.checked_add(size)?)?)?);
            }
            Some(out)
        }
        _ => None,
    }
}

fn parse_thin(b: &[u8]) -> Option<Slice> {
    if u32_at(b, 0, false)? != MH_MAGIC_64 {
        return None;
    }
    let ncmds = u32_at(b, 16, false)?;
    let mut at = 32;
    let mut slice = Slice::default();
    for _ in 0..ncmds {
        let cmd = u32_at(b, at, false)?;
        let size = u32_at(b, at + 4, false)? as usize;
        if size < 8 {
            return None;
        }
        match cmd {
            LC_LOAD_DYLIB | LC_LOAD_WEAK_DYLIB | LC_REEXPORT_DYLIB | LC_LAZY_LOAD_DYLIB
            | LC_LOAD_UPWARD_DYLIB => {
                let name_off = u32_at(b, at + 8, false)? as usize;
                let raw = b.get(at + name_off..at + size)?;
                let end = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
                slice.links.push(Link {
                    name: String::from_utf8_lossy(&raw[..end]).into_owned(),
                    weak: cmd == LC_LOAD_WEAK_DYLIB,
                });
            }
            LC_BUILD_VERSION => slice.minos_major = u32_at(b, at + 12, false).map(|v| v >> 16),
            LC_VERSION_MIN_MACOSX => slice.minos_major = u32_at(b, at + 8, false).map(|v| v >> 16),
            _ => {}
        }
        at = at.checked_add(size)?;
    }
    Some(slice)
}

/// 1 つの Mach-O の問題の文（空なら通る）と、Core AI の弱いリンクの数
pub(crate) fn problems(slices: &[Slice]) -> (Vec<String>, usize) {
    let mut found = Vec::new();
    let mut weak_core_ai = 0;
    for (i, s) in slices.iter().enumerate() {
        if let Some(m) = s.minos_major
            && m > MAX_MINOS
        {
            found.push(format!(
                "スライス {i}: 最低の OS が {m}（{MAX_MINOS} 以下が要る）"
            ));
        }
        for link in &s.links {
            let core_ai = link.name.to_ascii_lowercase().contains("coreai");
            if core_ai {
                if link.weak {
                    weak_core_ai += 1;
                } else {
                    found.push(format!(
                        "スライス {i}: Core AI が強いリンク（弱いリンクが要る）: {}",
                        link.name
                    ));
                }
                continue;
            }
            let known = SYSTEM_PREFIXES
                .iter()
                .chain(BUNDLED_PREFIXES.iter())
                .any(|p| link.name.starts_with(p));
            if !link.weak && !known {
                found.push(format!(
                    "スライス {i}: 系統の外のライブラリを強く引いている: {}",
                    link.name
                ));
            }
        }
    }
    (found, weak_core_ai)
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

/// 束（またはファイル）の Core AI の弱いリンクの数（Mach-O を 1 つも読めなければ Err）。`scan-product --dmg` が使う
pub(crate) fn core_ai_weak_links(path: &Path) -> Result<usize, XtaskError> {
    let mut files = Vec::new();
    collect(path, &mut files)?;
    let (mut checked, mut weak_total) = (0, 0);
    for file in files {
        let Ok(bytes) = std::fs::read(&file) else {
            continue;
        };
        let Some(slices) = parse(&bytes) else {
            continue;
        };
        checked += 1;
        weak_total += problems(&slices).1;
    }
    if checked == 0 {
        return Err(XtaskError("Mach-O が 1 つも見つかりません".into()));
    }
    Ok(weak_total)
}

pub fn run(args: Args) -> Result<(), XtaskError> {
    let mut files = Vec::new();
    for p in &args.paths {
        collect(p, &mut files)?;
    }
    let mut all = Vec::new();
    let (mut checked, mut weak_total) = (0, 0);
    for file in files {
        let Ok(bytes) = std::fs::read(&file) else {
            continue;
        };
        let Some(slices) = parse(&bytes) else {
            continue;
        };
        checked += 1;
        let (found, weak) = problems(&slices);
        weak_total += weak;
        all.extend(
            found
                .into_iter()
                .map(|f| format!("{}: {f}", file.display())),
        );
    }
    if checked == 0 {
        return Err(XtaskError("Mach-O が 1 つも見つかりません".into()));
    }
    if args.require_core_ai && weak_total == 0 {
        all.push("Core AI の弱いリンクがありません（--require-core-ai）".into());
    }
    if all.is_empty() {
        println!(
            "scan-links: {checked} 個の Mach-O が通りました（Core AI の弱いリンク {weak_total} 個）"
        );
        Ok(())
    } else {
        Err(XtaskError(all.join("\n")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn macho(cmds: &[(u32, Vec<u8>)]) -> Vec<u8> {
        let body: Vec<u8> = cmds
            .iter()
            .flat_map(|(cmd, payload)| {
                let mut v = cmd.to_le_bytes().to_vec();
                v.extend(((payload.len() + 8) as u32).to_le_bytes());
                v.extend(payload);
                v
            })
            .collect();
        let mut b = MH_MAGIC_64.to_le_bytes().to_vec();
        b.extend([0; 12]);
        b.extend((cmds.len() as u32).to_le_bytes());
        b.extend((body.len() as u32).to_le_bytes());
        b.extend([0; 8]);
        b.extend(body);
        b
    }

    fn dylib(cmd: u32, name: &str) -> (u32, Vec<u8>) {
        let mut p = 12u32.to_le_bytes().to_vec(); // name offset（cmd+size の 8 を含む）
        p.extend([0; 12]);
        // offset は先頭から 24 なので書き直す
        p[0..4].copy_from_slice(&24u32.to_le_bytes());
        p.extend(name.as_bytes());
        p.push(0);
        while !(p.len() + 8).is_multiple_of(8) {
            p.push(0);
        }
        (cmd, p)
    }

    fn build(minos: u32) -> (u32, Vec<u8>) {
        let mut p = 1u32.to_le_bytes().to_vec();
        p.extend((minos << 16).to_le_bytes());
        p.extend([0; 8]);
        (LC_BUILD_VERSION, p)
    }

    fn check(cmds: &[(u32, Vec<u8>)]) -> (Vec<String>, usize) {
        problems(&parse(&macho(cmds)).unwrap())
    }

    const CORE_AI: &str = "/System/Library/Frameworks/CoreAI.framework/Versions/A/CoreAI";

    #[test]
    fn system_libraries_pass_and_the_absence_of_core_ai_is_allowed() {
        let (p, weak) = check(&[
            dylib(LC_LOAD_DYLIB, "/usr/lib/libSystem.B.dylib"),
            dylib(
                LC_LOAD_DYLIB,
                "/System/Library/Frameworks/Foundation.framework/Foundation",
            ),
            build(11),
        ]);
        assert!(p.is_empty(), "{p:?}");
        assert_eq!(weak, 0);
    }

    #[test]
    fn core_ai_must_be_weak() {
        let (p, weak) = check(&[dylib(LC_LOAD_WEAK_DYLIB, CORE_AI)]);
        assert!(p.is_empty() && weak == 1, "{p:?}");
        let (p, weak) = check(&[dylib(LC_LOAD_DYLIB, CORE_AI)]);
        assert_eq!((p.len(), weak), (1, 0));
    }

    #[test]
    fn foreign_strong_links_and_new_minos_fail() {
        assert_eq!(
            check(&[dylib(LC_LOAD_DYLIB, "/opt/homebrew/lib/libx.dylib")])
                .0
                .len(),
            1
        );
        assert!(
            check(&[dylib(LC_LOAD_DYLIB, "@rpath/libx.dylib")])
                .0
                .is_empty()
        );
        assert_eq!(check(&[build(27)]).0.len(), 1);
        assert!(check(&[build(26)]).0.is_empty());
    }

    #[test]
    fn non_macho_is_skipped() {
        assert!(parse(b"hello world, not a macho").is_none());
        assert!(parse(&[]).is_none());
    }
}
