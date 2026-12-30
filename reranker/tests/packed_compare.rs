//! 詰めた形の同じ重みを、Core ML の読み手と Core AI の読み手に通し、点と 1 位が「ほぼ同じ」かを確かめる。
//! **Neural Engine を使う。** 既定では流れない。学習側の作業と重ならないことを確かめてから流す（ADR 0091 §8）:
//!
//! ```sh
//! MACOSX_DEPLOYMENT_TARGET=26.0 IKARI_PACKED_UNITS=ane IKARI_PACKED_COREAI_ANE=1 \
//!   IKARI_PACKED_MODEL=<Core ML の組> IKARI_PACKED_COREAI_DIR=<Core AI の組> \
//!   IKARI_PACKED_GOLDEN=<packed-golden.json> IKARI_PACKED_EXTRA=<追加の入力の JSON> \
//!   cargo test --release -p ikari-reranker --features coreml,coreai --test packed_compare -- --ignored --nocapture
//! ```
//!
//! 追加の入力は `[{"name","left","reading","candidates"}]`。判定の目安（ユーザー決定）: 1 位の入れ替わりが 0、かつ点の差の最大が 0.25 以下。

#![cfg(all(feature = "coreml", feature = "coreai", target_os = "macos"))]

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use ikari_reranker::spec::{self, FRAMES, KNOWN};
use ikari_reranker::{CoreAiLoadOptions, CoreAiReranker, LoadOptions, Reranker, Units};
use serde::Deserialize;

const LOAD_WAIT: Duration = Duration::from_secs(120);
/// 点の差の最大の上限（ユーザー決定）
const MAX_DIFF_LIMIT: f32 = 0.25;
/// 満たさない入力を列挙する上限
const LIST_LIMIT: usize = 10;

#[derive(Deserialize)]
struct Input {
    #[serde(default)]
    name: String,
    left: String,
    reading: String,
    candidates: Vec<String>,
}

#[derive(Deserialize)]
struct Golden {
    cases: Vec<Input>,
}

fn env_path(name: &str) -> PathBuf {
    std::env::var_os(name)
        .unwrap_or_else(|| panic!("{name} が無い"))
        .into()
}

/// 小さい順の候補の番号（先頭が 1 位）。同点は番号の小さい方
fn order(scores: &[f32]) -> Vec<usize> {
    let mut v: Vec<usize> = (0..scores.len()).collect();
    v.sort_by(|&a, &b| scores[a].total_cmp(&scores[b]).then(a.cmp(&b)));
    v
}

fn inputs() -> Vec<Input> {
    let golden: Golden =
        serde_json::from_slice(&std::fs::read(env_path("IKARI_PACKED_GOLDEN")).unwrap()).unwrap();
    let mut all = golden.cases;
    let extra: Vec<Input> =
        serde_json::from_slice(&std::fs::read(env_path("IKARI_PACKED_EXTRA")).unwrap()).unwrap();
    all.extend(extra);
    all
}

fn score_coreml(inputs: &[Input]) -> Vec<Vec<f32>> {
    assert!(
        std::env::var_os("IKARI_PACKED_UNITS").is_some_and(|v| v == "ane"),
        "IKARI_PACKED_UNITS=ane が要る"
    );
    let opts = LoadOptions {
        units: Units::CpuAndNe,
        warm_up: true,
        inputs_version: spec::inputs_version(KNOWN[0].0).unwrap(),
        load_xl: false,
    };
    let (mut rr, _) = Reranker::load(
        &env_path("IKARI_PACKED_MODEL"),
        &opts,
        Box::new(|r| r.unwrap()),
    )
    .unwrap();
    assert!(rr.wait_background().is_empty());
    for f in FRAMES {
        assert!(rr.stage_state(f.name).is_some(), "{}", f.name);
    }
    inputs
        .iter()
        .map(|i| {
            let c: Vec<&str> = i.candidates.iter().map(String::as_str).collect();
            let got = rr.score(&i.left, &i.reading, &c).unwrap();
            assert_eq!(got.report.stage, spec::LAYOUT_PACKED);
            got.scores
        })
        .collect()
}

