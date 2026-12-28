//! Win32 の名前付きパイプで `Duplex` と `Listener` を実装する（ADR 0040 §2.2。W1-b）。
//!
//! - サーバー（`NamedPipeListener`）: `FILE_FLAG_FIRST_PIPE_INSTANCE`（同じ名前のパイプがすでに
//!   あれば失敗する）、`PIPE_REJECT_REMOTE_CLIENTS`、自分のユーザーと SYSTEM だけの DACL。
//!   インスタンスは上限の数だけ最初に全部作り、受け口を落とすまで手放さずに使い回す。
//! - クライアント（`connect`）: `CreateFileW` で開き、`GetNamedPipeServerProcessId` で相手の PID を取って
//!   `Client::server_pid()` に返す。返す前に、パイプそのものの持ち主の SID（主）と、受ける側のプロセスの利用者と
//!   セッションが自分と同じかを確かめ、違えば・取れなければ断つ（`peer::verify_pipe_owner`。ADR 0068 §2 の 2）。
//!   受ける側のプロセスは 1 回だけ開き、トークンと実行ファイルのパスの両方をそのハンドルで取る（`ServerProcess`）。
//!   相手のパスが正しいか（インストール先のパスと一致するか）は口ごとに違う判断なので、使う側（TIP、設定画面）が決める。
//! - 流れ（`NamedPipeDuplex`）: 重ね合わせ（overlapped）の I/O。読みと書きは別の `OVERLAPPED` とイベントを
//!   使うので、同じハンドルでも直列にならない。`Shutdown` は、閉じる指示のイベントで待ちを起こし、
//!   進行中の操作を `CancelIoEx` で取り消してから、ハンドルを閉じる（相手には切断が伝わる）。
//!
//! `unsafe` はこのファイルだけに置く。ハンドルは `OwnedHandle`（標準ライブラリ）で包み、閉じ忘れを防ぐ。
//! 読みと書きの重ね合わせの操作は `run_overlapped` の中で始めて、終わるまで戻らない（`OVERLAPPED` とバッファが、
//! 操作の間ずっと同じ場所で生きていることを、この 1 か所で保証する）。
//! 接続の待ちだけは `accept` をまたぐので、`Listening` が `OVERLAPPED` を持ち、落とすときに操作の終わりを待つ。

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::mem::ManuallyDrop;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard};

use windows_sys::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_INSUFFICIENT_BUFFER, ERROR_IO_PENDING, ERROR_NO_DATA,
    ERROR_OPERATION_ABORTED, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED,
    GENERIC_READ, GENERIC_WRITE, HANDLE, HLOCAL, INVALID_HANDLE_VALUE, LocalFree, WAIT_FAILED,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SDDL_REVISION_1, SE_KERNEL_OBJECT,
};
use windows_sys::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, OWNER_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
    TOKEN_USER, TokenIntegrityLevel, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_FLAGS_AND_ATTRIBUTES,
    FILE_SHARE_NONE, GetLongPathNameW, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, READ_CONTROL, ReadFile,
    SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WriteFile,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
    GetNamedPipeServerProcessId, GetNamedPipeServerSessionId, NAMED_PIPE_MODE, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT, WaitNamedPipeW,
};
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetCurrentProcessId, INFINITE, OpenProcess, OpenProcessToken,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW, ResetEvent,
    SetEvent, WaitForMultipleObjects,
};

use crate::client::Client;
use crate::duplex::{Duplex, Halves, Listener, Shutdown, WRITE_DEADLINE};
use crate::elevation::{self, Refusal};
use crate::limits::{Port, pipe_instances};
use crate::name::pipe_name;
use crate::peer::{NameHolder, PeerRejection, SessionUser, name_holder_of, verify_pipe_owner};

/// サーバーのインスタンスの開き方。読み書きの両方向、重ね合わせの I/O。
const SERVER_OPEN_MODE: FILE_FLAGS_AND_ATTRIBUTES = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
/// パイプの型。バイトの流れにする。枠（`frame`）が自分で長さを持つので、メッセージの境目は要らない。
/// MESSAGE にすると、読みのバッファより長い本体で `ERROR_MORE_DATA` を扱う必要が出て、`Read` の上で
/// 枠を `read_exact` で読む今の形と合わない。ネットワークの向こうのクライアントは受けない。
const PIPE_MODE: NAMED_PIPE_MODE =
    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
/// パイプの送りと受けのバッファの大きさ（OS への目安。上限ではなく、超えた書きは相手が読むまで待つ）。
/// キー 1 回の要求と返事（数 KiB）が 1 回で収まる大きさ。計測で決めた値ではない（S1 で見直す）。
const PIPE_BUFFER_BYTES: u32 = 64 * 1024;
/// `WaitNamedPipeW` に `NMPWAIT_USE_DEFAULT_WAIT` を渡したときの待ち。0 は OS の既定（50ms）。
/// クライアントは自分の待ち（`CONNECT_BUSY_WAIT_MS`）を渡すので、使われない。
const PIPE_DEFAULT_TIMEOUT_MS: u32 = 0;

/// クライアントの開き方。読み書き。
const CLIENT_ACCESS: u32 = GENERIC_READ | GENERIC_WRITE;
/// クライアントの開き方。重ね合わせの I/O。サーバーにはクライアントの「識別」までしか許さない
/// （なりすました相手が、クライアントの権限で動けないようにする）。
const CLIENT_FLAGS: FILE_FLAGS_AND_ATTRIBUTES =
    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION;
/// すべてのインスタンスがふさがっている（`ERROR_PIPE_BUSY`）ときに、待ってやり直す回数。
/// サーバーは受け付けた直後に次のインスタンスを作るので、ふさがるのは一瞬のはず。何度も待たない。
const CONNECT_BUSY_RETRIES: u32 = 3;
/// ふさがっているときに 1 回待つ長さ（ms）。TIP はアプリのキー入力の中でつなぐので、合計
/// （`CONNECT_BUSY_RETRIES` × これ）を 0.3 秒ほどに抑える。計測で決めた値ではない（W2 の実機で見直す）。
const CONNECT_BUSY_WAIT_MS: u32 = 100;

/// Win32 の `BOOL` の偽と真。
const FALSE: i32 = 0;
const TRUE: i32 = 1;

fn is_code(e: &io::Error, code: u32) -> bool {
    e.raw_os_error() == Some(code as i32)
}

/// 相手が閉じた、または切り離したことを示す誤り。
fn is_disconnected(e: &io::Error) -> bool {
    is_code(e, ERROR_BROKEN_PIPE)
        || is_code(e, ERROR_PIPE_NOT_CONNECTED)
        || is_code(e, ERROR_NO_DATA)
}

fn broken_pipe() -> io::Error {
    io::Error::from(io::ErrorKind::BrokenPipe)
}

/// NUL で終わる UTF-16。途中に NUL がある名前は受けない（名前が途中で切れるため）。
fn to_wide(s: &str) -> io::Result<Vec<u16>> {
    if s.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "name contains NUL",
        ));
    }
    Ok(s.encode_utf16().chain(std::iter::once(0)).collect())
}

/// 直前の Win32 の呼び出しが返したハンドルを所有する。null と `INVALID_HANDLE_VALUE` は失敗として、
/// その呼び出しの誤り（`GetLastError`）を返す。呼び出しの直後に呼ぶこと。
fn own_handle(raw: HANDLE) -> io::Result<OwnedHandle> {
    if raw.is_null() || raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: raw は直前の呼び出しが返した、開いている有効なハンドルで、ほかに所有者はいない
    // （ここで 1 回だけ包み、閉じるのは OwnedHandle の Drop だけ）。
    Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
}

/// 手動で戻すイベント（重ね合わせの I/O の完了と、閉じる指示に使う）。
struct Event(OwnedHandle);

impl Event {
    fn new() -> io::Result<Event> {
        // SAFETY: セキュリティ属性と名前は null（既定、名前なし）。手動で戻す、最初は立っていない。
        // 返り値は own_handle が確かめて所有する。
        let raw = unsafe { CreateEventW(ptr::null(), TRUE, FALSE, ptr::null()) };
        own_handle(raw).map(Event)
    }

    fn raw(&self) -> HANDLE {
        self.0.as_raw_handle()
    }

    /// 立てる。失敗はハンドルが無効なときだけで、自分で持っているハンドルなので起きない。
    fn set(&self) {
        // SAFETY: self.0 は自分が所有する、開いているイベントのハンドル
        unsafe { SetEvent(self.raw()) };
    }

