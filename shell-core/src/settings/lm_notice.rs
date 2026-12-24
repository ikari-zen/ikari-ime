//! 設定画面の LM の案内（#425）。出すかどうかと文を決める（OS 非依存。判断は Rust に置く）。
//!
//! 出すのは次の 3 つだけ（LM がオンのとき）:
//! - 読み込み中（`Loading`）: 最初の読み込みは時間がかかることがある旨（ADR 0089 §19 の Q6 (b)。秒数は暫定）。
//! - 読み込みが済み（`Ready`）、実行装置が CPU と分かっているとき: CPU で動いている旨。
//! - 失敗（`Failed`。子の監督が諦めた、または表のモデルが使えない）: 使えなかった旨と、辞書の順で続ける旨（ADR 0089 §0 の 24。文は暫定）。
//!   `LM_MODEL_UNAVAILABLE_NOTICE` は**まだ画面につながっていない**（`LmNoticeRequest` に `lm_failure` の欄が要る。別の issue）。
//!
//! LM オフ、GPU、Neural Engine、装置が分からない（古いエンジン、読まれていない）ときは出さない。
//! 要求した装置が CPU のとき（開発者が選んだ）も出さない。
//! 文は要求した装置で替える（ADR 0089 §0 の 16）: Neural Engine を求めて CPU のときは「Neural Engine が使えないため」、
//! それ以外（GPU を求めた、古いエンジンで要求が分からない。Windows の zenz を含む）は今までの「GPU が使えないため」。
//! 数字（ミリ秒）は出さない。締め切り（`engine.lm_deadline_ms`）の既定は変えない（ユーザー決定 2026-11-15）。

use crate::menu::EngineLmState;
use crate::types::LmDeviceInfo;

/// LM が CPU で動いている（GPU を求めた、または要求が分からない）ときの案内の文。Windows の設定画面（W4-s3）も同じ文を出す
pub const LM_CPU_NOTICE: &str =
    "GPU が使えないため、言語モデルは CPU で動いています。GPU があると、変換がより快適になります。";

/// 読み込み中の案内の文。冷えた最初の読み込み（初回、モデルが替わったとき、macOS を更新したあと。ADR 0089 §7.3）は
/// 長いことがある。時間は暫定（ADR 0089 §1.5。測定のあとに改める）
pub const LM_LOADING_NOTICE: &str = "言語モデルを読み込み中です。初めて使うときや、モデルか macOS が替わったあとの最初の読み込みは、1 分ほどかかることがあります。その間は辞書の順で変換します。";

/// Neural Engine を求めて CPU で動いているときの案内の文（macOS の ikari-reranker。ADR 0089 §0 の 16）
pub const LM_NEURAL_ENGINE_UNAVAILABLE_NOTICE: &str =
    "Neural Engine が使えないため、CPU で動いています。";

/// 読み込みの失敗・子が諦めたときの案内の文（暫定。文言はあとでユーザーに聞く。ADR 0089 §0 の 24）
pub const LM_FAILED_NOTICE: &str = "言語モデルが使えませんでした。辞書の順で変換します。";
/// 檻役がモデルのファイルを用意できなかったとき（`HelloReply.lm_failure = MODEL_UNAVAILABLE`）の案内の文（暫定）
pub const LM_MODEL_UNAVAILABLE_NOTICE: &str = "言語モデルのファイルを確認できませんでした。アプリを入れ直してください。辞書の順で変換します。";

/// 失敗の案内。LM がオンで状態が `Failed` のときだけ。`model_unavailable` は `HelloReply.lm_failure` が
/// `MODEL_UNAVAILABLE` か（理由が分かればファイルの案内、分からなければ一般の文）
#[must_use]
pub fn lm_failure_notice(
    lm_enabled: bool,
    state: EngineLmState,
    model_unavailable: bool,
) -> Option<&'static str> {
    if !(lm_enabled && state == EngineLmState::Failed) {
        return None;
    }
    Some(if model_unavailable {
        LM_MODEL_UNAVAILABLE_NOTICE
    } else {
        LM_FAILED_NOTICE
    })
}

