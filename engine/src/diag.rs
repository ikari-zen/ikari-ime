//! 診断ログのエンジン側（ADR 0034 §4）。殻の `DiagEvent` を許可リストで確かめて書き、
//! エンジン自身の事象（`lm_load` `lm_unload` `stat`）と、`begin_session` の `app=` を作る。
//!
//! 書くのは固定の語と数だけ（NFR-19）。例外は `app=` で（ADR 0034 §7、§9-1。ユーザー決定
//! 2026-10-25。2026-10-30 に `convert` の行へ広げた）、`begin_session` と `convert` の行にだけ書く。
//! macOS の Bundle ID は文字の種類と長さを確かめて書き、Windows の実行ファイルの名前は、ikari が知っている
//! 名前の表にあるものだけを書く（ほかは `other`。ADR 0073 §4）。secure は何も書かない（NFR-18）。
//! ログに出してよいのは、固定の語、数、許可リストで確かめた語だけ。申告された文字列をそのまま書かない。
//! ディスクには触らない（`EngineLog::record_note` はキューに入れるだけ。ADR 0034 §3.1）。

use super::*;
use std::sync::{Once, Weak};

use ikari_runmark::PrevExit;

use crate::diag_schema::{self, Rejected};
use crate::dispatch::session_note;
use crate::model_check::ModelReject;

pub(crate) const KIND_DIAG: &str = "diag";
const KIND_DIAG_REJECT: &str = "diag_reject";
const KIND_LM_LOAD: &str = "lm_load";
const KIND_LM_UNLOAD: &str = "lm_unload";
/// 表のモデルの子の、全部の形の読み込みの決着（ADR 0089 §8.3 の (2)。所要は子の起動から）
const KIND_LM_FULL_LOAD: &str = "lm_full_load";
/// `lm_full_load` の失敗の語（`Failed { id: 0, kind: Load }` か、締め切り）
const ERR_LM_FULL_LOAD_FAILED: &str = "lm_full_load_failed";
const KIND_STAT: &str = "stat";
const KIND_PREV_EXIT: &str = "prev_exit";
/// 常駐の殻（engine-host）が知らせる出来事（ウィンドウ、ログオフの通知。#372）
const KIND_HOST: &str = "host";
const KIND_PANIC: &str = "panic";

const KIND_LM_REJECT: &str = "lm_reject";
const KIND_MODEL_IMPORT: &str = "model_import";
/// 取得した Core AI の組の出し入れの結果（ADR 0091 §5.2。固定の語だけ）
const KIND_CORE_AI: &str = "core_ai";

/// `lm_load` の失敗の語
pub(crate) const ERR_LM_LOAD_FAILED: &str = "lm_load_failed";
/// `lm_reject` の語（読む前の照合に通らなかった）
const ERR_LM_REJECTED: &str = "lm_model_rejected";
/// 設定の読み取りの注記（ADR 0089 §8.6）
const KIND_SETTINGS: &str = "settings";
const ERR_LM_COMPUTE_IGNORED: &str = "lm_compute_ignored";
const ERR_SETTINGS_UNREADABLE: &str = "settings_unreadable";

/// `lm_unload` の理由（ADR 0034 §4.3）
#[derive(Clone, Copy)]
pub(crate) enum UnloadReason {
    Idle,
    Settings,
    Shutdown,
}

impl UnloadReason {
    fn as_word(self) -> &'static str {
        match self {
            UnloadReason::Idle => "idle",
            UnloadReason::Settings => "settings",
            UnloadReason::Shutdown => "shutdown",
        }
    }
}

/// `stat` を前回から要求があったときだけ、この間隔で書く（ADR 0034 §4.3）
pub(crate) const STAT_INTERVAL: Duration = Duration::from_secs(10 * 60);

/// Bundle ID に許す長さ（バイト。ADR 0034 §7 案 7-1）
const MAX_BUNDLE_ID_BYTES: usize = 128;
/// 外れた Bundle ID の代わりに書く語
const APP_INVALID: &str = "invalid";
/// Bundle ID が空のときの語
const APP_NONE: &str = "none";

