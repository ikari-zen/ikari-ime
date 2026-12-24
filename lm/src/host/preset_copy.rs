//! 檻役が、表のモデルを束から自分のコンテナの決まった場所へ写して照らす（ADR 0089 §7.2・§7.3。判断は Rust）。
//!
//! 子を起こす前に、`Preset` の起動の要求ごとに [`prepare`] を呼ぶ:
//! 1. 写しの場所は子と同じ関数（[`super::container::preset_copy_dir`]）で決める。
//! 2. 写しがあれば、表の子が読むファイル（[`RERANKER_MODEL_FILES`]）の大きさと sha256 を照らす（読むだけ。inode を
//!    変えない。コンパイルの結果の鍵はパスと inode なので、合えばそのまま使う）。
//! 3. 無い・合わない・余分な物がある（ディレクトリの中身が表の並びと違う）なら、写しを消し、一時の名前
//!    （`ikari-models/.<ID>.tmp-<pid>`）に束から写して照らし（束の取り違えの検知）、全部合ったら `rename` で最終の名前にする
//!    （途中で落ちても半端な写しを最終のパスに置かない）。写し直したら、コンパイルの結果（[`COMPILE_CACHE_DIR`]）を消す
//!    （古い inode の結果は二度と当たらない）。
//! 4. `ikari-models/` の下の、今の ID でない物（前のモデルの写し、残った一時の名前）を消す。消したらコンパイルの結果も消す。
//! 5. どれかで失敗したら `Err`（檻役は子を起こさず `model-unavailable` を返す）。
//!
//! macOS のビルド番号が変わったときの古いコンパイルの結果の削除（§7.3 の 2）は、OS の更新のあとの形を S5 で確かめてから
//! 入れる（案のまま。ここでは持たない）。誤りの文は固定の語（パスを含めない。NFR-19）。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use ikari_resource::models::RERANKER_MODEL_FILES;
use ikari_resource::sha256::sha256_file;
use ikari_resource::{ModelFormat, ModelSpec};

use crate::host::container::{PRESET_COPY_PARENT, preset_copy_dir};

/// Core ML のコンパイルの結果の置き場（`<Data>/Library/Caches/<檻役の ID>/` の下。ADR 0089 §7.3。S1 で確かめた名前）
pub const COMPILE_CACHE_DIR: &str = "com.apple.e5rt.e5bundlecache";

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
    let files = model_files(spec)?;
    let dst = preset_copy_dir(data, spec);
    let parent = dst.parent().ok_or(CopyError::Io)?.to_path_buf();
    let mut prepared = Prepared {
        copied: false,
        cache_cleared: false,
    };
    if !copy_matches(&dst, &files) {
        remove_any(&dst).map_err(|_| CopyError::Io)?;
        fs::create_dir_all(&parent).map_err(|_| CopyError::Io)?;
        let tmp = parent.join(format!(".{}.tmp-{}", spec.id, std::process::id()));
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
    let removed_other = remove_others(&parent, spec.id).map_err(|_| CopyError::Io)?;
    if prepared.copied || removed_other {
        if let Some(cache) = compile_cache_dir(data) {
            remove_any(&cache).map_err(|_| CopyError::Io)?;
        }
        prepared.cache_cleared = true;
    }
    Ok(prepared)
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

/// `ikari-models/` の下の、`keep` でない物を消す。消した物があれば true
fn remove_others(parent: &Path, keep: &str) -> io::Result<bool> {
    let mut removed = false;
    for entry in fs::read_dir(parent)? {
        let entry = entry?;
        if entry.file_name() != keep {
            remove_any(&entry.path())?;
            removed = true;
        }
    }
    Ok(removed)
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
}
