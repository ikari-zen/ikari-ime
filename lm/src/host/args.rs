//! 子（`ikari-lm-host`）の引数の形（ADR 0089 §8.1。契約）。
//!
//! - gguf（`lm-zenz`）: `--model <GGUF のパス> --gpu on|off|cpu`
//! - 表のモデル（製品）: `--preset <表の ID> --compute neural-engine|gpu|cpu`
//!
//! 2 つの形を混ぜない。同じ引数を 2 回書かない。知らない引数・値は受けない（使い方の誤りで終わる）。
//! `--preset` の ID は `ikari_resource::MODELS` にある `CoreMlReranker` の行だけ（gguf の行は `--model` で fd を渡す）。

use std::ffi::OsString;
use std::path::PathBuf;

use ikari_resource::{ModelFormat, ModelSpec, model_by_id};

use crate::host::cage::{CageGpu, ComputeUnits};
use crate::host::{ARG_COMPUTE, ARG_GPU, ARG_MODEL, ARG_PRESET};

/// 子の引数を読んだ結果
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChildArgs {
    /// gguf（`lm-zenz`）
    Gguf { model: PathBuf, gpu: CageGpu },
    /// 表のモデル（檻役のコンテナの写しから読む。Sandbox の外の開発の起動だけ束の `../Resources/models/<ID>/`）
    Preset {
        model: &'static ModelSpec,
        compute: ComputeUnits,
    },
}

/// 引数（プログラム名を除いたもの）を読む。形が違えば None
pub fn parse_child_args(args: impl IntoIterator<Item = OsString>) -> Option<ChildArgs> {
    let mut model = None;
    let mut gpu = None;
    let mut preset = None;
    let mut compute = None;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let value = args.next()?;
        let slot_was_empty = match arg.to_str()? {
            ARG_MODEL => model.replace(PathBuf::from(value)).is_none(),
            ARG_GPU => gpu.replace(CageGpu::from_word(value.to_str()?)?).is_none(),
            ARG_PRESET => preset.replace(value.to_str()?.to_owned()).is_none(),
            ARG_COMPUTE => compute
                .replace(ComputeUnits::from_word(value.to_str()?)?)
                .is_none(),
            _ => return None,
        };
        if !slot_was_empty {
            return None;
        }
    }
    match (model, gpu, preset, compute) {
        (Some(model), Some(gpu), None, None) => Some(ChildArgs::Gguf { model, gpu }),
        (None, None, Some(id), Some(compute)) => {
            let model = model_by_id(&id).filter(|m| m.format == ModelFormat::CoreMlReranker)?;
            Some(ChildArgs::Preset { model, compute })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Option<ChildArgs> {
        parse_child_args(args.iter().map(OsString::from))
    }

    #[test]
    fn the_gguf_form_reads_the_model_and_the_gpu_word() {
        assert_eq!(
            parse(&["--model", "/dev/fd/3", "--gpu", "cpu"]),
            Some(ChildArgs::Gguf {
                model: PathBuf::from("/dev/fd/3"),
                gpu: CageGpu::Cpu
            })
        );
        assert_eq!(parse(&["--model", "/dev/fd/3"]), None);
        assert_eq!(parse(&["--model", "/dev/fd/3", "--gpu", "metal"]), None);
    }

    #[test]
    fn forms_do_not_mix_and_arguments_do_not_repeat() {
        assert_eq!(
            parse(&["--model", "m", "--gpu", "on", "--compute", "gpu"]),
            None
        );
        assert_eq!(
            parse(&["--model", "m", "--model", "n", "--gpu", "on"]),
            None
        );
        assert_eq!(parse(&["--model"]), None);
        assert_eq!(parse(&["--other", "x"]), None);
    }

    /// 表に無い ID、gguf の行の ID、知らない装置の語は受けない（今の表に reranker の行は無い）
    #[test]
    fn the_preset_form_accepts_only_reranker_rows_of_the_table() {
        assert_eq!(parse(&["--preset", "nope", "--compute", "gpu"]), None);
        assert_eq!(
            parse(&[
                "--preset",
                ikari_resource::ZENZ_SMALL_ID,
                "--compute",
                "gpu"
            ]),
            None
        );
        assert_eq!(parse(&["--preset", "x", "--compute", "ane"]), None);
        assert_eq!(parse(&["--preset", "x"]), None);
    }
}
