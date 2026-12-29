//! `LmRanker`: zenz による話題スコアの Ranker（ADR 0002 §13.2）。
//!
//! - モデルは専用のワーカースレッドが持つ（llama の context は Sync ではないため）。
//! - `rank()` は要求を送り、`min(budget, 締め切りまでの残り)` だけ待つ。間に合わなければ何もしない（NFR-04）。
//!   締め切りは変換1回につき1つ（`RankInput.deadline`。ADR 0004 §3.4）で、`budget` は待ちの上限として残す。
//!   締め切りが `None` または過ぎていれば、要求を送らない（遅れて届いた結果が既にあれば、待たずに使う）。
//!   遅れて届いた結果は (読み, 文脈の末尾) をキーに1件だけ保持し、同じ変換が来たら使う。
//! - `warm_up()` は短い採点を1回済ませて、モデルの読み込みと Metal の初期化を終わらせる（ADR 0003 §6-4）。
//! - 最後の要求から `idle_unload` が経つと、ワーカーがモデルを解放する（NFR-11）。
//!   次の要求で読み直し、読み直している間は時間切れとして扱う（NFR-15: n-gram 相当の順位のまま）。
//! - 呼んだスレッドに取り消しの印（`cancel::scope`）があれば、要求に付ける（ADR 0074）。印が立っていれば
//!   要求を出さずに戻り、ワーカーは取り出したときと推論の中で印を見て止める。取り消しは時間切れにも失敗にも数えない。

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ikari_core::{Candidate, CandidateMarks, CandidateOrigin, RankInput, Ranker};

use crate::cancel::{self, CancelToken};
use crate::config::{COST_PER_NAT, DEFAULT_MAX_TOTAL, LmRankerConfig, MaxTotal};
use crate::error::LmError;
use crate::prompt::{
    PromptInput, build_prompt_for, head_chars, join_topic, tail_chars, topic_words,
};
use crate::scorer::{LmDevice, LmInput, LmLoader, LmScorer};
use crate::trace;

const RANKER_NAME: &str = "lm";
const WORKER_THREAD_NAME: &str = "ikari-lm";
const PROFILE_NAME_SEPARATOR: &str = "、";

/// 要求の同一性（読みと、文脈の末尾）
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct RequestKey {
    reading: String,
    context_tail: String,
}

/// ワーカーへ送る採点の入力。製品のビルドは `Prompt` だけ
enum Query {
    /// ikari が作ったプロンプト
    Prompt(String),
    /// 生の左文脈と読み。プロンプトは作らず、scorer が整える（ADR 0088 §3、ADR 0089 §8.2）
    Raw {
        left_context: String,
        reading: String,
    },
}

struct Request {
    key: RequestKey,
    query: Query,
    candidates: Vec<String>,
    reply: SyncSender<Replied>,
    /// 取り消しの印（範囲の外の要求は、立たない印）
    cancel: CancelToken,
}

/// ワーカーへの頼み
enum Job {
    Score(Request),
    /// モデルを降ろし、降ろし終えたら知らせる（[`LmRanker::hold`]）
    Unload(SyncSender<()>),
}

/// `warm_up()` が採点させる読みと候補（短い読みで、候補は2つ）
const WARM_UP_READING: &str = "きょう";
const WARM_UP_CANDIDATES: [&str; 2] = ["今日", "京"];
/// `warm_up()` が読み込みと採点を待つ時間の上限（読み込みに失敗したままブロックしないため）
const WARM_UP_TIMEOUT: Duration = Duration::from_secs(60);

/// 表記ごとの NLL
type Scored = Arc<HashMap<String, f32>>;

/// ワーカーの返事: 採点と、ワーカーでの推論（`nll`）の時間（ADR 0061 §4.1）
/// ワーカーの返事。結果が `None` なら「採点なし」（子が読み込み中・長すぎ。辞書の順で返し、LM が使われたとは数えない）
type Replied = (Option<Scored>, Duration);

const DEVICE_UNKNOWN: u8 = 0;
const DEVICE_CPU: u8 = 1;
const DEVICE_GPU: u8 = 2;
const DEVICE_NEURAL_ENGINE: u8 = 3;

fn device_to_u8(d: LmDevice) -> u8 {
    match d {
        LmDevice::Unknown => DEVICE_UNKNOWN,
        LmDevice::Cpu => DEVICE_CPU,
        LmDevice::Gpu => DEVICE_GPU,
        LmDevice::NeuralEngine => DEVICE_NEURAL_ENGINE,
    }
}

fn device_from_u8(v: u8) -> LmDevice {
    match v {
        DEVICE_CPU => LmDevice::Cpu,
        DEVICE_GPU => LmDevice::Gpu,
        DEVICE_NEURAL_ENGINE => LmDevice::NeuralEngine,
        _ => LmDevice::Unknown,
    }
}

