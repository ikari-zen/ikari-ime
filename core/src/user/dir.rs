//! ユーザーデータの置き場所（ADR 0002 §14, §21.1-8）。

use std::path::{Path, PathBuf};

/// データの置き場所を指す環境変数（開発用。feature `dev-knobs` のときだけ読む。製品のビルドには入れない）
#[cfg(feature = "dev-knobs")]
pub const USER_DIR_ENV: &str = "IKARI_USER_DIR";
pub const LEARNING_FILE_NAME: &str = "learning.tsv";
pub const PROFILE_FILE_NAME: &str = "profile.tsv";
pub const USER_DICT_FILE_NAME: &str = "user_dict.tsv";
pub const INGEST_SOURCES_FILE_NAME: &str = "ingest_sources.tsv";
pub const INGEST_PATHS_FILE_NAME: &str = "ingest_paths.tsv";
pub const INGEST_CANDIDATES_FILE_NAME: &str = "ingest_candidates.tsv";
/// エンジン（`ikari-engine`）が保持するロックのファイル名。CLI がエンジンの稼働を調べるのにも使う。
const ENGINE_LOCK_FILE_NAME: &str = "engine.lock";
/// インストールされた辞書（`system.dict` など）のサブディレクトリ名
const DICT_DIR_NAME: &str = "dict";

const APP_DIR_NAME: &str = "ikari-ime";
const MACOS_SUPPORT_DIR: &str = "Library/Application Support";
const XDG_DATA_FALLBACK: &str = ".local/share";

/// 既定の置き場所の決め方を選ぶ OS。Mac 上で他の OS の分岐をテストできるよう、引数で渡す。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostOs {
    Macos,
    Windows,
    /// macOS と Windows 以外（XDG に従う）
    Other,
}

impl HostOs {
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Macos
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Other
        }
    }
}

/// ユーザーデータのディレクトリ。ファイルの場所をここで一元化する。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserDir {
    root: PathBuf,
}

/// 既定の置き場所を決めるための環境の値。環境変数の読み出しと分けて、純粋関数でテストできるようにする。
#[derive(Clone, Debug, Default)]
pub struct UserDirEnv {
    pub ikari_user_dir: Option<PathBuf>,
    pub xdg_data_home: Option<PathBuf>,
    pub home: Option<PathBuf>,
    /// Windows の LocalAppData（Local。辞書が大きく、ローミングの同期に向かない。2026-11-12 ユーザー決定）。環境変数ではなく既知のフォルダから取る
    pub local_appdata: Option<PathBuf>,
}

impl UserDirEnv {
    pub fn from_process() -> Self {
        let get = |k: &str| {
            std::env::var_os(k)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        Self {
            #[cfg(feature = "dev-knobs")]
            ikari_user_dir: get(USER_DIR_ENV),
            #[cfg(not(feature = "dev-knobs"))]
            ikari_user_dir: None,
            xdg_data_home: get("XDG_DATA_HOME"),
            home: get("HOME"),
            local_appdata: local_appdata_from_os(),
        }
    }
}

/// Windows の `%LOCALAPPDATA%` の相当を、環境変数ではなく OS の既知のフォルダから取る。取れない・不正なら None。
/// Windows 以外は使わない（None）。
fn local_appdata_from_os() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        known_folder::local_app_data().filter(|p| is_local_absolute_dir(p))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// ドライブ文字つきの絶対パス（`C:\...`）だけを通す。UNC（`\\host\share`）、`\\?\`、`\\.\`、相対パスは断る。
/// 文字列で見るので、どの OS でも同じ結果になる。
pub fn is_local_absolute_dir(path: &Path) -> bool {
    let s = path.to_string_lossy();
    let b = s.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

#[cfg(windows)]
mod known_folder {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::TOKEN_QUERY;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows_sys::Win32::UI::Shell::GetUserProfileDirectoryW;

    /// プロファイルのフォルダの下の既定の場所（`\AppData\Local`）
    const LOCAL_APP_DATA_SUFFIX: &str = r"AppData\Local";
    /// 最初に読むパスのバッファ（UTF-16）
    const INITIAL_PATH_LEN: u32 = 260;
    /// パスの上限（UTF-16。長いパスを含む）
    const MAX_PATH_LEN: u32 = 32_768;

    /// このプロセスのトークンのプロファイルのフォルダ（`GetUserProfileDirectoryW`）の下の `AppData\Local`。
    /// 環境に左右されない方法で決める。`windows/tip/src/com/host.rs` の `local_app_data` と同じ式（エンジンと TIP は同じ場所を指す）。
    pub fn local_app_data() -> Option<PathBuf> {
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: 出力先は自分の変数。成功したら下で必ず CloseHandle する
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return None;
        }
        let profile = profile_dir(token);
        // SAFETY: OpenProcessToken が返したハンドルを 1 回だけ閉じる
        unsafe { CloseHandle(token) };
        Some(profile?.join(LOCAL_APP_DATA_SUFFIX))
    }

    fn profile_dir(token: HANDLE) -> Option<PathBuf> {
        let mut buffer = vec![0u16; INITIAL_PATH_LEN as usize];
        loop {
            let mut len = buffer.len() as u32;
            // SAFETY: `buffer` は `len`（UTF-16 の単位数）だけ書ける。足りないときは必要な長さが `len` に返る
            let ok = unsafe { GetUserProfileDirectoryW(token, buffer.as_mut_ptr(), &mut len) };
            if ok != 0 {
                // 成功のときの `len` は終端の NUL を含む
                let n = (len as usize).saturating_sub(1).min(buffer.len());
                return Some(PathBuf::from(OsString::from_wide(&buffer[..n])));
            }
            if len as usize <= buffer.len() || len > MAX_PATH_LEN {
                return None;
            }
            buffer.resize(len as usize, 0);
        }
    }
}

impl UserDir {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// 優先順位: 明示の指定、環境変数による指定（feature `dev-knobs` のときだけ）、macOS は `~/Library/Application Support/ikari-ime`、
    /// Windows はプロファイルのフォルダ（トークンから）の `AppData\Local` の下の `ikari-ime`（環境変数は読まない。ローカルの絶対パスでなければ決めない）、
    /// その他は `$XDG_DATA_HOME/ikari-ime`（なければ `~/.local/share/ikari-ime`）。
    /// 決められなければ None（HOME もない環境）。
    pub fn resolve(explicit: Option<&Path>) -> Option<Self> {
        Self::resolve_with(explicit, &UserDirEnv::from_process(), HostOs::current())
    }

