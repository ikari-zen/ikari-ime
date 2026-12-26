//! 製品の子（`ikari-lm-host --preset`）を実物のモデルで通す（ADR 0089 §8.2。feature `reranker`、macOS）。
//!
//! 実物のモデル（`IKARI_RERANKER_MODEL_DIR`。入出力の記述の JSON がある場所）があるときだけ走る。子の実行ファイルを
//! 一時の束の形（`<tmp>/MacOS/ikari-lm-host` と `<tmp>/Resources/models/<ID>/`）に置き、空の環境で起こす（Sandbox の外の
//! 開発の起動。束の中を直に読む）。確かめること: 最初に `Ready`（M）、入力を待たずに `Loaded` が 1 枚、整える前の
//! 左文脈と読み（カタカナ）を送っても点が出る、L が要る長さの入力は `Loaded` の前なら `NotReady(Loading)`、
//! あとなら点、L を超える長さは `NotReady(TooLong)`、プロンプトの入力は採点の失敗。

#![cfg(all(feature = "reranker", target_os = "macos"))]

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use ikari_lm::host::proto::{
    FailKind, NotReadyReason, PROTOCOL_VERSION, Reply, Request, ScoreInput, read_frame, write_frame,
};
use ikari_resource::models::RERANKER_130M_R1_ID;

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

#[test]
fn the_preset_child_reads_m_first_then_l_in_the_background() {
    let Some(model) = std::env::var_os("IKARI_RERANKER_MODEL_DIR") else {
        eprintln!("skip: IKARI_RERANKER_MODEL_DIR が無い");
        return;
    };
    let bundle = tempfile::tempdir().unwrap();
    let macos = bundle.path().join("MacOS");
    let models = bundle.path().join("Resources").join("models");
    std::fs::create_dir_all(&macos).unwrap();
    std::fs::create_dir_all(&models).unwrap();
    let exe = macos.join("ikari-lm-host");
    std::fs::copy(HOST, &exe).unwrap();
    std::os::unix::fs::symlink(&model, models.join(RERANKER_130M_R1_ID)).unwrap();

    let started = Instant::now();
    let mut child = Command::new(&exe)
        .args([
            "--preset",
            RERANKER_130M_R1_ID,
            "--compute",
            "neural-engine",
            "--form",
            "core-ml",
        ])
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut next = || Reply::decode(&read_frame(&mut stdout).unwrap().unwrap()).unwrap();

    let ready = next();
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
    write_frame(
        &mut stdin,
        &score(
            1,
            "昨日の\n\u{3000}新聞の",
            "キシャ",
            &["記者", "汽車", "貴社"],
        ),
    )
    .unwrap();
    // L が要る長さ（M の共有部分 64 トークンを超える読み）
    let long = "かんじをへんかんする".repeat(8);
    write_frame(&mut stdin, &score(2, "", &long, &["漢字"])).unwrap();
    stdin.flush().unwrap();

    let mut loaded_at = None;
    let mut got = Vec::new();
    while got.len() < 2 || loaded_at.is_none() {
        match next() {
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
    write_frame(&mut stdin, &score(3, "", &long, &["漢字"])).unwrap();
    write_frame(
        &mut stdin,
        &score(4, "", &"かんじをへんかんする".repeat(40), &["漢字"]),
    )
    .unwrap();
    let prompt = Request::Score {
        id: 5,
        input: ScoreInput::Prompt("p".to_owned()),
        candidates: vec!["a".to_owned()],
    }
    .encode();
    write_frame(&mut stdin, &prompt).unwrap();
    stdin.flush().unwrap();
    assert!(matches!(next(), Reply::Scores { id: 3, ref nll } if nll.len() == 1));
    assert_eq!(
        next(),
        Reply::NotReady {
            id: 4,
            reason: NotReadyReason::TooLong
        }
    );
    assert!(matches!(
        next(),
        Reply::Failed {
            id: 5,
            kind: FailKind::Inference,
            ..
        }
    ));
    drop(stdin);
    let status = child.wait().unwrap();
    assert!(status.success());
    eprintln!(
        "ready {:.1}s, loaded {:.1}s",
        ready_at.as_secs_f64(),
        loaded_at.unwrap_or(Duration::ZERO).as_secs_f64()
    );
}
