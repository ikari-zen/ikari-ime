//! 親（エンジン）の側。子を起動して採点を頼む `LmScorer` と、それを作る `LmLoader`。
//!
//! 役割の分け方:
//! - [`HostScorer`] は、子 1 つの一生。子が死んだ・固まった・壊れた返事をしたら、子を回収して `alive() == false` になる。
//!   `LmRanker` のワーカーはそれを捨て、次の要求で loader を呼ぶ。
//! - loader（[`host_loader`]）は、子を起動して `Ready` を待つ。起動し直すか諦めるかは [`HostHealth`] が数える。
//!
//! 断念の前の試し直し（2026-11-15 ユーザー決定）: gguf（zenz。開発用）の子だけ。GPU を使ってよい設定で、連続失敗が
//! 上限に達したら、すぐには諦めず、数を 0 に戻して、以後の子を CPU だけ（`--gpu cpu`）で起動する。CPU の子でも上限に
//! 達したら諦める。子が「GPU に載せていない」と知らせていたとき（GPU のない機械、設定がオフ）は、試し直さずに諦める。
//! 表のモデル（製品の reranker）の子は、上限に達したら CPU の子で試し直さずに諦める（LM なし、辞書の順。ユーザー決定）。
//!
//! 数えるもの（連続失敗）: 起動できない、`Ready` が締め切りまでに来ない、版が違う、読み込みの失敗、
//! 子が終わった、返事が締め切りまでに来ない、壊れた返事。採点が 1 回成功したら 0 に戻す。
//! 数えないもの: 子が生きていて返した 1 件の採点の失敗（`Failed(Inference)`。長すぎるプロンプトなど、入力で決まる。
//! 同じプロセスで動かすときも、数えるだけで何もしない）。取り消し（ADR 0074。打っているだけで起きる）。
//!
//! 檻（ADR 0072 §3・§4）: 呼び出し側が [`HostCage`] で、モデルの出どころに合わせて選ぶ。プリセット（sha256 を表で
//! 確かめたもの）は段 1 か、段 2 を優先して張れなければ段 1 に落とす（`box=low` がログに出る）。自由指定のモデルは
//! 段 2 だけで、張れなければ起動せず失敗に数える（LM なし）。段 2 から段 1 に落とすときは、モデルに足した段 2 の
//! 許可を外してから起動する（許可が残ると、低い整合性の子は読めない。ADR 0072 §12.5）。開発用のビルド（`dev-knobs`）の
//! Windows だけ、環境変数（`placement::CAGE_ENV`）で上書きできる（VM での計測。#424）。
//!
//! 形（ADR 0091 §3。表のモデルの子だけ）: `core-ai` か `core-ml` かは、子を起こす前に [`form`] の規則で選ぶ。`core-ai` の
//! 子の失敗は [`HostHealth::record_core_ai_failure`] で数え、上限に達したら、諦める代わりに `core-ml` に替える。
//!
//! 取り消し（ADR 0074 §3.1）: 返事を待つ間に印が立ったら、`Cancel { id }` を書き込みのスレッドに渡し、子の返事を
//! 待たずに `Cancelled` で戻る。取り消した id は覚えておき、あとで届いたその返事は読み捨てる。

mod form;

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::cancel::CancelToken;
use crate::error::LmError;
use ikari_resource::ModelSpec;

use crate::host::cage::{
    CageRefused, CageReply, ComputeUnits, ModelForm, ModelFormKind, arch_probe_child_args,
    preset_child_args,
};
use crate::host::launch::HostLauncher;
use crate::host::model::ModelHandle;
use crate::host::os::{self, Cage, CageState, CageTarget, ChildProc};
use crate::host::proto::{
    FailKind, LoadFailReason, MAX_FRAME_BYTES, PROTOCOL_VERSION, Reply, Request, ScoreInput,
    read_frame, write_frame,
};
use crate::host::{ARG_GPU, ARG_GPU_CPU, ARG_GPU_OFF, ARG_GPU_ON, ARG_MODEL};
use crate::placement::{self, GpuState};
use crate::prompt::tail_chars;
use crate::scorer::{LmDevice, LmLoader, LmScorer, NormalizedRaw, RAW_UNSUPPORTED};

use form::{FormFallback, FormHealth, ProbeBusy, current_macos};

/// 仮置き（計測で決めた値ではない。ADR 0060 Q4 の (3)）: 起動から `Ready` までの上限。
/// モデルの読み込みを含む。N150 の VM の Vulkan で読み込みが約 12 秒だった（ADR 0059）ので、それより十分長くする。
/// 既存の `warm_up` の待ちの上限（60 秒）に合わせた
const DEFAULT_READY_DEADLINE: Duration = Duration::from_secs(60);
/// 仮置き（同上）: 採点 1 回（書き込みから返事まで）の上限。固まった子を見つけるためのもので、変換の待ち
/// （`LmRankerConfig::budget`。300ms まで）とは別。N150 の VM の Vulkan で最初の 1 回が約 6 秒だった（ADR 0059）ので、
/// それより十分長くする
const DEFAULT_REQUEST_DEADLINE: Duration = Duration::from_secs(30);
/// 仮置き（同上）: 連続でこの回数失敗したら、子の起動を諦める。gguf の子で GPU を使う設定では、GPU の子でこの回数、
/// そのあと CPU の子でこの回数（合わせて 2 倍）
const DEFAULT_MAX_FAILURES: u32 = 3;
/// 諦めてから、失敗の数えを作り直して LM を試し直すまでの間隔（#743。ADR 0089 §8.3）。
/// 暫定。測って決める（`docs/unmeasured-values.md`）
const GAVE_UP_RETRY_INTERVAL: Duration = Duration::from_secs(10 * 60);
/// 暫定（ADR 0089 §8.3 の (2)、§11。S2 の実測で改める）: 全部の形（L・XL）の読み込みの上限。reranker だけが使う
/// （zenz の子は `Ready` の時点で読み込みが済んでいる）。S1 の参考値は全部で 80〜100 秒
const DEFAULT_FULL_LOAD_DEADLINE: Duration = Duration::from_secs(300);

/// 仮置き（計測で決めた値ではない）: 機種の語を返すだけの子（モデルを読まない）の返事を待つ上限
const ARCH_PROBE_DEADLINE: Duration = Duration::from_secs(5);

/// 檻役の口が無いときに `lm_load` のログへ足す固定の語
const NO_CAGE_NOTE: &str = "host_no_cage=1";

/// 子 → 親の受け口に溜める枠の上限。取り決めでは、待っている返事は今の要求の 1 枚と、`Loaded`（または
/// `Failed { id: 0 }`）と、取り消した要求の遅れた返事だけなので、小さくてよい（計測で決めた値ではない）
const REPLY_QUEUE_BOUND: usize = 4;

/// 取り消して返事をまだ読んでいない要求の数の上限。健全な子は取り消した要求にも返事をするので、数件を超えて
/// たまるのは、子が詰まっている印（これを超えたら子を回収する。計測で決めた値ではない）
const MAX_ABANDONED: usize = 64;

/// 1 件の要求で子に送る枠の上限（`Score` と `Cancel`）
const FRAMES_PER_REQUEST: usize = 2;
/// 親 → 子の送り口に溜める枠の上限。[`MAX_ABANDONED`] から決まる（新しく選んだ値ではない）: 読んでから返事をする子なら、
/// 残るのは、返事のない要求（取り消した分と今の 1 件）の枠と、返事の済んだ要求の `Cancel` 1 枚まで。越えるのは、
/// 子が入力を読んでいない印
const SEND_QUEUE_BOUND: usize = FRAMES_PER_REQUEST * (MAX_ABANDONED + 1) + 1;

const READER_THREAD_NAME: &str = "ikari-lm-host-read";
const WRITER_THREAD_NAME: &str = "ikari-lm-host-write";
/// ログに出すデバイスの要約の上限（バイト）と、通す文字。子から来た文字列をそのままログに書かない（NFR-19）
const MAX_DEVICES_BYTES: usize = 128;
const INVALID_DEVICES: &str = "invalid";

/// 締め切りと、諦めるまでの回数
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostLimits {
    /// 起動から `Ready`（モデルの読み込みが済んだ。reranker は M の形。ADR 0089 §8.3 の (1)）までの上限
    pub ready_deadline: Duration,
    /// 起動から全部の形の読み込みが済む（`Reply::Loaded`）までの上限（reranker だけ。ADR 0089 §8.3 の (2)）。
    /// 越えたら、L の読み込みの失敗（`Failed { id: 0, kind: Load }`）と同じに扱う（子を起こし直し、成功で戻らない数に
    /// 数える。`HostHealth::record_load_failure`）。締め切りは採点の始めに見る
    pub full_load_deadline: Duration,
    /// 採点 1 回の上限（要求の書き込みと、返事の読みを含む）。取り消しが続いて 1 回ごとの待ちが短くても、子が何も
    /// 返さないまま待った時間の合計がこれを越えたら、同じく子を回収する
    pub request_deadline: Duration,
    /// 連続でこの回数失敗したら、以後は子を起動しない（1 以上）。gguf の子で GPU を使う設定では、先に CPU だけの
    /// 子に切り替えて、もう一度この回数まで試す（表のモデルの子は切り替えない）
    pub max_failures: u32,
}

impl Default for HostLimits {
    fn default() -> Self {
        Self {
            ready_deadline: DEFAULT_READY_DEADLINE,
            full_load_deadline: DEFAULT_FULL_LOAD_DEADLINE,
            request_deadline: DEFAULT_REQUEST_DEADLINE,
            max_failures: DEFAULT_MAX_FAILURES,
        }
    }
}

/// 子に読ませるモデル（ADR 0089 §8.1）
#[derive(Clone, Debug)]
pub enum HostModel {
    /// gguf（`lm-zenz`）。照合のときに開いたハンドル（FC-3。`model` の説明）。子には fd（檻役）かパス（直接）で渡す
    Gguf(ModelHandle),
    /// 表のモデル（製品の ikari-reranker）。エンジンは ID と装置だけを送り、ファイルを開かない。
    /// 起動は実装のレーン A が足す（今は読み込みの失敗を返す）
    Preset(&'static ModelSpec),
}

/// 子の起動のしかた
#[derive(Clone, Debug)]
pub struct HostSpec {
    /// 子の実行ファイル。絶対パスで渡す（PATH から探さない）
    pub program: PathBuf,
    pub model: HostModel,
    /// 計算の装置の要求（設定 `engine.lm_compute`。ADR 0089 §8.1、§8.6）。gguf（zenz）は `Gpu` を子の `--gpu on`、
    /// `Cpu` を `--gpu off` に写す（今までの `engine.lm_gpu` の `on` / `off` と同じ意味。`Cpu` でも Metal のビルドは
    /// GPU に載せる。`NeuralEngine` は `Gpu` と同じに扱う）
    pub compute: ComputeUnits,
    pub limits: HostLimits,
    /// 子にかける檻（モデルの出どころで選ぶ）
    pub cage: HostCage,
    /// だれが子を起動するか（OS と配置で選ぶ。ADR 0077。`launch` の説明）
    pub launcher: HostLauncher,
}

/// 子にかける檻の求め（ADR 0072 §4）
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HostCage {
    /// 段 1（プリセット。今の製品）
    #[default]
    Standard,
    /// 段 2 を優先し、張れなければ段 1 に落とす（プリセットだけに使う）
    PreferAppContainer,
    /// 段 2 だけ。張れなければ起動しない（自由指定のモデル。ADR 0072 Q1）
    RequireAppContainer,
}

impl HostCage {
    /// 開発用の上書きの語（`placement::CAGE_ENV` の値）
    #[cfg_attr(not(all(feature = "dev-knobs", windows)), allow(dead_code))]
    fn parse_override(value: &str) -> Option<HostCage> {
        match value {
            "standard" => Some(HostCage::Standard),
            "prefer" => Some(HostCage::PreferAppContainer),
            "appcontainer" => Some(HostCage::RequireAppContainer),
            _ => None,
        }
    }
}

/// 子の様子（数だけ）。loader と scorer が書き、エンジンのログとテストが読む
#[derive(Debug)]
pub struct HostHealth {
    max_failures: u32,
    consecutive_failures: AtomicU32,
    spawns: AtomicU64,
    /// 上限で CPU だけの子に切り替えるか（gguf の子で、`HostSpec::compute` が `Cpu` でない。[`HostSpec::cpu_retry`]）
    use_gpu: bool,
    /// 以後は CPU だけで起動する。子が GPU での読み込みに失敗して CPU で読み直した（ADR 0059 §2.4 と同じ扱い）か、
    /// GPU を使う子が連続で失敗して上限に達した
    gpu_failed: AtomicBool,
    /// GPU を求めて起動した gguf の子が、GPU に載せていないと知らせた（GPU がない、
    /// 環境変数でオフ。[`accel_unused`]）。CPU で試し直しても同じなので、上限に達したら諦める
    gpu_unused: AtomicBool,
    /// 今の子の pid（いなければ 0）
    child_id: AtomicU32,
    /// 最後に起動した子の檻（`CageState::ALL` の番号）
    cage: AtomicU8,
    /// 檻役の口が無くて起動しなかった（ADR 0077 §3.3 の「檻なし」。失敗には数えない）
    no_cage: AtomicBool,
    /// 後の形（L）の読み込みの失敗の数（ADR 0089 §8.3 の (2)）。M の採点の成功では戻らない
    /// （戻すと、M が動く子を起こし直すたびに L で落ちて、いつまでも諦めない）
    load_failures: AtomicU32,
    /// 檻役が写しを用意できないと答えた（`CageReply::ModelUnavailable`）。装置を替えても直らないので、
    /// 試し直さずに諦める（§8.3 の作り直しの時まで）
    model_unavailable: AtomicBool,
    /// 表のモデルの子の、全部の形の読み込みの決着（[`FullLoad`]）。数と、最後の決着の語の番号と、起動からの時間
    full_loads: AtomicU64,
    last_full_load: AtomicU8,
    last_full_load_micros: AtomicU64,
    /// モデルの形（ADR 0091 §3。表のモデルの子だけが使う）
    form: FormHealth,
    /// 失敗の数が上限に達して諦めた時刻（#743。復帰の間隔の起点。戻したら None）
    gave_up_at: Mutex<Option<Instant>>,
    /// 時間がたって数えを作り直した回数（[`Self::recover_if_due`]）
    recoveries: AtomicU32,
}

/// `core-ai` の子の失敗の種類（ADR 0091 §3 の規則の 1〜3）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CoreAiFailure {
    /// 読めない・`Ready` の前に落ちた（1 回で替える）
    Load(FormFallback),
    /// 時間切れ（間隔を空ける。上限で替える）
    Timeout,
    /// 子を起動できない（上限で替える）
    Spawn,
    /// 採点の誤り、採点の間に子が落ちた・壊れた返事（上限で替える）
    Score,
}

