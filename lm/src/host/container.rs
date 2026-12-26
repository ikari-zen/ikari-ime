//! 檻役（`ikari-lm-cage`）のコンテナの場所と、表のモデルの写しの置き場（ADR 0089 §7.2、§8.5）。
//!
//! **契約（ADR 0089 §17 の 0）**: 檻役（写して照らす）と子（`CFFIXED_USER_HOME` を置き、写しを読む）が**同じ関数**で
//! 場所を決める（2 か所で組み立てて食い違わないように）。どちらも外から値を受けない（OS から求める）。
//!
//! - コンテナの `Data`: `confstr(_CS_DARWIN_USER_TEMP_DIR)` が `…/Library/Containers/<ID>/Data/tmp/` の形のときの `…/Data`
//! - 写しの置き場: `<Data>/Library/Caches/ikari-models/<モデルの ID>/`
//!
//! パスはログに書かない（ホームのパスを含む。NFR-19）。

use std::io;
use std::path::{Component, Path, PathBuf};

use ikari_resource::{CoreAiPackage, ModelSpec};

/// `Data` の下の、写しの置き場の親（`Library/Caches` に置く理由は ADR 0089 §7.2）
pub const PRESET_COPY_PARENT: [&str; 3] = ["Library", "Caches", "ikari-models"];

/// 一時の場所の形 `…/Library/Containers/<ID>/Data/tmp` から `…/Data` を返す（形が違えば None）。純粋な関数（試験する部分）
pub fn data_dir_from_temp_dir(temp: &Path) -> Option<PathBuf> {
    let parts: Vec<Component<'_>> = temp.components().collect();
    let n = parts.len();
    if n < 6 || !temp.is_absolute() {
        return None;
    }
    let name = |i: usize| match parts[i] {
        Component::Normal(s) => s.to_str(),
        _ => None,
    };
    let shape = name(n - 1) == Some("tmp")
        && name(n - 2) == Some("Data")
        && name(n - 3).is_some_and(|id| !id.is_empty())
        && name(n - 4) == Some("Containers")
        && name(n - 5) == Some("Library");
    shape
        .then(|| temp.parent().map(Path::to_path_buf))
        .flatten()
}

/// このプロセスのコンテナの `Data`。
///
/// - `Ok(Some(data))`: 檻の中（App Sandbox のコンテナ）
/// - `Ok(None)`: Sandbox の外（開発で直接起こした、ほかの OS）。子は束の中を直接読む（[`super::cage::preset_child_args`]）
/// - `Err`: 檻の中なのに場所を求められない（`confstr` の失敗、形が違う）。束に落とさず、子は
///   `Failed { kind: Load }` を返す（写しの場所が分からないまま束を読むと、ADR 0089 §7.2 の写しの意味がなくなる）。
///   檻役も同じ関数で写しの場所を求めるので、檻役の側で `Err` なら子を起こさず `model-unavailable` を返す
///
/// 檻の中かは `sandbox_check(自分, NULL, 0)` で見分ける（1 なら Sandbox の中）。場所は
/// `confstr(_CS_DARWIN_USER_TEMP_DIR)` を [`data_dir_from_temp_dir`] に渡して求める。macOS だけ（ほかの OS は常に `Ok(None)`）
pub fn container_data_dir() -> io::Result<Option<PathBuf>> {
    #[cfg(target_os = "macos")]
    {
        if !apple::sandboxed() {
            return Ok(None);
        }
        let temp = apple::user_temp_dir()?;
        data_dir_from_temp_dir(&temp).map(Some).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "the sandbox temp dir is not in the container shape",
            )
        })
    }
    #[cfg(not(target_os = "macos"))]
    Ok(None)
}

/// 子の起動の直後に、Core ML のコンパイルの結果の置き場が檻役のコンテナの `Data` の下になるように
/// `CFFIXED_USER_HOME` を置く（ADR 0089 §8.5。Sandbox の例外は足さない）。
///
/// **ほかのスレッドを作る前、Core ML と CF の関数を一度も呼ぶ前に呼ぶ**（`setenv` はスレッドに対して安全でなく、CF は
/// ホームを最初の呼び出しで決める）。Sandbox の外（`Ok(None)`）では何もしない。檻の中なのに場所を求められなければ `Err`
/// （呼ぶ側は読み込みの失敗にする）。置いた値はログに書かない（ホームのパスを含む。NFR-19）
///
/// # Safety
/// このプロセスにほかのスレッドがまだ無いこと
pub unsafe fn pin_cf_home() -> io::Result<Option<PathBuf>> {
    let data = container_data_dir()?;
    if let Some(dir) = &data {
        // SAFETY: 呼ぶ側の約束（スレッドはまだ無い）
        unsafe { std::env::set_var(CF_HOME_ENV, dir) };
    }
    Ok(data)
}

/// CF がホームの代わりに使う環境変数
const CF_HOME_ENV: &str = "CFFIXED_USER_HOME";

