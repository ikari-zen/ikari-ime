//! 設定画面の「Core AI」の欄（ADR 0091 §5、§10.3 の L4）。表示する文言と、ボタンの出る・有効の条件を決める（OS 非依存）。
//!
//! 判断の置き場所: Rust（ここ）。Swift は `CoreAiPanel` を描き、ボタンの押下を取得（`ikari-data`）と
//! `install_core_ai`・`remove_core_ai` に渡すだけ。
//!
//! 約束（ADR 0091 §0、§5.1）:
//! - 取得は、利用者がボタンを押したときだけ。初回の同意の画面は作らない。自動の更新もしない。
//! - 取得の前に、通信すること（機種と IP が配信元に伝わること）を、ボタンの近くに出す（`CORE_AI_FETCH_NOTICE`）。
//! - オフライン版は、ボタンを出さず、Core AI を使わない旨だけを出す。
//! - 表に組が無い（`core_ai_fetch` が偽の通常版）、LM がオフ、エンジンの状態が分からないときは、何も出さない。

use ikari_resource::{CoreAiPackage, MODELS, ModelSource, core_ai_package};

use crate::edition::Edition;
use crate::menu::EngineLmState;
use crate::types::{LmFormFallbackInfo, LmFormInfo};

/// 取得の前に、ボタンの近くに出す文。通信すること、何が伝わり何が伝わらないか、自動ではないこと
pub const CORE_AI_FETCH_NOTICE: &str = "「Core AI を取得」を押すと、この Mac の機種に合うモデルのファイルを、配信元（GitHub）から取得します。通信するのはこのときだけで、配信元には、この Mac の IP アドレスと、取得するファイルの URL（機種ごとに違います）が伝わります。入力した文字は送りません。自動では取得も更新もしません。";
/// オフライン版の文
pub const CORE_AI_OFFLINE_STATUS: &str =
    "この版（オフライン版）は通信しないため、Core AI は使いません。Core ML で動きます。";
pub const CORE_AI_NO_PACKAGE_STATUS: &str =
    "この Mac に合う Core AI のモデルはありません。Core ML で動きます。";
pub const CORE_AI_NOT_FETCHED_STATUS: &str =
    "Core ML で動いています。Core AI を取得すると、対応する Mac で Core AI に切り替わります。";
pub const CORE_AI_ACTIVE_STATUS: &str = "Core AI で動いています。";
pub const CORE_AI_FETCHED_IDLE_STATUS: &str = "Core AI のモデルを取得済みです。";
pub const CORE_AI_REFETCH_STATUS: &str = "Core ML で動いています。アプリの更新でモデルが替わったため、以前取得した Core AI は使えません。必要なら、もう一度取得してください。";
pub const CORE_AI_FETCHING_STATUS: &str = "Core AI のモデルを取得しています。";
pub const CORE_AI_INSTALLING_STATUS: &str = "取得したモデルを確かめて、置いています。";
pub const CORE_AI_REMOVING_STATUS: &str = "Core AI のモデルを削除しています。";
pub const CORE_AI_CACHE_KEPT_NOTE: &str = "実行用のキャッシュを消せませんでした（モデルの削除は済んでいます。次の読み込みのときに片づきます）。";
pub const CORE_AI_FETCH_LABEL: &str = "Core AI を取得";
pub const CORE_AI_REFETCH_LABEL: &str = "Core AI を取り直す";
pub const CORE_AI_BUSY_LABEL: &str = "取得中…";
pub const CORE_AI_REMOVE_LABEL: &str = "Core AI を削除";
/// 取得の失敗（理由の文のあとに付ける）
pub const CORE_AI_FAILED_PREFIX: &str = "Core AI を取得できませんでした。Core ML で動いています。";

/// エンジンの `HelloReply.core_ai`（`engine.proto` の `CoreAiState`）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CoreAiInfo {
    /// 古いエンジン、まだ分からない
    #[default]
    Unspecified,
    NoPackage,
    NotFetched,
    Fetched,
    RefetchNeeded,
    /// エンジンが置いている最中（`CORE_AI_STATE_INSTALLING`）
    Installing,
    /// エンジンが消している最中（`CORE_AI_STATE_REMOVING`）
    Removing,
}

