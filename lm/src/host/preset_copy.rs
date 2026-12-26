//! 檻役が、表のモデルを束から自分のコンテナの決まった場所へ写して照らす（ADR 0089 §7.2・§7.3。判断は Rust）。
//!
//! 子を起こす前に、`Preset` の起動の要求ごとに [`prepare`] を呼ぶ:
//! 1. 写しの場所は子と同じ関数（[`super::container::preset_copy_dir`]）で決める。
//! 2. 写しがあれば、表の子が読むファイル（[`RERANKER_MODEL_FILES`]）の大きさと sha256 を照らす（読むだけ。inode を
//!    変えない。コンパイルの結果の鍵はパスと inode なので、合えばそのまま使う）。
//! 3. 無い・合わない・余分な物がある（ディレクトリの中身が表の並びと違う）なら、写しを消し、一時の名前
//!    （`ikari-models/.<ID>.tmp-<pid>-<通し番号>`）に束から写して照らし（束の取り違えの検知）、全部合ったら `rename` で最終の名前にする
//!    （途中で落ちても半端な写しを最終のパスに置かない）。写し直したら、コンパイルの結果（[`COMPILE_CACHE_DIR`]）を消す
//!    （古い inode の結果は二度と当たらない）。
//! 4. `ikari-models/` の下の、今の ID でない物（前のモデルの写し、残った一時の名前）を消す。消したらコンパイルの結果も消す。
//! 5. どれかで失敗したら `Err`（檻役は子を起こさず `model-unavailable` を返す）。
//!
//! 6. コンパイルの結果の置き場の下の、今の macOS のビルド番号（`sysctl kern.osversion`）でないフォルダを消す（§7.3 の 2。
//!    OS を更新したあとの古い結果）。名前がビルド番号の形（[`looks_like_os_build`]）に合わない物は触らない（形は Apple の
//!    内部で、変わりうる。S5 で OS の更新のあとの形を確かめる）。消せなくても子は起こす（片づけなので）。
//!
//! 誤りの文は固定の語（パスを含めない。NFR-19）。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use ikari_resource::models::RERANKER_MODEL_FILES;
use ikari_resource::sha256::sha256_file;
use ikari_resource::{ModelFormat, ModelSpec};

use crate::host::container::{PRESET_COPY_PARENT, preset_copy_dir};

/// Core ML のコンパイルの結果の置き場（`<Data>/Library/Caches/<檻役の ID>/` の下。ADR 0089 §7.3。S1 で確かめた名前）
pub const COMPILE_CACHE_DIR: &str = "com.apple.e5rt.e5bundlecache";

/// [`prepare`] を、プロセスの中で 1 つずつにする
static PREPARE_LOCK: Mutex<()> = Mutex::new(());
/// 一時の名前の通し番号（同じ檻役の中で、前の呼び出しの一時の名前と重ねない）
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 写しの用意の結果（試験とログの数だけ）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prepared {
    /// 束から写し直した
    pub copied: bool,
    /// コンパイルの結果を消した
    pub cache_cleared: bool,
}

/// 写しを用意できなかった理由（固定の語）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyError {
    /// 表の行が reranker でない、または子が読むファイルが表に無い
    BadSpec,
    /// 束の元が表と合わない（大きさか sha256）、または無い
    SourceMismatch,
    /// 書けない、ディスクが足りない、消せない
    Io,
}

impl CopyError {
    pub fn word(self) -> &'static str {
        match self {
            CopyError::BadSpec => "bad spec",
            CopyError::SourceMismatch => "source mismatch",
            CopyError::Io => "io",
        }
    }
}

/// 子が読むファイルの表の値（パスの昇順）
fn model_files(spec: &ModelSpec) -> Result<Vec<&'static ikari_resource::ModelFile>, CopyError> {
    if spec.format != ModelFormat::CoreMlReranker {
        return Err(CopyError::BadSpec);
    }
    RERANKER_MODEL_FILES
        .iter()
        .map(|p| {
            spec.files
                .iter()
                .find(|f| f.path == *p)
                .ok_or(CopyError::BadSpec)
        })
        .collect()
}

