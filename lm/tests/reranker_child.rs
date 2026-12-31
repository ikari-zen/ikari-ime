//! 製品の子（`ikari-lm-host --preset`）を実物のモデルで通す（ADR 0089 §8.2。feature `reranker`、macOS）。
//!
//! 実物のモデル（`IKARI_RERANKER_MODEL_DIR`。入出力の記述の JSON がある場所）があるときだけ走る。子の実行ファイルを
//! 一時の束の形（`<tmp>/MacOS/ikari-lm-host` と `<tmp>/Resources/models/<ID>/`）に置き、空の環境で起こす（Sandbox の外の
//! 開発の起動。束の中を直に読む）。確かめること: 最初に `Ready`（M）、入力を待たずに `Loaded` が 1 枚、整える前の
//! 左文脈と読み（カタカナ）を送っても点が出る、L が要る長さの入力は `Loaded` の前なら `NotReady(Loading)`、
//! あとなら点、L を超える長さは `NotReady(TooLong)`、プロンプトの入力は採点の失敗。
//!
//! 詰めた並びのモデル（記述の `layout` が `packed`）は、部品を直接呼んだ点と、子の返す点を比べる。既定では流れない:
//!
//! ```sh
//! IKARI_PACKED_MODEL=<記述の JSON がある場所> IKARI_PACKED_GOLDEN=<packed-golden.json> \
//!   cargo test --release -p ikari-lm --features reranker --test reranker_child -- --ignored --nocapture
//! ```
//!
//! 計算の装置は既定で CPU だけ（`IKARI_PACKED_UNITS=ane` で Neural Engine。`reranker/tests/packed_golden.rs` と同じ）。

#![cfg(all(feature = "reranker", target_os = "macos"))]

use std::io::Write;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use ikari_lm::host::cage::ComputeUnits;
use ikari_lm::host::proto::{
    FailKind, NotReadyReason, PROTOCOL_VERSION, Reply, Request, ScoreInput, read_frame, write_frame,
};
use ikari_resource::models::PRODUCT_RERANKER_ID;

const HOST: &str = env!("CARGO_BIN_EXE_ikari-lm-host");

fn score(id: u64, left: &str, reading: &str, cands: &[&str]) -> Vec<u8> {
    Request::Score {
        id,
        input: ScoreInput::Raw {
            left: left.to_owned(),
            reading: reading.to_owned(),
        },
        candidates: cands.iter().map(|c| (*c).to_owned()).collect(),
    }
    .encode()
}

/// 一時の束の形に置いて起こした子
struct Host {
    child: Child,
    stdin: ChildStdin,
    stdout: ChildStdout,
    _bundle: tempfile::TempDir,
}

impl Host {
    fn start(model: &Path, compute: &str) -> Host {
        let bundle = tempfile::tempdir().unwrap();
        let macos = bundle.path().join("MacOS");
        let models = bundle.path().join("Resources").join("models");
        std::fs::create_dir_all(&macos).unwrap();
        std::fs::create_dir_all(&models).unwrap();
        let exe = macos.join("ikari-lm-host");
        std::fs::copy(HOST, &exe).unwrap();
        std::os::unix::fs::symlink(model, models.join(PRODUCT_RERANKER_ID)).unwrap();
        let mut child = Command::new(&exe)
            .args([
                "--preset",
                PRODUCT_RERANKER_ID,
                "--compute",
                compute,
                "--form",
                "core-ml",
            ])
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Host {
            stdin: child.stdin.take().unwrap(),
            stdout: child.stdout.take().unwrap(),
            child,
            _bundle: bundle,
        }
    }

    fn send(&mut self, frame: &[u8]) {
        write_frame(&mut self.stdin, frame).unwrap();
        self.stdin.flush().unwrap();
    }

    fn next(&mut self) -> Reply {
        Reply::decode(&read_frame(&mut self.stdout).unwrap().unwrap()).unwrap()
    }