/// 診断のための、エンジンの内側の状態（ログのスレッドに触らないものだけ）
pub(crate) struct DiagState {
    /// 処理した要求の数（`DiagEvent` は数えない）。`stat` を「要求があったときだけ」書くため
    requests: AtomicU64,
    /// 前回の `stat` を書いた時刻と、そのときの要求の数
    stat: Mutex<(Instant, u64)>,
    /// LM が読み込まれていると最後に見たか。解放（`lm_unload`）の検出に使う
    lm_loaded: Arc<AtomicBool>,
    /// 最後に書いた `lm_full_load` の決着の通し番号（Stack を差し替えたら 0 に戻す。子の様子が新しくなる）
    full_load_seq: AtomicU64,
}

impl DiagState {
    pub(crate) fn new() -> DiagState {
        DiagState {
            requests: AtomicU64::new(0),
            stat: Mutex::new((Instant::now(), 0)),
            lm_loaded: Arc::new(AtomicBool::new(false)),
            full_load_seq: AtomicU64::new(0),
        }
    }

    pub(crate) fn count_request(&self) {
        self.requests.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn loaded_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.lm_loaded)
    }
}

/// 実行ファイルの名前の印（Windows。`app=` に来る名前はこの形。macOS の Bundle ID には付かない）
const EXE_SUFFIX: &str = ".exe";
/// 実行ファイルの名前が表にないときの語（利用者が付けた名前に個人の語が入りうるため、書かない。ADR 0073 §4）
const APP_OTHER: &str = "other";
/// ログに書いてよい実行ファイルの名前の表（Windows。小文字で書く。ADR 0073 §4。Q1 の決定）。
/// ikari が知っている、一般に配られているアプリだけ。足すときは、作り手が決めた固定の名前に限る
const KNOWN_EXE_NAMES: &[&str] = &[
    "brave.exe",
    "chrome.exe",
    "cmd.exe",
    "code.exe",
    "conhost.exe",
    "devenv.exe",
    "discord.exe",
    "excel.exe",
    "explorer.exe",
    "firefox.exe",
    "line.exe",
    "msedge.exe",
    "mspaint.exe",
    "mstsc.exe",
    "notepad.exe",
    "notepad++.exe",
    "obsidian.exe",
    "onenote.exe",
    "opera.exe",
    "outlook.exe",
    "powerpnt.exe",
    "powershell.exe",
    "pwsh.exe",
    "slack.exe",
    "teams.exe",
    "thunderbird.exe",
    "vivaldi.exe",
    "windowsterminal.exe",
    "winword.exe",
    "wordpad.exe",
    "wt.exe",
    "zoom.exe",
];

/// 実行ファイルの名前（`.exe` で終わる。大文字小文字は問わない）か。
fn is_exe_name(name: &str) -> bool {
    name.len() >= EXE_SUFFIX.len()
        && name.is_char_boundary(name.len() - EXE_SUFFIX.len())
        && name[name.len() - EXE_SUFFIX.len()..].eq_ignore_ascii_case(EXE_SUFFIX)
}

/// `begin_session` と `convert` の行の `app=`。
/// - 実行ファイルの名前（Windows）: `KNOWN_EXE_NAMES` にあるものだけ（表の綴りで）書く。ほかは `other`。
/// - それ以外（macOS の Bundle ID）: `[A-Za-z0-9.-]` だけ 128 バイトまで。外れたら `invalid`、空なら `none`。
///
/// 戻りに入れてよいのは、確かめ済みの文字列か、表の語だけ
fn app_word(bundle_id: &str) -> &str {
    if is_exe_name(bundle_id) {
        return KNOWN_EXE_NAMES
            .iter()
            .find(|known| known.eq_ignore_ascii_case(bundle_id))
            .copied()
            .unwrap_or(APP_OTHER);
    }
    let valid = bundle_id.len() <= MAX_BUNDLE_ID_BYTES
        && bundle_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    match (valid, bundle_id.is_empty()) {
        (false, _) => APP_INVALID,
        (true, true) => APP_NONE,
        (true, false) => bundle_id,
    }
}

/// `begin_session` の行の注記。`session=` は `sh_episode` などの行と結ぶため（エンジンが
/// `DiagEvent` の行に同じ `session=` を足す）。secure は Bundle ID を書かない（NFR-18）
pub(crate) fn begin_session_note(conn: ConnectionId, b: &pb::BeginSession) -> String {
    let session = session_note(conn, b.session_id);
    match session_app(b) {
        None => session,
        Some(app) => format!("{session} app={app}"),
    }
}

/// 版の文字列の長さの上限（診断に出す版）
const VERSION_MAX_BYTES: usize = 32;
/// 版として読めない文字列の代わりの語
const VERSION_INVALID: &str = "invalid";

