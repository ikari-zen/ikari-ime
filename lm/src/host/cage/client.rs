//! エンジンの側の、檻役への口（macOS。[`CageClient`] の libxpc の実装。ADR 0077 §3.2）。
//!
//! - 殻が仲立ちした匿名の口（`xpc_endpoint`）を持つ。つなぐたびに、相手の署名要件を付ける（合わない相手の返事は
//!   libxpc が落とす。最初の伝言は fd を付けない `hello`）。
//! - 子 1 つにつき接続 1 本（檻役は接続ごとに子を 1 つまで持ち、接続が無効になったら止めて回収する）。`launch` の
//!   前に、その接続でも `hello` を送り、返事を確かめる（[`check_hello`]）。確かめるまで fd を送らない。

use std::ffi::{CString, c_void};
use std::fs::File;
use std::io;
use std::os::fd::AsFd;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use super::xpc::{self, Connection, Kind, Obj};
use ikari_resource::{CoreAiPackage, ModelSpec};

use super::{
    CAGE_PROTOCOL_VERSION, CageChild, CageClient, CageLaunch, CageModel, CageNotes, CageRefused,
    CageReply, HELLO_REPLY_DEADLINE, HelloAnswer, INSTALL_REPLY_DEADLINE, LAUNCH_REPLY_DEADLINE,
    ModelFormKind, PRESET_LAUNCH_REPLY_DEADLINE, PeerCheck, STOP_REPLY_DEADLINE, check_hello, wire,
};

/// 檻役への匿名の口（エンジンの側）
#[derive(Debug)]
pub struct XpcCageClient {
    endpoint: Obj,
    requirement: CString,
}

impl XpcCageClient {
    /// 殻から届いた匿名の口を持つ。`requirement` は、相手（檻役）の署名要件
    ///
    /// # Safety
    /// `endpoint` は、呼び出しの間生きている libxpc の値（`xpc_endpoint_t`）であること。こちらは retain を足して
    /// 持つので、呼び出し側の参照はそのまま呼び出し側が返す
    pub unsafe fn from_endpoint(
        endpoint: *mut c_void,
        requirement: &str,
    ) -> io::Result<XpcCageClient> {
        let endpoint = Obj::retain(endpoint)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "null xpc endpoint"))?;
        XpcCageClient::from_obj(endpoint, requirement)
    }

    pub(super) fn from_obj(endpoint: Obj, requirement: &str) -> io::Result<XpcCageClient> {
        if endpoint.kind() != Kind::Endpoint {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not an xpc endpoint",
            ));
        }
        let requirement = CString::new(requirement)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "nul in peer requirement"))?;
        Ok(XpcCageClient {
            endpoint,
            requirement,
        })
    }

    /// 新しい接続を開く（相手の署名要件つき）
    fn open(&self) -> io::Result<Connection> {
        let conn = Connection::to_endpoint(&self.endpoint)?;
        // 返事の誤りは、それぞれの返事のハンドラで受ける。接続のハンドラは何もしない
        conn.on_event(|_| {});
        let required = conn.require_peer(&self.requirement);
        conn.resume();
        required?;
        Ok(conn)
    }

    /// 新しい接続で `hello` を済ませる
    fn greeted(&self) -> io::Result<Connection> {
        let conn = self.open()?;
        let answer = XpcCageClient::hello_on(&conn)?;
        check_hello(answer).map_err(|e| io::Error::new(io::ErrorKind::PermissionDenied, e))?;
        Ok(conn)
    }

    /// 取得した組の要求（`install` と `remove`）。ID、形、機種の語は、表の行から取る
    fn package_request(
        &self,
        op: &str,
        model: &'static ModelSpec,
        package: &'static CoreAiPackage,
        tar: Option<File>,
    ) -> io::Result<()> {
        let conn = self.greeted()?;
        let message = Obj::dictionary()?;
        message.set_str(wire::KEY_OP, op);
        message.set_u64(wire::KEY_VERSION, u64::from(CAGE_PROTOCOL_VERSION));
        message.set_str(wire::KEY_PRESET, model.id);
        message.set_str(wire::KEY_FORM, ModelFormKind::CoreAi.word());
        message.set_str(wire::KEY_ARCH, package.arch);
        if let Some(tar) = &tar {
            message.set_fd(wire::KEY_TAR, tar.as_fd());
        }
        let reply = request(&conn, &message, INSTALL_REPLY_DEADLINE)?;
        match reply_word(&reply) {
            Some(CageReply::Ok) => Ok(()),
            reply => Err(CageRefused { reply }.into_io()),
        }
    }

    fn hello_on(conn: &Connection) -> io::Result<HelloAnswer> {
        let message = Obj::dictionary()?;
        message.set_str(wire::KEY_OP, wire::OP_HELLO);
        message.set_u64(wire::KEY_VERSION, u64::from(CAGE_PROTOCOL_VERSION));
        let reply = request(conn, &message, HELLO_REPLY_DEADLINE)?;
        Ok(HelloAnswer {
            // 返事が届いた = libxpc が相手の署名要件を確かめた
            peer: PeerCheck::Verified,
            reply: reply_word(&reply),
            version: reply.get_u64(wire::KEY_VERSION),
        })
    }
}

