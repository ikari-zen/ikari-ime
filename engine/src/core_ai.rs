//! 取得した Core AI の組の出し入れ（ADR 0091 §5.2、§6.4、§10.2）。
//!
//! - 要求が運ぶのは ID と機種の語だけ。どちらも表と完全一致で照らし、inbox の名前は表の語だけから作る。
//! - 受けたら `Ack` を返し、別スレッドで 1 つだけ行う。様子と失敗の理由は `HelloReply` で見せる（メモリだけ）。
//! - 置く: inbox の tar を、リンクをたどらずに開く → **すぐ名前を消す**（どの終わり方でも残らない。中身は fd で読める）
//!   → モデルの子を降ろす → fd を檻役に渡す（照らすのは檻役。エンジンは展開しない）→ 子の失敗の数えを作り直す。
//! - 消す: モデルの子を降ろす → 檻役に頼む → 作り直す。
//! - 自動では取り直さない・置き直さない。ログに書くのは固定の語だけ。
//!
//! 頼みの送り手: エンジンに見えるのは接続だけで、設定アプリか殻かは見分けられない。絞るのは中継の表
//! （`shell-core` の `relay_policy`）。ここでは、殻の接続（[`ConnectionId::DEFAULT`]）のほかを断る。
//!
//! 判断の置き場所: Rust。

use std::fs::File;
use std::io;
use std::path::Path;
use std::time::Duration;

#[cfg(unix)]
use ikari_resource::ModelSource;
#[cfg(unix)]
use ikari_resource::core_ai::inbox_file_name;
use ikari_resource::core_ai::is_arch_word;
use ikari_resource::{CoreAiPackage, MODELS, ModelSpec, core_ai_package};
use ikari_stack::lm_cage::{CageRefused, CageReply};

use super::*;

/// **暫定**（L6 で測る）: モデルの子が降りるのを待つ上限（読み込みの途中なら、それが終わるまで降りない）
const UNLOAD_WAIT: Duration = Duration::from_secs(30);
/// **暫定**: 檻役が `busy` のときに試す回数と間隔（ほかの子（機種の語の調べなど）が終わるのを待つ）
const BUSY_TRIES: u32 = 3;
const BUSY_INTERVAL: Duration = Duration::from_secs(1);

const THREAD_NAME: &str = "ikari-core-ai";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Change {
    Install,
    Remove,
}

impl Change {
    fn word(self) -> &'static str {
        match self {
            Change::Install => "install",
            Change::Remove => "remove",
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Status {
    running: Option<Change>,
    failure: Option<pb::CoreAiFailure>,
    /// 最後に成功した頼み
    done: Option<Change>,
}

#[derive(Default)]
pub(crate) struct CoreAiWork {
    status: Mutex<Status>,
    /// テストだけ: 表の代わり
    #[cfg(test)]
    pub(crate) models: std::sync::OnceLock<&'static [ModelSpec]>,
}

impl CoreAiWork {
    fn models(&self) -> &'static [ModelSpec] {
        #[cfg(test)]
        if let Some(models) = self.models.get() {
            return models;
        }
        MODELS
    }

    fn find(&self, id: &str, arch: &str) -> Option<(&'static ModelSpec, &'static CoreAiPackage)> {
        if !is_arch_word(arch) {
            return None;
        }
        let spec = self.models().iter().find(|m| m.id == id)?;
        Some((spec, core_ai_package(spec, arch)?))
    }

    /// 最後の頼みが失敗した理由
    pub(crate) fn failure(&self) -> pb::CoreAiFailure {
        lock_mutex(&self.status)
            .failure
            .unwrap_or(pb::CoreAiFailure::Unspecified)
    }

    /// 始める。前の頼みが終わっていなければ偽
    fn begin(&self, change: Change) -> bool {
        let mut status = lock_mutex(&self.status);
        if status.running.is_some() {
            return false;
        }
        status.running = Some(change);
        status.failure = None;
        true
    }

    fn end(&self, change: Change, result: Result<(), pb::CoreAiFailure>) {
        let mut status = lock_mutex(&self.status);
        status.running = None;
        status.failure = result.err();
        if result.is_ok() {
            status.done = Some(change);
        }
    }

    /// 子の監督から分かる様子（`base`）に、出し入れの様子を重ねる。`stale`: 前のモデルの組を檻役が消した
    fn overlay(&self, base: pb::CoreAiState, stale: bool) -> pb::CoreAiState {
        use pb::CoreAiState as S;
        let status = *lock_mutex(&self.status);
        match (status.running, base, status.done) {
            (Some(Change::Install), _, _) => S::Installing,
            (Some(Change::Remove), _, _) => S::Removing,
            (None, S::NoPackage, _) => S::NoPackage,
            (None, S::Unspecified | S::Fetched, Some(Change::Remove)) => S::NotFetched,
            (None, S::Unspecified, Some(Change::Install)) => S::Fetched,
            (None, S::NotFetched, _) if stale => S::RefetchNeeded,
            (None, base, _) => base,
        }
    }
}

/// 終わったら（panic でも）、走っている印を下ろす
struct Running<'a> {
    work: &'a CoreAiWork,
    change: Change,
    result: Result<(), pb::CoreAiFailure>,
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.work.end(self.change, self.result);
    }
}

