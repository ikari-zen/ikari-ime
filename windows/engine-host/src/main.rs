//! ikari-engine-host.exe: Windows の常駐のエンジン（ADR 0040 §2.2、§7 の W5-a）。
//!
//! 起動と終了の手順は `ikari_engine_host::run`（OS に依存しない。Mac でテストする）。ここは、`cfg(windows)` の
//! 部分（パイプの受け口、Ctrl+C の受け取り）をつなぐだけ。判断の置き場所: Rust。判断は engine。
//!
//! 起動の順（ADR 0062 §5.4 の決定 1）: 別のエンジンが動いていないことを確かめる → 候補窓を起動する → エンジンを
//! 開く（開けなくても終わらない）→ 受け口を作る → 受け付ける。
//!
//! 終了コード: 0 は正常、またはすでに別のエンジンが動いている。1 は非 Windows。2 は起動できない（エンジンを開けない
//! だけでは終わらない。`ENGINE_NOT_READY` を返して常駐する）。
//! 64 は引数の誤り。77 は高い権限で起動された（何もせずに終わる。ADR 0067 §4.3）。`hide-console` を付けたビルドは、コンソールの窓を出さない。

#![cfg_attr(all(windows, feature = "hide-console"), windows_subsystem = "windows")]

use std::process::ExitCode;

#[cfg(not(windows))]
fn main() -> ExitCode {
    eprintln!("{}", ikari_engine_host::run::UNSUPPORTED_MESSAGE);
    ExitCode::from(ikari_engine_host::run::EXIT_UNSUPPORTED)
}

#[cfg(windows)]
fn main() -> ExitCode {
    ExitCode::from(windows_main())
}

#[cfg(windows)]
fn windows_main() -> u8 {
    use std::sync::Arc;

    use ikari_engine_host::run::{
        BIND_ATTEMPTS, BIND_RETRY_INTERVAL, EXIT_ELEVATED, EXIT_OK, EXIT_START_FAILED, EXIT_USAGE,
        StartError, StopWait, bind_failure, check_launch, parse_args, record_failure,
        resolve_data_dir, restrict_dll_search, retry_bind, run_host, start,
    };
    use ikari_engine_host::settings_pipe::{bind_settings_listener, current_settings_pipe_name};
    use ikari_engine_host::{candidate_window, ctrl, endsession, stop_event};
    use ikari_pipe::Shutdown;
    use ikari_pipe::os::windows::{NamedPipeListener, current_pipe_name, name_holder};
    use ikari_pipe::peer::NameHolder;

    // 起動の最初に DLL の探索を固定する（ADR 0067 §4.4）
    restrict_dll_search();
    // 続けて、panic の hook と未処理の例外・コンソールの通知の処理を入れる（panic のメッセージを標準エラーに出さない。
    // 記録は場所とスレッドの語だけ。ADR 0051 §5.3、#807）。エンジンを開く前
    ikari_engine::install_crash_handlers();

    // 最初に確かめる（高い権限なら、引数もデータの場所も見ずに終わる。理由の語だけを出す。ADR 0067 §4.3）
    if let Err(reason) = check_launch(ikari_pipe::os::windows::current_integrity_rid()) {
        eprintln!("ikari-engine: refused to start ({reason})");
        return EXIT_ELEVATED;
    }

    let options = match parse_args(std::env::args().skip(1)) {
        Ok(options) => options,
        Err(e) => {
            eprintln!("ikari-engine: {e}");
            return EXIT_USAGE;
        }
    };
    let dir = match resolve_data_dir(options.data_dir.as_deref()) {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("ikari-engine: {e}");
            return e.exit_code();
        }
    };
    let started = match start(&dir) {
        Ok(started) => started,
        Err(e) => {
            // すでに動いているときは静かに終わる（何も出さない）
            if !matches!(e, StartError::AlreadyRunning) {
                eprintln!("ikari-engine: {e}");
                record_failure(&dir, &e);
            }
            return e.exit_code();
        }
    };

    // 候補窓は、エンジンを開く前に起動する（窓の寿命はこのプロセスにつなぎ、エンジンが開けたかどうかにつなげない）。
    // 終わるまで持つ
    let _candidate_window = candidate_window::launch();

    // 最初の 1 回を開く。開けなくても終わらない（理由は `start` の開く手段が書く。次の要求で開き直す）
    started.engine.open_now();

    // 最初の試みのあとで受け口を作る（つながってきた相手を、辞書を読む間に待たせない）
    // 作れなかったら（名前が使われている場合を含む。エラーの種類は見ない）、間隔をおいて作り直す（上限つき）。
    // 最初の失敗は、コンソールがない版でも残るよう記録する
    let failure = |retrying: bool, e: &std::io::Error| {
        let holder = |name: std::io::Result<String>| {
            name.map_or(NameHolder::Unknown, |name| name_holder(&name))
        };
        bind_failure(
            retrying,
            holder(current_pipe_name()),
            holder(current_settings_pipe_name()),
            e,
        )
    };
    let mut first_failure_recorded = false;
    let bound = retry_bind(
        BIND_ATTEMPTS,
        || std::thread::sleep(BIND_RETRY_INTERVAL),
        |n, e| {
            eprintln!("ikari-engine: cannot create the pipes (retry {n}): {e}");
            if !first_failure_recorded {
                first_failure_recorded = true;
                record_failure(&dir, &failure(true, e));
            }
        },
        || {
            NamedPipeListener::bind_current_user()
                .and_then(|engine| bind_settings_listener().map(|settings| (engine, settings)))
        },
    );
    let (engine_listener, settings_listener) = match bound {
        Ok(pair) => pair,
        Err(e) => {
            let e = failure(false, &e);
            eprintln!("ikari-engine: {e}");
            record_failure(&dir, &e);
            return EXIT_START_FAILED;
        }
    };
    let stoppers: Vec<Arc<dyn Shutdown>> = vec![
        Arc::new(engine_listener.closer()),
        Arc::new(settings_listener.closer()),
    ];

    let stop = StopWait::new();
    if let Err(e) = ctrl::install(stop.handle()) {
        // 受け取れなくても動く（プロセスの終了で止まる）
        eprintln!("ikari-engine: cannot install the Ctrl+C handler: {e}");
    }
    // 止める口（ADR 0068 §6.2）。作れなくても動く（口が無いだけ。理由は語だけ）
    if let Err(e) = stop_event::start(stop.handle()) {
        eprintln!("ikari-engine: no stop port ({})", e.as_str());
    }
    if cfg!(feature = "hide-console") {
        // コンソールがなく、制御イベントが届かない。ログオフ・シャットダウンは非表示の最上位ウィンドウで受ける（#372）
        if let Err(e) = endsession::spawn(Arc::downgrade(&started.engine)) {
            eprintln!("ikari-engine: cannot watch the session end: {e}");
        }
    }
    let result = run_host(engine_listener, settings_listener, started, &stoppers, stop);
    ctrl::mark_finished();
    match result {
        Ok(()) => EXIT_OK,
        Err(e) => {
            eprintln!("ikari-engine: the pipe server stopped: {e}");
            EXIT_START_FAILED
        }
    }
}
