use std::fmt;

/// 子の `NotReady` を `Inference` の文で運ぶ口（`host/scorer.rs`）の文。ranker は [`LmError::NotReady`] と同じに扱う
/// （`host/scorer.rs` が [`LmError::NotReady`] を返すようになれば、この文は要らない）
pub const HOST_NOT_READY_MESSAGE: &str = "lm host: not ready";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LmError {
    /// モデルの読み込みに失敗した
    Load(String),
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
            LmError::Inference(m) => write!(f, "lm inference failed: {m}"),
            LmError::Cancelled => write!(f, "lm inference cancelled"),
            LmError::NotReady => write!(f, "lm not ready"),
            LmError::Config { key, message } => write!(f, "lm config `{key}`: {message}"),
        }
    }
}

impl std::error::Error for LmError {}
