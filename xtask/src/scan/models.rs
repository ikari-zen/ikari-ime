//! 檻役の束の同梱のモデルの検査（ADR 0089 §9）。`<檻役の束>/Contents/Resources/models/<ID>/` が表の行と完全に合い
//! （ファイルの並び・大きさ・sha256。余分な物があれば止める）、`models/` の直下に表の ID のほかの物が無く、
//! 同梱のモデルのファイル全部に内部名の印（`susanoo`）が無いこと。写しの場所（コンテナ）は配る物でないので対象外。
//! 束の中に写しの一時の名前や `ikari-models` の物があれば止める。

use std::path::{Path, PathBuf};

use ikari_resource::ModelSpec;

use super::find_dev_lm;
use crate::model::fetch::{collect, is_present};

/// 檻役の束の、モデルの置き場（`Contents/Resources/models`）。束からの相対
pub const CAGE_MODELS_REL: &str = "Contents/XPCServices/IkariLMCage.xpc/Contents/Resources/models";
/// 檻役の束の `Resources/` に置いてはいけない、写しの場所の名前（`ikari-models`。ADR 0089 §7.2）
const COPY_DIR_NAME: &str = "ikari-models";
/// 一時の名前の印（`stage` の `.<ID>.tmp.<pid>` と `fetch` の途中の物）
const TMP_MARK: &str = ".tmp.";

pub fn cage_models_path(app: &Path) -> PathBuf {
    CAGE_MODELS_REL
        .split('/')
        .fold(app.to_path_buf(), |p, part| p.join(part))
}

