//! 檻役が、取得した Core AI の tar を照らして置く・起動の前に照らす・消す（ADR 0091 §5.2・§6.1・§7。判断は Rust）。
//!
//! **呼び手を信じない。** 呼ぶのは檻役だけで、子が 1 つもいない間（[`crate::host::cage`] の門の中）。
//!
//! 置く（[`install`]）:
//! 1. 受けたファイルは、ふつうのファイルで大きさが表と同じときだけ、位置を自分で決めて読む（`mmap` しない。表の大きさを
//!    超えて読まない）。始めに tar 全体の sha256 を見るのは、早く断るためだけ（照らしたあとに差し替えられうる）。
//! 2. `ikari-models/` の下に新しく作った一時の場所へ展開する（[`ikari_resource::core_ai::unpack`]。最初の項目の manifest が
//!    表と一致してから解釈し、名前・大きさ・sha256 が manifest の行と同じ、ふつうのファイルだけを書く）。
//! 3. **展開した物を、起動の前と同じ規則（下）で照らし直し、合ったときだけ** `rename` で置く。その前に `coreai-cache` を消す。
//! 4. 失敗、時間切れでは一時の場所を消す。途中で落ちたときの残りは、次の用意が消す。
//!
//! 照らす（[`verify_dir`]。置く前と、`core-ai` で子を起こす前に毎回）: 置いた `manifest.json` を、リンクをたどらずに開き、
//! ふつうのファイルで大きさが表と同じときだけ 1 回読み、そのバイト列の sha256 が表と一致したら解釈し、並び（行の全パスと
//! `manifest.json`）が完全に同じで、全ファイルの大きさと sha256 が合うこと。コンテナのファイルから読む判断はこれだけ。

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Read};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::Path;
use std::time::Instant;

use ikari_resource::core_ai::{MANIFEST_NAME, parse_manifest, unpack};
use ikari_resource::models::RERANKER_MODEL_FILES;
use ikari_resource::sha256::sha256_reader;
use ikari_resource::ustar::UstarError;
use ikari_resource::{CoreAiPackage, ModelSource, ModelSpec};

use super::{
    CopyError, PREPARE_LOCK, Prepared, clear_core_ai_cache, drop_others, drop_unless_real_dir,
    ensure_parents, ensure_real_dir, file_matches, is_core_ai_name, listing, other_entries,
    prune_caches, remove_any, temp_dir,
};
use crate::host::container::{core_ai_dir, preset_copy_dir};

/// tar を読む大きさ
const READ_BUFFER_BYTES: usize = 1024 * 1024;

/// 受けたファイルを、表の大きさまで、位置を自分で決めて読む。締め切りを過ぎたら誤り
struct TarReader<'a> {
    file: &'a File,
    offset: u64,
    end: u64,
    deadline: Instant,
}

impl Read for TarReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if Instant::now() >= self.deadline {
            return Err(io::Error::from(io::ErrorKind::TimedOut));
        }
        let left = usize::try_from(self.end - self.offset).unwrap_or(usize::MAX);
        let want = buf.len().min(left);
        let n = self.file.read_at(&mut buf[..want], self.offset)?;
        self.offset += n as u64;
        Ok(n)
    }
}