#[cfg(target_os = "macos")]
mod apple {
    use std::ffi::{OsStr, c_char, c_int};
    use std::io;
    use std::os::unix::ffi::OsStrExt;
    use std::path::PathBuf;

    unsafe extern "C" {
        /// `sandbox.h`（libsystem_sandbox）。`operation` が NULL なら「Sandbox の中か」を返す
        fn sandbox_check(pid: libc::pid_t, operation: *const c_char, kind: c_int) -> c_int;
    }

    /// `confstr` の結果の上限（バイト）。パスは十分に入る
    const CONFSTR_BUF: usize = 1024;

    pub(super) fn sandboxed() -> bool {
        // SAFETY: 自分の pid を見るだけ。operation は NULL
        unsafe { sandbox_check(libc::getpid(), std::ptr::null(), 0) == 1 }
    }

    pub(super) fn user_temp_dir() -> io::Result<PathBuf> {
        let mut buf = vec![0u8; CONFSTR_BUF];
        // SAFETY: 長さを渡した領域に書くだけ
        let n = unsafe {
            libc::confstr(
                libc::_CS_DARWIN_USER_TEMP_DIR,
                buf.as_mut_ptr().cast(),
                buf.len(),
            )
        };
        if n == 0 || n > buf.len() {
            return Err(io::Error::other("confstr user temp dir"));
        }
        // n は終わりの NUL を含む
        buf.truncate(n - 1);
        Ok(PathBuf::from(OsStr::from_bytes(&buf)))
    }
}

/// 表のモデルの写しの置き場（`<data>/Library/Caches/ikari-models/<ID>/`）。`data` は [`container_data_dir`] の `Ok(Some(_))` の値
pub fn preset_copy_dir(data: &Path, spec: &ModelSpec) -> PathBuf {
    let mut dir = data.to_path_buf();
    dir.extend(PRESET_COPY_PARENT);
    dir.push(spec.id);
    dir
}

/// 取得した Core AI の組の置き場のディレクトリの名前の前置き（後ろに機種の語が付く。ADR 0091 §5）
pub const CORE_AI_DIR_PREFIX: &str = "core-ai-";

/// 取得した Core AI の組の置き場（`<data>/Library/Caches/ikari-models/<ID>/core-ai-<機種>/`。ADR 0091 §5、§10.2）。
/// 檻役（置く・照らす）と子（読む）が同じ関数で決める。`data` は [`container_data_dir`] の `Ok(Some(_))` の値
pub fn core_ai_dir(data: &Path, spec: &ModelSpec, package: &CoreAiPackage) -> PathBuf {
    preset_copy_dir(data, spec).join(format!("{CORE_AI_DIR_PREFIX}{}", package.arch))
}

#[cfg(test)]
mod tests {
    use super::*;

    // 一時の場所は macOS の `confstr` で得る形（`/` 区切り）。Windows ではパス区切りが違う
    #[cfg(unix)]
    #[test]
    fn the_data_dir_is_found_only_in_the_container_shape() {
        let ok = Path::new("/h/Library/Containers/io.example.cage/Data/tmp");
        assert_eq!(
            data_dir_from_temp_dir(ok),
            Some(PathBuf::from("/h/Library/Containers/io.example.cage/Data"))
        );
        // 末尾の区切りがあっても同じ
        assert!(data_dir_from_temp_dir(Path::new("/h/Library/Containers/x/Data/tmp/")).is_some());
        for bad in [
            "/var/folders/ab/cd/T",
            "/h/Library/Containers/x/Data",
            "/h/Library/Group Containers/x/Data/tmp",
            "Library/Containers/x/Data/tmp",
            "/h/Library/Containers/x/Other/tmp",
        ] {
            assert_eq!(data_dir_from_temp_dir(Path::new(bad)), None, "{bad}");
        }
    }

    #[test]
    fn the_copy_dir_is_under_library_caches() {
        let spec = &ikari_resource::MODELS[0];
        let dir = preset_copy_dir(Path::new("/c/Data"), spec);
        assert_eq!(
            dir,
            Path::new("/c/Data/Library/Caches/ikari-models").join(spec.id)
        );
    }

    #[test]
    fn the_core_ai_dir_is_named_by_the_arch_under_the_model() {
        let spec = &ikari_resource::MODELS[0];
        let package = CoreAiPackage {
            arch: "h16g",
            source: ikari_resource::ModelSource::File { url: "", host: "" },
            manifest: ikari_resource::ManifestPin {
                sha256: "",
                size: 0,
            },
            table: ikari_resource::EmbeddingTable {
                path: "",
                rows: 0,
                dim: 0,
            },
        };
        let data = Path::new("/c/Data");
        assert_eq!(
            core_ai_dir(data, spec, &package),
            preset_copy_dir(data, spec).join("core-ai-h16g")
        );
    }
}
