//! LM の状態の問い合わせと、モデルの暖機（別スレッド）。

use ikari_stack::LmDevice;
use ikari_stack::lm_cage::ComputeUnits;

use super::*;

struct WarmingReset<'a>(&'a AtomicBool);

impl Drop for WarmingReset<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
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

    /// 使っているモデルの形（`HelloReply.lm_form`。ADR 0091 §10.2）。スタブ: 値はレーン L2 が入れる
    pub(crate) fn lm_form(&self) -> pb::LmForm {
        pb::LmForm::Unspecified
    }

    /// `core-ml` に落ちた理由（`HelloReply.lm_form_fallback`。ADR 0091 §3）。スタブ: 同上
    pub(crate) fn lm_form_fallback(&self) -> pb::LmFormFallback {
        pb::LmFormFallback::Unspecified
    }

    /// 取得した Core AI の組の様子（`HelloReply.core_ai`。ADR 0091 §5.1）。スタブ: 同上
    pub(crate) fn core_ai_state(&self) -> pb::CoreAiState {
        pb::CoreAiState::Unspecified
    }

    /// この機械の機種の語（`HelloReply.lm_arch`。分からなければ空。ADR 0091 §3）。スタブ: 同上
    pub(crate) fn lm_arch(&self) -> String {
        String::new()
    }

    /// 子の失敗の数えを作り直し、読み込みをもう一度始める（ADR 0089 §8.3。`engine.lm_compute` を切り替えたとき・
    /// 檻役の口が付け直されたとき。時間がたったら戻すかと間隔は決めていない）
    pub(crate) fn reset_lm_health(&self) {
        if let Some(lm) = self.stack().lm.clone() {
            lm.reset_health();
        }
    }

    /// 再変換の読みの逆引き表を作り、辞書のページを読み込んでおく（別スレッド。ADR 0006 §9.3。
    /// どちらも約 100ms。後者がないと、最初の再変換がページフォールトで 1〜8ms かかる）
    pub(crate) fn warm_dictionary(&self) {
        let dict = Arc::clone(&self.stack().dict);
        let _ = std::thread::Builder::new()
            .name("ikari-dict-warm".to_owned())
            .spawn(move || {
                let _ = catch_unwind(AssertUnwindSafe(|| {
                    dict.warm_reading_index();
                    dict.prefault();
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
