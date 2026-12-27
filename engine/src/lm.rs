//! LM の状態の問い合わせと、モデルの暖機（別スレッド）。

use ikari_stack::lm_cage::{ComputeUnits, ModelFormKind};
use ikari_stack::{LmCoreAi, LmDevice};

use super::*;

struct WarmingReset<'a>(&'a AtomicBool);

impl Drop for WarmingReset<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn proto_form(form: Option<ModelFormKind>) -> pb::LmForm {
    match form {
        None => pb::LmForm::Unspecified,
        Some(ModelFormKind::CoreMl) => pb::LmForm::CoreMl,
        Some(ModelFormKind::CoreAi) => pb::LmForm::CoreAi,
    }
}

/// 落ちた理由の語（`HostHealth::form_fallback`）を proto の値にする
fn proto_form_fallback(word: Option<&str>) -> pb::LmFormFallback {
    use pb::LmFormFallback as F;
    match word {
        Some("unreadable") => F::Unreadable,
        Some("golden-mismatch") => F::GoldenMismatch,
        Some("too-slow") => F::TooSlow,
        Some("child-exited") => F::ChildExited,
        Some("score-timeout") => F::ScoreTimeout,
        Some("score-failed") => F::ScoreFailed,
        _ => F::Unspecified,
    }
}

fn proto_core_ai(state: Option<LmCoreAi>) -> pb::CoreAiState {
    match state {
        None => pb::CoreAiState::Unspecified,
        Some(LmCoreAi::NoPackage) => pb::CoreAiState::NoPackage,
        Some(LmCoreAi::NotFetched) => pb::CoreAiState::NotFetched,
        Some(LmCoreAi::Fetched) => pb::CoreAiState::Fetched,
    }
}

impl Inner {
    pub(crate) fn lm_state(&self) -> LmState {
        let stack = self.stack();
        match &stack.lm {
            None if self.lm_requested => LmState::LmFailed,
            None => LmState::LmDisabled,
            Some(lm) if lm.is_loaded() => LmState::LmReady,
            // 失敗は、子の監督が諦めた（モデルを用意できない・失敗が上限）ときだけ。一度の失敗の数（累計）では
            // 失敗にしない（次の要求で読み直す間は読み込み中。同じプロセスで読む開発用は `gave_up` が失敗の数で答える）
            Some(lm) if lm.gave_up() || lm.model_unavailable() => LmState::LmFailed,
            Some(_) => LmState::LmLoading,
        }
    }

