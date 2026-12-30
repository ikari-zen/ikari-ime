//! `Shell` を作る（設定と資源の場所、トランスポート、時計）。
//!
//! - 設定: `<プロファイル>\AppData\Local\ikari-ime\settings.tsv`（開発用の口の feature があるビルドは、環境変数で指定した場所）。`core::user::UserDir` と同じ決め方を、
//!   DLL に `ikari-core`（辞書など）を入れないために、ここで繰り返す。場所が決められなければ空の設定（既定値）で動く。
//! - 資源（キー割り当ての表など）: DLL と同じ場所の `resources`（`deploy::resources_dir`）。DLL は版ごとのフォルダ
//!   `<インストール先>\tip\<版>\` に置くので、資源も版ごとに分かれる（ADR 0063 §3 の 1）。

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::Arc;

use ikari_shell_core::{SettingsSource, Shell, ShellConfig, SystemClock};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::TOKEN_QUERY;
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::GetUserProfileDirectoryW;
use windows::core::PWSTR;

use super::connector::PipeConnector;
use super::{dll, log, process_facts};
use crate::activation::Activation;
use crate::deploy;
use crate::latency::{self, Meter};
use crate::transport::{DownSink, PipeTransport};

/// `core::user::dir` の `USER_DIR_ENV`・`APP_DIR_NAME` と同じ値
#[cfg(feature = "dev-knobs")]
const USER_DIR_ENV: &str = "IKARI_USER_DIR";
const APP_DIR_NAME: &str = "ikari-ime";
/// プロファイルのフォルダの下の既定の場所
const LOCAL_APP_DATA_SUFFIX: &str = r"AppData\Local";
/// `engine::SETTINGS_FILE_NAME` と同じ値
const SETTINGS_FILE_NAME: &str = "settings.tsv";
/// パスの上限（UTF-16。長いパスを含む）
pub(super) const MAX_LONG_PATH: usize = 32_768;
/// 最初に読むパスのバッファ
pub(super) const INITIAL_PATH_LEN: usize = 260;

#[cfg(feature = "dev-knobs")]
fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

pub fn user_dir() -> Option<PathBuf> {
    // 環境変数による置き場所の指定は、開発用の口（feature `dev-knobs`）のビルドだけ
    #[cfg(feature = "dev-knobs")]
    if let Some(dir) = env_dir(USER_DIR_ENV) {
        return Some(dir);
    }
    // 環境変数は読まず、トークンのプロファイルのフォルダから取る。ローカルの絶対パスでなければ使わない
    local_app_data()
        .filter(|local| deploy::is_local_absolute_dir(local))
        .map(|local| local.join(APP_DIR_NAME))
}

/// このプロセスのトークンのプロファイルのフォルダ（`GetUserProfileDirectoryW`）の下の `AppData\Local`。
/// 環境に左右されない方法で決める。`core/src/user/dir.rs` の `known_folder::local_app_data` と同じ式
/// （エンジンと TIP は同じ場所を指す。TIP は core を依存に持たないので、ここで繰り返す）。
fn local_app_data() -> Option<PathBuf> {
    let mut token = HANDLE::default();
    // SAFETY: 出力先は自分の変数。成功したら下で必ず CloseHandle する
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }.ok()?;
    let profile = profile_dir(token);
    // SAFETY: OpenProcessToken が返したハンドルを 1 回だけ閉じる
    let _ = unsafe { CloseHandle(token) };
    Some(profile?.join(LOCAL_APP_DATA_SUFFIX))
}

fn profile_dir(token: HANDLE) -> Option<PathBuf> {
    let mut buffer = vec![0u16; INITIAL_PATH_LEN];
    loop {
        let mut len = buffer.len() as u32;
        // SAFETY: `buffer` は `len`（UTF-16 の単位数）だけ書ける。足りないときは必要な長さが `len` に返る
        let result =
            unsafe { GetUserProfileDirectoryW(token, Some(PWSTR(buffer.as_mut_ptr())), &mut len) };
        if result.is_ok() {
            // 成功のときの `len` は終端の NUL を含む
            let n = (len as usize).saturating_sub(1).min(buffer.len());
            return Some(PathBuf::from(OsString::from_wide(&buffer[..n])));
        }
        if len as usize <= buffer.len() || len as usize > MAX_LONG_PATH {
            return None;
        }
        buffer.resize(len as usize, 0);
    }
}

