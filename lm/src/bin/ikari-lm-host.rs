//! `ikari-lm-host`: LM の推論だけをするプロセス（ADR 0060 Q4）。エンジンが起動し、標準入出力のパイプで採点を頼む。
//!
//!   ikari-lm-host --model <GGUF のパス> --gpu on|off|cpu                 （feature `llama`。zenz）
//!   ikari-lm-host --preset <表の ID> --compute neural-engine|gpu|cpu --form core-ml|core-ai [--arch <機種の語>]
//!                                                                      （feature `reranker`、macOS。ADR 0089 §8.1、ADR 0091 §10.2）
//!   ikari-lm-host --print-arch                                         （機種の語を返すだけ。ADR 0091 §3）
//!
//! `on` / `off` は設定 `engine.lm_compute`（`cpu` が `off`、ほかが `on`。Metal のビルドは `off` でも GPU に載せる。同じプロセスで読むときと同じ）。
//! `cpu` は、ビルドに関わらず CPU だけで読む（GPU の子が失敗し続けたあとの試し直し）。
//!
//! `--preset` の子は、檻（App Sandbox）の中なら檻役のコンテナの写し（`<Data>/Library/Caches/ikari-models/<ID>/`。檻役が
//! 起こす前に写して照らした物）を読み、Sandbox の外（開発の直の起動）なら自分の束の `../Resources/models/<ID>/` を読む
//! （ADR 0089 §7.2）。`--form core-ai` は、その下の `core-ai-<機種>/` を読む（ADR 0091 §5）。起動の直後、スレッドを作る前に `CFFIXED_USER_HOME` をコンテナの `Data` に置く（§8.5）。
//!
//! 標準入力が閉じたら終わる（エンジンが子を手放した、またはエンジンが死んだ）。ファイルはモデルを読むだけで、
//! 通信はしない（NFR-17）。取り決めは `ikari_lm::host::proto`。

use std::io;
use std::path::PathBuf;
use std::process::ExitCode;

use ikari_lm::LmError;
use ikari_lm::host::cage::{CageGpu, ComputeUnits, ModelForm};
use ikari_lm::host::proto::{FailKind, LoadFailReason, Reply, write_frame};
use ikari_lm::host::{
    ARG_ARCH, ARG_COMPUTE, ARG_FORM, ARG_GPU, ARG_GPU_CPU, ARG_GPU_OFF, ARG_GPU_ON, ARG_MODEL,
    ARG_PRESET, ARG_PRINT_ARCH, ChildArgs, ChildScorer, LaterLoad, ReadyInfo, container,
    parse_child_args, restrict_dll_search, serve, serve_child,
};
use ikari_resource::{CoreAiPackage, ModelSpec};

const EXIT_USAGE: u8 = 2;

/// 表のモデル（`--preset`）を読めないビルドの、読み込みの失敗の文（固定）
#[cfg(not(all(feature = "reranker", target_os = "macos")))]
const PRESET_NOT_BUILT: &str = "this build cannot load preset models";
/// gguf（`--model`）を読めないビルドの、読み込みの失敗の文（固定）
#[cfg(not(feature = "llama"))]
const GGUF_NOT_BUILT: &str = "this build cannot load gguf models";
/// Core AI の形（`--form core-ai`）を読めない・機種の語を求められないビルドの、失敗の文（固定）
#[cfg(not(all(feature = "reranker", target_os = "macos")))]
const CORE_AI_NOT_BUILT: &str = "this build cannot use core ai";