impl CageClient for XpcCageClient {
    fn hello(&self) -> io::Result<HelloAnswer> {
        let conn = self.open()?;
        XpcCageClient::hello_on(&conn)
    }

    fn launch(&self, launch: CageLaunch) -> io::Result<Box<dyn CageChild>> {
        let conn = self.greeted()?;
        let notes = Arc::clone(&launch.notes);
        // 表のモデルの子だけ、終わり方を覚える
        let is_preset = matches!(launch.model, CageModel::Preset { .. });
        let clear_cache = is_preset && notes.crashed();
        let message = Obj::dictionary()?;
        message.set_str(wire::KEY_OP, wire::OP_LAUNCH);
        message.set_u64(wire::KEY_VERSION, u64::from(CAGE_PROTOCOL_VERSION));
        message.set_fd(wire::KEY_STDIN, launch.stdin.as_fd());
        message.set_fd(wire::KEY_STDOUT, launch.stdout.as_fd());
        // 表のモデル（版 2。ADR 0089 §8.1。形は版 3）は ID と装置と形の語だけ（fd を付けない）。檻役は子を起こす前に写しを用意して
        // 照らすので、返事の締め切りは長い（PRESET_LAUNCH_REPLY_DEADLINE。暫定）
        let deadline = match &launch.model {
            CageModel::Gguf { file, gpu } => {
                message.set_str(wire::KEY_GPU, gpu.word());
                message.set_fd(wire::KEY_MODEL, file.as_fd());
                LAUNCH_REPLY_DEADLINE
            }
            CageModel::Preset {
                model,
                compute,
                form,
            } => {
                message.set_str(wire::KEY_PRESET, model.id);
                message.set_str(wire::KEY_COMPUTE, compute.word());
                message.set_str(wire::KEY_FORM, form.kind().word());
                if let Some(arch) = form.arch() {
                    message.set_str(wire::KEY_ARCH, arch);
                }
                if clear_cache {
                    message.set_u64(wire::KEY_CLEAR_CACHE, 1);
                }
                PRESET_LAUNCH_REPLY_DEADLINE
            }
            CageModel::ArchProbe => {
                message.set_str(wire::KEY_PROBE, wire::PROBE_ARCH);
                LAUNCH_REPLY_DEADLINE
            }
        };
        // 伝言が fd の写しを持つ。子の側の端は、ここで閉じる（閉じないと、子が終わっても読み取りが終わらない）
        drop(launch);
        let reply = request(&conn, &message, deadline)?;
        drop(message);
        if is_preset {
            if reply.get_u64(wire::KEY_STALE_PACKAGE) == Some(1) {
                notes.set_stale_package(true);
            }
            notes.set_cache_kept(reply.get_u64(wire::KEY_CACHE_KEPT) == Some(1));
        }
        match (reply_word(&reply), reply.get_u64(wire::KEY_PID)) {
            (Some(CageReply::Ok), Some(pid)) => {
                let pid = u32::try_from(pid).map_err(|_| io::Error::other("cage pid range"))?;
                if clear_cache {
                    // 檻役が消した（消せなければ、檻役が覚えて次にもう一度消す）
                    notes.set_crashed(false);
                }
                Ok(Box::new(XpcCageChild {
                    conn: Some(conn),
                    pid,
                    notes: is_preset.then_some(notes),
                }))
            }
            (reply, _) => Err(CageRefused { reply }.into_io()),
        }
    }