    fn reset(&self) -> io::Result<()> {
        // SAFETY: self.0 は自分が所有する、開いているイベントのハンドル
        if unsafe { ResetEvent(self.raw()) } == FALSE {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

/// `LocalAlloc` で OS が確保したもの（SID の文字列、セキュリティ記述子）。Drop で `LocalFree` する。
struct LocalMem(HLOCAL);

impl Drop for LocalMem {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: self.0 は OS が LocalAlloc で返したもので、ほかに解放する者はいない（1 回だけ解放する）
            unsafe { LocalFree(self.0) };
        }
    }
}

/// 重ね合わせの操作の終わり方。
enum Completion {
    /// 終わった（運んだバイト数）
    Done(u32),
    /// 閉じる指示で取り消した
    Cancelled,
    /// 締め切りを超えたので取り消した
    TimedOut,
}

/// 締め切りなし（読みと接続の待ち）。
const NO_DEADLINE_MS: u32 = INFINITE;

/// `WRITE_DEADLINE` をミリ秒（`WaitForMultipleObjects` の単位）にしたもの。
fn write_deadline_ms() -> u32 {
    u32::try_from(WRITE_DEADLINE.as_millis()).unwrap_or(NO_DEADLINE_MS - 1)
}

/// 重ね合わせの操作を 1 つ行い、終わるまで待つ。`cancel` が立つか、`timeout_ms` を超えたら取り消す。
///
/// `start` は `OVERLAPPED` を受けて、`handle` への操作（`ReadFile` など）を始め、その返り値（`BOOL`）を返す。
/// この関数は、操作を始めたら、終わる（または取り消しが済む）まで戻らない。
///
/// # Safety
/// - `handle` は、この呼び出しの間ずっと開いている、`FILE_FLAG_OVERLAPPED` で開いたハンドル。
/// - `start` は `handle` への操作を 1 つだけ始め、渡されたポインタを `OVERLAPPED` として渡す。
/// - `start` が OS に渡すバッファは、この呼び出しの間ずっと生きていて、ほかから触られない。
/// - `event` を、この呼び出しの間ほかの操作に使わない。
unsafe fn run_overlapped(
    handle: HANDLE,
    event: &Event,
    cancel: &Event,
    timeout_ms: u32,
    start: impl FnOnce(*mut OVERLAPPED) -> i32,
) -> io::Result<Completion> {
    event.reset()?;
    let mut timed_out = false;
    // ov はこのフレームに置き、下の GetOverlappedResult（完了まで待つ）を通らずに抜ける道を作らない。
    // そのため、OS が ov を使っている間、ov は動かず生きている。
    let mut ov = OVERLAPPED {
        hEvent: event.raw(),
        ..Default::default()
    };
    let ov_ptr: *mut OVERLAPPED = &mut ov;
    if start(ov_ptr) == FALSE {
        let err = io::Error::last_os_error();
        if !is_code(&err, ERROR_IO_PENDING) {
            // 操作は始まらなかった（ERROR_PIPE_CONNECTED など）。OS は ov を使っていない
            return Err(err);
        }
        let handles = [event.raw(), cancel.raw()];
        // SAFETY: handles の 2 つは、借りている event と cancel のハンドルで、この呼び出しの間開いている
        let waited = unsafe {
            WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), FALSE, timeout_ms)
        };
        if waited != WAIT_OBJECT_0 {
            timed_out = waited == WAIT_TIMEOUT;
            // 締め切り、閉じる指示（WAIT_OBJECT_0 + 1）、または待ちの失敗。どちらも取り消し、終わるのを下で待つ。
            // SAFETY: handle は開いていて、ov_ptr は進行中の操作の OVERLAPPED（このフレームの ov）。
            // 失敗（ERROR_NOT_FOUND）は、すでに終わっていたこと。どちらでも下の待ちで結果を受ける。
            unsafe { CancelIoEx(handle, ov_ptr) };
        }
    }
    let mut transferred = 0u32;
    // SAFETY: handle は開いていて、ov_ptr はこの操作の OVERLAPPED。bWait が TRUE なので、操作が終わるまで
    // 戻らない。ここを抜けたあと、OS は ov にもバッファにも触れない。
    let ok = unsafe { GetOverlappedResult(handle, ov_ptr, &mut transferred, TRUE) };
    if ok == FALSE {
        let err = io::Error::last_os_error();
        if is_code(&err, ERROR_OPERATION_ABORTED) {
            // 締め切りの取り消しが、完了と行き違いになったときは、上の Done になる（書けたものは書けた）
            return Ok(if timed_out {
                Completion::TimedOut
            } else {
                Completion::Cancelled
            });
        }
        return Err(err);
    }
    Ok(Completion::Done(transferred))
}

/// パイプのハンドル。サーバー側のインスタンスは、落とすときに閉じず、切り離して受け口（`home`）に返す
/// （インスタンスを手放さず、使い回す。`NamedPipeListener`）。
struct PipeSlot {
    handle: ManuallyDrop<OwnedHandle>,
    /// サーバー側のインスタンスを返す先。クライアント側は `None`（閉じるだけ）
    home: Option<Arc<ListenerShared>>,
}

impl PipeSlot {
    fn new(handle: OwnedHandle, home: Option<Arc<ListenerShared>>) -> PipeSlot {
        PipeSlot {
            handle: ManuallyDrop::new(handle),
            home,
        }
    }
}

impl Drop for PipeSlot {
    fn drop(&mut self) {
        // SAFETY: handle を取り出すのはここだけで、このあと self.handle には触れない（Drop は 1 回だけ呼ばれる）
        let handle = unsafe { ManuallyDrop::take(&mut self.handle) };
        if let Some(home) = &self.home {
            home.give_back(handle);
        }
    }
}

/// 名前付きパイプの接続 1 本（サーバー側、クライアント側のどちらにも使う）。
pub struct NamedPipeDuplex {
    slot: PipeSlot,
    cancel: Event,
    read_event: Event,
    write_event: Event,
}

impl NamedPipeDuplex {
    fn new(slot: PipeSlot) -> io::Result<NamedPipeDuplex> {
        Ok(NamedPipeDuplex {
            slot,
            cancel: Event::new()?,
            read_event: Event::new()?,
            write_event: Event::new()?,
        })
    }
}

/// 分けたあとの、読む側、書く側、閉じる手段が共有するもの。
struct Conn {
    /// `None` は閉じたあと。読みと書きは共有のロックの間だけハンドルを使い、閉じる側は排他のロックで取り出す
    /// （使っている最中のハンドルを閉じない）。
    pipe: RwLock<Option<PipeSlot>>,
    /// 閉じる指示。立てると、待っている読みと書きが起きて、操作を取り消す
    cancel: Event,
    closed: AtomicBool,
}

impl Conn {
    fn pipe(&self) -> RwLockReadGuard<'_, Option<PipeSlot>> {
        self.pipe.read().unwrap_or_else(|e| e.into_inner())
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }
}

impl Shutdown for Conn {
    fn shutdown(&self) {
        self.closed.store(true, Ordering::SeqCst);
        // 先に起こす。待っている読みと書きは取り消して共有のロックを手放すので、下の排他のロックが取れる
        self.cancel.set();
        let slot = self.pipe.write().unwrap_or_else(|e| e.into_inner()).take();
        // ハンドルを閉じる（サーバー側は、切り離して受け口に返す）。相手の読みは EOF、書きは誤りになる
        drop(slot);
    }
}

struct PipeReader {
    conn: Arc<Conn>,
    event: Event,
}

impl Read for PipeReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() || self.conn.is_closed() {
            return Ok(0);
        }
        let guard = self.conn.pipe();
        let Some(slot) = guard.as_ref() else {
            return Ok(0);
        };
        let handle = slot.handle.as_raw_handle();
        // 一度に読むのは u32 で表せる分まで（残りは次の read で読む）
        let len = u32::try_from(out.len()).unwrap_or(u32::MAX);
        let buf = out.as_mut_ptr();
        // SAFETY: handle は開いたパイプ、buf は len バイト書ける（out を借りている）。ov は run_overlapped が
        // 渡すもの。
        let start = |ov| unsafe { ReadFile(handle, buf, len, ptr::null_mut(), ov) };
        // SAFETY: handle は guard が閉じさせない（閉じる側は排他のロックを待つ）。buf（out）はこの呼び出しの
        // 間借りていて生きている。self.event はこの読み専用（&mut self で直列）。
        let done = unsafe {
            run_overlapped(
                handle,
                &self.event,
                &self.conn.cancel,
                NO_DEADLINE_MS,
                start,
            )
        };
        match done {
            Ok(Completion::Done(n)) => Ok(n as usize),
            Ok(Completion::Cancelled | Completion::TimedOut) => Ok(0),
            Err(e) if is_disconnected(&e) => Ok(0),
            Err(e) => Err(e),
        }
    }
}

struct PipeWriter {
    conn: Arc<Conn>,
    event: Event,
}

impl Write for PipeWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        if self.conn.is_closed() {
            return Err(broken_pipe());
        }
        let guard = self.conn.pipe();
        let Some(slot) = guard.as_ref() else {
            return Err(broken_pipe());
        };
        let handle = slot.handle.as_raw_handle();
        let len = u32::try_from(data.len()).unwrap_or(u32::MAX);
        let buf = data.as_ptr();
        // SAFETY: handle は開いたパイプ、buf は len バイト読める（data を借りている）。ov は run_overlapped が
        // 渡すもの。
        let start = |ov| unsafe { WriteFile(handle, buf, len, ptr::null_mut(), ov) };
        // SAFETY: handle は guard が閉じさせない。buf（data）はこの呼び出しの間借りていて生きている。
        // self.event はこの書き専用（&mut self で直列）。
        let done = unsafe {
            run_overlapped(
                handle,
                &self.event,
                &self.conn.cancel,
                write_deadline_ms(),
                start,
            )
        };
        match done {
            Ok(Completion::Done(n)) => Ok(n as usize),
            Ok(Completion::Cancelled) => Err(broken_pipe()),
            // 相手が読まずにバッファが埋まった。呼び出し側（Client、Server）が接続を切る
            Ok(Completion::TimedOut) => Err(io::Error::from(io::ErrorKind::TimedOut)),
            Err(e) if is_disconnected(&e) => Err(broken_pipe()),
            Err(e) => Err(e),
        }
    }

    /// 重ね合わせの書きは、終わった時点でパイプのバッファに入っている。待つものはない
    /// （`FlushFileBuffers` は相手が読み終えるまで止まるので、使わない）。
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Duplex for NamedPipeDuplex {
    fn split(self) -> Halves {
        let conn = Arc::new(Conn {
            pipe: RwLock::new(Some(self.slot)),
            cancel: self.cancel,
            closed: AtomicBool::new(false),
        });
        (
            Box::new(PipeReader {
                conn: Arc::clone(&conn),
                event: self.read_event,
            }),
            Box::new(PipeWriter {
                conn: Arc::clone(&conn),
                event: self.write_event,
            }),
            conn,
        )
    }
}

/// `ConvertStringSecurityDescriptorToSecurityDescriptorW` が作ったセキュリティ記述子。
struct SecurityDescriptor(LocalMem);

impl SecurityDescriptor {
    /// `sddl` は NUL で終わる UTF-16。
    fn from_sddl(sddl: &[u16]) -> io::Result<SecurityDescriptor> {
        debug_assert_eq!(sddl.last(), Some(&0));
        let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: sddl は NUL で終わり、この呼び出しの間生きている。sd には OS が LocalAlloc した記述子を
        // 書く（解放は LocalMem の Drop）。大きさは要らないので null。
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                ptr::null_mut(),
            )
        };
        if ok == FALSE {
            return Err(io::Error::last_os_error());
        }
        Ok(SecurityDescriptor(LocalMem(sd)))
    }

    fn as_ptr(&self) -> PSECURITY_DESCRIPTOR {
        (self.0).0
    }
}

/// 受け口を閉じる手段（別のスレッドから呼べる）。`accept` の待ちを起こし、以降の `accept` は `Ok(None)`。
pub struct ListenerCloser(Arc<ListenerShared>);

