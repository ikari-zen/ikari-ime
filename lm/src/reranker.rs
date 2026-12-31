//! ikari-reranker を `ikari-lm` の口につなぐ（ADR 0089 §8。feature `reranker`、macOS だけ）。
//!
//! - 子（`ikari-lm-host --preset`）: [`load_child`] が M を読んで返し、L は読み込みのスレッドで読む
//!   （済んだら [`LaterLoad`] で知らせる）。採点（[`RerankerChild`]）は、親から受けた左文脈と読みを整えてから
//!   （`normalize_left`・`normalize_reading`。エンジンに reranker のコードを入れないため子が行う）点を付け、
//!   読み手の誤りを §8.2 の 5 の表のとおり返事にする。
//! - Core AI の形の子（`--form core-ai`。ADR 0091 §3）: [`load_core_ai_child`]。順と採点の約束は同じで、読み込みの失敗に
//!   理由（golden の点が違う・遅い）が付く。機種の語（`--print-arch`）は [`device_arch`]。
//! - 詰めた並び（記述の `layout` が `packed`）のモデルも同じ口で読む（分け方、枠の選択、点の平均は `ikari-reranker` の中）。
//!   短い枠が M、長い枠が L に当たる。1 件の要求で predict を何度か呼ぶことがあるので、その間でも取り消しを見る。
//! - XL は読まない（0.1.0。§8.2 の 4）。XL が要る長さの入力は「読みが長すぎる」と同じ扱い（`NotReady(TooLong)`）。
//!
//! - 同じプロセス（評価と CLI。stack の `lm-reranker`）: [`in_process_loader`] が全部の形（XL を除く）を読み終えてから
//!   [`RerankerScorer`] を返す（測定に読み込み中の `NotReady` を混ぜない）。整えは `normalize_raw` で行う。
//!
//! 実際の装置（`ReadyInfo::device`）は、Core ML の計算の計画（`MLComputePlan`）で決める予定（ADR 0089 §16 の S3）。
//! 今は判定しないので `Unknown`。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ikari_reranker::{
    CoreAiLoadOptions, CoreAiReranker, LoadError, LoadOptions, NotReady, Reranker, ScoreError,
    Scored, Units,
};
use ikari_resource::{CoreAiPackage, ModelProfileKind, ModelSpec};

use crate::cancel::CancelToken;
use crate::error::LmError;
use crate::host::cage::{ComputeUnits, ModelFormKind};
use crate::host::proto::{LoadFailReason, NotReadyReason, ScoreInput};
use crate::host::{ChildScoreError, ChildScorer, LaterLoad, ReadyInfo};
use crate::placement::GpuState;
use crate::scorer::{LmDevice, LmLoader, LmScorer, NormalizedRaw, RAW_UNSUPPORTED};

/// 入力の種類が合わないときの文（固定）
const INPUT_KIND_MISMATCH: &str = "input kind does not match the model";
/// `Ready` のデバイスの要約（`lm_load` のログの語）。実際の装置を判定するまで（ADR 0089 §16 の S3）は、
/// 分からないことを既存の語で言う（空は親が `invalid` と書く）
const DEVICES_UNKNOWN: &str = "unknown";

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
        // 入力の誤り（候補が多すぎる、空の読み・表記、符号化すると 0 トークンになる表記）は、入力で決まる。
        // 子の失敗に数えると、打った文字だけで子を捨て、3 回で LM なしになるので、数えない返事にする
        // （その変換だけ LM なし。取り決めの語は増やさず、「この入力は採点しない」の `TooLong` に載せる）
        ScoreError::Input(_) => ChildScoreError::NotReady(NotReadyReason::TooLong),
        ScoreError::Cancelled => ChildScoreError::Cancelled,
        ScoreError::CoreMl { .. } => ChildScoreError::Inference("reranker core ml".to_owned()),
        // 範囲の外の ID もここ（子の誤りに数える。上限で `core-ml`。ADR 0091 §3 の 3）
        ScoreError::CoreAi { .. } => ChildScoreError::Inference("reranker core ai".to_owned()),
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
        score_raw(input, candidates, cancel, |l, r, c| {
            self.rr.score_until(l, r, c, &|| cancel.is_cancelled())
        })
    }
}