/// 取得した tar を照らして置く（モジュールの説明）。`Err(SourceMismatch)` は表と合わない、`Err(Io)` は読めない・書けない・
/// 締め切り。どちらでも、前に置いた物は消さず、新しい物は置かない
pub fn install(
    data: &Path,
    spec: &ModelSpec,
    package: &CoreAiPackage,
    tar: &File,
    deadline: Instant,
) -> Result<Prepared, CopyError> {
    let _serial = PREPARE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ModelSource::Tar { sha256, size, .. } = package.source else {
        return Err(CopyError::BadSpec);
    };
    let meta = tar.metadata().map_err(|_| CopyError::Io)?;
    if !meta.is_file() || meta.len() != size {
        return Err(CopyError::SourceMismatch);
    }
    let reader = || TarReader {
        file: tar,
        offset: 0,
        end: size,
        deadline,
    };
    let got = sha256_reader(BufReader::with_capacity(READ_BUFFER_BYTES, reader()))
        .map_err(|_| CopyError::Io)?;
    if got != sha256 {
        return Err(CopyError::SourceMismatch);
    }
    let parent = ensure_parents(data)?;
    let mut prepared = Prepared::default();
    drop_others(data, &parent, spec, &mut prepared)?;
    let tmp = temp_dir(&parent, spec);
    let result = (|| {
        remove_any(&tmp).map_err(|_| CopyError::Io)?;
        fs::create_dir(&tmp).map_err(|_| CopyError::Io)?;
        let mut input = BufReader::with_capacity(READ_BUFFER_BYTES, reader());
        unpack(&mut input, spec, package, &tmp).map_err(|e| match e {
            UstarError::Rejected(_) => CopyError::SourceMismatch,
            UstarError::Io { .. } => CopyError::Io,
        })?;
        if !verify_dir(&tmp, spec, package) {
            return Err(CopyError::SourceMismatch);
        }
        if Instant::now() >= deadline {
            return Err(CopyError::Io);
        }
        let dst = preset_copy_dir(data, spec);
        ensure_real_dir(&dst).map_err(|_| CopyError::Io)?;
        prepared.core_ai_cache_kept |= !drop_packages(data, &dst, None)?;
        fs::rename(&tmp, core_ai_dir(data, spec, package)).map_err(|_| CopyError::Io)
    })();
    if result.is_err() {
        let _ = remove_any(&tmp);
    }
    result.map(|()| prepared)
}

/// `core-ai` で子を起こす前に、置いた組を照らす。合わない・無いなら、消して `Err`（束に元が無いので写し直せない）。
/// 前のモデルの物、`<ID>/` の下の余分な物、違う機種の組も消す
pub fn prepare(
    data: &Path,
    spec: &ModelSpec,
    package: &CoreAiPackage,
    prepared: &mut Prepared,
) -> Result<(), CopyError> {
    let _serial = PREPARE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let parent = ensure_parents(data)?;
    drop_others(data, &parent, spec, prepared)?;
    let dst = preset_copy_dir(data, spec);
    drop_unless_real_dir(&dst).map_err(|_| CopyError::Io)?;
    let dir = core_ai_dir(data, spec, package);
    drop_unless_real_dir(&dir).map_err(|_| CopyError::Io)?;
    let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    // Core ML の写しの最上位の名前と、この機種の組のほかは消す（写しの中身は `core-ml` の起動のときに照らす）
    let is_model_file = |entry: &str| {
        RERANKER_MODEL_FILES
            .iter()
            .any(|f| f.split('/').next() == Some(entry))
    };
    let extra: Vec<_> = other_entries(&dst, name)
        .map_err(|_| CopyError::Io)?
        .into_iter()
        .filter(|p| {
            !p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(is_model_file)
        })
        .collect();
    if extra
        .iter()
        .any(|p| p.file_name().is_some_and(is_core_ai_name))
    {
        prepared.core_ai_cache_kept |= !clear_core_ai_cache(data);
    }
    for path in &extra {
        remove_any(path).map_err(|_| CopyError::Io)?;
    }
    if !verify_dir(&dir, spec, package) {
        // 無かったときも `coreai-cache` を消す（組が無いなら、残すキャッシュも無い）
        prepared.core_ai_cache_kept |= !clear_core_ai_cache(data);
        remove_any(&dir).map_err(|_| CopyError::Io)?;
        return Err(CopyError::SourceMismatch);
    }
    prune_caches(data);
    Ok(())
}

/// 置いた組を（どの機種のものも）消し、`coreai-cache` も消す。無いのは成功
pub fn remove(data: &Path, spec: &ModelSpec) -> Result<Prepared, CopyError> {
    let _serial = PREPARE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    ensure_parents(data)?;
    let dst = preset_copy_dir(data, spec);
    drop_unless_real_dir(&dst).map_err(|_| CopyError::Io)?;
    Ok(Prepared {
        core_ai_cache_kept: !drop_packages(data, &dst, None)?,
        ..Prepared::default()
    })
}