/// 受け口、受け付けた接続、閉じる手段が共有するもの。
struct ListenerShared {
    cancel: Event,
    closed: AtomicBool,
    /// 空いているインスタンス（切り離してある。最初の 1 つだけは、作ったときから待っている）。
    /// 前から取り、後ろに戻す（使えなくなったものがあっても、続けて選ばない）。`None` は受け口を落としたあと
    idle: Mutex<Option<VecDeque<OwnedHandle>>>,
    /// インスタンスが返ってきた（`idle` のロックの中で立て、戻す）
    returned: Event,
}

impl ListenerShared {
    fn idle(&self) -> MutexGuard<'_, Option<VecDeque<OwnedHandle>>> {
        self.idle.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 使い終わったインスタンスを切り離して、次の接続に使えるように戻す。受け口がもう無ければ閉じる。
    /// 切り離すと、相手がまだ読んでいないデータは捨てられる。
    fn give_back(&self, handle: OwnedHandle) {
        let mut idle = self.idle();
        if let Some(instances) = idle.as_mut() {
            // SAFETY: handle は開いたサーバーのインスタンス。失敗しても、次の ConnectNamedPipe が誤りで知らせる
            unsafe { DisconnectNamedPipe(handle.as_raw_handle()) };
            instances.push_back(handle);
            self.returned.set();
        }
    }

    /// 空いているインスタンスがあれば、1 つ取り出す（待たない）。
    fn pop_idle(&self) -> Option<OwnedHandle> {
        self.idle().as_mut().and_then(VecDeque::pop_front)
    }

    /// 空いているインスタンスを 1 つ取り出す。無ければ、返ってくるまで待つ。閉じられたら `None`。
    fn take_idle(&self) -> io::Result<Option<OwnedHandle>> {
        loop {
            if self.closed.load(Ordering::SeqCst) {
                return Ok(None);
            }
            {
                let mut idle = self.idle();
                if let Some(handle) = idle.as_mut().and_then(VecDeque::pop_front) {
                    return Ok(Some(handle));
                }
                self.returned.reset()?;
            }
            let events = [self.returned.raw(), self.cancel.raw()];
            // SAFETY: events は 2 つの開いたイベントのハンドルで、self がこの呼び出しの間持っている
            let woke = unsafe {
                WaitForMultipleObjects(events.len() as u32, events.as_ptr(), FALSE, INFINITE)
            };
            if woke == WAIT_FAILED {
                return Err(io::Error::last_os_error());
            }
        }
    }
}

impl Shutdown for ListenerCloser {
    fn shutdown(&self) {
        self.0.closed.store(true, Ordering::SeqCst);
        self.0.cancel.set();
    }
}

/// 相手を待っているインスタンス（`ConnectNamedPipe` を始めたもの）。`accept` をまたいで持てる。
/// 落とすと、待ちを取り消してから、インスタンスを受け口に戻す。
struct Listening {
    /// `wait` で渡したあとは `None`
    slot: Option<PipeSlot>,
    event: Event,
    /// `Box` から作ったもの。操作が進行中の間は OS が使うので、`Drop` で操作が終わってから解放する
    ov: *mut OVERLAPPED,
    /// 操作が進行中（OS が `ov` を使っている）
    pending: bool,
}

// SAFETY: ov は自分だけが持つ割り当てを指し、ほかのスレッドと共有しない。重ね合わせの操作は、始めたスレッドと
// 別のスレッドから待っても取り消してもよい（CancelIoEx、GetOverlappedResult）。
unsafe impl Send for Listening {}

impl Listening {
    fn start(slot: PipeSlot) -> io::Result<Listening> {
        let event = Event::new()?;
        let ov = Box::into_raw(Box::new(OVERLAPPED {
            hEvent: event.raw(),
            ..Default::default()
        }));
        let handle = slot.handle.as_raw_handle();
        let mut listening = Listening {
            slot: Some(slot),
            event,
            ov,
            pending: false,
        };
        // SAFETY: handle は listening が持つ、開いたサーバーのインスタンス。ov は listening が持つ割り当てで、
        // 操作が終わるまで解放しない（Drop）。
        if unsafe { ConnectNamedPipe(handle, ov) } == FALSE {
            let err = io::Error::last_os_error();
            if is_code(&err, ERROR_IO_PENDING) {
                listening.pending = true;
            } else if !is_code(&err, ERROR_PIPE_CONNECTED) {
                // 相手がつないですぐ閉じた（ERROR_NO_DATA）場合を含む
                return Err(err);
            }
            // ERROR_PIPE_CONNECTED は、始める前に相手がつないだ（最初のインスタンス）。つながっている
        }
        Ok(listening)
    }

    /// 相手がつなぐまで待つ。`cancel` が立ったら `None`。
    fn wait(mut self, cancel: &Event) -> io::Result<Option<PipeSlot>> {
        if self.pending {
            let events = [self.event.raw(), cancel.raw()];
            // SAFETY: events は、self と cancel が持つ、開いたイベントのハンドル
            let woke = unsafe {
                WaitForMultipleObjects(events.len() as u32, events.as_ptr(), FALSE, INFINITE)
            };
            if woke == WAIT_FAILED {
                return Err(io::Error::last_os_error());
            }
            if woke != WAIT_OBJECT_0 {
                return Ok(None);
            }
            self.finish()?;
        }
        Ok(self.slot.take())
    }

    /// 進行中の操作が終わるのを待ち、結果を受ける。
    fn finish(&mut self) -> io::Result<()> {
        let Some(slot) = &self.slot else {
            return Ok(());
        };
        let mut transferred = 0u32;
        // SAFETY: handle は slot が持つ開いたハンドル、ov はこの操作の OVERLAPPED。bWait が TRUE なので、操作が
        // 終わるまで戻らない。ここを抜けたあと、OS は ov に触れない。
        let ok = unsafe {
            GetOverlappedResult(slot.handle.as_raw_handle(), self.ov, &mut transferred, TRUE)
        };
        let result = if ok == FALSE {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        };
        self.pending = false;
        result
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        if self.pending {
            if let Some(slot) = &self.slot {
                // SAFETY: handle は開いていて、ov は進行中の操作の OVERLAPPED。すでに終わっていれば失敗するだけ
                unsafe { CancelIoEx(slot.handle.as_raw_handle(), self.ov) };
            }
            let _ = self.finish();
        }
        // SAFETY: ov は start の Box::into_raw が返したもので、解放はここだけ。操作は終わっている
        drop(unsafe { Box::from_raw(self.ov) });
    }
}

/// 名前付きパイプの受け口（サーバー側）。
///
/// **この名前のインスタンスは、すべてこの受け口が持つ。** 作れる数の上限（`limits::pipe_instances`）まで `bind` で
/// 作り、接続が終わっても閉じずに使い回し、受け口を落とすまで持ち続ける（ADR 0068 の 2026-12-27 の追記）。
pub struct NamedPipeListener {
    /// 次の相手を待っているインスタンス（接続を渡す前に用意する）
    next: Option<Listening>,
    shared: Arc<ListenerShared>,
    /// つないできた相手の実行ファイルのパスを照らす規則（`require_client`。無ければ照らさない）
    client_rule: Option<ClientRule>,
}

impl Drop for NamedPipeListener {
    fn drop(&mut self) {
        // 空いているインスタンスを閉じる。まだ使われているものは、接続が終わったときに閉じる（`give_back`）
        let instances = self.shared.idle().take();
        drop(instances);
    }
}

/// 受け口が、つないできた相手の実行ファイルのパス（OS が起動のときに記録したフルパス。8.3 の短い名前は展開済み）を
/// 照らす規則。判断は `peer::verify_peer_path`（OS に依存しない）で、ここは呼ぶだけ。
pub type ClientRule = Box<dyn Fn(&str) -> Result<(), PeerRejection> + Send>;

impl NamedPipeListener {
    /// `name`（`\\.\pipe\…`）で、口 `port` の受け口を作る。最初のインスタンスを `FILE_FLAG_FIRST_PIPE_INSTANCE` で
    /// 作るので、同じ名前のパイプがすでにあれば失敗する（`ERROR_ACCESS_DENIED`）。
    /// 上限の数（`limits::pipe_instances`）のインスタンスを全部作れなければ、失敗にする。
    /// DACL は、このプロセスのユーザーと SYSTEM だけに読み書きを許す。
    pub fn bind(name: &str, port: Port) -> io::Result<NamedPipeListener> {
        let sid = current_user_sid()?;
        let sddl = super::pipe_dacl_sddl(&sid).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "unexpected user SID format")
        })?;
        Ok(NamedPipeListener {
            next: None,
            shared: Arc::new(ListenerShared {
                cancel: Event::new()?,
                closed: AtomicBool::new(false),
                idle: Mutex::new(Some(create_instances(
                    &to_wide(name)?,
                    &to_wide(&sddl)?,
                    pipe_instances(port),
                )?)),
                returned: Event::new()?,
            }),
            client_rule: None,
        })
    }

    /// 受け付けるたびに、最初の枠を読む前に、相手の実行ファイルのパスを `rule` で照らす（設定の口の S3。
    /// ADR 0068 §4）。PID やパスが取れないときも断る。断った接続は、何も読まず・書かずに切る。
    pub fn require_client(mut self, rule: ClientRule) -> NamedPipeListener {
        self.client_rule = Some(rule);
        self
    }

    /// このプロセスのユーザーとセッションの名前（`current_pipe_name`）で、エンジンの口の受け口を作る。
    pub fn bind_current_user() -> io::Result<NamedPipeListener> {
        NamedPipeListener::bind(&current_pipe_name()?, Port::Engine)
    }

    /// 受け口を閉じる手段。
    pub fn closer(&self) -> ListenerCloser {
        ListenerCloser(Arc::clone(&self.shared))
    }
}

/// `name` のインスタンスを `count` 個作る（作れる数の上限も `count` にする）。
/// 最初の 1 つは待っている状態のまま先頭に置き（`take_idle` が最初に取り出す。`accept` の前に来た相手も受けられる）、
/// 残りは切り離しておく（`accept` が見ていないインスタンスに、相手がつながらないように）。
fn create_instances(name: &[u16], sddl: &[u16], count: u32) -> io::Result<VecDeque<OwnedHandle>> {
    let mut instances = VecDeque::with_capacity(count as usize);
    instances.push_back(create_instance(name, sddl, count, true)?);
    for _ in 1..count {
        let instance = create_instance(name, sddl, count, false)?;
        // SAFETY: instance は開いたサーバーのインスタンス
        if unsafe { DisconnectNamedPipe(instance.as_raw_handle()) } == FALSE {
            return Err(io::Error::last_os_error());
        }
        instances.push_back(instance);
    }
    Ok(instances)
}