/// 生の入力を整えて、読み手の `score` を呼ぶ（Core ML と Core AI で同じ）
fn score_raw(
    input: &ScoreInput,
    candidates: &[String],
    cancel: &CancelToken,
    score: impl FnOnce(&str, &str, &[&str]) -> Result<Scored, ScoreError>,
) -> Result<Vec<f32>, ChildScoreError> {
    let ScoreInput::Raw { left, reading } = input else {
        return Err(ChildScoreError::Inference(INPUT_KIND_MISMATCH.to_owned()));
    };
    // 1 回の predict は途中で止まらない（ADR 0089 §8.3）。始める前に印を見る（詰めた並びは、分けた呼び出しの間でも見る）
    if cancel.is_cancelled() {
        return Err(ChildScoreError::Cancelled);
    }
    let left = ikari_reranker::normalize_left(left);
    let reading = ikari_reranker::normalize_reading(reading);
    let cands: Vec<&str> = candidates.iter().map(String::as_str).collect();
    score(&left, &reading, &cands)
        .map(|s| s.scores)
        .map_err(child_error)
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
        devices: DEVICES_UNKNOWN.to_owned(),
        form: Some(ModelFormKind::CoreMl),
    };
    Ok((Box::new(RerankerChild { rr }), info))
}

/// Core AI の形の子の中の採点
struct CoreAiChild {
    rr: CoreAiReranker,
}

impl ChildScorer for CoreAiChild {
    fn score(
        &mut self,
        input: &ScoreInput,
        candidates: &[String],
        cancel: &CancelToken,
    ) -> Result<Vec<f32>, ChildScoreError> {
        score_raw(input, candidates, cancel, |l, r, c| {
            self.rr.score_until(l, r, c, &|| cancel.is_cancelled())
        })
    }
}

/// 表の行と組から、Core AI の読み込みの指定を作る（reranker の行で、装置が Neural Engine のときだけ。ADR 0091 §3）
fn core_ai_options(
    spec: &ModelSpec,
    package: &CoreAiPackage,
    compute: ComputeUnits,
) -> Result<CoreAiLoadOptions, LmError> {
    if compute != ComputeUnits::NeuralEngine {
        return Err(LmError::Load("core ai needs the neural engine".to_owned()));
    }
    let inputs_version = load_options(spec, compute)?.inputs_version;
    Ok(CoreAiLoadOptions {
        table_path: package.table.path.to_owned(),
        rows: package.table.rows,
        dim: package.table.dim,
        inputs_version,
        // 時間の上限は未定（測ってから決める。ADR 0091 §5.3）。決まるまで見ない
        golden_max_time: None,
    })
}

/// Core AI の形の子の読み込み（[`load_child`] と同じ約束）。`dir` は組の置き場（`core-ai-<機種>/`）
pub fn load_core_ai_child(
    spec: &ModelSpec,
    package: &CoreAiPackage,
    dir: &Path,
    compute: ComputeUnits,
    later: LaterLoad,
) -> Result<(Box<dyn ChildScorer>, ReadyInfo), LmError> {
    let opts = core_ai_options(spec, package, compute)?;
    let done = Box::new(move |r: Result<(), LoadError>| match r {
        Ok(()) => later.done(true),
        Err(e) => later.failed(load_fail_reason(&e)),
    });
    let rr = CoreAiReranker::load(dir, &opts, done).map_err(|e| core_ai_load_error(&e))?;
    let info = ReadyInfo {
        requested: compute,
        device: LmDevice::Unknown,
        gpu: GpuState::NotBuilt,
        devices: DEVICES_UNKNOWN.to_owned(),
        form: Some(ModelFormKind::CoreAi),
    };
    Ok((Box::new(CoreAiChild { rr }), info))
}

