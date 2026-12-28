//! 常駐のエンジンの起動と終了の手順（ADR 0040 §2.2、§7 の W5-a）。OS に依存しない（Mac でテストする）。
//!
//! macOS の `IkariEngineService`（`main.swift`）に相当する。`main` は、ここの関数を呼んで、`cfg(windows)` の
//! 部分（パイプの受け口、Ctrl+C の受け取り）をつなぐだけ。判断の置き場所: Rust。判断は engine。ここは起動と配線だけ。
//!
//! - データのディレクトリ: 製品のビルドは OS の既知のフォルダ（LocalAppData）の下の `ikari-ime` 固定（環境変数は読まない。`--data-dir` も `IKARI_USER_DIR` も読まない）。開発用の `dev-knobs` のビルドだけ、`--data-dir`（ADR 0068 §3）、`IKARI_USER_DIR`、既知のフォルダの下の `ikari-ime` の順（`UserDir::resolve_with`）。
//!   辞書は `<データ>/dict/`、モデルは `<データ>/models/`、ログは `<データ>/logs/`、設定は `<データ>/settings.tsv`
//!   （どれも `Engine::open` が決める配置。ここでは別の場所を持たない）。
//! - 二重起動の防止: 起動の最初に `engine.lock`（`EngineLock`）を試しに取る（`start`。取れたらすぐ放す。ロックは
//!   `Engine::open` が取り直す）。取れなければ、すでに動いているとして静かに終わる（終了コード 0）。
//!   試しのあとの隙は、パイプの `FILE_FLAG_FIRST_PIPE_INSTANCE` が受ける（後から来た方はパイプを作れずに終わる）。
//! - 開けないとき（辞書がないなど。ADR 0062 §5.4 の決定 1、#414）: 終わらずに常駐する。理由は標準エラーと
//!   `logs/start-failure.log` に書き（窓のない起動 `hide-console` では標準エラーが見えないため。同じ理由は繰り返さない）、
//!   要求には `ENGINE_NOT_READY` を返し、間隔（`slot::REOPEN_INTERVAL`）をおいた次の要求で開き直す（`slot`）。
//!   終了コード 2 で終わるのは、データのディレクトリが決まらない・作れない、ロックを試せない、受け口を作れないとき。
//! - 終了: 受け付けを止め、残りの接続を閉じ、エンジンを閉じる（学習の保存）。ロックはエンジンが持つので、
//!   エンジンを落とすと手放される。

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ikari_core::user::{UserDir, create_private_dir_all};
use ikari_engine::{Engine, EngineConfig, EngineError, EngineLock, LockError, SETTINGS_FILE_NAME};
use ikari_pipe::peer::NameHolder;
use ikari_pipe::{Listener, Shutdown};
use ikari_shell_core::settings::SettingsStore;

use crate::serve;
use crate::settings_pipe::{SettingsHost, serve_settings};
use crate::slot::{EngineSlot, REOPEN_INTERVAL};

/// 正常な終了、または、すでに別のエンジンが動いている
pub const EXIT_OK: u8 = 0;
/// 非 Windows で起動した
pub const EXIT_UNSUPPORTED: u8 = 1;
/// 起動できない（データのディレクトリが決まらない・作れない、受け口を作れない、など）。
/// エンジンを開けない（辞書がない、など）だけでは終わらない（常駐する。`slot`）
pub const EXIT_START_FAILED: u8 = 2;
/// 引数が不正（`sysexits.h` の `EX_USAGE`）
pub const EXIT_USAGE: u8 = 64;
/// 高い権限で起動された。何もせずに終わる（`sysexits.h` の `EX_NOPERM`。ADR 0067 §4.3）
pub const EXIT_ELEVATED: u8 = 77;

