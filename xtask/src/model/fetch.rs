//! ikari-reranker の取得（`cargo xtask data fetch --only reranker` が呼ぶ。ADR 0089 §5.2）。
//! 表の URL（GitHub Release だけ）から tar を取り、先に tar の sha256 と大きさを照らし、ustar を読んで表のパスと完全に
//! 一致するファイルだけを一時の場所に書き、ファイルごとの sha256 と大きさを照らしてから `<data>/raw/models/<ID>/` へ
//! rename する（途中まで書いた物を残さない）。curl には `--proto =https --proto-redir =https --max-filesize` を足す。

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use ikari_resource::models::{PROVISIONAL_SHA256, check_spec};
use ikari_resource::{MODELS_DIR, ModelFormat, ModelSource, ModelSpec, sha256_file};

use super::ustar::{Expected, extract};
use crate::XtaskError;
use crate::data::run::run as exec;

/// curl の再試行の回数
const CURL_RETRY: &str = "3";
/// curl の接続の待ちの上限（秒）
const CURL_CONNECT_TIMEOUT_SECS: &str = "30";
/// curl の 1 回の転送の上限（秒）。tar は約 400 MB（310m）なので、遅い回線でも足りる大きな値（止まったままにしないための上限）
const CURL_MAX_TIME_SECS: &str = "3600";

/// 取得の手段（URL・許す大きさ・書き先）。本番は [`curl`]、試験は差し替える
pub(crate) type Transfer<'a> = &'a dyn Fn(&str, u64, &Path) -> Result<(), XtaskError>;

fn err(message: impl Into<String>) -> XtaskError {
    XtaskError(message.into())
}

/// 取得したモデルの置き場（`<data>/raw/models/<ID>/`）
pub fn model_dir(model: &ModelSpec, data: &Path) -> PathBuf {
    data.join("raw").join(MODELS_DIR).join(model.id)
}

/// 表の値が暫定（`pack` の値を貼る前）か。暫定の行は取得できない
pub fn is_provisional(model: &ModelSpec) -> bool {
    matches!(model.source, Some(ModelSource::Tar { sha256, .. }) if sha256 == PROVISIONAL_SHA256)
        || model.files.iter().any(|f| f.sha256 == PROVISIONAL_SHA256)
}

/// `dir` が表と完全に合っているか（ファイルの並びと、ファイルごとの大きさと sha256。余分なファイルがあれば合わない）
pub fn is_present(model: &ModelSpec, dir: &Path) -> bool {
    files_present(model.files.iter(), dir)
}

/// `dir` の中身が `files` と完全に合っているか（[`is_present`] の本体。`files` は表の並び）
pub(crate) fn files_present<'a>(
    files: impl Iterator<Item = &'a ikari_resource::ModelFile> + Clone,
    dir: &Path,
) -> bool {
    files_present_inner(files, dir, None)
}

/// OS やファイル管理の道具が勝手に作るファイルの名前（パスの最後の部分）。元の照合では余分に数えない
pub(crate) const IGNORABLE_NAMES: [&str; 3] = [".DS_Store", "Thumbs.db", "desktop.ini"];

/// 余分に数えないパスか（`extra_paths` の完全一致、または [`IGNORABLE_NAMES`] と AppleDouble（`._` で始まる名前））
fn is_ignorable(path: &str, extra_paths: &[&str]) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    extra_paths.contains(&path) || IGNORABLE_NAMES.contains(&name) || name.starts_with("._")
}

/// [`files_present`] の本体。`dir` の側に `extra_paths`（表の暫定のパスなど）と [`IGNORABLE_NAMES`] があっても余分に数えない
/// （`files` の側は表の並びのまま、全部が合うこと）。配る物の照合（[`is_present`]）には使わない
pub(crate) fn files_present_ignoring<'a>(
    files: impl Iterator<Item = &'a ikari_resource::ModelFile> + Clone,
    dir: &Path,
    extra_paths: &[&str],
) -> bool {
    files_present_inner(files, dir, Some(extra_paths))
}

