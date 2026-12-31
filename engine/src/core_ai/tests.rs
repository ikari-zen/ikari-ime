use std::io::Read;
use std::sync::atomic::AtomicU32;

use ikari_resource::model_by_id;
use ikari_resource::models::{EmbeddingTable, ManifestPin, PRODUCT_RERANKER_ID};
use ikari_stack::lm_cage::{
    CAGE_PROTOCOL_VERSION, CageChild, CageClient, CageLaunch, HelloAnswer, PeerCheck,
};

use super::*;
use crate::tests::{send, temp_engine_with_lm};

const TAR: &[u8] = b"tar bytes";
const SHA: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

fn models() -> &'static [ModelSpec] {
    let package = CoreAiPackage {
        arch: "h16g",
        source: ModelSource::Tar {
            url: "https://example.com/x",
            host: "example.com",
            sha256: SHA,
            size: TAR.len() as u64,
        },
        manifest: ManifestPin {
            sha256: SHA,
            size: 1,
        },
        table: EmbeddingTable {
            path: ikari_resource::core_ai::TABLE_FILE,
            rows: 1,
            dim: 1,
        },
    };
    vec![ModelSpec {
        core_ai: vec![package].leak(),
        ..*model_by_id(PRODUCT_RERANKER_ID).unwrap()
    }]
    .leak()
}

/// 決めた返事を順に返す檻役（尽きたら成功）。受けた tar の中身を覚える
#[derive(Debug, Default)]
struct FakeCage {
    replies: Mutex<Vec<io::Error>>,
    tars: Mutex<Vec<Vec<u8>>>,
    removes: AtomicU32,
    /// 真の間、返事を待たせる
    hold: AtomicBool,
}

impl FakeCage {
    fn answer(&self) -> io::Result<()> {
        while self.hold.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(1));
        }
        match self.replies.lock().unwrap().pop() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

impl CageClient for FakeCage {
    fn hello(&self) -> io::Result<HelloAnswer> {
        Ok(HelloAnswer {
            peer: PeerCheck::Verified,
            reply: Some(CageReply::Ok),
            version: Some(u64::from(CAGE_PROTOCOL_VERSION)),
        })
    }

    fn launch(&self, _launch: CageLaunch) -> io::Result<Box<dyn CageChild>> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }

    fn install(
        &self,
        model: &'static ModelSpec,
        package: &'static CoreAiPackage,
        mut tar: File,
    ) -> io::Result<()> {
        assert_eq!((model.id, package.arch), (PRODUCT_RERANKER_ID, "h16g"));
        let mut body = Vec::new();
        tar.read_to_end(&mut body).unwrap();
        self.tars.lock().unwrap().push(body);
        self.answer()
    }

    fn remove(&self, _: &'static ModelSpec, _: &'static CoreAiPackage) -> io::Result<()> {
        self.removes.fetch_add(1, Ordering::SeqCst);
        self.answer()
    }
}

struct Rig {
    engine: Engine,
    cage: Arc<FakeCage>,
    dir: tempfile::TempDir,
}

fn refused(reply: CageReply) -> io::Error {
    CageRefused { reply: Some(reply) }.into_io()
}

fn install_body(id: &str, arch: &str) -> envelope::Body {
    envelope::Body::InstallCoreAi(pb::CoreAiInstall {
        id: id.into(),
        arch: arch.into(),
    })
}

impl Rig {
    fn new(with_cage: bool) -> Rig {
        Rig::with_lm(with_cage, None)
    }