/// `coreai-cache` だけを消す（前の子が異常に終わったと、エンジンが伝えたとき・前に消せなかったとき）。消せたら真
pub fn clear_cache(data: &Path) -> bool {
    let _serial = PREPARE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    ensure_parents(data).is_ok() && clear_core_ai_cache(data)
}

/// `<ID>/` の下の Core AI の組を、`keep` のほかは全部消す。先に `coreai-cache` を消し、消せたかを返す
fn drop_packages(data: &Path, dst: &Path, keep: Option<&str>) -> Result<bool, CopyError> {
    let cleared = clear_core_ai_cache(data);
    for path in other_entries(dst, keep.unwrap_or_default()).map_err(|_| CopyError::Io)? {
        if path.file_name().is_some_and(is_core_ai_name) {
            remove_any(&path).map_err(|_| CopyError::Io)?;
        }
    }
    Ok(cleared)
}

/// 置いた（置く前の）組が、表のとおりか（モジュールの説明）
fn verify_dir(dir: &Path, spec: &ModelSpec, package: &CoreAiPackage) -> bool {
    let Ok(bytes) = read_manifest(&dir.join(MANIFEST_NAME), package.manifest.size) else {
        return false;
    };
    if !sha256_reader(bytes.as_slice()).is_ok_and(|h| h == package.manifest.sha256) {
        return false;
    }
    let Ok(files) = parse_manifest(&bytes, spec, package) else {
        return false;
    };
    let mut want: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
    want.push(MANIFEST_NAME);
    want.sort_unstable();
    matches!(listing(dir, None), Ok(Some(got)) if got == want)
        && files
            .iter()
            .all(|f| file_matches(&dir.join(&f.path), f.size, &f.sha256))
}

