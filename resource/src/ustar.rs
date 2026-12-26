//! 小さな ustar の書き手と読み手（ADR 0089 §5.1・§5.2、ADR 0091 §5.2。crate を足さない）。`xtask`（作る・取る）と、
//! macOS の檻役（取得した Core AI の tar を展開する）が同じ読み手を使う。
//!
//! 書き手は決まったヘッダの tar だけを作る: モード 0644、uid・gid 0、mtime 0、uname・gname は空、通常のファイル
//! （種別 `0`）だけ、ディレクトリの項目なし、圧縮なし、末尾はゼロの 1024 バイト。同じ入力から同じバイト列になる。
//! 読み手は**ほとんど受けない**: 通常のファイル（`0`）の項目だけ、ヘッダのチェックサムと `ustar` の印を確かめ、
//! 項目は呼び出し側の表と**同じ名前が同じ順に**並ぶものだけを受ける（リンク、重複、prefix、`..`、絶対パス、表に無い名前は
//! 誤り）。名前は 100 バイトまで（prefix を断るため）。書く先のパスは呼び出し側が決め、tar の中の名前からは作らない。
//! メモリに持つのは、決まった大きさのバッファだけ（[`read_first`] だけは、呼び出し側が渡した大きさ）。

use std::fmt;
use std::io::{self, Read, Write};
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::sha256::to_hex;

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

/// 終わりの印のあとに許すゼロの詰め物の上限（書き手は 512 バイト。ふつうの tar の道具は 10 KiB の区切りまで詰める）
const MAX_TAIL: u64 = 64 * 1024;

/// 読み書きの失敗
#[derive(Debug)]
pub enum UstarError {
    /// tar の形か中身が、許すものと違う（読み手）。入れられない名前・大きさ（書き手）
    Rejected(String),
    /// 読めない、書けない
    Io {
        what: &'static str,
        source: io::Error,
    },
}

impl fmt::Display for UstarError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UstarError::Rejected(message) => f.write_str(message),
            UstarError::Io { what, source } => write!(f, "{what}: {source}"),
        }
    }
}

impl std::error::Error for UstarError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            UstarError::Rejected(_) => None,
            UstarError::Io { source, .. } => Some(source),
        }
    }
}

fn err(message: impl Into<String>) -> UstarError {
    UstarError::Rejected(message.into())
}