/// インスタンスを 1 つ作る。`first` なら `FILE_FLAG_FIRST_PIPE_INSTANCE` を付ける（同じ名前のインスタンスが
/// 1 つでもあれば失敗する）。`name` と `sddl` は NUL で終わる UTF-16。
fn create_instance(
    name: &[u16],
    sddl: &[u16],
    max_instances: u32,
    first: bool,
) -> io::Result<OwnedHandle> {
    debug_assert_eq!(name.last(), Some(&0));
    let sd = SecurityDescriptor::from_sddl(sddl)?;
    let attrs = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.as_ptr(),
        bInheritHandle: FALSE,
    };
    let open_mode = if first {
        SERVER_OPEN_MODE | FILE_FLAG_FIRST_PIPE_INSTANCE
    } else {
        SERVER_OPEN_MODE
    };
    // SAFETY: name は NUL で終わる UTF-16。attrs と、それが指す sd は、この呼び出しの間生きている
    // （OS は中身を写すので、呼び出しのあとは要らない）。返り値は own_handle が確かめて所有する。
    let raw = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            open_mode,
            PIPE_MODE,
            max_instances,
            PIPE_BUFFER_BYTES,
            PIPE_BUFFER_BYTES,
            PIPE_DEFAULT_TIMEOUT_MS,
            &attrs,
        )
    };
    own_handle(raw)
}

impl Listener for NamedPipeListener {
    type Conn = NamedPipeDuplex;

    fn accept(&mut self) -> io::Result<Option<NamedPipeDuplex>> {
        loop {
            match self.accept_one()? {
                Accepted::Conn(conn) => return Ok(Some(conn)),
                Accepted::Stopped => return Ok(None),
                // 断った。次を待つ（誤りにしない。続けて誤りが出ると、受け付けを諦めるため）
                Accepted::Refused => {}
            }
        }
    }
}

/// `accept_one` の結果
enum Accepted {
    Conn(NamedPipeDuplex),
    Stopped,
    Refused,
}

impl NamedPipeListener {
    /// 受け口のインスタンス。どこで落としても、切り離されて受け口に戻る
    fn slot(&self, instance: OwnedHandle) -> PipeSlot {
        PipeSlot::new(instance, Some(Arc::clone(&self.shared)))
    }

    /// 1 回の受け付け。高い権限の相手は、何も読まずに切る（ADR 0068 §2 の 5）。
    fn accept_one(&mut self) -> io::Result<Accepted> {
        if self.shared.closed.load(Ordering::SeqCst) {
            self.next = None;
            return Ok(Accepted::Stopped);
        }
        let listening = match self.next.take() {
            Some(listening) => listening,
            // 最初の受け付けか、前の受け付けのときに空きがなかった
            None => match self.shared.take_idle()? {
                Some(instance) => Listening::start(self.slot(instance))?,
                None => return Ok(Accepted::Stopped),
            },
        };
        let connected = listening.wait(&self.shared.cancel);
        if self.shared.closed.load(Ordering::SeqCst) {
            return Ok(Accepted::Stopped);
        }
        // 相手を確かめて渡す前に、次の相手を待たせておく（次の `accept` までの間に来た相手も受けられる）。空きが
        // なければ（上限 + 1 本がすべて使われている）、次の `accept` が、返ってくるのを待つ
        if let Some(instance) = self.shared.pop_idle() {
            self.next = Listening::start(self.slot(instance)).ok();
        }
        let Some(slot) = connected? else {
            return Ok(Accepted::Stopped);
        };
        // 相手のプロセスは 1 回だけ開き、権限とパスの両方をそのハンドルで見る（PID の使い回しで、別々のプロセスを
        // 見ないため。ADR 0068 §10）
        let client = open_client_process(&slot.handle);
        let refusal = match check_client(client.as_ref()) {
            Err(refusal) => Some(refusal.as_str()),
            Ok(()) => self
                .client_rule
                .as_ref()
                .and_then(|rule| check_client_path(client.as_ref(), rule).err())
                .map(PeerRejection::as_str),
        };
        drop(client);
        if let Some(reason) = refusal {
            // 理由の語だけを書く（番号やパスは出さない）
            eprintln!("ikari-pipe: refused a connection ({reason})");
            return Ok(Accepted::Refused);
        }
        NamedPipeDuplex::new(slot).map(Accepted::Conn)
    }
}

/// つないできた相手（クライアント）のプロセス。PID が取れなければ `NoPeerPid`、開けなければ `NoPeerPath`。
fn open_client_process(instance: &OwnedHandle) -> Result<OwnedHandle, PeerRejection> {
    let mut pid = 0u32;
    // SAFETY: instance は接続済みのパイプのサーバー側。pid は書ける u32 で、この呼び出しの間生きている。
    let ok = unsafe { GetNamedPipeClientProcessId(instance.as_raw_handle(), &mut pid) };
    if ok == FALSE {
        return Err(PeerRejection::NoPeerPid);
    }
    open_process(pid).ok_or(PeerRejection::NoPeerPath)
}

/// `pid` のプロセスを、情報を読むだけの権利で開く。開けなければ `None`。
fn open_process(pid: u32) -> Option<OwnedHandle> {
    // SAFETY: 引数は値だけ。返り値は own_handle が確かめて所有する（開けなければ None）。
    own_handle(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid) }).ok()
}

/// つないできた相手（クライアント）のプロセスが、高い権限でないかを確かめる。取れなければ断る。
fn check_client(client: Result<&OwnedHandle, &PeerRejection>) -> Result<(), Refusal> {
    let peer_rid = client
        .ok()
        .and_then(|process| integrity_rid_of(process.as_raw_handle()));
    elevation::check_peer(current_integrity_rid(), peer_rid)
}

/// つないできた相手（クライアント）の実行ファイルのパスを `rule` で照らす。呼ぶ側が相手のプロセスのハンドルを
/// 開いたまま、そこからパスを取って比べる（PID の使い回しで、別のプロセスのパスを見ないため。ADR 0068 §10）。
fn check_client_path(
    client: Result<&OwnedHandle, &PeerRejection>,
    rule: &ClientRule,
) -> Result<(), PeerRejection> {
    let process = client.map_err(|reason| *reason)?;
    let path = image_path_of(process).ok_or(PeerRejection::NoPeerPath)?;
    rule(&long_path_name(&path))
}

/// パスを取るときの最初のバッファの長さ（UTF-16 の単位。ふつうのパスはこれに収まる）
const INITIAL_PATH_LEN: usize = 260;
/// パスの長さの上限（UTF-16 の単位。Windows の長いパスの上限と NUL）
const MAX_LONG_PATH: usize = 32_768;

/// 開いたプロセスの実行ファイルのフルパス
fn image_path_of(process: &OwnedHandle) -> Option<String> {
    let mut buffer = vec![0u16; INITIAL_PATH_LEN];
    loop {
        let mut len = u32::try_from(buffer.len()).ok()?;
        // SAFETY: process は開いたプロセスのハンドル（呼ぶ側が生かしている）。buffer は len 個の u16 を書ける。
        // 成功すると len に NUL を除いた長さが入る。
        let ok = unsafe {
            QueryFullProcessImageNameW(
                process.as_raw_handle(),
                PROCESS_NAME_WIN32,
                buffer.as_mut_ptr(),
                &mut len,
            )
        };
        if ok != FALSE {
            let len = usize::try_from(len).ok()?.min(buffer.len());
            return String::from_utf16(&buffer[..len]).ok();
        }
        let err = io::Error::last_os_error();
        if !is_code(&err, ERROR_INSUFFICIENT_BUFFER) || buffer.len() >= MAX_LONG_PATH {
            return None;
        }
        buffer.resize((buffer.len() * 2).min(MAX_LONG_PATH), 0);
    }
}

/// 8.3 の短い名前を長い名前に直す（`GetLongPathNameW`）。直せなければそのまま返す（そのままでは期待のパスと
/// 一致しないので、照合は拒む側に倒れる）。各段の名前を同じフォルダの中の長い名前に置き換えるだけで、リンクはたどらない。
pub fn long_path_name(path: &str) -> String {
    let Ok(wide) = to_wide(path) else {
        return path.to_owned();
    };
    let mut buffer = vec![0u16; INITIAL_PATH_LEN];
    loop {
        let Ok(capacity) = u32::try_from(buffer.len()) else {
            return path.to_owned();
        };
        // SAFETY: wide は NUL で終わる UTF-16 で、この呼び出しの間生きている。buffer は capacity 個まで書ける。
        let written =
            unsafe { GetLongPathNameW(wide.as_ptr(), buffer.as_mut_ptr(), capacity) } as usize;
        if written == 0 {
            return path.to_owned();
        }
        if written < buffer.len() {
            return String::from_utf16(&buffer[..written]).unwrap_or_else(|_| path.to_owned());
        }
        // 足りないときは、NUL を含めた要る長さが返る
        if written > MAX_LONG_PATH {
            return path.to_owned();
        }
        buffer.resize(written, 0);
    }
}

/// このプロセスのトークンの整合性のレベル（`SECURITY_MANDATORY_*_RID`）。取れなければ `None`。
pub fn current_integrity_rid() -> Option<u32> {
    // SAFETY: GetCurrentProcess は引数を取らず、閉じなくてよい疑似ハンドルを返す。
    integrity_rid_of(unsafe { GetCurrentProcess() })
}