/// モデルを降ろしている間の印。捨てると、また読み込めるようにする
struct Held(Arc<dyn ikari_stack::LmHandle>);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.resume();
    }
}

fn failure_of(e: &io::Error) -> pb::CoreAiFailure {
    use pb::CoreAiFailure as F;
    match CageRefused::of(e).map(|r| r.reply) {
        Some(Some(CageReply::InstallRejected)) => F::Rejected,
        Some(Some(CageReply::ModelUnavailable)) => F::NotStored,
        Some(Some(CageReply::Busy)) => F::Busy,
        None if e.kind() == io::ErrorKind::TimedOut => F::TimedOut,
        _ => F::Cage,
    }
}

/// inbox の tar を開き、すぐに名前を消す。`inbox` も tar もリンクならたどらない。ふつうのファイルで、大きさが表と同じ
/// ものだけを返す（中身を照らすのは檻役）
#[cfg(unix)]
fn take_tar(data_dir: &Path, spec: &ModelSpec, package: &CoreAiPackage) -> io::Result<File> {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::fs::OpenOptionsExt;

    let ModelSource::Tar { size, .. } = package.source else {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    };
    let inbox = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(data_dir.join(crate::model_import::INBOX_DIR_NAME))?;
    let name = CString::new(inbox_file_name(spec, package))?;
    let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
    // SAFETY: 開いているディレクトリの fd と、NUL で終わる名前
    let fd = unsafe { libc::openat(inbox.as_raw_fd(), name.as_ptr(), flags) };
    // SAFETY: `openat` が今返した、ほかに持ち主のいない fd
    let opened = (fd >= 0).then(|| unsafe { File::from_raw_fd(fd) });
    let error = io::Error::last_os_error();
    // SAFETY: 上と同じ。リンクはリンクだけが消える。無い・ディレクトリなら失敗するだけ
    unsafe { libc::unlinkat(inbox.as_raw_fd(), name.as_ptr(), 0) };
    let tar = opened.ok_or(error)?;
    let meta = tar.metadata()?;
    if !meta.is_file() || meta.len() != size {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    Ok(tar)
}

#[cfg(not(unix))]
fn take_tar(_: &Path, _: &ModelSpec, _: &CoreAiPackage) -> io::Result<File> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

impl Inner {
    /// 取得した Core AI の組を檻役に置かせる（ADR 0091 §5.2）
    pub(crate) fn install_core_ai(
        &self,
        conn: ConnectionId,
        r: &pb::CoreAiInstall,
    ) -> Result<envelope::Body, Fail> {
        self.change_core_ai(conn, Change::Install, &r.id, &r.arch)
    }

    /// 置いた Core AI の組を消す（ADR 0091 §6.4）
    pub(crate) fn remove_core_ai(
        &self,
        conn: ConnectionId,
        r: &pb::CoreAiRemove,
    ) -> Result<envelope::Body, Fail> {
        self.change_core_ai(conn, Change::Remove, &r.id, &r.arch)
    }

    pub(crate) fn core_ai_overlay(&self, base: pb::CoreAiState) -> pb::CoreAiState {
        self.core_ai
            .overlay(base, self.lm_cage.notes().stale_package())
    }

    fn change_core_ai(
        &self,
        conn: ConnectionId,
        change: Change,
        id: &str,
        arch: &str,
    ) -> Result<envelope::Body, Fail> {
        if conn != ConnectionId::DEFAULT {
            return Err(Fail::bad("not allowed on this connection"));
        }
        let (spec, package) = self
            .core_ai
            .find(id, arch)
            .ok_or(Fail::bad("unknown core ai package"))?;
        if !self.core_ai.begin(change) {
            return Err(Fail::new(
                ErrorCode::EngineNotReady,
                "core ai change is running",
            ));
        }
        let me = self.me.clone();
        let started = std::thread::Builder::new()
            .name(THREAD_NAME.to_owned())
            .spawn(move || {
                if let Some(inner) = me.upgrade() {
                    inner.run_core_ai(change, spec, package);
                }
            });
        if started.is_err() {
            self.core_ai.end(change, Err(pb::CoreAiFailure::Cage));
            return Err(Fail::new(ErrorCode::Internal, "cannot start a thread"));
        }
        Ok(envelope::Body::Ack(pb::Ack {}))
    }

    fn run_core_ai(
        &self,
        change: Change,
        spec: &'static ModelSpec,
        package: &'static CoreAiPackage,
    ) {
        let began = Instant::now();
        let mut running = Running {
            work: &self.core_ai,
            change,
            result: Err(pb::CoreAiFailure::Cage),
        };
        running.result = catch_unwind(AssertUnwindSafe(|| {
            self.change_with_cage(change, spec, package)
        }))
        .unwrap_or(Err(pb::CoreAiFailure::Cage));
        if running.result.is_ok() {
            self.lm_cage.notes().set_stale_package(false);
        }
        self.record_core_ai(change.word(), running.result.err(), began.elapsed());
        drop(running);
        self.ensure_warm();
    }

    fn change_with_cage(
        &self,
        change: Change,
        spec: &'static ModelSpec,
        package: &'static CoreAiPackage,
    ) -> Result<(), pb::CoreAiFailure> {
        use pb::CoreAiFailure as F;
        // 口が無くても、inbox の tar は片づける
        let tar = match (change, &self.data_dir) {
            (Change::Install, Some(dir)) => {
                Some(take_tar(dir, spec, package).map_err(|_| F::NoTar)?)
            }
            (Change::Install, None) => return Err(F::NoTar),
            (Change::Remove, _) => None,
        };
        let cage = self.lm_cage.current().ok_or(F::Cage)?;
        // 檻役は、子が 1 つもいないときだけ受ける
        let _held = self.stack().lm.clone().map(|lm| {
            let held = Held(lm);
            held.0.hold(UNLOAD_WAIT);
            held
        });
        let mut tries = 1;
        loop {
            let result = match &tar {
                Some(tar) => tar
                    .try_clone()
                    .and_then(|tar| cage.install(spec, package, tar)),
                None => cage.remove(spec, package),
            };
            let Err(e) = result else {
                // 形を選び直す（ADR 0091 §3）。組が無い覚えを捨て、置き直せたときは `core-ml` に落ちた理由も捨てる。
                // 読み込みを止めている間（`_held`）に行う（先に解くと、前の覚えのまま `core-ml` の子が起きうる）
                if change == Change::Install
                    && let Some(lm) = &self.stack().lm
                {
                    lm.core_ai_replaced();
                }
                self.reset_lm_health();
                return Ok(());
            };
            let failure = failure_of(&e);
            if failure != F::Busy || tries >= BUSY_TRIES {
                return Err(failure);
            }
            tries += 1;
            std::thread::sleep(BUSY_INTERVAL);
        }
    }
}

#[cfg(all(test, unix))]
mod tests;