#[derive(Default)]
struct Counters {
    /// 採点の対象があった `rank()` の呼び出し数（時間切れ率の分母）
    calls: AtomicU64,
    requests: AtomicU64,
    completed: AtomicU64,
    timeouts: AtomicU64,
    expired: AtomicU64,
    declined: AtomicU64,
    warm_ups: AtomicU64,
    late_hits: AtomicU64,
    superseded: AtomicU64,
    loads: AtomicU64,
    load_failures: AtomicU64,
    unloads: AtomicU64,
    inference_errors: AtomicU64,
    cancelled: AtomicU64,
    not_scored: AtomicU64,
}

struct Shared {
    counters: Counters,
    loaded: AtomicBool,
    /// 次の要求では、前の読み込みの失敗の塞ぎ（`load_retry`）を待たずに読み込みを試す（口の付け直しなど）
    retry_load: AtomicBool,
    /// 読み込みを止めている（[`LmRanker::hold`]）。要求は「未読み込み」と同じに扱う
    held: AtomicBool,
    /// 読み込まれているモデルの装置（`DEVICE_*`。読まれていなければ `DEVICE_UNKNOWN`）
    device: AtomicU8,
    /// 遅れて届いた結果（1件だけ）
    late: Mutex<Option<(RequestKey, Scored, Duration)>>,
    /// 最後に送った要求のキー（同じ要求を重ねて送らないため）
    inflight: Mutex<Option<RequestKey>>,
    /// 推論と読み込みの所要（ADR 0059 §2.1 の NF-1・NF-3。eval が読む）
    timings: Mutex<LmTimings>,
    /// 直近の生の入力の採点のあとに `LmScorer::call_note` が返した欄（`dev-knobs` だけ。計測の枠組みが読む）
    #[cfg(feature = "dev-knobs")]
    last_call_note: Mutex<Option<String>>,
}

/// 推論 1 回（`LmScorer::nll`）と読み込み 1 回（`loader`）の所要。ワーカーの中で測る（待ちの時間を含まない）。
/// 時間切れで捨てられた採点も、ワーカーが終えたものは入る（締め切りに関係なく推論そのものの時間）
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LmTimings {
    /// 終えた順。成功した採点だけ
    pub inference: Vec<Duration>,
    /// 成功した読み込み
    pub loads: Vec<Duration>,
}

/// 記録する数の上限（常駐のエンジンで増え続けないように。評価の 1 回の実行より十分大きい）
const MAX_TIMING_SAMPLES: usize = 100_000;

impl LmTimings {
    fn push_inference(&mut self, d: Duration) {
        if self.inference.len() < MAX_TIMING_SAMPLES {
            self.inference.push(d);
        }
    }

    fn push_load(&mut self, d: Duration) {
        if self.loads.len() < MAX_TIMING_SAMPLES {
            self.loads.push(d);
        }
    }
}

/// 動作の統計（eval のレポートと、モックのテストで使う）
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LmStats {
    /// 採点の対象があった `rank()` の呼び出し数。`timeouts` は 1 回の呼び出しで最大 1 回なので、`timeouts <= calls`
    pub calls: u64,
    /// ワーカーへ送った要求の数
    pub requests: u64,
    /// ワーカーが採点を終えた数（時間切れで捨てられたものも含む）
    pub completed: u64,
    /// `rank()` が間に合わずに戻った回数（`expired` を含む）
    pub timeouts: u64,
    /// 締め切りを過ぎていて、要求を送らずに戻った回数（`timeouts` の内訳。`calls` に含む）
    pub expired: u64,
    /// 締め切りが `None`（LM を使わない）で、何もせずに戻った回数（`calls` に含まない）
    pub declined: u64,
    /// `warm_up()` が採点を終えた回数
    pub warm_ups: u64,
    /// 遅れて届いた結果を使った回数
    pub late_hits: u64,
    /// 新しい要求に置き換えられて、処理されなかった要求の数
    pub superseded: u64,
    pub loads: u64,
    pub load_failures: u64,
    pub unloads: u64,
    pub inference_errors: u64,
    /// 取り消しの印が立っていて、要求を出さずに、またはワーカーが推論をやめて戻った数（ADR 0074。
    /// `timeouts` と `inference_errors` に含まない）
    pub cancelled: u64,
    /// 読み込み中・長すぎで、採点せずに辞書の順で戻った数（`timeouts` と `inference_errors` に含まない。`calls` には含む）
    pub not_scored: u64,
    /// いまモデルが読み込まれているか
    pub loaded: bool,
    /// いま読み込まれているモデルの装置（読まれていなければ `Unknown`。ADR 0061 §4.1）
    pub device: LmDevice,
}