/// エンジンの `HelloReply.core_ai_failure`（置く・消すの失敗の理由。次の頼みか成功で `None`）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CoreAiFailureInfo {
    #[default]
    None,
    NoTar,
    Rejected,
    NotStored,
    Busy,
    Cage,
    TimedOut,
}

/// 画面が今やっていること。取得（`ikari-data`）と置く・消す（エンジンの返事は非同期。Hello で状態を見る）の間は、
/// ボタンを押せなくする。`Failed` は直前の取得か置くことが失敗した（理由の文は `failure_detail`）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CoreAiOperation {
    #[default]
    Idle,
    Fetching,
    Installing,
    Removing,
    Failed,
}

/// 欄を決める入力
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreAiPanelInput<'a> {
    pub edition: Edition,
    /// `Capabilities::core_ai_fetch`
    pub core_ai_fetch: bool,
    /// 設定 `engine.lm`
    pub lm_enabled: bool,
    pub core_ai: CoreAiInfo,
    /// 置く・消すの失敗の理由（エンジンの返事）
    pub failure: CoreAiFailureInfo,
    /// 実行用のキャッシュを消せなかった（置く・消すは済んでいる）
    pub cache_kept: bool,
    pub form: LmFormInfo,
    pub form_fallback: LmFormFallbackInfo,
    /// `HelloReply.lm_arch`（空なら分からない）
    pub arch: &'a str,
    pub operation: CoreAiOperation,
    /// `Failed` のときの理由の文（取得の部品の文。空でもよい）
    pub failure_detail: &'a str,
    /// `HelloReply.lm`。置いたあと、形（`form`）が決まるまでの見続けの判断に使う
    pub lm: EngineLmState,
}

/// ボタン 1 つ
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreAiButton {
    pub label: String,
    pub enabled: bool,
}

/// 欄の中身。`visible` が偽なら、ほかは使わない
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CoreAiPanel {
    pub visible: bool,
    /// 今の形と様子
    pub status: String,
    /// 通信の説明（取得のボタンがあるときだけ。ボタンの近くに出す）
    pub notice: String,
    /// 落ちた理由・失敗の理由（無ければ空）
    pub detail: String,
    pub fetch: Option<CoreAiButton>,
    pub remove: Option<CoreAiButton>,
    /// 取得・削除の頼みに使う表の ID（表に引けたときだけ）
    pub model_id: String,
    /// 取得の大きさ（バイト。表から。無ければ 0）
    pub size_bytes: u64,
    /// 状態が変わりつつある（`should_watch_engine`）。真の間は、画面がエンジンの状態を読み直し続ける
    pub watch_engine: bool,
}

/// エンジンの状態を読み直し続けるべきか（純関数）。
/// 置く・消すの最中（`Installing`・`Removing`）と、置いたあと（`Fetched`）で LM の形がまだ決まらず、LM が読み込み中の間。
/// LM が準備完了・失敗・オフになれば、形が未指定でも止める（待っても変わらない）
#[must_use]
pub const fn should_watch_engine(core_ai: CoreAiInfo, form: LmFormInfo, lm: EngineLmState) -> bool {
    match core_ai {
        CoreAiInfo::Installing | CoreAiInfo::Removing => true,
        CoreAiInfo::Fetched => {
            matches!(form, LmFormInfo::Unspecified) && matches!(lm, EngineLmState::Loading)
        }
        _ => false,
    }
}

/// この機種の組を持つ表の行（ID と組）。ID は表の最初に合った行
#[must_use]
pub fn core_ai_target(arch: &str) -> Option<(&'static str, &'static CoreAiPackage)> {
    MODELS
        .iter()
        .find_map(|m| core_ai_package(m, arch).map(|p| (m.id, p)))
}

fn package_size(package: &CoreAiPackage) -> u64 {
    match package.source {
        ModelSource::Tar { size, .. } => size,
        ModelSource::File { .. } => 0,
    }
}