/// 表のモデルの子の、全部の形（L まで）の読み込みの決着（自己診断のログの `lm_full_load`。ADR 0089 §8.3 の (2)）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FullLoadOutcome {
    /// `Loaded` が届いた
    Loaded,
    /// `Failed { id: 0, kind: Load }` が届いた
    Failed,
    /// 全部の読み込みの締め切りを越えた
    Deadline,
}

impl FullLoadOutcome {
    const ALL: [FullLoadOutcome; 3] = [Self::Loaded, Self::Failed, Self::Deadline];

    /// ログの固定の語
    pub fn word(self) -> &'static str {
        match self {
            Self::Loaded => "loaded",
            Self::Failed => "failed",
            Self::Deadline => "deadline",
        }
    }
}

/// 最後の決着（[`HostHealth::full_load`]）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FullLoad {
    /// 決着の通し番号（1 から。変わったら新しい決着）
    pub seq: u64,
    pub outcome: FullLoadOutcome,
    /// 子の起動から決着までの時間（マイクロ秒。締め切りのときは、越えたと気づいた時点）
    pub micros: u64,
}

impl HostHealth {
    fn new(max_failures: u32, use_gpu: bool) -> Self {
        Self {
            max_failures: max_failures.max(1),
            consecutive_failures: AtomicU32::new(0),
            spawns: AtomicU64::new(0),
            use_gpu,
            gpu_failed: AtomicBool::new(false),
            gpu_unused: AtomicBool::new(false),
            child_id: AtomicU32::new(0),
            cage: AtomicU8::new(cage_index(CageState::Unknown)),
            no_cage: AtomicBool::new(false),
            load_failures: AtomicU32::new(0),
            model_unavailable: AtomicBool::new(false),
            full_loads: AtomicU64::new(0),
            last_full_load: AtomicU8::new(0),
            last_full_load_micros: AtomicU64::new(0),
            form: FormHealth::new(current_macos()),
            gave_up_at: Mutex::new(None),
            recoveries: AtomicU32::new(0),
        }
    }

    /// 失敗の数で諦めた（モデルを用意できないのは含めない）
    fn gave_up_by_failures(&self) -> bool {
        self.consecutive_failures() >= self.max_failures
            || self.load_failures.load(Ordering::Acquire) >= self.max_failures
    }

    /// 諦めた時刻を覚える（最初の 1 回だけ）
    fn stamp_give_up(&self, now: Instant) {
        if self.gave_up_by_failures() {
            let mut at = self.gave_up_at.lock().unwrap_or_else(|e| e.into_inner());
            at.get_or_insert(now);
        }
    }

    /// 失敗の数で諦めてから [`GAVE_UP_RETRY_INTERVAL`] がたっていたら、数えを作り直して `true`（#743）。
    /// 作り直しは [`Self::reset`] と同じ。モデルを用意できないと断られた諦めは、時間では戻さない。
    /// 時刻は呼び出し側が渡す（試験で時計を進めるため）。作り直したあとに再び失敗が重なれば、また諦める
    fn recover_if_due(&self, now: Instant) -> bool {
        if self.model_unavailable.load(Ordering::Acquire) || !self.gave_up_by_failures() {
            return false;
        }
        let due = {
            let mut at = self.gave_up_at.lock().unwrap_or_else(|e| e.into_inner());
            match *at {
                Some(t) if now.saturating_duration_since(t) >= GAVE_UP_RETRY_INTERVAL => {
                    *at = None;
                    true
                }
                Some(_) => false,
                None => {
                    // 数えを直接動かして諦めた（起点が無い）ときは、今を起点にする
                    *at = Some(now);
                    false
                }
            }
        };
        if due {
            self.reset();
            self.recoveries.fetch_add(1, Ordering::AcqRel);
        }
        due
    }

    /// 時間がたって数えを作り直した回数
    pub fn recoveries(&self) -> u32 {
        self.recoveries.load(Ordering::Acquire)
    }

    /// 今の子が読んだモデルの形（子がいない・gguf は None。ADR 0091 §10.2）
    pub fn form(&self) -> Option<ModelFormKind> {
        self.form.in_use()
    }

    /// `core-ai` から `core-ml` に落ちた理由の固定の語（落ちていなければ None。ADR 0091 §3）。
    /// `unreadable`・`golden-mismatch`・`too-slow`・`child-exited`・`score-timeout`・`score-failed`
    pub fn form_fallback(&self) -> Option<&'static str> {
        self.form.fallback().map(FormFallback::word)
    }

    /// この機械の機種の語（検査を通ったもの。まだ調べていない・分からないときは None）
    pub fn arch(&self) -> Option<String> {
        self.form.arch()
    }

    /// Core AI の組が置いてあるか（まだ分からなければ None）
    pub fn core_ai_present(&self) -> Option<bool> {
        self.form.package_present()
    }

    /// `core-ai` の子の失敗を数える（ADR 0091 §3）。替えるときは、二つの数を戻す
    fn record_core_ai_failure(&self, failure: CoreAiFailure) {
        if failure == CoreAiFailure::Timeout {
            self.form.hold_off(Instant::now());
        }
        let reason = match failure {
            CoreAiFailure::Load(reason) => reason,
            _ => {
                let failures = self.consecutive_failures.fetch_add(1, Ordering::AcqRel) + 1;
                if failures < self.max_failures {
                    return;
                }
                match failure {
                    CoreAiFailure::Timeout => FormFallback::ScoreTimeout,
                    CoreAiFailure::Spawn => FormFallback::ChildExited,
                    _ => FormFallback::ScoreFailed,
                }
            }
        };
        self.form.fall_back(reason);
        self.consecutive_failures.store(0, Ordering::Release);
        self.load_failures.store(0, Ordering::Release);
    }

    /// 表のモデルの子の、最後の全部の読み込みの決着（無ければ None。zenz の子は記録しない）
    pub fn full_load(&self) -> Option<FullLoad> {
        let seq = self.full_loads.load(Ordering::Acquire);
        if seq == 0 {
            return None;
        }
        let outcome =
            *FullLoadOutcome::ALL.get(usize::from(self.last_full_load.load(Ordering::Acquire)))?;
        Some(FullLoad {
            seq,
            outcome,
            micros: self.last_full_load_micros.load(Ordering::Acquire),
        })
    }

    /// 決着を記録する（LM のワーカーのスレッドだけが呼ぶ。読み手は数の変化で新しい決着を知る）
    fn record_full_load(&self, outcome: FullLoadOutcome, since_spawn: Duration) {
        let index = FullLoadOutcome::ALL
            .iter()
            .position(|o| *o == outcome)
            .and_then(|i| u8::try_from(i).ok())
            .unwrap_or(0);
        self.last_full_load.store(index, Ordering::Release);
        self.last_full_load_micros.store(
            u64::try_from(since_spawn.as_micros()).unwrap_or(u64::MAX),
            Ordering::Release,
        );
        self.full_loads.fetch_add(1, Ordering::AcqRel);
    }

    /// 檻役の口が無くて、子を起動しなかった状態か（口が届けば戻る）
    pub fn no_cage(&self) -> bool {
        self.no_cage.load(Ordering::Acquire)
    }

    /// 最後に起動した子の檻
    pub(crate) fn cage(&self) -> CageState {
        let i = usize::from(self.cage.load(Ordering::Acquire));
        CageState::ALL.get(i).copied().unwrap_or(CageState::Unknown)
    }

    fn set_cage(&self, cage: CageState) {
        self.cage.store(cage_index(cage), Ordering::Release);
    }

    /// 以後の子を CPU だけで起動する状態か（GPU の子の読み込みの失敗、または連続失敗のあと）
    pub fn gpu_disabled(&self) -> bool {
        self.gpu_failed.load(Ordering::Acquire)
    }

    /// もう子を起動しない状態か（エンジンを起動し直すまで続く）。連続失敗か L の読み込みの失敗が上限に達した、
    /// または檻役がモデルを用意できないと答えた
    pub fn gave_up(&self) -> bool {
        self.consecutive_failures() >= self.max_failures
            || self.load_failures.load(Ordering::Acquire) >= self.max_failures
            || self.model_unavailable.load(Ordering::Acquire)
    }

    pub fn consecutive_failures(&self) -> u32 {
        self.consecutive_failures.load(Ordering::Acquire)
    }

    /// 後の形（L）の読み込みの失敗の数（ADR 0089 §8.3 の (2)。採点の成功では戻らない）
    pub fn load_failures(&self) -> u32 {
        self.load_failures.load(Ordering::Acquire)
    }

    /// 檻役が写しを用意できないと答えて諦めたか（`CageReply::ModelUnavailable`）。エンジン（レーン B）は、これで
    /// 諦めた理由を見分けて `HelloReply.lm_failure = LM_FAILURE_MODEL_UNAVAILABLE` を入れる
    pub fn model_unavailable(&self) -> bool {
        self.model_unavailable.load(Ordering::Acquire)
    }

    /// 数え（連続失敗、L の読み込みの失敗、モデルを用意できない）を戻して、また子を起動できるようにする。
    /// 呼ぶのはエンジン（レーン B）: ADR 0089 §8.3 の作り直しのとき、`engine.lm_compute` を切り替えたとき。
    /// `core-ml` に落ちた理由は戻さない（ADR 0091 §3。戻すのは [`Self::core_ai_replaced`]。組が無いという答えは戻し、`core-ai` をもう一度試す）。
    /// 時間がたったら戻すか（とその間隔）は決まっていない（値は計測で決める）。CPU だけの子への切り替え
    /// （[`Self::gpu_disabled`]）と、装置に載せていない印は戻さない（装置を替えるなら、新しい `HostSpec` で
    /// `host_loader` を作り直す）
    pub fn reset(&self) {
        self.consecutive_failures.store(0, Ordering::Release);
        self.load_failures.store(0, Ordering::Release);
        self.model_unavailable.store(false, Ordering::Release);
        *self.gave_up_at.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.form.reset();
    }

    /// 利用者の操作で Core AI の組を置き直せた（檻役が全ファイルを照らして置いた）: `core-ml` に落ちた理由を捨て、
    /// 次の要求で `core-ai` を試す（ADR 0091 §3）。失敗の数えは [`Self::reset`] で戻す
    pub fn core_ai_replaced(&self) {
        self.form.package_replaced();
    }

    /// 子を起動しようとした回数（起動に失敗したものも含む）
    pub fn spawns(&self) -> u64 {
        self.spawns.load(Ordering::Acquire)
    }

    /// 今の子の pid
    pub fn child_id(&self) -> Option<u32> {
        match self.child_id.load(Ordering::Acquire) {
            0 => None,
            id => Some(id),
        }
    }

    /// `lm_load` のログに足す固定の語（数だけ）
    pub fn log_note(&self) -> String {
        let note = format!(
            "host=on host_spawns={} host_failures={} host_gave_up={} host_gpu_off={} box={} \
             host_load_failures={} host_model_unavailable={}",
            self.spawns(),
            self.consecutive_failures(),
            u8::from(self.gave_up()),
            u8::from(self.gpu_disabled()),
            self.cage().word(),
            self.load_failures(),
            u8::from(self.model_unavailable()),
        );
        let note = match self.recoveries() {
            0 => note,
            n => format!("{note} host_recoveries={n} host_recovery_reason=interval"),
        };
        let note = match self.form.log_note() {
            Some(form) => format!("{note} {form}"),
            None => note,
        };
        if self.no_cage() {
            format!("{note} {NO_CAGE_NOTE}")
        } else {
            note
        }
    }

    /// 失敗を 1 つ数える。gguf の GPU の子で上限に達したら、諦める前に、CPU だけの子に切り替えて数を戻す。
    /// 呼ぶのは LM のワーカーのスレッドだけ（同時には呼ばれない）
    fn record_failure(&self) {
        self.count(&self.consecutive_failures);
    }

    /// 後の形（L）の読み込みの失敗を 1 つ数える（`Failed { id: 0, kind: Load }`、または全部の読み込みの締め切りを
    /// 越えた。ADR 0089 §8.3 の (2)）。数え方は [`Self::record_failure`] と同じ（gguf の GPU の子は、上限で CPU だけの子に
    /// 切り替える）だが、採点の成功では戻らない。子を起こし直すのは呼び出し側
    fn record_load_failure(&self) {
        self.count(&self.load_failures);
    }

    /// 檻役が写しを用意できないと答えた（`CageReply::ModelUnavailable`）。装置の試し直しに流さず、諦める
    fn record_model_unavailable(&self) {
        self.model_unavailable.store(true, Ordering::Release);
    }

    fn count(&self, counter: &AtomicU32) {
        let failures = counter.fetch_add(1, Ordering::AcqRel) + 1;
        let gpu_in_use = self.use_gpu
            && !self.gpu_failed.load(Ordering::Acquire)
            && !self.gpu_unused.load(Ordering::Acquire);
        if failures >= self.max_failures && gpu_in_use {
            // CPU だけの子に切り替えて、もう一度上限まで試す（gguf の子だけ）。どちらの数で上限に達しても、
            // 二つの数をともに戻す（片方だけ戻すと、もう片方の残りで CPU の子を試す前に諦めてしまう）
            self.gpu_failed.store(true, Ordering::Release);
            self.consecutive_failures.store(0, Ordering::Release);
            self.load_failures.store(0, Ordering::Release);
        } else {
            self.stamp_give_up(Instant::now());
        }
    }

    fn record_success(&self) {
        self.consecutive_failures.store(0, Ordering::Release);
    }
}