/// 引数の名前。**開発用のビルド（`dev-knobs`）だけ**。製品は受けない（未知の引数として断る。ADR 0068 §3）
#[cfg(feature = "dev-knobs")]
pub const ARG_DATA_DIR: &str = "--data-dir";
/// 起動の失敗を残すファイル（`<データ>/logs/`）。窓のない起動で標準エラーが見えないため。最後の 1 回分だけ持つ
pub const START_FAILURE_LOG: &str = "start-failure.log";
/// ログのディレクトリ名（`engine.log` と同じ場所。`ikari_engine` の `LOG_DIR_NAME` は非公開）
const LOGS_DIR_NAME: &str = "logs";
/// 非 Windows で出す文
pub const UNSUPPORTED_MESSAGE: &str = "ikari-engine: Windows 専用です";
/// `SetDefaultDllDirectories` に渡す DLL 探索の範囲（ADR 0067 §4.4: system32 と自分の exe のフォルダだけ）。
/// `LOAD_LIBRARY_SEARCH_APPLICATION_DIR` (0x200) | `LOAD_LIBRARY_SEARCH_SYSTEM32` (0x800)。
pub const DLL_SEARCH_FLAGS: u32 = 0x0000_0200 | 0x0000_0800;

/// 以後の DLL の読み込みを system32 と自分のフォルダに限る（ADR 0067 §4.4）。
/// 起動の最初（ほかの処理や DLL の読み込みの前）に呼ぶ。Windows 以外では何もしない。
#[allow(unsafe_code)]
pub fn restrict_dll_search() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::LibraryLoader::{
            LOAD_LIBRARY_SEARCH_APPLICATION_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
            SetDefaultDllDirectories,
        };
        const _: () = assert!(
            DLL_SEARCH_FLAGS
                == (LOAD_LIBRARY_SEARCH_APPLICATION_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32)
        );
        // SAFETY: 引数は定数のフラグの組み合わせ。失敗しても既定の探索のまま続ける
        unsafe { SetDefaultDllDirectories(DLL_SEARCH_FLAGS) };
    }
}
/// LM のモデルが置かれていれば、使うかは設定の `engine.lm` が決める。Windows の既定は LM なし（ADR 0040 §2.6）
const ENABLE_LM_DEFAULT: bool = false;
/// 使われないモデルを手放すまでの秒数（macOS の `IkariEngineService` と同じ）
const IDLE_UNLOAD_SECS: u32 = 300;

/// 起動の引数
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// データのディレクトリの明示の指定（開発用のビルド `dev-knobs` だけが受ける。製品では常に `None`）
    pub data_dir: Option<PathBuf>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum UsageError {
    /// 値の要る引数に値がない
    MissingValue(&'static str),
    Unknown(String),
}

impl fmt::Display for UsageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UsageError::MissingValue(name) => write!(f, "{name} needs a value"),
            UsageError::Unknown(arg) => write!(f, "unknown argument: {arg}"),
        }
    }
}

/// `args` は、実行ファイルの名前を除いたもの。
///
/// 製品のビルドは、引数を 1 つも受けない（`--data-dir` も未知の引数。ADR 0068 §3）。
#[cfg(not(feature = "dev-knobs"))]
pub fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Options, UsageError> {
    match args.into_iter().next() {
        Some(arg) => Err(UsageError::Unknown(arg)),
        None => Ok(Options::default()),
    }
}

/// `args` は、実行ファイルの名前を除いたもの。開発用のビルド（`dev-knobs`）は `--data-dir` を受ける。
#[cfg(feature = "dev-knobs")]
pub fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Options, UsageError> {
    let mut options = Options::default();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            ARG_DATA_DIR => {
                let value = args.next().ok_or(UsageError::MissingValue(ARG_DATA_DIR))?;
                options.data_dir = Some(PathBuf::from(value));
            }
            _ => return Err(UsageError::Unknown(arg)),
        }
    }
    Ok(options)
}

/// 自分のトークンの整合性のレベル（`own_rid`。取れなければ `None`）から、起動してよいかを決める。
/// 高い権限（管理者として実行など）なら、何もせずに終わる（ふつうの権限の TIP の相手になるのを防ぐ。ADR 0067 §4.3）。
/// 取れないときも終わる（安全な側）。`Err` は、ログに出す固定の語。
pub fn check_launch(own_rid: Option<u32>) -> Result<(), &'static str> {
    ikari_pipe::elevation::check_self(own_rid).map_err(|refusal| refusal.as_str())
}