fn files_present_inner<'a>(
    files: impl Iterator<Item = &'a ikari_resource::ModelFile> + Clone,
    dir: &Path,
    ignore: Option<&[&str]>,
) -> bool {
    let mut found = Vec::new();
    if collect(dir, "", &mut found).is_err() {
        return false;
    }
    if let Some(extra_paths) = ignore {
        found.retain(|p| !is_ignorable(p, extra_paths));
    }
    found.sort();
    let want: Vec<&str> = files.clone().map(|f| f.path).collect();
    if found != want {
        return false;
    }
    files.into_iter().all(|f| {
        let path = dir.join(f.path);
        std::fs::metadata(&path).is_ok_and(|m| m.len() == f.size)
            && sha256_file(&path).is_ok_and(|got| got == f.sha256)
    })
}

/// `dir` の下の通常のファイルの相対パス（リンクなどがあれば誤り）
pub(crate) fn collect(dir: &Path, rel: &str, out: &mut Vec<String>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let relative = if rel.is_empty() {
            name
        } else {
            format!("{rel}/{name}")
        };
        let meta = std::fs::symlink_metadata(entry.path())?;
        if meta.is_dir() {
            collect(&entry.path(), &relative, out)?;
        } else if meta.is_file() {
            out.push(relative);
        } else {
            return Err(std::io::Error::other(format!(
                "通常のファイルではありません: {relative}"
            )));
        }
    }
    Ok(())
}

/// 表の 1 行のモデルを取り、置いたディレクトリ（`<data>/raw/models/<ID>/`）を返す。すでに表と合っていれば何もしない
pub fn fetch(model: &'static ModelSpec, data: &Path) -> Result<PathBuf, XtaskError> {
    fetch_with(model, data, &curl)
}

pub(crate) fn fetch_with(
    model: &ModelSpec,
    data: &Path,
    transfer: Transfer<'_>,
) -> Result<PathBuf, XtaskError> {
    check_spec(model).map_err(|e| err(format!("表の行が正しくありません: {e}")))?;
    let Some(ModelSource::Tar {
        url, sha256, size, ..
    }) = model.source
    else {
        return Err(err(format!("{}: tar の取得元がありません", model.id)));
    };
    if model.format != ModelFormat::CoreMlReranker {
        return Err(err(format!("{}: reranker の行ではありません", model.id)));
    }
    if is_provisional(model) {
        return Err(err(format!(
            "{}: 表の値が暫定です（`cargo xtask model row` で公開用の束の値を入れてください。docs/reranker-release-swap.md）",
            model.id
        )));
    }
    let dest = model_dir(model, data);
    if is_present(model, &dest) {
        return Ok(dest);
    }
    let parent = dest
        .parent()
        .ok_or_else(|| err("置き場所を決められません"))?
        .to_path_buf();
    std::fs::create_dir_all(&parent).map_err(|e| err(format!("{}: {e}", parent.display())))?;
    let pid = std::process::id();
    let tar = parent.join(format!(".{}.tar.tmp.{pid}", model.id));
    let staging = parent.join(format!(".{}.tmp.{pid}", model.id));
    let result = fetch_into(model, url, sha256, size, transfer, &tar, &staging, &dest);
    let _ = std::fs::remove_file(&tar);
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    result.map(|()| dest)
}

