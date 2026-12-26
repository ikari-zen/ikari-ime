//! 子（`ikari-lm-host`）の側の繰り返し。標準入力の要求を読み、採点して、標準出力に返す。
//!
//! 取り消し（ADR 0074 §3.1）: 読み取りのスレッドが `Cancel { id }` を受けたら、「ここまで取り消し済み」の番号を上げ、
//! 今の採点がその番号以下なら印を立てる（枠を本体に回さない）。本体は、要求を取り出したときと、推論の止めどころで見る。
//!
//! スレッド（ADR 0089 §8.2）: 本体（採点）のスレッドは、要求と「後の読み込みの知らせ」（[`LaterLoad`]）を 1 つの
//! チャネルで受ける。reranker は M を読んで `Ready` を出したあと、L を読み込みのスレッドで読み、済んだら知らせる。
//! 本体はそれを受けて、入力を待たずに `Loaded` か `Failed { id: 0, kind: Load }` を 1 枚書く（書くのは本体だけ）。
//! zenz（[`serve`]）は `Ready` の直後に `Loaded` を書く（M・L の区別がない）。

use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::thread;
use std::time::Duration;

use crate::cancel::CancelToken;
use crate::error::LmError;
#[cfg(unix)]
use crate::host::cage::PARENT_WATCH_INTERVAL;
use crate::host::cage::{ComputeUnits, ModelFormKind};
use crate::host::proto::{
    FailKind, LoadFailReason, NotReadyReason, PROTOCOL_VERSION, Reply, Request, ScoreInput,
    read_frame, write_frame,
};
use crate::placement::GpuState;
use crate::scorer::{LmDevice, LmScorer};

const READER_THREAD_NAME: &str = "ikari-lm-host-stdin";
#[cfg(unix)]
const PARENT_WATCH_THREAD_NAME: &str = "ikari-lm-host-parent";
/// 入力が閉じてから `on_input_end` を呼ぶまでの猶予。ふつうは、この間に本体の繰り返しが自分で終わる。
/// 推論の中で固まっているときだけ、`on_input_end`（プロセスを終わらせる）が効く。計測で決めた値ではない
const INPUT_END_GRACE: Duration = Duration::from_secs(2);

/// 採点の入力の種類が、この子の scorer に合わないときの誤りの文（固定。版 3 の `ScoreInput::Raw` は reranker の子だけが受ける）
const INPUT_KIND_MISMATCH: &str = "input kind does not match the model";

/// 後の形（L）の読み込みの失敗の知らせに添える文（固定。読み手の文は親に送らない。パスを含みうる）
const LATER_LOAD_FAILED: &str = "later load failed";

/// 子の採点の失敗（[`ChildScorer::score`]）。親への返事は [`Reply::NotReady`] か [`Reply::Failed`]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChildScoreError {
    /// 採点しない（失敗に数えない。ADR 0089 §8.2 の 5 の表）
    NotReady(NotReadyReason),
    /// この要求の採点に失敗した（`Failed { kind: Inference }`）
    Inference(String),
    /// 取り消された
    Cancelled,
}

/// 子の中の採点（版 3。ADR 0089 §8.2）。zenz は `ScoreInput::Prompt`、reranker は `ScoreInput::Raw` だけを受ける
pub trait ChildScorer {
    fn score(
        &mut self,
        input: &ScoreInput,
        candidates: &[String],
        cancel: &CancelToken,
    ) -> Result<Vec<f32>, ChildScoreError>;
}

/// 本体のチャネルに入るもの
enum Event {
    /// 採点の要求。None は読めない枠（本体が終わる）
    Request(Option<Request>),
    /// 後の読み込みが済んだ（`Ok`）か、失敗した
    Later(Result<(), LoadFailReason>),
    /// 入力が閉じた（本体が終わる。後の読み込みの知らせを待たない）
    InputClosed,
}

