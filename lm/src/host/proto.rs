//! エンジンと `ikari-lm-host` の間の取り決め（ADR 0060 Q4）。標準入出力のパイプに、枠つきのバイト列を流す。
//!
//! - 枠: 長さ（u32、リトルエンディアン）+ 中身。中身は [`MAX_FRAME_BYTES`] まで。超えたら相手が壊れたと見なす。
//! - 親 → 子（stdin）: [`Request`]。**親が stdin を閉じたら、子は終わる**（終了の合図は別に持たない）。
//! - 子 → 親（stdout）: [`Reply`]。最初の 1 枚は `Ready`（読み込みが済んだ）か `Failed`（読み込めなかった）。
//!   以降は、`Score` 1 つにつき、同じ `id` の `Scores` か `Failed` を 1 枚。
//! - 版 2（ADR 0074 §3.1）: 親 → 子の `Cancel { id }`（「`id` とそれより古い要求は要らない」）。返事はない。
//!   取り消された `Score` にも返事は 1 枚来る（`Scores` か `Failed { kind: Cancelled }`）。
//! - 文字列は長さ（u32）+ UTF-8。プロンプトは改行やタブを含みうるので、行では区切らない。
//! - NLL は f32 のビット列のまま運ぶ（同じプロセスで採点したときと値が変わらない。無限大も通る）。
//! - 版（[`PROTOCOL_VERSION`]）は `Ready` に入れる。違えば親は子を使わない。子はエンジンと同じ場所に置き、
//!   一緒に入れ替える前提（別々に更新しない）。古い版との併存は持たない（版の照合で止まる）。
//! - 版 3（ADR 0089 §8.2）: `Score` の入力を [`ScoreInput`]（zenz のプロンプトか、reranker の左文脈と読み）に分けた。
//!   `Ready` に要求した装置（[`ComputeUnits`]）と実際の装置（[`LmDevice`]。`NeuralEngine` を足した）を入れた。
//!   子 → 親の [`Reply::NotReady`]（採点しない。失敗に数えない。理由は [`NotReadyReason`]）を足した。
//!   `Ready` のあとの `Failed { id: 0, kind: Load }` は、後の形（L）の読み込みの失敗の知らせ（入力を待たずに 1 回だけ。
//!   親は子を起こし直す。[`FailKind::Load`] の説明）。要求の `id` は 1 から（0 は入力に結び付かない知らせに使う）。
//!   `Ready` のあとの [`Reply::Loaded`] は、全部の形（L まで）の読み込みが済んだ知らせ（入力を待たずに 1 回だけ）。
//!   親はこれで全部の読み込みの締め切り（`HostLimits::full_load_deadline`。ADR 0089 §8.3 の (2)）を止める。
//!   `Ready` のあとに来るのは、`Loaded` か `Failed { id: 0, kind: Load }` のどちらか 1 枚（zenz は M・L の区別が
//!   ないので、`Ready` の直後に `Loaded` を送る）。
//! - 版 4（ADR 0091 §10.2）: `Ready` に、読んだモデルの形（[`ModelFormKind`]。gguf は無し）を入れた。読み込みの失敗
//!   （[`FailKind::Load`]）に固定の語の理由（[`LoadFailReason`]）を足した。機種の語を返すだけの子（`--print-arch`）の
//!   返事 [`Reply::Arch`] を足した（1 枚だけ書いて終わる。求められなければ `Failed { id: 0, kind: Load }`）。

use std::io::{self, Read, Write};

use crate::host::cage::{ComputeUnits, ModelFormKind};
use crate::placement::GpuState;
use crate::scorer::LmDevice;

/// 取り決めの版。枠や欄の意味を変えたら上げる
pub const PROTOCOL_VERSION: u16 = 4;
/// 枠の中身の上限（バイト）。プロンプト（左文脈 40 字ほど + 読み 256 字まで）と候補 32 個が十分に入る
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;