fn cage_index(cage: CageState) -> u8 {
    CageState::ALL
        .iter()
        .position(|c| *c == cage)
        .and_then(|i| u8::try_from(i).ok())
        .unwrap_or(0)
}

/// 子にかける檻の求め（`spec.cage`。開発用のビルドの Windows だけ、環境変数で上書きできる）
fn cage_for(spec: &HostSpec) -> HostCage {
    #[cfg(all(feature = "dev-knobs", windows))]
    if let Some(cage) = std::env::var(placement::CAGE_ENV)
        .ok()
        .and_then(|v| HostCage::parse_override(&v))
    {
        return cage;
    }
    spec.cage
}

/// 求めた速い装置（`asked`。CPU を求めた・CPU に切り替えたあとは None）に、子が載せていないか。
/// 載せていなければ、CPU で試し直しても同じなので、上限で切り替えずに諦める（`HostHealth.gpu_unused`）
fn accel_unused(asked: Option<LmDevice>, got: LmDevice) -> bool {
    asked.is_some_and(|want| got != want)
}

impl HostSpec {
    /// CPU の子への切り替えのために、実際の装置と比べる速い装置（gguf の子で GPU を使ってよいときだけ。
    /// `NeuralEngine` も GPU に写す）。表のモデルの子は切り替えないので比べない（実際の装置は今は `Unknown`）
    fn requested_accel(&self) -> Option<LmDevice> {
        self.cpu_retry().then_some(LmDevice::Gpu)
    }

    /// 上限で CPU だけの子に切り替えるか（gguf（zenz。開発用）の子で、GPU を使ってよい設定のときだけ。
    /// 表のモデルの子は切り替えずに諦める）
    fn cpu_retry(&self) -> bool {
        matches!(self.model, HostModel::Gguf(_)) && self.gguf_uses_gpu()
    }

    /// gguf（zenz）の子に GPU を使ってよいと伝えるか（`compute` の説明）
    fn gguf_uses_gpu(&self) -> bool {
        self.compute != ComputeUnits::Cpu
    }
}

/// 檻の求めに合わせて子を起動する（このファイルの先頭の説明）。表のモデル（`CageTarget::Preset`）は檻役か直接の起動だけ
/// （モデルのファイルを開かないので、段 2 の許可の出し入れは無い。直接の起動は開発と試験）
fn spawn_caged(
    spec: &HostSpec,
    target: CageTarget<'_>,
    args: &[OsString],
) -> std::io::Result<(ChildProc, os::ToChild, os::FromChild)> {
    // 檻役に頼む（macOS の段 2。ADR 0077）
    if let HostLauncher::Cage(slot) = &spec.launcher {
        return os::spawn_via_cage(slot, target, args, cage_for(spec));
    }
    let CageTarget::Gguf(model) = target else {
        return os::spawn(&spec.program, args, Cage::Standard);
    };
    // 同梱の場所のモデルは、許可を足さずに読める（足す権限も無い。`ModelHandle::needs_cage_grant`）
    let grant = model.needs_cage_grant();
    let container = Cage::AppContainer {
        readable: grant.then(|| model.path()),
    };
    match cage_for(spec) {
        HostCage::Standard => os::spawn(&spec.program, args, Cage::Standard),
        HostCage::RequireAppContainer => os::spawn(&spec.program, args, container),
        HostCage::PreferAppContainer => match os::spawn(&spec.program, args, container) {
            Ok(child) => Ok(child),
            Err(_) => {
                // 許可を外せなくても段 1 を試す（読めなければ、読み込みの失敗に数えられる）
                if grant {
                    let _ = os::revoke_cage_read(model.path());
                }
                os::spawn(&spec.program, args, Cage::Standard)
            }
        },
    }
}

/// 起動の口が檻役で、その口がまだ（または、もう）無いか
fn cage_missing(launcher: &HostLauncher) -> bool {
    matches!(launcher, HostLauncher::Cage(slot) if slot.current().is_none())
}

/// 子を起動して採点を頼む loader（`LmRanker::new` に渡す）と、子の様子。
/// 子は、loader が呼ばれたとき（最初の要求、アイドルの解放のあと、子が死んだあと）に起動する。
pub fn host_loader(spec: HostSpec) -> (LmLoader, Arc<HostHealth>) {
    let health = Arc::new(HostHealth::new(spec.limits.max_failures, spec.cpu_retry()));
    (loader_with(spec, Arc::clone(&health)), health)
}

fn loader_with(spec: HostSpec, health: Arc<HostHealth>) -> LmLoader {
    Arc::new(move || {
        let was_core_ml_only = health.form.core_ml_only();
        let mut started = HostScorer::start(&spec, &health);
        // `core-ai` の起動で `core-ml` に替わったら、その場で `core-ml` の子を起こす（次の要求まで待たせない。
        // 時間切れで替わったときは、間隔を空けるので、ここでは起動しない）
        if started.is_err() && !was_core_ml_only && health.form.core_ml_only() {
            started = HostScorer::start(&spec, &health);
        }
        Ok(Box::new(started?) as Box<dyn LmScorer>)
    })
}

/// 機種の語を返すだけの子を起こして、語を受ける（ADR 0091 §3。検査は受けた側の [`form`]）。分からなければ `Ok(None)`。
/// 檻役が忙しいだけ（ほかの子がいる、組の出し入れの途中）なら `Err`
fn probe_arch(spec: &HostSpec) -> Result<Option<String>, ProbeBusy> {
    let live = spawn_caged(spec, CageTarget::ArchProbe, &arch_probe_child_args())
        .map_err(SpawnFailure::of)
        .and_then(Live::attach);
    // 語を受けたら（受けられなくても）、`live` を捨てて子を回収する。檻役の子は、回収の返事を待ってから戻るので、
    // このあとの起動は `busy` にならない
    match live {
        Ok(live) => Ok(match live.recv(ARCH_PROBE_DEADLINE) {
            Ok(Reply::Arch { word }) => Some(word),
            _ => None,
        }),
        Err(SpawnFailure::Busy) => Err(ProbeBusy),
        Err(_) => Ok(None),
    }
}

/// 読み取りのスレッドと、取り消しの合図から、待っている側へ
enum Incoming {
    Reply(Reply),
    /// 読めない枠が来た（読み取りのスレッドは終わる）
    Malformed,
    /// 子の出力が閉じた
    Closed,
    /// 要求 `id` の待ちの間に、取り消しの印が立った
    Cancelled(u64),
}

/// 返事を待った結果の失敗
enum RecvError {
    Timeout,
    /// 子が終わった（出力が閉じた）
    Closed,
    Malformed,
}

impl RecvError {
    fn word(&self) -> &'static str {
        match self {
            RecvError::Timeout => "deadline",
            RecvError::Closed => "child exited",
            RecvError::Malformed => "malformed reply",
        }
    }
}

/// 子を起動できなかった理由
enum SpawnFailure {
    /// 檻役が写しを用意できないと答えた（`CageReply::ModelUnavailable`。試し直さない）
    ModelUnavailable,
    /// 檻役が、ほかの子が生きているので今は起こせないと答えた（`CageReply::Busy`）。子の失敗ではないので数えず、
    /// 次の要求でまた起こす（檻役の口が無いときと同じ）
    Busy,
    Other(String),
}

impl SpawnFailure {
    fn of(e: std::io::Error) -> SpawnFailure {
        match CageRefused::of(&e) {
            Some(CageRefused {
                reply: Some(CageReply::ModelUnavailable),
            }) => SpawnFailure::ModelUnavailable,
            Some(CageRefused {
                reply: Some(CageReply::Busy),
            }) => SpawnFailure::Busy,
            _ => SpawnFailure::Other(format!("spawn: {e}")),
        }
    }
}

/// 生きている子と、そのパイプ。捨てると子を kill して wait する（`ChildProc` の Drop）。
/// 書き込みのスレッドは送り口が閉じて、読み取りのスレッドは子の出力が閉じて終わる。
struct Live {
    // 宣言順 = drop 順。先に子を回収すると、パイプが閉じて 2 つのスレッドが終わる
    proc: ChildProc,
    to_child: SyncSender<Vec<u8>>,
    from_child: Receiver<Incoming>,
    /// 取り消しの合図で、待っている受け口を起こすための送り口。これを持つので、子の出力が閉じたことは
    /// 読み取りのスレッドが `Incoming::Closed` で知らせる。満杯なら送らない（待つ側が印を見る）
    wake: SyncSender<Incoming>,
}

impl Live {
    /// `args` は子の引数（gguf は `--model <パス> --gpu <語>`、表のモデルは [`preset_child_args`]）
    fn spawn(
        spec: &HostSpec,
        target: CageTarget<'_>,
        args: &[OsString],
        health: &HostHealth,
    ) -> Result<Live, SpawnFailure> {
        let spawned = spawn_caged(spec, target, args).map_err(SpawnFailure::of)?;
        health.set_cage(spawned.0.cage());
        Live::attach(spawned)
    }

    /// 起動した子のパイプに、読み書きのスレッドを付ける
    fn attach(
        (proc, mut stdin, mut stdout): (ChildProc, os::ToChild, os::FromChild),
    ) -> Result<Live, SpawnFailure> {
        // パイプの読み書きには締め切りがないので、スレッドに任せて、チャネルの `recv_timeout` で待つ。
        // 書き込みが詰まっても（子が読まない）、返事が来ないので要求の締め切りで気づき、子を kill する。
        // 上限つき: 採点の無い間は誰も読まないので、上限が無いと、枠を書き続ける子が親のメモリを使い切れる。
        // 満杯なら読み取りのスレッドが止まり、子の書き込みはパイプで詰まる（次の要求で取り決めの外の枠に気づいて捨てる）
        let (reply_tx, from_child) = mpsc::sync_channel::<Incoming>(REPLY_QUEUE_BOUND);
        let wake = reply_tx.clone();
        let reader = thread::Builder::new()
            .name(READER_THREAD_NAME.to_owned())
            .spawn(move || {
                while let Ok(Some(frame)) = read_frame(&mut stdout) {
                    let Ok(reply) = Reply::decode(&frame) else {
                        let _ = reply_tx.send(Incoming::Malformed);
                        return;
                    };
                    if reply_tx.send(Incoming::Reply(reply)).is_err() {
                        return;
                    }
                }
                let _ = reply_tx.send(Incoming::Closed);
            });
        // 送り口の上限は、正常な子では満杯にならない大きさにする（#296。上限 1 だと、書き込みのスレッドが `Cancel` を
        // 取り出す前に次の `Score` を送ると満杯になり、生きている子を kill していた）。返事をしない子は、要求の締め切り
        // （取り消した要求の待ちも合わせて見る）か、返事のない取り消しの数の上限で先に気づく。満杯は入力を読まない子で、
        // どちらも子を回収する（枠はそこで捨てる）
        let (to_child, frames) = mpsc::sync_channel::<Vec<u8>>(SEND_QUEUE_BOUND);
        let writer = thread::Builder::new()
            .name(WRITER_THREAD_NAME.to_owned())
            .spawn(move || {
                for frame in frames {
                    if write_frame(&mut stdin, &frame).is_err() {
                        return;
                    }
                }
            });
        // スレッドを作れなかったときは、`proc` の Drop が子を回収する
        if reader.is_err() || writer.is_err() {
            return Err(SpawnFailure::Other("io thread".to_owned()));
        }
        Ok(Live {
            proc,
            to_child,
            from_child,
            wake,
        })
    }