/// 起動できなかった理由。
#[derive(Debug)]
pub enum StartError {
    /// データのディレクトリが決まらない（既知のフォルダが取れない・ローカルの絶対パスでない、など）
    NoDataDir,
    /// 別のエンジンが `engine.lock` を持っている。失敗ではなく、静かに終わる
    AlreadyRunning,
    /// 開けない（辞書がない、ディレクトリを作れない、受け口を作れない、など）。理由の文
    Failed(String),
}

impl StartError {
    pub fn exit_code(&self) -> u8 {
        match self {
            StartError::AlreadyRunning => EXIT_OK,
            StartError::NoDataDir | StartError::Failed(_) => EXIT_START_FAILED,
        }
    }
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            #[cfg(feature = "dev-knobs")]
            StartError::NoDataDir => write!(
                f,
                "cannot decide the data directory (set {} or pass {ARG_DATA_DIR})",
                ikari_core::user::USER_DIR_ENV
            ),
            #[cfg(not(feature = "dev-knobs"))]
            StartError::NoDataDir => write!(f, "cannot decide the data directory"),
            StartError::AlreadyRunning => write!(f, "another engine is already running"),
            StartError::Failed(reason) => write!(f, "{reason}"),
        }
    }
}

/// データのディレクトリを決める（`UserDir::resolve`。引数、`IKARI_USER_DIR`、既知のフォルダの下の `ikari-ime` の順）。
/// 環境と OS を差し込む `resolve_with` は、`HostOs` が `ikari_core::user` から出ていないので使えない
/// （各分岐は core のテストが見ている）。
pub fn resolve_data_dir(explicit: Option<&Path>) -> Result<UserDir, StartError> {
    UserDir::resolve(explicit).ok_or(StartError::NoDataDir)
}

/// `Engine::open` に渡す設定。辞書、モデル、設定、ログの場所は、データのディレクトリから `Engine::open` が決める。
pub fn engine_config(dir: &UserDir) -> EngineConfig {
    EngineConfig {
        data_dir: dir.root().to_string_lossy().into_owned(),
        enable_lm: ENABLE_LM_DEFAULT,
        idle_unload_secs: IDLE_UNLOAD_SECS,
    }
}

/// エンジンの置き場所（まだ開いていないかもしれない）と、設定画面の口。
pub struct Started {
    pub engine: Arc<EngineSlot>,
    pub settings: SettingsHost,
}

/// データのディレクトリを（なければ）作り、別のエンジンが動いていないことを確かめ、エンジンの置き場所を作る。
/// エンジンはまだ開かない（`Started::engine` の `open_now` で開く。開けなくても常駐する）。
pub fn start(dir: &UserDir) -> Result<Started, StartError> {
    start_with(dir, REOPEN_INTERVAL)
}

/// `start` と同じ。開き直しの間隔を渡す（テストは 0 にする）。
pub fn start_with(dir: &UserDir, reopen_interval: Duration) -> Result<Started, StartError> {
    create_private_dir_all(dir.root())
        .map_err(|e| StartError::Failed(format!("cannot create the data directory: {e}")))?;
    ensure_not_running(dir)?;
    let engine = Arc::new(EngineSlot::new(opener(dir.clone()), reopen_interval));
    let (store, _issues) = SettingsStore::open(dir.root().join(SETTINGS_FILE_NAME));
    let settings = SettingsHost::new(Arc::clone(&engine), store, env!("CARGO_PKG_VERSION"));
    Ok(Started { engine, settings })
}

/// `engine.lock` を試しに取って、すぐ放す。取れなければ `AlreadyRunning`
fn ensure_not_running(dir: &UserDir) -> Result<(), StartError> {
    match EngineLock::acquire(dir.root()) {
        Ok(lock) => {
            drop(lock);
            Ok(())
        }
        Err(LockError::Held) => Err(StartError::AlreadyRunning),
        Err(e) => Err(StartError::Failed(format!(
            "cannot check the engine lock: {e}"
        ))),
    }
}

/// エンジンを開く（ロックを取る）。
pub fn open_engine(dir: &UserDir) -> Result<Engine, StartError> {
    Engine::open(&engine_config(dir)).map_err(|e| classify_open_error(&e))
}