/// `module` の実行ファイルのパス（`None` は今のプロセスの exe）。
pub fn module_file(module: Option<windows::Win32::Foundation::HMODULE>) -> Option<PathBuf> {
    let mut buffer = vec![0u16; INITIAL_PATH_LEN];
    loop {
        // SAFETY: `module` は自分の DLL のハンドルか `None`（今のプロセスの exe）。`buffer` は書ける長さを渡す
        let written = unsafe { GetModuleFileNameW(module, &mut buffer) } as usize;
        if written == 0 {
            return None;
        }
        if written < buffer.len() {
            return Some(PathBuf::from(OsString::from_wide(&buffer[..written])));
        }
        if buffer.len() >= MAX_LONG_PATH {
            return None;
        }
        buffer.resize((buffer.len() * 2).min(MAX_LONG_PATH), 0);
    }
}

/// 入力先のアプリの名前（`ShellEvent::Activate` の `bundle_id`。実行ファイルの名前。取れなければ空）。
pub fn client_name() -> String {
    module_file(None)
        .and_then(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_default()
}

fn resources_dir() -> PathBuf {
    dll::module()
        .and_then(|module| module_file(Some(module)))
        .and_then(|path| deploy::resources_dir(&path))
        .unwrap_or_default()
}

/// このプロセスの往復時間の測定（S1。オンかは最初に呼んだときに決める。既定はオフ。`latency`）
pub fn meter() -> &'static Arc<Meter> {
    latency::global(user_dir)
}

/// このプロセスでの動き方（種類は 1 回だけ決める。`process_facts::current_kind`）
pub fn activation() -> Activation {
    Activation::for_kind(process_facts::current_kind())
}

/// `Shell` を作る。作れなければ `None`（キーはすべてアプリに渡す）。
/// 素通しのプロセスでは作らない（設定の場所を決める前に戻る。ADR 0067 §5）。
pub fn create_shell() -> Option<Shell> {
    if !activation().shell {
        return None;
    }
    let settings = match user_dir() {
        Some(dir) => SettingsSource::File(dir.join(SETTINGS_FILE_NAME)),
        None => SettingsSource::Inline(String::new()),
    };
    let config = ShellConfig {
        shell_version: env!("CARGO_PKG_VERSION").to_owned(),
        settings,
        resources_dir: resources_dir(),
        // Windows の TIP は古い殻と新しいエンジンが共存する。エンジンを止めない（ADR 0064 §6.3、D4・D5）
        engine_owner: false,
    };
    let sink = DownSink::new();
    let transport =
        PipeTransport::new(PipeConnector, Arc::clone(&sink)).with_meter(Arc::clone(meter()));
    match Shell::new(config, Box::new(transport), Arc::new(SystemClock::new())) {
        Ok(shell) => {
            sink.bind(shell.engine());
            Some(shell)
        }
        Err(_) => {
            log::event("cannot create the shell");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 環境変数を変えても、データの場所は変わらない（エンジンの `core/src/user/dir.rs` の試験と同じ条件）
    #[test]
    fn the_data_location_ignores_environment_variables() {
        let before = local_app_data().expect("the profile folder");
        assert!(deploy::is_local_absolute_dir(&before));
        assert!(before.ends_with(LOCAL_APP_DATA_SUFFIX));
        // SAFETY: この crate のほかの試験は、この 2 つの変数を読まない
        unsafe {
            std::env::set_var("LOCALAPPDATA", r"D:\other");
            std::env::set_var("USERPROFILE", r"D:\other");
        }
        assert_eq!(local_app_data(), Some(before));
    }
}