/// `models_dir` の問題の文。`specs` は束に入れるべき表の行。
/// `required` は配る束（`scan-product --macos-app`。ADR 0089 §9・§17）で真: `models_dir` が無い、または `specs` の行が
/// 1 つも無いと誤り（モデルの入っていない配布物を通さない）。偽（開発の束。`--no-lm` など）は、`models_dir` が無ければ検査しない
pub fn cage_models_problems(
    models_dir: &Path,
    specs: &[&ModelSpec],
    required: bool,
) -> Result<Vec<String>, String> {
    if required && specs.is_empty() {
        return Err("束に入れるべきモデルの行が表にありません".to_owned());
    }
    if !models_dir.exists() {
        return Ok(if required {
            vec![format!(
                "{}: 製品のモデルがありません（配る束には檻役の models/ に表のモデルが要る。ADR 0089 §9）",
                models_dir.display()
            )]
        } else {
            Vec::new()
        });
    }
    let mut problems = Vec::new();
    let read = std::fs::read_dir(models_dir)
        .map_err(|e| format!("{} を読めません: {e}", models_dir.display()))?;
    for entry in read {
        let entry = entry.map_err(|e| format!("{}: {e}", models_dir.display()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !specs.iter().any(|s| s.id == name) {
            problems.push(format!(
                "{}: 表に無い物が models/ にあります",
                entry.path().display()
            ));
        }
    }
    if let Some(resources) = models_dir.parent() {
        for entry in std::fs::read_dir(resources)
            .map_err(|e| format!("{} を読めません: {e}", resources.display()))?
        {
            let name = entry
                .map_err(|e| format!("{}: {e}", resources.display()))?
                .file_name()
                .to_string_lossy()
                .into_owned();
            if name == COPY_DIR_NAME || name.contains(TMP_MARK) {
                problems.push(format!(
                    "{}: 写しの場所や一時の名前の物が束の中にあります（束は不変。ADR 0089 §7）",
                    resources.join(&name).display()
                ));
            }
        }
    }
    for spec in specs {
        let dir = models_dir.join(spec.id);
        if !is_present(spec, &dir) {
            problems.push(format!(
                "{}: 表の {} と合いません（足りない・多い・中身が違う。resource/src/models.rs）",
                dir.display(),
                spec.id
            ));
            continue;
        }
        let mut files = Vec::new();
        collect(&dir, "", &mut files).map_err(|e| format!("{}: {e}", dir.display()))?;
        for rel in files {
            let path = dir.join(&rel);
            let bytes = std::fs::read(&path)
                .map_err(|e| format!("{} を読めません: {e}", path.display()))?;
            for mark in find_dev_lm(&bytes) {
                problems.push(format!(
                    "{}: 内部名の印 `{mark}` が入っています（ADR 0089 §9）",
                    path.display()
                ));
            }
        }
    }
    Ok(problems)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ikari_resource::{ModelFile, ModelFormat, ModelProfileKind, RerankerProfile};

    fn row(files: &[(&str, &[u8])]) -> &'static ModelSpec {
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
            display_name: "t",
            format: ModelFormat::CoreMlReranker,
            files: Box::leak(files.into_boxed_slice()),
            source: None,
            profile: ModelProfileKind::Reranker(RerankerProfile {
                inputs_version: 2,
                max_candidates: 32,
                left_send_chars: 128,
                alpha: 1.0,
                ready_deadline_ms: 1,
                full_load_deadline_ms: 2,
            }),
            core_ai: &[],
        }))
    }

    fn setup(files: &[(&str, &[u8])]) -> (tempfile::TempDir, PathBuf, &'static ModelSpec) {
        let dir = tempfile::tempdir().unwrap();
        let models = dir.path().join("Resources/models");
        let spec = row(files);
        for (p, b) in files {
            let to = models.join(spec.id).join(p);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::write(to, b).unwrap();
        }
        (dir, models, spec)
    }

    const FILES: [(&str, &[u8]); 2] = [("a.txt", b"aaa"), ("d/b.bin", b"bbb")];

    #[test]
    fn matching_and_absent_models_pass() {
        let (_d, models, spec) = setup(&FILES);
        assert!(
            cage_models_problems(&models, &[spec], false)
                .unwrap()
                .is_empty()
        );
        assert!(
            cage_models_problems(&models.join("none"), &[spec], false)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_distribution_without_the_model_fails() {
        let (_d, models, spec) = setup(&FILES);
        // 入っていれば通る
        assert!(
            cage_models_problems(&models, &[spec], true)
                .unwrap()
                .is_empty()
        );
        // models/ が無い
        let none = models.join("none");
        assert_eq!(cage_models_problems(&none, &[spec], true).unwrap().len(), 1);
        // models/ はあるが、表のモデルのディレクトリが無い
        std::fs::remove_dir_all(models.join(spec.id)).unwrap();
        assert!(
            !cage_models_problems(&models, &[spec], true)
                .unwrap()
                .is_empty()
        );
        // 表に行が無いのは、検査が空振りしているので誤り
        assert!(cage_models_problems(&models, &[], true).is_err());
    }

    #[test]
    fn extra_changed_or_foreign_things_fail() {
        let (_d, models, spec) = setup(&FILES);
        let id = models.join(spec.id);
        std::fs::write(id.join("extra"), "x").unwrap();
        assert_eq!(
            cage_models_problems(&models, &[spec], false).unwrap().len(),
            1
        );
        std::fs::remove_file(id.join("extra")).unwrap();
        std::fs::write(id.join("a.txt"), "zzz").unwrap();
        assert_eq!(
            cage_models_problems(&models, &[spec], false).unwrap().len(),
            1
        );
        std::fs::write(id.join("a.txt"), "aaa").unwrap();
        std::fs::create_dir(models.join("other")).unwrap();
        std::fs::create_dir(models.parent().unwrap().join("ikari-models")).unwrap();
        std::fs::create_dir(models.parent().unwrap().join(".x.tmp.1")).unwrap();
        assert_eq!(
            cage_models_problems(&models, &[spec], false).unwrap().len(),
            3
        );
    }

    #[test]
    fn an_internal_name_in_a_model_file_fails() {
        let files: [(&str, &[u8]); 1] = [("a.txt", b"made by SUSANOO")];
        let (_d, models, spec) = setup(&files);
        let problems = cage_models_problems(&models, &[spec], false).unwrap();
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("susanoo"));
    }
}