/// `process` のトークンの整合性のレベル。トークンを開けない（高い権限のプロセスは、ふつうの権限からは開けない）、
/// 読めないときは `None`。
fn integrity_rid_of(process: HANDLE) -> Option<u32> {
    let mut raw_token: HANDLE = ptr::null_mut();
    // SAFETY: process は有効なプロセスのハンドル（呼ぶ側が生かしている）。raw_token には開いたトークンが書かれる
    // （成功したときだけ。所有は下の own_handle）。
    let ok = unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut raw_token) };
    if ok == FALSE {
        return None;
    }
    let token = own_handle(raw_token).ok()?;

    let mut needed = 0u32;
    // SAFETY: 大きさを聞くだけ（バッファは null、長さ 0）。失敗（ERROR_INSUFFICIENT_BUFFER）で needed が埋まる。
    unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenIntegrityLevel,
            ptr::null_mut(),
            0,
            &mut needed,
        )
    };
    if (needed as usize) < size_of::<TOKEN_MANDATORY_LABEL>() {
        return None;
    }
    // TOKEN_MANDATORY_LABEL はポインタを含むので、ポインタの境界に揃ったバッファ（usize の並び）で受ける
    let mut buf = vec![0usize; (needed as usize).div_ceil(size_of::<usize>())];
    // SAFETY: buf は needed バイト以上あり、usize（ポインタ）の境界に揃っていて、この呼び出しの間生きている。
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenIntegrityLevel,
            buf.as_mut_ptr().cast(),
            needed,
            &mut needed,
        )
    };
    if ok == FALSE {
        return None;
    }
    // SAFETY: 成功したので、buf の先頭は TOKEN_MANDATORY_LABEL（揃いと大きさは上で確かめた）。Sid は buf の
    // 中を指し、buf は下で使い終わるまで生きている。
    let sid = unsafe { (*buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid };
    if sid.is_null() {
        return None;
    }
    // SAFETY: sid は上の有効な SID。返りは SID の中を指す（解放しない）。
    let count = unsafe { *GetSidSubAuthorityCount(sid) };
    if count == 0 {
        return None;
    }
    // SAFETY: 添字は count - 1（0 以上 count 未満）。返りは SID の中を指す（解放しない）。
    Some(unsafe { *GetSidSubAuthority(sid, u32::from(count) - 1) })
}

/// つないだ相手（受ける側）のプロセスの情報。`connect_duplex` が、プロセスを 1 回だけ開いて取る。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerProcess {
    /// プロセスの番号。取れなければ `None`
    pub pid: Option<u32>,
    /// 実行ファイルのフルパス（8.3 の短い名前は展開済み）。取れなければ `None`（使う側は断る側に倒す）
    pub image_path: Option<String>,
}

/// `name`（`\\.\pipe\…`）につなぐ。相手の PID が取れたら `Client::server_pid()` に入る。
///
/// エンジンが動いていない（`ERROR_FILE_NOT_FOUND`）ときは、すぐ誤りで戻る（起動するかは使う側が決める）。
/// DACL で拒まれたら `ERROR_ACCESS_DENIED`。パイプの持ち主が自分と違う・確かめられないときは、何も読み書きせずに
/// 閉じて `PermissionDenied`（理由は `owner_rejection` で取れる）。
pub fn connect(name: &str) -> io::Result<Client> {
    let (duplex, server) = connect_duplex(name)?;
    Ok(Client::new(duplex, server.pid))
}

/// `name` のパイプを、クライアントとして `access` の権利で開く。ふさがっていたら、少し待ってやり直す。
fn open_pipe(name: &str, access: u32) -> io::Result<OwnedHandle> {
    let wide = to_wide(name)?;
    let mut busy_retries = 0u32;
    loop {
        // SAFETY: wide は NUL で終わる UTF-16 で、この呼び出しの間生きている。セキュリティ属性とテンプレートは
        // null（使わない）。返り値は own_handle が確かめて所有する。
        let raw = unsafe {
            CreateFileW(
                wide.as_ptr(),
                access,
                FILE_SHARE_NONE,
                ptr::null(),
                OPEN_EXISTING,
                CLIENT_FLAGS,
                ptr::null_mut(),
            )
        };
        match own_handle(raw) {
            Ok(handle) => return Ok(handle),
            Err(e) if is_code(&e, ERROR_PIPE_BUSY) && busy_retries < CONNECT_BUSY_RETRIES => {
                busy_retries += 1;
                // SAFETY: wide は NUL で終わる UTF-16。待ちの失敗（時間切れ、パイプが消えた）は、次の
                // CreateFileW が誤りで知らせるので、ここでは見ない。
                unsafe { WaitNamedPipeW(wide.as_ptr(), CONNECT_BUSY_WAIT_MS) };
            }
            Err(e) => return Err(e),
        }
    }
}

/// `connect` の、流れと相手のプロセスの情報（PID、実行ファイルのパス）を返す形（`Client` を作らない）。
pub fn connect_duplex(name: &str) -> io::Result<(NamedPipeDuplex, ServerProcess)> {
    let handle = open_pipe(name, CLIENT_ACCESS)?;
    // 相手のプロセスは 1 回だけ開き、トークンとパスの両方をそのハンドルで見る（PID の使い回しで、別々のプロセスを
    // 見ないため。ADR 0068 §10）
    let server_pid = server_process_id(&handle);
    let process = server_pid.and_then(open_process);
    if let Err(reason) = check_server_owner(&handle, process.as_ref()) {
        // 何も読み書きせずに閉じる（相手には切断に見える）
        drop(handle);
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, reason));
    }
    let image_path = process
        .as_ref()
        .and_then(image_path_of)
        .map(|path| long_path_name(&path));
    drop(process);
    let server = ServerProcess {
        pid: server_pid,
        image_path,
    };
    Ok((NamedPipeDuplex::new(PipeSlot::new(handle, None))?, server))
}

/// `connect` と `connect_duplex` が、パイプの持ち主の確認で断ったときの理由。ほかの誤りは `None`。
pub fn owner_rejection(e: &io::Error) -> Option<PeerRejection> {
    e.get_ref()?.downcast_ref::<PeerRejection>().copied()
}

/// 受け口を作れなかった `name` を、いまだれが持っているか（起動の失敗の記録用）。持ち主を読む権利だけで開いて、
/// すぐ閉じる（何も読み書きしない）。
pub fn name_holder(name: &str) -> NameHolder {
    let own = current_user_sid().ok();
    let owner = open_pipe(name, READ_CONTROL).and_then(|handle| pipe_owner_sid(&handle));
    name_holder_of(
        own.as_deref(),
        owner.as_deref().map_err(std::io::Error::kind),
    )
}

/// つないだパイプの持ち主が自分と同じかを確かめる（ADR 0068 §2 の 2）。判断は `peer::verify_pipe_owner` で、
/// ここは OS から取るだけ。取るのは、パイプそのものの持ち主の SID（主。受ける側の PID に依らない）と、受ける側
/// のプロセス（`process`。開いたもの）のトークンの利用者の SID、パイプのセッション番号。
///
/// 比べるのはトークンの「ユーザー」の SID なので、UAC で昇格したつなぐ側と、昇格していない受ける側の組み合わせでも
/// 同じになる。相手のトークンを開けないとき（別の利用者のプロセスなど）は、取れないとして断る。
fn check_server_owner(
    handle: &OwnedHandle,
    process: Option<&OwnedHandle>,
) -> Result<(), PeerRejection> {
    let own_sid = current_user_sid().ok();
    let own = SessionUser {
        user_sid: own_sid.as_deref(),
        session: current_session_id().ok(),
    };
    let object_owner = pipe_owner_sid(handle).ok();
    let server_sid = process.and_then(|process| user_sid_of(process.as_raw_handle()).ok());
    let server = SessionUser {
        user_sid: server_sid.as_deref(),
        session: server_session_id(handle),
    };
    verify_pipe_owner(own, object_owner.as_deref(), server)
}

/// パイプそのもの（オブジェクト）の持ち主の SID の文字列。開いたハンドルは `GENERIC_READ`（`READ_CONTROL` を含む）。
fn pipe_owner_sid(handle: &OwnedHandle) -> io::Result<String> {
    let mut owner: PSID = ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: handle は開いたパイプのハンドル。owner と sd は書ける場所で、この呼び出しの間生きている。成功すると
    // sd に OS が LocalAlloc した記述子が入り（解放は下の LocalMem）、owner はその中を指す。ほかは要らないので null。
    let status = unsafe {
        GetSecurityInfo(
            handle.as_raw_handle(),
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut sd,
        )
    };
    let _sd = LocalMem(sd);
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    if owner.is_null() {
        return Err(no_owner());
    }
    // SAFETY: owner は有効な SID で、sd（_sd が落ちるまで生きている）の中を指す。
    unsafe { sid_to_string(owner) }
}

/// パイプはあるが、持ち主が付いていない（「無い」ではないので、`NotFound` にしない。`name_holder`）
fn no_owner() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "pipe has no owner")
}

/// 相手（サーバー）のセッション番号。取れなければ `None`。
fn server_session_id(handle: &OwnedHandle) -> Option<u32> {
    let mut session = 0u32;
    // SAFETY: handle は開いたパイプのクライアント側。session は書ける u32 で、この呼び出しの間生きている。
    let ok = unsafe { GetNamedPipeServerSessionId(handle.as_raw_handle(), &mut session) };
    (ok != FALSE).then_some(session)
}

/// 相手（サーバー）のプロセスの番号。取れなければ `None`（相手を確かめられないので、使う側が判断する）。
fn server_process_id(handle: &OwnedHandle) -> Option<u32> {
    let mut pid = 0u32;
    // SAFETY: handle は開いたパイプのクライアント側。pid は書ける u32 で、この呼び出しの間生きている。
    let ok = unsafe { GetNamedPipeServerProcessId(handle.as_raw_handle(), &mut pid) };
    (ok != FALSE).then_some(pid)
}

/// このプロセスのユーザーの SID（`S-1-5-21-…`）。
pub fn current_user_sid() -> io::Result<String> {
    // SAFETY: GetCurrentProcess は引数を取らず、閉じなくてよい疑似ハンドルを返す。
    user_sid_of(unsafe { GetCurrentProcess() })
}

