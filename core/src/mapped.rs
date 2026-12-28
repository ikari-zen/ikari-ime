//! mmap したファイルのページを、使う前にメモリへ読み込む（#808）。
//!
//! 辞書の mmap は、メモリが足りなくなると OS がページを捨てる。捨てられたまま変換すると、ディスクから
//! 1 ページずつ読み戻すのを待つ。ここでは、まとめて読むよう OS に頼み（`will_need`）、そのあと触れて
//! ページ表に載せる。頼みは助言なので、失敗しても触れるだけで読み込める。

use std::io;
use std::ops::Range;

use memmap2::Mmap;

/// 触れる間隔（バイト）。OS のページ（4 KiB または 16 KiB）以下なら、全ページに触れる
const PAGE_STRIDE: usize = 4096;
/// 1 度に読む大きさ（バイト）。この合間に、続けてよいかを確かめる。暫定（#808。
/// 小さいほど早く止まり、大きいほどまとめて読める。`docs/unmeasured-values.md`）
const CHUNK_BYTES: usize = 1024 * 1024;

/// `mmap` の全ページを、塊ごとに読み込む。塊の前に `keep_going` を確かめ、false なら止める。
/// 返すのは、最後まで読み込んだか。
pub(crate) fn prefault(mmap: &Mmap, keep_going: &dyn Fn() -> bool) -> bool {
    prefault_with(mmap, keep_going, &will_need)
}

fn prefault_with(
    mmap: &Mmap,
    keep_going: &dyn Fn() -> bool,
    advise: &dyn Fn(&Mmap, Range<usize>) -> io::Result<()>,
) -> bool {
    for (i, chunk) in mmap.chunks(CHUNK_BYTES).enumerate() {
        if !keep_going() {
            return false;
        }
        let start = i * CHUNK_BYTES;
        // 助言が効かなくても、下で触れれば読み込まれる
        let _ = advise(mmap, start..start + chunk.len());
        let touched = chunk
            .iter()
            .step_by(PAGE_STRIDE)
            .fold(0u8, |acc, &b| acc ^ b);
        std::hint::black_box(touched);
    }
    true
}

/// `range` をまとめて読むよう OS に頼む。macOS では読み終わるまで戻らない（200 MiB の冷えたファイルで
/// 約 0.1 秒。2026-12-28 の実測）ので、要求を処理するスレッドやファイルを開く所では呼ばない
#[cfg(unix)]
fn will_need(mmap: &Mmap, range: Range<usize>) -> io::Result<()> {
    mmap.advise_range(memmap2::Advice::WillNeed, range.start, range.len())
}

#[cfg(windows)]
fn will_need(mmap: &Mmap, range: Range<usize>) -> io::Result<()> {
    use windows_sys::Win32::System::Memory::{PrefetchVirtualMemory, WIN32_MEMORY_RANGE_ENTRY};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    /// 予約済みの引数（0 と決まっている）
    const NO_FLAGS: u32 = 0;
    let Some(bytes) = mmap.get(range) else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    let entry = WIN32_MEMORY_RANGE_ENTRY {
        VirtualAddress: bytes.as_ptr().cast_mut().cast(),
        NumberOfBytes: bytes.len(),
    };
    // SAFETY: `entry` は 1 件で、呼び出しの間だけ読まれる。指す範囲は `mmap` が生きている間マップ済みで、
    // この関数は中身を書き換えない（物理メモリに載せるだけ）。疑似ハンドルは閉じなくてよい
    let ok = unsafe { PrefetchVirtualMemory(GetCurrentProcess(), 1, &entry, NO_FLAGS) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(any(unix, windows)))]
fn will_need(_mmap: &Mmap, _range: Range<usize>) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::io::Write;

    use super::*;

    /// 塊 2 つと端数
    const LEN: usize = CHUNK_BYTES * 2 + 5;

    fn mapped() -> Mmap {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(&vec![7u8; LEN]).unwrap();
        // SAFETY: この試験だけが持つ一時ファイルで、マップ中に書き換えない
        unsafe { Mmap::map(&file).unwrap() }
    }

    #[test]
    fn the_whole_file_is_advised_in_chunks() {
        let ranges = RefCell::new(Vec::new());
        assert!(prefault_with(&mapped(), &|| true, &|_, range| {
            ranges.borrow_mut().push(range);
            Ok(())
        }));
        assert_eq!(
            *ranges.borrow(),
            [
                0..CHUNK_BYTES,
                CHUNK_BYTES..CHUNK_BYTES * 2,
                CHUNK_BYTES * 2..LEN
            ]
        );
    }

    #[test]
    fn it_completes_when_the_advice_fails() {
        let calls = Cell::new(0);
        assert!(prefault_with(&mapped(), &|| true, &|_, _| {
            calls.set(calls.get() + 1);
            Err(io::ErrorKind::Unsupported.into())
        }));
        assert_eq!(calls.get(), 3);
    }

    #[test]
    fn it_stops_between_chunks() {
        let calls = Cell::new(0);
        let done = prefault_with(&mapped(), &|| calls.get() < 1, &|_, _| {
            calls.set(calls.get() + 1);
            Ok(())
        });
        assert!(!done);
        assert_eq!(calls.get(), 1);
    }

    /// この OS の助言の口が、塊の範囲を受け付ける
    #[test]
    fn the_os_accepts_the_advice() {
        let mmap = mapped();
        will_need(&mmap, 0..CHUNK_BYTES).unwrap();
        will_need(&mmap, CHUNK_BYTES * 2..LEN).unwrap();
    }
}