impl LmStats {
    /// 時間切れの割合（`rank()` の呼び出し数に対して。0〜1）。呼び出しがなければ 0
    pub fn timeout_rate(&self) -> f64 {
        if self.calls == 0 {
            0.0
        } else {
            self.timeouts as f64 / self.calls as f64
        }
    }
}

pub struct LmRanker {
    cfg: LmRankerConfig,
    /// scorer に渡す入力の種類（zenz は `Prompt`、表の reranker は `Raw`）
    input: LmInput,
    shared: Arc<Shared>,
    tx: Mutex<Option<Sender<Job>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // ロックを持ったままパニックしても、保持しているのは単純な値なのでそのまま使う
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl LmRanker {
    /// `new` と同じで、scorer に渡す入力の種類を選ぶ（ADR 0088 §3、ADR 0089 §8.2）。
    /// `Raw` のときは、プロンプトを作らず、生の左文脈と読みを scorer の `normalize_raw` → `nll_raw` へ渡す
    pub fn with_input(loader: LmLoader, cfg: LmRankerConfig, input: LmInput) -> Self {
        Self::start(loader, cfg, input)
    }

    /// ワーカースレッドを起動する。モデルは最初の要求で（`loader` により）読み込む。
    pub fn new(loader: LmLoader, cfg: LmRankerConfig) -> Self {
        Self::start(loader, cfg, LmInput::Prompt)
    }

    fn start(loader: LmLoader, cfg: LmRankerConfig, input: LmInput) -> Self {
        let shared = Arc::new(Shared {
            counters: Counters::default(),
            loaded: AtomicBool::new(false),
            retry_load: AtomicBool::new(false),
            held: AtomicBool::new(false),
            device: AtomicU8::new(DEVICE_UNKNOWN),
            late: Mutex::new(None),
            inflight: Mutex::new(None),
            timings: Mutex::new(LmTimings::default()),
            #[cfg(feature = "dev-knobs")]
            last_call_note: Mutex::new(None),
        });
        let (tx, rx) = mpsc::channel::<Job>();
        let worker = {
            let shared = Arc::clone(&shared);
            let cfg = cfg.clone();
            thread::Builder::new()
                .name(WORKER_THREAD_NAME.to_owned())
                .spawn(move || worker_loop(rx, loader, shared, cfg))
                .ok()
        };
        // スレッドを作れなければ、要求を送る先がないので常に何もしない Ranker になる
        let tx = worker.as_ref().map(|_| tx);
        Self {
            cfg,
            input,
            shared,
            tx: Mutex::new(tx),
            worker: Mutex::new(worker),
        }
    }

    /// いま読み込まれているモデルの装置。読まれていなければ `Unknown`
    pub fn device(&self) -> LmDevice {
        device_from_u8(self.shared.device.load(Ordering::Acquire))
    }

    /// 推論と読み込みの所要（これまでの全部）
    pub fn timings(&self) -> LmTimings {
        lock(&self.shared.timings).clone()
    }

    /// 直近の生の入力の採点のあとに scorer が返した記録の欄（なければ `None`。`dev-knobs` だけ）
    #[cfg(feature = "dev-knobs")]
    pub fn last_call_note(&self) -> Option<String> {
        lock(&self.shared.last_call_note).clone()
    }

    pub fn config(&self) -> &LmRankerConfig {
        &self.cfg
    }

    /// 前の読み込みの失敗の塞ぎを解く（子の失敗の数えを作り直すとき。直前の失敗が「檻の口がない」でも、
    /// 付け直された口で、次の要求からすぐ読み込みを試せる）
    pub fn retry_load_now(&self) {
        self.shared.retry_load.store(true, Ordering::Release);
    }

    /// モデルを降ろし（別プロセスの子なら止め）、[`Self::resume`] まで読み込ませない。降ろし終えたら真。`wait` のうちに
    /// 終わらなければ偽（読み込みの途中など。止めた印は残るので、どちらでも `resume` を呼ぶ）
    pub fn hold(&self, wait: Duration) -> bool {
        self.shared.held.store(true, Ordering::Release);
        let (done_tx, done_rx) = mpsc::sync_channel(1);
        let sent = lock(&self.tx)
            .as_ref()
            .is_some_and(|tx| tx.send(Job::Unload(done_tx)).is_ok());
        // ワーカーがいなければ、降ろすモデルも無い
        !sent || done_rx.recv_timeout(wait).is_ok()
    }

    /// [`Self::hold`] を解く。次の要求で読み込む
    pub fn resume(&self) {
        self.shared.held.store(false, Ordering::Release);
    }

    pub fn stats(&self) -> LmStats {
        let c = &self.shared.counters;
        LmStats {
            calls: c.calls.load(Ordering::Relaxed),
            requests: c.requests.load(Ordering::Relaxed),
            completed: c.completed.load(Ordering::Relaxed),
            timeouts: c.timeouts.load(Ordering::Relaxed),
            expired: c.expired.load(Ordering::Relaxed),
            declined: c.declined.load(Ordering::Relaxed),
            warm_ups: c.warm_ups.load(Ordering::Relaxed),
            late_hits: c.late_hits.load(Ordering::Relaxed),
            superseded: c.superseded.load(Ordering::Relaxed),
            loads: c.loads.load(Ordering::Relaxed),
            load_failures: c.load_failures.load(Ordering::Relaxed),
            unloads: c.unloads.load(Ordering::Relaxed),
            inference_errors: c.inference_errors.load(Ordering::Relaxed),
            cancelled: c.cancelled.load(Ordering::Relaxed),
            not_scored: c.not_scored.load(Ordering::Relaxed),
            loaded: self.shared.loaded.load(Ordering::Acquire),
            device: self.device(),
        }
    }

    /// 採点する候補の表記（重複なし。Rewriter の候補は除く）。候補の順のまま返す。
    ///
    /// `max_candidates` を超えるときは、学習した候補 → かな → 残り（候補の順）の順に枠へ入れる
    /// （ADR 0098 §2.4-6。落ちるのは辞書の候補の一番後ろ）
    fn scored_surfaces<'a>(&self, cands: &'a [Candidate]) -> Vec<&'a str> {
        let mut seen = HashSet::new();
        let mut targets: Vec<(usize, &Candidate)> = cands
            .iter()
            .filter(|c| !matches!(c.origin, CandidateOrigin::Rewriter { .. }))
            .filter(|c| seen.insert(c.surface.as_str()))
            .enumerate()
            .collect();
        if targets.len() > self.cfg.max_candidates {
            // 安定ソートなので、同じ優先度の中は候補の順
            targets.sort_by_key(|(_, c)| {
                let learned = c.marks.contains(CandidateMarks::LEARNED);
                let kana = matches!(
                    c.origin,
                    CandidateOrigin::Hiragana | CandidateOrigin::Katakana
                );
                (!learned, !kana)
            });
            targets.truncate(self.cfg.max_candidates);
            targets.sort_unstable_by_key(|(i, _)| *i);
        }
        targets
            .into_iter()
            .map(|(_, c)| c.surface.as_str())
            .collect()
    }

    fn build_request_parts(&self, input: &RankInput<'_>) -> (RequestKey, Query) {
        // 生の入力は、プロンプトを作らず、左文脈と読みをそのまま運ぶ
        if self.input == LmInput::Raw {
            // 鍵は、子へ送る末尾（`context_chars`。reranker は表の `left_send_chars`）だけで作る。
            // それより前だけが違う要求は、同じ鍵（同じ採点）にする（ADR 0089 §8.2）
            let left = tail_chars(&input.context.left_text, self.cfg.context_chars).to_owned();
            return (
                RequestKey {
                    reading: input.reading.to_owned(),
                    context_tail: left.clone(),
                },
                Query::Raw {
                    left_context: left,
                    reading: input.reading.to_owned(),
                },
            );
        }
        let tail = tail_chars(&input.context.left_text, self.cfg.context_chars);
        // edge は話題とプロフィールを学習していないので、作らない
        let uses_conditions = self.cfg.format.uses_conditions();
        let topic = if uses_conditions {
            join_topic(&topic_words(&input.analysis.tokens, self.cfg.topic_words))
        } else {
            String::new()
        };
        let profile = input
            .context
            .profile
            .as_ref()
            .filter(|_| uses_conditions)
            .map(|p| {
                p.domains
                    .iter()
                    .map(|d| d.name.as_str())
                    .collect::<Vec<_>>()
                    .join(PROFILE_NAME_SEPARATOR)
            });
        let right = head_chars(&input.context.right_text, self.cfg.right_context_chars);
        let prompt = build_prompt_for(
            self.cfg.format,
            &PromptInput {
                profile: profile.as_deref(),
                topic: Some(topic.as_str()),
                left_context: tail,
                right_context: right,
                reading: input.reading,
            },
        );
        // プロンプトが同じなら同じ変換として扱う（話題やプロフィールの違いも区別される）
        (
            RequestKey {
                reading: input.reading.to_owned(),
                context_tail: prompt.clone(),
            },
            Query::Prompt(prompt),
        )
    }

    /// 加算の基準（加算 0 になる NLL）。採点が 1 つも有限でなければ None。
    ///
    /// `lm.mismatch_baseline` が有効なら、読みに合わない部品つなぎ（#917）でない候補の中の最小にする。
    /// 全部が部品つなぎのときは、比べる相手がないので、無効のときと同じ（全体の最小）
    fn baseline_nll(
        &self,
        input: &RankInput<'_>,
        scored: &HashMap<String, f32>,
        cands: &[Candidate],
    ) -> Option<f32> {
        let lowest = |skip: &HashSet<&str>| {
            scored
                .iter()
                .filter(|(s, v)| v.is_finite() && !skip.contains(s.as_str()))
                .map(|(_, &v)| v)
                .reduce(f32::min)
        };
        let overall = lowest(&HashSet::new())?;
        if !self.cfg.mismatch_baseline {
            return Some(overall);
        }
        let mismatched: HashSet<&str> = cands
            .iter()
            .filter(|c| input.reading_mismatch(c).is_some())
            .map(|c| c.surface.as_str())
            .collect();
        Some(lowest(&mismatched).unwrap_or(overall))
    }

    fn apply(&self, input: &RankInput<'_>, scored: &HashMap<String, f32>, cands: &mut [Candidate]) {
        let cfg = &self.cfg;
        let Some(min) = self.baseline_nll(input, scored, cands) else {
            return;
        };
        let finite: Vec<f32> = scored.values().copied().filter(|v| v.is_finite()).collect();
        let raw_delta =
            |nll: f32| -> i32 { (cfg.alpha * (nll - min) * COST_PER_NAT).round() as i32 };
        // NLL が非有限の候補の加算。上限があればその値（今までどおり）。無制限のときは、採点内の有限な候補の
        // 最大の加算と 6000（`DEFAULT_MAX_TOTAL`）の大きいほう。有限の最大だけだと、有限が 1 件だけ・差が小さいときに
        // 採点できなかった候補の加算が 0 に近くなり、LM の最良とほぼ同点になる。6000 未満にはしない
        let non_finite_delta = match cfg.max_total {
            MaxTotal::Capped(cap) => cap,
            MaxTotal::Unlimited => finite
                .iter()
                .map(|&v| raw_delta(v))
                .fold(DEFAULT_MAX_TOTAL, i32::max),
        };
        // 止める印のある候補は、さらに例外の上限で止める（ADR 0090 §3.3）
        let marked_cap = |marks: CandidateMarks, d: i32| -> i32 {
            if marks.intersects(cfg.marked_cap_marks) {
                d.min(cfg.marked_max_total)
            } else {
                d
            }
        };
        let delta_of = |nll: f32, marks: CandidateMarks| -> i32 {
            let d = if !nll.is_finite() {
                non_finite_delta
            } else {
                let d = raw_delta(nll);
                match cfg.max_total {
                    MaxTotal::Capped(cap) => d.clamp(0, cap),
                    MaxTotal::Unlimited => d.max(0),
                }
            };
            marked_cap(marks, d)
        };
        // 採点した候補のうち base_cost が最小のもの（Rewriter の候補の基準にする）
        let mut anchor: Option<(i32, i32)> = None; // (base_cost, delta)
        let mut worst = 0;
        for c in cands.iter() {
            if matches!(c.origin, CandidateOrigin::Rewriter { .. }) {
                continue;
            }
            if let Some(&nll) = scored.get(&c.surface) {
                let d = delta_of(nll, c.marks);
                worst = worst.max(d);
                if anchor.is_none_or(|(b, _)| c.base_cost < b) {
                    anchor = Some((c.base_cost, d));
                }
            }
        }
        let anchor_delta = anchor.map_or(0, |(_, d)| d);
        for c in cands.iter_mut() {
            let d = if matches!(c.origin, CandidateOrigin::Rewriter { .. }) {
                // 基準の候補に実際に足した減点と同じにして、辞書の候補との相対的な位置を保つ。
                // 自身に止める印の LEARNED があれば、例外の上限でも止める
                marked_cap(c.marks.intersection(CandidateMarks::LEARNED), anchor_delta)
            } else {
                // 採点の対象外（上限を超えた候補）は、採点した中で最悪の加算にする。印があれば例外の上限で止める
                scored
                    .get(&c.surface)
                    .map_or_else(|| marked_cap(c.marks, worst), |&nll| delta_of(nll, c.marks))
            };
            c.score = c.score.saturating_add(d);
        }
    }
}

