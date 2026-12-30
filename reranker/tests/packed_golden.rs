//! 詰めた並びを、学習側が作った実物のモデルと見本（公開しない）で確かめる。既定では流れない:
//!
//! ```sh
//! IKARI_PACKED_MODEL=<記述の JSON がある場所> IKARI_PACKED_GOLDEN=<packed-golden.json> \
//!   cargo test --release -p ikari-reranker --features coreml --test packed_golden -- --ignored --nocapture
//! ```
//!
//! 計算の装置は既定で CPU だけ（`IKARI_PACKED_UNITS=ane` で CPU_AND_NE）。見本の int8 の点は `CPU_AND_NE` で作ったものなので、ビットの一致は求めない。

#![cfg(all(feature = "coreml", target_os = "macos"))]

use std::collections::BTreeMap;
use std::path::PathBuf;

use ikari_reranker::coreml::f16_to_f32;
use ikari_reranker::feeds::{DType, Dst, FeedData, ModelDims, Tables};
use ikari_reranker::packed::{Packed, input_descs, split};
use ikari_reranker::spec::{self, FRAMES, KNOWN};
use ikari_reranker::{Built, LoadOptions, Reranker, StageState, Units, build};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};

const GOLDEN_FORMAT: &str = "packed-golden/1";
/// 見本の点との差の上限。約束に許容差は無いので、学習側が報告した int8 と FP32 の差の最大（約 0.2）を使う
const SCORE_TOL: f32 = 0.2;
/// 見本の FP32 との差の上限。見本の int8 と FP32 の差が long_candidate で 0.237 あるので、そこまで許す（int8 の点がビットまで一致していても、FP32 とはこれだけ離れる）
const FP32_TOL: f32 = 0.25;
/// 詰めたときと 1 候補だけのときの差の上限。理屈の上では同じ点なので、FP16 の 1 刻み（8..16 で 1/128）ほど
const ALONE_TOL: f32 = 0.01;

#[derive(Deserialize)]
struct Golden {
    format: String,
    weights_sha256: String,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    left: String,
    reading: String,
    candidates: Vec<String>,
    shared_ids: Vec<u32>,
    candidate_ids: Vec<Vec<u32>>,
    calls: Vec<Call>,
    scores_int8_coreml: Vec<f32>,
    scores_fp32_reference: Vec<f32>,
}

