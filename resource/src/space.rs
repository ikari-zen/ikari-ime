//! ディスクの空き容量の確認（ADR 0058 §6.1 の 5）。

use std::io;
use std::path::Path;

use crate::error::ResourceError;

/// 入れ替えに必要な余裕（バイト）。仮置き（計測前: `fetch/src/limits.rs` と同じ系列で 64 MiB）
pub const DISK_MARGIN: u64 = 64 * 1024 * 1024;

/// 必要な容量の合計を返す（部品の合計バイト数 + 余裕）
pub fn required_space(component_bytes: u64) -> u64 {
    component_bytes.saturating_add(DISK_MARGIN)
}

/// `dir` があるボリュームの一般利用者が使える空き容量（バイト）を返す。
#[cfg(unix)]
pub fn free_space(dir: &Path) -> io::Result<u64> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let path = CString::new(dir.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "nul in path"))?;
    // SAFETY: すべて 0 の値は `statvfs` として正しい。`path` は NUL で終わり、呼び出しの間生きている
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: 上の `path` と、書き込める `stat` を渡す
    if unsafe { libc::statvfs(path.as_ptr(), &mut stat) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64))
}

#[cfg(windows)]
pub fn free_space(dir: &Path) -> io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let mut wide: Vec<u16> = dir.as_os_str().encode_wide().collect();
    if wide.contains(&0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "nul in path"));
    }
    wide.push(0);
    let mut available = 0u64;
    // SAFETY: `wide` は NUL で終わり、呼び出しの間生きている。`available` は書き込める。ほかの 2 つは null
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(available)
}

#[cfg(not(any(unix, windows)))]
pub fn free_space(_dir: &Path) -> io::Result<u64> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "free space"))
}

/// 空き容量を確かめる。取得できない OS / 環境では止めずに通す（書くときの I/O エラーで受ける）。
pub fn check_free_space_with(
    required: u64,
    estimator: impl FnOnce() -> io::Result<u64>,
) -> Result<(), ResourceError> {
    if let Ok(available) = estimator()
        && available < required
    {
        return Err(ResourceError::InsufficientSpace {
            required,
            available,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_space_succeeds_on_temp_dir() {
        let dir = tempfile::tempdir().unwrap();
        let avail = free_space(dir.path()).unwrap();
        assert!(avail > 0);
    }

    #[test]
    fn check_free_space_rejects_when_below_required() {
        let err = check_free_space_with(1000, || Ok(999)).unwrap_err();
        assert!(matches!(
            err,
            ResourceError::InsufficientSpace {
                required: 1000,
                available: 999
            }
        ));
        assert!(check_free_space_with(1000, || Ok(1000)).is_ok());
        assert!(
            check_free_space_with(1000, || Err(io::Error::other("unsupported"))).is_ok(),
            "failure to query free space should not block"
        );
    }
}