/// `EngineSlot` に渡す開く手段。開けなかった理由は、前と違うときだけ書く（開き直しのたびに同じ行を出さない）。
/// ロックを別のプロセスが持っているとき（試しのあとに取られた）は書かない（静かに待つ。macOS と同じ）。
fn opener(dir: UserDir) -> crate::slot::OpenEngine {
    let mut last_failure: Option<String> = None;
    Box::new(move || match open_engine(&dir) {
        Ok(engine) => {
            last_failure = None;
            Some(engine)
        }
        Err(e) => {
            let reason = e.to_string();
            if !matches!(e, StartError::AlreadyRunning) && last_failure.as_ref() != Some(&reason) {
                eprintln!("ikari-engine: {e}");
                record_failure(&dir, &e);
                last_failure = Some(reason);
            }
            None
        }
    })
}

/// ロックを取れなかった（別のエンジンが動いている）かどうかで、失敗と見分ける。
/// `Engine::open` は理由を文で返すので、`LockError::Held` の文で見分ける（エンジンの型は変えない）。
fn classify_open_error(error: &EngineError) -> StartError {
    match error {
        EngineError::Open(message) if message.contains(&LockError::Held.to_string()) => {
            StartError::AlreadyRunning
        }
        other => StartError::Failed(format!("cannot open the engine: {other}")),
    }
}

/// 失敗を `logs/start-failure.log` に書く（最後の 1 回分。時刻は UNIX 秒。常駐の間に開けたあとも消さない）。`AlreadyRunning` は何も書かない。
/// 書けなくても、起動の失敗の扱いは変えない。書くのは固定の語と、エンジンが返した理由の文だけ
/// （入力の内容は、この時点では持っていない）。
pub fn record_failure(dir: &UserDir, error: &StartError) {
    if matches!(error, StartError::AlreadyRunning) {
        return;
    }
    let logs = dir.root().join(LOGS_DIR_NAME);
    if create_private_dir_all(&logs).is_err() {
        return;
    }
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let _ = fs::write(
        logs.join(START_FAILURE_LOG),
        format!("unix_time={secs} engine-host start failed: {error}\n"),
    );
}

/// 止める合図を送る側（Ctrl+C の受け取りなど、別のスレッドから呼べる）。
#[derive(Clone)]
pub struct StopHandle(Sender<Event>);

impl StopHandle {
    /// 止めるよう頼む。すでに止まっていれば何も起きない。
    pub fn stop(&self) {
        let _ = self.0.send(Event::Stop);
    }
}

enum Event {
    Stop,
    /// 受け付けのスレッドが終わった（受け口が閉じた、または失敗した）
    Ended,
}

/// `run_host` が止まる合図を待つ側。
pub struct StopWait {
    tx: Sender<Event>,
    rx: Receiver<Event>,
}

impl StopWait {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self { tx, rx }
    }

    pub fn handle(&self) -> StopHandle {
        StopHandle(self.tx.clone())
    }
}

#[cfg(test)]
impl StopWait {
    /// 止める合図が届いているか（テスト用。届いていれば取り出す）
    pub(crate) fn try_recv_stop(&self) -> bool {
        matches!(self.rx.try_recv(), Ok(Event::Stop))
    }
}

impl Default for StopWait {
    fn default() -> Self {
        Self::new()
    }
}

