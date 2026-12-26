//! テスト用の偽の `ikari-lm-host`（モデルなし）。配布物には入れない。
//!
//! 引数は本物と同じ（`--model <パス> --gpu on|off|cpu`）。`--model` のファイルを「台本」として読む（`key=value` の行）。
//! 表のモデルの子に見立てるときは、`--model <台本>` に `--preset <ID> --compute <装置> --form <形>` を足す（試験が包みの
//! シェルで足す）。このとき装置は `--compute` に従う（neural-engine・gpu は速い装置、cpu は CPU）。
//! テストは、次に起動する子の挙動を `<台本のパス>.next` に書いて変えられる（あれば台本より優先する）。台本そのものは、
//! エンジンが照合したモデルとして開いたまま持つので（Windows は書き込みの共有なし）、書き換えない。
//!
//!   load=fail              読み込みの失敗を返して終わる
//!   ready=never            Ready を出さずに止まる
//!   ready_delay_ms=N       Ready の前に N ms 待つ
//!   version=N              Ready の版を N にする
//!   gpu=fallback           `--gpu on` のとき、GPU で読めず CPU で読み直したことにする
//!   gpu=unused             `--gpu on` でも、装置を CPU と報告する（GPU のない機械）
//!   device=unknown         装置を `Unknown` と報告する（実際の装置を判定しない今の reranker の子）
//!   die_on_gpu=1           `--gpu on` のとき、最初の要求で（答えずに）終わる（GPU のドライバで落ちる子）
//!   delay_ms=N             採点 1 回に N ms かける
//!   delay_steps=N          `delay_ms` を N 個の区切り（decode に見立てる）に分け、区切りで取り消しの印を見る（既定 1）
//!   exit_after=N           N 回答えたあと、次の要求で（答えずに）終わる
//!   hang_after=N           N 回答えたあと、次の要求で（答えずに）止まる
//!   garbage_after=N        N 回答えたあと、次の要求に壊れた枠を返す
//!   fail_infer=1           すべての要求に採点の失敗を返す（子は生きたまま）
//!   nll.<表記>=<数>        その表記の NLL（なければ表記の文字数）
//!   later=fail             Ready のあと、後の形の読み込みの失敗（`Failed { id: 0, kind: Load }`）を知らせる
//!   later=never            後の形の読み込みの知らせを出さない（`Loaded` が来ない子）
//!   later_delay_ms=N       後の形の読み込みの知らせを、Ready から N ms あとに出す（既定はすぐ）
//!   not_ready=<理由>       すべての要求に `NotReady`（loading / too_long / load_failed）を返す
//!   idle_flood_after=N     N 回目の答えのあと、要求を待たずに大きな枠を書き続ける（unix。書けた枠の数を `<台本>.flood` に書く）
//!   loaded_flood_after=N   N 回答えたあと、次の要求で、答えずに `Loaded` を書き続ける（締め切りを止めさせない子）
//!
//! `--gpu off` で起動したときは装置を CPU と報告する（`--gpu on` は GPU）。
//! 要求が来たときに `<台本のパス>.die` があれば、答えずに終わる（動いている子を、テストが外から落とす）。
//! 起動のたびに、`<台本のパス>.starts` に `--gpu` の値（`on` / `off` / `cpu`）を 1 行足す（テストが、起動の回数と引数を見る）。
//! 表のモデルの子では、`--compute` の値（`neural-engine` / `gpu` / `cpu`）を足す。
//! 要求のたびに、`<台本のパス>.inputs` に入力の種類を 1 行足す（`prompt`、または `raw <左文脈の文字数> <読み>`）。

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use ikari_lm::host::cage::{ComputeUnits, ModelFormKind};
use ikari_lm::host::proto::{NotReadyReason, Reply, ScoreInput, write_frame};
use ikari_lm::host::{
    ARG_COMPUTE, ARG_FORM, ARG_GPU, ARG_GPU_ON, ARG_MODEL, ARG_PRESET, ChildScoreError,
    ChildScorer, LaterLoad, ReadyInfo, serve_child,
};
use ikari_lm::{CancelToken, GpuState, LmDevice};

const NLL_PREFIX: &str = "nll.";
const DIE_SUFFIX: &str = ".die";
const STARTS_SUFFIX: &str = ".starts";
const NEXT_SUFFIX: &str = ".next";
const INPUTS_SUFFIX: &str = ".inputs";
const FLOOD_SUFFIX: &str = ".flood";
/// `idle_flood_after` の枠の点の数（1 枚がパイプの容量に近い大きさになるように）
#[cfg(unix)]
const FLOOD_SCORES: usize = 8192;
/// `idle_flood_after` の、答えを書き終えるまでの待ち
#[cfg(unix)]
const FLOOD_DELAY: Duration = Duration::from_millis(100);
const TRACE_DIR_ENV: &str = "IKARI_LM_HOST_FAKE_TRACE_DIR";
const INFERENCE_STARTED: &str = "inference-started";
const INFERENCE_COMPLETED: &str = "inference-completed";
const INFERENCE_CANCELLED: &str = "inference-cancelled";
const INFERENCE_HOLD: &str = "inference-hold";
const HOLD_POLL: Duration = Duration::from_millis(2);
const FOREVER: Duration = Duration::from_secs(3600);

