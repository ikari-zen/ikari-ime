//! エンジンを開けなかったときも、panic の記録が固定の語と場所だけになること（ADR 0051 §5.3、#763）。
//! hook はプロセスで 1 つなので、子のプロセス（このテスト自身）で確かめる。

use std::process::Command;
use std::ptr;
use std::time::Duration;

use ikari_engine_ffi::ikari_engine_open;
use ikari_runmark::PRINTS_PANIC_MESSAGE;
use ikari_testtime::TestChild;

const CHILD_ENV: &str = "IKARI_TEST_PANIC_OUTPUT_CHILD";
const MESSAGE: &str = "panic text for the test";
/// 子を待つ上限
const CHILD_LIMIT: Duration = Duration::from_secs(30);

/// 子の本体（親から起動されたときだけ動く）
#[test]
fn child_entry() {
    if std::env::var_os(CHILD_ENV).is_none() {
        return;
    }
    // 空の設定なので開けない
    assert!(unsafe { ikari_engine_open(ptr::null(), 0, ptr::null_mut()) }.is_null());
    let _ = std::thread::spawn(|| panic!("{MESSAGE}")).join();
}

#[test]
fn panic_after_a_failed_open_goes_through_the_hook() {
    let output = TestChild::spawn(
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "child_entry", "--nocapture"])
            .env(CHILD_ENV, "1"),
        CHILD_LIMIT,
    )
    .output();
    assert!(output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let line = stderr
        .lines()
        .find(|l| l.starts_with("ikari: panic thread=other loc="))
        .unwrap_or_else(|| panic!("{stderr}"));
    assert!(!line.contains(MESSAGE), "{line}");
    // 文面は標準エラーのどこにも出ない（`--workspace` のテストでは feature がまとめられ、開発用のビルドになりうる）
    assert!(
        PRINTS_PANIC_MESSAGE || !stderr.contains(MESSAGE),
        "{stderr}"
    );
}
