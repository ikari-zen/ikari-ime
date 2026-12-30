//! 詰めた並びと従来の並びの速さを、実物の組で測る（値を出すだけで、合否は決めない）。**Neural Engine を使う。**
//!
//! 既定では流れない。`--ignored` だけでも動かず、`IKARI_BENCH_ANE=1` が要る。1 つの対象を 1 つのプロセスで測り、ほかの
//! 測定やビルドと同時に流さない（ADR 0091 §8）:
//!
//! ```sh
//! MACOSX_DEPLOYMENT_TARGET=26.0 IKARI_BENCH_ANE=1 IKARI_BENCH_KIND=<coreml か coreai> IKARI_BENCH_DIR=<組の置き場> \
//!   IKARI_BENCH_INPUT=<入力の JSON> \
//!   cargo test --release -p ikari-reranker --features coreml,coreai --test packed_bench -- --ignored --nocapture <試験の名前>
//! ```
//!
//! 入力は `[{"name","left","reading","candidates"}]`。試験は `load_time`（同じプロセスで 2 回読む）、`call_time`（読みの長さ ×
//! 候補の数 × 呼び出しの間隔。`IKARI_BENCH_RAW` のファイルに 1 回ごとの値を足す。対象を交互に測るときは
//! `IKARI_BENCH_ROUNDS=1` で何度も流し、値をまとめる）、`split_and_cancel`（入力ごとの合計と、途中の取り消し）、`memory`（常駐）。

#![cfg(all(feature = "coreml", feature = "coreai", target_os = "macos"))]

use std::cell::Cell;
use std::io::Write as _;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ikari_reranker::spec::{self, KNOWN};
use ikari_reranker::{
    CoreAiLoadOptions, CoreAiReranker, LoadOptions, Reranker, ScoreError, Scored, Units,
};
use serde::Deserialize;

/// 裏の段（枠）の読み込みを待つ上限
const LOAD_WAIT: Duration = Duration::from_secs(180);
/// 測る前に捨てる呼び出しの数
const DISCARD: usize = 10;
/// 間隔ごとの、1 周で 1 区分を呼ぶ回数（間隔が長いほど時間がかかるので減らす）
const GAPS: [(Duration, usize); 3] = [
    (Duration::ZERO, 50),
    (Duration::from_millis(150), 20),
    (Duration::from_secs(1), 10),
];
/// 同じ測定を繰り返す周の数の既定（ばらつきを見る）。`IKARI_BENCH_ROUNDS` で変える
const ROUNDS: usize = 3;
/// 読みの長さ（文字）の区分。上限を含む
const READINGS: [(&str, usize, usize); 3] = [
    ("短 1〜3", 1, 3),
    ("中 4〜6", 4, 6),
    ("長 7〜", 7, usize::MAX),
];
/// 候補の数の区分の代表。入力の候補の先頭からこの数だけ使う
const COUNTS: [usize; 3] = [2, 8, spec::K];
const SPLIT_CALLS: usize = 30;
/// 取り消しの時点（1 回の合計時間に対する割合、%）
const CANCEL_AT: [u32; 5] = [10, 30, 50, 70, 90];
const MEMORY_CALLS: usize = 100;

#[derive(Deserialize)]
struct Input {
    name: String,
    left: String,
    reading: String,
    candidates: Vec<String>,
}

enum Target {
    Ml(Box<Reranker>),
    Ai(Box<CoreAiReranker>),
}

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} が無い"))
}

fn inputs() -> Vec<Input> {
    serde_json::from_slice(&std::fs::read(env("IKARI_BENCH_INPUT")).unwrap()).unwrap()
}

impl Target {
    /// 読んで、最初の段（枠）が使えるまでと、裏の段も使えるまでの時間を返す
    fn load() -> (Target, Duration, Duration) {
        assert_eq!(
            env("IKARI_BENCH_ANE"),
            "1",
            "Neural Engine を使ってよいときだけ付ける"
        );
        let dir = PathBuf::from(env("IKARI_BENCH_DIR"));
        let inputs_version = spec::inputs_version(KNOWN[0].0).unwrap();
        let (tx, rx) = mpsc::channel();
        let done = Box::new(move |r| tx.send(r).unwrap());
        let t = Instant::now();
        let target = match env("IKARI_BENCH_KIND").as_str() {
            "coreml" => {
                let units = match std::env::var("IKARI_BENCH_UNITS").as_deref() {
                    Ok("cpu") => Units::CpuOnly,
                    Ok("gpu") => Units::CpuAndGpu,
                    Ok("ne") | Err(_) => Units::CpuAndNe,
                    Ok(other) => panic!("知らない IKARI_BENCH_UNITS: {other}"),
                };
                let opts = LoadOptions {
                    units,
                    warm_up: true,
                    inputs_version,
                    load_xl: false,
                };
                Target::Ml(Box::new(Reranker::load(&dir, &opts, done).unwrap().0))
            }
            "coreai" => {
                let opts = CoreAiLoadOptions {
                    table_path: "embedding.fp16.bin".to_owned(),
                    rows: spec::VOCAB_SIZE,
                    dim: std::env::var("IKARI_BENCH_DIM").map_or(512, |v| v.parse().unwrap()),
                    inputs_version,
                    golden_max_time: None,
                };
                Target::Ai(Box::new(CoreAiReranker::load(&dir, &opts, done).unwrap()))
            }
            other => panic!("知らない IKARI_BENCH_KIND: {other}"),
        };
        let first = t.elapsed();
        rx.recv_timeout(LOAD_WAIT).unwrap().unwrap();
        (target, first, t.elapsed())
    }