/// `process` のトークンのユーザーの SID の文字列。トークンを開けない・読めないときは誤り。
fn user_sid_of(process: HANDLE) -> io::Result<String> {
    let mut raw_token: HANDLE = ptr::null_mut();
    // SAFETY: process は有効なプロセスのハンドル（呼ぶ側が生かしている。疑似ハンドルでもよい）。raw_token には
    // 開いたトークンが書かれる（成功したときだけ。所有は下の own_handle）。
    let ok = unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut raw_token) };
    if ok == FALSE {
        return Err(io::Error::last_os_error());
    }
    let token = own_handle(raw_token)?;

    let mut needed = 0u32;
    // SAFETY: 大きさを聞くだけ（バッファは null、長さ 0）。失敗（ERROR_INSUFFICIENT_BUFFER）で needed が埋まる。
    unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            ptr::null_mut(),
            0,
            &mut needed,
        )
    };
    if (needed as usize) < size_of::<TOKEN_USER>() {
        return Err(io::Error::last_os_error());
    }
    // TOKEN_USER はポインタを含むので、ポインタの境界に揃ったバッファ（usize の並び）で受ける
    let mut buf = vec![0usize; (needed as usize).div_ceil(size_of::<usize>())];
    // SAFETY: buf は needed バイト以上あり、usize（ポインタ）の境界に揃っていて、この呼び出しの間生きている。
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buf.as_mut_ptr().cast(),
            needed,
            &mut needed,
        )
    };
    if ok == FALSE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: 成功したので、buf の先頭は TOKEN_USER（揃いと大きさは上で確かめた）。Sid は buf の中を指し、
    // buf は下で使い終わるまで生きている。
    let sid = unsafe { (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    // SAFETY: sid は上の有効な SID（buf が生きている）。
    unsafe { sid_to_string(sid) }
}

/// SID の文字列（`S-1-5-21-…`）。
///
/// # Safety
/// `sid` は有効な SID を指し、この呼び出しの間生きていること。
unsafe fn sid_to_string(sid: PSID) -> io::Result<String> {
    let mut text: *mut u16 = ptr::null_mut();
    // SAFETY: sid は呼ぶ側の約束で有効。text には OS が LocalAlloc した文字列を書く
    // （成功したときだけ。解放は下の LocalMem）。
    let ok = unsafe { ConvertSidToStringSidW(sid, &mut text) };
    if ok == FALSE {
        return Err(io::Error::last_os_error());
    }
    let _free = LocalMem(text.cast());
    let mut len = 0usize;
    // SAFETY: text は NUL で終わる UTF-16（ConvertSidToStringSidW の約束）で、_free が落ちるまで生きている。
    // NUL より先は読まない。
    while unsafe { *text.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: text から len 個は上で読めた範囲で、_free が落ちるまで生きていて、ほかから書かれない。
    let units = unsafe { std::slice::from_raw_parts(text, len) };
    String::from_utf16(units)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "SID is not valid UTF-16"))
}

/// このプロセスの Windows のセッション番号。
pub fn current_session_id() -> io::Result<u32> {
    let mut session = 0u32;
    // SAFETY: GetCurrentProcessId は引数を取らない。session は書ける u32 で、この呼び出しの間生きている。
    let ok = unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) };
    if ok == FALSE {
        return Err(io::Error::last_os_error());
    }
    Ok(session)
}

/// このプロセスのユーザーとセッションのパイプの名前（`pipe_name`）。
pub fn current_pipe_name() -> io::Result<String> {
    pipe_name(&current_user_sid()?, current_session_id()?)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "unexpected user SID format"))
}