/// manifest を、リンクをたどらずに開き、ふつうのファイルで大きさが `size` のときだけ、1 回メモリに読む
fn read_manifest(path: &Path, size: u64) -> io::Result<Vec<u8>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() != size {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let mut bytes = Vec::new();
    file.take(size).read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use ikari_resource::core_ai::{GOLDEN_FILE, TABLE_FILE};
    use ikari_resource::ustar::Writer;
    use ikari_resource::{EmbeddingTable, ManifestPin, core_ai_package};

    use super::super::{core_ai_cache_dir, prepare as prepare_core_ml, tests as copy_tests};
    use super::*;

    const MODEL_PATH: &str = "compiled/M.aimodelc/main.hash";

    fn sha(bytes: &[u8]) -> String {
        sha256_reader(bytes).unwrap()
    }

    /// 小さな tar と、それに合う組
    pub(crate) fn package_tar(id: &str, arch: &'static str) -> (CoreAiPackage, Vec<u8>) {
        let bodies: [(&str, &[u8]); 3] = [
            (MODEL_PATH, arch.as_bytes()),
            (TABLE_FILE, &[7; 12]),
            (GOLDEN_FILE, b"{}"),
        ];
        let mut rows = Vec::new();
        for (i, (path, body)) in bodies.iter().enumerate() {
            rows.push(format!(
                r#"{{"name":"files/{:04}","path":"{path}","size":{},"sha256":"{}"}}"#,
                i + 1,
                body.len(),
                sha(body)
            ));
        }
        let manifest = format!(
            r#"{{"format":"ikari-reranker-coreai-manifest/1","id":"{id}","arch":"{arch}","min_macos":"27.0","table":{{"rows":3,"cols":2,"dtype":"fp16-le"}},"files":[{}]}}"#,
            rows.join(",")
        );
        let mut w = Writer::new(Vec::new());
        w.append_bytes(MANIFEST_NAME, manifest.as_bytes()).unwrap();
        for (i, (_, body)) in bodies.iter().enumerate() {
            w.append_bytes(&format!("files/{:04}", i + 1), body)
                .unwrap();
        }
        let tar = w.finish().unwrap();
        let package = CoreAiPackage {
            arch,
            source: ModelSource::Tar {
                url: "https://github.com/example/x.tar",
                host: "github.com",
                sha256: sha(&tar).leak(),
                size: tar.len() as u64,
            },
            manifest: ManifestPin {
                sha256: sha(manifest.as_bytes()).leak(),
                size: manifest.len() as u64,
            },
            table: EmbeddingTable {
                path: TABLE_FILE,
                rows: 3,
                dim: 2,
            },
        };
        (package, tar)
    }

    /// 表の行（機種 2 つの組を持つ）、束、コンテナ、`h16g` の tar
    pub(crate) struct Fixture {
        pub(crate) spec: &'static ModelSpec,
        pub(crate) bundle: PathBuf,
        pub(crate) data: PathBuf,
        pub(crate) tar: PathBuf,
        other_tar: PathBuf,
    }

    impl Fixture {
        pub(crate) fn new(root: &Path) -> Fixture {
            let (base, bundle, data) = copy_tests::fixture(root);
            let (a, tar_a) = package_tar(base.id, "h16g");
            let (b, tar_b) = package_tar(base.id, "h17g");
            let spec = Box::leak(Box::new(ModelSpec {
                core_ai: vec![a, b].leak(),
                ..*base
            }));
            let (tar, other_tar) = (root.join("a.tar"), root.join("b.tar"));
            fs::write(&tar, tar_a).unwrap();
            fs::write(&other_tar, tar_b).unwrap();
            Fixture {
                spec,
                bundle,
                data,
                tar,
                other_tar,
            }
        }

        pub(crate) fn package(&self, arch: &str) -> &'static CoreAiPackage {
            core_ai_package(self.spec, arch).unwrap()
        }

        pub(crate) fn dir(&self) -> PathBuf {
            core_ai_dir(&self.data, self.spec, self.package("h16g"))
        }

        fn models(&self) -> PathBuf {
            preset_copy_dir(&self.data, self.spec)
                .parent()
                .unwrap()
                .to_path_buf()
        }

        fn install(&self) -> Result<Prepared, CopyError> {
            self.install_from(&self.tar)
        }

        fn install_from(&self, tar: &Path) -> Result<Prepared, CopyError> {
            install(
                &self.data,
                self.spec,
                self.package("h16g"),
                &File::open(tar).unwrap(),
                Instant::now() + Duration::from_secs(30),
            )
        }

        fn prepare(&self) -> Result<(), CopyError> {
            prepare(
                &self.data,
                self.spec,
                self.package("h16g"),
                &mut Prepared::default(),
            )
        }

        pub(crate) fn make_cache(&self) -> PathBuf {
            let cache = core_ai_cache_dir(&self.data);
            fs::create_dir_all(cache.join("x/y")).unwrap();
            cache
        }

        /// 一時の場所が残っていない（`ikari-models/` の下は `<ID>/` だけか、空）
        fn no_leftovers(&self) -> bool {
            other_entries(&self.models(), self.spec.id)
                .unwrap()
                .is_empty()
        }
    }

    #[test]
    fn a_good_tar_is_placed_and_verified_and_the_cache_is_cleared() {
        let tmp = tempfile::tempdir().unwrap();
        let f = Fixture::new(tmp.path());
        let cache = f.make_cache();
        assert_eq!(f.prepare(), Err(CopyError::SourceMismatch), "まだ無い");
        let _ = f.make_cache();
        assert_eq!(f.install(), Ok(Prepared::default()));
        assert!(!cache.exists());
        assert_eq!(
            listing(&f.dir(), None).unwrap().unwrap(),
            [MODEL_PATH, TABLE_FILE, GOLDEN_FILE, MANIFEST_NAME]
        );
        assert!(f.no_leftovers());
        // 起動の前の照合は読むだけで、温かいキャッシュを消さない
        let cache = f.make_cache();
        assert_eq!(f.prepare(), Ok(()));
        assert!(cache.exists());
        // 置き直せる。消せば、キャッシュも消える
        assert!(f.install().is_ok());
        let cache = f.make_cache();
        assert_eq!(remove(&f.data, f.spec), Ok(Prepared::default()));
        assert!(!f.dir().exists() && !cache.exists());
        assert!(remove(&f.data, f.spec).is_ok(), "無くても成功");
    }

    /// 表と違う tar（大きさ、中身、別の機種、ふつうのファイルでない）は、何も置かず、前に置いた物も消さない
    #[test]
    fn other_tars_are_rejected_and_nothing_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let f = Fixture::new(tmp.path());
        f.install().unwrap();
        let good = fs::read(&f.tar).unwrap();
        let bad = tmp.path().join("bad.tar");
        let mut longer = good.clone();
        longer.extend_from_slice(&[0; 512]);
        let mut changed = good.clone();
        let at = changed.len() - 2048;
        changed[at] ^= 1;
        for bytes in [longer, good[..good.len() - 512].to_vec(), changed] {
            fs::write(&bad, bytes).unwrap();
            assert_eq!(f.install_from(&bad), Err(CopyError::SourceMismatch));
        }
        assert_eq!(f.install_from(&f.other_tar), Err(CopyError::SourceMismatch));
        assert_eq!(f.install_from(tmp.path()), Err(CopyError::SourceMismatch));
        assert_eq!(f.prepare(), Ok(()));
        assert!(f.no_leftovers());
    }

    /// 早い照合（tar 全体の sha256）を通っても、展開の時点の中身が manifest と違えば置かない（照合のあとの差し替え）
    #[test]
    fn a_tar_swapped_after_the_early_check_is_not_placed() {
        let tmp = tempfile::tempdir().unwrap();
        let f = Fixture::new(tmp.path());
        let mut bytes = fs::read(&f.tar).unwrap();
        let at = bytes.windows(4).rposition(|w| w == b"h16g").unwrap();
        bytes[at] ^= 1;
        fs::write(&f.tar, &bytes).unwrap();
        let base = f.package("h16g");
        let ModelSource::Tar {
            url, host, size, ..
        } = base.source
        else {
            unreachable!()
        };
        let fooled = CoreAiPackage {
            source: ModelSource::Tar {
                url,
                host,
                sha256: sha(&bytes).leak(),
                size,
            },
            ..*base
        };
        let got = install(
            &f.data,
            f.spec,
            &fooled,
            &File::open(&f.tar).unwrap(),
            Instant::now() + Duration::from_secs(30),
        );
        assert_eq!(got, Err(CopyError::SourceMismatch));
        assert!(!f.dir().exists() && f.no_leftovers());
    }

    #[test]
    fn a_passed_deadline_places_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let f = Fixture::new(tmp.path());
        let tar = File::open(&f.tar).unwrap();
        let got = install(&f.data, f.spec, f.package("h16g"), &tar, Instant::now());
        assert_eq!(got, Err(CopyError::Io));
        assert!(!f.dir().exists());
    }

    /// 書けないとき（ディスクの不足も同じ道）は `Io` で、置きかけを残さない
    #[test]
    fn a_write_failure_leaves_nothing() {
        use std::os::unix::fs::PermissionsExt;
        // SAFETY: 引数なしの呼び出し
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let f = Fixture::new(tmp.path());
        fs::create_dir_all(f.models()).unwrap();
        fs::set_permissions(f.models(), fs::Permissions::from_mode(0o555)).unwrap();
        let got = f.install();
        fs::set_permissions(f.models(), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(got, Err(CopyError::Io));
        assert_eq!(fs::read_dir(f.models()).unwrap().count(), 0);
        assert!(f.install().is_ok());
    }

    /// 途中で落ちた残り（一時の場所）は、次の置く・起動の用意が消す
    #[test]
    fn leftovers_of_a_crash_are_removed_next_time() {
        let tmp = tempfile::tempdir().unwrap();
        let f = Fixture::new(tmp.path());
        let left = f.models().join(format!(".{}.tmp-1-1", f.spec.id));
        fs::create_dir_all(left.join("compiled")).unwrap();
        f.install().unwrap();
        assert!(f.no_leftovers());
        fs::create_dir_all(left.join("compiled")).unwrap();
        prepare_core_ml(&f.bundle, &f.data, f.spec).unwrap();
        assert!(f.no_leftovers());
    }

    /// 置いた物が表と 1 つでも違えば、起動の前に消して断る
    #[test]
    fn a_changed_package_is_removed_before_a_launch() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let f = Fixture::new(tmp.path());
        let outside = tmp.path().join("outside");
        fs::write(&outside, "keep").unwrap();
        type Edit<'a> = &'a dyn Fn(&Path);
        let edits: [(&str, Edit<'_>); 9] = [
            ("content", &|d| {
                fs::write(d.join(TABLE_FILE), [8; 12]).unwrap()
            }),
            ("missing", &|d| {
                fs::remove_file(d.join(GOLDEN_FILE)).unwrap()
            }),
            ("extra file", &|d| {
                fs::write(d.join("compiled/x"), "").unwrap()
            }),
            ("empty dir", &|d| fs::create_dir(d.join("more")).unwrap()),
            ("link in place of a file", &|d| {
                fs::remove_file(d.join(GOLDEN_FILE)).unwrap();
                symlink(&outside, d.join(GOLDEN_FILE)).unwrap();
            }),
            // 子が書き換えた manifest（形は正しい）は、表の sha256 と違うので使わない
            ("another manifest", &|d| {
                let path = d.join(MANIFEST_NAME);
                let text = fs::read_to_string(&path).unwrap();
                fs::write(&path, text.replace("\"27.0\"", "\"26.0\"")).unwrap();
            }),
            ("manifest link", &|d| {
                let path = d.join(MANIFEST_NAME);
                let moved = tmp.path().join("m.json");
                fs::copy(&path, &moved).unwrap();
                fs::remove_file(&path).unwrap();
                symlink(&moved, &path).unwrap();
            }),
            ("manifest gone", &|d| {
                fs::remove_file(d.join(MANIFEST_NAME)).unwrap()
            }),
            ("the folder is a link", &|d| {
                let moved = tmp.path().join("moved");
                fs::rename(d, &moved).unwrap();
                symlink(&moved, d).unwrap();
            }),
        ];
        for (what, edit) in edits {
            f.install().unwrap();
            let cache = f.make_cache();
            edit(&f.dir());
            assert_eq!(f.prepare(), Err(CopyError::SourceMismatch), "{what}");
            assert!(fs::symlink_metadata(f.dir()).is_err(), "{what}");
            assert!(!cache.exists(), "{what}");
        }
        assert_eq!(fs::read_to_string(&outside).unwrap(), "keep");
        assert!(tmp.path().join("moved").join(MANIFEST_NAME).exists());
    }

    /// Core ML の写し直しは、取得した組を消さない。組を置いても、Core ML の写しと inode は変わらない
    #[test]
    fn the_core_ml_copy_and_the_package_do_not_disturb_each_other() {
        use std::os::unix::fs::MetadataExt;
        let tmp = tempfile::tempdir().unwrap();
        let f = Fixture::new(tmp.path());
        let core_ml = || prepare_core_ml(&f.bundle, &f.data, f.spec).unwrap();
        let file = preset_copy_dir(&f.data, f.spec).join(RERANKER_MODEL_FILES[0]);
        assert!(core_ml().copied);
        let inode = fs::metadata(&file).unwrap().ino();
        f.install().unwrap();
        assert_eq!(core_ml(), Prepared::default());
        assert_eq!(f.prepare(), Ok(()));
        assert_eq!(fs::metadata(&file).unwrap().ino(), inode);
        // 写しを壊すと写し直すが、組とそのキャッシュは残る
        let cache = f.make_cache();
        fs::write(&file, "broken").unwrap();
        fs::write(preset_copy_dir(&f.data, f.spec).join("extra"), "x").unwrap();
        assert!(core_ml().copied);
        assert!(!preset_copy_dir(&f.data, f.spec).join("extra").exists());
        assert!(cache.exists());
        assert_eq!(f.prepare(), Ok(()));
        assert_eq!(core_ml(), Prepared::default());
        assert!(f.no_leftovers());
    }

    /// `<ID>/` の並び: 機種の語が分からない `core-ml` の起動では、表にある 1 つだけを残し、2 つ以上なら全部、表に無い
    /// 名前とリンクは消す。`core-ai` の起動では、違う機種と余分な物を消す
    #[test]
    fn only_one_known_package_folder_stays() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let f = Fixture::new(tmp.path());
        let top = preset_copy_dir(&f.data, f.spec);
        let core_ml = || prepare_core_ml(&f.bundle, &f.data, f.spec).unwrap();
        core_ml();
        f.install().unwrap();
        let elsewhere = tmp.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        fs::write(elsewhere.join("keep"), "x").unwrap();
        // 表に無い名前とリンク
        fs::create_dir_all(top.join("core-ai-h99x/y")).unwrap();
        symlink(&elsewhere, top.join("core-ai-h17g")).unwrap();
        assert!(!core_ml().copied);
        assert!(!top.join("core-ai-h99x").exists());
        assert!(fs::symlink_metadata(top.join("core-ai-h17g")).is_err());
        assert!(elsewhere.join("keep").exists());
        assert!(f.dir().exists());
        // 違う機種と余分な物は、機種が分かる起動で消える
        fs::create_dir_all(top.join("core-ai-h17g/x")).unwrap();
        fs::write(top.join("extra"), "x").unwrap();
        assert_eq!(f.prepare(), Ok(()));
        assert!(!top.join("core-ai-h17g").exists() && !top.join("extra").exists());
        assert!(!core_ml().copied);
        // 2 つ以上
        fs::create_dir_all(top.join("core-ai-h17g/x")).unwrap();
        core_ml();
        assert!(!top.join("core-ai-h17g").exists() && !f.dir().exists());
    }

    /// 前のモデルの物は組ごと消し、取り直しが要ることを知らせる
    #[test]
    fn a_package_of_the_previous_model_is_dropped_and_reported() {
        let tmp = tempfile::tempdir().unwrap();
        let f = Fixture::new(tmp.path());
        let old = f.models().join("ikari-reranker-old");
        fs::create_dir_all(old.join("core-ai-h16g/x")).unwrap();
        let cache = f.make_cache();
        let got = prepare_core_ml(&f.bundle, &f.data, f.spec).unwrap();
        assert!(got.stale_package && got.cache_cleared);
        assert!(!old.exists() && !cache.exists());
        // 組の無い前のモデルでは知らせない
        fs::create_dir_all(old.join("compiled")).unwrap();
        let got = prepare_core_ml(&f.bundle, &f.data, f.spec).unwrap();
        assert!(!got.stale_package);
    }

    /// キャッシュを消せなくても置く。消せなかったことは返す
    #[test]
    fn a_cache_that_cannot_be_removed_does_not_stop_the_install() {
        use std::os::unix::fs::PermissionsExt;
        // SAFETY: 引数なしの呼び出し
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let f = Fixture::new(tmp.path());
        let cache = f.make_cache();
        fs::set_permissions(cache.join("x"), fs::Permissions::from_mode(0o555)).unwrap();
        let got = f.install();
        let cleared = clear_cache(&f.data);
        fs::set_permissions(cache.join("x"), fs::Permissions::from_mode(0o755)).unwrap();
        assert!(got.unwrap().core_ai_cache_kept);
        assert!(!cleared && f.dir().exists());
        assert!(clear_cache(&f.data) && !cache.exists());
    }
}