    /// 入力を閉じて、子が正常に終わるのを待つ
    fn finish(self) {
        let Host {
            mut child, stdin, ..
        } = self;
        drop(stdin);
        assert!(child.wait().unwrap().success());
    }
}

#[test]
fn the_preset_child_reads_m_first_then_l_in_the_background() {
    let Some(model) = std::env::var_os("IKARI_RERANKER_MODEL_DIR") else {
        eprintln!("skip: IKARI_RERANKER_MODEL_DIR が無い");
        return;
    };
    let started = Instant::now();
    let mut host = Host::start(Path::new(&model), "neural-engine");

    let ready = host.next();
    assert!(
        matches!(
            ready,
            Reply::Ready {
                version: PROTOCOL_VERSION,
                ..
            }
        ),
        "{ready:?}"
    );
    let ready_at = started.elapsed();
    // 整える前の入力（改行と行頭の全角の空白、カタカナの読み）
    host.send(&score(
        1,
        "昨日の\n\u{3000}新聞の",
        "キシャ",
        &["記者", "汽車", "貴社"],
    ));
    // L が要る長さ（M の共有部分 64 トークンを超える読み）
    let long = "かんじをへんかんする".repeat(8);
    host.send(&score(2, "", &long, &["漢字"]));

    let mut loaded_at = None;
    let mut got = Vec::new();
    while got.len() < 2 || loaded_at.is_none() {
        match host.next() {
            Reply::Loaded => {
                assert!(loaded_at.is_none(), "Loaded は 1 枚だけ");
                loaded_at = Some(started.elapsed());
            }
            r => got.push(r),
        }
    }
    let Reply::Scores { id: 1, nll } = &got[0] else {
        panic!("{:?}", got[0]);
    };
    assert_eq!(nll.len(), 3);
    assert!(nll.iter().all(|x| x.is_finite()));
    match &got[1] {
        Reply::NotReady {
            id: 2,
            reason: NotReadyReason::Loading,
        }
        | Reply::Scores { id: 2, .. } => {}
        other => panic!("{other:?}"),
    }
    // Loaded のあとは L で点が出る。L を超える長さは TooLong、プロンプトは採点の失敗
    host.send(&score(3, "", &long, &["漢字"]));
    host.send(&score(4, "", &"かんじをへんかんする".repeat(40), &["漢字"]));
    let prompt = Request::Score {
        id: 5,
        input: ScoreInput::Prompt("p".to_owned()),
        candidates: vec!["a".to_owned()],
    }
    .encode();
    host.send(&prompt);
    assert!(matches!(host.next(), Reply::Scores { id: 3, ref nll } if nll.len() == 1));
    assert_eq!(
        host.next(),
        Reply::NotReady {
            id: 4,
            reason: NotReadyReason::TooLong
        }
    );
    assert!(matches!(
        host.next(),
        Reply::Failed {
            id: 5,
            kind: FailKind::Inference,
            ..
        }
    ));
    host.finish();
    eprintln!(
        "ready {:.1}s, loaded {:.1}s",
        ready_at.as_secs_f64(),
        loaded_at.unwrap_or(Duration::ZERO).as_secs_f64()
    );
}