const TAG_SCORE: u8 = 0x01;
const TAG_CANCEL: u8 = 0x02;
const TAG_READY: u8 = 0x81;
const TAG_SCORES: u8 = 0x82;
const TAG_FAILED: u8 = 0x83;
const TAG_NOT_READY: u8 = 0x84;
const TAG_LOADED: u8 = 0x85;
const TAG_ARCH: u8 = 0x86;

const INPUT_PROMPT: u8 = 0;
const INPUT_RAW: u8 = 1;

const DEVICE_UNKNOWN: u8 = 0;
const DEVICE_CPU: u8 = 1;
const DEVICE_GPU: u8 = 2;
const DEVICE_NEURAL_ENGINE: u8 = 3;

const NOT_READY_LOADING: u8 = 1;
const NOT_READY_TOO_LONG: u8 = 2;
const NOT_READY_LOAD_FAILED: u8 = 3;

const COMPUTE_NEURAL_ENGINE: u8 = 1;
const COMPUTE_GPU: u8 = 2;
const COMPUTE_CPU: u8 = 3;

const FORM_NONE: u8 = 0;
const FORM_CORE_ML: u8 = 1;
const FORM_CORE_AI: u8 = 2;

const LOAD_UNREADABLE: u8 = 1;
const LOAD_GOLDEN_MISMATCH: u8 = 2;
const LOAD_TOO_SLOW: u8 = 3;

const FAIL_LOAD: u8 = 1;
const FAIL_INFERENCE: u8 = 2;
const FAIL_CANCELLED: u8 = 3;

/// 失敗の文面の上限（バイト）。超えた分は切る
const MAX_MESSAGE_BYTES: usize = 512;

/// 採点の入力（版 3。ADR 0089 §8.2 の 1）
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScoreInput {
    /// ikari が作ったプロンプトの文字列（zenz）
    Prompt(String),
    /// 左文脈と読み（reranker）。左文脈は親が表の窓（`RerankerProfile::left_send_chars`）で切ってから送る。
    /// かなの整えは子の中の reranker のコードが行う
    Raw { left: String, reading: String },
}

/// 親 → 子
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// `input` に続けて各候補を出す確率の負の対数を求める（`LmScorer::nll`。点の向きは reranker も同じ）
    Score {
        id: u64,
        input: ScoreInput,
        candidates: Vec<String>,
    },
    /// `id` とそれより古い要求は要らない（返事はない。ADR 0074 §3.1）
    Cancel { id: u64 },
}

/// 採点しない理由（[`Reply::NotReady`]。どれも失敗に数えない。親はその変換を LM なし（辞書の順）で返す）。
/// ADR 0089 §8.2 の 5 の対応: 読み手の `NotReady(Loading)` → `Loading`、`Fallback(ReadingTooLong)` と
/// `NotReady(NotRequested)`（XL。0.1.0 では読まない）→ `TooLong`、`NotReady(Failed)`（L の読み込みの失敗）→ `LoadFailed`
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NotReadyReason {
    /// その長さの入力の形（L）が、まだ読み込み中
    Loading,
    /// 読みが長すぎる（どの読んだ形にも入らない。XL を読まない 0.1.0 では、L を超える長さ）
    TooLong,
    /// その長さの入力の形の読み込みに失敗した（失敗は `Failed { id: 0, kind: Load }` で知らせ、親はそれで数える。
    /// こちらは入力ごとには数えない。親が知らせを読む前に届いた要求への返事）
    LoadFailed,
}

/// 読み込みの失敗の理由（版 4。ADR 0091 §5.3、§10.2。`core-ml` に落とした理由としてログと画面に出す固定の語）
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LoadFailReason {
    /// 読めない（ファイルが無い・壊れている、OS やビルドが読めない、装置に載らない）。`core-ml` と gguf の失敗はこれだけ
    Unreadable,
    /// 最初の読み込みの小さな golden の点が、許す差を外れた
    GoldenMismatch,
    /// 最初の読み込みの採点が、時間の上限を越えた
    TooSlow,
}