#[allow(clippy::too_many_arguments)]
fn fetch_into(
    model: &ModelSpec,
    url: &str,
    sha256: &str,
    size: u64,
    transfer: Transfer<'_>,
    tar: &Path,
    staging: &Path,
    dest: &Path,
) -> Result<(), XtaskError> {
    // 前の取得の残りや、置かれたリンクをたどって書かないよう、書く前に消す
    remove_leftover(tar)?;
    remove_leftover(staging)?;
    transfer(url, size, tar)?;
    // 先に tar 全体の大きさと sha256。ここを通ったバイト列だけが ustar の読み手に届く
    let got_size = std::fs::metadata(tar)
        .map_err(|e| err(format!("{}: {e}", tar.display())))?
        .len();
    if got_size != size {
        return Err(err(format!(
            "tar の大きさが表と違います（{got_size}、表は {size}）: {url}"
        )));
    }
    let got = sha256_file(tar).map_err(|e| err(format!("{}: {e}", tar.display())))?;
    if got != sha256 {
        return Err(err(format!(
            "tar の sha256 が表と違います（{got}、表は {sha256}）: {url}"
        )));
    }
    let expected: Vec<Expected<'_>> = model
        .files
        .iter()
        .map(|f| Expected {
            name: format!("{}/{}", model.id, f.path),
            path: f.path,
            size: f.size,
            sha256: f.sha256,
        })
        .collect();
    extract(tar, &expected, staging)?;
    if !is_present(model, staging) {
        return Err(err("取り出した物が表と合いません"));
    }
    // 古い物（表と合わない）があれば片づけてから置く
    if dest.exists() {
        std::fs::remove_dir_all(dest).map_err(|e| err(format!("{}: {e}", dest.display())))?;
    }
    std::fs::rename(staging, dest).map_err(|e| err(format!("{}: {e}", dest.display())))
}

/// `path`（ファイル、ディレクトリ、リンク。リンクはたどらず、リンクそのものを消す）があれば消す。無ければ何もしない
pub(crate) fn remove_leftover(path: &Path) -> Result<(), XtaskError> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(err(format!("{}: {e}", path.display()))),
    };
    let removed = if meta.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
    removed.map_err(|e| err(format!("{}: {e}", path.display())))
}

/// curl の引数（https だけ、リダイレクトも https だけ、表の大きさを上限にする）
pub(crate) fn curl_args(url: &str, max_filesize: u64, out: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--retry",
        CURL_RETRY,
        "--connect-timeout",
        CURL_CONNECT_TIMEOUT_SECS,
        "--max-time",
        CURL_MAX_TIME_SECS,
        "--max-filesize",
    ]
    .iter()
    .map(OsString::from)
    .collect();
    args.push(max_filesize.to_string().into());
    args.push("--output".into());
    args.push(out.as_os_str().to_owned());
    args.push(url.into());
    args
}