/// 後の形（L）の読み込みの知らせ（ADR 0089 §8.2 の 5）。読み込みのスレッドから 1 回だけ [`LaterLoad::done`] を呼ぶ。
/// 呼ばずに捨てると（読み込みのスレッドが止まった）、失敗として知らせる。`Ready` を書く前に呼ばれたら（全部を
/// その場で読んだ）、本体が `Ready` の直後に書く（`Loaded` が `Ready` より先や、採点の返事の後ろに回らないように）
pub struct LaterLoad {
    shared: Option<Arc<Mutex<LaterSlot>>>,
}

/// `Ready` を書いたか、その前に届いた知らせ
struct LaterSlot {
    tx: mpsc::Sender<Event>,
    ready_written: bool,
    early: Option<Result<(), LoadFailReason>>,
}

impl LaterLoad {
    /// 後の読み込みが済んだ（`true`）か、失敗した（`false`）
    pub fn done(mut self, loaded: bool) {
        self.send(if loaded {
            Ok(())
        } else {
            Err(LoadFailReason::Unreadable)
        });
    }

    /// 後の読み込みに失敗した（理由つき。ADR 0091 §3 の 1）
    pub fn failed(mut self, reason: LoadFailReason) {
        self.send(Err(reason));
    }

    fn send(&mut self, result: Result<(), LoadFailReason>) {
        let Some(shared) = self.shared.take() else {
            return;
        };
        let mut slot = shared.lock().unwrap_or_else(|e| e.into_inner());
        if slot.ready_written {
            let _ = slot.tx.send(Event::Later(result));
        } else {
            slot.early = Some(result);
        }
    }
}

impl Drop for LaterLoad {
    fn drop(&mut self) {
        self.send(Err(LoadFailReason::Unreadable));
    }
}

fn later_reply(result: Result<(), LoadFailReason>) -> Reply {
    match result {
        Ok(()) => Reply::Loaded,
        Err(reason) => Reply::Failed {
            id: 0,
            kind: FailKind::Load(reason),
            message: LATER_LOAD_FAILED.to_owned(),
        },
    }
}

/// zenz の `LmScorer` を子の採点にする（プロンプトだけを受ける）
struct PromptChild(Box<dyn LmScorer>);

impl ChildScorer for PromptChild {
    fn score(
        &mut self,
        input: &ScoreInput,
        candidates: &[String],
        cancel: &CancelToken,
    ) -> Result<Vec<f32>, ChildScoreError> {
        let ScoreInput::Prompt(prompt) = input else {
            return Err(ChildScoreError::Inference(INPUT_KIND_MISMATCH.to_owned()));
        };
        match self.0.nll(prompt, candidates, cancel) {
            Ok(nll) => Ok(nll),
            Err(LmError::Cancelled) => Err(ChildScoreError::Cancelled),
            Err(e) => Err(ChildScoreError::Inference(e.to_string())),
        }
    }
}

/// 読み込みの結果として親に知らせるもの（`Reply::Ready` の中身）
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadyInfo {
    /// 起動の引数で受けた装置（ADR 0089 §8.2 の 2）
    pub requested: ComputeUnits,
    /// 実際の装置
    pub device: LmDevice,
    pub gpu: GpuState,
    pub devices: String,
    /// 読んだモデルの形（gguf は None。ADR 0091 §10.2）
    pub form: Option<ModelFormKind>,
}

/// 読み取りのスレッドと本体が共有する、取り消しの状態
#[derive(Default)]
struct Cancels {
    /// この番号以下の要求は取り消し済み（0 = なし。親の番号は 1 から）
    upto: AtomicU64,
    /// 今の採点の番号と印
    current: Mutex<Option<(u64, CancelToken)>>,
}

impl Cancels {
    fn current(&self) -> MutexGuard<'_, Option<(u64, CancelToken)>> {
        self.current.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 読み取りのスレッドから: `id` とそれより古い要求を取り消す
    fn cancel_upto(&self, id: u64) {
        self.upto.fetch_max(id, Ordering::AcqRel);
        if let Some((running, token)) = self.current().as_ref()
            && *running <= id
        {
            token.cancel();
        }
    }