/// 置く・消すの失敗の文（失敗が無ければ空）
#[must_use]
pub const fn failure_text(why: CoreAiFailureInfo) -> &'static str {
    match why {
        CoreAiFailureInfo::None => "",
        CoreAiFailureInfo::NoTar => "取得したファイルが見つかりませんでした。",
        CoreAiFailureInfo::Rejected => "取得したファイルが期待したものと違いました。",
        CoreAiFailureInfo::NotStored => {
            "モデルを保存できませんでした。ディスクの空きを確かめてください。"
        }
        CoreAiFailureInfo::Busy => {
            "ほかの処理が進んでいます。しばらくしてからもう一度試してください。"
        }
        CoreAiFailureInfo::Cage => "モデルを置く部品が応えませんでした。",
        CoreAiFailureInfo::TimedOut => "時間がかかりすぎたため、取りやめました。",
    }
}

/// `core-ml` に落ちた理由の文
#[must_use]
pub const fn fallback_text(why: LmFormFallbackInfo) -> &'static str {
    match why {
        LmFormFallbackInfo::Unspecified => "",
        LmFormFallbackInfo::Unreadable => "Core AI のモデルを読めませんでした。",
        LmFormFallbackInfo::GoldenMismatch => {
            "Core AI の確かめの採点が合わなかったため、使っていません。"
        }
        LmFormFallbackInfo::TooSlow => "Core AI が遅かったため、使っていません。",
        LmFormFallbackInfo::ChildExited => "Core AI の読み込み中に止まったため、使っていません。",
        LmFormFallbackInfo::ScoreTimeout => {
            "Core AI の採点が間に合わなかったため、Core ML に替えました。"
        }
        LmFormFallbackInfo::ScoreFailed => "Core AI の採点に失敗したため、Core ML に替えました。",
    }
}

/// 大きさを「約 N MB」にする（0 なら空）
fn size_text(bytes: u64) -> String {
    if bytes == 0 {
        String::new()
    } else {
        format!("約 {} MB", bytes.div_ceil(1_000_000))
    }
}

/// 欄を決める
#[must_use]
pub fn core_ai_panel(input: &CoreAiPanelInput<'_>) -> CoreAiPanel {
    let target = core_ai_target(input.arch).map(|(id, p)| (id, package_size(p)));
    panel_for(input, target)
}