/// 診断に出してよい版の語（`[A-Za-z0-9.+-]` で 32 バイトまで。外れたら `invalid`）。殻の申告なので、そのまま書かない
fn version_word(version: &str) -> &str {
    let valid = !version.is_empty()
        && version.len() <= VERSION_MAX_BYTES
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-'));
    if valid { version } else { VERSION_INVALID }
}

/// `hello` の行の注記。殻の版がエンジンの版と違うときだけ `peer_version=<殻の版> skew=1`。
/// 版を申告しない殻（空）と、同じ版のときは None（今までの行のまま）
pub(crate) fn hello_skew_note(h: &pb::Hello) -> Option<String> {
    (!h.shell_version.is_empty() && h.shell_version != env!("CARGO_PKG_VERSION"))
        .then(|| format!("peer_version={} skew=1", version_word(&h.shell_version)))
}

/// セッションが持つ、ログに書いてよい `app=` の語。secure は None（Bundle ID を書かない。NFR-18）
pub(crate) fn session_app(b: &pb::BeginSession) -> Option<String> {
    (!b.secure).then(|| app_word(&b.client_bundle_id).to_owned())
}

/// `commit` / `commit_segments` の行に足す `rw=`。確定した候補のうち Rewriter のものの名前
/// （`Rewriter::name()` の固定の名前。重複なし、出た順、`,` でつなぐ）。なければ None
pub(crate) fn rewriter_note<'a>(
    origins: impl Iterator<Item = &'a CandidateOrigin>,
) -> Option<String> {
    let mut names: Vec<&'static str> = Vec::new();
    for origin in origins {
        if let CandidateOrigin::Rewriter { name, .. } = origin
            && !names.contains(name)
        {
            names.push(name);
        }
    }
    (!names.is_empty()).then(|| format!("rw={}", names.join(",")))
}

impl Inner {
    /// 殻からの `DiagEvent`。返事は常に Ack（殻は待たない）。
    /// secure は何も書かずに捨てる（`diag_reject` も書かない。NFR-18）。セッションがなければ
    /// `diag_reject reason=no_session` を数える（`UNKNOWN_SESSION` の行は書かない）
    pub(crate) fn diag(&self, conn: ConnectionId, event: &pb::DiagEvent) -> envelope::Body {
        let ack = envelope::Body::Ack(pb::Ack {});
        // 休止中（`EndSession` のあと）のセッションの事象も受ける: 合成の最後の `sh_episode` が
        // `EndSession` のあとに届いても、secure の判断は変わらない
        let secure = lock_mutex(&self.sessions)
            .get(&SessionKey::new(conn, event.session_id))
            .map(|s| s.secure);
        match secure {
            Some(true) => return ack,
            None => {
                self.record_reject(&Rejected {
                    reason: diag_schema::RejectReason::NoSession,
                    kind: None,
                });
                return ack;
            }
            Some(false) => {}
        }
        match diag_schema::validate(event) {
            Ok(ok) => {
                let note = if ok.note.is_empty() {
                    session_note(conn, event.session_id)
                } else {
                    format!("{} {}", session_note(conn, event.session_id), ok.note)
                };
                self.log
                    .record_note(ok.kind, 0, self.lm_state_name(), None, Some(&note));
            }
            Err(rejected) => self.record_reject(&rejected),
        }
        ack
    }

    /// `diag_reject n=1 reason=<語> [kind=<許可リストの kind>]`。送られた文字列は書かない
    fn record_reject(&self, rejected: &Rejected) {
        let note = match rejected.kind {
            Some(kind) => format!("n=1 reason={} kind={kind}", rejected.reason.as_word()),
            None => format!("n=1 reason={}", rejected.reason.as_word()),
        };
        self.log
            .record_note(KIND_DIAG_REJECT, 0, self.lm_state_name(), None, Some(&note));
    }

    /// `lm_reject file=<モデルの名前> reason=<語>`。読む前の照合に通らず、LM なしで起動したとき
    pub(crate) fn record_lm_reject(&self, file_name: &str, reason: ModelReject) {
        let note = format!("file={file_name} reason={}", reason.as_word());
        self.log.record_note(
            KIND_LM_REJECT,
            0,
            self.lm_state_name(),
            Some(ERR_LM_REJECTED),
            Some(&note),
        );
    }

