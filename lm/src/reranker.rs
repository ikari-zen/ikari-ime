//! ikari-reranker を `ikari-lm` の口につなぐ（ADR 0089 §8。feature `reranker`、macOS だけ）。
//!
//! - 子（`ikari-lm-host --preset`）: [`load_child`] が M を読んで返し、L は読み込みのスレッドで読む
//!   （済んだら [`LaterLoad`] で知らせる）。採点（[`RerankerChild`]）は、親から受けた左文脈と読みを整えてから
//!   （`normalize_left`・`normalize_reading`。エンジンに reranker のコードを入れないため子が行う）点を付け、
//!   読み手の誤りを §8.2 の 5 の表のとおり返事にする。
//! - XL は読まない（0.1.0。§8.2 の 4）。XL が要る長さの入力は「読みが長すぎる」と同じ扱い（`NotReady(TooLong)`）。
//!
//! 実際の装置（`ReadyInfo::device`）は、Core ML の計算の計画（`MLComputePlan`）で決める予定（ADR 0089 §16 の S3）。
//! 今は判定しないので `Unknown`。

use std::path::Path;

use ikari_reranker::{LoadOptions, NotReady, Reranker, ScoreError, Units};
use ikari_resource::{ModelProfileKind, ModelSpec};

use crate::cancel::CancelToken;
use crate::error::LmError;
use crate::host::cage::ComputeUnits;
use crate::host::proto::{NotReadyReason, ScoreInput};
use crate::host::{ChildScoreError, ChildScorer, LaterLoad, ReadyInfo};
use crate::placement::GpuState;
use crate::scorer::LmDevice;

/// 入力の種類が合わないときの文（固定）
const INPUT_KIND_MISMATCH: &str = "input kind does not match the model";

/// 計算の装置の要求を Core ML の指定にする
pub fn units_of(compute: ComputeUnits) -> Units {
    match compute {
        ComputeUnits::NeuralEngine => Units::CpuAndNe,
        ComputeUnits::Gpu => Units::CpuAndGpu,
        ComputeUnits::Cpu => Units::CpuOnly,
    }
}

/// 表の行から読み込みの指定を作る（reranker の行でなければ誤り）。XL は読まない
pub fn load_options(spec: &ModelSpec, compute: ComputeUnits) -> Result<LoadOptions, LmError> {
    let ModelProfileKind::Reranker(profile) = spec.profile else {
        return Err(LmError::Load("not a reranker model".to_owned()));
    };
    Ok(LoadOptions {
        units: units_of(compute),
        warm_up: true,
        inputs_version: profile.inputs_version,
        load_xl: false,
    })
}

/// 読み手の採点の誤りを、子の返事の種類にする（ADR 0089 §8.2 の 5 の表）
pub fn child_error(e: ScoreError) -> ChildScoreError {
    match e {
        ScoreError::NotReady {
            reason: NotReady::Loading,
            ..
        } => ChildScoreError::NotReady(NotReadyReason::Loading),
        ScoreError::Fallback(_)
        | ScoreError::NotReady {
            reason: NotReady::NotRequested,
            ..
        } => ChildScoreError::NotReady(NotReadyReason::TooLong),
        ScoreError::NotReady {
            reason: NotReady::Failed(_),
            ..
        } => ChildScoreError::NotReady(NotReadyReason::LoadFailed),
        // 入力の誤り（候補が多すぎる、空の表記）は親の誤り。親は送らない（親の試験で確かめる）
        ScoreError::Input(_) => ChildScoreError::Inference("reranker input".to_owned()),
        ScoreError::CoreMl { .. } => ChildScoreError::Inference("reranker core ml".to_owned()),
        ScoreError::NonFinite { .. } => {
            ChildScoreError::Inference("reranker non-finite".to_owned())
        }
    }
}

/// 子の中の採点
pub struct RerankerChild {
    rr: Reranker,
}