/// 表の引き（ID と大きさ）を渡して決める。表が空の間も、状態ごとの出し方を試せるように分けてある
fn panel_for(input: &CoreAiPanelInput<'_>, target: Option<(&str, u64)>) -> CoreAiPanel {
    let hidden = CoreAiPanel::default();
    if input.edition == Edition::Offline {
        return CoreAiPanel {
            visible: true,
            status: CORE_AI_OFFLINE_STATUS.to_owned(),
            ..hidden
        };
    }
    if !input.core_ai_fetch || !input.lm_enabled || input.core_ai == CoreAiInfo::Unspecified {
        return hidden;
    }
    if input.core_ai == CoreAiInfo::NoPackage {
        return CoreAiPanel {
            visible: true,
            status: CORE_AI_NO_PACKAGE_STATUS.to_owned(),
            ..hidden
        };
    }
    let Some((id, size_bytes)) = target else {
        // エンジンは組があると言うが、表に引けない（機種の語が空など）。出さない
        return hidden;
    };
    let busy = matches!(
        input.operation,
        CoreAiOperation::Fetching | CoreAiOperation::Installing | CoreAiOperation::Removing
    ) || matches!(input.core_ai, CoreAiInfo::Installing | CoreAiInfo::Removing);
    let have_files = matches!(
        input.core_ai,
        CoreAiInfo::Fetched | CoreAiInfo::RefetchNeeded | CoreAiInfo::Removing
    );
    let status = match input.operation {
        CoreAiOperation::Fetching => CORE_AI_FETCHING_STATUS,
        CoreAiOperation::Installing => CORE_AI_INSTALLING_STATUS,
        CoreAiOperation::Removing => CORE_AI_REMOVING_STATUS,
        CoreAiOperation::Idle | CoreAiOperation::Failed => match input.core_ai {
            CoreAiInfo::Installing => CORE_AI_INSTALLING_STATUS,
            CoreAiInfo::Removing => CORE_AI_REMOVING_STATUS,
            CoreAiInfo::NotFetched => CORE_AI_NOT_FETCHED_STATUS,
            CoreAiInfo::RefetchNeeded => CORE_AI_REFETCH_STATUS,
            CoreAiInfo::Fetched if input.form == LmFormInfo::CoreAi => CORE_AI_ACTIVE_STATUS,
            _ => CORE_AI_FETCHED_IDLE_STATUS,
        },
    };
    let mut detail = String::new();
    if input.operation == CoreAiOperation::Failed {
        detail.push_str(CORE_AI_FAILED_PREFIX);
        if !input.failure_detail.is_empty() {
            detail.push_str(input.failure_detail);
            detail.push('。');
        }
    } else if input.failure != CoreAiFailureInfo::None && !busy {
        detail.push_str(CORE_AI_FAILED_PREFIX);
        detail.push_str(failure_text(input.failure));
    } else if input.core_ai == CoreAiInfo::Fetched && input.form == LmFormInfo::CoreMl {
        detail.push_str(fallback_text(input.form_fallback));
    }
    if input.cache_kept && !busy {
        detail.push_str(CORE_AI_CACHE_KEPT_NOTE);
    }
    let can_fetch = matches!(
        input.core_ai,
        CoreAiInfo::NotFetched | CoreAiInfo::RefetchNeeded | CoreAiInfo::Installing
    );
    let fetch = can_fetch.then(|| CoreAiButton {
        label: if busy {
            CORE_AI_BUSY_LABEL
        } else if input.core_ai == CoreAiInfo::RefetchNeeded {
            CORE_AI_REFETCH_LABEL
        } else {
            CORE_AI_FETCH_LABEL
        }
        .to_owned(),
        enabled: !busy,
    });
    let remove = have_files.then(|| CoreAiButton {
        label: CORE_AI_REMOVE_LABEL.to_owned(),
        enabled: !busy,
    });
    let notice = if fetch.is_some() {
        let size = size_text(size_bytes);
        if size.is_empty() {
            CORE_AI_FETCH_NOTICE.to_owned()
        } else {
            format!("{CORE_AI_FETCH_NOTICE}取得するファイルの大きさは{size}です。")
        }
    } else {
        String::new()
    };
    CoreAiPanel {
        visible: true,
        status: status.to_owned(),
        notice,
        detail,
        fetch,
        remove,
        model_id: id.to_owned(),
        size_bytes,
        watch_engine: should_watch_engine(input.core_ai, input.form, input.lm),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(core_ai: CoreAiInfo) -> CoreAiPanelInput<'static> {
        CoreAiPanelInput {
            edition: Edition::Normal,
            core_ai_fetch: true,
            lm_enabled: true,
            core_ai,
            failure: CoreAiFailureInfo::None,
            cache_kept: false,
            form: LmFormInfo::CoreMl,
            form_fallback: LmFormFallbackInfo::Unspecified,
            arch: "",
            operation: CoreAiOperation::Idle,
            failure_detail: "",
            lm: EngineLmState::Unspecified,
        }
    }

    #[test]
    fn offline_edition_shows_no_button_and_says_core_ai_is_unused() {
        for core_ai in [CoreAiInfo::NotFetched, CoreAiInfo::Unspecified] {
            let p = core_ai_panel(&CoreAiPanelInput {
                edition: Edition::Offline,
                core_ai_fetch: false,
                ..input(core_ai)
            });
            assert!(p.visible);
            assert_eq!(p.status, CORE_AI_OFFLINE_STATUS);
            assert!(p.fetch.is_none() && p.remove.is_none() && p.notice.is_empty());
        }
    }

    #[test]
    fn nothing_shows_when_the_table_has_no_package_or_the_lm_is_off_or_unknown() {
        let hidden = CoreAiPanel::default();
        assert_eq!(
            core_ai_panel(&CoreAiPanelInput {
                core_ai_fetch: false,
                ..input(CoreAiInfo::NotFetched)
            }),
            hidden
        );
        assert_eq!(
            core_ai_panel(&CoreAiPanelInput {
                lm_enabled: false,
                ..input(CoreAiInfo::NotFetched)
            }),
            hidden
        );
        assert_eq!(core_ai_panel(&input(CoreAiInfo::Unspecified)), hidden);
    }

    #[test]
    fn a_machine_without_a_package_gets_a_sentence_and_no_button() {
        let p = core_ai_panel(&input(CoreAiInfo::NoPackage));
        assert!(p.visible);
        assert_eq!(p.status, CORE_AI_NO_PACKAGE_STATUS);
        assert!(p.fetch.is_none() && p.remove.is_none());
    }

    #[test]
    fn the_table_is_empty_for_now_so_an_unknown_arch_shows_nothing() {
        // 契約の時点の表は空。エンジンが「未取得」と言っても、表に引けなければ出さない
        if !ikari_resource::CORE_AI_OFFERED {
            assert_eq!(
                core_ai_panel(&input(CoreAiInfo::NotFetched)),
                CoreAiPanel::default()
            );
        }
    }

    const TARGET: Option<(&str, u64)> = Some(("m", 265_000_000));

    fn panel(i: &CoreAiPanelInput<'_>) -> CoreAiPanel {
        panel_for(i, TARGET)
    }

    #[test]
    fn not_fetched_offers_the_fetch_button_with_the_notice_and_the_size() {
        let p = panel(&input(CoreAiInfo::NotFetched));
        assert_eq!(p.status, CORE_AI_NOT_FETCHED_STATUS);
        assert_eq!(
            p.fetch,
            Some(CoreAiButton {
                label: CORE_AI_FETCH_LABEL.into(),
                enabled: true
            })
        );
        assert!(p.remove.is_none());
        assert!(p.notice.starts_with(CORE_AI_FETCH_NOTICE));
        assert!(p.notice.contains("約 265 MB"));
        assert_eq!(p.model_id, "m");
    }

    #[test]
    fn fetched_and_running_offers_only_remove() {
        let p = panel(&CoreAiPanelInput {
            form: LmFormInfo::CoreAi,
            ..input(CoreAiInfo::Fetched)
        });
        assert_eq!(p.status, CORE_AI_ACTIVE_STATUS);
        assert!(p.fetch.is_none() && p.notice.is_empty());
        assert!(p.remove.as_ref().is_some_and(|b| b.enabled));
    }

    #[test]
    fn fetched_but_fallen_back_says_why() {
        let p = panel(&CoreAiPanelInput {
            form_fallback: LmFormFallbackInfo::TooSlow,
            ..input(CoreAiInfo::Fetched)
        });
        assert_eq!(p.detail, fallback_text(LmFormFallbackInfo::TooSlow));
        assert!(p.remove.is_some());
    }

    #[test]
    fn refetch_needed_offers_refetch_and_remove() {
        let p = panel(&input(CoreAiInfo::RefetchNeeded));
        assert_eq!(p.status, CORE_AI_REFETCH_STATUS);
        assert_eq!(
            p.fetch.as_ref().map(|b| b.label.as_str()),
            Some(CORE_AI_REFETCH_LABEL)
        );
        assert!(p.remove.is_some());
    }

    #[test]
    fn buttons_are_disabled_while_working() {
        for op in [
            CoreAiOperation::Fetching,
            CoreAiOperation::Installing,
            CoreAiOperation::Removing,
        ] {
            let p = panel(&CoreAiPanelInput {
                operation: op,
                ..input(CoreAiInfo::RefetchNeeded)
            });
            assert!(p.fetch.as_ref().is_some_and(|b| !b.enabled), "{op:?}");
            assert_eq!(
                p.fetch.as_ref().map(|b| b.label.as_str()),
                Some(CORE_AI_BUSY_LABEL)
            );
            assert!(p.remove.as_ref().is_some_and(|b| !b.enabled), "{op:?}");
        }
    }

    #[test]
    fn a_failure_shows_the_reason_and_lets_the_user_try_again() {
        let p = panel(&CoreAiPanelInput {
            operation: CoreAiOperation::Failed,
            failure_detail: "つながりませんでした",
            ..input(CoreAiInfo::NotFetched)
        });
        assert!(p.detail.starts_with(CORE_AI_FAILED_PREFIX));
        assert!(p.detail.contains("つながりませんでした"));
        assert!(p.fetch.as_ref().is_some_and(|b| b.enabled));
    }

    #[test]
    fn engine_side_installing_and_removing_disable_the_buttons() {
        let p = panel(&input(CoreAiInfo::Installing));
        assert_eq!(p.status, CORE_AI_INSTALLING_STATUS);
        assert!(p.fetch.as_ref().is_some_and(|b| !b.enabled));
        let p = panel(&input(CoreAiInfo::Removing));
        assert_eq!(p.status, CORE_AI_REMOVING_STATUS);
        assert!(p.remove.as_ref().is_some_and(|b| !b.enabled));
    }

    #[test]
    fn the_engines_failure_reason_is_shown_when_idle() {
        let p = panel(&CoreAiPanelInput {
            failure: CoreAiFailureInfo::NotStored,
            cache_kept: true,
            ..input(CoreAiInfo::NotFetched)
        });
        assert!(
            p.detail
                .contains(failure_text(CoreAiFailureInfo::NotStored))
        );
        assert!(p.detail.contains(CORE_AI_CACHE_KEPT_NOTE));
        assert!(p.fetch.as_ref().is_some_and(|b| b.enabled));
    }

    #[test]
    fn fallback_reasons_all_have_a_sentence() {
        use LmFormFallbackInfo as F;
        for why in [
            F::Unreadable,
            F::GoldenMismatch,
            F::TooSlow,
            F::ChildExited,
            F::ScoreTimeout,
            F::ScoreFailed,
        ] {
            assert!(fallback_text(why).contains("Core AI"), "{why:?}");
        }
        assert_eq!(fallback_text(F::Unspecified), "");
    }

    #[test]
    fn the_notice_says_the_network_is_used_and_what_is_sent() {
        assert!(CORE_AI_FETCH_NOTICE.contains("IP アドレス"));
        assert!(CORE_AI_FETCH_NOTICE.contains("機種"));
        assert!(CORE_AI_FETCH_NOTICE.contains("入力した文字は送りません"));
        assert!(CORE_AI_FETCH_NOTICE.contains("自動では"));
    }

    #[test]
    fn size_is_rounded_up_in_megabytes() {
        assert_eq!(size_text(0), "");
        assert_eq!(size_text(265_000_001), "約 266 MB");
    }

    #[test]
    fn watches_until_the_form_is_decided_after_fetching() {
        use EngineLmState::{Disabled, Failed, Loading, Ready, Unspecified};
        let watch = should_watch_engine;
        // 置く・消すの最中は、LM の様子によらず見続ける（これまでの挙動）
        for lm in [Unspecified, Loading, Ready] {
            assert!(watch(CoreAiInfo::Installing, LmFormInfo::Unspecified, lm));
            assert!(watch(CoreAiInfo::Removing, LmFormInfo::CoreMl, lm));
        }
        // 置いたあと、形が未指定で LM が読み込み中なら見続ける
        assert!(watch(CoreAiInfo::Fetched, LmFormInfo::Unspecified, Loading));
        // 形が決まった、または LM が準備完了・失敗・オフなら止める
        assert!(!watch(CoreAiInfo::Fetched, LmFormInfo::CoreAi, Loading));
        assert!(!watch(CoreAiInfo::Fetched, LmFormInfo::CoreMl, Loading));
        for lm in [Ready, Failed, Disabled, Unspecified] {
            assert!(!watch(CoreAiInfo::Fetched, LmFormInfo::Unspecified, lm));
        }
        // 取得済み以外は、読み込み中でも見続けない
        for core_ai in [
            CoreAiInfo::NotFetched,
            CoreAiInfo::NoPackage,
            CoreAiInfo::RefetchNeeded,
            CoreAiInfo::Unspecified,
        ] {
            assert!(!watch(core_ai, LmFormInfo::Unspecified, Loading));
        }
    }

    #[test]
    fn panel_reports_watch_engine_while_lm_is_loading_after_fetch() {
        let p = panel(&CoreAiPanelInput {
            form: LmFormInfo::Unspecified,
            lm: EngineLmState::Loading,
            ..input(CoreAiInfo::Fetched)
        });
        assert!(p.watch_engine);
        assert_eq!(p.status, CORE_AI_FETCHED_IDLE_STATUS);
        let done = panel(&CoreAiPanelInput {
            form: LmFormInfo::CoreAi,
            ..input(CoreAiInfo::Fetched)
        });
        assert!(!done.watch_engine);
        assert_eq!(done.status, CORE_AI_ACTIVE_STATUS);
    }
}
