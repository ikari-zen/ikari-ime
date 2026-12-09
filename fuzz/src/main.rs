//! 版を出す前のパーサ fuzz ランナー（追加ツール不要・stable Rust 単体で動作。#673）。
//!
//! 使い方:
//! - 全ターゲットを既定時間（各 30 秒）回す: `cargo run --release --manifest-path fuzz/Cargo.toml`
//! - 秒数とターゲットを絞る: `cargo run --release --manifest-path fuzz/Cargo.toml -- --seconds 60 --target dict-format`
//! - クラッシュ再現: `cargo run --release --manifest-path fuzz/Cargo.toml -- --replay dict-format fuzz/artifacts/...`

mod targets;

use std::env;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use targets::{TARGETS, Target, find_target};

/// 1 回の入力の最大バイト数（極端なメモリ確保を避けつつ境界長を広く試す）。
const MAX_INPUT_LEN: usize = 64 * 1024;

/// テキスト・バイナリ双方で境界になりやすいバイト値。
const INTERESTING_BYTES: &[u8] = &[
    0x00, 0x01, 0x09, 0x0a, 0x0d, 0x1f, 0x20, 0x22, 0x23, 0x2c, 0x2f, 0x3a, 0x5b, 0x5c, 0x5d, 0x7b,
    0x7d, 0x7f, 0x80, 0xc0, 0xef, 0xfe, 0xff,
];

/// 決定論的な xorshift64* PRNG（追加の外部依存を持たない）。
struct Rng {
    state: u64,
}

impl Rng {
    fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9e37_79b9_7f4a_7c15
            } else {
                seed
            },
        }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_f491_4f6c_1dd1)
    }

    fn next_usize(&mut self, bound: usize) -> usize {
        if bound <= 1 {
            return 0;
        }
        (self.next_u64() as usize) % bound
    }

    fn next_u8(&mut self) -> u8 {
        (self.next_u64() & 0xff) as u8
    }
}

fn mutate(buf: &mut Vec<u8>, rng: &mut Rng) {
    let steps = 1 + rng.next_usize(4);
    for _ in 0..steps {
        match rng.next_usize(8) {
            // ビット反転
            0 if !buf.is_empty() => {
                let idx = rng.next_usize(buf.len());
                buf[idx] ^= 1u8 << rng.next_usize(8);
            }
            // 境界バイトへ置換
            1 if !buf.is_empty() => {
                let idx = rng.next_usize(buf.len());
                buf[idx] = INTERESTING_BYTES[rng.next_usize(INTERESTING_BYTES.len())];
            }
            // バイト挿入
            2 if buf.len() < MAX_INPUT_LEN => {
                let idx = rng.next_usize(buf.len() + 1);
                let byte = if rng.next_usize(2) == 0 {
                    INTERESTING_BYTES[rng.next_usize(INTERESTING_BYTES.len())]
                } else {
                    rng.next_u8()
                };
                buf.insert(idx, byte);
            }
            // バイト削除
            3 if !buf.is_empty() => {
                let idx = rng.next_usize(buf.len());
                buf.remove(idx);
            }
            // 切り詰め
            4 if !buf.is_empty() => {
                let new_len = rng.next_usize(buf.len());
                buf.truncate(new_len);
            }
            // スライス複製（長大行・ネスト・繰り返し構造の生成）
            5 if !buf.is_empty() && buf.len() < MAX_INPUT_LEN => {
                let start = rng.next_usize(buf.len());
                let max_chunk = (buf.len() - start).min(64).min(MAX_INPUT_LEN - buf.len());
                if max_chunk > 0 {
                    let len = 1 + rng.next_usize(max_chunk);
                    let chunk = buf[start..start + len].to_vec();
                    let dst = rng.next_usize(buf.len() + 1);
                    buf.splice(dst..dst, chunk);
                }
            }
            // 先頭 4 バイト（長さ接頭辞やマジック）を境界値に書き換え
            6 => {
                let needed = 4usize.saturating_sub(buf.len());
                buf.resize(buf.len() + needed, 0);
                let val: u32 = match rng.next_usize(6) {
                    0 => 0,
                    1 => 1,
                    2 => 8,
                    3 => u32::from(u16::MAX),
                    4 => 0x00ff_ffff,
                    _ => u32::MAX,
                };
                let bytes = if rng.next_usize(2) == 0 {
                    val.to_le_bytes()
                } else {
                    val.to_be_bytes()
                };
                buf[..4].copy_from_slice(&bytes);
            }
            // ランダムな小ブロック生成
            _ => {
                let len = rng.next_usize(64);
                buf.clear();
                for _ in 0..len {
                    buf.push(rng.next_u8());
                }
            }
        }
    }
}

fn run_one(target: &Target, input: &[u8]) -> Result<(), String> {
    catch_unwind(AssertUnwindSafe(|| (target.run)(input))).map_err(|payload| {
        if let Some(s) = payload.downcast_ref::<&str>() {
            (*s).to_owned()
        } else if let Some(s) = payload.downcast_ref::<String>() {
            s.clone()
        } else {
            "non-string panic".to_owned()
        }
    })
}

fn save_artifact(dir: &Path, target: &str, iter: u64, input: &[u8]) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|e| format!("artifacts dir 作成失敗: {e}"))?;
    let path = dir.join(format!("{target}-crash-{iter:08x}.bin"));
    fs::write(&path, input).map_err(|e| format!("artifact 保存失敗: {e}"))?;
    Ok(path)
}