    /// 子の返事か、取り消しの合図を待つ。取り消しの合図は `Ok(Err(番号))`
    fn recv_any(&self, deadline: Duration) -> Result<Result<Reply, u64>, RecvError> {
        match self.from_child.recv_timeout(deadline) {
            Ok(Incoming::Reply(reply)) => Ok(Ok(reply)),
            Ok(Incoming::Cancelled(id)) => Ok(Err(id)),
            Ok(Incoming::Malformed) => Err(RecvError::Malformed),
            Ok(Incoming::Closed) | Err(RecvTimeoutError::Disconnected) => Err(RecvError::Closed),
            Err(RecvTimeoutError::Timeout) => Err(RecvError::Timeout),
        }
    }

    /// 届いている返事を待たずに 1 つ取る（無ければ None）。取り消しの合図は読み捨てる
    fn try_recv(&self) -> Result<Option<Reply>, RecvError> {
        loop {
            match self.from_child.try_recv() {
                Ok(Incoming::Reply(reply)) => return Ok(Some(reply)),
                Ok(Incoming::Cancelled(_)) => {}
                Ok(Incoming::Malformed) => return Err(RecvError::Malformed),
                Ok(Incoming::Closed) | Err(mpsc::TryRecvError::Disconnected) => {
                    return Err(RecvError::Closed);
                }
                Err(mpsc::TryRecvError::Empty) => return Ok(None),
            }
        }
    }

    /// 子の返事を待つ（`Ready` を待つとき。取り消しの合図は来ない）
    fn recv(&self, deadline: Duration) -> Result<Reply, RecvError> {
        let until = Instant::now() + deadline;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            if let Ok(reply) = self.recv_any(left)? {
                return Ok(reply);
            }
        }
    }
}

/// 子 1 つに採点を頼む `LmScorer`
struct HostScorer {
    /// 子が死んだ・回収したあとは None
    live: Option<Live>,
    health: Arc<HostHealth>,
    /// 読んだモデルの形（gguf は None）
    form: Option<ModelFormKind>,
    device: LmDevice,
    request_deadline: Duration,
    /// 全部の形の読み込み（`Reply::Loaded`）を待つ締め切り（ADR 0089 §8.3 の (2)）。届いたら None
    full_load_until: Option<Instant>,
    /// 子の採点の失敗（`Failed { kind: Inference }`）を、子の失敗に数える（表のモデルの子。Core ML の誤りや
    /// 有限でない点は壊れたモデルか装置の印。ADR 0089 §8.2 の 5）。zenz の子は数えない（今までどおり）
    counts_inference_failures: bool,
    /// 子を起こした時刻（全部の読み込みの決着の時間を測る）
    spawned_at: Instant,
    /// 生の入力（`ScoreInput::Raw`）で送る左文脈の末尾の文字数（表の reranker の `left_send_chars`。ADR 0089 §8.2 の 1）。
    /// None は生の入力を受けない子（zenz）
    raw_left_chars: Option<usize>,
    next_id: u64,
    /// 取り消して、返事をまだ読んでいない id（届いたら読み捨てる）
    abandoned: HashSet<u64>,
    /// 子が要求に何も返さないまま、取り消した要求を待った時間の合計（要求の無い間は数えない。返事が届いたら 0）。
    /// 1 回の待ちと同じ締め切り（`request_deadline`）で見る
    silent: Duration,
}

impl HostScorer {
    /// 子を起動して `Ready` を待つ。諦めたあとは、起動せずに失敗を返す
    fn start(spec: &HostSpec, health: &Arc<HostHealth>) -> Result<HostScorer, LmError> {
        if health.gave_up() && !health.recover_if_due(Instant::now()) {
            return Err(LmError::Load("lm host gave up".to_owned()));
        }
        // 檻役の口が無いときは、段 1 に落とさず、起動しない（ADR 0077 §6）。口が来るのを待つ状態で、
        // 子の失敗ではないので数えない（数えると、口が届く前に断念してしまう）
        if cage_missing(&spec.launcher) {
            health.no_cage.store(true, Ordering::Release);
            return Err(LmError::Load("lm host: no cage".to_owned()));
        }
        health.no_cage.store(false, Ordering::Release);
        // `core-ai` の時間切れのあとは、間隔を空ける（ADR 0091 §8）。子の失敗ではないので数えない
        if health.form.holding_off(Instant::now()) {
            return Err(LmError::Load("lm host: holding off".to_owned()));
        }
        let form = match &spec.model {
            HostModel::Gguf(_) => None,
            HostModel::Preset(model) => {
                // 忙しいだけなら数えない。次の要求でまた調べる（`SpawnFailure::Busy` と同じ）
                let form = health
                    .form
                    .pick(model, spec.compute, || probe_arch(spec))
                    .map_err(|ProbeBusy| LmError::Load("lm host: cage busy".to_owned()))?;
                Some(form)
            }
        };
        let kind = form.map(ModelForm::kind);
        let core_ai = kind == Some(ModelFormKind::CoreAi);
        health.spawns.fetch_add(1, Ordering::AcqRel);
        // 失敗を数える。`core-ai` の子は、失敗の種類で数え方が違う
        let failed_as = |what: &str, failure: CoreAiFailure| {
            if core_ai {
                health.record_core_ai_failure(failure);
            } else {
                health.record_failure();
            }
            LmError::Load(format!("lm host: {what}"))
        };
        let failed = |what: &str| failed_as(what, CoreAiFailure::Load(FormFallback::ChildExited));
        let use_gpu = spec.gguf_uses_gpu();
        let gpu_was_disabled = spec.cpu_retry() && health.gpu_disabled();
        let spawned = match &spec.model {
            HostModel::Gguf(model) => {
                let gpu_arg = match (use_gpu, gpu_was_disabled) {
                    (true, false) => ARG_GPU_ON,
                    (true, true) => ARG_GPU_CPU,
                    (false, _) => ARG_GPU_OFF,
                };
                let args: [OsString; 4] = [
                    ARG_MODEL.into(),
                    model.path().as_os_str().to_owned(),
                    ARG_GPU.into(),
                    gpu_arg.into(),
                ];
                Live::spawn(spec, CageTarget::Gguf(model), &args, health)
            }
            // 表のモデル（ADR 0089 §8.1）: ID と装置だけを送る。装置は設定のまま（CPU の子に切り替えない）
            HostModel::Preset(model) => {
                let form = form.unwrap_or(ModelForm::CoreMl);
                let args = preset_child_args(model, spec.compute, form);
                Live::spawn(
                    spec,
                    CageTarget::Preset(model, spec.compute, form),
                    &args,
                    health,
                )
            }
        };
        let live = spawned.map_err(|e| match e {
            // `core-ai` の組が無い・照合に落ちた。`core-ml` の写しは別なので、諦めずに `core-ml` で起こす
            SpawnFailure::ModelUnavailable if core_ai => {
                health.form.package_missing();
                LmError::Load("lm host: core ai package unavailable".to_owned())
            }
            SpawnFailure::ModelUnavailable => {
                health.record_model_unavailable();
                LmError::Load("lm host: model unavailable".to_owned())
            }
            SpawnFailure::Busy => LmError::Load("lm host: cage busy".to_owned()),
            SpawnFailure::Other(e) => failed_as(&e, CoreAiFailure::Spawn),
        })?;
        let spawned_at = Instant::now();
        // ここから先の失敗では、`live` を捨てて子を回収する
        match live.recv(spec.limits.ready_deadline) {
            // `requested`（子が受けた装置）は読まない。画面の「要求した装置」はエンジンの設定値から入れる
            // （`proto::Reply::Ready` の説明）。子の報せと設定が食い違うかのログはレーン A が足す
            Ok(Reply::Ready {
                version: PROTOCOL_VERSION,
                form: got,
                ..
            }) if core_ai && got != kind => Err(failed("form mismatch")),
            Ok(Reply::Ready {
                version: PROTOCOL_VERSION,
                device,
                gpu,
                devices,
                ..
            }) => {
                if gpu == GpuState::FallbackLoadFailed && spec.cpu_retry() {
                    health.gpu_failed.store(true, Ordering::Release);
                }
                // 求めた装置と実際の装置の一致で見る（gguf の子だけ。`requested_accel` の説明）
                let asked = if gpu_was_disabled {
                    None
                } else {
                    spec.requested_accel()
                };
                if accel_unused(asked, device) {
                    health.gpu_unused.store(true, Ordering::Release);
                }
                // 同じプロセスで読んだときと同じ記録を残す（`lm_load` のログ、ADR 0061 の表示が読む）
                placement::set_devices(sanitize_devices(&devices));
                placement::set_gpu(if gpu_was_disabled {
                    GpuState::OffAfterFailure
                } else {
                    gpu
                });
                health.child_id.store(live.proc.id(), Ordering::Release);
                health.form.set_in_use(kind);
                Ok(HostScorer {
                    live: Some(live),
                    health: Arc::clone(health),
                    form: kind,
                    device,
                    request_deadline: spec.limits.request_deadline,
                    full_load_until: Some(spawned_at + spec.limits.full_load_deadline),
                    counts_inference_failures: matches!(spec.model, HostModel::Preset(_)),
                    spawned_at,
                    raw_left_chars: raw_left_chars(&spec.model),
                    next_id: 0,
                    abandoned: HashSet::new(),
                    silent: Duration::ZERO,
                })
            }
            Ok(Reply::Ready { .. }) => Err(failed("protocol version mismatch")),
            Ok(Reply::Failed {
                kind: FailKind::Load(reason),
                ..
            }) => Err(failed_as(
                "model load failed",
                CoreAiFailure::Load(FormFallback::Load(reason)),
            )),
            Ok(_) => Err(failed("unexpected first reply")),
            // `Ready` が来ないのは、読み込みの確かめの採点が列で待たされている場合があるので、時間切れに数える
            Err(e @ RecvError::Timeout) => Err(failed_as(e.word(), CoreAiFailure::Timeout)),
            Err(e) => Err(failed(e.word())),
        }
    }

    /// 子を回収して、連続失敗に数える
    fn fail(&mut self, what: &str) -> LmError {
        self.fail_as(what, CoreAiFailure::Score)
    }

    /// 返事を受けられなかった失敗
    fn fail_recv(&mut self, e: &RecvError) -> LmError {
        let failure = match e {
            RecvError::Timeout => CoreAiFailure::Timeout,
            // L の読み込みの間に落ちた（M の採点が通るたびに数が戻るので、数えずに 1 回で替える）
            RecvError::Closed if self.full_load_until.is_some() => {
                CoreAiFailure::Load(FormFallback::ChildExited)
            }
            RecvError::Closed | RecvError::Malformed => CoreAiFailure::Score,
        };
        self.fail_as(e.word(), failure)
    }

    /// `failure` は、`core-ai` の子の数え方だけに使う
    fn fail_as(&mut self, what: &str, failure: CoreAiFailure) -> LmError {
        self.drop_child();
        if self.form == Some(ModelFormKind::CoreAi) {
            self.health.record_core_ai_failure(failure);
        } else {
            self.health.record_failure();
        }
        LmError::Inference(format!("lm host: {what}"))
    }

    /// 取り消した要求を、返事を読み捨てる対象に足す。たまりすぎたら、子が詰まっているとして回収する
    fn abandon(&mut self, id: u64) -> Result<Vec<f32>, LmError> {
        self.abandoned.insert(id);
        if self.abandoned.len() > MAX_ABANDONED {
            return Err(self.fail_as("stalled", CoreAiFailure::Timeout));
        }
        Err(LmError::Cancelled)
    }

    fn drop_child(&mut self) {
        self.abandoned.clear();
        self.silent = Duration::ZERO;
        if self.live.take().is_some() {
            self.health.child_id.store(0, Ordering::Release);
            self.health.form.set_in_use(None);
        }
    }

    /// 後の形の読み込みの失敗（知らせ、または全部の読み込みの締め切りを越えた。ADR 0089 §8.3 の (2)）:
    /// 子を起こし直し、採点の成功で戻らない数に数える。この変換は LM なし
    /// （`core-ai` の子は、`reason` で `core-ml` に替える。ADR 0091 §3 の 1）
    fn later_load_failed(&mut self, outcome: FullLoadOutcome, reason: LoadFailReason) -> LmError {
        self.note_full_load(outcome);
        self.drop_child();
        if self.form == Some(ModelFormKind::CoreAi) {
            self.health
                .record_core_ai_failure(CoreAiFailure::Load(FormFallback::Load(reason)));
        } else {
            self.health.record_load_failure();
        }
        LmError::Inference("lm host: later load failed".to_owned())
    }

    /// 全部の読み込みの決着を記録する（表のモデルの子だけ。締め切りを止める）
    fn note_full_load(&mut self, outcome: FullLoadOutcome) {
        if self.full_load_until.take().is_some() && self.counts_inference_failures {
            self.health
                .record_full_load(outcome, self.spawned_at.elapsed());
        }
    }