impl LoadFailReason {
    pub const ALL: [LoadFailReason; 3] = [
        LoadFailReason::Unreadable,
        LoadFailReason::GoldenMismatch,
        LoadFailReason::TooSlow,
    ];

    /// ログの固定の語
    pub fn word(self) -> &'static str {
        match self {
            LoadFailReason::Unreadable => "unreadable",
            LoadFailReason::GoldenMismatch => "golden-mismatch",
            LoadFailReason::TooSlow => "too-slow",
        }
    }
}

/// 失敗の種類
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailKind {
    /// モデルを読み込めなかった（`Ready` の代わりに 1 枚だけ来る。`id` は 0）。
    /// 版 3: `Ready` のあとに `id` 0 で来たら、後の形（L）の読み込みの失敗の知らせ（ADR 0089 §8.2 の 5）。
    /// 子は入力を待たずに 1 回だけ送る（[`Reply::Loaded`] の代わり）。親は全部の読み込みの締め切り（§8.3 の (2)）を
    /// 越えたときと同じに扱う: 子を起こし直し、M の採点の成功では戻らない数に数える（上限で諦める）。
    /// 理由: 失敗を成功で戻る数に入れると、次の M の成功で 0 に戻り、L の無い子を使い続ける。入力ごとの
    /// `Failed { Inference }` にしないのは、知らせを入力に結び付けず、長い読みを打たなくても親が気づけるように。
    /// 版 4: 理由の固定の語を持つ
    Load(LoadFailReason),
    /// この要求の採点に失敗した（子は生きていて、次の要求を受ける）
    Inference,
    /// この要求は取り消された（`Cancel` を受けた。失敗には数えない）
    Cancelled,
}

/// 子 → 親
#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    /// 読み込みが済んだ（reranker は M の形の読み込みと温めが済んだ時点。ADR 0089 §8.2 の 3）。
    /// 要求した装置と実際の装置、GPU の扱い（`lm_load` のログの語。ADR 0059 §2.3）を運ぶ
    Ready {
        version: u16,
        /// 子が起動の引数で受けた装置（zenz は `--gpu on` が `Gpu`、`off`・`cpu` が `Cpu`）。**ログと照合の材料だけ**。
        /// 画面とエンジンの proto の「要求した装置」（`HelloReply.lm_requested_device`・`LmReport.requested_device`）は、
        /// エンジンの設定値（`engine.lm_compute`）から入れる（子の報せを使わない）
        requested: ComputeUnits,
        /// 実際の装置（判定できなければ `Unknown`）
        device: LmDevice,
        gpu: GpuState,
        /// 登録されたデバイスの要約（`cpu,vulkan:IntegratedGpu`）
        devices: String,
        /// 読んだモデルの形（版 4。ADR 0091 §10.2）。gguf（zenz）は None
        form: Option<ModelFormKind>,
    },
    /// 機種の語（版 4。`--print-arch` の子だけ。`AIModel.deviceArchitectureName` の文字列そのまま。ADR 0091 §3）。
    /// 子から来た文字列なので、**親が長さと文字の種類を検査してから使う**（検査の上限は未決定で、ここでは見ない。
    /// 検査の前にログに書かない。組を引くのは [`ikari_resource::core_ai_package`] の完全一致だけ）
    Arch { word: String },
    /// 全部の形（L まで）の読み込みが済んだ（版 3。ADR 0089 §8.3 の (2)）。`Ready` のあとに 1 回だけ、入力を待たずに来る。
    /// 入力に結び付かない知らせなので `id` を持たない（`Failed { id: 0, kind: Load }` と対になる）。
    /// 親はこれを受けたら全部の読み込みの締め切りを止める。来ないまま締め切りを越えたら、L の読み込みの失敗と同じに扱う
    Loaded,
    /// 要求 `id` の結果。長さは候補の数と同じ
    Scores { id: u64, nll: Vec<f32> },
    /// 要求 `id` を採点しない（版 3。失敗に数えない。親はその変換を LM なしで返す）
    NotReady { id: u64, reason: NotReadyReason },
    Failed {
        id: u64,
        kind: FailKind,
        /// 説明。エンジンはログに書かない（パスを含みうる。NFR-19）
        message: String,
    },
}

