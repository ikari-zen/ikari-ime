//! 子（`ikari-lm-host`）の引数の形（ADR 0089 §8.1。契約）。
//!
//! - gguf（`lm-zenz`）: `--model <GGUF のパス> --gpu on|off|cpu`
//! - 表のモデル（製品）: `--preset <表の ID> --compute neural-engine|gpu|cpu --form core-ml`、または
//!   `… --form core-ai --arch <機種の語>`（形は必ず付ける。ADR 0091 §10.2）
//! - 機種の語を返すだけ: `--print-arch`（単独。モデルを読まない。ADR 0091 §3）
//!
//! 3 つの形を混ぜない。同じ引数を 2 回書かない。知らない引数・値は受けない（使い方の誤りで終わる）。
//! `--preset` の ID は `ikari_resource::MODELS` にある `CoreMlReranker` の行だけ（gguf の行は `--model` で fd を渡す）。

use std::ffi::OsString;
use std::path::PathBuf;

use ikari_resource::{ModelFormat, ModelSpec, model_by_id};

use crate::host::cage::{CageGpu, ComputeUnits, ModelForm};
use crate::host::{
    ARG_ARCH, ARG_COMPUTE, ARG_FORM, ARG_GPU, ARG_MODEL, ARG_PRESET, ARG_PRINT_ARCH,
};

/// 子の引数を読んだ結果
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChildArgs {
    /// gguf（`lm-zenz`）
    Gguf { model: PathBuf, gpu: CageGpu },
    /// 表のモデル（檻役のコンテナの写しから読む。Sandbox の外の開発の起動だけ束の `../Resources/models/<ID>/`）
    Preset {
        model: &'static ModelSpec,
        compute: ComputeUnits,
        form: ModelForm,
    },
    /// 機種の語を返すだけ（[`crate::host::proto::Reply::Arch`]）
    PrintArch,
}

/// 引数（プログラム名を除いたもの）を読む。形が違えば None
pub fn parse_child_args(args: impl IntoIterator<Item = OsString>) -> Option<ChildArgs> {
    let mut model = None;
    let mut gpu = None;
    let mut preset = None;
    let mut compute = None;
    let mut form = None;
    let mut arch = None;
    let mut args = args.into_iter().peekable();
    if args.next_if(|a| a == ARG_PRINT_ARCH).is_some() {
        return args.next().is_none().then_some(ChildArgs::PrintArch);
    }
    while let Some(arg) = args.next() {
        let value = args.next()?;
        let slot_was_empty = match arg.to_str()? {
            ARG_MODEL => model.replace(PathBuf::from(value)).is_none(),
            ARG_GPU => gpu.replace(CageGpu::from_word(value.to_str()?)?).is_none(),
            ARG_PRESET => preset.replace(value.to_str()?.to_owned()).is_none(),
            ARG_COMPUTE => compute
                .replace(ComputeUnits::from_word(value.to_str()?)?)
                .is_none(),
            ARG_FORM => form.replace(value.to_str()?.to_owned()).is_none(),
            ARG_ARCH => arch.replace(value.to_str()?.to_owned()).is_none(),
            _ => return None,
        };
        if !slot_was_empty {
            return None;
        }
    }
    match (model, gpu, preset, compute, form) {
        (Some(model), Some(gpu), None, None, None) if arch.is_none() => {
            Some(ChildArgs::Gguf { model, gpu })
        }
        (None, None, Some(id), Some(compute), Some(form)) => {
            let model = model_by_id(&id).filter(|m| m.format == ModelFormat::CoreMlReranker)?;
            let form = ModelForm::from_words(model, &form, arch.as_deref())?;
            Some(ChildArgs::Preset {
                model,
                compute,
                form,
            })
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

    #[test]
    fn the_preset_form_needs_the_form_word() {
        let id = ikari_resource::models::RERANKER_130M_R1_ID;
        let base = ["--preset", id, "--compute", "gpu"];
        let with = |extra: &[&str]| parse(&[&base[..], extra].concat());
        assert_eq!(
            with(&["--form", "core-ml"]),
            Some(ChildArgs::Preset {
                model: model_by_id(id).unwrap(),
                compute: ComputeUnits::Gpu,
                form: ModelForm::CoreMl,
            })
        );
        // 前の版の形（形の語が無い）、知らない語、表に無い機種、余分な機種の語は受けない
        for bad in [
            &[][..],
            &["--form", "coreml"],
            &["--form", "core-ai"],
            &["--form", "core-ai", "--arch", "h16g"],
            &["--form", "core-ml", "--arch", "h16g"],
            &["--form", "core-ml", "--form", "core-ml"],
            &["--print-arch"],
        ] {
            assert_eq!(with(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn print_arch_stands_alone() {
        assert_eq!(parse(&["--print-arch"]), Some(ChildArgs::PrintArch));
        assert_eq!(parse(&["--print-arch", "x"]), None);
        assert_eq!(parse(&["--print-arch", "--print-arch"]), None);
        assert_eq!(
            parse(&["--model", "m", "--gpu", "on", "--arch", "h16g"]),
            None
        );
        assert_eq!(parse(&[]), None);
    }

    /// 表に無い ID、gguf の行の ID、知らない装置の語は受けない
    #[test]
    fn the_preset_form_accepts_only_reranker_rows_of_the_table() {
        assert_eq!(
            parse(&["--preset", "nope", "--compute", "gpu", "--form", "core-ml"]),
            None
        );
        assert_eq!(
            parse(&[
                "--preset",
                ikari_resource::ZENZ_SMALL_ID,
                "--compute",
                "gpu",
                "--form",
                "core-ml"
            ]),
            None
        );
        assert_eq!(
            parse(&["--preset", "x", "--compute", "ane", "--form", "core-ml"]),
            None
        );
        assert_eq!(parse(&["--preset", "x"]), None);
    }
}
