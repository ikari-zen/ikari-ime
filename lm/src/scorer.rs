use std::sync::Arc;

use crate::cancel::CancelToken;
use crate::error::LmError;

/// モデルが動く装置（ADR 0061 §4.2）。実際の装置で、要求した装置（`host::cage::ComputeUnits`）とは別（ADR 0089 §8.2 の 2）
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LmDevice {
    /// モデルが読まれていない、または判定できない
    #[default]
    Unknown,
    Cpu,
    Gpu,
    /// Neural Engine（ikari-reranker。子が Core ML の計算の計画の主な演算の割り当てで決める。ADR 0089 §8.2）
    NeuralEngine,
}

/// scorer に渡す入力の種類（ADR 0088 §3。feature `dev-knobs` だけ）。製品のビルドでは常に `Prompt` で、この型は無い
#[cfg(feature = "dev-knobs")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LmInput {
    /// ikari が作ったプロンプトの文字列を渡す（既定。製品の経路）
    #[default]
    Prompt,
    /// 左文脈と読みをそのまま渡し、scorer が自分で整える（`LmScorer::normalize_raw` 以降の口）
    Raw,
}

/// `LmScorer::normalize_raw` が返す、整えた入力。採点にだけ使い、変換の読み・候補・確定する文字には戻さない（ADR 0088 §6.3）
#[cfg(feature = "dev-knobs")]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NormalizedRaw {
    pub left_context: String,
    pub reading: String,
}

/// 生の入力を受けない scorer が返す誤りの文（`xtask` の `DEV_LM_MARKS` の印と同じ文）
#[cfg(feature = "dev-knobs")]
pub const RAW_UNSUPPORTED: &str = "raw input is not supported";

/// 言語モデルによる候補の採点。ワーカースレッドの中だけで使う（`Send` は要らない）。
pub trait LmScorer {
    /// `prompt` の続きとして各候補を出力する確率の負の対数（nat。EOS を含む）。
    /// 返す長さは `candidates` と同じ。評価できない候補（長すぎるなど）は `f32::INFINITY`。
    /// `cancel` が立ったら、止めどころ（decode の間など）で [`LmError::Cancelled`] を返してよい（ADR 0074 §4）。
    fn nll(
        &mut self,
        prompt: &str,
        candidates: &[String],
        cancel: &CancelToken,
    ) -> Result<Vec<f32>, LmError>;

    /// モデルが動いている装置（ADR 0061 D3）。既定は `Cpu`。
    fn device(&self) -> LmDevice {
        LmDevice::Cpu
    }

    /// まだ使えるか。偽なら、ワーカーはこの scorer を捨て、次の要求で読み込み直す（`LmLoader`）。
    /// 別プロセスの子が死んだときに偽になる（ADR 0060 Q4）。既定は真
    fn alive(&self) -> bool {
        true
    }

    /// 生の左文脈と読みを、採点できる形に整える（`LmInput::Raw` のとき、LM 1 回の時計の外で呼ばれる）。
    /// 既定は「この scorer は生の入力を受けない」誤り（辞書だけの順位に戻る）。feature `dev-knobs` だけ
    #[cfg(feature = "dev-knobs")]
    fn normalize_raw(
        &mut self,
        _left_context: &str,
        _reading: &str,
    ) -> Result<NormalizedRaw, LmError> {
        Err(LmError::Inference(RAW_UNSUPPORTED.to_owned()))
    }

    /// 整えた入力で、各候補の NLL（`nll` と同じ約束。返す長さは `candidates` と同じ）。既定は誤り。feature `dev-knobs` だけ
    #[cfg(feature = "dev-knobs")]
    fn nll_raw(
        &mut self,
        _input: &NormalizedRaw,
        _candidates: &[String],
        _cancel: &CancelToken,
    ) -> Result<Vec<f32>, LmError> {
        Err(LmError::Inference(RAW_UNSUPPORTED.to_owned()))
    }

    /// 直近の 1 回の記録の欄（計測の TSV に足す短い文）。**時間・件数・文字数・固定の語だけ**を書き、
    /// 読みや左文脈の文字列は書かない（ADR 0088 §6.3）。既定は無し。feature `dev-knobs` だけ
    #[cfg(feature = "dev-knobs")]
    fn call_note(&self) -> Option<String> {
        None
    }
}

/// モデルを読み込む関数。ワーカースレッドの中で、必要なときに（読み直しも）呼ばれる。
pub type LmLoader = Arc<dyn Fn() -> Result<Box<dyn LmScorer>, LmError> + Send + Sync>;

#[cfg(all(test, feature = "dev-knobs"))]
mod tests {
    use super::*;

    struct PromptOnly;

    impl LmScorer for PromptOnly {
        fn nll(&mut self, _: &str, c: &[String], _: &CancelToken) -> Result<Vec<f32>, LmError> {
            Ok(vec![0.0; c.len()])
        }
    }

    #[test]
    fn a_scorer_without_raw_input_returns_the_unsupported_error() {
        let mut s = PromptOnly;
        let cancel = CancelToken::default();
        let err = s.normalize_raw("left", "よみ").unwrap_err();
        assert!(err.to_string().contains(RAW_UNSUPPORTED));
        let n = NormalizedRaw::default();
        assert!(s.nll_raw(&n, &[], &cancel).is_err());
        assert_eq!(s.call_note(), None);
        assert_eq!(LmInput::default(), LmInput::Prompt);
    }
}