/// 中身を読めなかった
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Malformed(pub &'static str);

impl std::fmt::Display for Malformed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "malformed lm-host frame: {}", self.0)
    }
}

impl std::error::Error for Malformed {}

fn put_str(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u32).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
}

fn device_byte(d: LmDevice) -> u8 {
    match d {
        LmDevice::Unknown => DEVICE_UNKNOWN,
        LmDevice::Cpu => DEVICE_CPU,
        LmDevice::Gpu => DEVICE_GPU,
        LmDevice::NeuralEngine => DEVICE_NEURAL_ENGINE,
    }
}

fn compute_byte(c: ComputeUnits) -> u8 {
    match c {
        ComputeUnits::NeuralEngine => COMPUTE_NEURAL_ENGINE,
        ComputeUnits::Gpu => COMPUTE_GPU,
        ComputeUnits::Cpu => COMPUTE_CPU,
    }
}

fn truncate_message(s: &str) -> &str {
    if s.len() <= MAX_MESSAGE_BYTES {
        return s;
    }
    let mut end = MAX_MESSAGE_BYTES;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

struct Cursor<'a> {
    rest: &'a [u8],
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Malformed> {
        if self.rest.len() < n {
            return Err(Malformed("truncated"));
        }
        let (head, tail) = self.rest.split_at(n);
        self.rest = tail;
        Ok(head)
    }

    fn u8(&mut self) -> Result<u8, Malformed> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, Malformed> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, Malformed> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self) -> Result<u64, Malformed> {
        let b = self.take(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(b);
        Ok(u64::from_le_bytes(a))
    }

    fn string(&mut self) -> Result<String, Malformed> {
        let n = self.u32()? as usize;
        let bytes = self.take(n)?;
        String::from_utf8(bytes.to_vec()).map_err(|_| Malformed("not utf-8"))
    }

    /// 残りに入りうる数か（1 件が `each` バイト以上。壊れた数で大きな確保をしない）
    fn count(&mut self, each: usize) -> Result<usize, Malformed> {
        let n = self.u32()? as usize;
        if n > self.rest.len() / each {
            return Err(Malformed("count exceeds frame"));
        }
        Ok(n)
    }

    fn end(&self) -> Result<(), Malformed> {
        if self.rest.is_empty() {
            Ok(())
        } else {
            Err(Malformed("trailing bytes"))
        }
    }
}

impl Request {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Request::Score {
                id,
                input,
                candidates,
            } => {
                out.push(TAG_SCORE);
                out.extend_from_slice(&id.to_le_bytes());
                match input {
                    ScoreInput::Prompt(prompt) => {
                        out.push(INPUT_PROMPT);
                        put_str(&mut out, prompt);
                    }
                    ScoreInput::Raw { left, reading } => {
                        out.push(INPUT_RAW);
                        put_str(&mut out, left);
                        put_str(&mut out, reading);
                    }
                }
                out.extend_from_slice(&(candidates.len() as u32).to_le_bytes());
                for c in candidates {
                    put_str(&mut out, c);
                }
            }
            Request::Cancel { id } => {
                out.push(TAG_CANCEL);
                out.extend_from_slice(&id.to_le_bytes());
            }
        }
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Request, Malformed> {
        let mut c = Cursor { rest: bytes };
        match c.u8()? {
            TAG_SCORE => {
                let id = c.u64()?;
                let input = match c.u8()? {
                    INPUT_PROMPT => ScoreInput::Prompt(c.string()?),
                    INPUT_RAW => {
                        let left = c.string()?;
                        let reading = c.string()?;
                        ScoreInput::Raw { left, reading }
                    }
                    _ => return Err(Malformed("unknown input kind")),
                };
                let n = c.count(4)?;
                let mut candidates = Vec::with_capacity(n);
                for _ in 0..n {
                    candidates.push(c.string()?);
                }
                c.end()?;
                Ok(Request::Score {
                    id,
                    input,
                    candidates,
                })
            }
            TAG_CANCEL => {
                let id = c.u64()?;
                c.end()?;
                Ok(Request::Cancel { id })
            }
            _ => Err(Malformed("unknown request tag")),
        }
    }
}

