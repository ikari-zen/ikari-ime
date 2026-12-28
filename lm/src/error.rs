use std::fmt;

use crate::host::proto::LoadFailReason;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LmError {
    /// モデルの読み込みに失敗した
    Load(String),
    /// 子の読み込みの失敗で、理由の固定の語が分かっているもの（ADR 0091 §5.3。`Load` は `Unreadable` と同じ扱い）
    LoadRejected(LoadFailReason),
    /// 推論に失敗した
    Inference(String),
    /// 取り消しの印が立って、推論を途中でやめた（ADR 0074。失敗には数えない）
    Cancelled,
    /// 子が「まだ読み込み中・長すぎ」と返した（ADR 0089 §8.2 の 5。失敗にも時間切れにも数えない。この変換は LM なし）
    NotReady,
    /// 設定の値が不正
    Config { key: String, message: String },
}

impl fmt::Display for LmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LmError::Load(m) => write!(f, "lm load failed: {m}"),
            LmError::LoadRejected(reason) => write!(f, "lm load failed: {}", reason.word()),
            LmError::Inference(m) => write!(f, "lm inference failed: {m}"),
            LmError::Cancelled => write!(f, "lm inference cancelled"),
            LmError::NotReady => write!(f, "lm not ready"),
            LmError::Config { key, message } => write!(f, "lm config `{key}`: {message}"),
        }
    }
}

impl LmError {
    /// 読み込みの失敗として親に知らせる理由（取り決めの版 4）
    pub(crate) fn load_fail_reason(&self) -> LoadFailReason {
        match self {
            LmError::LoadRejected(reason) => *reason,
            _ => LoadFailReason::Unreadable,
        }
    }
}

impl std::error::Error for LmError {}