fn io_err(what: &'static str, source: io::Error) -> UstarError {
    UstarError::Io { what, source }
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

fn header_for(name: &str, size: u64) -> Result<[u8; BLOCK], UstarError> {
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
    pub fn append_bytes(&mut self, name: &str, bytes: &[u8]) -> Result<(), UstarError> {
        let header = header_for(name, bytes.len() as u64)?;
        let w = |e| io_err("tar を書けません", e);
        self.out.write_all(&header).map_err(w)?;
        self.out.write_all(bytes).map_err(w)?;
        self.pad(bytes.len() as u64)
    }

    fn pad(&mut self, size: u64) -> Result<(), UstarError> {
        let rest = (size % BLOCK as u64) as usize;
        if rest != 0 {
            self.out
                .write_all(&vec![0u8; BLOCK - rest])
                .map_err(|e| io_err("tar を書けません", e))?;
        }
        Ok(())
    }

    /// 末尾のゼロの 2 ブロックを書き、書き先を返す
    pub fn finish(mut self) -> Result<W, UstarError> {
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

fn read_block(input: &mut impl Read) -> Result<Option<[u8; BLOCK]>, UstarError> {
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

fn parse_header(block: &[u8; BLOCK]) -> Result<Entry, UstarError> {
    let stored = parse_octal(&block[CHECKSUM_OFFSET..CHECKSUM_OFFSET + CHECKSUM_LEN])
        .ok_or_else(|| err("tar のヘッダのチェックサムを読めません"))?;
    if u64::from(checksum(block)) != stored {
        return Err(err("tar のヘッダのチェックサムが合いません"));
    }
    if &block[MAGIC_OFFSET..MAGIC_OFFSET + 6] != MAGIC {
        return Err(err("ustar ではありません"));
    }
    if block[TYPE_OFFSET] != TYPE_REGULAR {
        return Err(err("通常のファイル以外の項目（リンクなど）は受けません"));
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

/// 受けるファイル 1 つ（名前は tar の中の名前。大きさと sha256 が違えば誤り）
pub struct Expected<'a> {
    pub name: String,
    /// 書き出す先（`out_dir` からの相対。区切りは `/`）。安全な形かは呼び出し側が確かめておく
    pub path: &'a str,
    pub size: u64,
    pub sha256: &'a str,
}

/// 次の項目のヘッダ。終わりの印なら None
fn next_entry(input: &mut impl Read) -> Result<Option<Entry>, UstarError> {
    let block = read_block(input)?.ok_or_else(|| err("tar の終わりの印がありません"))?;
    if block.iter().all(|&b| b == 0) {
        return Ok(None);
    }
    parse_header(&block).map(Some)
}

/// 次の項目が `name`・`size` であることを確かめ、中身を `sink` に渡し、続く詰め物（ゼロだけ）を読む
fn read_entry(
    input: &mut impl Read,
    name: &str,
    size: u64,
    mut sink: impl FnMut(&[u8]) -> Result<(), UstarError>,
) -> Result<(), UstarError> {
    match next_entry(input)? {
        None => return Err(err(format!("tar に足りないファイルがあります: {name}"))),
        Some(e) if e.name != name => {
            return Err(err(format!(
                "tar の項目が表と違います: {}（表 {name}）",
                e.name
            )));
        }
        Some(e) if e.size != size => {
            return Err(err(format!(
                "大きさが表と違います: {name}（tar {}、表 {size}）",
                e.size
            )));
        }
        Some(_) => {}
    }
    let mut remaining = size;
    let mut buf = vec![0u8; COPY_BUF];
    while remaining > 0 {
        let want = usize::try_from(remaining.min(COPY_BUF as u64)).unwrap_or(COPY_BUF);
        let n = match input.read(&mut buf[..want]) {
            Ok(0) => return Err(err("tar が途中で切れています")),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(io_err("tar を読めません", e)),
        };
        sink(&buf[..n])?;
        remaining -= n as u64;
    }
    let rest = (size % BLOCK as u64) as usize;
    if rest != 0 {
        let pad = &mut buf[..BLOCK - rest];
        input.read_exact(pad).map_err(|e| match e.kind() {
            io::ErrorKind::UnexpectedEof => err("tar が途中で切れています"),
            _ => io_err("tar を読めません", e),
        })?;
        if pad.iter().any(|&b| b != 0) {
            return Err(err("tar の詰め物に中身があります"));
        }
    }
    Ok(())
}

/// 最初の項目の中身をメモリに読む。`size` は、呼び出し側が上限を決めた値（この分だけメモリを取る）
pub fn read_first(input: &mut impl Read, name: &str, size: u64) -> Result<Vec<u8>, UstarError> {
    let mut out = Vec::new();
    read_entry(input, name, size, |chunk| {
        out.extend_from_slice(chunk);
        Ok(())
    })?;
    Ok(out)
}

/// tar の残りの全体を読む。項目は `expected` と同じ名前・同じ順だけを受け、`open` の返す書き先へ書く。大きさはヘッダの
/// 時点で、sha256 は書いたバイト列から数えて照らす。足りない・余分な項目、終わりの印のあとの中身は誤り
pub fn read_archive<W: Write>(
    input: &mut impl Read,
    expected: &[Expected<'_>],
    mut open: impl FnMut(&Expected<'_>) -> io::Result<W>,
) -> Result<(), UstarError> {
    for want in expected {
        // 書き先は、項目の名前と大きさが合ってから（最初の中身か、空なら最後に）作る
        let mut out: Option<W> = None;
        let mut hasher = Sha256::new();
        let create = |open: &mut dyn FnMut(&Expected<'_>) -> io::Result<W>| {
            open(want).map_err(|e| io_err("作れません", e))
        };
        read_entry(input, &want.name, want.size, |chunk| {
            hasher.update(chunk);
            if out.is_none() {
                out = Some(create(&mut open)?);
            }
            match out.as_mut() {
                Some(w) => w.write_all(chunk).map_err(|e| io_err("書けません", e)),
                None => Ok(()),
            }
        })?;
        let mut out = match out {
            Some(w) => w,
            None => create(&mut open)?,
        };
        out.flush().map_err(|e| io_err("書けません", e))?;
        if to_hex(&hasher.finalize()) != want.sha256 {
            return Err(err(format!("sha256 が表と違います: {}", want.name)));
        }
    }
    if let Some(extra) = next_entry(input)? {
        return Err(err(format!(
            "表に無い項目が tar にあります: {}",
            extra.name
        )));
    }
    check_tail(input)
}

/// 終わりの印のあとは、[`MAX_TAIL`] までのゼロの詰め物だけ（溜めずに読む）
fn check_tail(input: &mut impl Read) -> Result<(), UstarError> {
    let mut tail = input.take(MAX_TAIL + 1);
    let mut total = 0u64;
    let mut buf = [0u8; BLOCK];
    loop {
        let n = match tail.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(io_err("tar を読めません", e)),
        };
        total += n as u64;
        if total > MAX_TAIL || buf[..n].iter().any(|&b| b != 0) {
            return Err(err("tar の終わりの印のあとに中身があります"));
        }
    }
}

/// [`read_archive`] で、`out_dir` の下へ書く（途中で誤りなら呼び出し側が `out_dir` を捨てる）
pub fn extract(
    input: &mut impl Read,
    expected: &[Expected<'_>],
    out_dir: &Path,
) -> Result<(), UstarError> {
    read_archive(input, expected, |want| create_new_under(out_dir, want.path))
}

/// `out_dir` の下に、途中のディレクトリを作り、ファイルを新しく作るときだけ開く（先に置かれたファイルやリンクをたどって
/// 書かない）。`path` が安全な形かは、呼び出し側が確かめておく
pub(crate) fn create_new_under(out_dir: &Path, path: &str) -> io::Result<std::fs::File> {
    let dest = out_dir.join(path);
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&dest)
}

/// 最初の項目が `name` なら、その大きさ（中身は読まない。表に値を入れる前の検査で使う）
pub fn first_entry_size(input: &mut impl Read, name: &str) -> Result<u64, UstarError> {
    match next_entry(input)? {
        Some(e) if e.name == name => Ok(e.size),
        _ => Err(err(format!("tar の最初の項目が {name} ではありません"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ファイルから読む（試験はパスで渡す）
    fn extract(tar: &Path, want: &[Expected<'_>], out: &Path) -> Result<(), UstarError> {
        super::extract(&mut std::fs::File::open(tar).unwrap(), want, out)
    }

    fn sha(bytes: &[u8]) -> String {
        crate::sha256_reader(bytes).unwrap()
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

    /// 最初のヘッダを書き換えて、チェックサムを直す
    fn patched(mut tar: Vec<u8>, patch: impl FnOnce(&mut [u8])) -> Vec<u8> {
        patch(&mut tar[..BLOCK]);
        let sum = format!("{:06o}\0 ", checksum(tar[..BLOCK].try_into().unwrap()));
        tar[CHECKSUM_OFFSET..CHECKSUM_OFFSET + 8].copy_from_slice(sum.as_bytes());
        tar
    }

    /// 悪意のある tar: どの形も断り、書き先の外には何も作らない
    #[test]
    fn hostile_archives_are_rejected_and_nothing_is_written_outside() {
        let dir = tempfile::tempdir().unwrap();
        let sa = sha(b"hello");
        let want = [expect("m", "a", b"hello", &sa)];
        let good = make(&[("m/a", b"hello")]);
        let name = |n: &'static [u8]| {
            patched(good.clone(), move |h| {
                h[..NAME_LEN].fill(0);
                h[..n.len()].copy_from_slice(n);
            })
        };
        let size = |text: &'static [u8; 12]| {
            patched(good.clone(), move |h| {
                h[SIZE_OFFSET..SIZE_OFFSET + SIZE_LEN].copy_from_slice(text);
            })
        };
        let byte = |at: usize| patched(good.clone(), move |h| h[at] = b'x');
        let grown = |f: &dyn Fn(&mut Vec<u8>)| {
            let mut t = good.clone();
            f(&mut t);
            t
        };
        let mut cases: Vec<(String, Vec<u8>)> = vec![
            ("parent".into(), name(b"../a")),
            ("absolute".into(), name(b"/m/a")),
            ("inner parent".into(), name(b"m/../m/a")),
            ("case".into(), name(b"M/a")),
            ("not utf-8".into(), name(b"m/\xff")),
            ("huge".into(), size(b"77777777777\0")),
            ("binary size".into(), size(b"\x80\0\0\0\0\0\0\0\0\0\0\x05")),
            ("no size".into(), size(&[0; 12])),
            ("prefix".into(), byte(PREFIX_OFFSET)),
            ("link name".into(), byte(LINK_OFFSET)),
            ("magic".into(), byte(MAGIC_OFFSET)),
            ("padding".into(), grown(&|t| t[BLOCK + 5] = 1)),
            (
                "an entry after the end".into(),
                grown(&|t| t.extend_from_slice(&make(&[("m/b", b"x")]))),
            ),
            (
                "an endless tail".into(),
                grown(&|t| t.resize(t.len() + MAX_TAIL as usize + BLOCK, 0)),
            ),
        ];
        // ハードリンク、シンボリックリンク、特殊ファイル、ディレクトリ、FIFO、GNU と pax の拡張、古い形の NUL
        for kind in *b"1234567LKxg\0" {
            cases.push((
                format!("type {kind:#x}"),
                patched(good.clone(), move |h| h[TYPE_OFFSET] = kind),
            ));
        }
        for (i, (what, bytes)) in cases.iter().enumerate() {
            let root = dir.path().join(i.to_string());
            let out = root.join("in/out");
            std::fs::create_dir_all(&out).unwrap();
            let got = super::extract(&mut bytes.as_slice(), &want, &out);
            assert!(
                matches!(got, Err(UstarError::Rejected(_))),
                "{what}: {got:?}"
            );
            assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1, "{what}");
            assert_eq!(std::fs::read_dir(root.join("in")).unwrap().count(), 1);
        }
        super::extract(&mut good.as_slice(), &want, &dir.path().join("good")).unwrap();
    }

    /// 項目の順が表と違えば断る。空のファイルも作る
    #[test]
    fn entries_must_come_in_the_expected_order() {
        let dir = tempfile::tempdir().unwrap();
        let (sa, sb) = (sha(b""), sha(b"b"));
        let want = [expect("m", "a", b"", &sa), expect("m", "b", b"b", &sb)];
        let good = make(&[("m/a", b""), ("m/b", b"b")]);
        super::extract(&mut good.as_slice(), &want, &dir.path().join("1")).unwrap();
        assert!(dir.path().join("1/a").is_file());
        let swapped = make(&[("m/b", b"b"), ("m/a", b"")]);
        assert!(super::extract(&mut swapped.as_slice(), &want, &dir.path().join("2")).is_err());
    }

    #[test]
    fn only_the_first_entry_is_read_and_only_with_the_expected_name_and_size() {
        let tar = make(&[("manifest.json", b"{}"), ("files/0001", &[7u8; 700])]);
        let read = |name, size| read_first(&mut tar.as_slice(), name, size);
        assert_eq!(read("manifest.json", 2).unwrap(), b"{}");
        assert!(read("manifest.json", 3).is_err());
        assert!(read("files/0001", 700).is_err());
        assert!(read_first(&mut make(&[]).as_slice(), "manifest.json", 2).is_err());
    }
}