impl Reply {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Reply::Ready {
                version,
                requested,
                device,
                gpu,
                devices,
                form,
            } => {
                out.push(TAG_READY);
                out.extend_from_slice(&version.to_le_bytes());
                out.push(compute_byte(*requested));
                out.push(device_byte(*device));
                put_str(&mut out, gpu.word());
                put_str(&mut out, truncate_message(devices));
                out.push(match form {
                    None => FORM_NONE,
                    Some(ModelFormKind::CoreMl) => FORM_CORE_ML,
                    Some(ModelFormKind::CoreAi) => FORM_CORE_AI,
                });
            }
            Reply::Arch { word } => {
                out.push(TAG_ARCH);
                put_str(&mut out, truncate_message(word));
            }
            Reply::Loaded => out.push(TAG_LOADED),
            Reply::Scores { id, nll } => {
                out.push(TAG_SCORES);
                out.extend_from_slice(&id.to_le_bytes());
                out.extend_from_slice(&(nll.len() as u32).to_le_bytes());
                for v in nll {
                    out.extend_from_slice(&v.to_bits().to_le_bytes());
                }
            }
            Reply::NotReady { id, reason } => {
                out.push(TAG_NOT_READY);
                out.extend_from_slice(&id.to_le_bytes());
                out.push(match reason {
                    NotReadyReason::Loading => NOT_READY_LOADING,
                    NotReadyReason::TooLong => NOT_READY_TOO_LONG,
                    NotReadyReason::LoadFailed => NOT_READY_LOAD_FAILED,
                });
            }
            Reply::Failed { id, kind, message } => {
                out.push(TAG_FAILED);
                out.extend_from_slice(&id.to_le_bytes());
                out.push(match kind {
                    FailKind::Load(_) => FAIL_LOAD,
                    FailKind::Inference => FAIL_INFERENCE,
                    FailKind::Cancelled => FAIL_CANCELLED,
                });
                if let FailKind::Load(reason) = kind {
                    out.push(match reason {
                        LoadFailReason::Unreadable => LOAD_UNREADABLE,
                        LoadFailReason::GoldenMismatch => LOAD_GOLDEN_MISMATCH,
                        LoadFailReason::TooSlow => LOAD_TOO_SLOW,
                    });
                }
                put_str(&mut out, truncate_message(message));
            }
        }
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Reply, Malformed> {
        let mut c = Cursor { rest: bytes };
        match c.u8()? {
            TAG_READY => {
                let version = c.u16()?;
                // 版が違う相手は、ここの形も違いうる。版の照合は呼び出し側がするので、版が違えば欄を読まずに返す
                if version != PROTOCOL_VERSION {
                    return Ok(Reply::Ready {
                        version,
                        requested: ComputeUnits::default(),
                        device: LmDevice::Unknown,
                        gpu: GpuState::Unknown,
                        devices: String::new(),
                        form: None,
                    });
                }
                let requested = match c.u8()? {
                    COMPUTE_NEURAL_ENGINE => ComputeUnits::NeuralEngine,
                    COMPUTE_GPU => ComputeUnits::Gpu,
                    COMPUTE_CPU => ComputeUnits::Cpu,
                    _ => return Err(Malformed("unknown compute units")),
                };
                let device = match c.u8()? {
                    DEVICE_CPU => LmDevice::Cpu,
                    DEVICE_GPU => LmDevice::Gpu,
                    DEVICE_NEURAL_ENGINE => LmDevice::NeuralEngine,
                    DEVICE_UNKNOWN => LmDevice::Unknown,
                    _ => return Err(Malformed("unknown device")),
                };
                // 版が違う相手の語は読めなくてよい（版の照合は呼び出し側がする）
                let gpu = GpuState::parse(&c.string()?).unwrap_or(GpuState::Unknown);
                let devices = c.string()?;
                let form = match c.u8()? {
                    FORM_NONE => None,
                    FORM_CORE_ML => Some(ModelFormKind::CoreMl),
                    FORM_CORE_AI => Some(ModelFormKind::CoreAi),
                    _ => return Err(Malformed("unknown model form")),
                };
                c.end()?;
                Ok(Reply::Ready {
                    version,
                    requested,
                    device,
                    gpu,
                    devices,
                    form,
                })
            }
            TAG_ARCH => {
                let word = c.string()?;
                c.end()?;
                Ok(Reply::Arch { word })
            }
            TAG_LOADED => {
                c.end()?;
                Ok(Reply::Loaded)
            }
            TAG_SCORES => {
                let id = c.u64()?;
                let n = c.count(4)?;
                let mut nll = Vec::with_capacity(n);
                for _ in 0..n {
                    nll.push(f32::from_bits(c.u32()?));
                }
                c.end()?;
                Ok(Reply::Scores { id, nll })
            }
            TAG_NOT_READY => {
                let id = c.u64()?;
                let reason = match c.u8()? {
                    NOT_READY_LOADING => NotReadyReason::Loading,
                    NOT_READY_TOO_LONG => NotReadyReason::TooLong,
                    NOT_READY_LOAD_FAILED => NotReadyReason::LoadFailed,
                    _ => return Err(Malformed("unknown not-ready reason")),
                };
                c.end()?;
                Ok(Reply::NotReady { id, reason })
            }
            TAG_FAILED => {
                let id = c.u64()?;
                let kind = match c.u8()? {
                    FAIL_LOAD => FailKind::Load(match c.u8()? {
                        LOAD_UNREADABLE => LoadFailReason::Unreadable,
                        LOAD_GOLDEN_MISMATCH => LoadFailReason::GoldenMismatch,
                        LOAD_TOO_SLOW => LoadFailReason::TooSlow,
                        _ => return Err(Malformed("unknown load failure reason")),
                    }),
                    FAIL_INFERENCE => FailKind::Inference,
                    FAIL_CANCELLED => FailKind::Cancelled,
                    _ => return Err(Malformed("unknown failure kind")),
                };
                let message = c.string()?;
                c.end()?;
                Ok(Reply::Failed { id, kind, message })
            }
            _ => Err(Malformed("unknown reply tag")),
        }
    }
}