#[derive(Deserialize)]
struct Call {
    function: String,
    #[serde(rename = "T")]
    t: usize,
    candidates: Vec<usize>,
    spans: Vec<[usize; 2]>,
    inputs_sha256: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct ModelJson {
    config: Config,
    weights: Weights,
}

#[derive(Deserialize)]
struct Config {
    hidden_size: usize,
    num_attention_heads: usize,
    global_rope_theta: f64,
    local_rope_theta: f64,
}

#[derive(Deserialize)]
struct Weights {
    sha256: String,
}

fn env_path(name: &str) -> PathBuf {
    std::env::var_os(name)
        .unwrap_or_else(|| panic!("{name} が無い"))
        .into()
}

fn read_json<T: DeserializeOwned>(path: PathBuf) -> T {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

/// モデルの場所、モデルの記述、見本。見本の点と入力は、同じ重みのモデルのものか確かめる
fn open() -> (PathBuf, ModelJson, Golden) {
    let dir = env_path("IKARI_PACKED_MODEL");
    let model: ModelJson = read_json(dir.join(spec::MODEL_FILE));
    let golden: Golden = read_json(env_path("IKARI_PACKED_GOLDEN"));
    assert_eq!(golden.format, GOLDEN_FORMAT);
    assert!(!golden.cases.is_empty());
    assert_eq!(
        golden.weights_sha256, model.weights.sha256,
        "別の重みの見本"
    );
    (dir, model, golden)
}

fn built(case: &Case, spm: &ikari_reranker_spm::Processor) -> Built {
    let cands: Vec<&str> = case.candidates.iter().map(String::as_str).collect();
    build(&case.left, &case.reading, &cands, spm, KNOWN[0].1).unwrap()
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// FP16 の入力を FP32 に広げたバイト列の sha256。`packed-golden/1` の最初の版は、coremltools の `predict` が入力を
/// その場で FP32 に置き換えたあとの sha256 を持つ。広げても値は変わらず、違う FP16 は違う FP32 になるので、
/// 照合の厳しさは同じ
fn widened_sha256(data: &FeedData) -> String {
    let bytes: Vec<u8> = match data {
        FeedData::I32(_) => data.to_le_bytes(),
        FeedData::F16(v) => v
            .iter()
            .flat_map(|&x| f16_to_f32(x).to_le_bytes())
            .collect(),
    };
    sha256_hex(&bytes)
}

/// トークン、分け方、枠、列の範囲、7 つの入力のバイト列（重みに依らない側）
#[test]
#[ignore = "IKARI_PACKED_MODEL と IKARI_PACKED_GOLDEN が要る"]
fn the_inputs_are_the_same_bytes_as_the_golden() {
    let (dir, model, golden) = open();
    let spm = ikari_reranker_spm::Processor::open(&dir.join(spec::TOKENIZER_FILE)).unwrap();
    let dims = ModelDims {
        hidden_size: model.config.hidden_size,
        num_attention_heads: model.config.num_attention_heads,
        global_rope_theta: model.config.global_rope_theta,
        local_rope_theta: model.config.local_rope_theta,
    };
    let tables = Tables::new(&dims, KNOWN[0].1);
    for case in &golden.cases {
        let name = &case.name;
        let b = built(case, &spm);
        assert_eq!(b.shared, case.shared_ids, "{name}: shared_ids");
        assert_eq!(b.cands, case.candidate_ids, "{name}: candidate_ids");
        let groups = split(&b, FRAMES).unwrap();
        assert_eq!(groups.len(), case.calls.len(), "{name}: 呼び出しの数");
        for (group, call) in groups.iter().zip(&case.calls) {
            assert_eq!(
                (group.frame.name, group.frame.t),
                (call.function.as_str(), call.t),
                "{name}"
            );
            let cands: Vec<usize> = group.cands.clone().collect();
            assert_eq!(cands, call.candidates, "{name}: 候補の番号");
            let row = Packed::new(&b, group).unwrap();
            assert_eq!(
                row.used(),
                call.spans.last().unwrap()[1],
                "{name}: 列の範囲"
            );
            // 列の番号を点にすると、平均は範囲の中央になる
            let columns: Vec<f32> = (0..call.t).map(|i| i as f32).collect();
            let middles: Vec<f32> = call
                .spans
                .iter()
                .map(|[start, end]| (start + end - 1) as f32 / 2.0)
                .collect();
            assert_eq!(row.means(&columns).unwrap(), middles, "{name}: 平均の範囲");

            let descs = input_descs(&group.frame, &dims);
            assert_eq!(descs.len(), call.inputs_sha256.len(), "{name}: 入力の数");
            for d in &descs {
                let data = match d.dtype {
                    DType::I32 => {
                        let mut v = vec![0; d.len()];
                        row.write(&tables, d, Dst::I32(&mut v)).unwrap();
                        FeedData::I32(v)
                    }
                    DType::F16 => {
                        let mut v = vec![0; d.len()];
                        row.write(&tables, d, Dst::F16(&mut v)).unwrap();
                        FeedData::F16(v)
                    }
                };
                let want = &call.inputs_sha256[d.name];
                assert!(
                    sha256_hex(&data.to_le_bytes()) == *want || widened_sha256(&data) == *want,
                    "{name}: {}",
                    d.name
                );
            }
        }
    }
}

fn max_diff(a: &[f32], b: &[f32]) -> f32 {
    assert_eq!(a.len(), b.len());
    a.iter()
        .zip(b)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max)
}

/// 点がいちばん小さい（1 位の）候補の番号
fn top(scores: &[f32]) -> usize {
    (0..scores.len())
        .min_by(|&a, &b| scores[a].total_cmp(&scores[b]))
        .unwrap()
}

/// 点と 1 位。候補を 1 つずつ採点しても（1 候補だけの呼び出し）同じ点になることも見る
#[test]
#[ignore = "IKARI_PACKED_MODEL と IKARI_PACKED_GOLDEN が要る"]
fn the_scores_on_the_cpu_are_close_to_the_golden() {
    let (dir, _, golden) = open();
    let opts = LoadOptions {
        units: if std::env::var_os("IKARI_PACKED_UNITS").is_some_and(|v| v == "ane") {
            Units::CpuAndNe
        } else {
            Units::CpuOnly
        },
        warm_up: true,
        inputs_version: spec::inputs_version(KNOWN[0].0).unwrap(),
        load_xl: false,
    };
    let (mut rr, _) = Reranker::load(&dir, &opts, Box::new(|r| r.unwrap())).unwrap();
    assert!(rr.wait_background().is_empty());
    for f in FRAMES {
        assert_eq!(
            rr.stage_state(f.name),
            Some(StageState::Ready),
            "{}",
            f.name
        );
    }
    for case in &golden.cases {
        let cands: Vec<&str> = case.candidates.iter().map(String::as_str).collect();
        let got = rr.score(&case.left, &case.reading, &cands).unwrap();
        assert_eq!(got.report.stage, spec::LAYOUT_PACKED);
        let alone: Vec<f32> = cands
            .iter()
            .map(|c| rr.score(&case.left, &case.reading, &[c]).unwrap().scores[0])
            .collect();
        let (int8, fp32) = (&case.scores_int8_coreml, &case.scores_fp32_reference);
        let (d_int8, d_fp32) = (max_diff(&got.scores, int8), max_diff(&got.scores, fp32));
        let d_alone = max_diff(&alone, &got.scores);
        let name = &case.name;
        eprintln!(
            "{name}: 見本の int8 との差 {d_int8:.6}、FP32 との差 {d_fp32:.6}、1 候補だけとの差 {d_alone:.6}"
        );
        assert!(d_int8 <= SCORE_TOL, "{name}: int8 との差 {d_int8}");
        assert!(d_fp32 <= FP32_TOL, "{name}: FP32 との差 {d_fp32}");
        assert!(d_alone <= ALONE_TOL, "{name}: 1 候補だけとの差 {d_alone}");
        assert_eq!(top(&got.scores), top(int8), "{name}: 1 位（int8）");
        assert_eq!(top(&got.scores), top(fp32), "{name}: 1 位（FP32）");
    }
}
