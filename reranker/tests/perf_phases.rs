//! 採点 1 回あたりの各段階の時間（feeds の割合を見る計測。通常は走らない）。
//!
//! `IKARI_RERANKER_MODEL_DIR=<dir> cargo test -p ikari-reranker --release --features coreml --test perf_phases -- --ignored --nocapture`
//! 点のビット列の要約（FNV-1a）も出す。feeds を直した前後でこの値が同じなら、点はビットまで同じ。

#![cfg(all(feature = "coreml", target_os = "macos"))]

use std::path::PathBuf;
use std::time::Duration;

use ikari_reranker::spec::{self};
use ikari_reranker::{LoadOptions, Reranker, Units};

const ROUNDS: usize = 100;
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

fn median(v: &mut [Duration]) -> Duration {
    v.sort();
    v[v.len() / 2]
}

#[test]
#[ignore = "measurement"]
fn phases_per_call() {
    let Some(dir) = std::env::var_os("IKARI_RERANKER_MODEL_DIR").map(PathBuf::from) else {
        eprintln!("skip: IKARI_RERANKER_MODEL_DIR が無い");
        return;
    };
    let opts = LoadOptions {
        units: Units::CpuAndNe,
        warm_up: true,
        inputs_version: spec::inputs_version(spec::KNOWN[0].0).unwrap(),
        load_xl: false,
    };
    let (mut rr, _) = Reranker::load(&dir, &opts, Box::new(|r| r.unwrap())).unwrap();
    let _ = rr.wait_background();
    let cases: [(&str, &str, Vec<&str>); 3] = [
        (
            "今日は天気が",
            "いい",
            vec![
                "いい", "良い", "善い", "好い", "イイ", "言い", "結い", "飯", "ii", "e",
            ],
        ),
        (
            "会議の資料を",
            "かくにん",
            vec!["確認", "確認を", "核認", "各人", "格人", "カクニン"],
        ),
        (
            "",
            "きしゃのきしゃがきしゃできしゃした",
            vec![
                "貴社の記者が汽車で帰社した",
                "貴社の記者が貴社で帰社した",
                "きしゃのきしゃがきしゃできしゃした",
            ],
        ),
    ];
    let mut hash = FNV_OFFSET;
    let mut table = Vec::new();
    for (left, reading, cands) in &cases {
        let mut ph: [Vec<Duration>; 4] = Default::default();
        let mut stage = "";
        for round in 0..ROUNDS {
            let s = rr.score(left, reading, cands).unwrap();
            stage = s.report.stage;
            if round == 0 {
                for x in &s.scores {
                    hash = (hash ^ u64::from(x.to_bits())).wrapping_mul(FNV_PRIME);
                }
            }
            for (i, d) in s.report.phases.iter().enumerate() {
                ph[i].push(*d);
            }
        }
        let m: Vec<Duration> = ph.iter_mut().map(|v| median(v)).collect();
        table.push(format!(
            "stage={stage} n={} build={:?} feeds={:?} predict={:?} read={:?}",
            cands.len(),
            m[0],
            m[1],
            m[2],
            m[3]
        ));
    }
    for l in table {
        eprintln!("{l}");
    }
    eprintln!("score_bits_fnv={hash:016x}");
}