/// 案内を出すなら、その文。`lm_enabled` は設定 `engine.lm` の今の値、`state`・`device`・`requested` はエンジンの `Hello` の返事
/// （`requested` は `lm_requested_device`。古いエンジンは `Unspecified`）
#[must_use]
pub fn lm_cpu_notice(
    lm_enabled: bool,
    state: EngineLmState,
    device: LmDeviceInfo,
    requested: LmDeviceInfo,
) -> Option<&'static str> {
    if lm_enabled && state == EngineLmState::Loading {
        return Some(LM_LOADING_NOTICE);
    }
    if state == EngineLmState::Failed {
        return lm_failure_notice(lm_enabled, state, false);
    }
    // 実際の装置が分からない間（Unspecified）は出さない。CPU と決めつけて「使えない」と言わないため
    // （開発者向けの 1 行は、この間も要求した装置を出す）
    if !(lm_enabled && state == EngineLmState::Ready && device == LmDeviceInfo::Cpu) {
        return None;
    }
    match requested {
        LmDeviceInfo::Cpu => None,
        LmDeviceInfo::NeuralEngine => Some(LM_NEURAL_ENGINE_UNAVAILABLE_NOTICE),
        LmDeviceInfo::Gpu | LmDeviceInfo::Unspecified => Some(LM_CPU_NOTICE),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATES: [EngineLmState; 5] = [
        EngineLmState::Unspecified,
        EngineLmState::Disabled,
        EngineLmState::Loading,
        EngineLmState::Ready,
        EngineLmState::Failed,
    ];
    const DEVICES: [LmDeviceInfo; 4] = [
        LmDeviceInfo::Unspecified,
        LmDeviceInfo::Cpu,
        LmDeviceInfo::Gpu,
        LmDeviceInfo::NeuralEngine,
    ];

    fn notice(
        enabled: bool,
        state: EngineLmState,
        device: LmDeviceInfo,
        requested: LmDeviceInfo,
    ) -> Option<&'static str> {
        lm_cpu_notice(enabled, state, device, requested)
    }

    #[test]
    fn neural_engine_requested_but_on_the_cpu_says_so() {
        assert_eq!(
            notice(
                true,
                EngineLmState::Ready,
                LmDeviceInfo::Cpu,
                LmDeviceInfo::NeuralEngine
            ),
            Some(LM_NEURAL_ENGINE_UNAVAILABLE_NOTICE)
        );
    }

    #[test]
    fn gpu_requested_or_unknown_keeps_the_gpu_sentence() {
        for requested in [LmDeviceInfo::Gpu, LmDeviceInfo::Unspecified] {
            assert_eq!(
                notice(true, EngineLmState::Ready, LmDeviceInfo::Cpu, requested),
                Some(LM_CPU_NOTICE)
            );
        }
    }

    #[test]
    fn a_cpu_the_developer_asked_for_is_not_a_problem() {
        assert_eq!(
            notice(
                true,
                EngineLmState::Ready,
                LmDeviceInfo::Cpu,
                LmDeviceInfo::Cpu
            ),
            None
        );
    }

    #[test]
    fn hidden_on_a_fast_device() {
        for device in [LmDeviceInfo::Gpu, LmDeviceInfo::NeuralEngine] {
            for requested in DEVICES {
                assert_eq!(
                    notice(true, EngineLmState::Ready, device, requested),
                    None,
                    "{device:?} {requested:?}"
                );
            }
        }
    }

    #[test]
    fn hidden_when_the_lm_is_off() {
        // 設定がオフ（エンジンの返事が古い・オンのまま CPU と言っていても）
        assert_eq!(
            notice(
                false,
                EngineLmState::Ready,
                LmDeviceInfo::Cpu,
                LmDeviceInfo::Gpu
            ),
            None
        );
        assert_eq!(
            notice(
                true,
                EngineLmState::Disabled,
                LmDeviceInfo::Cpu,
                LmDeviceInfo::Gpu
            ),
            None
        );
    }

    #[test]
    fn loading_says_the_first_load_can_take_a_while_only_when_the_lm_is_on() {
        for device in DEVICES {
            assert_eq!(
                notice(
                    true,
                    EngineLmState::Loading,
                    device,
                    LmDeviceInfo::NeuralEngine
                ),
                Some(LM_LOADING_NOTICE),
                "{device:?}"
            );
            assert_eq!(
                notice(
                    false,
                    EngineLmState::Loading,
                    device,
                    LmDeviceInfo::NeuralEngine
                ),
                None
            );
        }
    }

    #[test]
    fn failure_says_the_dictionary_order_is_used() {
        assert_eq!(
            lm_failure_notice(true, EngineLmState::Failed, false),
            Some(LM_FAILED_NOTICE)
        );
        assert_eq!(
            lm_failure_notice(true, EngineLmState::Failed, true),
            Some(LM_MODEL_UNAVAILABLE_NOTICE)
        );
        assert_eq!(lm_failure_notice(false, EngineLmState::Failed, true), None);
        assert_eq!(lm_failure_notice(true, EngineLmState::Ready, true), None);
        for device in DEVICES {
            assert_eq!(
                notice(true, EngineLmState::Failed, device, LmDeviceInfo::Gpu),
                Some(LM_FAILED_NOTICE)
            );
        }
    }

    #[test]
    fn hidden_unless_ready_on_the_cpu_or_loading_or_failed() {
        for state in STATES {
            for device in DEVICES {
                let want = (state == EngineLmState::Ready && device == LmDeviceInfo::Cpu)
                    || state == EngineLmState::Loading
                    || state == EngineLmState::Failed;
                assert_eq!(
                    notice(true, state, device, LmDeviceInfo::Gpu).is_some(),
                    want,
                    "{state:?} {device:?}"
                );
            }
        }
    }

    #[test]
    fn the_cpu_texts_have_no_numbers() {
        for text in [LM_CPU_NOTICE, LM_NEURAL_ENGINE_UNAVAILABLE_NOTICE] {
            assert!(!text.chars().any(|c| c.is_ascii_digit()));
        }
    }
}