fn fuzz_target(
    target: &Target,
    duration: Duration,
    seed: u64,
    artifacts_dir: &Path,
) -> Result<u64, String> {
    let mut corpus = (target.seeds)();
    if corpus.is_empty() {
        corpus.push(Vec::new());
    }
    let fixed_seeds = corpus.len();
    let max_corpus = fixed_seeds.saturating_add(64);
    let mut rng = Rng::new(seed);
    let mut iterations = 0u64;

    // まず全シードをそのまま流す
    for sample in &corpus {
        iterations += 1;
        if let Err(msg) = run_one(target, sample) {
            let saved = save_artifact(artifacts_dir, target.name, iterations, sample)?;
            return Err(format!(
                "[{}] seed で panic: {msg} (保存先: {})",
                target.name,
                saved.display()
            ));
        }
    }

    let deadline = Instant::now().checked_add(duration);
    let mut buf = Vec::with_capacity(256);
    while deadline.is_none_or(|d| Instant::now() < d) {
        let base = &corpus[rng.next_usize(corpus.len())];
        buf.clear();
        buf.extend_from_slice(base);
        mutate(&mut buf, &mut rng);
        iterations += 1;
        if let Err(msg) = run_one(target, &buf) {
            let saved = save_artifact(artifacts_dir, target.name, iterations, &buf)?;
            return Err(format!(
                "[{}] iter={iterations} で panic: {msg} (保存先: {})",
                target.name,
                saved.display()
            ));
        }
        // コーパスを一定数まで少しずつ入れ替えて探索の幅を広げる
        if iterations.is_multiple_of(512) && !buf.is_empty() {
            if corpus.len() < max_corpus {
                corpus.push(buf.clone());
            } else if corpus.len() > fixed_seeds {
                let slot = fixed_seeds + rng.next_usize(corpus.len() - fixed_seeds);
                corpus[slot] = buf.clone();
            }
        }
    }
    Ok(iterations)
}

fn print_usage() {
    eprintln!(
        "使い方: ikari-fuzz [--seconds <N>] [--target <name>] [--seed <u64>] [--artifacts-dir <dir>] [--list] [--replay <target> <file>]"
    );
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut seconds = 30u64;
    let mut target_filter: Option<String> = None;
    let mut seed = 0x2026_1129_0673u64;
    let mut artifacts_dir = PathBuf::from("fuzz/artifacts");

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--help" | "-h" => {
                print_usage();
                return ExitCode::SUCCESS;
            }
            "--list" => {
                for t in TARGETS {
                    println!("{}\t{}", t.name, t.summary);
                }
                return ExitCode::SUCCESS;
            }
            "--seconds" => {
                i += 1;
                let Some(val) = args.get(i).and_then(|s| s.parse::<u64>().ok()) else {
                    eprintln!("--seconds には 0 以上の整数を指定してください");
                    return ExitCode::FAILURE;
                };
                seconds = val;
            }
            "--target" => {
                i += 1;
                let Some(val) = args.get(i) else {
                    eprintln!("--target にはターゲット名を指定してください");
                    return ExitCode::FAILURE;
                };
                target_filter = Some(val.clone());
            }
            "--seed" => {
                i += 1;
                let Some(val) = args.get(i).and_then(|s| s.parse::<u64>().ok()) else {
                    eprintln!("--seed には u64 の整数を指定してください");
                    return ExitCode::FAILURE;
                };
                seed = val;
            }
            "--artifacts-dir" => {
                i += 1;
                let Some(val) = args.get(i) else {
                    eprintln!("--artifacts-dir にはパスを指定してください");
                    return ExitCode::FAILURE;
                };
                artifacts_dir = PathBuf::from(val);
            }
            "--replay" => {
                let (Some(name), Some(path)) = (args.get(i + 1), args.get(i + 2)) else {
                    eprintln!("--replay には <target> <file> を指定してください");
                    return ExitCode::FAILURE;
                };
                let Some(target) = find_target(name) else {
                    eprintln!("未知のターゲットです: {name}");
                    return ExitCode::FAILURE;
                };
                let Ok(data) = fs::read(path) else {
                    eprintln!("ファイルを読めません: {path}");
                    return ExitCode::FAILURE;
                };
                return match run_one(target, &data) {
                    Ok(()) => {
                        println!("[{}] replay OK ({} bytes)", target.name, data.len());
                        ExitCode::SUCCESS
                    }
                    Err(msg) => {
                        eprintln!("[{}] replay panic: {msg}", target.name);
                        ExitCode::FAILURE
                    }
                };
            }
            other => {
                eprintln!("未知の引数です: {other}");
                print_usage();
                return ExitCode::FAILURE;
            }
        }
        i += 1;
    }

    let selected: Vec<&Target> = match target_filter {
        Some(ref name) => match find_target(name) {
            Some(t) => vec![t],
            None => {
                eprintln!("未知のターゲットです: {name}（--list で一覧を確認できます）");
                return ExitCode::FAILURE;
            }
        },
        None => TARGETS.iter().collect(),
    };

    let duration = Duration::from_secs(seconds);
    for (idx, target) in selected.iter().enumerate() {
        let target_seed = seed.wrapping_add((idx as u64 + 1).wrapping_mul(0x9e37_79b9));
        match fuzz_target(target, duration, target_seed, &artifacts_dir) {
            Ok(iters) => {
                println!("[{}] OK ({iters} runs, {}s)", target.name, seconds);
            }
            Err(err) => {
                eprintln!("{err}");
                return ExitCode::FAILURE;
            }
        }
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_targets_handle_seeds_and_short_mutations_without_panic() {
        let dir = env::temp_dir().join("ikari-fuzz-unit-test");
        for (idx, target) in TARGETS.iter().enumerate() {
            let runs = fuzz_target(target, Duration::from_millis(50), 1 + idx as u64, &dir)
                .expect("fuzz target must not panic");
            assert!(
                runs >= (target.seeds)().len() as u64,
                "target {} ran fewer than seed count",
                target.name
            );
        }
    }
}