    fn with_lm(with_cage: bool, lm: Option<Arc<dyn ikari_stack::LmHandle>>) -> Rig {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("inbox")).unwrap();
        let engine = temp_engine_with_lm(dir.path(), lm);
        engine.inner.core_ai.models.set(models()).unwrap();
        let cage = Arc::new(FakeCage::default());
        if with_cage {
            engine
                .inner
                .lm_cage
                .attach_unverified(Arc::clone(&cage) as Arc<dyn CageClient>)
                .unwrap();
        }
        Rig { engine, cage, dir }
    }

    fn tar(&self) -> std::path::PathBuf {
        self.dir
            .path()
            .join(format!("inbox/core-ai.{PRODUCT_RERANKER_ID}.h16g.tar"))
    }

    fn hello(&self) -> pb::HelloReply {
        match send(&self.engine, envelope::Body::Hello(pb::Hello::default())) {
            envelope::Body::HelloReply(h) => h,
            other => panic!("{other:?}"),
        }
    }

    fn start(&self, body: envelope::Body) {
        assert!(matches!(send(&self.engine, body), envelope::Body::Ack(_)));
    }

    /// 頼みが終わるまで待って、(様子, 失敗の理由)
    fn finish(&self) -> (pb::CoreAiState, pb::CoreAiFailure) {
        let limit = Instant::now() + ikari_testtime::ms(20_000);
        loop {
            let h = self.hello();
            if !matches!(
                h.core_ai(),
                pb::CoreAiState::Installing | pb::CoreAiState::Removing
            ) {
                return (h.core_ai(), h.core_ai_failure());
            }
            assert!(Instant::now() < limit);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn install(&self) -> (pb::CoreAiState, pb::CoreAiFailure) {
        self.start(install_body(PRODUCT_RERANKER_ID, "h16g"));
        self.finish()
    }

    fn remove(&self) -> (pb::CoreAiState, pb::CoreAiFailure) {
        self.start(envelope::Body::RemoveCoreAi(pb::CoreAiRemove {
            id: PRODUCT_RERANKER_ID.into(),
            arch: "h16g".into(),
        }));
        self.finish()
    }
}

/// tar の fd を檻役に渡し、置いている間は INSTALLING、終わったら FETCHED。消したら NOT_FETCHED。inbox には残らない
#[test]
fn a_fetched_tar_goes_to_the_cage_and_the_state_follows() {
    let rig = Rig::new(true);
    std::fs::write(rig.tar(), TAR).unwrap();
    rig.engine.inner.lm_cage.notes().set_stale_package(true);
    rig.cage.hold.store(true, Ordering::Release);
    rig.start(install_body(PRODUCT_RERANKER_ID, "h16g"));
    assert_eq!(rig.hello().core_ai(), pb::CoreAiState::Installing);
    // 重ねては受けない
    let again = send(&rig.engine, install_body(PRODUCT_RERANKER_ID, "h16g"));
    assert!(
        matches!(&again, envelope::Body::Error(e) if e.code() == ErrorCode::EngineNotReady),
        "{again:?}"
    );
    rig.cage.hold.store(false, Ordering::Release);
    assert_eq!(
        rig.finish(),
        (pb::CoreAiState::Fetched, pb::CoreAiFailure::Unspecified)
    );
    assert_eq!(*rig.cage.tars.lock().unwrap(), [TAR.to_vec()]);
    assert!(!rig.tar().exists());
    assert!(!rig.engine.inner.lm_cage.notes().stale_package());
    assert_eq!(
        rig.remove(),
        (pb::CoreAiState::NotFetched, pb::CoreAiFailure::Unspecified)
    );
    assert_eq!(rig.cage.removes.load(Ordering::SeqCst), 1);
}

/// 失敗の理由が状態に出て、どの失敗でも tar は残らない。`busy` は決めた回数だけ試す
#[test]
fn failures_are_reported_and_the_tar_is_gone() {
    use pb::CoreAiFailure as F;
    let rig = Rig::new(true);
    for (reply, want) in [
        (refused(CageReply::InstallRejected), F::Rejected),
        (refused(CageReply::ModelUnavailable), F::NotStored),
        (refused(CageReply::BadRequest), F::Cage),
        (io::Error::from(io::ErrorKind::TimedOut), F::TimedOut),
        (io::Error::from(io::ErrorKind::BrokenPipe), F::Cage),
    ] {
        std::fs::write(rig.tar(), TAR).unwrap();
        rig.cage.replies.lock().unwrap().push(reply);
        assert_eq!(rig.install().1, want);
        assert!(!rig.tar().exists(), "{want:?}");
    }
    rig.cage.tars.lock().unwrap().clear();
    std::fs::write(rig.tar(), TAR).unwrap();
    let busy = (0..BUSY_TRIES).map(|_| refused(CageReply::Busy));
    rig.cage.replies.lock().unwrap().extend(busy);
    assert_eq!(rig.install().1, F::Busy);
    assert_eq!(rig.cage.tars.lock().unwrap().len(), BUSY_TRIES as usize);
    // 口が無い
    let none = Rig::new(false);
    std::fs::write(none.tar(), TAR).unwrap();
    assert_eq!(none.install().1, F::Cage);
    assert!(!none.tar().exists());
}

/// 呼ばれた順を覚える LM
#[derive(Default)]
struct CallsLm(Mutex<Vec<&'static str>>);

impl ikari_stack::LmHandle for CallsLm {
    fn warm_up(&self) {}
    fn stats(&self) -> ikari_stack::LmStats {
        ikari_stack::LmStats::default()
    }
    fn is_loaded(&self) -> bool {
        false
    }
    fn hold(&self, _: Duration) -> bool {
        self.0.lock().unwrap().push("hold");
        true
    }
    fn core_ai_replaced(&self) {
        self.0.lock().unwrap().push("replaced");
    }
    fn reset_health(&self) {
        self.0.lock().unwrap().push("reset");
    }
    fn resume(&self) {
        self.0.lock().unwrap().push("resume");
    }
}

/// `core-ml` に落ちた理由を捨てるのは、檻役が置けたと答えたときだけ。読み込みを再び許す前に捨てる
#[test]
fn only_a_stored_package_clears_the_fallback() {
    let lm = Arc::new(CallsLm::default());
    let rig = Rig::with_lm(true, Some(lm.clone()));
    let calls = || std::mem::take(&mut *lm.0.lock().unwrap());
    let failures = [
        vec![refused(CageReply::InstallRejected)],
        vec![refused(CageReply::ModelUnavailable)],
        vec![io::Error::from(io::ErrorKind::TimedOut)],
        (0..BUSY_TRIES).map(|_| refused(CageReply::Busy)).collect(),
    ];
    for replies in failures {
        std::fs::write(rig.tar(), TAR).unwrap();
        rig.cage.replies.lock().unwrap().extend(replies);
        assert_ne!(rig.install().1, pb::CoreAiFailure::Unspecified);
        assert_eq!(calls(), ["hold", "resume"]);
    }
    // tar が無ければ、モデルも降ろさない
    assert_eq!(rig.install().1, pb::CoreAiFailure::NoTar);
    assert!(calls().is_empty());

    std::fs::write(rig.tar(), TAR).unwrap();
    assert_eq!(rig.install().1, pb::CoreAiFailure::Unspecified);
    assert_eq!(calls(), ["hold", "replaced", "reset", "resume"]);
    // 消したときは、理由は残る
    assert_eq!(rig.remove().1, pb::CoreAiFailure::Unspecified);
    assert_eq!(calls(), ["hold", "reset", "resume"]);
}

/// 無い、リンク、大きさ違い、パイプ、inbox ごとリンク: 檻役に渡さず、リンクの先にも触らない
#[test]
fn only_a_plain_tar_of_the_right_size_is_taken() {
    let rig = Rig::new(true);
    let victim = rig.dir.path().join("victim");
    std::fs::write(&victim, TAR).unwrap();
    let no_tar = |rig: &Rig| assert_eq!(rig.install().1, pb::CoreAiFailure::NoTar);
    no_tar(&rig);
    std::os::unix::fs::symlink(&victim, rig.tar()).unwrap();
    no_tar(&rig);
    assert!(rig.tar().symlink_metadata().is_err());
    std::fs::write(rig.tar(), b"short").unwrap();
    no_tar(&rig);
    assert!(!rig.tar().exists());
    let path = std::ffi::CString::new(rig.tar().to_str().unwrap()).unwrap();
    // SAFETY: NUL で終わる、試験の一時ディレクトリの中のパス
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    no_tar(&rig);

    let elsewhere = rig.dir.path().join("elsewhere");
    std::fs::rename(rig.dir.path().join("inbox"), &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, rig.dir.path().join("inbox")).unwrap();
    std::fs::write(rig.tar(), TAR).unwrap();
    no_tar(&rig);
    assert!(rig.tar().exists(), "リンクの先の物は消さない");
    assert!(rig.cage.tars.lock().unwrap().is_empty());
    assert_eq!(std::fs::read(&victim).unwrap(), TAR);
}

/// 表に無い ID・機種の語と、殻の接続でない相手（macOS の殻は [`ConnectionId::DEFAULT`]）は断る
#[test]
fn unknown_packages_and_other_connections_are_refused() {
    let rig = Rig::new(true);
    std::fs::write(rig.tar(), TAR).unwrap();
    for (id, arch) in [
        (PRODUCT_RERANKER_ID, "H16G"),
        (PRODUCT_RERANKER_ID, "h16"),
        (PRODUCT_RERANKER_ID, "../h16g"),
        (PRODUCT_RERANKER_ID, ""),
        ("zenz-small", "h16g"),
        ("../x", "h16g"),
        ("", ""),
    ] {
        let got = send(&rig.engine, install_body(id, arch));
        assert!(
            matches!(&got, envelope::Body::Error(e) if e.code() == ErrorCode::BadRequest),
            "{id} {arch}: {got:?}"
        );
    }
    let other = rig.engine.connect();
    for body in [
        install_body(PRODUCT_RERANKER_ID, "h16g"),
        envelope::Body::RemoveCoreAi(pb::CoreAiRemove {
            id: PRODUCT_RERANKER_ID.into(),
            arch: "h16g".into(),
        }),
    ] {
        let got = rig.engine.inner.dispatch(other.id(), body);
        assert_eq!(got.err().unwrap().code, ErrorCode::BadRequest);
    }
    assert!(rig.tar().exists());
    assert!(rig.cage.tars.lock().unwrap().is_empty());
}

#[test]
fn the_overlay_keeps_what_the_supervisor_knows() {
    use pb::CoreAiState as S;
    let work = CoreAiWork::default();
    assert_eq!(work.overlay(S::NotFetched, false), S::NotFetched);
    assert_eq!(work.overlay(S::NotFetched, true), S::RefetchNeeded);
    assert_eq!(work.overlay(S::Fetched, true), S::Fetched);
    work.end(Change::Install, Ok(()));
    // 置いたあとで照合に落ちたら、監督の言うとおり
    assert_eq!(work.overlay(S::NotFetched, false), S::NotFetched);
    assert_eq!(work.overlay(S::NoPackage, false), S::NoPackage);
}