fn curl(url: &str, max_filesize: u64, out: &Path) -> Result<(), XtaskError> {
    exec(Command::new("curl").args(curl_args(url, max_filesize, out))).map_err(|f| {
        err(format!(
            "ダウンロードに失敗しました: {url}（{}）",
            f.message
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ustar::Writer;
    use ikari_resource::{ModelFile, ModelProfileKind, RERANKER_FILES, RerankerProfile};
    use std::cell::Cell;

    fn sha(bytes: &[u8]) -> String {
        ikari_resource::sha256_reader(bytes).unwrap()
    }

    const ID: &str = "ikari-reranker-test-r1";

    /// 偽のモデル 1 行を作る（行は漏らして `'static` にする。試験だけ）
    fn fake_row(bodies: &[(String, Vec<u8>)], tar: &[u8], tweak_url: &str) -> &'static ModelSpec {
        let files: Vec<ModelFile> = bodies
            .iter()
            .map(|(p, b)| ModelFile {
                path: Box::leak(p.clone().into_boxed_str()),
                sha256: Box::leak(sha(b).into_boxed_str()),
                size: b.len() as u64,
            })
            .collect();
        Box::leak(Box::new(ModelSpec {
            id: ID,
            display_name: "test",
            format: ModelFormat::CoreMlReranker,
            files: Box::leak(files.into_boxed_slice()),
            source: Some(ModelSource::Tar {
                url: Box::leak(tweak_url.to_owned().into_boxed_str()),
                host: "github.com",
                sha256: Box::leak(sha(tar).into_boxed_str()),
                size: tar.len() as u64,
            }),
            profile: ModelProfileKind::Reranker(RerankerProfile {
                inputs_version: 2,
                max_candidates: 32,
                left_send_chars: 128,
                alpha: 1.0,
                ready_deadline_ms: 1000,
                full_load_deadline_ms: 2000,
            }),
            core_ai: &[],
        }))
    }

    fn bodies() -> Vec<(String, Vec<u8>)> {
        RERANKER_FILES
            .iter()
            .map(|p| ((*p).to_owned(), format!("body of {p}").into_bytes()))
            .collect()
    }

    fn tar_of(bodies: &[(String, Vec<u8>)]) -> Vec<u8> {
        let mut w = Writer::new(Vec::new());
        for (p, b) in bodies {
            w.append_bytes(&format!("{ID}/{p}"), b).unwrap();
        }
        w.finish().unwrap()
    }

    const URL: &str = "https://github.com/ikari-zen/ikari-reranker/releases/download/x/y.tar";

    fn serving(
        bytes: Vec<u8>,
        calls: &Cell<u32>,
    ) -> impl Fn(&str, u64, &Path) -> Result<(), XtaskError> + '_ {
        move |url, max, out| {
            calls.set(calls.get() + 1);
            assert_eq!(url, URL);
            assert_eq!(max, bytes.len() as u64);
            std::fs::write(out, &bytes).map_err(|e| err(e.to_string()))
        }
    }

    fn leftovers(data: &Path) -> Vec<String> {
        std::fs::read_dir(data.join("raw/models"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn fetch_places_exactly_the_table_files_and_is_idempotent() {
        let data = tempfile::tempdir().unwrap();
        let (b, calls) = (bodies(), Cell::new(0));
        let tar = tar_of(&b);
        let row = fake_row(&b, &tar, URL);
        let dir = fetch_with(row, data.path(), &serving(tar.clone(), &calls)).unwrap();
        assert_eq!(dir, data.path().join("raw/models").join(ID));
        assert!(is_present(row, &dir));
        assert_eq!(leftovers(data.path()), vec![ID.to_owned()]);
        // 2 回目は通信しない
        fetch_with(row, data.path(), &serving(tar, &calls)).unwrap();
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn a_wrong_tar_is_rejected_before_reading_it_and_leaves_nothing() {
        let data = tempfile::tempdir().unwrap();
        let (b, calls) = (bodies(), Cell::new(0));
        let tar = tar_of(&b);
        let row = fake_row(&b, &tar, URL);
        // 同じ大きさで中身が違う
        let mut other = tar.clone();
        other[600] ^= 1;
        let e = fetch_with(row, data.path(), &serving(other, &calls)).unwrap_err();
        assert!(e.to_string().contains("sha256"), "{e}");
        // 大きさが違う
        let mut longer = tar.clone();
        longer.extend_from_slice(&[0; 512]);
        let transfer = |_: &str, _: u64, out: &Path| {
            std::fs::write(out, &longer).map_err(|e| err(e.to_string()))
        };
        let e = fetch_with(row, data.path(), &transfer).unwrap_err();
        assert!(e.to_string().contains("大きさ"), "{e}");
        assert!(leftovers(data.path()).is_empty());
    }

    #[test]
    fn a_tar_with_an_unlisted_file_is_rejected_even_if_the_tar_hash_matches() {
        // 表の tar の sha256 を、余分な項目のある tar に合わせても、読み手が止める
        let data = tempfile::tempdir().unwrap();
        let mut b = bodies();
        let good = tar_of(&b);
        b.push(("extra.txt".to_owned(), b"x".to_vec()));
        let bad_tar = tar_of(&b);
        let row = fake_row(&bodies(), &bad_tar, URL);
        let calls = Cell::new(0);
        let e = fetch_with(row, data.path(), &serving(bad_tar, &calls)).unwrap_err();
        assert!(e.to_string().contains("表に無い"), "{e}");
        assert!(leftovers(data.path()).is_empty());
        let _ = good;
    }

    #[test]
    fn a_stale_directory_is_replaced_only_after_the_new_one_verifies() {
        let data = tempfile::tempdir().unwrap();
        let (b, calls) = (bodies(), Cell::new(0));
        let tar = tar_of(&b);
        let row = fake_row(&b, &tar, URL);
        let dest = model_dir(row, data.path());
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("stale.txt"), "old").unwrap();
        assert!(!is_present(row, &dest));
        fetch_with(row, data.path(), &serving(tar, &calls)).unwrap();
        assert!(is_present(row, &dest));
        assert!(!dest.join("stale.txt").exists());
    }

    #[test]
    fn provisional_rows_are_refused_and_the_real_table_is_not_provisional() {
        let data = tempfile::tempdir().unwrap();
        let row = ikari_resource::model_by_id(ikari_resource::models::PRODUCT_RERANKER_ID).unwrap();
        assert!(!is_provisional(row));
        let mut provisional = *row;
        let Some(ModelSource::Tar { sha256, .. }) = &mut provisional.source else {
            panic!("the reranker row has a tar source");
        };
        *sha256 = PROVISIONAL_SHA256;
        assert!(is_provisional(&provisional));
        let never = |_: &str, _: u64, _: &Path| -> Result<(), XtaskError> { panic!("no network") };
        let e = fetch_with(&provisional, data.path(), &never).unwrap_err();
        assert!(e.to_string().contains("暫定"), "{e}");
    }

    #[cfg(unix)]
    #[test]
    fn leftover_staging_and_tar_links_are_removed_not_followed() {
        let data = tempfile::tempdir().unwrap();
        let (b, calls) = (bodies(), Cell::new(0));
        let tar = tar_of(&b);
        let row = fake_row(&b, &tar, URL);
        let parent = data.path().join("raw/models");
        std::fs::create_dir_all(&parent).unwrap();
        // 一時の場所に、外のファイルへのリンクを持つ古いディレクトリを置く（pid は同じ）
        let outside = data.path().join("outside.txt");
        std::fs::write(&outside, "keep").unwrap();
        let pid = std::process::id();
        let staging = parent.join(format!(".{ID}.tmp.{pid}"));
        std::fs::create_dir_all(&staging).unwrap();
        std::os::unix::fs::symlink(&outside, staging.join("LICENSE.txt")).unwrap();
        let tar_tmp = parent.join(format!(".{ID}.tar.tmp.{pid}"));
        std::os::unix::fs::symlink(&outside, &tar_tmp).unwrap();
        fetch_with(row, data.path(), &serving(tar, &calls)).unwrap();
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
        assert!(is_present(row, &model_dir(row, data.path())));
    }

    #[test]
    fn gguf_rows_are_not_fetched_here() {
        let data = tempfile::tempdir().unwrap();
        let zenz = ikari_resource::model_by_id(ikari_resource::ZENZ_SMALL_ID).unwrap();
        let never = |_: &str, _: u64, _: &Path| -> Result<(), XtaskError> { panic!("no network") };
        assert!(fetch_with(zenz, data.path(), &never).is_err());
    }

    #[test]
    fn curl_is_restricted_to_https_and_the_table_size() {
        let args: Vec<String> = curl_args(URL, 1234, Path::new("/o"))
            .into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let joined = args.join(" ");
        assert!(joined.contains("--proto =https"));
        assert!(joined.contains("--proto-redir =https"));
        assert!(joined.contains("--max-filesize 1234"));
        assert!(joined.contains("--connect-timeout "));
        assert!(joined.contains("--max-time "));
        assert_eq!(args.last().unwrap(), URL);
    }
}
