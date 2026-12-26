//! 小さな ustar の書き手と読み手（ADR 0089 §5.1・§5.2。crate を足さない）。
//!
//! 書き手は決まったヘッダの tar だけを作る: モード 0644、uid・gid 0、mtime 0、uname・gname は空、通常のファイル
//! （種別 `0`）だけ、ディレクトリの項目なし、圧縮なし、末尾はゼロの 1024 バイト。同じ入力から同じバイト列になる。
//! 読み手は**ほとんど受けない**: 通常のファイル（`0`）の項目だけ、ヘッダのチェックサムと `ustar` の印を確かめ、
//! 名前は呼び出し側の許す名前と完全に一致するものだけを受ける（リンク、重複、`..`、絶対パス、表に無い名前は誤り）。

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;

use crate::XtaskError;

const BLOCK: usize = 512;
const NAME_LEN: usize = 100;
const MODE_OFFSET: usize = 100;
const UID_OFFSET: usize = 108;
const GID_OFFSET: usize = 116;
const SIZE_OFFSET: usize = 124;
const SIZE_LEN: usize = 12;
const MTIME_OFFSET: usize = 136;
const CHECKSUM_OFFSET: usize = 148;
const CHECKSUM_LEN: usize = 8;
const TYPE_OFFSET: usize = 156;
const LINK_OFFSET: usize = 157;
const MAGIC_OFFSET: usize = 257;
const VERSION_OFFSET: usize = 263;
#[cfg(test)]
const UNAME_OFFSET: usize = 265;
const PREFIX_OFFSET: usize = 345;
const PREFIX_LEN: usize = 155;
const TYPE_REGULAR: u8 = b'0';
const MAGIC: &[u8; 6] = b"ustar\0";
const VERSION: &[u8; 2] = b"00";
const FILE_MODE: &[u8; 8] = b"0000644\0";
const ZERO_ID: &[u8; 8] = b"0000000\0";
const ZERO_MTIME: &[u8; 12] = b"00000000000\0";
/// 8 進 11 桁で書ける最大（ヘッダの size の欄）
const MAX_SIZE: u64 = 0o77_777_777_777;
const COPY_BUF: usize = 64 * 1024;

fn err(message: impl Into<String>) -> XtaskError {
    XtaskError(message.into())
}

fn io_err(what: &str, e: io::Error) -> XtaskError {
    err(format!("{what}: {e}"))
}

fn checksum(header: &[u8; BLOCK]) -> u32 {
    header
        .iter()
        .enumerate()
        .map(|(i, &b)| {
            if (CHECKSUM_OFFSET..CHECKSUM_OFFSET + CHECKSUM_LEN).contains(&i) {
                u32::from(b' ')
            } else {
                u32::from(b)
            }
        })
        .sum()
}

fn header_for(name: &str, size: u64) -> Result<[u8; BLOCK], XtaskError> {
    if name.is_empty() || name.len() > NAME_LEN || !name.is_ascii() || name.contains('\0') {
        return Err(err(format!(
            "tar に入れられない名前です（ASCII の {NAME_LEN} 字以内）: {name}"
        )));
    }
    if size > MAX_SIZE {
        return Err(err(format!("大きすぎるファイルです: {name}")));
    }
    let mut h = [0u8; BLOCK];
    h[..name.len()].copy_from_slice(name.as_bytes());
    h[MODE_OFFSET..MODE_OFFSET + 8].copy_from_slice(FILE_MODE);
    h[UID_OFFSET..UID_OFFSET + 8].copy_from_slice(ZERO_ID);
    h[GID_OFFSET..GID_OFFSET + 8].copy_from_slice(ZERO_ID);
    let size_field = format!("{size:011o}\0");
    h[SIZE_OFFSET..SIZE_OFFSET + SIZE_LEN].copy_from_slice(size_field.as_bytes());
    h[MTIME_OFFSET..MTIME_OFFSET + SIZE_LEN].copy_from_slice(ZERO_MTIME);
    h[TYPE_OFFSET] = TYPE_REGULAR;
    h[MAGIC_OFFSET..MAGIC_OFFSET + 6].copy_from_slice(MAGIC);
    h[VERSION_OFFSET..VERSION_OFFSET + 2].copy_from_slice(VERSION);
    let sum = format!("{:06o}\0 ", checksum(&h));
    h[CHECKSUM_OFFSET..CHECKSUM_OFFSET + CHECKSUM_LEN].copy_from_slice(sum.as_bytes());
    Ok(h)
}

/// tar を書く（呼び出し側が並びを決める）
pub struct Writer<W: Write> {
    out: W,
}

impl<W: Write> Writer<W> {
    pub fn new(out: W) -> Self {
        Self { out }
    }