    pub(crate) fn lm_state_name(&self) -> &'static str {
        match self.lm_state() {
            LmState::LmReady => "ready",
            LmState::LmLoading => "loading",
            LmState::LmFailed => "failed",
            _ => "disabled",
        }
    }

    /// いま読み込まれているモデルの装置。LM がなければ `Unknown`
    pub(crate) fn lm_device(&self) -> LmDevice {
        self.stack()
            .lm
            .as_ref()
            .map_or(LmDevice::Unknown, |lm| lm.device())
    }

    /// 要求した装置（設定 `engine.lm_compute`。`open` で作ったエンジンだけ。ADR 0089 §0 の 16）
    pub(crate) fn lm_requested_compute(&self) -> Option<ComputeUnits> {
        self.lm_compute
    }

    /// LM が使えない理由（`HelloReply.lm_failure`。ADR 0089 §7.2 の 5）。檻役が「モデルを用意できない」と断って
    /// 監督が諦めたときだけ `MODEL_UNAVAILABLE`。それ以外は未指定
    pub(crate) fn lm_failure(&self) -> pb::LmFailure {
        if self
            .stack()
            .lm
            .as_ref()
            .is_some_and(|lm| lm.model_unavailable())
        {
            pb::LmFailure::ModelUnavailable
        } else {
            pb::LmFailure::Unspecified
        }
    }

    /// 使っているモデルの形（`HelloReply.lm_form`。ADR 0091 §10.2）。子がいない・表のモデルでなければ未指定
    pub(crate) fn lm_form(&self) -> pb::LmForm {
        proto_form(self.stack().lm.as_ref().and_then(|lm| lm.form()))
    }

    /// `core-ml` に落ちた理由（`HelloReply.lm_form_fallback`。ADR 0091 §3）。落ちていなければ未指定
    pub(crate) fn lm_form_fallback(&self) -> pb::LmFormFallback {
        proto_form_fallback(self.stack().lm.as_ref().and_then(|lm| lm.form_fallback()))
    }

    /// 取得した Core AI の組の様子（`HelloReply.core_ai`。ADR 0091 §5.1）。分からなければ未指定。
    /// 出し入れの途中と `REFETCH_NEEDED` は、`core_ai::overlay` が重ねる
    pub(crate) fn core_ai_state(&self) -> pb::CoreAiState {
        proto_core_ai(self.stack().lm.as_ref().and_then(|lm| lm.core_ai()))
    }

    /// この機械の機種の語（`HelloReply.lm_arch`。分からなければ空。ADR 0091 §3）
    pub(crate) fn lm_arch(&self) -> String {
        let stack = self.stack();
        stack
            .lm
            .as_ref()
            .and_then(|lm| lm.arch())
            .unwrap_or_default()
    }

    /// 子の失敗の数えを作り直し、読み込みをもう一度始める（ADR 0089 §8.3。`engine.lm_compute` を切り替えたとき・
    /// 檻役の口が付け直されたとき。時間がたったら戻すかと間隔は決めていない）
    pub(crate) fn reset_lm_health(&self) {
        if let Some(lm) = self.stack().lm.clone() {
            lm.reset_health();
        }
    }

    /// 再変換の読みの逆引き表を作り、辞書のページを読み込んでおく（別スレッド。ADR 0006 §9.3。
    /// どちらも約 100ms。後者がないと、最初の再変換がページフォールトで 1〜8ms かかる）。
    /// そのあとの読み直しは `rewarm`（#808）
    pub(crate) fn warm_dictionary(&self) {
        let dict = Arc::clone(&self.stack().dict);
        let pages = crate::rewarm::DictPages::of(&self.stack());
        let _ = std::thread::Builder::new()
            .name("ikari-dict-warm".to_owned())
            .spawn(move || {
                let _ = catch_unwind(AssertUnwindSafe(|| {
                    dict.warm_reading_index();
                    pages.prefault(&|| true);
                }));
            });
    }

    /// モデルが読み込まれていなければ、別スレッドで warm_up を始める（重ねて始めない）。
    pub(crate) fn ensure_warm(&self) {
        let stack = self.stack();
        let Some(lm) = stack.lm.clone() else {
            return;
        };
        if lm.is_loaded() || crate::lm_cage::waiting_for_cage(&self.lm_cage) {
            return;
        }
        if self.warming.swap(true, Ordering::AcqRel) {
            return;
        }
        let flag = Arc::clone(&self.warming);
        let log = Arc::clone(&self.log);
        let loaded_flag = self.diag.loaded_flag();
        let loading_mark = Arc::clone(&self.loading_mark);
        let started = std::thread::Builder::new()
            .name("ikari-lm-warmup".to_owned())
            .spawn(move || {
                let _warming = WarmingReset(&flag);
                let began = Instant::now();
                let _ = catch_unwind(AssertUnwindSafe(|| lm.warm_up()));
                // 読み込み（またはその失敗）が終わった。所要を `lm_load` に書く（ADR 0034 §4.3）
                let loaded = lm.is_loaded();
                if loaded {
                    loading_mark.loaded();
                }
                loaded_flag.store(loaded, Ordering::Release);
                Inner::lm_load_line(&log, began, loaded, lm.device(), lm.load_note().as_deref());
            });
        if started.is_err() {
            self.warming.store(false, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod form_tests {
    use super::*;

    /// `HostHealth::form_fallback` の語が、proto の名前と 1 対 1
    #[test]
    fn every_fallback_word_has_its_proto_value() {
        for word in [
            "unreadable",
            "golden-mismatch",
            "too-slow",
            "child-exited",
            "score-timeout",
            "score-failed",
        ] {
            let name = word.replace('-', "_").to_uppercase();
            assert_eq!(
                proto_form_fallback(Some(word)).as_str_name(),
                format!("LM_FORM_FALLBACK_{name}")
            );
        }
        for none in [None, Some("other")] {
            assert_eq!(proto_form_fallback(none), pb::LmFormFallback::Unspecified);
        }
    }

    #[test]
    fn the_form_and_the_package_state_keep_their_names() {
        assert_eq!(proto_form(None), pb::LmForm::Unspecified);
        assert_eq!(proto_form(Some(ModelFormKind::CoreMl)), pb::LmForm::CoreMl);
        assert_eq!(proto_form(Some(ModelFormKind::CoreAi)), pb::LmForm::CoreAi);
        for (state, want) in [
            (None, pb::CoreAiState::Unspecified),
            (Some(LmCoreAi::NoPackage), pb::CoreAiState::NoPackage),
            (Some(LmCoreAi::NotFetched), pb::CoreAiState::NotFetched),
            (Some(LmCoreAi::Fetched), pb::CoreAiState::Fetched),
        ] {
            assert_eq!(proto_core_ai(state), want);
        }
    }
}