fn main() -> ExitCode {
    // 起動の最初に DLL の探索を固定する（引数の解釈や他の DLL を読む前。ADR 0067 §4.4）
    restrict_dll_search();
    // panic の hook を入れる（読みや文脈が入りうる panic のメッセージを標準エラーに出さない。ADR 0051 §5.3、#807）。
    // 例外やシグナルの処理は入れない（印を持たない子。終わり方は親のエンジンが見る）
    ikari_runmark::install_panic_hook_once();
    // ほかのスレッドを作る前、Core ML と CF を呼ぶ前に、コンパイルの結果の置き場を檻役のコンテナに向ける（ADR 0089 §8.5）。
    // 値はログに書かない
    // SAFETY: まだスレッドを作っていない（serve より前）
    let container = unsafe { container::pin_cf_home() };

    let Some(args) = parse_child_args(std::env::args_os().skip(1)) else {
        eprintln!(
            "usage: ikari-lm-host {ARG_MODEL} <model.gguf> {ARG_GPU} {ARG_GPU_ON}|{ARG_GPU_OFF}|{ARG_GPU_CPU}\n       ikari-lm-host {ARG_PRESET} <id> {ARG_COMPUTE} <units> {ARG_FORM} <form> [{ARG_ARCH} <arch>]\n       ikari-lm-host {ARG_PRINT_ARCH}"
        );
        return ExitCode::from(EXIT_USAGE);
    };
    // 入力が閉じたのに本体が戻らない（推論の中で固まっている）ときは、ここでプロセスを終わらせる
    let on_input_end = || std::process::exit(0);
    let input = io::stdin();
    let mut output = io::stdout().lock();
    let result = match args {
        ChildArgs::Gguf { model, gpu } => {
            serve(input, output, move || load_gguf(&model, gpu), on_input_end)
        }
        ChildArgs::Preset {
            model,
            compute,
            form,
        } => serve_child(
            input,
            output,
            move |later| match form {
                ModelForm::CoreMl => load_preset(model, compute, container, later),
                ModelForm::CoreAi(package) => {
                    load_core_ai(model, package, compute, container, later)
                }
            },
            on_input_end,
        ),
        ChildArgs::PrintArch => {
            let reply = match device_arch() {
                Ok(word) => Reply::Arch { word },
                Err(e) => Reply::Failed {
                    id: 0,
                    kind: FailKind::Load(LoadFailReason::Unreadable),
                    message: e.to_string(),
                },
            };
            write_frame(&mut output, &reply.encode())
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

#[cfg(feature = "llama")]
fn load_gguf(
    model: &std::path::Path,
    gpu: CageGpu,
) -> Result<(Box<dyn ikari_lm::LmScorer>, ReadyInfo), LmError> {
    use ikari_lm::{LlamaScorer, LmScorer};
    let scorer = match gpu {
        CageGpu::On => LlamaScorer::load_with(model, true)?,
        CageGpu::Off => LlamaScorer::load_with(model, false)?,
        CageGpu::Cpu => LlamaScorer::load_cpu_only(model)?,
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
        form: None,
    };
    Ok((Box::new(scorer) as Box<dyn LmScorer>, info))
}

#[cfg(not(feature = "llama"))]
fn load_gguf(
    _model: &std::path::Path,
    _gpu: CageGpu,
) -> Result<(Box<dyn ikari_lm::LmScorer>, ReadyInfo), LmError> {
    Err(LmError::Load(GGUF_NOT_BUILT.to_owned()))
}

/// 表のモデルの場所（モジュールの説明）。檻の中なのにコンテナの場所を求められなければ誤り（束に落とさない）
fn preset_dir(
    model: &ModelSpec,
    container: io::Result<Option<PathBuf>>,
) -> Result<PathBuf, LmError> {
    match container {
        Ok(Some(data)) => Ok(container::preset_copy_dir(&data, model)),
        Ok(None) => {
            let exe =
                std::env::current_exe().map_err(|_| LmError::Load("current exe".to_owned()))?;
            let macos_dir = exe
                .parent()
                .ok_or_else(|| LmError::Load("current exe".to_owned()))?;
            Ok(macos_dir
                .join("..")
                .join("Resources")
                .join(ikari_resource::MODELS_DIR)
                .join(model.id))
        }
        Err(_) => Err(LmError::Load("container dir".to_owned())),
    }
}

#[cfg(all(feature = "reranker", target_os = "macos"))]
fn load_preset(
    model: &'static ModelSpec,
    compute: ComputeUnits,
    container: io::Result<Option<PathBuf>>,
    later: LaterLoad,
) -> Result<(Box<dyn ChildScorer>, ReadyInfo), LmError> {
    let dir = preset_dir(model, container)?;
    // 写しが無ければ読み込みの失敗（檻役が起こす前に写して照らす。子は照らし直さない。ADR 0089 §7.2）
    if !dir.is_dir() {
        return Err(LmError::Load("preset model missing".to_owned()));
    }
    ikari_lm::reranker::load_child(model, &dir, compute, later)
}

#[cfg(not(all(feature = "reranker", target_os = "macos")))]
fn load_preset(
    model: &'static ModelSpec,
    _compute: ComputeUnits,
    container: io::Result<Option<PathBuf>>,
    later: LaterLoad,
) -> Result<(Box<dyn ChildScorer>, ReadyInfo), LmError> {
    let _ = (preset_dir(model, container), later);
    Err(LmError::Load(PRESET_NOT_BUILT.to_owned()))
}

/// 取得した Core AI の組を読む（ADR 0091 §3、§5）
#[cfg(all(feature = "reranker", target_os = "macos"))]
fn load_core_ai(
    model: &'static ModelSpec,
    package: &'static CoreAiPackage,
    compute: ComputeUnits,
    container: io::Result<Option<PathBuf>>,
    later: LaterLoad,
) -> Result<(Box<dyn ChildScorer>, ReadyInfo), LmError> {
    // 檻の中は檻役と同じ関数で決める。外（開発の直の起動）は束の下の同じ名前
    let dir = match &container {
        Ok(Some(data)) => container::core_ai_dir(data, model, package),
        _ => preset_dir(model, container)?.join(format!(
            "{}{}",
            container::CORE_AI_DIR_PREFIX,
            package.arch
        )),
    };
    if !dir.is_dir() {
        return Err(LmError::Load("core ai package missing".to_owned()));
    }
    ikari_lm::reranker::load_core_ai_child(model, package, &dir, compute, later)
}

#[cfg(not(all(feature = "reranker", target_os = "macos")))]
fn load_core_ai(
    _model: &'static ModelSpec,
    _package: &'static CoreAiPackage,
    _compute: ComputeUnits,
    _container: io::Result<Option<PathBuf>>,
    _later: LaterLoad,
) -> Result<(Box<dyn ChildScorer>, ReadyInfo), LmError> {
    Err(LmError::Load(CORE_AI_NOT_BUILT.to_owned()))
}

#[cfg(all(feature = "reranker", target_os = "macos"))]
fn device_arch() -> Result<String, LmError> {
    ikari_lm::reranker::device_arch()
}

#[cfg(not(all(feature = "reranker", target_os = "macos")))]
fn device_arch() -> Result<String, LmError> {
    Err(LmError::Load(CORE_AI_NOT_BUILT.to_owned()))
}