    /// `settings error=lm_compute_ignored`。`engine.lm_compute` に、このビルドで使えない語があり、既定に倒した
    /// （ADR 0089 §8.6。書かれた値は書かない）
    pub(crate) fn record_lm_compute_ignored(&self) {
        self.log.record_note(
            KIND_SETTINGS,
            0,
            self.lm_state_name(),
            Some(ERR_LM_COMPUTE_IGNORED),
            None,
        );
    }

    /// `settings err=settings_unreadable reason=<語>`。設定ファイルを読めず、既定値で続けた（ADR 0073 §5）
    pub(crate) fn record_settings_unreadable(&self, failure: crate::settings::SettingsReadFailure) {
        self.log.record_note(
            KIND_SETTINGS,
            0,
            self.lm_state_name(),
            Some(ERR_SETTINGS_UNREADABLE),
            Some(&format!("reason={}", failure.as_word())),
        );
    }

    /// `model_import name=<ID か other> result=<語>`。起動のときに inbox のモデルの束を取り込んだ結果（D-4 の条件 1）
    pub(crate) fn record_model_import(&self, outcome: &crate::model_import::ImportOutcome) {
        let note = format!("name={} result={}", outcome.name, outcome.result.as_word());
        self.log.record_note(
            KIND_MODEL_IMPORT,
            0,
            self.lm_state_name(),
            None,
            Some(&note),
        );
    }

