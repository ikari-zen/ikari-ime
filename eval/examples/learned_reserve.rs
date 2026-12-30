//! 学習した表記を最初のプールに足す件数 N（`ConvertOptions::learned_reserve`。ADR 0098 §2.4・§6 の 1、#784）の測定。評価専用。
//!
//! 学習は一時ディレクトリに人工で作る（実機の学習ファイルは読まない）。LM は使わない。
//!
//! - `cases --dict DIR --set A.tsv --set B.tsv …`: 学習なしで正解が最初のプールの外にある行を数え、その行を 1 回選んだあとの
//!   順位を N ごとに出す。続けて、1 位でなかった行を全部 1 回ずつ選んで貯めた学習で、全部の行の 1 位の数を N ごとに出す。
//! - `several --dict DIR --set …`: 1 つの読みで、プールの外の表記を 1・2・4・8 個選んだあとに、何個が出るかを N ごとに出す。
//! - `time --dict DIR --set … [--repeat R]`: 変換（1 ページ目まで）の時間を、学習の状態 × 読みの長さの帯 × N ごとに出す。
//!
//! 使い方の例は、レポート eval/reports/learned-reserve-784-20261230.md を見る。

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ikari_core::user::{LayerSel, today_unix_day};
use ikari_core::{CandidateMarks, CandidateOrigin, Context, Conversion, open_dir};
use ikari_dict_format::MAX_READING_CHARS;
use ikari_eval::carry::left_context;
use ikari_eval::setup::{
    Setup, SetupOptions, build, default_postal_path, default_vectors_path, preset_profile,
};
use ikari_eval::{EvalCase, load_cases};
use ikari_stack::RankerSet;

const LIMITS: [usize; 5] = [0, 1, 2, 4, 8];
/// 製品の ikari-reranker が 1 回に採点する候補の上限（ADR 0089 §1.3）
const LM_FRAME: usize = 32;
const PAGE_SIZE: usize = 9;
/// 正解を探す深さ
const MAX_DEPTH: usize = 400;
/// `time` で覚えさせる、プールの外の表記の数の最大
const MAX_LEARNED: usize = 8;
/// `time` の 1 つの帯の読みの数の上限
const READINGS_PER_BAND: usize = 60;
const DEFAULT_REPEAT: usize = 20;
/// 読みの長さの帯（上限の文字数と名前）。掃引の記録（candidate-pool-sweep-2026-11-04）と同じ切り方
const BANDS: [(usize, &str); 3] = [(5, "〜5"), (12, "6〜12"), (usize::MAX, "13〜")];

fn band_of(reading: &str) -> usize {
    let n = reading.chars().count();
    BANDS.iter().position(|(max, _)| n <= *max).unwrap()
}

fn values(args: &[String], name: &str) -> Vec<String> {
    args.windows(2)
        .filter(|w| w[0] == name)
        .map(|w| w[1].clone())
        .collect()
}

/// セットを読み、同じ（文脈、読み、正解）の行を 1 つにまとめる
fn read_cases(args: &[String]) -> Vec<EvalCase> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for path in values(args, "--set") {
        let text = std::fs::read_to_string(&path).unwrap();
        for c in load_cases(&text).unwrap() {
            let key = (
                c.context.clone(),
                c.right.clone(),
                c.history.clone(),
                c.profile.clone(),
                c.reading.clone(),
                c.expected.clone(),
            );
            if seen.insert(key) {
                out.push(c);
            }
        }
    }
    out
}

fn open_setups(dict: &Path) -> Vec<(usize, Setup)> {
    LIMITS
        .iter()
        .map(|&n| {
            let loaded = open_dir(dict).unwrap();
            let opts = SetupOptions {
                ranker: Some(RankerSet::Full),
                default_vectors: Some(default_vectors_path(dict)),
                packs: true,
                postal_tsv: Some(default_postal_path(dict)),
                learned_reserve: Some(n),
                ..Default::default()
            };
            (n, build(loaded.dict, loaded.grammar, &opts).unwrap())
        })
        .collect()
}

fn context_of(case: &EvalCase) -> Context {
    left_context(&case.context, case.field, &case.history, None)
        .with_right_text(case.right.as_str())
        .with_profile(case.profile.as_deref().and_then(preset_profile))
}