/// `dir` の下のふつうのファイルの相対パス（`/` 区切り、昇順）。シンボリックリンクと、ふつうでない物があれば None
fn listing(dir: &Path) -> io::Result<Option<Vec<String>>> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) -> io::Result<bool> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let path = entry.path();
            if kind.is_dir() {
                if !walk(root, &path, out)? {
                    return Ok(false);
                }
            } else if kind.is_file() {
                let Ok(rel) = path.strip_prefix(root) else {
                    return Ok(false);
                };
                let Some(rel) = rel.to_str() else {
                    return Ok(false);
                };
                out.push(rel.replace(std::path::MAIN_SEPARATOR, "/"));
            } else {
                return Ok(false);
            }
        }
        Ok(true)
    }
    let mut out = Vec::new();
    if !walk(dir, dir, &mut out)? {
        return Ok(None);
    }
    out.sort();
    Ok(Some(out))
}

/// 写しが表のとおりか（中身の並びが同じで、どのファイルも大きさと sha256 が合う）。読むだけ
fn copy_matches(dir: &Path, files: &[&ikari_resource::ModelFile]) -> bool {
    let want: Vec<&str> = files.iter().map(|f| f.path).collect();
    match listing(dir) {
        Ok(Some(got)) if got == want => {}
        _ => return false,
    }
    files.iter().all(|f| file_matches(&dir.join(f.path), f))
}

fn file_matches(path: &Path, f: &ikari_resource::ModelFile) -> bool {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => m,
        _ => return false,
    };
    meta.len() == f.size && sha256_file(path).is_ok_and(|h| h == f.sha256)
}

/// `path` がリンクかディレクトリでない物なら、それ自体を消す（リンクの先はたどらない。無いのはよい）
fn drop_unless_real_dir(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => Ok(()),
        Ok(_) => fs::remove_file(path),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// `path` を本物のディレクトリにする（リンクやふつうのファイルは、それ自体を消してから作る。親は本物のディレクトリ）
fn ensure_real_dir(path: &Path) -> io::Result<()> {
    drop_unless_real_dir(path)?;
    match fs::create_dir(path) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        other => other,
    }
}

