//! モデルの形（`core-ai` / `core-ml`）の選び方と、`core-ml` に落とす規則（ADR 0091 §3）。
//!
//! 選ぶ条件（全部を満たすときだけ `core-ai`。ほかは `core-ml`）: macOS が [`CORE_AI_MIN_MACOS`] 以上、装置の要求が
//! Neural Engine、検査を通った機種の語が表と完全一致、組が置いてある、まだ落ちていない。
//!
//! 落とす規則（エンジンが終わるまで覚える。ディスクには残さない。[`super::HostHealth::reset`] でも
//! 戻さない。利用者の操作で組を置き直せたときだけ [`FormHealth::package_replaced`] で捨てる）:
//! 1. 読み込みの失敗（L も同じ）、`Ready` の前や L の読み込み中に子が落ちた: 1 回で `core-ml`。
//! 2. 時間切れ: [`TIMEOUT_RETRY_INTERVAL`] 空けて試し直し、上限で `core-ml`（最初の `core-ml` の子も間隔を空ける）。
//! 3. 採点の誤り: 今の数え方のまま、上限で `core-ml`。
//!
//! 檻役が「組を用意できない」と答えたとき（未取得、照合に落ちた）は、落ちた理由にはせず `core-ml` で動く。これは
//! `reset`（取得のあとの作り直し）で戻る。

use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
use ikari_resource::core_ai::parse_macos;
use ikari_resource::core_ai::{CORE_AI_MIN_MACOS, is_arch_word};
use ikari_resource::{ModelSpec, core_ai_package};

use crate::host::cage::{ComputeUnits, ModelForm, ModelFormKind};
use crate::host::proto::LoadFailReason;

/// 暫定（計測で決めた値ではない。ADR 0091 §8 は「測ってから決める」）: `core-ai` の時間切れのあと、次の子を起こすまでの
/// 間隔。詰まった要求をドライバが打ち切るまでの時間（§8 の 100 秒）に合わせた。それより早いと、列の後ろに並ぶだけになる
pub(super) const TIMEOUT_RETRY_INTERVAL: Duration = Duration::from_secs(100);
/// macOS の版（主、副、修正。[`ikari_resource::core_ai::parse_macos`]）
pub(super) type MacOsVersion = (u32, u32, u32);

/// 今の macOS の版。macOS でない・取れないときは None（`core-ml` になる）
#[cfg(target_os = "macos")]
pub(super) fn current_macos() -> Option<MacOsVersion> {
    let mut buf = [0u8; 32];
    let mut len = buf.len();
    // SAFETY: 名前は NUL で終わる定数。長さを渡した領域に書くだけで、書かれた長さが `len` に返る
    let rc = unsafe {
        libc::sysctlbyname(
            c"kern.osproductversion".as_ptr(),
            buf.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return None;
    }
    let text = std::str::from_utf8(buf.get(..len)?).ok()?;
    parse_macos(text.trim_end_matches('\0'))
}

#[cfg(not(target_os = "macos"))]
pub(super) fn current_macos() -> Option<MacOsVersion> {
    None
}

/// 機種の語を調べる前に分かる条件（偽なら、調べる子を起こさずに `core-ml`）
pub(super) fn core_ai_possible(
    model: &ModelSpec,
    compute: ComputeUnits,
    os: Option<MacOsVersion>,
) -> bool {
    !model.core_ai.is_empty()
        && compute == ComputeUnits::NeuralEngine
        && os.is_some_and(|v| v >= CORE_AI_MIN_MACOS)
}

/// 形を選ぶ（モジュールの説明）。`arch` は子から来た語のままでよい（ここで検査する）
pub(super) fn choose_form(
    model: &ModelSpec,
    compute: ComputeUnits,
    os: Option<MacOsVersion>,
    arch: Option<&str>,
) -> ModelForm {
    if !core_ai_possible(model, compute, os) {
        return ModelForm::CoreMl;
    }
    arch.filter(|a| is_arch_word(a))
        .and_then(|a| core_ai_package(model, a))
        .map_or(ModelForm::CoreMl, ModelForm::CoreAi)
}

/// `core-ml` に落ちた理由（`engine.proto` の `LmFormFallback` と 1 対 1）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FormFallback {
    Load(LoadFailReason),
    /// `Ready` の前、または L の読み込みの間に子が落ちた（起動できないままのときも）
    ChildExited,
    ScoreTimeout,
    ScoreFailed,
}

