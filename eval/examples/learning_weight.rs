//! 学習ファイルの行数と重さの測定（#782。レポート eval/reports/learning-weight-*.md）。評価専用。人工の learning.tsv だけを使う。
//!
//! - `gen --rows N --out DIR`: 人工の learning.tsv を DIR に作る（典型の行は約 211 バイト）。
//! - `open-save --dir DIR`: `LearningStore::open` と `save` の時間、書いたバイト、最大 RSS。`/usr/bin/time -l` と併せて使う。
//! - `save-alloc --dir DIR`: `save` 1 回のヒープ確保の回数とバイト（`--features dhat-heap` が要る。所要は dhat で遅くなるので見ない）。
//! - `lookup --dict DICT --total N --ks 10,100,1000,10000 [--feature match]`: 総行数 N に固定し、1 つの読みの行数 k を変えて、
//!   `lookup` と `Converter::convert`（LM なし。ranker=full）の p50/p99 を出す。
//!
//! 使い方の例は、レポートの「測り方」を見る。実機の学習ファイルは読まない。

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ikari_core::user::LEARNING_FILE_NAME;

const LEARNING_SCHEMA: u32 = 1;
use ikari_core::{Context, LearningStore, open_dir};
use ikari_eval::rss::max_rss_bytes;
use ikari_eval::setup::{SetupOptions, build, default_postal_path, default_vectors_path};
use ikari_stack::RankerSet;

#[cfg(feature = "dhat-heap")]
#[global_allocator]
static ALLOC: dhat::Alloc = dhat::Alloc;

const HEADER_COLUMNS: &str =
    "layer\tsource\tunit\treading\tsurface\tsegments\tfeature\tcount\tlast_day";
/// 1 つの読みあたりの背景の行数（読みが散らばる。k の測定では対象の読みに重ならない）
const ROWS_PER_READING: usize = 5;
/// 1 行の目標バイト数（実機の典型）
const TARGET_LINE_BYTES: usize = 211;
const TARGET_READING: &str = "きしゃ";
const LEFT_CONTEXT: &str = "昨日、";
const BASE_DAY: u32 = 20_000;

fn mix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

fn pad(n: usize) -> String {
    // segments の品詞の列を埋める（スラッシュを増やさない。3 バイト文字と ASCII で長さを合わせる）
    let mut s = "名".repeat(n / 3);
    s.push_str(&"a".repeat(n % 3));
    s
}

fn push_row(out: &mut String, unit: &str, reading: &str, surface: &str, feature: u64, i: u64) {
    let head = format!("usage\t-\t{unit}\t{reading}\t{surface}\t");
    let tail = format!(
        "\t{feature:016x}\t{}\t{}\n",
        1 + i % 3,
        BASE_DAY + (i % 300) as u32
    );
    let seg_core = format!("{surface}/{reading}/");
    let room = TARGET_LINE_BYTES.saturating_sub(head.len() + tail.len() + seg_core.len());
    let _ = write!(out, "{head}{seg_core}{}{tail}", pad(room));
}

/// 背景 `total - k` 行と、対象の読みの k 行。`match_feature` なら対象の行は特徴量 0（Unconditional）で表記が k 通り
fn make_file(total: usize, k: usize, match_feature: bool) -> String {
    let mut out = format!(
        "#ikari-learning\tschema={LEARNING_SCHEMA}\tsalt=0123456789abcdef\n{HEADER_COLUMNS}\n"
    );
    let background = total - k;
    for i in 0..background {
        let r = i / ROWS_PER_READING;
        let reading = format!("よみ{r:06}");
        let surface = format!("表記{i:07}");
        let unit = if i % 2 == 0 { "phrase" } else { "word" };
        push_row(
            &mut out,
            unit,
            &reading,
            &surface,
            mix(i as u64) | 1,
            i as u64,
        );
    }
    for j in 0..k {
        let (surface, feature) = if match_feature {
            (format!("記者{j:05}"), 0)
        } else {
            // 3 通りの表記 × 多数の特徴量（今の文脈に当たらない）
            (format!("記者{}", j % 3), mix(1_000_000_000 + j as u64) | 1)
        };
        push_row(
            &mut out,
            "phrase",
            TARGET_READING,
            &surface,
            feature,
            j as u64,
        );
    }
    out
}

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn pct(sorted: &[Duration], p: f64) -> Duration {
    sorted[(((sorted.len() - 1) as f64) * p).round() as usize]
}

fn report(label: &str, mut v: Vec<Duration>) {
    v.sort();
    println!(
        "{label} n={} p50={:.3}ms p99={:.3}ms max={:.3}ms",
        v.len(),
        pct(&v, 0.5).as_secs_f64() * 1e3,
        pct(&v, 0.99).as_secs_f64() * 1e3,
        v.last().unwrap().as_secs_f64() * 1e3
    );
}