    fn is_cancelled(&self, id: u64) -> bool {
        id <= self.upto.load(Ordering::Acquire)
    }

    /// 本体から: 採点を始める。始める前に取り消されていれば立った印を返す
    fn begin(&self, id: u64) -> CancelToken {
        let token = CancelToken::new();
        *self.current() = Some((id, token.clone()));
        // 番号の更新（読み取り）→ 今の採点の確認、の順と逆にして、どちらかが必ず気づく
        if self.is_cancelled(id) {
            token.cancel();
        }
        token
    }

    fn end(&self) {
        *self.current() = None;
    }
}

/// 親の見張り（unix。ADR 0077 §3.1）: 親（エンジン、または檻役）が終わって自分が親なしになったら、`on_orphaned` を
/// 呼ぶ（実物はプロセスを終わらせる）。檻役が落ちても、エンジンがパイプを持ったままだと入力が閉じないので、
/// 入力の終わりとは別に見る。捨てると見張りを止める（次の見回りで終わる）
struct ParentWatch {
    stop: Arc<AtomicBool>,
}

impl ParentWatch {
    #[cfg(unix)]
    fn start(on_orphaned: impl FnOnce() + Send + 'static) -> io::Result<ParentWatch> {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let parent = parent_id();
        thread::Builder::new()
            .name(PARENT_WATCH_THREAD_NAME.to_owned())
            .spawn(move || {
                while !stopped.load(Ordering::Acquire) {
                    if is_orphaned(parent) {
                        on_orphaned();
                        return;
                    }
                    thread::sleep(PARENT_WATCH_INTERVAL);
                }
            })?;
        Ok(ParentWatch { stop })
    }

    /// Windows は Job Object が子を終わらせる（`os`）。ここでは見張らない
    #[cfg(not(unix))]
    fn start(on_orphaned: impl FnOnce() + Send + 'static) -> io::Result<ParentWatch> {
        drop(on_orphaned);
        Ok(ParentWatch {
            stop: Arc::new(AtomicBool::new(true)),
        })
    }
}

impl Drop for ParentWatch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

#[cfg(unix)]
fn parent_id() -> libc::pid_t {
    // SAFETY: 引数なしの呼び出し
    unsafe { libc::getppid() }
}

/// 親が変わった（親が終わり、ほかのプロセスに引き取られた）。始めから launchd（1）の下なら、起動の直後に親が終わった
#[cfg(unix)]
fn is_orphaned(first_parent: libc::pid_t) -> bool {
    const INIT_PID: libc::pid_t = 1;
    first_parent == INIT_PID || parent_id() != first_parent
}

/// 要求を読んで採点し、返す（zenz。`Ready` の直後に `Loaded` を書く）。入力が閉じる（親が終わった・子を手放した）か、
/// 出力に書けなくなったら戻る。
///
/// - `load`: モデルを読み込む。失敗したら `Failed(Load)` を 1 枚返して戻る。
/// - `on_input_end`: 入力が閉じて [`INPUT_END_GRACE`] が経ったときに、読み取りのスレッドから呼ぶ。
///   実物はここでプロセスを終わらせる（親が死んだのに、推論の中で固まって残るのを防ぐ）。
///
/// 入力は、読み込みの前から別スレッドで読む（読み込みに時間がかかっている間に親が死んでも気づける）。
pub fn serve<R, W, L, E>(input: R, output: W, load: L, on_input_end: E) -> io::Result<()>
where
    R: Read + Send + 'static,
    W: Write,
    L: FnOnce() -> Result<(Box<dyn LmScorer>, ReadyInfo), LmError>,
    E: FnOnce() + Send + 'static,
{
    serve_child(
        input,
        output,
        |later: LaterLoad| {
            let (scorer, info) = load()?;
            later.done(true);
            Ok((Box::new(PromptChild(scorer)) as Box<dyn ChildScorer>, info))
        },
        on_input_end,
    )
}