/// 条件に合う候補の順位（0 始まり）。`MAX_DEPTH` 位まで
fn find(conv: &mut Conversion, is_match: impl Fn(&str) -> bool) -> Option<usize> {
    let mut page = 0;
    let mut from = 0;
    loop {
        if let Some(i) = conv.generated()[from..]
            .iter()
            .position(|c| is_match(&c.surface))
        {
            return Some(from + i);
        }
        from = conv.generated().len();
        if from >= MAX_DEPTH {
            return None;
        }
        while conv.generated().len() == from {
            conv.page(page)?;
            page += 1;
        }
    }
}

/// `surface` を選んで確定する。候補に出なければ false
fn choose(setup: &Setup, reading: &str, ctx: &Context, is_match: impl Fn(&str) -> bool) -> bool {
    let mut conv = setup.converter.convert(reading, ctx);
    let Some(at) = find(&mut conv, is_match) else {
        return false;
    };
    let store = setup.store.as_ref().unwrap();
    store.record(
        &conv.commit(at).unwrap(),
        setup.vectors.as_deref(),
        today_unix_day(),
    );
    true
}

/// LM の枠の対象（Rewriter を除く最初のプール）の数と、学習の印の付いた数
fn frame_of(conv: &Conversion) -> (usize, usize) {
    let targets: Vec<_> = conv
        .generated()
        .iter()
        .filter(|c| !matches!(c.origin, CandidateOrigin::Rewriter { .. }))
        .collect();
    let learned = targets
        .iter()
        .filter(|c| c.marks.contains(CandidateMarks::LEARNED))
        .count();
    (targets.len(), learned)
}

fn cases(args: &[String], setups: &[(usize, Setup)]) {
    let cases = read_cases(args);
    let plain = &setups[0].1;
    let mut outside = Vec::new();
    let mut missing = 0;
    let mut not_first = Vec::new();
    for case in &cases {
        let mut conv = plain.converter.convert(&case.reading, &context_of(case));
        let pool = conv.generated().len();
        match find(&mut conv, |s| case.matches(s)) {
            None => missing += 1,
            Some(at) => {
                if at > 0 {
                    not_first.push(case);
                }
                if at >= pool {
                    outside.push((case, at + 1));
                }
            }
        }
    }
    println!(
        "行 {}（重なりを除く）。1 位でない {}、正解が最初のプールの外 {}、{MAX_DEPTH} 位までに出ない {missing}",
        cases.len(),
        not_first.len(),
        outside.len()
    );

    println!("\n## 1 回選んだあと（行ごとに学習を空にする）");
    println!(
        "N\t1位\t1位（直前ボーナスなし）\t1ページ目（直前ボーナスなし）\tプールの中\tLM の枠を超えた行\t枠からあふれた件数"
    );
    let mut detail: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for (n, setup) in setups {
        let store = setup.store.as_ref().unwrap();
        let (mut top_recent, mut top, mut page, mut in_pool, mut over_rows, mut over) =
            (0, 0, 0, 0, 0, 0);
        for (case, _) in &outside {
            store.reset(LayerSel::All);
            let ctx = context_of(case);
            assert!(choose(setup, &case.reading, &ctx, |s| case.matches(s)));
            let conv = setup.converter.convert(&case.reading, &ctx);
            top_recent += usize::from(case.matches(&conv.generated()[0].surface));
            store.recent().clear();
            let mut conv = setup.converter.convert(&case.reading, &ctx);
            let pool = conv.generated().len();
            let (targets, _) = frame_of(&conv);
            over_rows += usize::from(targets > LM_FRAME);
            over += targets.saturating_sub(LM_FRAME);
            let at = find(&mut conv, |s| case.matches(s)).unwrap();
            top += usize::from(at == 0);
            page += usize::from(at < PAGE_SIZE);
            in_pool += usize::from(at < pool);
            detail
                .entry(&case.id)
                .or_default()
                .push((at + 1).to_string());
        }
        println!("{n}\t{top_recent}\t{top}\t{page}\t{in_pool}\t{over_rows}\t{over}");
        store.reset(LayerSel::All);
    }
    println!(
        "\n行\t読み\t正解\t学習なしの順位\t1 回選んだあとの順位（N = {LIMITS:?}、直前ボーナスなし）"
    );
    for (case, rank) in &outside {
        println!(
            "{}\t{}\t{}\t{rank}\t{}",
            case.id,
            case.reading,
            case.expected,
            detail[case.id.as_str()].join(" / ")
        );
    }

    println!(
        "\n## 1 位でなかった {} 行を全部 1 回ずつ選んで貯めた学習で、全部の行を引く（直前ボーナスなし）",
        not_first.len()
    );
    println!(
        "N\t1位\tN=0 から改善\tN=0 から悪化\tLM の枠を超えた行\t枠からあふれた件数\tあふれの最大"
    );
    let mut base: Vec<bool> = Vec::new();
    for (n, setup) in setups {
        for case in &not_first {
            choose(setup, &case.reading, &context_of(case), |s| case.matches(s));
        }
        let store = setup.store.as_ref().unwrap();
        store.recent().clear();
        let (mut over_rows, mut over, mut over_max) = (0, 0, 0);
        let firsts: Vec<bool> = cases
            .iter()
            .map(|case| {
                let conv = setup.converter.convert(&case.reading, &context_of(case));
                let extra = frame_of(&conv).0.saturating_sub(LM_FRAME);
                over_rows += usize::from(extra > 0);
                over += extra;
                over_max = over_max.max(extra);
                conv.generated()
                    .first()
                    .is_some_and(|c| case.matches(&c.surface))
            })
            .collect();
        if base.is_empty() {
            base = firsts.clone();
        }
        let count = |f: &dyn Fn(bool, bool) -> bool| {
            base.iter().zip(&firsts).filter(|&(&b, &v)| f(b, v)).count()
        };
        println!(
            "{n}\t{}\t{}\t{}\t{over_rows}\t{over}\t{over_max}",
            firsts.iter().filter(|f| **f).count(),
            count(&|b, v| !b && v),
            count(&|b, v| b && !v),
        );
        store.reset(LayerSel::All);
    }
}