    /// `core_ai op=install|remove`。失敗なら `err` に理由の名前（`CORE_AI_FAILURE_*`）
    pub(crate) fn record_core_ai(
        &self,
        op: &'static str,
        failure: Option<pb::CoreAiFailure>,
        elapsed: Duration,
    ) {
        self.log.record_note(
            KIND_CORE_AI,
            u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX),
            self.lm_state_name(),
            failure.map(|f| f.as_str_name()),
            Some(&format!("op={op}")),
        );
    }

    pub(crate) fn record_lm_unload(&self, reason: UnloadReason) {
        let note = format!("reason={}", reason.as_word());
        self.log
            .record_note(KIND_LM_UNLOAD, 0, self.lm_state_name(), None, Some(&note));
    }

    /// 見回りのスレッドから 1 秒ごとに呼ぶ。アイドル解放の検出と、`stat`
    pub(crate) fn tick_diag(&self, now: Instant) {
        self.detect_idle_unload();
        self.detect_full_load();
        self.maybe_record_stat(now);
    }

    /// 読み込み済みだった LM が読み込まれていなくなっていたら `lm_unload reason=idle`
    /// （Stack の差し替えは `rebuild_stack` が `settings` で書く）
    fn detect_idle_unload(&self) {
        let loaded = self.stack().lm.as_ref().is_some_and(|lm| lm.is_loaded());
        if loaded {
            // 暖機のあとの要求で読み込めたときも、読み込みの印を消す（D-4 の条件 5。消すのは 1 回だけ）
            self.loading_mark.loaded();
        }
        let was = self.diag.lm_loaded.swap(loaded, Ordering::AcqRel);
        if was && !loaded {
            self.record_lm_unload(UnloadReason::Idle);
        }
    }

    /// 表のモデルの子の、全部の読み込みの決着が新しく出ていたら `lm_full_load`（1 つの決着につき 1 行）
    fn detect_full_load(&self) {
        let Some(event) = self.stack().lm.as_ref().and_then(|lm| lm.full_load()) else {
            return;
        };
        if self.diag.full_load_seq.swap(event.seq, Ordering::AcqRel) == event.seq {
            return;
        }
        let loaded = event.outcome == ikari_stack::LmFullLoadOutcome::Loaded;
        self.log.record_note(
            KIND_LM_FULL_LOAD,
            event.micros,
            event.outcome.word(),
            (!loaded).then_some(ERR_LM_FULL_LOAD_FAILED),
            None,
        );
    }

    /// 前回の `stat` から `STAT_INTERVAL` が経ち、要求があったときだけ `stat rss_kb= sessions=`
    fn maybe_record_stat(&self, now: Instant) {
        let requests = self.diag.requests.load(Ordering::Relaxed);
        {
            let mut last = lock_mutex(&self.diag.stat);
            if now.saturating_duration_since(last.0) < STAT_INTERVAL || requests == last.1 {
                return;
            }
            *last = (now, requests);
        }
        let sessions = lock_mutex(&self.sessions).len();
        let note = match crate::rss::rss_kb() {
            Some(rss) => format!("rss_kb={rss} sessions={sessions}"),
            None => format!("sessions={sessions}"),
        };
        self.log
            .record_note(KIND_STAT, 0, self.lm_state_name(), None, Some(&note));
    }

    /// Stack の差し替えで LM が替わった（読み込み済みだったものが捨てられる）ときの `lm_unload`
    pub(crate) fn note_stack_swap(&self, old: &Stack, new: &Stack) {
        let same = match (&old.lm, &new.lm) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same && old.lm.as_ref().is_some_and(|lm| lm.is_loaded()) {
            self.record_lm_unload(UnloadReason::Settings);
        }
        let loaded = new.lm.as_ref().is_some_and(|lm| lm.is_loaded());
        self.diag.lm_loaded.store(loaded, Ordering::Release);
        if !same {
            self.diag.full_load_seq.store(0, Ordering::Release);
        }
    }

    /// 前回の終わり方の行（`Engine::open` のあとの最初の行。ADR 0051 §5.1）。固定の語と数だけ
    pub(crate) fn note_prev_exit(&self, prev: &PrevExit) {
        let mut note = format!("exit={}", prev.exit.as_word());
        if let Some(sig) = prev.sig {
            note.push_str(&format!(" sig={sig}"));
        }
        if let Some(up_s) = prev.up_s {
            note.push_str(&format!(" up_s={up_s}"));
        }
        self.log
            .record_note(KIND_PREV_EXIT, 0, self.lm_state_name(), None, Some(&note));
    }

    /// 殻（engine-host）の出来事の行。`note` は固定の語と数だけ（ユーザーの文字を入れない）
    pub(crate) fn note_host(&self, note: &str) {
        self.log
            .record_note(KIND_HOST, 0, self.lm_state_name(), None, Some(note));
    }

    /// 接続の開始と終了の行（`connect conn=N`、`disconnect conn=N`。番号だけ。#398）
    pub(crate) fn note_connection(&self, kind: &'static str, conn: ConnectionId) {
        let note = format!("conn={}", conn.get());
        self.log
            .record_note(kind, 0, self.lm_state_name(), None, Some(&note));
    }

    /// `Engine` を閉じるとき、LM が読み込まれていたら `lm_unload reason=shutdown`
    pub(crate) fn note_shutdown(&self) {
        if self.stack().lm.as_ref().is_some_and(|lm| lm.is_loaded()) {
            self.record_lm_unload(UnloadReason::Shutdown);
        }
    }

    /// ワーカーが LM の読み込みを終えたときの `lm_load`（所要 us、失敗なら `err=lm_load_failed`）
    pub(crate) fn lm_load_line(
        log: &EngineLog,
        started: Instant,
        loaded: bool,
        device: ikari_stack::LmDevice,
        load_note: Option<&str>,
    ) {
        let micros = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
        // 失敗のときは装置を付けない（ADR 0061 §5.4）。GPU の扱いとデバイスの一覧（`load_note`。固定の語だけ。
        // GPU に載せたか、CPU に落ちたかの理由。ADR 0059 §2.3・§2.4）は、失敗のときにも付ける
        let dev = loaded.then(|| format!("dev={}", crate::convert::device_word(device)));
        let note = match (dev, load_note) {
            (Some(d), Some(n)) => Some(format!("{d} {n}")),
            (Some(d), None) => Some(d),
            (None, Some(n)) => Some(n.to_owned()),
            (None, None) => None,
        };
        log.record_note(
            KIND_LM_LOAD,
            micros,
            if loaded { "ready" } else { "failed" },
            (!loaded).then_some(ERR_LM_LOAD_FAILED),
            note.as_deref(),
        );
    }
}

// ---- panic の記録（ADR 0051 §5.1、§5.3）

/// panic の行を書く先（今のエンジンのログ）。エンジンを開き直しても hook は 1 つなので、差し替えられる場所を通す。
/// 弱い参照にして、エンジンが閉じたあとにログを生かし続けない
static PANIC_LOG: Mutex<Weak<EngineLog>> = Mutex::new(Weak::new());

/// panic の行の `thread` に書く語（スレッドの名前から決める。一覧の外は `other`）
const THREAD_MAIN: &str = "main";
const THREAD_OTHER: &str = "other";
const THREAD_WORDS: &[(&str, &str)] = &[
    ("main", THREAD_MAIN),
    ("ikari-log", "ikari-log"),
    ("ikari-prefetch", "prefetch"),
    ("ikari-lookahead", "lookahead"),
    ("ikari-janitor", "janitor"),
];