    /// 採点の前に、届いている知らせ（`Loaded`、`Failed { id: 0, kind: Load }`）を読み、全部の読み込みの締め切りを
    /// 見る。締め切りは採点のときにだけ見る（採点の無い間に越えても、次の採点で同じに扱う）
    fn settle_later_load(&mut self) -> Result<(), LmError> {
        if self.full_load_until.is_none() {
            return Ok(());
        }
        loop {
            let Some(live) = self.live.as_ref() else {
                return Ok(());
            };
            match live.try_recv() {
                Ok(None) => break,
                Ok(Some(Reply::Loaded)) => {
                    self.note_full_load(FullLoadOutcome::Loaded);
                    return Ok(());
                }
                Ok(Some(Reply::Failed {
                    id: 0,
                    kind: FailKind::Load(reason),
                    ..
                })) => return Err(self.later_load_failed(FullLoadOutcome::Failed, reason)),
                // 取り消した要求の返事が遅れて届いた
                Ok(Some(
                    Reply::Scores { id: got, .. }
                    | Reply::Failed { id: got, .. }
                    | Reply::NotReady { id: got, .. },
                )) if self.abandoned.remove(&got) => self.silent = Duration::ZERO,
                Ok(Some(_)) => return Err(self.fail("unexpected reply")),
                Err(e) => return Err(self.fail_recv(&e)),
            }
        }
        if self
            .full_load_until
            .is_some_and(|until| Instant::now() >= until)
        {
            return Err(self.later_load_failed(FullLoadOutcome::Deadline, LoadFailReason::TooSlow));
        }
        Ok(())
    }
}

/// 表の reranker の子に送る左文脈の文字数（それ以外は None）
fn raw_left_chars(model: &HostModel) -> Option<usize> {
    match model {
        HostModel::Preset(spec) => match spec.profile {
            ikari_resource::ModelProfileKind::Reranker(p) => Some(p.left_send_chars),
            ikari_resource::ModelProfileKind::Zenz(_) => None,
        },
        HostModel::Gguf(_) => None,
    }
}

impl LmScorer for HostScorer {
    fn nll(
        &mut self,
        prompt: &str,
        candidates: &[String],
        cancel: &CancelToken,
    ) -> Result<Vec<f32>, LmError> {
        self.request(ScoreInput::Prompt(prompt.to_owned()), candidates, cancel)
    }

    /// 送る量を切るだけ（かなと左文脈の整えは子の中の reranker のコードが行う。エンジンに入れない。ADR 0089 §8.2 の 1）
    fn normalize_raw(
        &mut self,
        left_context: &str,
        reading: &str,
    ) -> Result<NormalizedRaw, LmError> {
        let Some(chars) = self.raw_left_chars else {
            return Err(LmError::Inference(RAW_UNSUPPORTED.to_owned()));
        };
        Ok(NormalizedRaw {
            left_context: tail_chars(left_context, chars).to_owned(),
            reading: reading.to_owned(),
        })
    }

    fn nll_raw(
        &mut self,
        input: &NormalizedRaw,
        candidates: &[String],
        cancel: &CancelToken,
    ) -> Result<Vec<f32>, LmError> {
        if self.raw_left_chars.is_none() {
            return Err(LmError::Inference(RAW_UNSUPPORTED.to_owned()));
        }
        // 空の読み・表記は子が採点しない（入力で決まる）。送らず、数えず、子もそのまま（この変換だけ LM なし）
        if input.reading.is_empty() || candidates.iter().any(String::is_empty) {
            return Err(LmError::NotReady);
        }
        let input = ScoreInput::Raw {
            left: input.left_context.clone(),
            reading: input.reading.clone(),
        };
        self.request(input, candidates, cancel)
    }

    fn device(&self) -> LmDevice {
        self.device
    }

    fn alive(&self) -> bool {
        self.live.is_some()
    }
}

impl HostScorer {
    /// 子に採点を 1 回頼んで、返事を待つ
    fn request(
        &mut self,
        input: ScoreInput,
        candidates: &[String],
        cancel: &CancelToken,
    ) -> Result<Vec<f32>, LmError> {
        if cancel.is_cancelled() {
            return Err(LmError::Cancelled);
        }
        self.settle_later_load()?;
        let Some(live) = self.live.as_ref() else {
            return Err(LmError::Inference("lm host: child is gone".to_owned()));
        };
        self.next_id += 1;
        let id = self.next_id;
        let frame = Request::Score {
            id,
            input,
            candidates: candidates.to_vec(),
        }
        .encode();
        // 大きすぎる要求は入力で決まる。子のせいではないので、送らず、数えない
        if frame.len() > MAX_FRAME_BYTES {
            return Err(LmError::NotReady);
        }
        match live.to_child.try_send(frame) {
            Ok(()) => {}
            // 子が入力を読んでいない（[`SEND_QUEUE_BOUND`]）
            Err(TrySendError::Full(_)) => {
                return Err(self.fail_as("stalled", CoreAiFailure::Timeout));
            }
            // 書き込みのスレッドが終わった（子のパイプが閉じた）
            Err(TrySendError::Disconnected(_)) => return Err(self.fail("write")),
        }
        // 待ちの間だけ: 印が立ったら子に `Cancel` を送り、この受け口を起こす。どちらも詰まらない送り方にする
        // （印を立てるのはエンジンの別のスレッド。子が届く前に終わっていれば、その返事を読み捨てる）
        let hook = {
            let to_child = live.to_child.clone();
            let wake = live.wake.clone();
            cancel.on_cancel(move || {
                // 満杯なら送らない（次の要求が満杯に気づいて、子を回収する）
                let _ = to_child.try_send(Request::Cancel { id }.encode());
                // 詰まらせない（満杯でも、待つ側は届いた物を読むたびに印を見る）
                let _ = wake.try_send(Incoming::Cancelled(id));
            })
        };
        let started = Instant::now();
        let until = started + self.request_deadline;
        let mut silent_since = started;
        let mut loaded_meanwhile = false;
        let outcome = loop {
            // 締め切りは毎回の頭で見る（届いている物があると、残り 0 の待ちでも返るので、待ちだけでは抜けない）
            let now = Instant::now();
            if now >= until {
                break Err(Some(RecvError::Timeout));
            }
            // 起こす合図は受け口が満杯だと届かないので、印も見る
            if cancel.is_cancelled() {
                break Err(None);
            }
            // 前の要求から何も返していない子は、その待ちも合わせて締め切りで見る。残りが 0 でも、届いている返事は読む
            let silent_until = silent_since + self.request_deadline.saturating_sub(self.silent);
            match live.recv_any(until.min(silent_until).saturating_duration_since(now)) {
                Ok(Err(got)) if got == id => break Err(None),
                // 前の要求の待ちの合図が遅れて届いた
                Ok(Err(_)) => {}
                // 全部の形の読み込みが済んだ（版 3）。締め切りを止める。来るのは 1 回だけなので、2 枚目と、
                // 締め切りを止めたあとの物は、下の `unexpected reply` で子を捨てる
                Ok(Ok(Reply::Loaded)) if !loaded_meanwhile && self.full_load_until.is_some() => {
                    loaded_meanwhile = true;
                }
                Ok(Ok(
                    Reply::Scores { id: got, .. }
                    | Reply::Failed { id: got, .. }
                    | Reply::NotReady { id: got, .. },
                )) if self.abandoned.remove(&got) => {
                    self.silent = Duration::ZERO;
                    silent_since = Instant::now();
                }
                Ok(Ok(reply)) => break Ok(reply),
                Err(e) => break Err(Some(e)),
            }
        };
        drop(hook);
        self.silent = match &outcome {
            Err(None) => self.silent + silent_since.elapsed(),
            _ => Duration::ZERO,
        };
        if loaded_meanwhile {
            self.note_full_load(FullLoadOutcome::Loaded);
        }
        match outcome {
            // 後の形（L）の読み込みの失敗の知らせ（版 3。`FailKind::Load` の説明）
            Ok(Reply::Failed {
                id: 0,
                kind: FailKind::Load(reason),
                ..
            }) => Err(self.later_load_failed(FullLoadOutcome::Failed, reason)),
            Ok(Reply::Scores { id: got, nll }) if got == id && nll.len() == candidates.len() => {
                self.health.record_success();
                Ok(nll)
            }
            // 表のモデルの子は、子を回収して数える（上限で諦める）
            Ok(Reply::Failed {
                id: got,
                kind: FailKind::Inference,
                ..
            }) if got == id && self.counts_inference_failures => Err(self.fail("inference")),
            Ok(Reply::Failed {
                id: got,
                kind: FailKind::Inference,
                message,
            }) if got == id => Err(LmError::Inference(message)),
            // その長さの形がまだ読み込み中（版 3。失敗に数えない。この変換は LM なし）
            Ok(Reply::NotReady { id: got, .. }) if got == id => Err(LmError::NotReady),
            // 子が先に気づいた（取り消しは失敗に数えない）
            Ok(Reply::Failed {
                id: got,
                kind: FailKind::Cancelled,
                ..
            }) if got == id => Err(LmError::Cancelled),
            Ok(_) => Err(self.fail("unexpected reply")),
            // 印が立った。子の返事は待たず、届いたら読み捨てる
            Err(None) => self.abandon(id),
            Err(Some(e)) => Err(self.fail_recv(&e)),
        }
    }
}

impl Drop for HostScorer {
    fn drop(&mut self) {
        self.drop_child();
    }
}