fn mib(b: Option<u64>) -> String {
    b.map_or("?".into(), |b| format!("{:.1}MiB", b as f64 / 1048576.0))
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("gen") => {
            let rows: usize = arg(&args, "--rows").unwrap().parse().unwrap();
            let dir = PathBuf::from(arg(&args, "--out").unwrap());
            std::fs::create_dir_all(&dir).unwrap();
            let text = make_file(rows, 0, false);
            std::fs::write(dir.join(LEARNING_FILE_NAME), &text).unwrap();
            println!(
                "rows={rows} bytes={} avg_line={:.1}",
                text.len(),
                text.len() as f64 / rows as f64
            );
        }
        Some("open-save") => {
            let path = PathBuf::from(arg(&args, "--dir").unwrap()).join(LEARNING_FILE_NAME);
            let rss0 = max_rss_bytes();
            let t = Instant::now();
            let store = LearningStore::open(&path).unwrap();
            let open = t.elapsed();
            let rss1 = max_rss_bytes();
            let mut saves = Vec::new();
            let mut bytes = 0;
            for _ in 0..5 {
                let t = Instant::now();
                bytes = store.save().unwrap().bytes;
                saves.push(t.elapsed());
            }
            let rss2 = max_rss_bytes();
            saves.sort();
            println!(
                "rows={} open={:.1}ms save_median={:.1}ms save_max={:.1}ms save_bytes={bytes} rss_start={} rss_after_open={} rss_after_save={}",
                store.len(),
                open.as_secs_f64() * 1e3,
                saves[2].as_secs_f64() * 1e3,
                saves[4].as_secs_f64() * 1e3,
                mib(rss0),
                mib(rss1),
                mib(rss2),
            );
        }
        #[cfg(feature = "dhat-heap")]
        Some("save-alloc") => save_alloc(&args),
        Some("lookup") => lookup(&args),
        _ => eprintln!("usage: gen | open-save | save-alloc（--features dhat-heap） | lookup"),
    }
}

#[cfg(feature = "dhat-heap")]
fn save_alloc(args: &[String]) {
    let path = PathBuf::from(arg(args, "--dir").unwrap()).join(LEARNING_FILE_NAME);
    let store = LearningStore::open(&path).unwrap();
    // 数え始めるのは `open` のあと（`max_bytes` は save が上乗せした分だけになる）
    let _profiler = dhat::Profiler::builder().testing().build();
    let saved = store.save().unwrap();
    let heap = dhat::HeapStats::get();
    println!(
        "rows={} save_bytes={} alloc_blocks={} alloc_bytes={} peak_bytes={}",
        saved.rows, saved.bytes, heap.total_blocks, heap.total_bytes, heap.max_bytes
    );
}

fn lookup(args: &[String]) {
    let dict = PathBuf::from(arg(args, "--dict").unwrap());
    let total: usize = arg(args, "--total").unwrap().parse().unwrap();
    let ks: Vec<usize> = arg(args, "--ks")
        .unwrap()
        .split(',')
        .map(|x| x.parse().unwrap())
        .collect();
    let match_feature = arg(args, "--feature").as_deref() == Some("match");
    let iters: usize = arg(args, "--iters").map_or(300, |x| x.parse().unwrap());
    println!(
        "total={total} feature={}",
        if match_feature {
            "match(0)"
        } else {
            "mismatch"
        }
    );
    for k in ks {
        let tmp = std::env::temp_dir().join(format!("ikari-lw-{}-{k}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let text = make_file(total, k, match_feature);
        std::fs::write(tmp.join(LEARNING_FILE_NAME), &text).unwrap();
        let store = LearningStore::open(&tmp.join(LEARNING_FILE_NAME)).unwrap();
        // lookup だけ
        for _ in 0..20 {
            let _ = store.lookup(TARGET_READING);
        }
        let mut l = Vec::new();
        let mut hits = 0;
        for _ in 0..iters * 5 {
            let t = Instant::now();
            hits = store.lookup(TARGET_READING).len();
            l.push(t.elapsed());
        }
        report(
            &format!("k={k} rows={} lookup(hits={hits})", store.len()),
            l,
        );
        drop(store);
        // convert（ranker=full、LM なし）。同じ learning.tsv を user_dir から開く
        let loaded = open_dir(&dict).unwrap();
        let opts = SetupOptions {
            ranker: Some(RankerSet::Full),
            default_vectors: Some(default_vectors_path(&dict)),
            user_dir: Some(tmp.clone()),
            packs: true,
            postal_tsv: Some(default_postal_path(&dict)),
            ..Default::default()
        };
        let setup = build(loaded.dict, loaded.grammar, &opts).unwrap();
        let ctx = Context::new().with_left_text(LEFT_CONTEXT.to_string());
        let run = |reading: &str| {
            let t = Instant::now();
            let mut conv = setup.converter.convert(reading, &ctx);
            let n = conv.page(0).map_or(0, |p| p.candidates.len());
            (t.elapsed(), n)
        };
        for _ in 0..10 {
            run(TARGET_READING);
        }
        let mut c = Vec::new();
        let mut n = 0;
        for _ in 0..iters {
            let (d, m) = run(TARGET_READING);
            c.push(d);
            n = m;
        }
        report(&format!("k={k} convert({TARGET_READING}, cands={n})"), c);
        // 対象の読みを含まない入力（背景だけ。比較用）
        let mut c = Vec::new();
        for _ in 0..iters {
            c.push(run("かんじ").0);
        }
        report(&format!("k={k} convert(かんじ; 対象の読みを含まない)"), c);
        let _ = std::fs::remove_dir_all(&tmp);
    }
    let _: Option<&Path> = None;
}