/// `time` の対象の読みと、その最初のプールの外の表記（`MAX_LEARNED` 件）
struct Target {
    reading: String,
    band: usize,
    outside: Vec<String>,
}

fn targets(args: &[String], plain: &Setup) -> Vec<Target> {
    let mut per_band = [0; BANDS.len()];
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for case in read_cases(args) {
        let band = band_of(&case.reading);
        // 長い読みの全体は学習しない（`LearningStore::record`）
        if case.reading.chars().count() > MAX_READING_CHARS
            || per_band[band] >= READINGS_PER_BAND
            || !seen.insert(case.reading.clone())
        {
            continue;
        }
        let mut conv = plain.converter.convert(&case.reading, &Context::new());
        let pool = conv.generated().len();
        // 深い所の表記を使う（プールのすぐ外から、続きの塊をまたいで取る）
        let _ = find(&mut conv, |_| false);
        let rest = &conv.generated()[pool..];
        if rest.len() < MAX_LEARNED {
            continue;
        }
        let step = rest.len() / MAX_LEARNED;
        per_band[band] += 1;
        out.push(Target {
            reading: case.reading,
            band,
            outside: rest
                .iter()
                .step_by(step)
                .take(MAX_LEARNED)
                .map(|c| c.surface.clone())
                .collect(),
        });
    }
    out
}

/// 1 つの読みで、プールの外の表記を k 個 1 回ずつ選んだあと、k 個のうちプールと 1 ページ目に出た数
fn several(args: &[String], setups: &[(usize, Setup)]) {
    let targets = targets(args, &setups[0].1);
    println!(
        "選んだ数 k\t帯\t読みの数\tN\tプールの中（平均）\t1ページ目（平均）\tLM の枠からあふれた件数（平均）"
    );
    for k in [1, 2, 4, MAX_LEARNED] {
        for (band, (_, name)) in BANDS.iter().enumerate() {
            let readings: Vec<_> = targets.iter().filter(|t| t.band == band).collect();
            for (n, setup) in setups {
                let store = setup.store.as_ref().unwrap();
                let ctx = Context::new();
                let (mut in_pool, mut in_page, mut over) = (0, 0, 0);
                for t in &readings {
                    store.reset(LayerSel::All);
                    let chosen = &t.outside[..k];
                    for surface in chosen {
                        assert!(choose(setup, &t.reading, &ctx, |s| s == surface));
                    }
                    store.recent().clear();
                    let conv = setup.converter.convert(&t.reading, &ctx);
                    let at = |s: &String| conv.generated().iter().position(|c| c.surface == *s);
                    let ranks: Vec<usize> = chosen.iter().filter_map(at).collect();
                    in_pool += ranks.len();
                    in_page += ranks.iter().filter(|r| **r < PAGE_SIZE).count();
                    over += frame_of(&conv).0.saturating_sub(LM_FRAME);
                }
                let mean = |v: usize| v as f64 / readings.len() as f64;
                println!(
                    "{k}\t{name}\t{}\t{n}\t{:.2}\t{:.2}\t{:.2}",
                    readings.len(),
                    mean(in_pool),
                    mean(in_page),
                    mean(over)
                );
            }
        }
    }
}