/// この機械の機種の語（文字の種類と長さの検査は、受けた監督がする。ADR 0091 §3）
pub fn device_arch() -> Result<String, LmError> {
    ikari_reranker::coreai::device_arch()
        .map_err(|e| LmError::Load(format!("core ai arch: {}", e.word())))
}

/// 親に知らせる、読み込みの失敗の理由
fn load_fail_reason(e: &LoadError) -> LoadFailReason {
    match e {
        LoadError::GoldenMismatch { .. } => LoadFailReason::GoldenMismatch,
        LoadError::TooSlow { .. } => LoadFailReason::TooSlow,
        _ => LoadFailReason::Unreadable,
    }
}

fn core_ai_load_error(e: &LoadError) -> LmError {
    match load_fail_reason(e) {
        LoadFailReason::Unreadable => LmError::Load(load_error_word(e).to_owned()),
        reason => LmError::LoadRejected(reason),
    }
}

/// 同じプロセスの採点（評価と CLI）。生の入力だけを受ける
pub struct RerankerScorer {
    rr: Reranker,
    compute: ComputeUnits,
}

impl LmScorer for RerankerScorer {
    fn nll(&mut self, _: &str, _: &[String], _: &CancelToken) -> Result<Vec<f32>, LmError> {
        Err(LmError::Inference(RAW_UNSUPPORTED.to_owned()))
    }

    fn normalize_raw(
        &mut self,
        left_context: &str,
        reading: &str,
    ) -> Result<NormalizedRaw, LmError> {
        Ok(NormalizedRaw {
            left_context: ikari_reranker::normalize_left(left_context),
            reading: ikari_reranker::normalize_reading(reading),
        })
    }

    fn nll_raw(
        &mut self,
        input: &NormalizedRaw,
        candidates: &[String],
        cancel: &CancelToken,
    ) -> Result<Vec<f32>, LmError> {
        if cancel.is_cancelled() {
            return Err(LmError::Cancelled);
        }
        let cands: Vec<&str> = candidates.iter().map(String::as_str).collect();
        self.rr
            .score_until(&input.left_context, &input.reading, &cands, &|| {
                cancel.is_cancelled()
            })
            .map(|s| s.scores)
            .map_err(|e| match child_error(e) {
                ChildScoreError::NotReady(reason) => {
                    LmError::Inference(format!("reranker not ready: {reason:?}"))
                }
                ChildScoreError::Inference(word) => LmError::Inference(word),
                ChildScoreError::Cancelled => LmError::Cancelled,
            })
    }

    /// 要求した装置（実際の装置は S3 まで判定しない。CPU だけを求めたときは CPU）
    fn device(&self) -> LmDevice {
        match self.compute {
            ComputeUnits::Cpu => LmDevice::Cpu,
            ComputeUnits::NeuralEngine | ComputeUnits::Gpu => LmDevice::Unknown,
        }
    }
}

/// 同じプロセスで `dir` のモデルを読む loader（評価と CLI）。後の形の読み込みまで待ち、失敗なら読み込みの失敗にする
pub fn in_process_loader(
    spec: &'static ModelSpec,
    dir: PathBuf,
    compute: ComputeUnits,
) -> LmLoader {
    Arc::new(move || {
        let opts = load_options(spec, compute)?;
        let (mut rr, _report) = Reranker::load(&dir, &opts, Box::new(|_| {}))
            .map_err(|e| LmError::Load(load_error_word(&e).to_owned()))?;
        if !rr.wait_background().is_empty() {
            return Err(LmError::Load("reranker later load failed".to_owned()));
        }
        Ok(Box::new(RerankerScorer { rr, compute }) as Box<dyn LmScorer>)
    })
}