impl LmRanker {
    /// ダミーの短い採点（「きょう」）を1回実行し、モデルの読み込みと Metal の初期化を済ませる。
    /// 終わるまで呼び出しのスレッドを止める（`WARM_UP_TIMEOUT` が上限）ので、別スレッドで呼ぶ。
    /// アイドル解放（NFR-11）のあとも、読み直しを早めたいときに呼べる。
    /// 時間切れの統計と、遅れて届いた結果の保持には影響しない。
    /// 読み込みに失敗した、またはワーカーがいないときは何もしない。
    pub fn warm_up(&self) {
        let (key, query) = self.warm_up_parts();
        let (reply_tx, reply_rx) = mpsc::sync_channel::<Replied>(1);
        let request = Request {
            key,
            query,
            candidates: WARM_UP_CANDIDATES.iter().map(|s| (*s).to_owned()).collect(),
            reply: reply_tx,
            cancel: CancelToken::new(),
        };
        let sent = {
            let tx = lock(&self.tx);
            tx.as_ref()
                .is_some_and(|tx| tx.send(Job::Score(request)).is_ok())
        };
        if !sent {
            return;
        }
        if matches!(
            reply_rx.recv_timeout(self.warm_up_timeout()),
            Ok((Some(_), _))
        ) {
            self.shared
                .counters
                .warm_ups
                .fetch_add(1, Ordering::Relaxed);
        }
    }