    pub fn resolve_with(explicit: Option<&Path>, env: &UserDirEnv, os: HostOs) -> Option<Self> {
        if let Some(p) = explicit {
            return Some(Self::new(p));
        }
        if let Some(p) = &env.ikari_user_dir {
            return Some(Self::new(p));
        }
        match os {
            HostOs::Macos => {
                let home = env.home.as_ref()?;
                return Some(Self::new(home.join(MACOS_SUPPORT_DIR).join(APP_DIR_NAME)));
            }
            HostOs::Windows => {
                let local_appdata = env
                    .local_appdata
                    .as_ref()
                    .filter(|p| is_local_absolute_dir(p))?;
                return Some(Self::new(local_appdata.join(APP_DIR_NAME)));
            }
            HostOs::Other => {}
        }
        if let Some(x) = &env.xdg_data_home {
            return Some(Self::new(x.join(APP_DIR_NAME)));
        }
        let home = env.home.as_ref()?;
        Some(Self::new(home.join(XDG_DATA_FALLBACK).join(APP_DIR_NAME)))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn learning_tsv(&self) -> PathBuf {
        self.root.join(LEARNING_FILE_NAME)
    }

    pub fn profile_tsv(&self) -> PathBuf {
        self.root.join(PROFILE_FILE_NAME)
    }

    pub fn user_dict_tsv(&self) -> PathBuf {
        self.root.join(USER_DICT_FILE_NAME)
    }

    pub fn ingest_sources_tsv(&self) -> PathBuf {
        self.root.join(INGEST_SOURCES_FILE_NAME)
    }

    pub fn ingest_paths_tsv(&self) -> PathBuf {
        self.root.join(INGEST_PATHS_FILE_NAME)
    }

    pub fn ingest_candidates_tsv(&self) -> PathBuf {
        self.root.join(INGEST_CANDIDATES_FILE_NAME)
    }

    pub fn engine_lock(&self) -> PathBuf {
        self.root.join(ENGINE_LOCK_FILE_NAME)
    }

    pub fn dict_dir(&self) -> PathBuf {
        self.root.join(DICT_DIR_NAME)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(user: Option<&str>, xdg: Option<&str>, home: Option<&str>) -> UserDirEnv {
        UserDirEnv {
            ikari_user_dir: user.map(PathBuf::from),
            xdg_data_home: xdg.map(PathBuf::from),
            home: home.map(PathBuf::from),
            local_appdata: None,
        }
    }

    #[test]
    fn explicit_wins() {
        let e = env(Some("/env"), Some("/xdg"), Some("/home/u"));
        let d = UserDir::resolve_with(Some(Path::new("/explicit")), &e, HostOs::Macos).unwrap();
        assert_eq!(d.root(), Path::new("/explicit"));
    }

    #[test]
    fn env_var_beats_platform_default() {
        let e = env(Some("/env"), Some("/xdg"), Some("/home/u"));
        assert_eq!(
            UserDir::resolve_with(None, &e, HostOs::Macos)
                .unwrap()
                .root(),
            Path::new("/env")
        );
        assert_eq!(
            UserDir::resolve_with(None, &e, HostOs::Other)
                .unwrap()
                .root(),
            Path::new("/env")
        );
    }

    #[test]
    fn macos_default() {
        let e = env(None, Some("/xdg"), Some("/Users/u"));
        let d = UserDir::resolve_with(None, &e, HostOs::Macos).unwrap();
        assert_eq!(
            d.root(),
            Path::new("/Users/u/Library/Application Support/ikari-ime")
        );
    }

    #[test]
    fn xdg_default_on_other_platforms() {
        let e = env(None, Some("/xdg"), Some("/home/u"));
        let d = UserDir::resolve_with(None, &e, HostOs::Other).unwrap();
        assert_eq!(d.root(), Path::new("/xdg/ikari-ime"));
        let e = env(None, None, Some("/home/u"));
        let d = UserDir::resolve_with(None, &e, HostOs::Other).unwrap();
        assert_eq!(d.root(), Path::new("/home/u/.local/share/ikari-ime"));
    }

    #[test]
    fn windows_default_is_local_appdata() {
        let e = UserDirEnv {
            local_appdata: Some(PathBuf::from(r"C:\Users\u\AppData\Local")),
            home: Some(PathBuf::from("/ignored")),
            xdg_data_home: Some(PathBuf::from("/ignored")),
            ..UserDirEnv::default()
        };
        let d = UserDir::resolve_with(None, &e, HostOs::Windows).unwrap();
        assert_eq!(
            d.root(),
            Path::new(r"C:\Users\u\AppData\Local").join("ikari-ime")
        );
        // IKARI_USER_DIR は Windows でも優先される
        let e = UserDirEnv {
            ikari_user_dir: Some(PathBuf::from("/env")),
            ..e
        };
        assert_eq!(
            UserDir::resolve_with(None, &e, HostOs::Windows)
                .unwrap()
                .root(),
            Path::new("/env")
        );
        // ローカルの絶対パスでなければ使わない（UNC、デバイスのパス、相対パス）
        for bad in [r"\\host\share", r"\\?\C:\x", r"\\.\pipe\x", r"rel\dir", ""] {
            let e = UserDirEnv {
                local_appdata: Some(PathBuf::from(bad)),
                ..UserDirEnv::default()
            };
            assert!(
                UserDir::resolve_with(None, &e, HostOs::Windows).is_none(),
                "{bad}"
            );
        }
        // %LOCALAPPDATA% がなければ決められない（%USERPROFILE% などからは推測しない）
        assert!(UserDir::resolve_with(None, &UserDirEnv::default(), HostOs::Windows).is_none());
    }

    // 環境変数を変えても、既知のフォルダから取った場所は変わらない
    #[cfg(windows)]
    #[test]
    fn windows_location_ignores_environment_variables() {
        let before = UserDirEnv::from_process().local_appdata;
        assert!(before.is_some());
        // SAFETY: このテストだけが読み書きする変数（ほかのテストは LOCALAPPDATA を読まない）
        unsafe {
            std::env::set_var("LOCALAPPDATA", r"D:\other");
            std::env::set_var("USERPROFILE", r"D:\other");
        }
        let after = UserDirEnv::from_process().local_appdata;
        assert_eq!(before, after);
    }

    #[test]
    fn unresolvable_without_home() {
        assert!(UserDir::resolve_with(None, &env(None, None, None), HostOs::Macos).is_none());
        assert!(UserDir::resolve_with(None, &env(None, None, None), HostOs::Other).is_none());
    }

    #[test]
    fn file_paths() {
        let d = UserDir::new("/u");
        assert_eq!(d.learning_tsv(), Path::new("/u/learning.tsv"));
        assert_eq!(d.profile_tsv(), Path::new("/u/profile.tsv"));
        assert_eq!(d.user_dict_tsv(), Path::new("/u/user_dict.tsv"));
        assert_eq!(d.ingest_sources_tsv(), Path::new("/u/ingest_sources.tsv"));
        assert_eq!(
            d.ingest_candidates_tsv(),
            Path::new("/u/ingest_candidates.tsv")
        );
        assert_eq!(d.engine_lock(), Path::new("/u/engine.lock"));
        assert_eq!(d.dict_dir(), Path::new("/u/dict"));
    }
}