/// デバイスの要約を、ログに書いてよい形にする（英数字と `,:_-` だけ、[`MAX_DEVICES_BYTES`] まで）。
/// 外れていれば `invalid`
fn sanitize_devices(devices: &str) -> String {
    let ok = !devices.is_empty()
        && devices.len() <= MAX_DEVICES_BYTES
        && devices
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b',' | b':' | b'_' | b'-'));
    if ok {
        devices.to_owned()
    } else {
        INVALID_DEVICES.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::cage::CageSlot;

    #[test]
    fn the_cage_defaults_to_standard_and_parses_only_its_words() {
        assert_eq!(HostCage::default(), HostCage::Standard);
        assert_eq!(
            HostCage::parse_override("appcontainer"),
            Some(HostCage::RequireAppContainer)
        );
        assert_eq!(
            HostCage::parse_override("prefer"),
            Some(HostCage::PreferAppContainer)
        );
        assert_eq!(
            HostCage::parse_override("standard"),
            Some(HostCage::Standard)
        );
        assert_eq!(HostCage::parse_override("AppContainer"), None);
        assert_eq!(HostCage::parse_override(""), None);
    }

    #[test]
    fn defaults_are_the_provisional_values() {
        let l = HostLimits::default();
        assert_eq!(l.ready_deadline, Duration::from_secs(60));
        assert_eq!(l.request_deadline, Duration::from_secs(30));
        assert_eq!(l.max_failures, 3);
    }

    #[test]
    fn gives_up_then_recovers_after_the_interval_and_gives_up_again() {
        let h = HostHealth::new(2, false);
        let t0 = Instant::now();
        h.record_failure();
        h.record_failure();
        assert!(h.gave_up());
        // 間隔の前は戻らない
        assert!(!h.recover_if_due(t0 + GAVE_UP_RETRY_INTERVAL - Duration::from_secs(1)));
        assert!(h.gave_up());
        // 間隔がたったら戻る（理由と回数だけがログに出る）
        let t1 = t0 + GAVE_UP_RETRY_INTERVAL + Duration::from_secs(1);
        assert!(h.recover_if_due(t1));
        assert!(!h.gave_up());
        assert_eq!(h.recoveries(), 1);
        assert!(
            h.log_note()
                .contains("host_recoveries=1 host_recovery_reason=interval")
        );
        // 再び失敗が重なれば、また諦める。起点は新しく取り直す
        h.record_failure();
        h.record_failure();
        assert!(h.gave_up());
        // 起点は失敗を数えた実時刻なので、そのあとの時刻から間隔を測る
        let t2 = Instant::now();
        assert!(!h.recover_if_due(t2));
        assert!(h.recover_if_due(t2 + GAVE_UP_RETRY_INTERVAL + Duration::from_secs(1)));
        assert_eq!(h.recoveries(), 2);
    }

    #[test]
    fn load_failures_also_recover_but_model_unavailable_does_not() {
        let h = HostHealth::new(1, false);
        let t0 = Instant::now();
        h.record_load_failure();
        assert!(h.gave_up());
        assert!(h.recover_if_due(t0 + GAVE_UP_RETRY_INTERVAL * 2));
        h.record_model_unavailable();
        assert!(!h.recover_if_due(t0 + GAVE_UP_RETRY_INTERVAL * 5));
        assert!(h.gave_up());
    }

    #[test]
    fn health_gives_up_at_the_limit_and_recovers_on_success() {
        let h = HostHealth::new(2, false);
        assert!(!h.gave_up());
        h.record_failure();
        assert!(!h.gave_up());
        h.record_success();
        h.record_failure();
        h.record_failure();
        assert!(h.gave_up());
        assert_eq!(
            h.log_note(),
            "host=on host_spawns=0 host_failures=2 host_gave_up=1 host_gpu_off=0 box=unknown \
             host_load_failures=0 host_model_unavailable=0"
        );
    }

    #[test]
    fn a_gpu_child_that_keeps_failing_gets_a_cpu_retry_before_giving_up() {
        let h = HostHealth::new(2, true);
        h.record_failure();
        h.record_failure();
        // GPU の子で上限: 諦めずに、CPU だけに切り替えて数を戻す
        assert!(!h.gave_up());
        assert!(h.gpu_disabled());
        assert_eq!(h.consecutive_failures(), 0);
        h.record_failure();
        h.record_failure();
        assert!(h.gave_up());
    }

    #[test]
    fn no_cpu_retry_when_the_child_was_not_on_the_gpu() {
        let h = HostHealth::new(2, true);
        h.gpu_unused.store(true, Ordering::Release);
        h.record_failure();
        h.record_failure();
        assert!(h.gave_up());
        assert!(!h.gpu_disabled());
    }

    /// L の読み込みの失敗は、M の採点の成功で戻らない（ADR 0089 §8.3 の (2)）。GPU の子は CPU で試し直してから諦める
    #[test]
    fn later_load_failures_are_not_reset_by_success() {
        let h = HostHealth::new(2, true);
        h.record_load_failure();
        h.record_success();
        h.record_load_failure();
        assert!(h.gpu_disabled());
        assert!(!h.gave_up());
        h.record_load_failure();
        h.record_success();
        h.record_load_failure();
        assert!(h.gave_up());
        assert_eq!(h.consecutive_failures(), 0);
    }

    /// 檻役が写しを用意できないときは、装置を替えて試し直さず、その場で諦める。エンジンは理由を見分けられる
    #[test]
    fn an_unavailable_model_gives_up_without_a_device_retry() {
        let h = HostHealth::new(3, true);
        assert!(!h.model_unavailable());
        h.record_model_unavailable();
        assert!(h.gave_up());
        assert!(h.model_unavailable());
        assert!(!h.gpu_disabled());
        assert_eq!(h.consecutive_failures(), 0);
        assert!(h.log_note().contains("host_model_unavailable=1"));
    }

    /// CPU への切り替えでは、二つの数をともに戻す（片方の残りで CPU の子を試す前に諦めない）
    #[test]
    fn the_cpu_switch_resets_both_counts() {
        let h = HostHealth::new(2, true);
        h.record_failure();
        h.record_load_failure();
        h.record_load_failure();
        assert!(h.gpu_disabled());
        assert_eq!((h.consecutive_failures(), h.load_failures()), (0, 0));
        assert!(!h.gave_up());
        // 逆の向き（連続失敗の側で上限）でも、もう片方は残らない
        let h = HostHealth::new(2, true);
        h.record_load_failure();
        h.record_failure();
        h.record_failure();
        assert!(h.gpu_disabled());
        assert_eq!((h.consecutive_failures(), h.load_failures()), (0, 0));
    }

    /// 数えの作り直し: 三つの数を戻し、CPU への切り替えは戻さない
    #[test]
    fn reset_clears_the_counts_but_not_the_cpu_switch() {
        let h = HostHealth::new(1, true);
        h.record_failure();
        assert!(h.gpu_disabled());
        h.record_failure();
        h.record_load_failure();
        h.record_model_unavailable();
        assert!(h.gave_up());
        h.reset();
        assert!(!h.gave_up());
        assert_eq!((h.consecutive_failures(), h.load_failures()), (0, 0));
        assert!(!h.model_unavailable());
        assert!(h.gpu_disabled());
    }

    /// 求めた装置と実際の装置の一致で見る（gguf の子の CPU への切り替えの対象か）
    #[test]
    fn the_accelerator_is_unused_only_when_the_child_did_not_get_what_was_asked() {
        use LmDevice::{Cpu, Gpu, Unknown};
        assert!(!accel_unused(Some(Gpu), Gpu));
        assert!(accel_unused(Some(Gpu), Cpu));
        assert!(accel_unused(Some(Gpu), Unknown));
        assert!(!accel_unused(None, Cpu));
        assert!(!accel_unused(None, Unknown));
    }

    #[test]
    fn the_requested_accelerator_follows_the_model_and_the_setting() {
        let preset = |compute| HostSpec {
            model: HostModel::Preset(&ikari_resource::MODELS[0]),
            compute,
            ..spec_with(HostLauncher::Direct)
        };
        // 表のモデルの子は CPU の子に切り替えないので、装置を比べない
        for compute in [
            ComputeUnits::NeuralEngine,
            ComputeUnits::Gpu,
            ComputeUnits::Cpu,
        ] {
            assert_eq!(preset(compute).requested_accel(), None);
            assert!(!preset(compute).cpu_retry());
        }
        // gguf は Neural Engine を求めても GPU に写す
        let gguf = |compute| HostSpec {
            compute,
            ..spec_with(HostLauncher::Direct)
        };
        assert_eq!(
            gguf(ComputeUnits::NeuralEngine).requested_accel(),
            Some(LmDevice::Gpu)
        );
        assert_eq!(gguf(ComputeUnits::Cpu).requested_accel(), None);
        assert!(gguf(ComputeUnits::Gpu).cpu_retry());
        assert!(!gguf(ComputeUnits::Cpu).cpu_retry());
    }

    #[test]
    fn a_model_unavailable_refusal_is_told_apart_from_other_spawn_errors() {
        let unavailable = CageRefused {
            reply: Some(CageReply::ModelUnavailable),
        };
        assert!(matches!(
            SpawnFailure::of(unavailable.into_io()),
            SpawnFailure::ModelUnavailable
        ));
        for other in [
            CageRefused {
                reply: Some(CageReply::SpawnFailed),
            }
            .into_io(),
            CageRefused { reply: None }.into_io(),
            std::io::Error::other("model-unavailable"),
        ] {
            assert!(matches!(SpawnFailure::of(other), SpawnFailure::Other(_)));
        }
    }

    #[test]
    fn devices_from_the_child_are_checked_before_logging() {
        assert_eq!(
            sanitize_devices("cpu,vulkan:IntegratedGpu"),
            "cpu,vulkan:IntegratedGpu"
        );
        assert_eq!(sanitize_devices("cpu MTL0"), "invalid");
        assert_eq!(sanitize_devices("秘密"), "invalid");
        assert_eq!(sanitize_devices(""), "invalid");
        assert_eq!(sanitize_devices(&"a".repeat(129)), "invalid");
    }

    /// 子のいない採点役（送る前に返す道の試験）
    fn idle_scorer(raw_left_chars: Option<usize>) -> HostScorer {
        HostScorer {
            live: None,
            health: Arc::new(HostHealth::new(3, true)),
            form: None,
            device: LmDevice::Unknown,
            request_deadline: Duration::from_secs(1),
            full_load_until: None,
            counts_inference_failures: true,
            spawned_at: Instant::now(),
            raw_left_chars,
            next_id: 0,
            abandoned: HashSet::new(),
            silent: Duration::ZERO,
        }
    }

    /// 取り消した要求の返事が読まれないままたまり続けたら、子を回収して失敗に数える
    #[test]
    fn too_many_unanswered_cancelled_requests_drop_the_child() {
        let mut s = idle_scorer(None);
        for id in 1..=MAX_ABANDONED as u64 {
            assert_eq!(s.abandon(id), Err(LmError::Cancelled));
        }
        assert_eq!(s.health.consecutive_failures(), 0);
        assert!(matches!(
            s.abandon(MAX_ABANDONED as u64 + 1),
            Err(LmError::Inference(_))
        ));
        assert_eq!(s.health.consecutive_failures(), 1);
        assert!(s.abandoned.is_empty());
    }

    /// 返事をテストが決める採点役。子の代わりに、何もしないプロセスを置く
    #[cfg(unix)]
    struct Scripted {
        scorer: HostScorer,
        frames: Receiver<Vec<u8>>,
        replies: SyncSender<Incoming>,
    }

    #[cfg(unix)]
    impl Scripted {
        fn new(request_deadline: Duration) -> Scripted {
            let args = [OsString::from("600")];
            let (proc, _, _) =
                os::spawn(std::path::Path::new("/bin/sleep"), &args, Cage::Standard).unwrap();
            let (to_child, frames) = mpsc::sync_channel(SEND_QUEUE_BOUND);
            let (replies, from_child) = mpsc::sync_channel(REPLY_QUEUE_BOUND);
            let live = Live {
                proc,
                to_child,
                from_child,
                wake: replies.clone(),
            };
            let mut scorer = idle_scorer(None);
            scorer.live = Some(live);
            scorer.request_deadline = request_deadline;
            Scripted {
                scorer,
                frames,
                replies,
            }
        }

        /// 1 回頼み、枠が送られてから少し待って取り消す。返すのは、呼び出しにかかった時間（`silent` の増える量の上限）
        fn request_then_cancel(&mut self) -> Duration {
            const CANCEL_AFTER_MS: u64 = 20;
            while self.frames.try_recv().is_ok() {}
            let token = CancelToken::new();
            let started = Instant::now();
            thread::scope(|s| {
                let (frames, canceller) = (&mut self.frames, token.clone());
                s.spawn(move || {
                    let sent = frames.recv_timeout(ikari_testtime::scaled(Duration::from_secs(5)));
                    thread::sleep(ikari_testtime::ms(CANCEL_AFTER_MS));
                    canceller.cancel();
                    sent.expect("the request is sent");
                });
                let got = self.scorer.nll("p", &["良".to_owned()], &token);
                assert_eq!(got, Err(LmError::Cancelled));
            });
            started.elapsed()
        }
    }

    /// 返事のない待ちは足していき、要求の無い間は数えず、前の要求の返事が届いたら数え直す
    #[cfg(unix)]
    #[test]
    fn silent_time_adds_up_only_while_waiting_and_restarts_on_a_reply() {
        let mut s = Scripted::new(ikari_testtime::scaled(Duration::from_secs(60)));
        let first_call = s.request_then_cancel();
        let first = s.scorer.silent;
        assert!(first > Duration::ZERO && first <= first_call, "{first:?}");

        // 要求の無い間
        thread::sleep(ikari_testtime::ms(200));
        let second_call = s.request_then_cancel();
        let second = s.scorer.silent;
        assert!(second > first, "{first:?} {second:?}");
        assert!(
            second <= first + second_call,
            "{first:?} {second:?} {second_call:?}"
        );

        // 1 つめの要求の返事が遅れて届いた
        let late = Reply::Scores {
            id: 1,
            nll: vec![0.0],
        };
        s.replies.send(Incoming::Reply(late)).unwrap();
        let third_call = s.request_then_cancel();
        assert!(s.scorer.silent <= third_call, "{:?}", s.scorer.silent);
        assert_eq!(s.scorer.abandoned, HashSet::from([2, 3]));
        assert_eq!(s.scorer.health.consecutive_failures(), 0);
    }

    /// 待ちの合計が締め切りに達していたら、次の要求はすぐ失敗にして子を回収する。返事が届いていれば、それを先に読む
    #[cfg(unix)]
    #[test]
    fn a_used_up_silent_time_fails_the_next_request_unless_a_reply_has_arrived() {
        let deadline = ikari_testtime::scaled(Duration::from_secs(60));
        let request = |s: &mut Scripted| {
            s.scorer.next_id = 1;
            s.scorer.abandoned.insert(1);
            s.scorer.silent = deadline;
            s.scorer.nll("p", &["良".to_owned()], &CancelToken::new())
        };
        let mut answered = Scripted::new(deadline);
        for id in [1, 2] {
            let reply = Reply::Scores { id, nll: vec![0.0] };
            answered.replies.send(Incoming::Reply(reply)).unwrap();
        }
        assert_eq!(request(&mut answered), Ok(vec![0.0]));
        assert!(answered.scorer.alive());
        assert_eq!(answered.scorer.silent, Duration::ZERO);

        let mut quiet = Scripted::new(deadline);
        assert!(matches!(request(&mut quiet), Err(LmError::Inference(_))));
        assert!(!quiet.scorer.alive());
        assert_eq!(quiet.scorer.health.consecutive_failures(), 1);
    }

    /// 返事が届いていても、送った枠が読まれないままたまったら、子を回収して失敗に数える
    #[cfg(unix)]
    #[test]
    fn frames_left_unread_drop_the_child_even_if_replies_arrive() {
        let mut s = Scripted::new(ikari_testtime::scaled(Duration::from_secs(60)));
        let request = |s: &mut Scripted| s.scorer.nll("p", &["良".to_owned()], &CancelToken::new());
        for id in 1..=SEND_QUEUE_BOUND as u64 {
            let reply = Reply::Scores { id, nll: vec![0.0] };
            s.replies.send(Incoming::Reply(reply)).unwrap();
            assert_eq!(request(&mut s), Ok(vec![0.0]));
        }
        assert_eq!(s.scorer.health.consecutive_failures(), 0);
        assert!(matches!(request(&mut s), Err(LmError::Inference(_))));
        assert!(!s.scorer.alive());
        assert_eq!(s.scorer.health.consecutive_failures(), 1);
    }

    /// 起動した子の送り口は、子が標準入力を読まなければ、上限で満杯になる
    #[cfg(unix)]
    #[test]
    fn the_send_queue_of_a_child_that_never_reads_fills_up() {
        let args = [OsString::from("600")];
        let child = os::spawn(std::path::Path::new("/bin/sleep"), &args, Cage::Standard).unwrap();
        let live = Live::attach(child).unwrap_or_else(|_| panic!("attach"));
        // パイプに 1 枚も入りきらない大きさ。書き込みのスレッドは最初の 1 枚で止まる
        let frame = vec![0_u8; MAX_FRAME_BYTES];
        let sent = (0..=SEND_QUEUE_BOUND + 1)
            .take_while(|_| live.to_child.try_send(frame.clone()).is_ok())
            .count();
        // 書き込みのスレッドが 1 枚を取り出したあとなら、1 枚多く入る
        assert!(
            (SEND_QUEUE_BOUND..=SEND_QUEUE_BOUND + 1).contains(&sent),
            "{sent}"
        );
    }

    /// 返事のない取り消しが数の上限までたまり、枠が 1 枚も読まれていなくても、送り口は満杯にならない（#296）
    #[cfg(unix)]
    #[test]
    fn the_send_queue_holds_every_frame_of_the_allowed_unanswered_requests() {
        let mut s = Scripted::new(ikari_testtime::scaled(Duration::from_secs(60)));
        while s.scorer.abandoned.len() < MAX_ABANDONED {
            let token = CancelToken::new();
            thread::scope(|scope| {
                // 送る前に取り消されたら、たまった数に入らないので、もう一度頼む
                scope.spawn(|| {
                    thread::sleep(Duration::from_millis(1));
                    token.cancel();
                });
                let got = s.scorer.nll("p", &["良".to_owned()], &token);
                assert_eq!(got, Err(LmError::Cancelled));
            });
        }
        // 取り消した要求ごとに `Score` と `Cancel` の 2 枚が入る
        let queued = s.frames.try_iter().count();
        let most = FRAMES_PER_REQUEST * MAX_ABANDONED;
        assert_eq!(queued, most);
        // 返事の済んだ要求の `Cancel` と、今の要求の 2 枚が入る余りがある
        assert!(most + 1 + FRAMES_PER_REQUEST <= SEND_QUEUE_BOUND);
        assert!(s.scorer.alive());
        assert_eq!(s.scorer.health.consecutive_failures(), 0);
    }

    /// 空の読み・表記は送らず、子の失敗にも数えない
    #[test]
    fn an_empty_raw_input_is_not_sent_and_not_counted() {
        let mut s = idle_scorer(Some(128));
        let cancel = CancelToken::new();
        let raw = |reading: &str| NormalizedRaw {
            left_context: "文脈".to_owned(),
            reading: reading.to_owned(),
        };
        for (reading, cands) in [("", vec!["良".to_owned()]), ("よみ", vec![String::new()])] {
            assert_eq!(
                s.nll_raw(&raw(reading), &cands, &cancel),
                Err(LmError::NotReady)
            );
        }
        assert_eq!(s.health.consecutive_failures(), 0);
        // 空でなければ送ろうとする（子がいないので、ここでは子がいないという誤り）
        assert!(matches!(
            s.nll_raw(&raw("よみ"), &["良".to_owned()], &cancel),
            Err(LmError::Inference(_))
        ));
    }

    fn spec_with(launcher: HostLauncher) -> HostSpec {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.gguf");
        std::fs::write(&path, b"GGUF").unwrap();
        HostSpec {
            program: PathBuf::from("/nonexistent/ikari-lm-host"),
            model: HostModel::Gguf(ModelHandle::open(&path).unwrap()),
            compute: ComputeUnits::Cpu,
            limits: HostLimits::default(),
            cage: HostCage::Standard,
            launcher,
        }
    }

    #[test]
    fn without_a_cage_nothing_is_started_and_nothing_is_counted() {
        let spec = spec_with(HostLauncher::Cage(Arc::new(CageSlot::default())));
        let (loader, health) = host_loader(spec);
        // 口が無いあいだは何度頼んでも、起動も失敗の数え上げもしない（断念しない）
        for _ in 0..(DEFAULT_MAX_FAILURES * 3) {
            assert!(loader().is_err());
        }
        assert_eq!(health.spawns(), 0);
        assert_eq!(health.consecutive_failures(), 0);
        assert!(!health.gave_up());
        assert!(health.no_cage());
        assert!(health.log_note().ends_with(NO_CAGE_NOTE));
    }

    /// 起動の要求を記録して、決まった語で断る檻役
    #[cfg(target_vendor = "apple")]
    mod refusing {
        use super::*;
        use crate::host::cage::{
            CAGE_PROTOCOL_VERSION, CageChild, CageClient, CageLaunch, CageModel, HelloAnswer,
            PeerCheck,
        };
        use std::sync::Mutex;

        #[derive(Debug)]
        pub(super) struct Refusing {
            pub(super) reply: CageReply,
            pub(super) launched: Mutex<Vec<(&'static str, ComputeUnits, ModelForm)>>,
            /// 機種の語の子の返事（None なら `reply` で断る）
            arch: Option<&'static str>,
            pub(super) probes: AtomicU32,
        }
        impl Refusing {
            pub(super) fn new(reply: CageReply, arch: Option<&'static str>) -> Arc<Refusing> {
                Arc::new(Refusing {
                    reply,
                    launched: Mutex::default(),
                    arch,
                    probes: AtomicU32::new(0),
                })
            }
        }

        #[derive(Debug)]
        struct ProbeChild;
        impl CageChild for ProbeChild {
            fn pid(&self) -> u32 {
                1
            }
            fn stop(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        impl CageClient for Refusing {
            fn hello(&self) -> std::io::Result<HelloAnswer> {
                Ok(HelloAnswer {
                    peer: PeerCheck::Verified,
                    reply: Some(CageReply::Ok),
                    version: Some(u64::from(CAGE_PROTOCOL_VERSION)),
                })
            }
            fn launch(&self, mut launch: CageLaunch) -> std::io::Result<Box<dyn CageChild>> {
                if matches!(launch.model, CageModel::ArchProbe) {
                    self.probes.fetch_add(1, Ordering::AcqRel);
                    if let Some(word) = self.arch {
                        let reply = Reply::Arch {
                            word: word.to_owned(),
                        };
                        write_frame(&mut launch.stdout, &reply.encode())?;
                        return Ok(Box::new(ProbeChild));
                    }
                }
                if let CageModel::Preset {
                    model,
                    compute,
                    form,
                } = launch.model
                {
                    self.launched
                        .lock()
                        .unwrap()
                        .push((model.id, compute, form));
                }
                Err(CageRefused {
                    reply: Some(self.reply),
                }
                .into_io())
            }
            fn install(
                &self,
                _model: &'static ModelSpec,
                _package: &'static ikari_resource::CoreAiPackage,
                _tar: std::fs::File,
            ) -> std::io::Result<()> {
                Err(std::io::ErrorKind::Unsupported.into())
            }
        }

        /// 断る檻役につないだ、表のモデルの起動のしかた
        pub(super) fn spec(client: &Arc<Refusing>, model: &'static ModelSpec) -> HostSpec {
            let slot = Arc::new(CageSlot::default());
            slot.attach_unverified(client.clone()).unwrap();
            HostSpec {
                model: HostModel::Preset(model),
                compute: ComputeUnits::NeuralEngine,
                ..spec_with(HostLauncher::Cage(slot))
            }
        }
    }

    /// 檻役が写しを用意できないと断った（`model-unavailable`）: 装置の試し直しに流さず、その場で諦める。
    /// 表のモデルは、ID と装置だけを檻役に送る（fd を付けない）
    #[cfg(target_vendor = "apple")]
    #[test]
    fn a_model_unavailable_refusal_gives_up_at_once_and_busy_is_not_counted() {
        use refusing::Refusing;

        let client = Refusing::new(CageReply::ModelUnavailable, None);
        let slot = Arc::new(CageSlot::default());
        slot.attach_unverified(client.clone()).unwrap();
        let model =
            ikari_resource::models::model_by_id(ikari_resource::models::RERANKER_130M_R1_ID)
                .unwrap();
        let spec = HostSpec {
            model: HostModel::Preset(model),
            compute: ComputeUnits::NeuralEngine,
            ..spec_with(HostLauncher::Cage(slot))
        };
        let (loader, health) = host_loader(spec);
        assert!(loader().is_err());
        assert!(health.model_unavailable());
        assert!(health.gave_up());
        // 装置の試し直し（CPU だけの子）に流さない
        assert!(!health.gpu_disabled());
        assert_eq!(health.consecutive_failures(), 0);
        assert!(loader().is_err());
        assert_eq!(health.spawns(), 1);
        assert_eq!(
            *client.launched.lock().unwrap(),
            [(model.id, ComputeUnits::NeuralEngine, ModelForm::CoreMl)]
        );
        // 作り直し（`reset`）で、もう一度試す
        health.reset();
        assert!(loader().is_err());
        assert_eq!(health.spawns(), 2);

        // 檻役が `busy`（ほかの子が生きている）と答えたときは数えず、諦めない。次の要求でまた起こす
        let busy = Refusing::new(CageReply::Busy, None);
        let slot = Arc::new(CageSlot::default());
        slot.attach_unverified(busy.clone()).unwrap();
        let (loader, health) = host_loader(HostSpec {
            model: HostModel::Preset(model),
            compute: ComputeUnits::NeuralEngine,
            ..spec_with(HostLauncher::Cage(slot))
        });
        for _ in 0..(DEFAULT_MAX_FAILURES * 2) {
            assert!(loader().is_err());
        }
        assert_eq!(health.consecutive_failures(), 0);
        assert!(!health.gave_up());
        assert!(!health.model_unavailable());
        assert_eq!(
            busy.launched.lock().unwrap().len(),
            (DEFAULT_MAX_FAILURES * 2) as usize
        );
    }

    // ---- 形の切り替え（ADR 0091 §3）

    #[cfg(unix)]
    fn frames(replies: &[Reply]) -> Vec<u8> {
        let mut out = Vec::new();
        for r in replies {
            write_frame(&mut out, &r.encode()).unwrap();
        }
        out
    }

    #[cfg(unix)]
    fn ready(form: ModelFormKind) -> Reply {
        Reply::Ready {
            version: PROTOCOL_VERSION,
            requested: ComputeUnits::NeuralEngine,
            device: LmDevice::Unknown,
            gpu: GpuState::NotBuilt,
            devices: "unknown".to_owned(),
            form: Some(form),
        }
    }

    #[cfg(unix)]
    fn load_failed(reason: LoadFailReason) -> Reply {
        Reply::Failed {
            id: 0,
            kind: FailKind::Load(reason),
            message: String::new(),
        }
    }

    /// 決まった返事を書くだけの子（シェル）で動かす監督。`core_ai` は `core-ai` の子の返事で、書いたあと `then` をする
    #[cfg(unix)]
    struct FormRig {
        _dir: tempfile::TempDir,
        spec: HostSpec,
        health: Arc<HostHealth>,
    }

    #[cfg(unix)]
    impl FormRig {
        /// 書いたあと、標準出力を開いたまま、入力が閉じるまで待つ
        const STAY: &'static str = "cat >/dev/null";
        const EXIT: &'static str = "exit 0";

        fn new(arch: &str, core_ai: &[Reply], then: &str) -> FormRig {
            let dir = tempfile::tempdir().unwrap();
            let file = |name: &str, replies: &[Reply]| {
                let path = dir.path().join(name);
                std::fs::write(&path, frames(replies)).unwrap();
                path.display().to_string()
            };
            let arch = file(
                "arch",
                &[Reply::Arch {
                    word: arch.to_owned(),
                }],
            );
            let ai = file("ai", core_ai);
            let ml = file("ml", &[ready(ModelFormKind::CoreMl), Reply::Loaded]);
            let stay = Self::STAY;
            let program = dir.path().join("child.sh");
            let text = format!(
                "#!/bin/sh\ncase \"$*\" in\n*--print-arch*) cat '{arch}';;\n\
                 *core-ai*) cat '{ai}'; {then};;\n*) cat '{ml}'; {stay};;\nesac\n"
            );
            ikari_testtime::write_executable(&program, &text);
            let mut health = HostHealth::new(2, false);
            health.form = FormHealth::new(Some(form::tests::V27_3));
            FormRig {
                _dir: dir,
                spec: HostSpec {
                    program,
                    model: HostModel::Preset(form::tests::model_with_core_ai()),
                    compute: ComputeUnits::NeuralEngine,
                    limits: HostLimits {
                        ready_deadline: ikari_testtime::scaled(Duration::from_secs(10)),
                        request_deadline: ikari_testtime::ms(200),
                        ..HostLimits::default()
                    },
                    cage: HostCage::Standard,
                    launcher: HostLauncher::Direct,
                },
                health: Arc::new(health),
            }
        }

        fn start(&self) -> Result<HostScorer, LmError> {
            HostScorer::start(&self.spec, &self.health)
        }

        fn score(&self, s: &mut HostScorer) -> Result<Vec<f32>, LmError> {
            s.request(
                ScoreInput::Raw {
                    left: String::new(),
                    reading: "よみ".to_owned(),
                },
                &["良".to_owned()],
                &CancelToken::new(),
            )
        }

        /// 次に起きる子が `core-ml` で、動く
        fn assert_core_ml_next(&self, why: &str) {
            assert_eq!(self.health.form_fallback(), Some(why));
            assert_eq!(self.health.form(), None);
            let s = self.start().unwrap();
            assert_eq!(self.health.form(), Some(ModelFormKind::CoreMl));
            assert!(!self.health.gave_up());
            assert_eq!(self.health.consecutive_failures(), 0);
            drop(s);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_matching_arch_starts_the_core_ai_child() {
        let rig = FormRig::new(
            "h16g",
            &[ready(ModelFormKind::CoreAi), Reply::Loaded],
            FormRig::STAY,
        );
        let s = rig.start().unwrap();
        assert_eq!(rig.health.form(), Some(ModelFormKind::CoreAi));
        assert_eq!(rig.health.arch().as_deref(), Some("h16g"));
        assert_eq!(rig.health.core_ai_present(), Some(true));
        let note = rig.health.log_note();
        assert!(
            note.ends_with("host_form=core-ai host_form_fallback=none"),
            "{note}"
        );
        drop(s);
        assert_eq!(rig.health.form(), None);
    }

    #[cfg(unix)]
    #[test]
    fn an_unknown_or_malformed_arch_starts_the_core_ml_child() {
        for arch in ["h99", "h16g/..", ""] {
            let rig = FormRig::new(arch, &[], FormRig::EXIT);
            let _s = rig.start().unwrap();
            assert_eq!(rig.health.form(), Some(ModelFormKind::CoreMl), "{arch}");
            assert_eq!(rig.health.form_fallback(), None);
        }
    }

    /// 規則 1: 読み込みの失敗、`Ready` の前に落ちた、形の違う `Ready` は、1 回で替える
    #[cfg(unix)]
    #[test]
    fn one_load_failure_switches_to_core_ml() {
        let cases: [(&[Reply], &str); 5] = [
            (&[load_failed(LoadFailReason::Unreadable)], "unreadable"),
            (
                &[load_failed(LoadFailReason::GoldenMismatch)],
                "golden-mismatch",
            ),
            (&[load_failed(LoadFailReason::TooSlow)], "too-slow"),
            (&[], "child-exited"),
            (&[ready(ModelFormKind::CoreMl)], "child-exited"),
        ];
        for (replies, why) in cases {
            let rig = FormRig::new("h16g", replies, FormRig::EXIT);
            assert!(rig.start().is_err());
            assert_eq!(rig.health.spawns(), 1);
            rig.assert_core_ml_next(why);
            // 作り直しでも `core-ai` に戻らない
            rig.health.reset();
            rig.assert_core_ml_next(why);
        }
    }

    /// 組を置き直せたら、落ちた理由を捨てて `core-ai` を試す。まだ読めなければ、また 1 回で替える
    #[cfg(unix)]
    #[test]
    fn a_replaced_package_is_tried_again() {
        let failed = [load_failed(LoadFailReason::GoldenMismatch)];
        let rig = FormRig::new("h16g", &failed, FormRig::EXIT);
        for _ in 0..2 {
            assert!(rig.start().is_err());
            rig.assert_core_ml_next("golden-mismatch");
            rig.health.core_ai_replaced();
            rig.health.reset();
            assert_eq!(rig.health.form_fallback(), None);
        }
    }

    /// 規則 1: L の読み込みの失敗と、その間に子が落ちたとき
    #[cfg(unix)]
    #[test]
    fn a_later_load_failure_switches_to_core_ml() {
        let ai = ready(ModelFormKind::CoreAi);
        let failed = [ai.clone(), load_failed(LoadFailReason::Unreadable)];
        for (replies, then, why) in [
            (&failed[..], FormRig::STAY, "unreadable"),
            (&failed[..1], "sleep 0.2; exit 0", "child-exited"),
        ] {
            let mut rig = FormRig::new("h16g", replies, then);
            rig.spec.limits.request_deadline = ikari_testtime::scaled(Duration::from_secs(10));
            let mut s = rig.start().unwrap();
            assert!(rig.score(&mut s).is_err());
            assert!(!s.alive());
            assert_eq!(rig.health.load_failures(), 0);
            rig.assert_core_ml_next(why);
        }
    }

    /// 規則 1: 全部の読み込みの締め切りを越えた
    #[cfg(unix)]
    #[test]
    fn a_later_load_past_the_deadline_switches_to_core_ml() {
        let mut rig = FormRig::new("h16g", &[ready(ModelFormKind::CoreAi)], FormRig::STAY);
        rig.spec.limits.full_load_deadline = Duration::ZERO;
        let mut s = rig.start().unwrap();
        assert!(rig.score(&mut s).is_err());
        rig.assert_core_ml_next("too-slow");
    }

    /// 規則 2: 時間切れは 1 回では替えず、間隔の間は子を起こさない。上限で替え、`core-ml` の子も間隔のあと
    #[cfg(unix)]
    #[test]
    fn score_timeouts_hold_off_and_switch_at_the_limit() {
        let mut rig = FormRig::new(
            "h16g",
            &[ready(ModelFormKind::CoreAi), Reply::Loaded],
            FormRig::STAY,
        );
        let expire_hold_off = |rig: &FormRig| {
            let now = Instant::now();
            assert!(rig.health.form.holding_off(now));
            let spawns = rig.health.spawns();
            assert!(rig.start().is_err());
            assert_eq!(rig.health.spawns(), spawns);
            rig.health
                .form
                .hold_off(now.checked_sub(form::TIMEOUT_RETRY_INTERVAL).unwrap());
        };
        let mut s = rig.start().unwrap();
        assert!(rig.score(&mut s).is_err());
        assert_eq!(rig.health.consecutive_failures(), 1);
        assert_eq!(rig.health.form_fallback(), None);
        expire_hold_off(&rig);
        let mut s = rig.start().unwrap();
        assert_eq!(rig.health.form(), Some(ModelFormKind::CoreAi));
        assert!(rig.score(&mut s).is_err());
        assert_eq!(rig.health.form_fallback(), Some("score-timeout"));
        expire_hold_off(&rig);
        rig.assert_core_ml_next("score-timeout");

        // `core-ml` の時間切れは、今までどおり（間隔を空けず、上限で諦める）
        rig.spec.limits.request_deadline = ikari_testtime::ms(100);
        for _ in 0..2 {
            let mut s = rig.start().unwrap();
            assert!(rig.score(&mut s).is_err());
        }
        assert!(rig.health.gave_up());
    }

    /// 規則 2: `Ready` が来ないまま締め切りを越えたときも、時間切れとして数える
    #[cfg(unix)]
    #[test]
    fn a_ready_timeout_is_counted_as_a_timeout() {
        let mut rig = FormRig::new("h16g", &[], FormRig::STAY);
        rig.spec.limits.ready_deadline = ikari_testtime::ms(200);
        assert!(rig.start().is_err());
        assert_eq!(rig.health.consecutive_failures(), 1);
        assert_eq!(rig.health.form_fallback(), None);
        assert!(rig.health.form.holding_off(Instant::now()));
    }

    /// 規則 3: 採点の誤りは今の数え方のまま、上限で替える
    #[cfg(unix)]
    #[test]
    fn score_failures_switch_at_the_limit() {
        let failed = Reply::Failed {
            id: 1,
            kind: FailKind::Inference,
            message: String::new(),
        };
        let mut rig = FormRig::new(
            "h16g",
            &[ready(ModelFormKind::CoreAi), Reply::Loaded, failed],
            FormRig::STAY,
        );
        rig.spec.limits.request_deadline = ikari_testtime::scaled(Duration::from_secs(10));
        for n in 1..=2 {
            assert_eq!(rig.health.form_fallback(), None);
            let mut s = rig.start().unwrap();
            // 偽の子は、`Loaded` と返事を先に書いてしまうので、`Loaded` の決着を済んだことにする
            assert!(matches!(
                s.live
                    .as_ref()
                    .unwrap()
                    .recv(ikari_testtime::scaled(Duration::from_secs(10))),
                Ok(Reply::Loaded)
            ));
            s.full_load_until = None;
            assert!(rig.score(&mut s).is_err());
            assert_eq!(rig.health.consecutive_failures(), n % 2);
            assert!(!rig.health.form.holding_off(Instant::now()));
        }
        rig.assert_core_ml_next("score-failed");
    }

    /// loader は、1 回の呼び出しの中で `core-ml` の子に替える
    #[cfg(unix)]
    #[test]
    fn the_loader_switches_within_one_call() {
        let rig = FormRig::new(
            "h16g",
            &[load_failed(LoadFailReason::Unreadable)],
            FormRig::EXIT,
        );
        let load = loader_with(rig.spec.clone(), Arc::clone(&rig.health));
        assert!(load().unwrap().alive());
        assert_eq!(rig.health.spawns(), 2);
        assert_eq!(rig.health.form_fallback(), Some("unreadable"));
    }

    /// 規則 1 の外: 起動できないときは数え、上限で替える
    #[test]
    fn spawn_failures_of_core_ai_switch_at_the_limit() {
        let h = HostHealth::new(2, false);
        h.record_core_ai_failure(CoreAiFailure::Spawn);
        assert_eq!(h.form_fallback(), None);
        h.record_core_ai_failure(CoreAiFailure::Spawn);
        assert_eq!(h.form_fallback(), Some("child-exited"));
        assert_eq!(h.consecutive_failures(), 0);
    }

    /// 組が無い（檻役が断った）ときは、諦めず、落ちた理由も残さず、同じ呼び出しで `core-ml` を頼む。`reset` で戻る
    #[cfg(target_vendor = "apple")]
    #[test]
    fn a_missing_core_ai_package_is_tried_again_only_after_a_reset() {
        let client = refusing::Refusing::new(CageReply::ModelUnavailable, Some("h16g"));
        let spec = refusing::spec(&client, form::tests::model_with_core_ai());
        let mut health = HostHealth::new(2, false);
        health.form = FormHealth::new(Some(form::tests::V27_3));
        let health = Arc::new(health);
        let load = loader_with(spec, Arc::clone(&health));
        let kinds = || -> Vec<ModelFormKind> {
            let mut launched = client.launched.lock().unwrap();
            launched.drain(..).map(|(_, _, f)| f.kind()).collect()
        };
        assert!(load().is_err());
        assert_eq!(kinds(), [ModelFormKind::CoreAi, ModelFormKind::CoreMl]);
        assert_eq!(health.arch().as_deref(), Some("h16g"));
        assert_eq!(health.core_ai_present(), Some(false));
        assert_eq!(health.form_fallback(), None);
        // `core-ml` の写しも無いので諦めた（今までどおり）
        assert!(health.gave_up());
        health.reset();
        assert!(load().is_err());
        assert_eq!(kinds(), [ModelFormKind::CoreAi, ModelFormKind::CoreMl]);
        // 機種の語は 1 回だけ調べる
        assert_eq!(client.probes.load(Ordering::Acquire), 1);
    }

    /// 機種の語を調べるときに檻役が忙しければ、数えず、`core-ml` にもせず、次の要求でまた調べる。
    /// ほかの断りは「分からない」なので `core-ml` を頼み、調べ直さない
    #[cfg(target_vendor = "apple")]
    #[test]
    fn a_busy_cage_is_probed_again_and_another_refusal_gets_core_ml() {
        let start = |reply| {
            let client = refusing::Refusing::new(reply, None);
            let spec = refusing::spec(&client, form::tests::model_with_core_ai());
            let mut health = HostHealth::new(9, false);
            health.form = FormHealth::new(Some(form::tests::V27_3));
            let health = Arc::new(health);
            let load = loader_with(spec, Arc::clone(&health));
            for _ in 0..3 {
                assert!(load().is_err());
            }
            let forms: Vec<ModelForm> = client
                .launched
                .lock()
                .unwrap()
                .iter()
                .map(|l| l.2)
                .collect();
            (client.probes.load(Ordering::Acquire), forms, health)
        };
        let (probes, forms, health) = start(CageReply::Busy);
        assert_eq!((probes, forms.len()), (3, 0));
        assert_eq!((health.spawns(), health.consecutive_failures()), (0, 0));
        assert_eq!(health.form_fallback(), None);

        let (probes, forms, _) = start(CageReply::SpawnFailed);
        assert_eq!((probes, forms), (1, vec![ModelForm::CoreMl; 3]));
    }

    #[test]
    fn a_direct_launcher_is_never_without_a_cage() {
        // 直接の口（テスト、開発、Windows）は、檻役の口を見ない。起動に失敗すれば、今までどおり数える
        let (loader, health) = host_loader(spec_with(HostLauncher::Direct));
        assert!(loader().is_err());
        assert_eq!(health.spawns(), 1);
        assert_eq!(health.consecutive_failures(), 1);
        assert!(!health.no_cage());
        assert!(!health.log_note().contains(NO_CAGE_NOTE));
    }
}