#[derive(Default)]
struct Script {
    kv: HashMap<String, String>,
}

impl Script {
    fn read(path: &PathBuf) -> Script {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let kv = text
            .lines()
            .filter_map(|l| l.split_once('='))
            .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
            .collect();
        Script { kv }
    }

    fn is(&self, key: &str, value: &str) -> bool {
        self.kv.get(key).is_some_and(|v| v == value)
    }

    fn number(&self, key: &str) -> Option<u64> {
        self.kv.get(key).and_then(|v| v.parse().ok())
    }
}

struct FakeScorer {
    script: Script,
    inputs: PathBuf,
    flood: PathBuf,
    die_flag: PathBuf,
    /// `--gpu on` で起動し、台本が `die_on_gpu=1`
    die_now: bool,
    trace_dir: Option<PathBuf>,
    answered: u64,
}

impl FakeScorer {
    fn reached(&self, key: &str) -> bool {
        self.script.number(key).is_some_and(|n| self.answered >= n)
    }

    fn record_inference(&self, event: &str) {
        let Some(dir) = &self.trace_dir else {
            return;
        };
        let path = dir.join(event);
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .unwrap_or_else(|error| panic!("{} を開けません: {error}", path.display()));
        writeln!(file, "1")
            .unwrap_or_else(|error| panic!("{} に書けません: {error}", path.display()));
        file.flush()
            .unwrap_or_else(|error| panic!("{} を flush できません: {error}", path.display()));
    }

    fn is_held(&self) -> bool {
        self.trace_dir
            .as_ref()
            .is_some_and(|dir| dir.join(INFERENCE_HOLD).exists())
    }
}

impl ChildScorer for FakeScorer {
    fn score(
        &mut self,
        input: &ScoreInput,
        candidates: &[String],
        cancel: &CancelToken,
    ) -> Result<Vec<f32>, ChildScoreError> {
        let line = match input {
            ScoreInput::Prompt(_) => "prompt".to_owned(),
            ScoreInput::Raw { left, reading } => format!("raw {} {reading}", left.chars().count()),
        };
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.inputs)
        {
            let _ = writeln!(f, "{line}");
        }
        if self.die_now || self.die_flag.exists() || self.reached("exit_after") {
            std::process::exit(1);
        }
        if self.reached("hang_after") {
            thread::sleep(FOREVER);
        }
        if self.reached("garbage_after") {
            let mut out = std::io::stdout().lock();
            let _ = write_frame(&mut out, &[0x00, 0x01, 0x02]);
            let _ = out.flush();
            thread::sleep(FOREVER);
        }
        if self.reached("loaded_flood_after") {
            let mut out = std::io::stdout().lock();
            let frame = Reply::Loaded.encode();
            while write_frame(&mut out, &frame).is_ok() && out.flush().is_ok() {}
            std::process::exit(1);
        }
        self.record_inference(INFERENCE_STARTED);
        while self.is_held() {
            if cancel.is_cancelled() {
                self.record_inference(INFERENCE_CANCELLED);
                return Err(ChildScoreError::Cancelled);
            }
            thread::sleep(HOLD_POLL);
        }
        if let Some(ms) = self.script.number("delay_ms") {
            let steps = self.script.number("delay_steps").unwrap_or(1).max(1);
            for _ in 0..steps {
                if cancel.is_cancelled() {
                    self.record_inference(INFERENCE_CANCELLED);
                    return Err(ChildScoreError::Cancelled);
                }
                thread::sleep(Duration::from_millis(ms / steps));
            }
        }
        if self.script.is("fail_infer", "1") {
            return Err(ChildScoreError::Inference("fake failure".to_owned()));
        }
        if let Some(reason) = self.script.kv.get("not_ready").and_then(|r| not_ready(r)) {
            return Err(ChildScoreError::NotReady(reason));
        }
        self.answered += 1;
        if self.script.number("idle_flood_after") == Some(self.answered) {
            flood_idle(self.flood.clone());
        }
        let scores = candidates
            .iter()
            .map(|c| {
                self.script
                    .kv
                    .get(&format!("{NLL_PREFIX}{c}"))
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(c.chars().count() as f32)
            })
            .collect();
        self.record_inference(INFERENCE_COMPLETED);
        Ok(scores)
    }
}

/// 要求を待たずに、取り決めの外の大きな枠を標準出力に書き続ける（本体は標準出力の錠を持ったままなので、fd 1 に
/// 直に書く）。書けた枠の数を `count` に書く
#[cfg(unix)]
fn flood_idle(count: PathBuf) {
    use std::os::fd::FromRawFd;
    thread::spawn(move || {
        thread::sleep(FLOOD_DELAY);
        // SAFETY: fd 1 はこのプロセスの間開いている。ManuallyDrop で閉じない
        let mut out = std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(1) });
        let frame = Reply::Scores {
            id: u64::MAX,
            nll: vec![0.0; FLOOD_SCORES],
        }
        .encode();
        let mut written = 0u64;
        while write_frame(&mut *out, &frame).is_ok() {
            written += 1;
            let _ = std::fs::write(&count, written.to_string());
        }
    });
}