fn score_coreai(inputs: &[Input]) -> Vec<Vec<f32>> {
    assert!(
        std::env::var_os("IKARI_PACKED_COREAI_ANE").is_some_and(|v| v == "1"),
        "IKARI_PACKED_COREAI_ANE=1 が要る"
    );
    let dir = env_path("IKARI_PACKED_COREAI_DIR");
    let opts = CoreAiLoadOptions {
        table_path: "embedding.fp16.bin".to_owned(),
        rows: spec::VOCAB_SIZE,
        dim: 512,
        inputs_version: spec::inputs_version(KNOWN[0].0).unwrap(),
        golden_max_time: None,
    };
    let (tx, rx) = mpsc::channel();
    let mut rr = CoreAiReranker::load(&dir, &opts, Box::new(move |r| tx.send(r).unwrap())).unwrap();
    rx.recv_timeout(LOAD_WAIT).unwrap().unwrap();
    inputs
        .iter()
        .map(|i| {
            let c: Vec<&str> = i.candidates.iter().map(String::as_str).collect();
            let got = rr.score(&i.left, &i.reading, &c).unwrap();
            assert_eq!(got.report.stage, spec::LAYOUT_PACKED);
            got.scores
        })
        .collect()
}

#[test]
#[ignore = "実物の 2 つの組と Neural Engine が要る"]
fn core_ml_and_core_ai_agree_on_the_same_inputs() {
    let inputs = inputs();
    let ml = score_coreml(&inputs);
    let ai = score_coreai(&inputs);

    let (mut max_all, mut sum, mut n) = (0f32, 0f64, 0usize);
    let (mut top_diff, mut order_diff) = (0usize, 0usize);
    let mut bad: Vec<(usize, f32, bool)> = Vec::new();
    for (k, (a, b)) in ml.iter().zip(&ai).enumerate() {
        assert_eq!(a.len(), b.len());
        let d = a
            .iter()
            .zip(b)
            .map(|(x, y)| (x - y).abs())
            .fold(0.0, f32::max);
        sum += a
            .iter()
            .zip(b)
            .map(|(x, y)| f64::from((x - y).abs()))
            .sum::<f64>();
        n += a.len();
        max_all = max_all.max(d);
        let (oa, ob) = (order(a), order(b));
        let top_changed = oa[0] != ob[0];
        top_diff += usize::from(top_changed);
        // 1 位は同じで、2 位以下が入れ替わる
        order_diff += usize::from(!top_changed && oa != ob);
        if top_changed || d > MAX_DIFF_LIMIT {
            bad.push((k, d, top_changed));
        }
    }
    println!("入力 {} 件、候補 {n} 個", inputs.len());
    println!("| 項目 | 値 |\n|---|---|");
    println!("| 点の差の最大（全体） | {max_all:.4} |");
    println!("| 点の差の平均 | {:.4} |", sum / n as f64);
    println!("| 1 位の不一致 | {top_diff} |");
    println!("| 1 位以外の順位の入れ替わり | {order_diff} |");
    let ok = top_diff == 0 && max_all <= MAX_DIFF_LIMIT;
    println!(
        "判定: {}",
        if ok {
            "ほぼ同じ"
        } else {
            "満たさない"
        }
    );
    for &(k, d, top_changed) in bad.iter().take(LIST_LIMIT) {
        let i = &inputs[k];
        println!(
            "満たさない: {} 左={:?} 読み={} 差={d:.4} 1位入替={top_changed}",
            i.name, i.left, i.reading
        );
        for (j, c) in i.candidates.iter().enumerate() {
            println!("    {c}: CoreML {:.4} / CoreAI {:.4}", ml[k][j], ai[k][j]);
        }
    }
    for (k, i) in inputs.iter().enumerate() {
        let d = ml[k]
            .iter()
            .zip(&ai[k])
            .map(|(x, y)| (x - y).abs())
            .fold(0.0, f32::max);
        println!("入力 {} 差の最大 {d:.4}", i.name);
    }
}
