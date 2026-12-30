//! 読み込みと採点の型（OS に依らない）。

use std::fmt;
use std::time::Duration;

use crate::spec::Stage;

/// Core ML の計算の装置（ADR 0089 §8.1 の `ComputeUnits` と 1 対 1）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Units {
    /// CPU と Neural Engine（既定）
    #[default]
    CpuAndNe,
    /// CPU と GPU
    CpuAndGpu,
    /// CPU だけ
    CpuOnly,
}

/// 読み込みの指定。最初の段（M）はその場で読み、残り（L。`load_xl` なら XL も）は別のスレッドで順に読む
/// （ADR 0089 §8.2 の 3・4。1 つのプロセスの中で並べて読んでも全体は短くならず、M が待たされるため）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoadOptions {
    pub units: Units,
    /// 段ごとに 1 回ずつ決まった短い入力を流す（温め）
    pub warm_up: bool,
    /// 呼ぶ側が知っている入力の仕様の版（`ikari_resource::RerankerProfile::inputs_version`）。入出力の記述の
    /// `inputs_spec` の版と違えば読み込みの失敗
    pub inputs_version: u32,
    /// XL も裏で読む（0.1.0 の製品は読まない。ADR 0089 §8.2 の 4。開発の検証だけ）
    pub load_xl: bool,
}

/// 裏の段を全部読み終えた（または失敗した）ときに、読み込みのスレッドから 1 回だけ呼ぶもの
/// （子はこれで `Loaded` か `Failed { id: 0, kind: Load }` を送る。ADR 0089 §8.2 の 5）。
/// 呼ぶのは、読んだ段を採点の側へ渡したあと（このあとの採点は、その段を使える）
pub type BackgroundDone = Box<dyn FnOnce(Result<(), LoadError>) + Send>;

/// 段が使えない理由。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotReady {
    /// 裏で読み込み中。あとで呼べば使える
    Loading,
    /// 読むように指定していない
    NotRequested,
    /// 読み込みか温めが失敗した。作り直すまで使えない
    Failed(String),
}

/// 段の今の状態。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StageState {
    Ready,
    NotReady(NotReady),
}

/// 読み込みの記録（その場で読んだ段の分）。ここの時間は LM 1 回の時間に入れない
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadReport {
    /// 入力の仕様（入出力の記述の `inputs_spec`）
    pub inputs_spec: &'static str,
    /// 入力の仕様の段（入力はこの段で作る）
    pub stages: &'static [Stage],
    /// その場で読んだ段の読み込みの時間
    pub load: Vec<(&'static str, Duration)>,
    /// その場で読んだ段の温めの時間。`warm_up` が false なら空
    pub warm_up: Vec<(&'static str, Duration)>,
}

/// 1 回の採点の結果。
#[derive(Debug, Clone, PartialEq)]
pub struct Scored {
    /// 候補と同じ数。小さいほど上。すべて有限
    pub scores: Vec<f32>,
    pub report: CallReport,
}

/// 1 回の採点の記録。本文は入れない。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallReport {
    pub stage: &'static str,
    pub n: usize,
    pub shared_tokens: usize,
    /// 切る前
    pub longest_cand_tokens: usize,
    pub truncated: usize,
    pub left_dropped: usize,
    /// トークン化 + build、feeds、predict、取り出し（切り分け用）
    pub phases: [Duration; 4],
}

/// 段に入らない理由。辞書の順に流すのは呼ぶ側。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FallbackReason {
    /// 左文脈を全部削っても、読みだけで長い段の P を超える
    ReadingTooLong,
}

impl FallbackReason {
    /// 固定の語
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadingTooLong => "reading_too_long",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScoreError {
    Fallback(FallbackReason),
    /// 33 個以上の候補、空の表記など
    Input(String),
    CoreMl {
        function: String,
        message: String,
    },
    /// Core AI の推論の失敗、または表引きの失敗（範囲の外の ID を含む）。固定の語だけ
    CoreAi {
        function: String,
        word: &'static str,
    },
    /// 入力が要る段を使えない（裏で読み込み中、読まない、読み込みに失敗した）。呼ぶ側は辞書の順のまま出す
    NotReady {
        stage: &'static str,
        reason: NotReady,
    },
    /// 点に NaN や無限大がある
    NonFinite {
        function: String,
    },
    /// 分けた呼び出しの間で取り消された（詰めた並びだけ。`Reranker::score_until`）
    Cancelled,
}

impl fmt::Display for ScoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Fallback(r) => write!(f, "fallback: {}", r.as_str()),
            Self::Input(m) => write!(f, "入力: {m}"),
            Self::NotReady { stage, reason } => match reason {
                NotReady::Loading => write!(f, "段 {stage} はまだ読めていない"),
                NotReady::NotRequested => write!(f, "段 {stage} は読んでいない"),
                NotReady::Failed(m) => write!(f, "段 {stage} の読み込みに失敗: {m}"),
            },
            Self::CoreMl { function, message } => write!(f, "Core ML（{function}）: {message}"),
            Self::CoreAi { function, word } => write!(f, "Core AI（{function}）: {word}"),
            Self::NonFinite { function } => write!(f, "有限でない点（{function}）"),
            Self::Cancelled => write!(f, "取り消し"),
        }
    }
}

impl std::error::Error for ScoreError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadError {
    Manifest(String),
    Spec(String),
    Tokenizer(String),
    CoreMl {
        function: String,
        message: String,
    },
    WarmUp {
        function: String,
        message: String,
    },
    /// Core AI の表を使えない（固定の語）
    Table(&'static str),
    /// Core AI の読み込みに失敗した（固定の語）
    CoreAi {
        function: String,
        word: &'static str,
    },
    /// 小さな golden の点が合わない（ADR 0091 §5.3）
    GoldenMismatch {
        function: String,
    },
    /// golden の採点が、時間の上限を越えた（同上）
    TooSlow {
        function: String,
    },
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Manifest(m) => write!(f, "manifest: {m}"),
            Self::Spec(m) => write!(f, "契約: {m}"),
            Self::Tokenizer(m) => write!(f, "tokenizer: {m}"),
            Self::CoreMl { function, message } => write!(f, "Core ML（{function}）: {message}"),
            Self::WarmUp { function, message } => write!(f, "温め（{function}）: {message}"),
            Self::Table(word) => write!(f, "表: {word}"),
            Self::CoreAi { function, word } => write!(f, "Core AI（{function}）: {word}"),
            Self::GoldenMismatch { function } => write!(f, "golden の点が違う（{function}）"),
            Self::TooSlow { function } => write!(f, "golden の採点が遅い（{function}）"),
        }
    }
}

impl std::error::Error for LoadError {}