    /// warm_up の待ちの上限。表のモデル（生の入力）は、檻役の写し + `Ready` までの締め切りの合計
    /// （zenz の値は変えない。短いと、読み込み中に `lm_load` の失敗の行が出る）
    fn warm_up_timeout(&self) -> Duration {
        if self.input == LmInput::Raw {
            self.cfg.host.ready_deadline + crate::host::cage::PRESET_LAUNCH_REPLY_DEADLINE
        } else {
            WARM_UP_TIMEOUT
        }
    }

    fn warm_up_parts(&self) -> (RequestKey, Query) {
        if self.input == LmInput::Raw {
            return (
                RequestKey {
                    reading: WARM_UP_READING.to_owned(),
                    context_tail: String::new(),
                },
                Query::Raw {
                    left_context: String::new(),
                    reading: WARM_UP_READING.to_owned(),
                },
            );
        }
        let prompt = build_prompt_for(
            self.cfg.format,
            &PromptInput {
                profile: None,
                topic: Some(""),
                left_context: "",
                right_context: "",
                reading: WARM_UP_READING,
            },
        );
        (
            RequestKey {
                reading: WARM_UP_READING.to_owned(),
                context_tail: prompt.clone(),
            },
            Query::Prompt(prompt),
        )
    }
}

impl Ranker for LmRanker {
    fn rank(&self, input: &RankInput<'_>, cands: &mut [Candidate]) {
        if input.context.secure || cands.is_empty() {
            return;
        }
        let surfaces = self.scored_surfaces(cands);
        if surfaces.is_empty() {
            return;
        }
        let counters = &self.shared.counters;
        // 締め切りがない呼び出しは、LM を使わない呼び出し（時間切れ率の分母に入れない）
        let Some(deadline) = input.deadline else {
            counters.declined.fetch_add(1, Ordering::Relaxed);
            return;
        };
        // 取り消された先行計算の中の呼び出し（ADR 0074 §6）。要求を出し直さない。時間切れの分母にも入れない
        let cancel = cancel::current().unwrap_or_default();
        if cancel.is_cancelled() {
            counters.cancelled.fetch_add(1, Ordering::Relaxed);
            trace::record_cancel();
            return;
        }
        counters.calls.fetch_add(1, Ordering::Relaxed);
        trace::record_call(self.device());
        let (key, query) = self.build_request_parts(input);

        // 遅れて届いた結果が、同じ変換のものならそのまま使う
        {
            let late = lock(&self.shared.late);
            if let Some((k, scored, infer)) = late.as_ref()
                && *k == key
                && surfaces.iter().all(|s| scored.contains_key(*s))
            {
                let scored = Arc::clone(scored);
                let infer = *infer;
                drop(late);
                trace::record_late_hit(infer);
                self.shared
                    .counters
                    .late_hits
                    .fetch_add(1, Ordering::Relaxed);
                self.apply(input, &scored, cands);
                return;
            }
        }

        // 締め切りを過ぎていれば要求を送らない（変換1回の中の2回目以降の rank が、待ちを重ねないため）
        let wait = deadline
            .saturating_duration_since(Instant::now())
            .min(self.cfg.budget);
        if wait.is_zero() {
            counters.expired.fetch_add(1, Ordering::Relaxed);
            counters.timeouts.fetch_add(1, Ordering::Relaxed);
            trace::record_timeout(Duration::ZERO);
            return;
        }
        // 読み込みが済んでいない間（ワーカーが loader の中、または未読み込み）は、要求だけ送って待たずに辞書の順で戻る
        // （表のモデルの読み込みは冷えると十数秒〜。待つと、変換のたびに締め切りいっぱい待つことになる）
        let loading = self.cfg.no_wait_while_loading && !self.shared.loaded.load(Ordering::Acquire);
        // 同じ要求の処理がまだ続いているなら、重ねて送らずに時間切れとして戻る
        {
            let mut inflight = lock(&self.shared.inflight);
            if inflight.as_ref() == Some(&key) {
                if loading {
                    counters.not_scored.fetch_add(1, Ordering::Relaxed);
                    trace::record_not_scored();
                } else {
                    counters.timeouts.fetch_add(1, Ordering::Relaxed);
                    trace::record_timeout(Duration::ZERO);
                }
                return;
            }
            *inflight = Some(key.clone());
        }

        let (reply_tx, reply_rx) = mpsc::sync_channel::<Replied>(1);
        let request = Request {
            key: key.clone(),
            query,
            candidates: surfaces.iter().map(|s| (*s).to_owned()).collect(),
            reply: reply_tx,
            cancel: cancel.clone(),
        };
        let sent = {
            let tx = lock(&self.tx);
            match tx.as_ref() {
                // キューは無制限。ワーカーは溜まった要求のうち最新だけを処理する（読み込み中に溜まっても軽い）
                Some(tx) => tx.send(Job::Score(request)).is_ok(),
                None => false,
            }
        };
        if !sent {
            clear_inflight(&self.shared, &key);
            counters.timeouts.fetch_add(1, Ordering::Relaxed);
            trace::record_timeout(Duration::ZERO);
            return;
        }
        counters.requests.fetch_add(1, Ordering::Relaxed);
        if loading {
            counters.not_scored.fetch_add(1, Ordering::Relaxed);
            trace::record_not_scored();
            return;
        }

        let waiting_since = Instant::now();
        match reply_rx.recv_timeout(wait) {
            Ok((scored, infer)) => {
                trace::record_reply(waiting_since.elapsed(), infer);
                clear_inflight(&self.shared, &key);
                // `None` は「採点なし」（子が読み込み中・長すぎ）。辞書の順のまま
                match scored {
                    Some(scored) => self.apply(input, &scored, cands),
                    None => trace::record_not_scored(),
                }
            }
            // 取り消されて、ワーカーが返事の送り口を落とした（ADR 0074 §3）。時間切れには数えない
            Err(RecvTimeoutError::Disconnected) if cancel.is_cancelled() => {
                trace::record_cancel();
            }
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
                counters.timeouts.fetch_add(1, Ordering::Relaxed);
                trace::record_timeout(waiting_since.elapsed());
            }
        }
    }

    fn name(&self) -> &str {
        RANKER_NAME
    }
}