// Windows の CI（W1-d）か実機で流れる。Mac では流れない。
#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::ClientError;
    use crate::server::Server;
    use std::sync::atomic::AtomicU32;
    use std::thread;
    use std::time::Duration;
    use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;
    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo, SE_KERNEL_OBJECT,
    };
    use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;

    static NEXT_NAME: AtomicU32 = AtomicU32::new(0);

    /// テストごとに別の名前（動いているエンジンの名前とぶつけない）
    fn unique_name() -> String {
        format!(
            r"\\.\pipe\ikari-ime-test-{}-{}",
            std::process::id(),
            NEXT_NAME.fetch_add(1, Ordering::Relaxed)
        )
    }

    fn long() -> Duration {
        ikari_testtime::ms(10_000)
    }

    /// 本体をそのまま返すサーバー。閉じる手段と、受け付けのスレッドを返す。
    fn echo_server(name: &str) -> (ListenerCloser, thread::JoinHandle<io::Result<()>>) {
        let listener = NamedPipeListener::bind(name, Port::Engine).unwrap();
        let closer = listener.closer();
        let thread = thread::spawn(move || {
            Server::new(listener).serve(|| |body: &[u8]| Some(body.to_vec()))
        });
        (closer, thread)
    }

    /// 受け付けを 1 回だけ行うスレッド。
    fn accept_once(name: &str) -> thread::JoinHandle<NamedPipeDuplex> {
        let mut listener = NamedPipeListener::bind(name, Port::Engine).unwrap();
        thread::spawn(move || listener.accept().unwrap().unwrap())
    }

    #[test]
    fn round_trip_and_server_pid() {
        let name = unique_name();
        let (closer, server) = echo_server(&name);
        let client = connect(&name).unwrap();
        assert_eq!(client.request(b"ping", long()).unwrap(), b"ping");
        assert_eq!(client.server_pid(), Some(std::process::id()));
        // 2 本目（受け付けのあと次のインスタンスがあること）
        let second = connect(&name).unwrap();
        assert_eq!(second.request(b"pong", long()).unwrap(), b"pong");
        drop(client);
        drop(second);
        closer.shutdown();
        server.join().unwrap().unwrap();
    }

    #[test]
    fn concurrent_requests_on_one_connection() {
        let name = unique_name();
        let (closer, server) = echo_server(&name);
        let client = Arc::new(connect(&name).unwrap());
        let workers: Vec<_> = (0..8u8)
            .map(|i| {
                let client = Arc::clone(&client);
                thread::spawn(move || {
                    let body = vec![i; 1000 + usize::from(i)];
                    assert_eq!(client.request(&body, long()).unwrap(), body);
                })
            })
            .collect();
        for worker in workers {
            worker.join().unwrap();
        }
        drop(client);
        closer.shutdown();
        server.join().unwrap().unwrap();
    }

    #[test]
    fn first_instance_rejects_a_second_listener_with_the_same_name() {
        let name = unique_name();
        let _first = NamedPipeListener::bind(&name, Port::Engine).unwrap();
        let err = NamedPipeListener::bind(&name, Port::Engine).err().unwrap();
        assert!(is_code(&err, ERROR_ACCESS_DENIED), "{err:?}");
    }

    /// 同じ名前のインスタンスを、もう 1 つ作ってみる
    fn create_one_more(name: &str) -> io::Result<OwnedHandle> {
        let sddl = crate::os::pipe_dacl_sddl(&current_user_sid().unwrap()).unwrap();
        create_instance(
            &to_wide(name).unwrap(),
            &to_wide(&sddl).unwrap(),
            pipe_instances(Port::Settings),
            false,
        )
    }

    fn assert_all_instances_exist(name: &str) {
        let err = create_one_more(name).expect_err("the count is at the limit");
        assert!(is_code(&err, ERROR_PIPE_BUSY), "{err:?}");
    }

    /// この名前のインスタンスは、つなぐ前、つないでいる間、切れたあとのどれでも、すべて受け口が持っている
    #[test]
    fn the_listener_keeps_every_instance() {
        let name = unique_name();
        let mut listener = NamedPipeListener::bind(&name, Port::Settings).unwrap();
        assert_all_instances_exist(&name);
        let client = connect_duplex(&name).unwrap();
        let served = listener.accept().unwrap().unwrap();
        assert_all_instances_exist(&name);
        drop(client);
        drop(served);
        assert_all_instances_exist(&name);
        // 閉じる指示のあとも、受け口を落とすまでは持っている
        listener.closer().shutdown();
        assert!(listener.accept().unwrap().is_none());
        assert_all_instances_exist(&name);
        drop(listener);
        assert_eq!(name_holder(&name), NameHolder::Free);
    }

    /// 上限より多い回数つないでも、インスタンスを使い回して受け続ける
    #[test]
    fn instances_are_reused_beyond_the_limit() {
        let name = unique_name();
        let mut listener = NamedPipeListener::bind(&name, Port::Settings).unwrap();
        let rounds = pipe_instances(Port::Settings) * 3;
        let server = thread::spawn(move || {
            for _ in 0..rounds {
                // 相手が確認を終えて閉じるのを待ってから、インスタンスを返す
                let (mut reader, _writer, _shutdown) = listener.accept().unwrap().unwrap().split();
                let mut rest = Vec::new();
                reader.read_to_end(&mut rest).unwrap();
                assert!(rest.is_empty());
            }
        });
        for _ in 0..rounds {
            drop(connect_duplex(&name).unwrap());
        }
        server.join().unwrap();
    }

    /// 全部のインスタンスが使われている間の受け付けは、1 つ返ってくるまで待つ。閉じる指示でも起きる
    #[test]
    fn accept_waits_for_an_instance_to_come_back() {
        let name = unique_name();
        let mut listener = NamedPipeListener::bind(&name, Port::Settings).unwrap();
        let closer = listener.closer();
        let count = pipe_instances(Port::Settings);
        let (served_tx, served_rx) = std::sync::mpsc::channel();
        let server = thread::spawn(move || {
            while let Some(conn) = listener.accept().unwrap() {
                served_tx.send(conn).unwrap();
            }
        });
        let mut pairs = Vec::new();
        for _ in 0..count {
            let client = connect_duplex(&name).unwrap();
            pairs.push((client, served_rx.recv_timeout(long()).unwrap()));
        }
        let busy = connect_duplex(&name).err().unwrap();
        assert!(is_code(&busy, ERROR_PIPE_BUSY), "{busy:?}");
        drop(pairs.pop());
        let again = connect_duplex(&name).unwrap();
        pairs.push((again, served_rx.recv_timeout(long()).unwrap()));
        closer.shutdown();
        server.join().unwrap();
    }

    /// 接続を渡す前に次を待たせてあるので、次の `accept` を呼ぶ前に来た相手もつながる
    #[test]
    fn the_next_client_can_connect_before_accept_is_called_again() {
        let name = unique_name();
        let mut listener = NamedPipeListener::bind(&name, Port::Settings).unwrap();
        let mut held = Vec::new();
        for _ in 0..pipe_instances(Port::Settings) {
            // `open_pipe` のやり直し（ふさがっているとき）に頼らず、1 回でつながること
            // SAFETY: 名前は NUL で終わる UTF-16。ほかは null。返り値は own_handle が所有する
            let client = own_handle(unsafe {
                CreateFileW(
                    to_wide(&name).unwrap().as_ptr(),
                    CLIENT_ACCESS,
                    FILE_SHARE_NONE,
                    ptr::null(),
                    OPEN_EXISTING,
                    CLIENT_FLAGS,
                    ptr::null_mut(),
                )
            })
            .expect("an instance is waiting");
            held.push((client, listener.accept().unwrap().unwrap()));
        }
    }

    /// ふさがっている間はやり直して、つながるまで待つ
    fn connect_patiently(name: &str) -> Client {
        let started = std::time::Instant::now();
        loop {
            match connect(name) {
                Ok(client) => return client,
                Err(e) if is_code(&e, ERROR_PIPE_BUSY) && started.elapsed() < long() => {}
                Err(e) => panic!("{e:?}"),
            }
        }
    }

    /// 同時につなぐ相手が、全員つながって返事を受け取る
    #[test]
    fn simultaneous_clients_are_all_served() {
        const CLIENTS: usize = 32;
        let name = unique_name();
        let (closer, server) = echo_server(&name);
        let gate = Arc::new(std::sync::Barrier::new(CLIENTS));
        let clients: Vec<_> = (0..CLIENTS)
            .map(|i| {
                let (name, gate) = (name.clone(), Arc::clone(&gate));
                thread::spawn(move || {
                    gate.wait();
                    let client = connect_patiently(&name);
                    let body = i.to_string().into_bytes();
                    assert_eq!(client.request(&body, long()).unwrap(), body);
                    // 全員がつながっている状態を作ってから閉じる
                    gate.wait();
                })
            })
            .collect();
        for client in clients {
            client.join().unwrap();
        }
        closer.shutdown();
        server.join().unwrap().unwrap();
    }

    /// 上限を超えた接続は断り、つながっている相手と、そのあとの相手は受け続ける（実際のパイプと `Server`）
    #[test]
    fn a_connection_over_the_limit_is_refused_and_the_server_goes_on() {
        let name = unique_name();
        let listener = NamedPipeListener::bind(&name, Port::Settings).unwrap();
        let closer = listener.closer();
        let (refused_tx, refused_rx) = std::sync::mpsc::channel();
        let server = thread::spawn(move || {
            Server::for_port(listener, Port::Settings)
                .on_refuse(move |reason| refused_tx.send(reason).unwrap())
                .serve(|| |body: &[u8]| Some(body.to_vec()))
        });
        let mut clients: Vec<Client> = (0..crate::limits::SETTINGS_MAX_CONNECTIONS)
            .map(|_| {
                let client = connect_patiently(&name);
                assert_eq!(client.request(b"in", long()).unwrap(), b"in");
                client
            })
            .collect();
        for _ in 0..2 {
            // 切られるのが、相手の確認の途中か、つながったあとかは決まらない。どちらでも使えない
            if let Ok(over) = connect(&name) {
                assert!(over.request(b"over", long()).is_err());
            }
            assert_eq!(
                refused_rx.recv_timeout(long()).unwrap(),
                crate::limits::Refusal::TooManyConnections
            );
        }
        for client in &clients {
            assert_eq!(client.request(b"still", long()).unwrap(), b"still");
        }
        drop(clients.pop());
        // 1 本空けば、また受ける（サーバーが切断に気づくまでの間は断られうる）
        let started = std::time::Instant::now();
        while !connect(&name).is_ok_and(|c| c.request(b"again", long()).is_ok()) {
            assert!(started.elapsed() < long(), "never accepted again");
        }
        closer.shutdown();
        drop(clients);
        server.join().unwrap().unwrap();
    }

    /// 受け口を先に落としても、残った接続は使え、それが終われば名前が空く
    #[test]
    fn the_name_is_released_after_the_last_connection_outlives_the_listener() {
        let name = unique_name();
        let mut listener = NamedPipeListener::bind(&name, Port::Settings).unwrap();
        let (client, _) = connect_duplex(&name).unwrap();
        let served = listener.accept().unwrap().unwrap();
        drop(listener);
        assert_ne!(name_holder(&name), NameHolder::Free);
        let (mut reader, _w, _s) = served.split();
        let (client_reader, mut writer, closer) = client.split();
        writer.write_all(b"x").unwrap();
        let mut got = [0u8; 1];
        reader.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"x");
        closer.shutdown();
        drop((reader, _w, _s, client_reader, writer));
        assert_eq!(name_holder(&name), NameHolder::Free);
        drop(NamedPipeListener::bind(&name, Port::Settings).unwrap());
    }

    /// 持ち主が付いていないパイプは、「だれも持っていない」にしない
    #[test]
    fn a_pipe_without_an_owner_is_not_free() {
        assert_eq!(
            name_holder_of(Some("S-1-5-21-1"), Err(no_owner().kind())),
            NameHolder::Unknown
        );
    }

    #[test]
    fn name_holder_tells_free_and_own_names_apart() {
        let name = unique_name();
        assert_eq!(name_holder(&name), NameHolder::Free);
        let _listener = NamedPipeListener::bind(&name, Port::Settings).unwrap();
        assert_eq!(name_holder(&name), NameHolder::SameUser);
    }

    #[test]
    fn rejects_remote_clients() {
        assert_ne!(PIPE_MODE & PIPE_REJECT_REMOTE_CLIENTS, 0);
        let name = unique_name();
        let _listener = NamedPipeListener::bind(&name, Port::Engine).unwrap();
        // 同じ機械でも、`\\localhost\pipe\…` は SMB を通るのでリモートとして扱われ、拒まれる。
        // （SMB のサーバーが止まっている機械でも、開けないことに変わりはない）
        let remote = name.replacen(r"\\.\", r"\\localhost\", 1);
        assert!(connect_duplex(&remote).is_err());
    }

    #[test]
    fn dacl_allows_only_the_user_and_system() {
        let name = unique_name();
        let server = accept_once(&name);
        let (client, _) = connect_duplex(&name).unwrap();
        let _server_side = server.join().unwrap();

        let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: クライアントのハンドルは GENERIC_READ（READ_CONTROL を含む）で開いている。sd には OS が
        // LocalAlloc した記述子を書く（解放は下の LocalMem）。所有者などは要らないので null。
        let status = unsafe {
            GetSecurityInfo(
                client.slot.handle.as_raw_handle(),
                SE_KERNEL_OBJECT,
                DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                &mut sd,
            )
        };
        assert_eq!(status, 0);
        let _sd = LocalMem(sd);
        let mut text: *mut u16 = ptr::null_mut();
        // SAFETY: sd は上の有効な記述子。text には OS が LocalAlloc した文字列を書く（解放は下の LocalMem）。
        let ok = unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                sd,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut text,
                ptr::null_mut(),
            )
        };
        assert_ne!(ok, FALSE);
        let _text = LocalMem(text.cast());
        let mut len = 0usize;
        // SAFETY: text は NUL で終わる UTF-16 で、_text が落ちるまで生きている。
        while unsafe { *text.add(len) } != 0 {
            len += 1;
        }
        // SAFETY: text から len 個は上で読めた範囲。
        let sddl = String::from_utf16(unsafe { std::slice::from_raw_parts(text, len) }).unwrap();

        let sid = current_user_sid().unwrap();
        assert!(sddl.starts_with("D:P"), "{sddl}");
        assert_eq!(sddl.matches('(').count(), 2, "{sddl}");
        // SDDL の文字列化は、よく知られた SID を別名に省略する。組み込みの管理者（RID 500。GitHub の
        // ランナーのユーザーがこれ）は `LA`。SID のままの形か、RID 500 のときの `LA` のどちらかを許す
        let is_builtin_admin = sid.ends_with("-500");
        assert!(
            sddl.contains(&format!(";;;{sid})")) || (is_builtin_admin && sddl.contains(";;;LA)")),
            "{sddl}"
        );
        assert!(sddl.contains(";;;SY)"), "{sddl}");
    }

    #[test]
    fn server_closing_disconnects_the_client() {
        let name = unique_name();
        let server = accept_once(&name);
        let client = connect(&name).unwrap();
        let (_reader, _writer, shutdown) = server.join().unwrap().split();
        shutdown.shutdown();
        assert_eq!(
            client.request(b"x", long()).unwrap_err(),
            ClientError::Disconnected
        );
    }

    #[test]
    fn peer_drop_gives_eof() {
        let name = unique_name();
        let server = accept_once(&name);
        let (client, _) = connect_duplex(&name).unwrap();
        let (mut reader, _writer, _shutdown) = server.join().unwrap().split();
        let (_client_reader, mut client_writer, client_shutdown) = client.split();
        client_writer.write_all(b"xy").unwrap();
        drop(client_writer);
        client_shutdown.shutdown();
        let mut all = Vec::new();
        reader.read_to_end(&mut all).unwrap();
        assert_eq!(all, b"xy");
    }

    /// 相手のパスの規則（設定の口の S3）: 断った接続は切られ、受け口は次の接続を待ち続ける。規則が受けるのは、
    /// 相手（ここでは同じテストの exe）のフルパス
    #[test]
    fn require_client_refuses_by_the_peer_path_and_keeps_listening() {
        let name = unique_name();
        let own = long_path_name(&std::env::current_exe().unwrap().to_string_lossy());
        let calls = Arc::new(AtomicU32::new(0));
        let seen = Arc::clone(&calls);
        let expected = own.clone();
        let mut listener = NamedPipeListener::bind(&name, Port::Engine)
            .unwrap()
            .require_client(Box::new(move |peer| {
                assert!(peer.eq_ignore_ascii_case(&expected), "{peer} vs {expected}");
                // 最初の 1 本は断り、次は通す
                if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                    Err(PeerRejection::NotThePeer)
                } else {
                    Ok(())
                }
            }));
        let server = thread::spawn(move || listener.accept().unwrap().unwrap());
        let (refused, _) = connect_duplex(&name).unwrap();
        let (mut refused_reader, _w, _s) = refused.split();
        let mut rest = Vec::new();
        // 切られたので、何も来ずに終わる（EOF か切断の誤り）
        let _ = refused_reader.read_to_end(&mut rest);
        assert!(rest.is_empty());
        let (accepted, _) = connect_duplex(&name).unwrap();
        let (mut reader, _writer, _shutdown) = server.join().unwrap().split();
        let (_client_reader, mut client_writer, client_shutdown) = accepted.split();
        client_writer.write_all(b"ok").unwrap();
        drop(client_writer);
        client_shutdown.shutdown();
        let mut all = Vec::new();
        reader.read_to_end(&mut all).unwrap();
        assert_eq!(all, b"ok");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn shutdown_wakes_a_blocked_reader_and_fails_writes() {
        let name = unique_name();
        let server = accept_once(&name);
        let (client, _) = connect_duplex(&name).unwrap();
        let _server_side = server.join().unwrap();
        let (mut reader, mut writer, shutdown) = client.split();
        let blocked = thread::spawn(move || {
            let mut buf = [0u8; 1];
            reader.read(&mut buf).unwrap()
        });
        // 読みが待ちに入るのを少し待つ（入る前に閉じても、閉じる指示のイベントで同じく起きる）
        thread::sleep(ikari_testtime::ms(100));
        shutdown.shutdown();
        assert_eq!(blocked.join().unwrap(), 0);
        assert_eq!(
            writer.write(b"x").unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
        // 何度呼んでもよい
        shutdown.shutdown();
    }

    #[test]
    fn closer_ends_a_waiting_accept() {
        let name = unique_name();
        let mut listener = NamedPipeListener::bind(&name, Port::Engine).unwrap();
        let closer = listener.closer();
        let waiting = thread::spawn(move || listener.accept().map(|c| c.is_none()));
        thread::sleep(ikari_testtime::ms(100));
        closer.shutdown();
        assert!(waiting.join().unwrap().unwrap());
    }

    #[test]
    fn write_gives_up_at_the_deadline_when_the_peer_never_reads() {
        let name = unique_name();
        let server = accept_once(&name);
        let (client, _) = connect_duplex(&name).unwrap();
        // 相手はつないだまま読まない（固まったエンジンの役）
        let _server_side = server.join().unwrap();
        let (_reader, mut writer, _shutdown) = client.split();
        let chunk = vec![0u8; PIPE_BUFFER_BYTES as usize];
        let started = std::time::Instant::now();
        // バッファが埋まるまでは進む。埋まったら 1 回の書きが締め切りで TimedOut になる
        let err = loop {
            if let Err(e) = writer.write(&chunk) {
                break e;
            }
            assert!(started.elapsed() < long(), "write never blocked");
        };
        assert_eq!(err.kind(), io::ErrorKind::TimedOut, "{err:?}");
        // 下限は締め切りの半分にとどめる。Windows の待ちはタイマーの粒度（約 15.6ms）で
        // 締め切りより少し早く戻ることがあり、厳密に比べると揺れる（#427）。
        // 見たいのは「待たずに即失敗しない」ことと「締め切りの数倍以内で返る」こと
        // （上は、書きが固まらないことをループ内の long() の検査が受け持つ）
        assert!(started.elapsed() >= WRITE_DEADLINE / 2);
    }

    #[test]
    fn missing_pipe_fails_fast() {
        let err = connect_duplex(&unique_name()).err().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::NotFound, "{err:?}");
    }

    /// 同じ利用者・同じセッションの受け口には、持ち主の確認を通ってつながる（自分のプロセスどうし）
    #[test]
    fn the_owner_of_an_own_pipe_is_accepted() {
        let name = unique_name();
        let server = accept_once(&name);
        let (client, server_info) = connect_duplex(&name).unwrap();
        let _server_side = server.join().unwrap();
        assert_eq!(server_info.pid, Some(std::process::id()));
        let process = server_info.pid.and_then(open_process);
        assert_eq!(
            check_server_owner(&client.slot.handle, process.as_ref()),
            Ok(()),
            "same user and session"
        );
        // 相手のプロセスが開けなければ、持ち主を確かめられないので断る
        assert_eq!(
            check_server_owner(&client.slot.handle, None),
            Err(PeerRejection::NoPeerOwner)
        );
    }

    /// パイプそのものの持ち主は、作った利用者の SID（昇格した管理者のトークンでも。SDDL で明示している。FB-1）
    #[test]
    fn the_pipe_object_is_owned_by_the_user() {
        let name = unique_name();
        let server = accept_once(&name);
        let (client, _) = connect_duplex(&name).unwrap();
        let _server_side = server.join().unwrap();
        assert_eq!(
            pipe_owner_sid(&client.slot.handle).unwrap(),
            current_user_sid().unwrap()
        );
    }

    /// つないだ相手のパスは、同じハンドルから取れる（FB-2）。自分のプロセスどうしなので、自分の exe
    #[test]
    fn connect_returns_the_server_image_path() {
        let name = unique_name();
        let server = accept_once(&name);
        let (_client, info) = connect_duplex(&name).unwrap();
        let _server_side = server.join().unwrap();
        let expected = long_path_name(&std::env::current_exe().unwrap().to_string_lossy());
        let path = info.image_path.expect("the path of the server");
        assert!(path.eq_ignore_ascii_case(&expected), "{path} vs {expected}");
    }

    #[test]
    fn owner_rejection_reads_only_the_owner_refusal() {
        let refused = io::Error::new(io::ErrorKind::PermissionDenied, PeerRejection::OtherUser);
        assert_eq!(owner_rejection(&refused), Some(PeerRejection::OtherUser));
        assert_eq!(
            owner_rejection(&io::Error::from(io::ErrorKind::NotFound)),
            None
        );
    }

    #[test]
    fn current_user_names() {
        let sid = current_user_sid().unwrap();
        assert!(sid.starts_with("S-1-"), "{sid}");
        let session = current_session_id().unwrap();
        let name = current_pipe_name().unwrap();
        assert!(name.ends_with(&format!("{sid}-s{session}")), "{name}");
    }

    /// 1 口の同時接続の上限を実機で測る（#771。製品の値は決めない。`--ignored --nocapture` で表を出す）。
    /// 段階（1 本、半分、上限）でつないだまま、全接続に 1 本ずつ順に要求して応答時間を測り、
    /// 上限 + 1 本目の拒否、拒否後の既存接続、閉じたあとの再接続、全接続の同時の要求も測る。
    fn measure_port(port: Port) {
        let max = crate::limits::limits(port).max_connections;
        let name = unique_name();
        let listener = NamedPipeListener::bind(&name, port).unwrap();
        let closer = listener.closer();
        let refused = Arc::new(AtomicU32::new(0));
        let refused_in_server = Arc::clone(&refused);
        let server = thread::spawn(move || {
            Server::for_port(listener, port)
                .on_refuse(move |_| {
                    refused_in_server.fetch_add(1, Ordering::Relaxed);
                })
                .serve(|| |body: &[u8]| Some(body.to_vec()))
        });
        let stats = |mut v: Vec<Duration>| {
            v.sort();
            let at = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
            format!(
                "n={} p50={:?} p99={:?} max={:?}",
                v.len(),
                at(0.5),
                at(0.99),
                v[v.len() - 1]
            )
        };
        let round = |clients: &[Client], times: usize| {
            let mut v = Vec::new();
            for _ in 0..times {
                for c in clients {
                    let t = std::time::Instant::now();
                    assert_eq!(c.request(b"x", long()).unwrap(), b"x");
                    v.push(t.elapsed());
                }
            }
            v
        };
        println!(
            "[{port:?}] max_connections={max} instances={}",
            pipe_instances(port)
        );
        let mut clients: Vec<Client> = Vec::new();
        let mut steps = vec![1, 4, max / 4, max / 2, max];
        steps.retain(|&n| n >= 1 && n <= max);
        steps.dedup();
        let mut connect_times = Vec::new();
        for &n in &steps {
            while clients.len() < n {
                let t = std::time::Instant::now();
                clients.push(connect_patiently(&name));
                connect_times.push(t.elapsed());
            }
            println!(
                "[{port:?}] open={n} sequential request: {}",
                stats(round(&clients, 100))
            );
        }
        println!(
            "[{port:?}] connect time (all {max}): {}",
            stats(connect_times)
        );
        // 全接続から同時に要求する
        let shared: Vec<Arc<Client>> = clients.drain(..).map(Arc::new).collect();
        let workers: Vec<_> = shared
            .iter()
            .map(|c| {
                let c = Arc::clone(c);
                thread::spawn(move || {
                    (0..50)
                        .map(|_| {
                            let t = std::time::Instant::now();
                            assert_eq!(c.request(b"x", long()).unwrap(), b"x");
                            t.elapsed()
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let all: Vec<Duration> = workers
            .into_iter()
            .flat_map(|w| w.join().unwrap())
            .collect();
        println!("[{port:?}] concurrent on {max} connections: {}", stats(all));
        // 上限 + 1 本目
        let t = std::time::Instant::now();
        let over = connect(&name);
        let over_connect = t.elapsed();
        let over_result = match over {
            Ok(c) => format!(
                "connected, request -> {:?}",
                c.request(b"over", long()).map(|_| ())
            ),
            Err(e) => format!("connect failed: {e:?}"),
        };
        println!("[{port:?}] max+1: {over_result} (connect {over_connect:?})");
        let started = std::time::Instant::now();
        while refused.load(Ordering::Relaxed) == 0 && started.elapsed() < long() {
            thread::sleep(Duration::from_millis(5));
        }
        println!(
            "[{port:?}] refusals counted by server: {}",
            refused.load(Ordering::Relaxed)
        );
        let alive = shared
            .iter()
            .filter(|c| c.request(b"still", long()).is_ok())
            .count();
        println!("[{port:?}] existing connections still working after refusal: {alive}/{max}");
        // 1 本閉じて、新しい接続が通るまで
        let mut shared = shared;
        drop(shared.pop());
        let t = std::time::Instant::now();
        let mut tries = 0;
        let reconnected = loop {
            tries += 1;
            if let Ok(c) = connect(&name)
                && c.request(b"again", long()).is_ok()
            {
                break Some(c);
            }
            if t.elapsed() > long() {
                break None;
            }
            thread::sleep(Duration::from_millis(2));
        };
        println!(
            "[{port:?}] reconnect after closing one: {} after {:?} ({tries} tries)",
            if reconnected.is_some() {
                "ok"
            } else {
                "FAILED"
            },
            t.elapsed()
        );
        // 全部閉じてから、もう一度上限までつなげる
        drop(reconnected);
        drop(shared);
        let t = std::time::Instant::now();
        let mut again = Vec::new();
        for _ in 0..max {
            let started = std::time::Instant::now();
            loop {
                match connect(&name) {
                    Ok(c) if c.request(b"r", long()).is_ok() => {
                        again.push(c);
                        break;
                    }
                    _ => {
                        assert!(started.elapsed() < long(), "could not refill");
                        thread::sleep(Duration::from_millis(2));
                    }
                }
            }
        }
        println!(
            "[{port:?}] refill to max after closing all: {} ok in {:?}",
            again.len(),
            t.elapsed()
        );
        closer.shutdown();
        drop(again);
        server.join().unwrap().unwrap();
    }

    #[test]
    #[ignore = "実機の測定（#771）。--ignored --nocapture で流す"]
    fn measure_concurrency_engine_port() {
        measure_port(Port::Engine);
    }

    #[test]
    #[ignore = "実機の測定（#771）。--ignored --nocapture で流す"]
    fn measure_concurrency_settings_port() {
        measure_port(Port::Settings);
    }

    #[test]
    fn names_with_nul_are_rejected() {
        assert_eq!(
            to_wide("a\0b").unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }
}
