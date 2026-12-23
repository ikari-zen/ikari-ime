//! `ikari-lm-host`: LM の推論だけをするプロセス（ADR 0060 Q4）。エンジンが起動し、標準入出力のパイプで採点を頼む。
//!
//!   ikari-lm-host --model <GGUF のパス> --gpu on|off|cpu
//!   ikari-lm-host --preset <表の ID> --compute neural-engine|gpu|cpu   （ADR 0089 §8.1。読み込みは実装のレーン A）
//!
//! `on` / `off` は設定 `engine.lm_compute`（`cpu` が `off`、ほかが `on`。Metal のビルドは `off` でも GPU に載せる。同じプロセスで読むときと同じ）。
//! `cpu` は、ビルドに関わらず CPU だけで読む（GPU の子が失敗し続けたあとの試し直し）。
//!
//! 標準入力が閉じたら終わる（エンジンが子を手放した、またはエンジンが死んだ）。ファイルはモデルを読むだけで、
//! 通信はしない（NFR-17）。取り決めは `ikari_lm::host::proto`。

use std::process::ExitCode;

use ikari_lm::host::cage::{CageGpu, ComputeUnits};
use ikari_lm::host::{
    ARG_COMPUTE, ARG_GPU, ARG_GPU_CPU, ARG_GPU_OFF, ARG_GPU_ON, ARG_MODEL, ARG_PRESET, ChildArgs,
    ReadyInfo, parse_child_args, restrict_dll_search, serve,
};
use ikari_lm::{LlamaScorer, LmError, LmScorer};

const EXIT_USAGE: u8 = 2;

/// 表のモデル（`--preset`）を読めないビルドの、読み込みの失敗の文（固定。Core ML の読み込みは実装のレーン A が足す）
const PRESET_NOT_BUILT: &str = "this build cannot load preset models";

fn main() -> ExitCode {
    // 起動の最初に DLL の探索を固定する（引数の解釈や他の DLL を読む前。ADR 0067 §4.4）
    restrict_dll_search();

    let Some(args) = parse_child_args(std::env::args_os().skip(1)) else {
        eprintln!(
            "usage: ikari-lm-host {ARG_MODEL} <model.gguf> {ARG_GPU} {ARG_GPU_ON}|{ARG_GPU_OFF}|{ARG_GPU_CPU}\n       ikari-lm-host {ARG_PRESET} <id> {ARG_COMPUTE} <units>"
        );
        return ExitCode::from(EXIT_USAGE);
    };
    let load = move || {
        let (model, gpu) = match args {
            ChildArgs::Gguf { model, gpu } => (model, gpu),
            ChildArgs::Preset { .. } => return Err(LmError::Load(PRESET_NOT_BUILT.to_owned())),
        };
        let scorer = match gpu {
            CageGpu::On => LlamaScorer::load_with(&model, true)?,
            CageGpu::Off => LlamaScorer::load_with(&model, false)?,
            CageGpu::Cpu => LlamaScorer::load_cpu_only(&model)?,
        };
        let info = ReadyInfo {
            requested: if gpu == CageGpu::On {
                ComputeUnits::Gpu
            } else {
                ComputeUnits::Cpu
            },
            device: scorer.device(),
            gpu: ikari_lm::gpu_state(),
            devices: ikari_lm::devices().unwrap_or_default(),
        };
        Ok((Box::new(scorer) as Box<dyn LmScorer>, info))
    };
    // 入力が閉じたのに本体が戻らない（推論の中で固まっている）ときは、ここでプロセスを終わらせる
    let on_input_end = || std::process::exit(0);
    match serve(
        std::io::stdin(),
        std::io::stdout().lock(),
        load,
        on_input_end,
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}