    /// 中身を足す（1 回読んだバイト列をそのまま書く。`pack` が走査と sha256 に使ったものと同じ）
    pub fn append_bytes(&mut self, name: &str, bytes: &[u8]) -> Result<(), XtaskError> {
        let header = header_for(name, bytes.len() as u64)?;
        let w = |e| io_err("tar を書けません", e);
        self.out.write_all(&header).map_err(w)?;
        self.out.write_all(bytes).map_err(w)?;
        self.pad(bytes.len() as u64)
    }

    fn pad(&mut self, size: u64) -> Result<(), XtaskError> {
        let rest = (size % BLOCK as u64) as usize;
        if rest != 0 {
            self.out
                .write_all(&vec![0u8; BLOCK - rest])
                .map_err(|e| io_err("tar を書けません", e))?;
        }
        Ok(())
    }

    /// 末尾のゼロの 2 ブロックを書き、書き先を返す
    pub fn finish(mut self) -> Result<W, XtaskError> {
        self.out
            .write_all(&[0u8; BLOCK * 2])
            .and_then(|()| self.out.flush())
            .map_err(|e| io_err("tar を書けません", e))?;
        Ok(self.out)
    }
}

fn field_str(bytes: &[u8]) -> &[u8] {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    &bytes[..end]
}

fn parse_octal(bytes: &[u8]) -> Option<u64> {
    let text = field_str(bytes);
    let text = std::str::from_utf8(text).ok()?.trim_matches(' ');
    if text.is_empty() {
        return None;
    }
    u64::from_str_radix(text, 8).ok()
}

/// 読んだ項目 1 つのヘッダ
struct Entry {
    name: String,
    size: u64,
}

fn read_block(input: &mut impl Read) -> Result<Option<[u8; BLOCK]>, XtaskError> {
    let mut block = [0u8; BLOCK];
    let mut filled = 0;
    while filled < BLOCK {
        match input.read(&mut block[filled..]) {
            Ok(0) if filled == 0 => return Ok(None),
            Ok(0) => return Err(err("tar が途中で切れています")),
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(io_err("tar を読めません", e)),
        }
    }
    Ok(Some(block))
}

fn parse_header(block: &[u8; BLOCK]) -> Result<Entry, XtaskError> {
    let stored = parse_octal(&block[CHECKSUM_OFFSET..CHECKSUM_OFFSET + CHECKSUM_LEN])
        .ok_or_else(|| err("tar のヘッダのチェックサムを読めません"))?;
    if u64::from(checksum(block)) != stored {
        return Err(err("tar のヘッダのチェックサムが合いません"));
    }
    if &block[MAGIC_OFFSET..MAGIC_OFFSET + 6] != MAGIC {
        return Err(err("ustar ではありません"));
    }
    if block[TYPE_OFFSET] != TYPE_REGULAR {
        return Err(err(
            "通常のファイル以外の項目（リンクなど）は受けません".to_owned()
        ));
    }
    if !field_str(&block[LINK_OFFSET..LINK_OFFSET + NAME_LEN]).is_empty() {
        return Err(err("リンク先のある項目は受けません"));
    }
    if !field_str(&block[PREFIX_OFFSET..PREFIX_OFFSET + PREFIX_LEN]).is_empty() {
        return Err(err("prefix のある名前は受けません"));
    }
    let name = std::str::from_utf8(field_str(&block[..NAME_LEN]))
        .map_err(|_| err("tar の名前が UTF-8 ではありません"))?
        .to_owned();
    let size = parse_octal(&block[SIZE_OFFSET..SIZE_OFFSET + SIZE_LEN])
        .ok_or_else(|| err("tar の大きさを読めません"))?;
    Ok(Entry { name, size })
}

/// 受けるファイル 1 つ（名前は tar の中の名前。`size` と `sha256` は取り出したあとに合わなければ誤り）
pub struct Expected<'a> {
    pub name: String,
    /// 書き出す先（`out_dir` からの相対。区切りは `/`）
    pub path: &'a str,
    pub size: u64,
    pub sha256: &'a str,
}