/// 読み込みの誤りの固定の語（Core ML の文はパスを含みうるので、親に送らない）
fn load_error_word(e: &ikari_reranker::LoadError) -> &'static str {
    match e {
        ikari_reranker::LoadError::Manifest(_) => "reranker manifest",
        ikari_reranker::LoadError::Spec(_) => "reranker inputs spec",
        ikari_reranker::LoadError::Tokenizer(_) => "reranker tokenizer",
        ikari_reranker::LoadError::CoreMl { .. } => "reranker core ml load",
        ikari_reranker::LoadError::WarmUp { .. } => "reranker warm up",
        ikari_reranker::LoadError::Table(_) => "reranker table",
        ikari_reranker::LoadError::CoreAi { .. } => "reranker core ai load",
        ikari_reranker::LoadError::GoldenMismatch { .. } => "reranker golden mismatch",
        ikari_reranker::LoadError::TooSlow { .. } => "reranker too slow",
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
        // 入力の誤りは数えない返事（子を捨てない）
        assert_eq!(
            child_error(ScoreError::Input("empty candidate".into())),
            N(NotReadyReason::TooLong)
        );
        assert_eq!(
            child_error(ScoreError::Cancelled),
            ChildScoreError::Cancelled
        );
        for e in [
            ScoreError::CoreMl {
                function: "M".into(),
                message: "/secret/path".into(),
            },
            ScoreError::NonFinite {
                function: "M".into(),
            },
            ScoreError::CoreAi {
                function: "M".into(),
                word: "id out of range",
            },
        ] {
            let ChildScoreError::Inference(m) = child_error(e) else {
                panic!("inference");
            };
            assert!(!m.contains('/'), "{m}");
        }
    }

    #[test]
    fn core_ai_load_errors_carry_their_reason() {
        let m = || "M".to_owned();
        for (e, want) in [
            (
                LoadError::GoldenMismatch { function: m() },
                LoadFailReason::GoldenMismatch,
            ),
            (
                LoadError::TooSlow { function: m() },
                LoadFailReason::TooSlow,
            ),
            (LoadError::Table("table size"), LoadFailReason::Unreadable),
            (
                LoadError::CoreAi {
                    function: m(),
                    word: "load-failed",
                },
                LoadFailReason::Unreadable,
            ),
        ] {
            assert_eq!(core_ai_load_error(&e).load_fail_reason(), want, "{e:?}");
        }
    }

    const PACKAGE: CoreAiPackage = CoreAiPackage {
        arch: "h16g",
        source: ikari_resource::ModelSource::File { url: "", host: "" },
        manifest: ikari_resource::ManifestPin {
            sha256: "",
            size: 0,
        },
        table: ikari_resource::EmbeddingTable {
            path: ikari_resource::core_ai::TABLE_FILE,
            rows: 7,
            dim: 5,
        },
    };

    #[test]
    fn core_ai_options_come_from_the_table_and_need_the_neural_engine() {
        let spec =
            ikari_resource::model_by_id(ikari_resource::models::PRODUCT_RERANKER_ID).unwrap();
        let o = core_ai_options(spec, &PACKAGE, ComputeUnits::NeuralEngine).unwrap();
        assert_eq!((o.rows, o.dim), (7, 5));
        assert_eq!(o.table_path, ikari_resource::core_ai::TABLE_FILE);
        for other in [ComputeUnits::Gpu, ComputeUnits::Cpu] {
            assert!(core_ai_options(spec, &PACKAGE, other).is_err());
        }
        let zenz = ikari_resource::model_by_id(ikari_resource::ZENZ_SMALL_ID).unwrap();
        assert!(core_ai_options(zenz, &PACKAGE, ComputeUnits::NeuralEngine).is_err());
    }

    /// 組のファイルが無い置き場は、panic せずに読み込みの失敗（文にパスを含めない）
    #[test]
    fn a_missing_core_ai_package_is_a_load_failure() {
        let spec =
            ikari_resource::model_by_id(ikari_resource::models::PRODUCT_RERANKER_ID).unwrap();
        let opts = core_ai_options(spec, &PACKAGE, ComputeUnits::NeuralEngine).unwrap();
        let e = CoreAiReranker::load(Path::new("/nonexistent"), &opts, Box::new(|_| {})).err();
        let e = core_ai_load_error(&e.expect("no package"));
        assert!(!e.to_string().contains('/'), "{e}");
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
            ikari_resource::model_by_id(ikari_resource::models::PRODUCT_RERANKER_ID).unwrap();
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