impl ChildScorer for RerankerChild {
    fn score(
        &mut self,
        input: &ScoreInput,
        candidates: &[String],
        cancel: &CancelToken,
    ) -> Result<Vec<f32>, ChildScoreError> {
        let ScoreInput::Raw { left, reading } = input else {
            return Err(ChildScoreError::Inference(INPUT_KIND_MISMATCH.to_owned()));
        };
        // Core ML の採点は途中で止まらない（ADR 0089 §8.3）。始める前にだけ印を見る
        if cancel.is_cancelled() {
            return Err(ChildScoreError::Cancelled);
        }
        let left = ikari_reranker::normalize_left(left);
        let reading = ikari_reranker::normalize_reading(reading);
        let cands: Vec<&str> = candidates.iter().map(String::as_str).collect();
        self.rr
            .score(&left, &reading, &cands)
            .map(|s| s.scores)
            .map_err(child_error)
    }
}

/// 子の読み込み: `dir` のモデルの M を読んで返す。L は読み込みのスレッドで読み、済んだら `later` で知らせる。
/// 誤りの文には読み手の固定の語だけを入れる（パスを含めない）
pub fn load_child(
    spec: &ModelSpec,
    dir: &Path,
    compute: ComputeUnits,
    later: LaterLoad,
) -> Result<(Box<dyn ChildScorer>, ReadyInfo), LmError> {
    let opts = load_options(spec, compute)?;
    let (rr, _report) = Reranker::load(dir, &opts, Box::new(move |r| later.done(r.is_ok())))
        .map_err(|e| LmError::Load(load_error_word(&e).to_owned()))?;
    let info = ReadyInfo {
        requested: compute,
        device: LmDevice::Unknown,
        gpu: GpuState::NotBuilt,
        devices: String::new(),
    };
    Ok((Box::new(RerankerChild { rr }), info))
}

/// 読み込みの誤りの固定の語（Core ML の文はパスを含みうるので、親に送らない）
fn load_error_word(e: &ikari_reranker::LoadError) -> &'static str {
    match e {
        ikari_reranker::LoadError::Manifest(_) => "reranker manifest",
        ikari_reranker::LoadError::Spec(_) => "reranker inputs spec",
        ikari_reranker::LoadError::Tokenizer(_) => "reranker tokenizer",
        ikari_reranker::LoadError::CoreMl { .. } => "reranker core ml load",
        ikari_reranker::LoadError::WarmUp { .. } => "reranker warm up",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reader_errors_map_to_the_table_of_adr_0089_8_2() {
        use ChildScoreError::NotReady as N;
        let nr = |reason| ScoreError::NotReady { stage: "L", reason };
        assert_eq!(
            child_error(nr(NotReady::Loading)),
            N(NotReadyReason::Loading)
        );
        assert_eq!(
            child_error(ScoreError::Fallback(
                ikari_reranker::FallbackReason::ReadingTooLong
            )),
            N(NotReadyReason::TooLong)
        );
        assert_eq!(
            child_error(nr(NotReady::NotRequested)),
            N(NotReadyReason::TooLong)
        );
        assert_eq!(
            child_error(nr(NotReady::Failed("x".into()))),
            N(NotReadyReason::LoadFailed)
        );
        for e in [
            ScoreError::Input("x".into()),
            ScoreError::CoreMl {
                function: "M".into(),
                message: "/secret/path".into(),
            },
            ScoreError::NonFinite {
                function: "M".into(),
            },
        ] {
            let ChildScoreError::Inference(m) = child_error(e) else {
                panic!("inference");
            };
            assert!(!m.contains('/'), "{m}");
        }
    }

    #[test]
    fn the_left_context_length_agrees_with_the_table() {
        assert_eq!(
            ikari_reranker::normalize::LEFT_CHARS,
            ikari_resource::RERANKER_LEFT_CONTEXT_CHARS
        );
        assert_eq!(
            ikari_reranker::spec::K,
            ikari_resource::RERANKER_MAX_CANDIDATES_LIMIT
        );
    }

    #[test]
    fn the_table_row_gives_the_load_options() {
        let spec =
            ikari_resource::model_by_id(ikari_resource::models::RERANKER_130M_R1_ID).unwrap();
        let o = load_options(spec, ComputeUnits::Gpu).unwrap();
        assert_eq!(o.units, Units::CpuAndGpu);
        assert!(!o.load_xl);
        assert_eq!(
            Some(o.inputs_version),
            ikari_reranker::spec::inputs_version(ikari_reranker::spec::KNOWN[0].0)
        );
        let zenz = ikari_resource::model_by_id(ikari_resource::ZENZ_SMALL_ID).unwrap();
        assert!(load_options(zenz, ComputeUnits::Cpu).is_err());
    }
}