    fn install(
        &self,
        model: &'static ModelSpec,
        package: &'static CoreAiPackage,
        tar: File,
    ) -> io::Result<()> {
        self.package_request(wire::OP_INSTALL, model, package, Some(tar))
    }

    fn remove(&self, model: &'static ModelSpec, package: &'static CoreAiPackage) -> io::Result<()> {
        self.package_request(wire::OP_REMOVE, model, package, None)
    }
}

/// 檻役が起動した子の持ち手。捨てると接続を取り消す（檻役が子を止めて回収する）
#[derive(Debug)]
struct XpcCageChild {
    conn: Option<Connection>,
    pid: u32,
    /// 終わり方を書く先（表のモデルの子だけ）
    notes: Option<Arc<CageNotes>>,
}

impl CageChild for XpcCageChild {
    fn pid(&self) -> u32 {
        self.pid
    }

    fn stop(&mut self) -> io::Result<()> {
        // 返事のあとも、来なくても、接続は捨てる（子は 1 接続に 1 つ）
        let Some(conn) = self.conn.take() else {
            return Ok(());
        };
        let message = Obj::dictionary()?;
        message.set_str(wire::KEY_OP, wire::OP_STOP);
        message.set_u64(wire::KEY_VERSION, u64::from(CAGE_PROTOCOL_VERSION));
        let reply = request(&conn, &message, STOP_REPLY_DEADLINE);
        // 止める前に異常に終わっていたか。返事が来なければ分からないので、異常とみなす（次に冷えた読み込みになるだけ）
        let crashed = reply
            .as_ref()
            .map_or(true, |r| r.get_u64(wire::KEY_CRASHED) == Some(1));
        if let Some(notes) = self.notes.as_ref().filter(|_| crashed) {
            notes.set_crashed(true);
        }
        let reply = reply?;
        match reply_word(&reply) {
            Some(CageReply::Ok) => Ok(()),
            word => Err(io::Error::other(format!(
                "cage stop: {}",
                word.map_or("bad-reply", CageReply::word)
            ))),
        }
    }
}

fn reply_word(reply: &Obj) -> Option<CageReply> {
    reply
        .get_str(wire::KEY_REPLY)
        .as_deref()
        .and_then(CageReply::from_word)
}

/// 送って、返事の辞書を `deadline` まで待つ。相手の確認で落とされた・接続が切れた・締め切りは誤り
pub(super) fn request(conn: &Connection, message: &Obj, deadline: Duration) -> io::Result<Obj> {
    let (tx, rx) = mpsc::sync_channel::<io::Result<Obj>>(1);
    conn.send_with_reply(message, move |reply| {
        let result = match xpc::kind_of(reply) {
            Kind::Dictionary => Obj::retain(reply).ok_or_else(|| io::Error::other("xpc reply")),
            Kind::PeerRequirement => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "cage peer requirement",
            )),
            Kind::ConnectionInvalid | Kind::ConnectionInterrupted => Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "cage connection",
            )),
            _ => Err(io::Error::other("cage reply")),
        };
        let _ = tx.try_send(result);
    });
    match rx.recv_timeout(deadline) {
        Ok(result) => result,
        Err(_) => Err(io::Error::new(io::ErrorKind::TimedOut, "cage reply")),
    }
}
