//! `cargo xtask model stage`（ADR 0089 §7、§17 の `build.sh` の変更）。データの場所のモデルを表と照らし、
//! 束の `Resources/models/<ID>/` へ 1 回だけ写す（写し直すと Core ML のコンパイルの結果が使われない。ADR 0089 §7）。
//! 表に無いファイルがあれば止める。

use std::path::{Path, PathBuf};

use ikari_resource::{MODELS, ModelFormat, ModelSpec, model_by_id};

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

/// 1 つのモデルを写し、写した先（`<dest>/<ID>/`）を返す（契約の段では未実装）
pub fn stage(model: &'static ModelSpec, data: &Path, dest: &Path) -> Result<PathBuf, XtaskError> {
    let _ = (model, data, dest);
    Err(XtaskError(super::NOT_YET.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_are_chosen_from_the_table_only() {
        assert!(models_for(Some("nope")).is_err());
        // gguf の行（zenz）は束に写さない
        assert!(models_for(Some(ikari_resource::ZENZ_SMALL_ID)).is_err());
        // 今の表に reranker の行は無い（ADR 0089 §17。値が決まってから足す）
        assert!(models_for(None).unwrap().is_empty());
    }

    #[test]
    fn the_stubs_say_they_are_not_implemented() {
        let m = &MODELS[0];
        let p = Path::new("/nonexistent");
        assert!(stage(m, p, p).is_err());
        assert!(super::super::fetch::fetch(m, p).is_err());
        assert!(
            super::super::pack::pack(&super::super::pack::PackRequest {
                from: p.to_path_buf(),
                out: p.to_path_buf(),
                deny_words: None,
            })
            .is_err()
        );
    }
}