/// 枠を 1 枚書いて flush する
pub fn write_frame(w: &mut impl Write, payload: &[u8]) -> io::Result<()> {
    if payload.len() > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "lm-host frame too large",
        ));
    }
    w.write_all(&(payload.len() as u32).to_le_bytes())?;
    w.write_all(payload)?;
    w.flush()
}

/// 枠を 1 枚読む。枠の境目で流れが終わっていれば `None`（相手が閉じた）
pub fn read_frame(r: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut len = [0u8; 4];
    let mut filled = 0;
    while filled < len.len() {
        match r.read(&mut len[filled..]) {
            Ok(0) if filled == 0 => return Ok(None),
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "lm-host frame too large",
        ));
    }
    let mut payload = vec![0u8; len];
    r.read_exact(&mut payload)?;
    Ok(Some(payload))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn score() -> Request {
        Request::Score {
            id: 7,
            // 改行、タブ、zenz のタグ（U+EE00 台）がそのまま通る
            input: ScoreInput::Prompt("\u{EE02}左の\n文脈\t\u{EE00}よみ\u{EE01}".to_owned()),
            candidates: vec!["今日".to_owned(), String::new(), "京".to_owned()],
        }
    }

    #[test]
    fn request_round_trips() {
        let r = score();
        assert_eq!(Request::decode(&r.encode()), Ok(r));
        let raw = Request::Score {
            id: 8,
            input: ScoreInput::Raw {
                left: "左の文脈".to_owned(),
                reading: "きょう".to_owned(),
            },
            candidates: vec!["今日".to_owned()],
        };
        assert_eq!(Request::decode(&raw.encode()), Ok(raw));
        let c = Request::Cancel { id: u64::MAX };
        assert_eq!(Request::decode(&c.encode()), Ok(c));
        // 取り消しが運ぶのは番号だけ
        assert_eq!(Request::Cancel { id: 1 }.encode().len(), 1 + 8);
        let mut extra = Request::Cancel { id: 1 }.encode();
        extra.push(0);
        assert_eq!(Request::decode(&extra), Err(Malformed("trailing bytes")));
    }

    #[test]
    fn replies_round_trip_with_exact_floats() {
        let nll = vec![0.1_f32, f32::INFINITY, 12.345_678, -0.0, f32::MIN_POSITIVE];
        let r = Reply::Scores {
            id: u64::MAX,
            nll: nll.clone(),
        };
        let Ok(Reply::Scores { nll: back, .. }) = Reply::decode(&r.encode()) else {
            panic!("decode failed");
        };
        let bits = |v: &[f32]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
        assert_eq!(bits(&back), bits(&nll));

        for r in [
            Reply::Ready {
                version: PROTOCOL_VERSION,
                requested: ComputeUnits::Gpu,
                device: LmDevice::Gpu,
                gpu: GpuState::FallbackLoadFailed,
                devices: "cpu,vulkan:IntegratedGpu".to_owned(),
                form: None,
            },
            Reply::Ready {
                version: PROTOCOL_VERSION,
                requested: ComputeUnits::NeuralEngine,
                device: LmDevice::NeuralEngine,
                gpu: GpuState::Unknown,
                devices: String::new(),
                form: Some(ModelFormKind::CoreMl),
            },
            Reply::Ready {
                version: PROTOCOL_VERSION,
                requested: ComputeUnits::NeuralEngine,
                device: LmDevice::NeuralEngine,
                gpu: GpuState::NotBuilt,
                devices: String::new(),
                form: Some(ModelFormKind::CoreAi),
            },
            Reply::Arch {
                word: "h16g".to_owned(),
            },
            Reply::Loaded,
            Reply::NotReady {
                id: 9,
                reason: NotReadyReason::Loading,
            },
            Reply::NotReady {
                id: 10,
                reason: NotReadyReason::TooLong,
            },
            Reply::NotReady {
                id: 11,
                reason: NotReadyReason::LoadFailed,
            },
            Reply::Failed {
                id: 0,
                kind: FailKind::Load(LoadFailReason::Unreadable),
                message: "読めない".to_owned(),
            },
            Reply::Failed {
                id: 0,
                kind: FailKind::Load(LoadFailReason::GoldenMismatch),
                message: String::new(),
            },
            Reply::Failed {
                id: 0,
                kind: FailKind::Load(LoadFailReason::TooSlow),
                message: String::new(),
            },
            Reply::Failed {
                id: 3,
                kind: FailKind::Inference,
                message: String::new(),
            },
            Reply::Failed {
                id: 4,
                kind: FailKind::Cancelled,
                message: String::new(),
            },
        ] {
            assert_eq!(Reply::decode(&r.encode()), Ok(r));
        }
    }

    #[test]
    fn decode_rejects_truncated_trailing_and_unknown() {
        let bytes = score().encode();
        for cut in 0..bytes.len() {
            assert!(Request::decode(&bytes[..cut]).is_err(), "cut at {cut}");
        }
        let mut extra = bytes.clone();
        extra.push(0);
        assert_eq!(Request::decode(&extra), Err(Malformed("trailing bytes")));
        assert!(Request::decode(&[0x7f]).is_err());
        assert!(Reply::decode(&[0x01]).is_err());
        // 候補の数が枠に入りきらない値なら、確保する前に断る
        let mut huge = vec![TAG_SCORES];
        huge.extend_from_slice(&1u64.to_le_bytes());
        huge.extend_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(Reply::decode(&huge), Err(Malformed("count exceeds frame")));
    }

    /// 版の違う `Ready` は、欄を読まずに版だけを返す（呼び出し側が版の違いで子を使わない）
    #[test]
    fn a_ready_of_another_version_reports_only_the_version() {
        let mut old = vec![TAG_READY];
        old.extend_from_slice(&(PROTOCOL_VERSION - 1).to_le_bytes());
        old.push(DEVICE_GPU);
        let Ok(Reply::Ready { version, .. }) = Reply::decode(&old) else {
            panic!("decode failed");
        };
        assert_eq!(version, PROTOCOL_VERSION - 1);
        // 知らない入力の種類は読めない
        let mut bad = vec![TAG_SCORE];
        bad.extend_from_slice(&1u64.to_le_bytes());
        bad.push(9);
        assert_eq!(Request::decode(&bad), Err(Malformed("unknown input kind")));
    }

    /// 形と読み込みの失敗の理由は、知らない番号を読まない。理由の語は重ならない
    #[test]
    fn unknown_forms_and_load_reasons_are_malformed() {
        let mut ready = Reply::Ready {
            version: PROTOCOL_VERSION,
            requested: ComputeUnits::NeuralEngine,
            device: LmDevice::Unknown,
            gpu: GpuState::NotBuilt,
            devices: String::new(),
            form: Some(ModelFormKind::CoreMl),
        }
        .encode();
        *ready.last_mut().unwrap() = 9;
        assert_eq!(Reply::decode(&ready), Err(Malformed("unknown model form")));
        let mut failed = Reply::Failed {
            id: 0,
            kind: FailKind::Load(LoadFailReason::Unreadable),
            message: String::new(),
        }
        .encode();
        // 種別、番号（8 バイト）、失敗の種類のあとが理由
        failed[10] = 9;
        assert_eq!(
            Reply::decode(&failed),
            Err(Malformed("unknown load failure reason"))
        );
        assert_eq!(
            LoadFailReason::ALL.map(LoadFailReason::word),
            ["unreadable", "golden-mismatch", "too-slow"]
        );
    }

    #[test]
    fn long_messages_are_cut_at_a_char_boundary() {
        let r = Reply::Failed {
            id: 1,
            kind: FailKind::Inference,
            message: "あ".repeat(1000),
        };
        let Ok(Reply::Failed { message, .. }) = Reply::decode(&r.encode()) else {
            panic!("decode failed");
        };
        assert!(message.len() <= MAX_MESSAGE_BYTES);
        assert!(message.chars().all(|c| c == 'あ'));
    }

    #[test]
    fn frames_round_trip_and_report_a_clean_end() {
        let mut buf = Vec::new();
        write_frame(&mut buf, b"abc").unwrap();
        write_frame(&mut buf, b"").unwrap();
        let mut r = buf.as_slice();
        assert_eq!(read_frame(&mut r).unwrap().as_deref(), Some(&b"abc"[..]));
        assert_eq!(read_frame(&mut r).unwrap().as_deref(), Some(&b""[..]));
        assert_eq!(read_frame(&mut r).unwrap(), None);
    }

    #[test]
    fn frames_reject_oversize_and_mid_frame_end() {
        let too_big = ((MAX_FRAME_BYTES + 1) as u32).to_le_bytes();
        assert!(read_frame(&mut too_big.as_slice()).is_err());
        assert!(write_frame(&mut Vec::new(), &vec![0u8; MAX_FRAME_BYTES + 1]).is_err());
        // 長さの途中、中身の途中で終わるのは、きれいな終わりではない
        assert!(read_frame(&mut [1u8, 0].as_slice()).is_err());
        assert!(read_frame(&mut [4u8, 0, 0, 0, 1].as_slice()).is_err());
    }
}
