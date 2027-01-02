//! Core AI の詰めた並びを、学習側の実物の組（公開しない）と golden で確かめる。**Neural Engine を使う。**
//!
//! 既定では流れない。`--ignored` だけでも動かず、`IKARI_PACKED_COREAI_ANE=1` が要る。学習側の作業と重ならないことを
//! 確かめてから流す（ADR 0091 §8）:
//!
//! ```sh
//! MACOSX_DEPLOYMENT_TARGET=26.0 IKARI_PACKED_COREAI_ANE=1 IKARI_PACKED_COREAI_DIR=<展開した組の置き場> \
//!   cargo test --release -p ikari-reranker --features coreml,coreai --test packed_coreai_golden -- --ignored --nocapture
//! ```
//!
//! 推論より前の確かめ（CPU だけ）は、`coreai_reader` の `the_real_package_is_right_up_to_the_call`。

#![cfg(all(feature = "coreml", feature = "coreai", target_os = "macos"))]

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use ikari_reranker::coreai_reader::GOLDEN_MAX_DIFF;
use ikari_reranker::spec::{self, KNOWN};
use ikari_reranker::{CoreAiLoadOptions, CoreAiReranker};
use serde::Deserialize;

/// 裏の枠の読み込みを待つ上限
const LOAD_WAIT: Duration = Duration::from_secs(120);

#[derive(Deserialize)]
struct Golden {
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    id: String,
    left: String,
    reading: String,
    candidates: Vec<String>,
    scores: Vec<f32>,
}

/// 点がいちばん小さい（1 位の）候補の番号
fn top(scores: &[f32]) -> usize {
    (0..scores.len())
        .min_by(|&a, &b| scores[a].total_cmp(&scores[b]))
        .unwrap()
}

#[test]
#[ignore = "実物の組と Neural Engine が要る（IKARI_PACKED_COREAI_ANE=1）"]
fn the_scores_on_the_neural_engine_are_close_to_the_golden() {
    assert!(
        std::env::var_os("IKARI_PACKED_COREAI_ANE").is_some_and(|v| v == "1"),
        "Neural Engine を使ってよいときだけ IKARI_PACKED_COREAI_ANE=1 を付ける"
    );
    let dir = PathBuf::from(std::env::var_os("IKARI_PACKED_COREAI_DIR").expect("組の置き場"));
    let golden = std::fs::read(dir.join(spec::CORE_AI_GOLDEN_FILE)).unwrap();
    let golden: Golden = serde_json::from_slice(&golden).unwrap();
    let opts = CoreAiLoadOptions {
        table_path: "embedding.fp16.bin".to_owned(),
        rows: spec::VOCAB_SIZE,
        dim: 512,
        inputs_version: spec::inputs_version(KNOWN[0].0).unwrap(),
        golden_max_time: None,
    };
    let (tx, rx) = mpsc::channel();
    let done = Box::new(move |r| tx.send(r).unwrap());
    let mut rr = CoreAiReranker::load(&dir, &opts, done).unwrap();
    rx.recv_timeout(LOAD_WAIT).unwrap().unwrap();
    for case in &golden.cases {
        let cands: Vec<&str> = case.candidates.iter().map(String::as_str).collect();
        let got = rr.score(&case.left, &case.reading, &cands).unwrap();
        assert_eq!(got.report.stage, spec::LAYOUT_PACKED);
        assert_eq!(got.scores.len(), case.scores.len());
        let diff = got
            .scores
            .iter()
            .zip(&case.scores)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        eprintln!("{}: 差 {diff:.4}、時間 {:?}", case.id, got.report.phases);
        assert!(diff <= GOLDEN_MAX_DIFF, "{}: 差 {diff}", case.id);
        assert_eq!(top(&got.scores), top(&case.scores), "{}: 1 位", case.id);
    }
}