/// 詰めた並びのモデルを、子を通して採点する。どの見本でも、同じ装置で部品を直接呼んだ点と同じ。分けた呼び出しの途中でも
/// 取り消しが効き、そのあとの要求に点が返る
#[test]
#[ignore = "IKARI_PACKED_MODEL と IKARI_PACKED_GOLDEN が要る"]
fn the_child_scores_a_packed_model_like_the_direct_call() {
    let env = |name: &str| std::env::var_os(name).unwrap_or_else(|| panic!("{name} が無い"));
    let model = env("IKARI_PACKED_MODEL");
    let model = Path::new(&model);
    let compute = if std::env::var_os("IKARI_PACKED_UNITS").is_some_and(|v| v == "ane") {
        ComputeUnits::NeuralEngine
    } else {
        ComputeUnits::Cpu
    };
    let golden: serde_json::Value =
        serde_json::from_slice(&std::fs::read(env("IKARI_PACKED_GOLDEN")).unwrap()).unwrap();
    let cases = golden["cases"].as_array().unwrap();
    assert!(!cases.is_empty());

    let spec = ikari_resource::model_by_id(PRODUCT_RERANKER_ID).unwrap();
    let opts = ikari_lm::reranker::load_options(spec, compute).unwrap();
    let (mut direct, _) =
        ikari_reranker::Reranker::load(model, &opts, Box::new(|r| r.unwrap())).unwrap();
    assert!(direct.wait_background().is_empty());

    let mut host = Host::start(model, compute.word());
    let ready = host.next();
    assert!(
        matches!(ready, Reply::Ready { requested, .. } if requested == compute),
        "{ready:?}"
    );
    assert_eq!(host.next(), Reply::Loaded);

    let mut id = 0;
    let mut packed_calls = 0;
    for case in cases {
        let text = |v: &serde_json::Value| v.as_str().unwrap().to_owned();
        let (name, left, reading) = (
            text(&case["name"]),
            text(&case["left"]),
            text(&case["reading"]),
        );
        let cands: Vec<String> = case["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .map(text)
            .collect();
        let cands: Vec<&str> = cands.iter().map(String::as_str).collect();
        packed_calls = packed_calls.max(case["calls"].as_array().unwrap().len());
        // 子は受けた入力を整えてから採点する
        let want = direct
            .score(
                &ikari_reranker::normalize_left(&left),
                &ikari_reranker::normalize_reading(&reading),
                &cands,
            )
            .unwrap();
        assert_eq!(want.report.stage, ikari_reranker::spec::LAYOUT_PACKED);
        id += 1;
        host.send(&score(id, &left, &reading, &cands));
        assert_eq!(
            host.next(),
            Reply::Scores {
                id,
                nll: want.scores
            },
            "{name}"
        );
    }
    assert!(packed_calls > 1, "分けて呼ぶ見本が無い");

    // 読みが長すぎる入力は採点しない（失敗に数えない返事）
    id += 1;
    host.send(&score(
        id,
        "",
        &"かんじをへんかんする".repeat(40),
        &["漢字"],
    ));
    assert_eq!(
        host.next(),
        Reply::NotReady {
            id,
            reason: NotReadyReason::TooLong
        }
    );

    // 呼び出しの回数がほぼ最大の入力（長い候補を上限の数まで）。まず取り消さずに時間を測る
    let long: Vec<String> = (0..ikari_reranker::spec::K)
        .map(|i| format!("{i}{}", "漢字を変換する".repeat(40)))
        .collect();
    let long: Vec<&str> = long.iter().map(String::as_str).collect();
    id += 1;
    let started = Instant::now();
    host.send(&score(id, "", "かんじ", &long));
    assert!(matches!(host.next(), Reply::Scores { .. }));
    let full = started.elapsed();
    // 採点が始まったあと、終わるよりずっと前に取り消す
    id += 1;
    host.send(&score(id, "", "かんじ", &long));
    std::thread::sleep(full / 8);
    let cancelled = Instant::now();
    host.send(&Request::Cancel { id }.encode());
    let reply = host.next();
    let stopped = cancelled.elapsed();
    assert!(
        matches!(reply, Reply::Failed { id: got, kind: FailKind::Cancelled, .. } if got == id),
        "{reply:?}"
    );
    eprintln!(
        "全部 {:.0}ms、取り消しから返事まで {:.0}ms",
        full.as_secs_f64() * 1e3,
        stopped.as_secs_f64() * 1e3
    );
    assert!(stopped < full / 2, "{stopped:?} / {full:?}");

    id += 1;
    host.send(&score(id, "", "かな", &["仮名"]));
    assert!(matches!(host.next(), Reply::Scores { id: got, .. } if got == id));
    host.finish();
}
