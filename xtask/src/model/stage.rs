//! `cargo xtask model stage`（ADR 0089 §7、§17 の `build.sh` の変更）。データの場所のモデルを表と照らし、
//! 束の `Resources/models/<ID>/` へ 1 回だけ写す（写し直すと Core ML のコンパイルの結果が使われない。ADR 0089 §7）。
//! 表に無いファイルがあれば止める。

use std::path::{Path, PathBuf};

use ikari_resource::{MODELS, ModelFormat, ModelSpec, model_by_id};

use super::fetch;
use crate::XtaskError;

/// 写す表の行（`id` があればその行、無ければ reranker の行の全部）。束に写すのは `CoreMlReranker` の行だけで、
/// 表に無い ID と gguf の行（zenz。束に入れない。ADR 0089 §17 の `build.sh`）の ID は誤り
pub fn models_for(id: Option<&str>) -> Result<Vec<&'static ModelSpec>, XtaskError> {
    match id {
        Some(id) => model_by_id(id)
            .filter(|m| m.format == ModelFormat::CoreMlReranker)
            .map(|m| vec![m])
            .ok_or_else(|| {
                XtaskError(format!(
                    "束に写せる reranker のモデルの ID ではありません: {id}"
                ))
            }),
        None => Ok(MODELS
            .iter()
            .filter(|m| m.format == ModelFormat::CoreMlReranker)
            .collect()),
    }
}

/// 1 つのモデルを写し、写した先（`<dest>/<ID>/`）を返す。
/// 元（`<data>/raw/models/<ID>/`）は表と完全に合っていること（余分なファイルがあれば止める）。
/// 写し先がすでに表と合っていれば**書き換えない**（写し直すと Core ML のコンパイルの結果が使われない。ADR 0089 §7）。
/// 合っていなければ、一時の場所に写して照らしてから置き換える
pub fn stage(model: &'static ModelSpec, data: &Path, dest: &Path) -> Result<PathBuf, XtaskError> {
    if model.format != ModelFormat::CoreMlReranker {
        return Err(err(format!("{}: reranker の行ではありません", model.id)));
    }
    let src = fetch::model_dir(model, data);
    if !src.is_dir() {
        return Err(err(format!(
            "{} がありません（`cargo xtask data fetch --only reranker` で取ってください）",
            src.display()
        )));
    }
    if !fetch::is_present(model, &src) {
        return Err(err(format!(
            "{} が表と合いません（足りない・多い・中身が違う）。取り直してください",
            src.display()
        )));
    }
    let target = dest.join(model.id);
    if fetch::is_present(model, &target) {
        return Ok(target);
    }
    std::fs::create_dir_all(dest).map_err(|e| err(format!("{}: {e}", dest.display())))?;
    let tmp = dest.join(format!(".{}.tmp.{}", model.id, std::process::id()));
    let result = copy_verified(model, &src, &tmp, &target);
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&tmp);
    }
    result.map(|()| target)
}

fn copy_verified(
    model: &ModelSpec,
    src: &Path,
    tmp: &Path,
    target: &Path,
) -> Result<(), XtaskError> {
    let _ = std::fs::remove_dir_all(tmp);
    for f in model.files {
        let to = tmp.join(f.path);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| err(format!("{}: {e}", parent.display())))?;
        }
        std::fs::copy(src.join(f.path), &to).map_err(|e| err(format!("{}: {e}", to.display())))?;
    }
    if !fetch::is_present(model, tmp) {
        return Err(err("写した物が表と合いません"));
    }
    if target.exists() {
        std::fs::remove_dir_all(target).map_err(|e| err(format!("{}: {e}", target.display())))?;
    }
    std::fs::rename(tmp, target).map_err(|e| err(format!("{}: {e}", target.display())))
}