/// エンジン用と設定画面用の 2 つの受け口を別のスレッドで受け付け、止まるまで待つ。
///
/// 止まるのは、`StopHandle::stop` が呼ばれたとき、または、どちらかの受け付けが終わったとき
/// （片方が止まったまま動き続けない）。止まったら、`stoppers`（受け口を閉じる手段）を呼び、両方のスレッドを待つ。
/// 戻るとき、`started` が持つ `Engine` の参照は、ここで作ったものも含めてすべて落ちている
/// （学習の保存とロックの解放が済む）。受け付けのどちらかが失敗していれば、その最初のエラーを返す。
pub fn run_host<E, S>(
    engine_listener: E,
    settings_listener: S,
    started: Started,
    stoppers: &[Arc<dyn Shutdown>],
    stop: StopWait,
) -> io::Result<()>
where
    E: Listener + 'static,
    S: Listener + 'static,
{
    let Started { engine, settings } = started;
    let engine_thread = spawn_accept("ikari-engine-pipe", &stop.tx, move || {
        serve(engine_listener, engine)
    })?;
    let settings_thread = match spawn_accept("ikari-settings-pipe", &stop.tx, move || {
        serve_settings(settings_listener, settings)
    }) {
        Ok(thread) => thread,
        Err(e) => {
            close_all(stoppers);
            let _ = join(engine_thread);
            return Err(e);
        }
    };

    // 最初の合図（止める、または受け付けが終わった）を待つ。送り手が全部なくなることはない（`stop.tx` を持つ）
    let _ = stop.rx.recv();
    close_all(stoppers);
    let engine_result = join(engine_thread);
    let settings_result = join(settings_thread);
    engine_result.and(settings_result)
}

fn close_all(stoppers: &[Arc<dyn Shutdown>]) {
    for stopper in stoppers {
        stopper.shutdown();
    }
}

fn spawn_accept(
    name: &str,
    tx: &Sender<Event>,
    serve: impl FnOnce() -> io::Result<()> + Send + 'static,
) -> io::Result<JoinHandle<io::Result<()>>> {
    let tx = tx.clone();
    thread::Builder::new().name(name.to_owned()).spawn(move || {
        let result = serve();
        let _ = tx.send(Event::Ended);
        result
    })
}

fn join(thread: JoinHandle<io::Result<()>>) -> io::Result<()> {
    thread
        .join()
        .unwrap_or_else(|_| Err(io::Error::other("an accept thread panicked")))
}

/// 受け口を作れなかった理由。2 つの名前をいまだれが持っているか（固定の語）を添える（ADR 0068 §7）。
/// `retrying` は、このあと作り直すとき。
pub fn bind_failure(
    retrying: bool,
    engine: NameHolder,
    settings: NameHolder,
    error: &io::Error,
) -> StartError {
    let retry = if retrying { " (retrying)" } else { "" };
    StartError::Failed(format!(
        "cannot create the pipes{retry} [name holders: engine={}, settings={}]: {error}",
        engine.as_str(),
        settings.as_str()
    ))
}

/// 受け口を作れなかったときの、作り直しの回数の上限（最初の 1 回を含む）。名前をほかのプロセスが先に使っていても、
/// すぐには終わらず、空くのを待つ。暫定（計測なしの仮置き）
pub const BIND_ATTEMPTS: u32 = 30;
/// 作り直しの間隔（暫定。計測なしの仮置き）
pub const BIND_RETRY_INTERVAL: Duration = Duration::from_secs(1);