fn percentile(sorted: &[Duration], p: f64) -> f64 {
    sorted[((sorted.len() - 1) as f64 * p).round() as usize].as_secs_f64() * 1e3
}

fn time(args: &[String], setups: &[(usize, Setup)]) {
    let repeat = values(args, "--repeat")
        .first()
        .map_or(DEFAULT_REPEAT, |r| r.parse().unwrap());
    let targets = targets(args, &setups[0].1);
    println!("学習\t帯\t読みの数\tN\tp50 ms\tp95 ms\tプールに入った数（読みあたりの平均）");
    for learned in [0, 1, MAX_LEARNED] {
        // (帯, N の番号) -> 時間、プールに入った数の合計
        let mut times: BTreeMap<(usize, usize), (Vec<Duration>, usize)> = BTreeMap::new();
        for t in &targets {
            let ctx = Context::new();
            for (_, setup) in setups {
                setup.store.as_ref().unwrap().reset(LayerSel::All);
                for surface in t.outside.iter().take(learned) {
                    assert!(choose(setup, &t.reading, &ctx, |s| s == surface));
                }
                setup.store.as_ref().unwrap().recent().clear();
            }
            // N を交互に流して、時間の揺れを N の間で揃える。最初の 1 回は温める分
            for round in 0..=repeat {
                for (i, (_, setup)) in setups.iter().enumerate() {
                    let start = Instant::now();
                    let mut conv = setup.converter.convert(&t.reading, &ctx);
                    let _ = conv.page(0);
                    let elapsed = start.elapsed();
                    let slot = times.entry((t.band, i)).or_default();
                    if round == 0 {
                        // 上限の内なのに入らなかったもの（探索の予算切れ）
                        if learned <= setups[i].0 {
                            for s in &t.outside[..learned] {
                                if conv.generated().iter().all(|c| c.surface != **s) {
                                    eprintln!("not added: N={} {} {s}", setups[i].0, t.reading);
                                }
                            }
                        }
                        slot.1 += t.outside[..learned]
                            .iter()
                            .filter(|s| conv.generated().iter().any(|c| c.surface == **s))
                            .count();
                    } else {
                        slot.0.push(elapsed);
                    }
                }
            }
        }
        for ((band, i), (mut v, added)) in times {
            v.sort();
            let readings = targets.iter().filter(|t| t.band == band).count();
            println!(
                "{learned} 件\t{}\t{readings}\t{}\t{:.3}\t{:.3}\t{:.2}",
                BANDS[band].1,
                setups[i].0,
                percentile(&v, 0.5),
                percentile(&v, 0.95),
                added as f64 / readings as f64
            );
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dict = values(&args, "--dict").first().map(PathBuf::from);
    let (Some(mode), Some(dict)) = (args.get(1), dict) else {
        eprintln!("usage: cases | several | time --dict DIR --set TSV… [--repeat R]");
        std::process::exit(2);
    };
    let setups = open_setups(&dict);
    // 同じ学習の設定で比べていること（N 以外は同じ構成）
    assert!(setups.iter().all(|(_, s)| s.store.is_some()));
    match mode.as_str() {
        "cases" => cases(&args, &setups),
        "several" => several(&args, &setups),
        "time" => time(&args, &setups),
        other => {
            eprintln!("unknown mode {other}");
            std::process::exit(2);
        }
    }
}