    fn score_until(
        &mut self,
        i: &Input,
        count: usize,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Scored, ScoreError> {
        let c: Vec<&str> = i
            .candidates
            .iter()
            .take(count)
            .map(String::as_str)
            .collect();
        match self {
            Target::Ml(rr) => rr.score_until(&i.left, &i.reading, &c, cancelled),
            Target::Ai(rr) => rr.score_until(&i.left, &i.reading, &c, cancelled),
        }
    }

    /// 1 回の採点と、推論の呼び出しの回数（詰めた並びは、呼び出しごとの前に取り消しを 1 回見る。従来の並びは見ずに 1 回）
    fn score(&mut self, i: &Input, count: usize) -> (Sample, Scored) {
        let seen = Cell::new(0);
        let t = Instant::now();
        let got = self
            .score_until(i, count, &|| {
                seen.set(seen.get() + 1);
                false
            })
            .unwrap_or_else(|e| panic!("{}: {e}", i.name));
        let total = t.elapsed();
        let sample = Sample {
            total,
            phases: got.report.phases,
            calls: seen.get().max(1),
        };
        (sample, got)
    }
}

struct Sample {
    total: Duration,
    phases: [Duration; 4],
    calls: usize,
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

/// 並べたときの `p`% の位置の値（最近順位）
fn percentile(values: impl Iterator<Item = Duration>, p: usize) -> f64 {
    let mut v: Vec<Duration> = values.collect();
    v.sort();
    ms(v[(v.len() * p).div_ceil(100).max(1) - 1])
}

/// p50 と p95 と最大、内訳の p50、推論の呼び出しの回数の平均
fn row(samples: &[&Sample]) -> String {
    let total = |p| percentile(samples.iter().map(|s| s.total), p);
    let phase = |k: usize| percentile(samples.iter().map(|s| s.phases[k]), 50);
    let calls = samples.iter().map(|s| s.calls).sum::<usize>() as f64 / samples.len() as f64;
    format!(
        "{} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} / {:.2} / {:.2} / {:.2} | {calls:.2}",
        samples.len(),
        total(50),
        total(95),
        total(99),
        total(100),
        phase(0),
        phase(1),
        phase(2),
        phase(3),
    )
}

/// `IKARI_BENCH_RAW` があれば、1 回ごとの値（ms。合計、内訳の 4 つ、推論の回数）を TSV で足す
fn append_raw(key: &str, samples: &[&Sample]) {
    let Some(path) = std::env::var_os("IKARI_BENCH_RAW") else {
        return;
    };
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    for s in samples {
        let [build, feeds, predict, read] = s.phases.map(ms);
        writeln!(
            f,
            "{key}\t{:.4}\t{build:.4}\t{feeds:.4}\t{predict:.4}\t{read:.4}\t{}",
            ms(s.total),
            s.calls
        )
        .unwrap();
    }
}

/// 自分の常駐（MB）
fn rss_mb() -> f64 {
    let out = Command::new("/bin/ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .unwrap();
    let kb: f64 = String::from_utf8(out.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    kb / 1024.0
}

#[test]
#[ignore = "実物の組と Neural Engine が要る（IKARI_BENCH_ANE=1）"]
fn load_time() {
    for turn in ["新しいプロセスの 1 回目", "同じプロセスの 2 回目"] {
        let (target, first, all) = Target::load();
        println!(
            "| {turn} | 最初の段 {:.3} s | 全部 {:.3} s |",
            first.as_secs_f64(),
            all.as_secs_f64()
        );
        drop(target);
    }
}

#[test]
#[ignore = "実物の組と Neural Engine が要る（IKARI_BENCH_ANE=1）"]
fn call_time() {
    let inputs = inputs();
    let rounds = std::env::var("IKARI_BENCH_ROUNDS").map_or(ROUNDS, |v| v.parse().unwrap());
    let (mut target, ..) = Target::load();
    // 区分ごとの入力。候補が足りない入力は、その区分に入れない
    let bins: Vec<(&str, usize, Vec<&Input>)> = READINGS
        .iter()
        .flat_map(|&(name, lo, hi)| COUNTS.map(|count| (name, lo, hi, count)))
        .map(|(name, lo, hi, count)| {
            let fit = inputs.iter().filter(|i| {
                (lo..=hi).contains(&i.reading.chars().count()) && i.candidates.len() >= count
            });
            (name, count, fit.collect())
        })
        .collect();
    for (name, count, fit) in &bins {
        println!("区分 {name} 候補 {count}: 入力 {} 件", fit.len());
        assert!(!fit.is_empty());
    }
    for k in 0..DISCARD {
        let (_, count, fit) = &bins[k % bins.len()];
        target.score(fit[k % fit.len()], *count);
    }
    println!(
        "| 間隔 | 読み | 候補 | 回数 | p50 ms | p95 ms | p99 ms | 最大 ms | 内訳 p50 ms（組み立て / 入力 / 推論 / 取り出し） | 推論の回数 | 周ごとの p50 ms |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|---|");
    for (gap, n) in GAPS {
        // [区分][周]
        let mut got: Vec<Vec<Vec<Sample>>> = bins
            .iter()
            .map(|_| (0..rounds).map(|_| Vec::with_capacity(n)).collect())
            .collect();
        // 区分を交互に呼ぶ（時間とともに変わる負荷が 1 つの区分に寄らないように）
        for round in 0..rounds {
            for k in 0..n {
                for (b, (_, count, fit)) in bins.iter().enumerate() {
                    std::thread::sleep(gap);
                    let input = fit[(round * n + k) % fit.len()];
                    got[b][round].push(target.score(input, *count).0);
                }
            }
        }
        for ((name, count, _), by_round) in bins.iter().zip(&got) {
            let all: Vec<&Sample> = by_round.iter().flatten().collect();
            let each: Vec<String> = by_round
                .iter()
                .map(|r| format!("{:.2}", percentile(r.iter().map(|s| s.total), 50)))
                .collect();
            println!(
                "| {} ms | {name} | {count} | {} | {} |",
                gap.as_millis(),
                row(&all),
                each.join(" / ")
            );
            append_raw(&format!("{}\t{name}\t{count}", gap.as_millis()), &all);
        }
    }
}

#[test]
#[ignore = "実物の組と Neural Engine が要る（IKARI_BENCH_ANE=1）"]
fn split_and_cancel() {
    let (mut target, ..) = Target::load();
    for input in &inputs() {
        for _ in 0..DISCARD {
            target.score(input, spec::K);
        }
        let samples: Vec<Sample> = (0..SPLIT_CALLS)
            .map(|_| target.score(input, spec::K).0)
            .collect();
        println!(
            "| {} | 候補 {} | {} |",
            input.name,
            input.candidates.len().min(spec::K),
            row(&samples.iter().collect::<Vec<_>>())
        );
        let typical =
            Duration::from_secs_f64(percentile(samples.iter().map(|s| s.total), 50) / 1e3);
        for at in CANCEL_AT {
            let flag = AtomicBool::new(false);
            let start = Instant::now();
            let (result, end, raised) = std::thread::scope(|s| {
                let raise = s.spawn(|| {
                    std::thread::sleep((typical * at / 100).saturating_sub(start.elapsed()));
                    let t = Instant::now();
                    flag.store(true, Ordering::Release);
                    t
                });
                let result = target.score_until(input, spec::K, &|| flag.load(Ordering::Acquire));
                (result, Instant::now(), raise.join().unwrap())
            });
            let word = match result {
                Err(ScoreError::Cancelled) => "取り消し",
                Ok(_) => "最後まで",
                Err(e) => panic!("{}: {e}", input.name),
            };
            // 取り消しより先に終わったら 0
            println!(
                "| {} | 取り消し {at}%（{:.2} ms） | 返事まで {:.2} ms | {word} |",
                input.name,
                ms(raised.saturating_duration_since(start)),
                ms(end.saturating_duration_since(raised))
            );
        }
    }
}

#[test]
#[ignore = "実物の組と Neural Engine が要る（IKARI_BENCH_ANE=1）"]
fn memory() {
    let inputs = inputs();
    let before = rss_mb();
    let (mut target, ..) = Target::load();
    let loaded = rss_mb();
    for k in 0..MEMORY_CALLS {
        target.score(&inputs[k % inputs.len()], COUNTS[k % COUNTS.len()]);
    }
    println!(
        "| 読む前 {before:.0} MB | 読み込み直後 {loaded:.0} MB | {MEMORY_CALLS} 回のあと {:.0} MB |",
        rss_mb()
    );
}