fn remove_any(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// コンパイルの結果の置き場（`<data>/Library/Caches/<檻役の ID>/com.apple.e5rt.e5bundlecache`）。檻役の ID は
/// コンテナの名前（`…/Containers/<ID>/Data`）から取る
pub fn compile_cache_dir(data: &Path) -> Option<PathBuf> {
    let id = data.parent()?.file_name()?;
    Some(
        data.join("Library")
            .join("Caches")
            .join(id)
            .join(COMPILE_CACHE_DIR),
    )
}

/// 束（`bundle_models` = 檻役の束の `Resources/models`）から、コンテナ（`data`）の写しを用意する（モジュールの説明）
pub fn prepare(bundle_models: &Path, data: &Path, spec: &ModelSpec) -> Result<Prepared, CopyError> {
    let _serial = PREPARE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let files = model_files(spec)?;
    let dst = preset_copy_dir(data, spec);
    let parent = dst.parent().ok_or(CopyError::Io)?.to_path_buf();
    // 置き場の途中と写しの場所は、本物のディレクトリだけを扱う。リンクやふつうのファイルは、それ自体を消して作り直す
    // （リンクの先はたどらない。消せないときだけ誤り）
    let mut dir = data.to_path_buf();
    for name in PRESET_COPY_PARENT {
        dir.push(name);
        ensure_real_dir(&dir).map_err(|_| CopyError::Io)?;
    }
    drop_unless_real_dir(&dst).map_err(|_| CopyError::Io)?;
    if let Some(cache) = compile_cache_dir(data) {
        if let Some(owner) = cache.parent() {
            drop_unless_real_dir(owner).map_err(|_| CopyError::Io)?;
        }
        drop_unless_real_dir(&cache).map_err(|_| CopyError::Io)?;
    }
    let mut prepared = Prepared {
        copied: false,
        cache_cleared: false,
    };
    let matches = copy_matches(&dst, &files);
    let others = other_entries(&parent, spec.id).map_err(|_| CopyError::Io)?;
    // コンパイルの結果は、写しを書き直す・ほかの物を消す前に消す（消せなければ、写しに手を付けずに失敗する。
    // 先に写しを替えると、次の呼び出しでは写しが合って、古い結果を消す機会がなくなる）
    if !matches || !others.is_empty() {
        if let Some(cache) = compile_cache_dir(data) {
            remove_any(&cache).map_err(|_| CopyError::Io)?;
        }
        prepared.cache_cleared = true;
    }
    for other in &others {
        remove_any(other).map_err(|_| CopyError::Io)?;
    }
    if !matches {
        remove_any(&dst).map_err(|_| CopyError::Io)?;
        fs::create_dir_all(&parent).map_err(|_| CopyError::Io)?;
        let tmp = parent.join(format!(
            ".{}.tmp-{}-{}",
            spec.id,
            std::process::id(),
            TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        remove_any(&tmp).map_err(|_| CopyError::Io)?;
        let src = bundle_models.join(spec.id);
        let result = copy_into(&src, &tmp, &files)
            .and_then(|()| fs::rename(&tmp, &dst).map_err(|_| CopyError::Io));
        if result.is_err() {
            let _ = remove_any(&tmp);
        }
        result?;
        prepared.copied = true;
    }
    if let (Some(cache), Some(build)) = (compile_cache_dir(data), current_os_build()) {
        let _ = prune_old_os_builds(&cache, &build);
    }
    Ok(prepared)
}

/// macOS のビルド番号の形か（例 `25C56`、`27D5038e`: 数字 2 桁、英大文字 1 つ、数字 1〜5 桁、英小文字 0〜1 つ）
pub fn looks_like_os_build(name: &str) -> bool {
    let b = name.as_bytes();
    if b.len() < 4 || !b[0].is_ascii_digit() || !b[1].is_ascii_digit() || !b[2].is_ascii_uppercase()
    {
        return false;
    }
    let rest = &b[3..];
    let digits = rest.iter().take_while(|c| c.is_ascii_digit()).count();
    let tail = &rest[digits..];
    (1..=5).contains(&digits)
        && (tail.is_empty() || (tail.len() == 1 && tail[0].is_ascii_lowercase()))
}

/// `cache` の下の、ビルド番号の形で `current` でないフォルダを消す。消した数を返す
pub fn prune_old_os_builds(cache: &Path, current: &str) -> io::Result<usize> {
    let entries = match fs::read_dir(cache) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    let mut removed = 0;
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name == current || !looks_like_os_build(name) || !entry.file_type()?.is_dir() {
            continue;
        }
        fs::remove_dir_all(entry.path())?;
        removed += 1;
    }
    Ok(removed)
}

/// 今の macOS のビルド番号（`kern.osversion`）。取れない・形が違うときは None（消さない）
fn current_os_build() -> Option<String> {
    #[cfg(target_vendor = "apple")]
    {
        let mut buf = [0u8; 64];
        let mut len = buf.len();
        // SAFETY: 名前は NUL 終端の定数、buf と len は有効で、len は buf の大きさ
        let rc = unsafe {
            libc::sysctlbyname(
                c"kern.osversion".as_ptr(),
                buf.as_mut_ptr().cast(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        if rc != 0 {
            return None;
        }
        let text = std::str::from_utf8(buf.get(..len)?)
            .ok()?
            .trim_end_matches('\0');
        looks_like_os_build(text).then(|| text.to_owned())
    }
    #[cfg(not(target_vendor = "apple"))]
    None
}

/// 束の元を一時の場所に写し、写した物を照らす（束の取り違えも、書き損じもここで見つかる）
fn copy_into(
    src: &Path,
    tmp: &Path,
    files: &[&ikari_resource::ModelFile],
) -> Result<(), CopyError> {
    for f in files {
        let from = src.join(f.path);
        let to = tmp.join(f.path);
        match fs::metadata(&from) {
            Ok(m) if m.is_file() && m.len() == f.size => {}
            _ => return Err(CopyError::SourceMismatch),
        }
        if let Some(dir) = to.parent() {
            fs::create_dir_all(dir).map_err(|_| CopyError::Io)?;
        }
        fs::copy(&from, &to).map_err(|_| CopyError::Io)?;
        if !file_matches(&to, f) {
            return Err(CopyError::SourceMismatch);
        }
    }
    Ok(())
}

/// `ikari-models/` の下の、`keep` でない物（前のモデルの写し、残った一時の名前）。`ikari-models/` が無ければ空
fn other_entries(parent: &Path, keep: &str) -> io::Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry.file_name() != keep {
            out.push(entry.path());
        }
    }
    Ok(out)
}

// 写しの置き場の親の名前が、この関数たちの前提（`<Data>/Library/Caches/ikari-models`）と同じか
const _: () = assert!(PRESET_COPY_PARENT.len() == 3);

#[cfg(test)]
mod tests {
    use super::*;
    use ikari_resource::{ModelFile, ModelProfileKind, ModelSpec};

    /// 偽の表の行（子が読む 7 ファイル）と、それに合う束を作る
    fn fixture(root: &Path) -> (&'static ModelSpec, PathBuf, PathBuf) {
        let bundle = root.join("bundle/Resources/models");
        let id = "ikari-reranker-test";
        let mut files = Vec::new();
        for (i, p) in RERANKER_MODEL_FILES.iter().enumerate() {
            let path = bundle.join(id).join(p);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let body = format!("file {i}").repeat(i + 1);
            fs::write(&path, &body).unwrap();
            files.push(ModelFile {
                path: p,
                sha256: Box::leak(sha256_file(&path).unwrap().into_boxed_str()),
                size: body.len() as u64,
            });
        }
        let base =
            ikari_resource::model_by_id(ikari_resource::models::RERANKER_130M_R1_ID).unwrap();
        let ModelProfileKind::Reranker(profile) = base.profile else {
            unreachable!()
        };
        let spec = Box::leak(Box::new(ModelSpec {
            id,
            display_name: "test",
            format: ModelFormat::CoreMlReranker,
            files: Box::leak(files.into_boxed_slice()),
            source: None,
            profile: ModelProfileKind::Reranker(profile),
            core_ai: &[],
        }));
        let data = root.join("Containers/io.example.cage/Data");
        fs::create_dir_all(&data).unwrap();
        (spec, bundle, data)
    }

    fn cache(data: &Path) -> PathBuf {
        compile_cache_dir(data).unwrap()
    }

    #[cfg(unix)]
    fn inode(p: &Path) -> u64 {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(p).unwrap().ino()
    }

    #[test]
    fn the_first_launch_copies_and_later_launches_keep_the_inodes() {
        let tmp = tempfile::tempdir().unwrap();
        let (spec, bundle, data) = fixture(tmp.path());
        fs::create_dir_all(cache(&data)).unwrap();
        let got = prepare(&bundle, &data, spec).unwrap();
        assert_eq!(
            got,
            Prepared {
                copied: true,
                cache_cleared: true
            }
        );
        assert!(!cache(&data).exists(), "写し直したらコンパイルの結果を消す");
        let dst = preset_copy_dir(&data, spec);
        assert_eq!(
            listing(&dst).unwrap().unwrap(),
            RERANKER_MODEL_FILES.to_vec()
        );
        #[cfg(unix)]
        let before = inode(&dst.join(RERANKER_MODEL_FILES[3]));
        // 2 回目: 照らすだけ。写さず、コンパイルの結果も消さない
        fs::create_dir_all(cache(&data)).unwrap();
        let got = prepare(&bundle, &data, spec).unwrap();
        assert_eq!(
            got,
            Prepared {
                copied: false,
                cache_cleared: false
            }
        );
        assert!(cache(&data).exists());
        #[cfg(unix)]
        assert_eq!(inode(&dst.join(RERANKER_MODEL_FILES[3])), before);
    }

    #[test]
    fn a_broken_or_padded_copy_is_replaced_from_the_bundle() {
        let tmp = tempfile::tempdir().unwrap();
        let (spec, bundle, data) = fixture(tmp.path());
        prepare(&bundle, &data, spec).unwrap();
        let dst = preset_copy_dir(&data, spec);
        // 中身を書き換える（大きさは同じ）
        let f = dst.join(RERANKER_MODEL_FILES[0]);
        let len = fs::metadata(&f).unwrap().len() as usize;
        fs::write(&f, "x".repeat(len)).unwrap();
        assert!(prepare(&bundle, &data, spec).unwrap().copied);
        // 余分なファイル
        fs::write(dst.join("extra"), "x").unwrap();
        assert!(prepare(&bundle, &data, spec).unwrap().copied);
        assert!(!dst.join("extra").exists());
        // 1 つ消す
        fs::remove_file(dst.join(RERANKER_MODEL_FILES[6])).unwrap();
        assert!(prepare(&bundle, &data, spec).unwrap().copied);
        assert!(copy_matches(&dst, &model_files(spec).unwrap()));
    }

    #[test]
    fn other_entries_are_removed_and_the_cache_is_cleared() {
        let tmp = tempfile::tempdir().unwrap();
        let (spec, bundle, data) = fixture(tmp.path());
        prepare(&bundle, &data, spec).unwrap();
        let parent = preset_copy_dir(&data, spec).parent().unwrap().to_path_buf();
        fs::create_dir_all(parent.join("ikari-reranker-old/compiled")).unwrap();
        fs::create_dir_all(parent.join(".ikari-reranker-test.tmp-1")).unwrap();
        fs::create_dir_all(cache(&data)).unwrap();
        let got = prepare(&bundle, &data, spec).unwrap();
        assert!(!got.copied);
        assert!(got.cache_cleared);
        assert_eq!(fs::read_dir(&parent).unwrap().count(), 1);
        assert!(!cache(&data).exists());
    }

    #[test]
    fn a_bundle_that_differs_from_the_table_leaves_no_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let (spec, bundle, data) = fixture(tmp.path());
        let src = bundle.join(spec.id).join(RERANKER_MODEL_FILES[2]);
        let len = fs::metadata(&src).unwrap().len() as usize;
        fs::write(&src, "y".repeat(len)).unwrap();
        assert_eq!(
            prepare(&bundle, &data, spec),
            Err(CopyError::SourceMismatch)
        );
        let parent = preset_copy_dir(&data, spec).parent().unwrap().to_path_buf();
        assert_eq!(
            fs::read_dir(&parent).unwrap().count(),
            0,
            "半端な写しを残さない"
        );
        // 束に無い
        fs::remove_file(&src).unwrap();
        assert_eq!(
            prepare(&bundle, &data, spec),
            Err(CopyError::SourceMismatch)
        );
    }

    /// 同時に呼んでも、片方が他方の一時の名前や写しを消さない（1 つずつ行う）
    #[test]
    fn concurrent_prepares_do_not_break_each_other() {
        const CALLERS: usize = 4;
        let tmp = tempfile::tempdir().unwrap();
        let (spec, bundle, data) = fixture(tmp.path());
        let results: Vec<_> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..CALLERS)
                .map(|_| s.spawn(|| prepare(&bundle, &data, spec)))
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert!(results.iter().all(Result::is_ok), "{results:?}");
        // 写したのは最初の 1 回だけ
        assert_eq!(results.iter().filter(|r| r.unwrap().copied).count(), 1);
        let dst = preset_copy_dir(&data, spec);
        assert!(copy_matches(&dst, &model_files(spec).unwrap()));
        assert_eq!(fs::read_dir(dst.parent().unwrap()).unwrap().count(), 1);
    }

    /// コンパイルの結果を消せないときは、写しに手を付けずに失敗し、次の呼び出しでもう一度消しにいく（unix）
    #[cfg(unix)]
    #[test]
    fn the_compile_cache_is_cleared_before_the_copy_is_replaced() {
        use std::os::unix::fs::PermissionsExt;
        // SAFETY: 引数なしの呼び出し
        if unsafe { libc::geteuid() } == 0 {
            // root は書けない印を越えて消せるので、この形を作れない
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let (spec, bundle, data) = fixture(tmp.path());
        // 消せないコンパイルの結果（親を書けなくする）
        let cache = cache(&data);
        fs::create_dir_all(cache.join("25C56")).unwrap();
        let locked = cache.parent().unwrap().to_path_buf();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
        let first = prepare(&bundle, &data, spec);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(first, Err(CopyError::Io));
        assert!(
            !preset_copy_dir(&data, spec).exists(),
            "写しは置かない（次でもう一度消す）"
        );
        let got = prepare(&bundle, &data, spec).unwrap();
        assert!(got.copied && got.cache_cleared);
        assert!(!cache.exists());
    }

    /// 置き場の途中や写しの場所がリンク・ふつうのファイルなら、それ自体を消して作り直し、写しを用意する
    /// （リンクの先には手を付けない）
    #[cfg(unix)]
    #[test]
    fn links_and_files_in_place_of_the_folders_are_replaced_without_following() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let (spec, bundle, data) = fixture(tmp.path());
        let elsewhere = tmp.path().join("elsewhere");
        fs::create_dir_all(elsewhere.join("25C56")).unwrap();
        fs::write(elsewhere.join("keep"), "x").unwrap();
        let untouched = |what: &str| {
            assert!(elsewhere.join("keep").exists(), "{what}");
            assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 2, "{what}");
        };
        let dst = preset_copy_dir(&data, spec);
        let parent = dst.parent().unwrap().to_path_buf();
        let caches = parent.parent().unwrap().to_path_buf();
        let owner = cache(&data).parent().unwrap().to_path_buf();
        let ok = |what: &str| {
            assert!(prepare(&bundle, &data, spec).is_ok(), "{what}");
            assert!(copy_matches(&dst, &model_files(spec).unwrap()), "{what}");
            untouched(what);
        };
        // `Library/Caches` がリンク
        fs::create_dir_all(caches.parent().unwrap()).unwrap();
        symlink(&elsewhere, &caches).unwrap();
        ok("caches");
        // `ikari-models/` がリンク
        fs::remove_dir_all(&parent).unwrap();
        symlink(&elsewhere, &parent).unwrap();
        ok("ikari-models");
        // 写しの場所がリンク、次にふつうのファイル
        fs::remove_dir_all(&dst).unwrap();
        symlink(&elsewhere, &dst).unwrap();
        ok("copy link");
        fs::remove_dir_all(&dst).unwrap();
        fs::write(&dst, "x").unwrap();
        ok("copy file");
        // コンパイルの結果の持ち主（`Caches/<檻役の ID>`）がリンク
        symlink(&elsewhere, &owner).unwrap();
        ok("cache owner");
        assert!(!fs::symlink_metadata(&owner).is_ok_and(|m| m.file_type().is_symlink()));
    }

    #[test]
    fn a_gguf_row_is_not_a_preset_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let zenz = ikari_resource::model_by_id(ikari_resource::ZENZ_SMALL_ID).unwrap();
        assert_eq!(
            prepare(tmp.path(), tmp.path(), zenz),
            Err(CopyError::BadSpec)
        );
    }

    #[test]
    fn the_compile_cache_is_under_the_cage_id() {
        assert_eq!(
            compile_cache_dir(Path::new("/h/Library/Containers/io.example.cage/Data")).unwrap(),
            Path::new("/h/Library/Containers/io.example.cage/Data/Library/Caches/io.example.cage")
                .join(COMPILE_CACHE_DIR)
        );
    }

    #[test]
    fn os_build_names_are_told_apart() {
        for ok in ["25C56", "24G84", "27D5038e", "25A354"] {
            assert!(looks_like_os_build(ok), "{ok}");
        }
        for ng in [
            "",
            "25",
            "25C",
            "c25C56",
            "25c56",
            "25C123456",
            "25C56ab",
            "25C56E",
            "tmp",
        ] {
            assert!(!looks_like_os_build(ng), "{ng}");
        }
    }

    #[test]
    fn only_old_os_build_folders_are_pruned() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join(COMPILE_CACHE_DIR);
        for name in ["25C56", "27D5038e", "unknown-shape"] {
            fs::create_dir_all(cache.join(name).join("x")).unwrap();
        }
        fs::write(cache.join("24G84"), b"a file, not a folder").unwrap();
        assert_eq!(prune_old_os_builds(&cache, "27D5038e").unwrap(), 1);
        assert!(!cache.join("25C56").exists());
        assert!(cache.join("27D5038e").exists());
        assert!(cache.join("unknown-shape").exists());
        assert!(cache.join("24G84").exists());
        assert_eq!(
            prune_old_os_builds(&dir.path().join("none"), "27D5038e").unwrap(),
            0
        );
    }

    #[cfg(target_vendor = "apple")]
    #[test]
    fn the_current_os_build_is_read() {
        assert!(current_os_build().is_some());
    }
}
