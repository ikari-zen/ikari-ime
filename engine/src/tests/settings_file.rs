//! 設定ファイルを読めないときも既定値で続け、理由の種類だけをログに残す（ADR 0073 §5）

use super::*;

/// 既定と違うことが、開いたエンジンから分かる設定（待つ長さ）
const CUSTOM: &str = "engine.convert_wait_ms\t0\n";

fn open_with_settings(tag: &str, place: impl FnOnce(&Path)) -> (Engine, PathBuf) {
    let dir = temp_dir(tag);
    let dict = UserDir::new(&dir).dict_dir();
    std::fs::create_dir_all(&dict).unwrap();
    for entry in std::fs::read_dir(fixture_dict_dir()).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), dict.join(entry.file_name())).unwrap();
    }
    place(&dir.join(settings::SETTINGS_FILE_NAME));
    let engine = Engine::open_with(
        &EngineConfig {
            data_dir: dir.to_string_lossy().into_owned(),
            enable_lm: false,
            idle_unload_secs: 300,
        },
        &LmHostChoice::InProcess,
    )
    .expect("open");
    (engine, dir)
}

fn settings_lines(e: &Engine, dir: &Path) -> Vec<String> {
    e.inner.log.flush_for_test();
    std::fs::read_to_string(dir.join("logs").join("engine.log"))
        .unwrap_or_default()
        .lines()
        .filter(|l| l.split_whitespace().nth(1) == Some("settings"))
        .map(str::to_owned)
        .collect()
}

fn assert_defaults_with_one_line(tag: &str, reason: &str, place: impl FnOnce(&Path)) {
    let (e, dir) = open_with_settings(tag, place);
    assert_eq!(e.inner.convert_wait, DEFAULT_CONVERT_WAIT, "{tag}");
    let lines = settings_lines(&e, &dir);
    assert_eq!(lines.len(), 1, "{tag}: {lines:?}");
    assert!(
        lines[0].ends_with(&format!("err=settings_unreadable reason={reason}")),
        "{}",
        lines[0]
    );
    begin(&e, 1, false);
    assert!(!convert(&e, 1, "この", 1).candidates.is_empty(), "{tag}");
    drop(e);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn readable_or_missing_settings_write_no_line() {
    let (e, dir) = open_with_settings("settings-ok", |p| std::fs::write(p, CUSTOM).unwrap());
    assert_eq!(e.inner.convert_wait, Duration::ZERO);
    assert!(settings_lines(&e, &dir).is_empty());
    drop(e);
    let _ = std::fs::remove_dir_all(dir);

    let (e, dir) = open_with_settings("settings-none", |_| {});
    assert_eq!(e.inner.convert_wait, DEFAULT_CONVERT_WAIT);
    assert!(settings_lines(&e, &dir).is_empty());
    drop(e);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn oversized_settings_use_defaults() {
    assert_defaults_with_one_line("settings-size", "too_large", |p| {
        let limit = usize::try_from(ikari_textfile::MAX_SETTINGS_FILE_BYTES).unwrap();
        std::fs::write(p, format!("{CUSTOM}#{}", "x".repeat(limit))).unwrap();
    });
}

#[test]
fn non_utf8_settings_use_defaults() {
    assert_defaults_with_one_line("settings-utf8", "not_utf8", |p| {
        std::fs::write(p, [CUSTOM.as_bytes(), &[0xff, 0xfe]].concat()).unwrap();
    });
}

#[test]
fn a_folder_in_place_of_settings_uses_defaults() {
    // Windows はフォルダを開くと PermissionDenied を返す（動作は同じで、ログの理由の語だけ違う）。
    let reason = if cfg!(windows) {
        "permission_denied"
    } else {
        "not_regular_file"
    };
    assert_defaults_with_one_line("settings-dir", reason, |p| {
        std::fs::create_dir(p).unwrap();
    });
}

#[cfg(unix)]
#[test]
fn only_a_regular_settings_file_is_read() {
    assert_defaults_with_one_line("settings-regular", "not_regular_file", |p| {
        let other = p.with_file_name("other.tsv");
        std::fs::write(&other, CUSTOM).unwrap();
        std::os::unix::fs::symlink(&other, p).unwrap();
    });
}