fn err(message: impl Into<String>) -> XtaskError {
    XtaskError(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_are_chosen_from_the_table_only() {
        assert!(models_for(Some("nope")).is_err());
        // gguf の行（zenz）は束に写さない
        assert!(models_for(Some(ikari_resource::ZENZ_SMALL_ID)).is_err());
        let all = models_for(None).unwrap();
        assert!(all.iter().all(|m| m.format == ModelFormat::CoreMlReranker));
        assert!(!all.is_empty());
    }

    fn fake_row(files: &[(&str, &[u8])]) -> &'static ModelSpec {
        use ikari_resource::{ModelFile, ModelProfileKind, RerankerProfile};
        let files: Vec<ModelFile> = files
            .iter()
            .map(|(p, b)| ModelFile {
                path: Box::leak(p.to_string().into_boxed_str()),
                sha256: Box::leak(ikari_resource::sha256_reader(*b).unwrap().into_boxed_str()),
                size: b.len() as u64,
            })
            .collect();
        Box::leak(Box::new(ModelSpec {
            id: "ikari-reranker-test-r1",
            display_name: "test",
            format: ModelFormat::CoreMlReranker,
            files: Box::leak(files.into_boxed_slice()),
            source: None,
            profile: ModelProfileKind::Reranker(RerankerProfile {
                inputs_version: 2,
                max_candidates: 32,
                left_send_chars: 128,
                alpha: 1.0,
                ready_deadline_ms: 1000,
                full_load_deadline_ms: 2000,
            }),
        }))
    }

    const FILES: [(&str, &[u8]); 2] = [("a.txt", b"aaa"), ("sub/b.bin", b"bbbb")];

    fn put_source(data: &Path, row: &ModelSpec) {
        for (p, b) in FILES {
            let to = fetch::model_dir(row, data).join(p);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::write(to, b).unwrap();
        }
    }

    #[test]
    fn stage_copies_once_and_does_not_rewrite_a_matching_target() {
        let dir = tempfile::tempdir().unwrap();
        let (data, dest) = (dir.path().join("data"), dir.path().join("dest"));
        let row = fake_row(&FILES);
        put_source(&data, row);
        let target = stage(row, &data, &dest).unwrap();
        assert_eq!(target, dest.join(row.id));
        assert_eq!(std::fs::read(target.join("sub/b.bin")).unwrap(), b"bbbb");
        assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 1);
        // 2 回目は書き換えない（inode が変わらない）
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let before = std::fs::metadata(target.join("a.txt")).unwrap().ino();
            stage(row, &data, &dest).unwrap();
            assert_eq!(
                before,
                std::fs::metadata(target.join("a.txt")).unwrap().ino()
            );
        }
    }

    #[test]
    fn stage_refuses_a_source_that_differs_from_the_table() {
        let dir = tempfile::tempdir().unwrap();
        let (data, dest) = (dir.path().join("data"), dir.path().join("dest"));
        let row = fake_row(&FILES);
        // 無い
        assert!(stage(row, &data, &dest).is_err());
        // 余分なファイル
        put_source(&data, row);
        std::fs::write(fetch::model_dir(row, &data).join("extra.txt"), "x").unwrap();
        assert!(stage(row, &data, &dest).is_err());
        // 中身が違う
        std::fs::remove_file(fetch::model_dir(row, &data).join("extra.txt")).unwrap();
        std::fs::write(fetch::model_dir(row, &data).join("a.txt"), "zzz").unwrap();
        assert!(stage(row, &data, &dest).is_err());
        assert!(!dest.join(row.id).exists());
    }

    #[test]
    fn stage_replaces_a_stale_target() {
        let dir = tempfile::tempdir().unwrap();
        let (data, dest) = (dir.path().join("data"), dir.path().join("dest"));
        let row = fake_row(&FILES);
        put_source(&data, row);
        std::fs::create_dir_all(dest.join(row.id)).unwrap();
        std::fs::write(dest.join(row.id).join("old.txt"), "x").unwrap();
        stage(row, &data, &dest).unwrap();
        assert!(!dest.join(row.id).join("old.txt").exists());
        assert!(fetch::is_present(row, &dest.join(row.id)));
        assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 1);
    }
}