impl Drop for LmRanker {
    fn drop(&mut self) {
        // 送信側を閉じるとワーカーが終わる。モデルの解放までスレッドの中で済ませてから戻る
        drop(lock(&self.tx).take());
        if let Some(handle) = lock(&self.worker).take() {
            let _ = handle.join();
        }
    }
}

fn clear_inflight(shared: &Shared, key: &RequestKey) {
    let mut inflight = lock(&shared.inflight);
    if inflight.as_ref() == Some(key) {
        *inflight = None;
    }
}

fn worker_loop(rx: Receiver<Job>, loader: LmLoader, shared: Arc<Shared>, cfg: LmRankerConfig) {
    let counters = &shared.counters;
    let mut scorer: Option<Box<dyn LmScorer>> = None;
    let mut last_load_failure: Option<Instant> = None;
    // 今のモデルの解放までの時間（GPU に載せたときは `idle_unload_gpu`）
    let mut idle_unload = cfg.idle_unload;

    loop {
        let first = if scorer.is_some() {
            match rx.recv_timeout(idle_unload) {
                Ok(r) => r,
                Err(RecvTimeoutError::Timeout) => {
                    // NFR-11: アイドルが続いたのでモデルを解放する
                    scorer = None;
                    shared.device.store(DEVICE_UNKNOWN, Ordering::Release);
                    shared.loaded.store(false, Ordering::Release);
                    counters.unloads.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(r) => r,
                Err(_) => break,
            }
        };

        // 溜まっている要求は最新のものだけを処理する（古い要求の送り主は、もう待っていない）
        let mut newest: Option<Request> = None;
        let mut unloaded: Vec<SyncSender<()>> = Vec::new();
        for job in std::iter::once(first).chain(rx.try_iter()) {
            match job {
                Job::Score(newer) => {
                    if let Some(old) = newest.replace(newer) {
                        if let Some(newer) = &newest {
                            clear_inflight_if_stale(&shared, &old.key, &newer.key);
                        }
                        counters.superseded.fetch_add(1, Ordering::Relaxed);
                    }
                }
                Job::Unload(done) => unloaded.push(done),
            }
        }
        if !unloaded.is_empty() {
            if scorer.take().is_some() {
                shared.device.store(DEVICE_UNKNOWN, Ordering::Release);
                shared.loaded.store(false, Ordering::Release);
                counters.unloads.fetch_add(1, Ordering::Relaxed);
            }
            for done in unloaded {
                let _ = done.send(());
            }
        }
        let Some(req) = newest else {
            continue;
        };

        // 取り消された要求は推論しない。返事の送り口を落とすので、待っている `rank` はすぐ戻る（ADR 0074 §3）
        if req.cancel.is_cancelled() {
            counters.cancelled.fetch_add(1, Ordering::Relaxed);
            clear_inflight(&shared, &req.key);
            continue;
        }

        if scorer.is_none() {
            if shared.retry_load.swap(false, Ordering::AcqRel) {
                last_load_failure = None;
            }
            let blocked = shared.held.load(Ordering::Acquire)
                || last_load_failure.is_some_and(|t| t.elapsed() < cfg.load_retry);
            if !blocked {
                let load_began = Instant::now();
                match loader() {
                    Ok(s) => {
                        lock(&shared.timings).push_load(load_began.elapsed());
                        shared
                            .device
                            .store(device_to_u8(s.device()), Ordering::Release);
                        idle_unload = idle_unload_for(&cfg, s.device());
                        scorer = Some(s);
                        last_load_failure = None;
                        shared.loaded.store(true, Ordering::Release);
                        counters.loads.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(_) => {
                        last_load_failure = Some(Instant::now());
                        counters.load_failures.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        }
        let Some(s) = scorer.as_mut() else {
            clear_inflight(&shared, &req.key);
            continue;
        };

        let (result, infer) = score(s.as_mut(), &req, &shared);
        match result {
            Ok(nlls) if nlls.len() == req.candidates.len() => {
                lock(&shared.timings).push_inference(infer);
                counters.completed.fetch_add(1, Ordering::Relaxed);
                let scored: Scored = Arc::new(req.candidates.iter().cloned().zip(nlls).collect());
                // 待っている人がいれば渡す。もういなければ（時間切れ）、次の同じ変換のために残す
                if req.reply.send((Some(Arc::clone(&scored)), infer)).is_err() {
                    *lock(&shared.late) = Some((req.key.clone(), scored, infer));
                }
            }
            // 取り消しは失敗に数えない。子も捨てない（ADR 0074 §3）。返事の送り口は落とす
            Err(LmError::Cancelled) => {
                counters.cancelled.fetch_add(1, Ordering::Relaxed);
            }
            // 読み込み中・長すぎは、失敗にも時間切れにも数えない。「採点なし」で待っている人を起こし、辞書の順で返す
            Err(LmError::NotReady) => {
                counters.not_scored.fetch_add(1, Ordering::Relaxed);
                let _ = req.reply.send((None, Duration::ZERO));
            }
            Ok(_) | Err(_) => {
                counters.inference_errors.fetch_add(1, Ordering::Relaxed);
                // 別プロセスの子が死んだ scorer は捨てる。次の要求で loader が起動し直す（断念は loader の側）
                if !s.alive() {
                    scorer = None;
                    shared.device.store(DEVICE_UNKNOWN, Ordering::Release);
                    shared.loaded.store(false, Ordering::Release);
                }
            }
        }
        clear_inflight(&shared, &req.key);
    }
    // ワーカーの終了時に、モデルはこのスレッドの中で解放される
    drop(scorer);
    shared.device.store(DEVICE_UNKNOWN, Ordering::Release);
    shared.loaded.store(false, Ordering::Release);
}

/// 1 回の採点。返す時間は LM 1 回の推論だけ（生の入力を整える処理と記録の取得は時計の外）
fn score(
    s: &mut dyn LmScorer,
    req: &Request,
    #[cfg_attr(not(feature = "dev-knobs"), allow(unused_variables))] shared: &Shared,
) -> (Result<Vec<f32>, LmError>, Duration) {
    match &req.query {
        Query::Prompt(prompt) => {
            let started = Instant::now();
            let result = s.nll(prompt, &req.candidates, &req.cancel);
            (result, started.elapsed())
        }
        Query::Raw {
            left_context,
            reading,
        } => {
            let normalized = match s.normalize_raw(left_context, reading) {
                Ok(n) => n,
                // 整えられなければ採点しない（辞書だけの順位に戻る）
                Err(e) => return (Err(e), Duration::ZERO),
            };
            let started = Instant::now();
            let result = s.nll_raw(&normalized, &req.candidates, &req.cancel);
            let elapsed = started.elapsed();
            #[cfg(feature = "dev-knobs")]
            {
                *lock(&shared.last_call_note) = s.call_note();
            }
            (result, elapsed)
        }
    }
}

/// 読み込んだ装置に応じた、解放までの時間。GPU で `idle_unload_gpu` があればそれ、なければ `idle_unload`
fn idle_unload_for(cfg: &LmRankerConfig, device: LmDevice) -> Duration {
    match (device, cfg.idle_unload_gpu) {
        (LmDevice::Gpu, Some(gpu)) => gpu,
        _ => cfg.idle_unload,
    }
}

/// 置き換えられた古い要求のキーを inflight から外す（新しい要求のキーが入っていれば残す）
fn clear_inflight_if_stale(shared: &Shared, old: &RequestKey, newer: &RequestKey) {
    if old != newer {
        clear_inflight(shared, old);
    }
}

#[cfg(test)]
mod tests;
