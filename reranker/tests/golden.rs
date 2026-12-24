//! 学習側の採点との一致（固定の入力の点をビットまで比べる。ADR 0089 §17 のレーン A）。
//!
//! 実物のモデルと、学習側が作った照合用の見本（公開しない）があるときだけ走る。どちらも環境変数で場所を指す:
//! - `IKARI_RERANKER_MODEL_DIR`: モデルのディレクトリ（入出力の記述の JSON がある場所）
//! - `IKARI_RERANKER_GOLDEN`: 見本の JSON（`cases` の各件に `left`・`reading`・`candidates`・`scores[].f32_hex`、
//!   切り分け用の `shared_ids`・`cand_ids`・`stage`）
//!
//! 見本は CPU と Neural Engine（`CpuAndNe`）で、同じ Mac と OS で作ったもの。ビットの一致はその条件のときだけで、
//! ほかの機械では差の上限 `IKARI_RERANKER_GOLDEN_TOL`（既定 0 = ビット一致）で比べる。
//! 見本の左文脈はそのまま渡す（採点は入力を整えない。見本の作り方と同じ）。

#![cfg(all(feature = "coreml", target_os = "macos"))]

use std::path::PathBuf;

use ikari_reranker::spec::{self, KNOWN};
use ikari_reranker::{LoadOptions, Reranker, Units, build};
use serde_json::Value;

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).map(PathBuf::from)
}

#[test]
fn scores_match_the_training_side_on_fixed_inputs() {
    let (Some(dir), Some(golden)) = (
        env_path("IKARI_RERANKER_MODEL_DIR"),
        env_path("IKARI_RERANKER_GOLDEN"),
    ) else {
        eprintln!("skip: IKARI_RERANKER_MODEL_DIR と IKARI_RERANKER_GOLDEN が無い");
        return;
    };
    let tol: f32 = std::env::var("IKARI_RERANKER_GOLDEN_TOL")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.0);
    let g: Value = serde_json::from_slice(&std::fs::read(golden).unwrap()).unwrap();
    let opts = LoadOptions {
        units: Units::CpuAndNe,
        warm_up: true,
        inputs_version: spec::inputs_version(KNOWN[0].0).unwrap(),
        load_xl: true,
    };
    let (mut rr, report) = Reranker::load(&dir, &opts, Box::new(|r| r.unwrap())).unwrap();
    assert_eq!(report.load.len(), 1, "M だけをその場で読む");
    assert!(rr.wait_background().is_empty(), "L・XL の読み込みに失敗");
    let spm = ikari_reranker_spm::Processor::open(&dir.join(spec::TOKENIZER_FILE)).unwrap();
    let mut max_diff = 0f32;
    let cases = g["cases"].as_array().unwrap();
    for case in cases {
        let id = case["id"].as_str().unwrap();
        let left = case["left"].as_str().unwrap();
        let reading = case["reading"].as_str().unwrap();
        let cands: Vec<&str> = case["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        // 先にトークン化を比べる（点が違うときの切り分け）
        let b = build(left, reading, &cands, &spm, KNOWN[0].1).unwrap();
        let ids = |v: &Value| -> Vec<u32> {
            v.as_array()
                .unwrap()
                .iter()
                .map(|x| x.as_u64().unwrap() as u32)
                .collect()
        };
        assert_eq!(b.shared, ids(&case["shared_ids"]), "{id}: shared_ids");
        let want_cands: Vec<Vec<u32>> = case["cand_ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(ids)
            .collect();
        assert_eq!(b.cands, want_cands, "{id}: cand_ids");
        let s = rr.score(left, reading, &cands).unwrap();
        assert_eq!(
            s.report.stage,
            case["stage"].as_str().unwrap(),
            "{id}: stage"
        );
        let want: Vec<u32> = case["scores"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| u32::from_str_radix(v["f32_hex"].as_str().unwrap(), 16).unwrap())
            .collect();
        assert_eq!(s.scores.len(), want.len(), "{id}");
        for (got, want) in s.scores.iter().zip(&want) {
            let d = (got - f32::from_bits(*want)).abs();
            max_diff = max_diff.max(d);
            if tol == 0.0 {
                assert_eq!(
                    got.to_bits(),
                    *want,
                    "{id}: {got} vs {}",
                    f32::from_bits(*want)
                );
            } else {
                assert!(d <= tol, "{id}: diff {d} > {tol}");
            }
        }
    }
    eprintln!("golden: {} cases, max_abs_diff {max_diff}", cases.len());
}