/// tar を読み、`expected` の名前と完全に一致する項目だけを `out_dir` の下へ書く（途中で誤りなら呼び出し側が
/// `out_dir` を捨てる）。大きさはヘッダの時点で、sha256 は書いたあとに照らす。足りないファイルは誤り
pub fn extract(tar: &Path, expected: &[Expected<'_>], out_dir: &Path) -> Result<(), XtaskError> {
    let mut input = io::BufReader::new(
        File::open(tar).map_err(|e| io_err(&format!("{} を開けません", tar.display()), e))?,
    );
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    loop {
        let Some(block) = read_block(&mut input)? else {
            return Err(err("tar の終わりの印がありません"));
        };
        if block.iter().all(|&b| b == 0) {
            break;
        }
        let entry = parse_header(&block)?;
        let want = expected
            .iter()
            .find(|e| e.name == entry.name)
            .ok_or_else(|| err(format!("表に無い名前が tar にあります: {}", entry.name)))?;
        if !seen.insert(want.path) {
            return Err(err(format!(
                "tar に同じ名前が 2 回あります: {}",
                entry.name
            )));
        }
        if entry.size != want.size {
            return Err(err(format!(
                "大きさが表と違います: {}（tar {}、表 {}）",
                entry.name, entry.size, want.size
            )));
        }
        let dest = out_dir.join(want.path);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| io_err("作れません", e))?;
        }
        // 新しく作るときだけ開く（先に置かれたファイルやリンクをたどって書かない）
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&dest)
            .map_err(|e| io_err("作れません", e))?;
        let mut remaining = entry.size;
        let mut buf = vec![0u8; COPY_BUF];
        while remaining > 0 {
            let want_now = usize::try_from(remaining.min(COPY_BUF as u64)).unwrap_or(COPY_BUF);
            let n = input
                .read(&mut buf[..want_now])
                .map_err(|e| io_err("tar を読めません", e))?;
            if n == 0 {
                return Err(err("tar が途中で切れています"));
            }
            file.write_all(&buf[..n])
                .map_err(|e| io_err("書けません", e))?;
            remaining -= n as u64;
        }
        drop(file);
        let rest = (entry.size % BLOCK as u64) as usize;
        if rest != 0 {
            let mut skip = vec![0u8; BLOCK - rest];
            input
                .read_exact(&mut skip)
                .map_err(|_| err("tar が途中で切れています"))?;
        }
        let got = ikari_resource::sha256_file(&dest).map_err(|e| io_err("読めません", e))?;
        if got != want.sha256 {
            return Err(err(format!("sha256 が表と違います: {}", entry.name)));
        }
    }
    // 終わりの印のあとは、ゼロのパディングだけ
    let mut tail = Vec::new();
    input
        .read_to_end(&mut tail)
        .map_err(|e| io_err("tar を読めません", e))?;
    if tail.iter().any(|&b| b != 0) {
        return Err(err("tar の終わりの印のあとに中身があります"));
    }
    if let Some(missing) = expected.iter().find(|e| !seen.contains(e.path)) {
        return Err(err(format!(
            "tar に足りないファイルがあります: {}",
            missing.name
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha(bytes: &[u8]) -> String {
        ikari_resource::sha256_reader(bytes).unwrap()
    }

    fn make(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut w = Writer::new(Vec::new());
        for (name, bytes) in entries {
            w.append_bytes(name, bytes).unwrap();
        }
        w.finish().unwrap()
    }

    fn expect<'a>(top: &str, path: &'a str, bytes: &[u8], sha: &'a str) -> Expected<'a> {
        Expected {
            name: format!("{top}/{path}"),
            path,
            size: bytes.len() as u64,
            sha256: sha,
        }
    }

    #[test]
    fn writer_is_deterministic_and_block_aligned() {
        let a = make(&[("m/a", b"hello"), ("m/b", &[7u8; 600])]);
        let b = make(&[("m/a", b"hello"), ("m/b", &[7u8; 600])]);
        assert_eq!(a, b);
        assert_eq!(a.len() % BLOCK, 0);
        // ヘッダ 2 + 中身 (1 + 2 ブロック) + 終わり 2
        assert_eq!(a.len(), BLOCK * (1 + 1 + 1 + 2 + 2));
        assert!(a[a.len() - BLOCK * 2..].iter().all(|&x| x == 0));
        // mtime 0、uid 0、名前は空、モード 0644
        assert_eq!(&a[MTIME_OFFSET..MTIME_OFFSET + 12], ZERO_MTIME);
        assert_eq!(&a[MODE_OFFSET..MODE_OFFSET + 8], FILE_MODE);
        assert!(a[UNAME_OFFSET..UNAME_OFFSET + 64].iter().all(|&x| x == 0));
    }

    #[test]
    fn writer_output_is_readable_by_system_tar() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = make(&[("m/a", b"hello"), ("m/sub/b", b"x")]);
        let tar = dir.path().join("t.tar");
        std::fs::write(&tar, bytes).unwrap();
        let out = std::process::Command::new("tar")
            .arg("-tf")
            .arg(&tar)
            .output()
            .unwrap();
        assert!(out.status.success());
        // Windows の tar は CRLF で出すことがある。行で比べる
        let listed = String::from_utf8_lossy(&out.stdout);
        let names: Vec<&str> = listed.lines().collect();
        assert_eq!(names, ["m/a", "m/sub/b"]);
    }

    #[test]
    fn extract_round_trips_and_checks_hashes() {
        let dir = tempfile::tempdir().unwrap();
        let tar = dir.path().join("t.tar");
        std::fs::write(&tar, make(&[("m/a", b"hello"), ("m/sub/b", &[1u8; 513])])).unwrap();
        let (sa, sb) = (sha(b"hello"), sha(&[1u8; 513]));
        let want = [
            expect("m", "a", b"hello", &sa),
            expect("m", "sub/b", &[1u8; 513], &sb),
        ];
        let out = dir.path().join("out");
        extract(&tar, &want, &out).unwrap();
        assert_eq!(std::fs::read(out.join("a")).unwrap(), b"hello");
        assert_eq!(std::fs::read(out.join("sub/b")).unwrap().len(), 513);
    }

    #[test]
    fn extract_does_not_write_through_an_existing_file_or_link() {
        let dir = tempfile::tempdir().unwrap();
        let tar = dir.path().join("t.tar");
        std::fs::write(&tar, make(&[("m/a", b"hello")])).unwrap();
        let sa = sha(b"hello");
        let want = [expect("m", "a", b"hello", &sa)];
        let out = dir.path().join("out");
        std::fs::create_dir_all(&out).unwrap();
        let outside = dir.path().join("outside.txt");
        std::fs::write(&outside, "keep").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, out.join("a")).unwrap();
        #[cfg(not(unix))]
        std::fs::write(out.join("a"), "old").unwrap();
        assert!(extract(&tar, &want, &out).is_err());
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
    }

    #[test]
    fn extract_rejects_unexpected_shapes() {
        let dir = tempfile::tempdir().unwrap();
        let tar = dir.path().join("t.tar");
        let sa = sha(b"hello");
        let a = expect("m", "a", b"hello", &sa);
        let attempt = std::cell::Cell::new(0);
        let try_it = |bytes: Vec<u8>, want: &[Expected<'_>]| {
            std::fs::write(&tar, bytes).unwrap();
            // 書き出しは新しく作るだけなので、試すたびに別の場所へ
            attempt.set(attempt.get() + 1);
            extract(
                &tar,
                want,
                &dir.path().join(format!("out{}", attempt.get())),
            )
            .is_err()
        };
        // 表に無い名前、重複、足りない、大きさ違い、中身違い
        assert!(try_it(
            make(&[("m/a", b"hello"), ("m/zz", b"x")]),
            std::slice::from_ref(&a)
        ));
        assert!(try_it(
            make(&[("m/a", b"hello"), ("m/a", b"hello")]),
            std::slice::from_ref(&a)
        ));
        assert!(try_it(make(&[]), std::slice::from_ref(&a)));
        assert!(try_it(make(&[("m/a", b"hell")]), std::slice::from_ref(&a)));
        assert!(try_it(make(&[("m/a", b"hellO")]), std::slice::from_ref(&a)));
        assert!(try_it(
            make(&[("../m/a", b"hello")]),
            std::slice::from_ref(&a)
        ));
        // ヘッダの壊れ、リンクの種別、途中切れ、終わりの印の後の中身、終わりの印なし
        let good = make(&[("m/a", b"hello")]);
        let mut bad = good.clone();
        bad[0] ^= 1;
        assert!(try_it(bad, std::slice::from_ref(&a)));
        let mut link = good.clone();
        link[TYPE_OFFSET] = b'2';
        let sum = format!("{:06o}\0 ", checksum(link[..BLOCK].try_into().unwrap()));
        link[CHECKSUM_OFFSET..CHECKSUM_OFFSET + 8].copy_from_slice(sum.as_bytes());
        assert!(try_it(link, std::slice::from_ref(&a)));
        assert!(try_it(
            good[..BLOCK + 10].to_vec(),
            std::slice::from_ref(&a)
        ));
        assert!(try_it(good[..BLOCK * 2].to_vec(), std::slice::from_ref(&a)));
        let mut trailing = good.clone();
        trailing.extend_from_slice(b"junk");
        assert!(try_it(trailing, std::slice::from_ref(&a)));
        // 正しいものは通る
        assert!(!try_it(good, std::slice::from_ref(&a)));
    }

    #[test]
    fn writer_rejects_bad_names() {
        let mut w = Writer::new(Vec::new());
        assert!(w.append_bytes("", b"x").is_err());
        assert!(w.append_bytes(&"a".repeat(101), b"x").is_err());
        assert!(w.append_bytes("日本語", b"x").is_err());
    }
}