fn thread_word(name: &str) -> &'static str {
    THREAD_WORDS
        .iter()
        .find(|(raw, _)| *raw == name)
        .map_or(THREAD_OTHER, |(_, word)| word)
}

/// 今のエンジンのログを panic の行の書き先にする
pub(crate) fn set_panic_log(log: &Arc<EngineLog>) {
    *PANIC_LOG.lock().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(log);
}

/// panic の行を 1 行書く。キューに入れるだけ（hook の中でディスクに触らない）。
/// hook は panic の最中に呼ばれるので、ロックは待たない
fn record_panic(thread: &str, loc: &str) {
    let Ok(slot) = PANIC_LOG.try_lock() else {
        return;
    };
    if let Some(log) = slot.upgrade() {
        write_panic_line(&log, thread, loc);
    }
}

pub(crate) fn write_panic_line(log: &EngineLog, thread: &str, loc: &str) {
    let note = format!(
        "thread={} loc={}",
        thread_word(thread),
        diag_schema::loc_or_external(loc)
    );
    log.record_note(KIND_PANIC, 0, LM_UNKNOWN, None, Some(&note));
}

/// panic の行の `lm`（hook は LM の状態を知らない）
const LM_UNKNOWN: &str = "disabled";

/// 致命的なシグナルの処理と panic の hook を入れる。プロセスの入口（`ikari_engine_open`）から呼ぶ。
/// 2 回目以降は何もしない（エンジンを開き直しても 1 回だけ）。CLI とテストでは呼ばない
pub fn install_crash_handlers() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        ikari_runmark::install_signal_handlers();
        ikari_runmark::install_panic_hook(Box::new(record_panic));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_word_checks_charset_and_length() {
        assert_eq!(app_word("com.microsoft.VSCode"), "com.microsoft.VSCode");
        assert_eq!(app_word("net.my-app.X1"), "net.my-app.X1");
        assert_eq!(app_word(""), "none");
        assert_eq!(app_word("com.example.あ"), "invalid");
        assert_eq!(app_word("a b"), "invalid");
        assert_eq!(app_word("a=b"), "invalid");
        assert_eq!(
            app_word(&"a".repeat(MAX_BUNDLE_ID_BYTES)),
            "a".repeat(MAX_BUNDLE_ID_BYTES)
        );
        assert_eq!(app_word(&"a".repeat(MAX_BUNDLE_ID_BYTES + 1)), "invalid");
    }

    #[test]
    fn app_word_writes_only_known_exe_names() {
        // 知っている名前は、表の綴りで書く（大文字小文字は問わない）
        assert_eq!(app_word("notepad.exe"), "notepad.exe");
        assert_eq!(app_word("Notepad.EXE"), "notepad.exe");
        assert_eq!(app_word("Code.exe"), "code.exe");
        assert_eq!(app_word("notepad++.exe"), "notepad++.exe");
        // 知らない名前、細工した名前は other（利用者の語を書かない）
        assert_eq!(app_word("taro-diary.exe"), "other");
        assert_eq!(app_word("my app.exe"), "other");
        assert_eq!(app_word("日記.exe"), "other");
        assert_eq!(app_word(&format!("{}.exe", "a".repeat(500))), "other");
        assert_eq!(app_word(".exe"), "other");
        // 拡張子のない名前は Bundle ID の規則のまま
        assert_eq!(app_word("notepad"), "notepad");
    }

    #[test]
    fn known_exe_names_are_lowercase_and_unique() {
        for name in KNOWN_EXE_NAMES {
            assert_eq!(*name, name.to_ascii_lowercase());
            assert!(is_exe_name(name), "{name}");
        }
        let mut sorted = KNOWN_EXE_NAMES.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), KNOWN_EXE_NAMES.len(), "重複なし");
    }

    #[test]
    fn rewriter_note_lists_unique_names_in_order() {
        let r = |name| CandidateOrigin::Rewriter { name, format: 0 };
        let origins = [
            CandidateOrigin::Dictionary,
            r("postal"),
            r("date"),
            r("postal"),
        ];
        assert_eq!(
            rewriter_note(origins.iter()).as_deref(),
            Some("rw=postal,date")
        );
        assert_eq!(rewriter_note([CandidateOrigin::Katakana].iter()), None);
    }
}