/// `attempt` を最大 `attempts` 回、`wait` をはさんで試す。成功したらその値を、全部失敗したら最後の失敗を返す。
/// `on_retry` は失敗のたびに（次の試みの前に）呼ばれる（記録用。回数は 1 から）。
pub fn retry_bind<T>(
    attempts: u32,
    mut wait: impl FnMut(),
    mut on_retry: impl FnMut(u32, &io::Error),
    mut attempt: impl FnMut() -> io::Result<T>,
) -> io::Result<T> {
    let attempts = attempts.max(1);
    let mut tried = 0;
    loop {
        match attempt() {
            Ok(value) => return Ok(value),
            Err(e) => {
                tried += 1;
                if tried >= attempts {
                    return Err(e);
                }
                on_retry(tried, &e);
                wait();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn bind_failure_names_the_holders_in_fixed_words() {
        let e = io::Error::from(io::ErrorKind::PermissionDenied);
        let text = bind_failure(true, NameHolder::OtherUser, NameHolder::Free, &e).to_string();
        assert!(text.contains("(retrying)"), "{text}");
        assert!(text.contains("engine=other-user, settings=free"), "{text}");
        let text = bind_failure(false, NameHolder::Unknown, NameHolder::SameUser, &e).to_string();
        assert!(!text.contains("retrying"), "{text}");
        assert!(
            text.contains("engine=unknown, settings=same-user"),
            "{text}"
        );
    }

    #[test]
    fn retry_bind_succeeds_after_failures() {
        let mut calls = 0;
        let mut waits = 0;
        let mut notes = Vec::new();
        let r = retry_bind(
            5,
            || waits += 1,
            |n, _| notes.push(n),
            || {
                calls += 1;
                if calls < 3 {
                    Err(io::Error::from(io::ErrorKind::PermissionDenied))
                } else {
                    Ok(calls)
                }
            },
        );
        assert_eq!(r.unwrap(), 3);
        assert_eq!((waits, notes), (2, vec![1, 2]));
    }

    #[test]
    fn retry_bind_gives_up_at_the_cap() {
        let mut calls = 0;
        let r: io::Result<()> = retry_bind(
            4,
            || {},
            |_, _| {},
            || {
                calls += 1;
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            },
        );
        assert!(r.is_err());
        assert_eq!(calls, 4);
        // 0 回と指定されても 1 回は試す
        let mut calls = 0;
        let _ = retry_bind(
            0,
            || {},
            |_, _| {},
            || -> io::Result<()> {
                calls += 1;
                Err(io::Error::from(io::ErrorKind::Other))
            },
        );
        assert_eq!(calls, 1);
    }

    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn launch_is_refused_when_elevated_or_unknown() {
        assert_eq!(check_launch(Some(0x2000)), Ok(()));
        assert_eq!(check_launch(Some(0x3000)), Err("self-elevated"));
        assert_eq!(check_launch(Some(0x4000)), Err("self-elevated"));
        assert_eq!(check_launch(None), Err("self-integrity-unknown"));
    }

    /// 製品のビルドは `--data-dir` を受けない（未知の引数。値の有無にも依らない）
    #[cfg(not(feature = "dev-knobs"))]
    #[test]
    fn product_build_rejects_the_data_dir_argument() {
        assert_eq!(parse_args(args(&[])), Ok(Options::default()));
        assert_eq!(
            parse_args(args(&["--data-dir", "/x"])),
            Err(UsageError::Unknown("--data-dir".into()))
        );
        assert_eq!(
            parse_args(args(&["--data-dir"])),
            Err(UsageError::Unknown("--data-dir".into()))
        );
        assert_eq!(
            parse_args(args(&["--nope"])),
            Err(UsageError::Unknown("--nope".into()))
        );
    }

    #[cfg(feature = "dev-knobs")]
    #[test]
    fn parses_the_data_dir_argument() {
        assert_eq!(parse_args(args(&[])), Ok(Options::default()));
        assert_eq!(
            parse_args(args(&["--data-dir", "/x"])),
            Ok(Options {
                data_dir: Some(PathBuf::from("/x"))
            })
        );
        assert_eq!(
            parse_args(args(&["--data-dir"])),
            Err(UsageError::MissingValue(ARG_DATA_DIR))
        );
        assert_eq!(
            parse_args(args(&["--nope"])),
            Err(UsageError::Unknown("--nope".into()))
        );
    }

    #[test]
    fn exit_codes_follow_the_kind_of_failure() {
        assert_eq!(StartError::AlreadyRunning.exit_code(), EXIT_OK);
        assert_eq!(StartError::NoDataDir.exit_code(), EXIT_START_FAILED);
        assert_eq!(
            StartError::Failed("x".into()).exit_code(),
            EXIT_START_FAILED
        );
    }

    #[test]
    fn dll_search_flags_allow_only_application_dir_and_system32() {
        // LOAD_LIBRARY_SEARCH_APPLICATION_DIR (0x200) | LOAD_LIBRARY_SEARCH_SYSTEM32 (0x800)
        assert_eq!(DLL_SEARCH_FLAGS, 0x0000_0200 | 0x0000_0800);
        // LOAD_LIBRARY_SEARCH_USER_DIRS (0x400) や DEFAULT_DIRS (0x1000) を含まない
        assert_eq!(DLL_SEARCH_FLAGS & !0x0000_0a00, 0);
        restrict_dll_search();
    }
}
