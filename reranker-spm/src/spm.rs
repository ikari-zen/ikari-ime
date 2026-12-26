//! `cpp/bridge.cc` の口。読み込みと encode だけ。

use std::ffi::{c_char, c_int};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr::NonNull;

use crate::SpmError;

#[repr(C)]
struct Raw {
    _opaque: [u8; 0],
}

unsafe extern "C" {
    fn ikari_spm_load(path: *const c_char, path_len: usize) -> *mut Raw;
    fn ikari_spm_free(spp: *mut Raw);
    fn ikari_spm_encode(
        spp: *const Raw,
        text: *const c_char,
        text_len: usize,
        out: *mut c_int,
        cap: usize,
    ) -> isize;
}

/// 読み込んだ `tokenizer.model`。ファイルの sha256 は見ない（呼ぶ側で照らす）
pub struct Processor(NonNull<Raw>);

impl Processor {
    pub fn open(path: &Path) -> Result<Self, SpmError> {
        let bytes = path.as_os_str().as_bytes();
        // SAFETY: ポインタと長さは path のもの。返る値は null か、所有する processor
        let raw = unsafe { ikari_spm_load(bytes.as_ptr().cast(), bytes.len()) };
        NonNull::new(raw)
            .map(Self)
            .ok_or(SpmError("cannot load tokenizer"))
    }

    /// 特殊記号を付けない id の列
    pub fn encode(&self, text: &str) -> Result<Vec<u32>, SpmError> {
        // 片は 1 バイト以上を使うので、まずバイト数で足りる。足りなければ返った数でやり直す
        let mut out: Vec<c_int> = vec![0; text.len() + 1];
        loop {
            // SAFETY: processor は生きている。text と out はそれぞれの長さを渡す
            let n = unsafe {
                ikari_spm_encode(
                    self.0.as_ptr(),
                    text.as_ptr().cast(),
                    text.len(),
                    out.as_mut_ptr(),
                    out.len(),
                )
            };
            let n = usize::try_from(n).map_err(|_| SpmError("encode failed"))?;
            if n <= out.len() {
                out.truncate(n);
                return out
                    .into_iter()
                    .map(|i| u32::try_from(i).map_err(|_| SpmError("negative id")))
                    .collect();
            }
            out.resize(n, 0);
        }
    }
}

impl Drop for Processor {
    fn drop(&mut self) {
        // SAFETY: open で受け取った processor を 1 回だけ返す
        unsafe { ikari_spm_free(self.0.as_ptr()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 実物の tokenizer.model を使う照合は ikari-reranker の試験（モデルは git に無い）
    #[test]
    fn open_missing_file_is_error() {
        assert!(Processor::open(Path::new("/nonexistent/tokenizer.model")).is_err());
    }
}