impl FormFallback {
    /// ログと、エンジンへ渡す固定の語
    pub(super) fn word(self) -> &'static str {
        match self {
            FormFallback::Load(reason) => reason.word(),
            FormFallback::ChildExited => "child-exited",
            FormFallback::ScoreTimeout => "score-timeout",
            FormFallback::ScoreFailed => "score-failed",
        }
    }
}

/// 今は機種の語を調べられない（檻役が `busy`）。次の要求でまた調べる
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ProbeBusy;

/// 機種の語を調べた結果
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Arch {
    #[default]
    NotAsked,
    /// 求められなかった、または検査に落ちた（`reset` まで調べ直さない）
    Unavailable,
    Known(String),
}

#[derive(Debug, Default)]
struct State {
    arch: Arch,
    in_use: Option<ModelFormKind>,
    fallback: Option<FormFallback>,
    /// 檻役が、組を用意できないと答えた
    missing: bool,
    /// `core-ai` の子が一度でも `Ready` になった
    was_read: bool,
    retry_at: Option<Instant>,
}

/// 形の様子（[`super::HostHealth`] が持つ）
#[derive(Debug)]
pub(super) struct FormHealth {
    os: Option<MacOsVersion>,
    state: Mutex<State>,
}

impl FormHealth {
    pub(super) fn new(os: Option<MacOsVersion>) -> FormHealth {
        FormHealth {
            os,
            state: Mutex::default(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 次に起こす子の形。要るときだけ `probe` で機種の語を調べる（結果は覚える）。
    /// `Err` は覚えず、どの形も選ばない（ここで `core-ml` にすると、たまたま忙しかっただけで `core-ml` の子が居続ける）
    pub(super) fn pick(
        &self,
        model: &ModelSpec,
        compute: ComputeUnits,
        probe: impl FnOnce() -> Result<Option<String>, ProbeBusy>,
    ) -> Result<ModelForm, ProbeBusy> {
        if self.core_ml_only() || !core_ai_possible(model, compute, self.os) {
            return Ok(ModelForm::CoreMl);
        }
        // 調べる間（子の起動と返事）は錠を持たない。呼ぶのは LM のワーカーのスレッドだけ
        if self.state().arch == Arch::NotAsked {
            let word = probe()?.filter(|w| is_arch_word(w));
            self.state().arch = word.map_or(Arch::Unavailable, Arch::Known);
        }
        Ok(choose_form(model, compute, self.os, self.arch().as_deref()))
    }

    /// もう `core-ai` を選ばないか（落ちた、または組が置いてない）
    pub(super) fn core_ml_only(&self) -> bool {
        let s = self.state();
        s.fallback.is_some() || s.missing
    }

    /// `core-ml` に落とす（最初の理由を残す）
    pub(super) fn fall_back(&self, reason: FormFallback) {
        self.state().fallback.get_or_insert(reason);
    }

    pub(super) fn package_missing(&self) {
        self.state().missing = true;
    }

    /// 時間切れのあと、次の子を起こすまで間隔を空ける
    pub(super) fn hold_off(&self, now: Instant) {
        self.state().retry_at = Some(now + TIMEOUT_RETRY_INTERVAL);
    }

    pub(super) fn holding_off(&self, now: Instant) -> bool {
        self.state().retry_at.is_some_and(|at| now < at)
    }

    /// 使っている形（子がいなければ None）
    pub(super) fn set_in_use(&self, form: Option<ModelFormKind>) {
        let mut s = self.state();
        s.in_use = form;
        s.was_read |= form == Some(ModelFormKind::CoreAi);
    }

    pub(super) fn in_use(&self) -> Option<ModelFormKind> {
        self.state().in_use
    }

    pub(super) fn fallback(&self) -> Option<FormFallback> {
        self.state().fallback
    }

    pub(super) fn arch(&self) -> Option<String> {
        match &self.state().arch {
            Arch::Known(word) => Some(word.clone()),
            Arch::NotAsked | Arch::Unavailable => None,
        }
    }

    /// 組が置いてあるか（檻役の答えと読み込みから分かった分だけ。まだ分からなければ None）
    pub(super) fn package_present(&self) -> Option<bool> {
        let s = self.state();
        if s.missing {
            Some(false)
        } else {
            (s.was_read || matches!(s.fallback, Some(FormFallback::Load(_)))).then_some(true)
        }
    }

    /// 作り直し: 組が無いという答えと、求められなかった機種の語を忘れる。落ちた理由と間隔は残す
    pub(super) fn reset(&self) {
        let mut s = self.state();
        s.missing = false;
        if s.arch == Arch::Unavailable {
            s.arch = Arch::NotAsked;
        }
    }

    /// 利用者の操作で、檻役が組を照らして置き直した: 落ちた理由も忘れ、次の要求で `core-ai` を試す。
    /// 時間切れのあとの間隔は残す（詰まりは組と関係がない）
    pub(super) fn package_replaced(&self) {
        let mut s = self.state();
        s.fallback = None;
        s.missing = false;
    }

    /// `lm_load` のログに足す語（形が決まる前と gguf は None）
    pub(super) fn log_note(&self) -> Option<String> {
        let s = self.state();
        if s.in_use.is_none() && s.fallback.is_none() {
            return None;
        }
        Some(format!(
            "host_form={} host_form_fallback={}",
            s.in_use.map_or("none", ModelFormKind::word),
            s.fallback.map_or("none", FormFallback::word),
        ))
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use ikari_resource::core_ai::parse_macos;
    use ikari_resource::models::{RERANKER_130M_R1_ID, model_by_id};
    use ikari_resource::{CoreAiPackage, EmbeddingTable, ManifestPin, ModelSource};

    pub(in crate::host::scorer) const V27_3: MacOsVersion = CORE_AI_MIN_MACOS;

    /// `h16g` の組が 1 つある、試験の表の行
    pub(in crate::host::scorer) fn model_with_core_ai() -> &'static ModelSpec {
        const PACKAGE: CoreAiPackage = CoreAiPackage {
            arch: "h16g",
            source: ModelSource::File { url: "", host: "" },
            manifest: ManifestPin {
                sha256: "",
                size: 0,
            },
            table: EmbeddingTable {
                path: "t",
                rows: 1,
                dim: 1,
            },
        };
        let mut spec = *model_by_id(RERANKER_130M_R1_ID).unwrap();
        spec.core_ai = &[PACKAGE];
        Box::leak(Box::new(spec))
    }

    #[test]
    fn the_running_macos_has_a_version() {
        assert_eq!(current_macos().is_some(), cfg!(target_os = "macos"));
    }

    /// ADR 0091 §3 の表の全部の行
    #[test]
    fn core_ai_is_chosen_only_when_every_condition_holds() {
        use ComputeUnits::{Cpu, Gpu, NeuralEngine as Ne};
        let model = model_with_core_ai();
        let kind = |compute, os: Option<&str>, arch| {
            choose_form(model, compute, os.and_then(parse_macos), arch).kind()
        };
        for os in ["27.3", "27.4", "28.0"] {
            assert_eq!(kind(Ne, Some(os), Some("h16g")), ModelFormKind::CoreAi);
        }
        for (compute, os, arch) in [
            (Ne, Some("26.7.3"), Some("h16g")),
            (Ne, Some("27.0"), Some("h16g")),
            (Ne, Some("27.2.9"), Some("h16g")),
            (Ne, None, Some("h16g")),
            (Gpu, Some("27.3"), Some("h16g")),
            (Cpu, Some("27.3"), Some("h16g")),
            (Ne, Some("27.3"), None),
            (Ne, Some("27.3"), Some("h16")),
            (Ne, Some("27.3"), Some("H16G")),
            (Ne, Some("27.3"), Some("h16g ")),
            (Ne, Some("27.3"), Some("h17g")),
        ] {
            let got = kind(compute, os, arch);
            assert_eq!(got, ModelFormKind::CoreMl, "{compute:?} {os:?} {arch:?}");
        }
    }

    /// 並びが空（今の表）なら、機種の語を調べる子も起こさない
    #[test]
    fn an_empty_table_never_probes() {
        let model = model_by_id(RERANKER_130M_R1_ID).unwrap();
        let form = FormHealth::new(Some(V27_3));
        let got = form.pick(model, ComputeUnits::NeuralEngine, || panic!("probed"));
        assert_eq!(got, Ok(ModelForm::CoreMl));
    }

    #[test]
    fn the_probe_runs_once_and_a_bad_word_is_dropped() {
        let model = model_with_core_ai();
        let pick = |form: &FormHealth, word: Option<&str>| {
            form.pick(model, ComputeUnits::NeuralEngine, || {
                Ok(word.map(str::to_owned))
            })
            .unwrap()
            .kind()
        };
        let form = FormHealth::new(Some(V27_3));
        assert_eq!(pick(&form, Some("h16g")), ModelFormKind::CoreAi);
        assert_eq!(pick(&form, None), ModelFormKind::CoreAi);
        assert_eq!(form.arch().as_deref(), Some("h16g"));

        let form = FormHealth::new(Some(V27_3));
        assert_eq!(pick(&form, Some("h16g\n")), ModelFormKind::CoreMl);
        assert_eq!(form.arch(), None);
        assert_eq!(pick(&form, Some("h16g")), ModelFormKind::CoreMl);
        form.reset();
        assert_eq!(pick(&form, Some("h16g")), ModelFormKind::CoreAi);
    }

    /// 檻役が忙しくて調べられなかったことは覚えない（次にまた調べる）
    #[test]
    fn a_busy_probe_is_not_remembered() {
        let model = model_with_core_ai();
        let form = FormHealth::new(Some(V27_3));
        let pick = |answer| form.pick(model, ComputeUnits::NeuralEngine, || answer);
        assert_eq!(pick(Err(ProbeBusy)), Err(ProbeBusy));
        assert!(!form.core_ml_only());
        let got = pick(Ok(Some("h16g".to_owned()))).unwrap();
        assert_eq!(got.kind(), ModelFormKind::CoreAi);
    }

    /// 落ちた理由は最初のものが残り、作り直しでも戻らない。組が無いという答えは戻る
    #[test]
    fn a_fallback_outlives_a_reset_but_a_missing_package_does_not() {
        let form = FormHealth::new(None);
        assert_eq!(form.package_present(), None);
        form.package_missing();
        assert_eq!(form.package_present(), Some(false));
        assert!(form.core_ml_only());
        form.reset();
        assert!(!form.core_ml_only());
        form.fall_back(FormFallback::Load(LoadFailReason::GoldenMismatch));
        form.fall_back(FormFallback::ScoreFailed);
        form.reset();
        assert!(form.core_ml_only());
        assert_eq!(form.package_present(), Some(true));
        assert_eq!(
            form.log_note().unwrap(),
            "host_form=none host_form_fallback=golden-mismatch"
        );
    }

    #[test]
    fn the_hold_off_ends_after_the_interval() {
        let form = FormHealth::new(None);
        let now = Instant::now();
        assert!(!form.holding_off(now));
        form.hold_off(now);
        assert!(form.holding_off(now + TIMEOUT_RETRY_INTERVAL - Duration::from_millis(1)));
        assert!(!form.holding_off(now + TIMEOUT_RETRY_INTERVAL));
    }
}