/// [`serve`] の一般の形（版 3）。`load` は `Ready` の前に済ませる分（reranker は M）を読み、後の分（L）は
/// 受けた [`LaterLoad`] で知らせる（読み込みのスレッドに渡す。全部を読み終えていれば、その場で `done(true)`）
pub fn serve_child<R, W, L, E>(input: R, mut output: W, load: L, on_input_end: E) -> io::Result<()>
where
    R: Read + Send + 'static,
    W: Write,
    L: FnOnce(LaterLoad) -> Result<(Box<dyn ChildScorer>, ReadyInfo), LmError>,
    E: FnOnce() + Send + 'static,
{
    // 入力の終わりと親の終わりの、先に気づいたほうが 1 回だけ呼ぶ
    let on_end = Arc::new(Mutex::new(Some(on_input_end)));
    let end_once = {
        let on_end = Arc::clone(&on_end);
        move || {
            let hook = on_end.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(hook) = hook {
                hook();
            }
        }
    };
    // 本体が戻ったら、親の見張りも終わる
    let _watch = ParentWatch::start(end_once.clone())?;
    // 本体に回すのは採点の要求と後の読み込みの知らせだけ
    let (tx, rx) = mpsc::channel::<Event>();
    let slot = Arc::new(Mutex::new(LaterSlot {
        tx: tx.clone(),
        ready_written: false,
        early: None,
    }));
    let later = LaterLoad {
        shared: Some(Arc::clone(&slot)),
    };
    let cancels = Arc::new(Cancels::default());
    let reader_cancels = Arc::clone(&cancels);
    thread::Builder::new()
        .name(READER_THREAD_NAME.to_owned())
        .spawn(move || {
            let mut input = input;
            while let Ok(Some(frame)) = read_frame(&mut input) {
                let request = match Request::decode(&frame) {
                    Ok(Request::Cancel { id }) => {
                        reader_cancels.cancel_upto(id);
                        continue;
                    }
                    Ok(r) => Some(r),
                    Err(_) => None,
                };
                if tx.send(Event::Request(request)).is_err() {
                    return;
                }
            }
            let _ = tx.send(Event::InputClosed);
            drop(tx);
            thread::sleep(INPUT_END_GRACE);
            end_once();
        })?;

    let mut scorer = match load(later) {
        Ok((scorer, info)) => {
            let ready = Reply::Ready {
                version: PROTOCOL_VERSION,
                requested: info.requested,
                device: info.device,
                gpu: info.gpu,
                devices: info.devices,
                form: info.form,
            };
            write_frame(&mut output, &ready.encode())?;
            let early = {
                let mut slot = slot.lock().unwrap_or_else(|e| e.into_inner());
                slot.ready_written = true;
                slot.early.take()
            };
            if let Some(result) = early {
                write_frame(&mut output, &later_reply(result).encode())?;
            }
            scorer
        }
        Err(e) => {
            let failed = Reply::Failed {
                id: 0,
                kind: FailKind::Load(e.load_fail_reason()),
                message: e.to_string(),
            };
            return write_frame(&mut output, &failed.encode());
        }
    };

    for event in rx {
        let request = match event {
            Event::Later(result) => {
                write_frame(&mut output, &later_reply(result).encode())?;
                continue;
            }
            Event::InputClosed => break,
            Event::Request(r) => r,
        };
        // 読めない要求は、親が壊れている。続けずに終わる（親は子がいなくなったと見て、起動し直す）
        let Some(Request::Score {
            id,
            input,
            candidates,
        }) = request
        else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        let cancelled = || Reply::Failed {
            id,
            kind: FailKind::Cancelled,
            message: String::new(),
        };
        // 取り出したときに、もう取り消されていれば推論しない
        if cancels.is_cancelled(id) {
            write_frame(&mut output, &cancelled().encode())?;
            continue;
        }
        let token = cancels.begin(id);
        let result = scorer.score(&input, &candidates, &token);
        cancels.end();
        let reply = match result {
            Ok(nll) if nll.len() == candidates.len() => Reply::Scores { id, nll },
            Ok(_) => Reply::Failed {
                id,
                kind: FailKind::Inference,
                message: "wrong number of scores".to_owned(),
            },
            Err(ChildScoreError::Cancelled) => cancelled(),
            Err(ChildScoreError::NotReady(reason)) => Reply::NotReady { id, reason },
            Err(ChildScoreError::Inference(message)) => Reply::Failed {
                id,
                kind: FailKind::Inference,
                message,
            },
        };
        write_frame(&mut output, &reply.encode())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    struct LenScorer;

    impl LmScorer for LenScorer {
        fn nll(
            &mut self,
            prompt: &str,
            candidates: &[String],
            cancel: &CancelToken,
        ) -> Result<Vec<f32>, LmError> {
            if cancel.is_cancelled() {
                return Err(LmError::Cancelled);
            }
            if prompt == "fail" {
                return Err(LmError::Inference("no".to_owned()));
            }
            Ok(candidates
                .iter()
                .map(|c| c.chars().count() as f32)
                .collect())
        }
    }

    fn info() -> ReadyInfo {
        ReadyInfo {
            requested: ComputeUnits::Cpu,
            device: LmDevice::Cpu,
            gpu: GpuState::NotBuilt,
            devices: "cpu".to_owned(),
            form: None,
        }
    }

    fn requests(list: &[(u64, &str, &[&str])]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for (id, prompt, cands) in list {
            let r = Request::Score {
                id: *id,
                input: ScoreInput::Prompt((*prompt).to_owned()),
                candidates: cands.iter().map(|c| (*c).to_owned()).collect(),
            };
            write_frame(&mut bytes, &r.encode()).unwrap();
        }
        bytes
    }

    fn replies(mut bytes: &[u8]) -> Vec<Reply> {
        let mut out = Vec::new();
        while let Some(frame) = read_frame(&mut bytes).unwrap() {
            out.push(Reply::decode(&frame).unwrap());
        }
        out
    }

    #[test]
    fn answers_each_request_then_returns_when_input_ends() {
        let input = requests(&[
            (1, "p", &["今日", "京"]),
            (2, "fail", &["x"]),
            (3, "p", &[]),
        ]);
        let mut output = Vec::new();
        serve(
            io::Cursor::new(input),
            &mut output,
            || Ok((Box::new(LenScorer) as Box<dyn LmScorer>, info())),
            || {},
        )
        .unwrap();
        let got = replies(&output);
        assert_eq!(got.len(), 5);
        assert!(matches!(
            got[0],
            Reply::Ready {
                version: PROTOCOL_VERSION,
                device: LmDevice::Cpu,
                ..
            }
        ));
        // zenz は Ready の直後に Loaded（要求がすでに届いていても、その前）
        assert_eq!(got[1], Reply::Loaded);
        assert_eq!(
            got[2],
            Reply::Scores {
                id: 1,
                nll: vec![2.0, 1.0]
            }
        );
        assert!(matches!(
            got[3],
            Reply::Failed {
                id: 2,
                kind: FailKind::Inference,
                ..
            }
        ));
        assert_eq!(got[4], Reply::Scores { id: 3, nll: vec![] });
    }

    #[test]
    fn a_cancelled_request_gets_one_cancelled_reply_and_newer_ones_are_scored() {
        let mut input = Vec::new();
        write_frame(&mut input, &Request::Cancel { id: 2 }.encode()).unwrap();
        input.extend(requests(&[
            (1, "p", &["a"]),
            (2, "p", &["a"]),
            (3, "p", &["あい"]),
        ]));
        let mut output = Vec::new();
        serve(
            io::Cursor::new(input),
            &mut output,
            || Ok((Box::new(LenScorer) as Box<dyn LmScorer>, info())),
            || {},
        )
        .unwrap();
        let got = replies(&output);
        assert_eq!(got.len(), 5, "{got:?}");
        for (reply, want) in got[2..4].iter().zip([1, 2]) {
            assert!(
                matches!(reply, Reply::Failed { id, kind: FailKind::Cancelled, .. } if *id == want),
                "{reply:?}"
            );
        }
        assert_eq!(
            got[4],
            Reply::Scores {
                id: 3,
                nll: vec![2.0]
            }
        );
    }

    #[test]
    fn load_failure_is_reported_instead_of_ready() {
        let mut output = Vec::new();
        serve(
            io::Cursor::new(Vec::new()),
            &mut output,
            || Err(LmError::Load("broken".to_owned())),
            || {},
        )
        .unwrap();
        let got = replies(&output);
        assert!(matches!(
            got.as_slice(),
            [Reply::Failed {
                id: 0,
                kind: FailKind::Load(LoadFailReason::Unreadable),
                ..
            }]
        ));
    }

    #[test]
    fn a_malformed_request_ends_the_loop() {
        let mut input = Vec::new();
        write_frame(&mut input, &[0x7f, 1, 2]).unwrap();
        let mut output = Vec::new();
        let result = serve(
            io::Cursor::new(input),
            &mut output,
            || Ok((Box::new(LenScorer) as Box<dyn LmScorer>, info())),
            || {},
        );
        assert!(result.is_err());
    }

    #[test]
    fn input_end_calls_the_hook_after_the_grace() {
        let called = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&called);
        serve(
            io::Cursor::new(Vec::new()),
            Vec::new(),
            || Ok((Box::new(LenScorer) as Box<dyn LmScorer>, info())),
            move || flag.store(true, Ordering::SeqCst),
        )
        .unwrap();
        // 本体は猶予を待たずに戻る。フックは猶予のあとに呼ばれる
        assert!(!called.load(Ordering::SeqCst));
        thread::sleep(INPUT_END_GRACE + Duration::from_millis(500));
        assert!(called.load(Ordering::SeqCst));
    }

    /// reranker の形: 後の読み込みを読み込みのスレッドで知らせる。要求は `NotReady` の理由つきで返る
    struct StagedScorer {
        loaded: Arc<AtomicBool>,
    }

    impl ChildScorer for StagedScorer {
        fn score(
            &mut self,
            input: &ScoreInput,
            candidates: &[String],
            _: &CancelToken,
        ) -> Result<Vec<f32>, ChildScoreError> {
            let ScoreInput::Raw { reading, .. } = input else {
                return Err(ChildScoreError::Inference(INPUT_KIND_MISMATCH.to_owned()));
            };
            if reading.chars().count() > 3 && !self.loaded.load(Ordering::SeqCst) {
                return Err(ChildScoreError::NotReady(NotReadyReason::Loading));
            }
            Ok(vec![0.5; candidates.len()])
        }
    }

    fn raw(id: u64, reading: &str) -> Vec<u8> {
        let mut bytes = Vec::new();
        let r = Request::Score {
            id,
            input: ScoreInput::Raw {
                left: String::new(),
                reading: reading.to_owned(),
            },
            candidates: vec!["a".to_owned()],
        };
        write_frame(&mut bytes, &r.encode()).unwrap();
        bytes
    }

    /// 入力をあとから流す読み口（後の読み込みの知らせより後に要求を届けるため）
    struct Gate {
        rx: mpsc::Receiver<Vec<u8>>,
        buf: Vec<u8>,
    }

    impl Read for Gate {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            if self.buf.is_empty() {
                match self.rx.recv() {
                    Ok(b) => self.buf = b,
                    Err(_) => return Ok(0),
                }
            }
            let n = out.len().min(self.buf.len());
            out[..n].copy_from_slice(&self.buf[..n]);
            self.buf.drain(..n);
            Ok(n)
        }
    }

    fn staged_run(later_ok: bool) -> Vec<Reply> {
        let (feed, rx) = mpsc::channel();
        let loaded = Arc::new(AtomicBool::new(false));
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let flag = Arc::clone(&loaded);
        let mut output = Vec::new();
        let driver = thread::spawn(move || {
            // L がまだのときの長い読み
            feed.send(raw(1, "かんじを")).unwrap();
            // 後の読み込みが済むのを待ってから
            done_rx.recv().unwrap();
            thread::sleep(Duration::from_millis(50));
            feed.send(raw(2, "かんじを")).unwrap();
        });
        serve_child(
            Gate {
                rx,
                buf: Vec::new(),
            },
            &mut output,
            move |later: LaterLoad| {
                thread::spawn(move || {
                    thread::sleep(Duration::from_millis(100));
                    flag.store(later_ok, Ordering::SeqCst);
                    later.done(later_ok);
                    done_tx.send(()).unwrap();
                });
                Ok((
                    Box::new(StagedScorer { loaded }) as Box<dyn ChildScorer>,
                    info(),
                ))
            },
            || {},
        )
        .unwrap();
        driver.join().unwrap();
        replies(&output)
    }

    #[test]
    fn a_staged_child_sends_ready_then_not_ready_then_loaded_without_input() {
        let got = staged_run(true);
        assert!(matches!(got[0], Reply::Ready { .. }), "{got:?}");
        assert_eq!(
            got[1],
            Reply::NotReady {
                id: 1,
                reason: NotReadyReason::Loading
            }
        );
        assert_eq!(got[2], Reply::Loaded);
        assert_eq!(
            got[3],
            Reply::Scores {
                id: 2,
                nll: vec![0.5]
            }
        );
        assert_eq!(got.len(), 4);
    }

    #[test]
    fn a_later_load_failure_is_one_failed_load_with_id_zero() {
        let got = staged_run(false);
        let fails: Vec<&Reply> = got
            .iter()
            .filter(|r| matches!(r, Reply::Failed { id: 0, .. }))
            .collect();
        assert_eq!(fails.len(), 1, "{got:?}");
        assert!(matches!(
            fails[0],
            Reply::Failed {
                id: 0,
                kind: FailKind::Load(LoadFailReason::Unreadable),
                message
            } if message == LATER_LOAD_FAILED
        ));
        assert!(!got.contains(&Reply::Loaded));
    }

    /// 知らせを呼ばずに捨てた（読み込みのスレッドが止まった）ときも、失敗として 1 回知らせる
    #[test]
    fn a_dropped_later_load_counts_as_a_failure() {
        let mut output = Vec::new();
        serve_child(
            io::Cursor::new(Vec::new()),
            &mut output,
            |later: LaterLoad| {
                drop(later);
                Ok((
                    Box::new(StagedScorer {
                        loaded: Arc::new(AtomicBool::new(false)),
                    }) as Box<dyn ChildScorer>,
                    info(),
                ))
            },
            || {},
        )
        .unwrap();
        let got = replies(&output);
        assert!(matches!(got[0], Reply::Ready { .. }));
        assert!(matches!(
            got[1],
            Reply::Failed {
                id: 0,
                kind: FailKind::Load(LoadFailReason::Unreadable),
                ..
            }
        ));
    }

    /// 理由の分かっている失敗は、最初の読み込みも後の読み込みも、理由つきで知らせる（ADR 0091 §10.2）
    #[test]
    fn load_failures_carry_their_reason() {
        for reason in LoadFailReason::ALL {
            let mut output = Vec::new();
            serve_child(
                io::Cursor::new(Vec::new()),
                &mut output,
                |_later: LaterLoad| Err(LmError::LoadRejected(reason)),
                || {},
            )
            .unwrap();
            let first = replies(&output);
            let mut output = Vec::new();
            serve_child(
                io::Cursor::new(Vec::new()),
                &mut output,
                |later: LaterLoad| {
                    later.failed(reason);
                    Ok((
                        Box::new(StagedScorer {
                            loaded: Arc::new(AtomicBool::new(false)),
                        }) as Box<dyn ChildScorer>,
                        info(),
                    ))
                },
                || {},
            )
            .unwrap();
            for reply in [&first[0], &replies(&output)[1]] {
                assert!(
                    matches!(reply, Reply::Failed { id: 0, kind: FailKind::Load(got), .. } if *got == reason),
                    "{reply:?}"
                );
            }
        }
    }
}