#[cfg(not(unix))]
fn flood_idle(_count: PathBuf) {}

fn not_ready(word: &str) -> Option<NotReadyReason> {
    match word {
        "loading" => Some(NotReadyReason::Loading),
        "too_long" => Some(NotReadyReason::TooLong),
        "load_failed" => Some(NotReadyReason::LoadFailed),
        _ => None,
    }
}

/// 後の形の読み込みの知らせを、台本どおりに出す
fn finish_later(script: &Script, later: LaterLoad) {
    if script.is("later", "never") {
        // 知らせを出さずに持ち続ける（捨てると失敗の知らせになる）
        thread::spawn(move || {
            let _later = later;
            thread::sleep(FOREVER);
        });
        return;
    }
    let loaded = !script.is("later", "fail");
    match script.number("later_delay_ms") {
        Some(ms) => {
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(ms));
                later.done(loaded);
            });
        }
        None => later.done(loaded),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value_of = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let Some(model) = value_of(ARG_MODEL).map(PathBuf::from) else {
        return ExitCode::from(2);
    };
    // 表のモデルの子に見立てるときは、装置を `--compute` から取る
    let compute = value_of(ARG_PRESET)
        .and(value_of(ARG_COMPUTE))
        .and_then(|w| ComputeUnits::from_word(&w));
    let form = value_of(ARG_FORM).and_then(|w| ModelFormKind::from_word(&w));
    let gpu_arg = match compute {
        Some(units) => units.word().to_owned(),
        None => value_of(ARG_GPU).unwrap_or_default(),
    };
    let gpu_on = match compute {
        Some(units) => units != ComputeUnits::Cpu,
        None => gpu_arg == ARG_GPU_ON,
    };
    let next = {
        let mut path = model.clone().into_os_string();
        path.push(NEXT_SUFFIX);
        PathBuf::from(path)
    };
    let script = Script::read(if next.exists() { &next } else { &model });
    let die_flag = {
        let mut path = model.clone().into_os_string();
        path.push(DIE_SUFFIX);
        PathBuf::from(path)
    };
    let trace_dir = std::env::var_os(TRACE_DIR_ENV).map(PathBuf::from);
    let inputs = {
        let mut path = model.clone().into_os_string();
        path.push(INPUTS_SUFFIX);
        PathBuf::from(path)
    };
    let flood = {
        let mut path = model.clone().into_os_string();
        path.push(FLOOD_SUFFIX);
        PathBuf::from(path)
    };
    let mut starts = model.clone().into_os_string();
    starts.push(STARTS_SUFFIX);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(starts)
    {
        let _ = writeln!(f, "{gpu_arg}");
    }

    if script.is("ready", "never") {
        thread::sleep(FOREVER);
    }
    if let Some(ms) = script.number("ready_delay_ms") {
        thread::sleep(Duration::from_millis(ms));
    }
    if let Some(version) = script.number("version") {
        let ready = Reply::Ready {
            version: version as u16,
            requested: ComputeUnits::Cpu,
            device: LmDevice::Cpu,
            gpu: GpuState::NotBuilt,
            devices: "cpu".to_owned(),
            form: None,
        };
        let _ = write_frame(&mut std::io::stdout().lock(), &ready.encode());
        thread::sleep(FOREVER);
    }

    let die_now = gpu_on && script.is("die_on_gpu", "1");
    let load = move |later: LaterLoad| {
        if script.is("load", "fail") {
            return Err(ikari_lm::LmError::Load("fake load failure".to_owned()));
        }
        let fallback = gpu_on && (script.is("gpu", "fallback") || script.is("gpu", "unused"));
        let load_failed = gpu_on && script.is("gpu", "fallback");
        let fast = match compute {
            Some(ComputeUnits::NeuralEngine) => LmDevice::NeuralEngine,
            _ => LmDevice::Gpu,
        };
        let info = ReadyInfo {
            requested: match compute {
                Some(units) => units,
                None if gpu_on => ComputeUnits::Gpu,
                None => ComputeUnits::Cpu,
            },
            device: if script.is("device", "unknown") {
                LmDevice::Unknown
            } else if gpu_on && !fallback {
                fast
            } else {
                LmDevice::Cpu
            },
            gpu: match (gpu_on, fallback) {
                (true, true) if load_failed => GpuState::FallbackLoadFailed,
                (true, true) => GpuState::NoGpu,
                (true, false) => GpuState::On,
                (false, _) => GpuState::OffSetting,
            },
            devices: "cpu,fake:Gpu".to_owned(),
            form,
        };
        finish_later(&script, later);
        let scorer = FakeScorer {
            script,
            inputs: inputs.clone(),
            flood: flood.clone(),
            die_flag,
            die_now,
            trace_dir: trace_dir.clone(),
            answered: 0,
        };
        Ok((Box::new(scorer) as Box<dyn ChildScorer>, info))
    };
    match serve_child(std::io::stdin(), std::io::stdout().lock(), load, || {
        std::process::exit(0)
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}
