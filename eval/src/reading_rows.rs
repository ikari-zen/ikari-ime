//! 読みごとの学習の行数の分布（`ikari-eval retention`。#782。k の現実的な伸びを見る）。評価専用。
//!
//! `lookup` は 1 つの読みの行を全部複製するので、重さは総行数ではなく「1 つの読みの行数 k」で決まる。
//! 上限（20 万行）に着くまでの詰め物のあとの、読みごとの行数の分布と、最大の読みを数える。

use std::collections::HashMap;

use ikari_core::LearningStore;

use crate::retention::CapResult;
use crate::retention_synth::Stats;

/// 上位の読みを何個まで出すか
const TOP_READINGS: usize = 5;

/// 読みごとの行数（読みの数、分布、最大の読み）
#[derive(Clone, Debug, Default)]
pub struct ReadingRows {
    pub readings: usize,
    pub rows: usize,
    /// 読みごとの行数の分布
    pub per_reading: Stats,
    /// 行数の多い読み（読み、行数）
    pub top: Vec<(String, usize)>,
}

impl ReadingRows {
    pub fn measure(store: &LearningStore) -> Self {
        let mut by: HashMap<String, usize> = HashMap::new();
        let mut rows = 0;
        for r in store.records() {
            rows += 1;
            *by.entry(r.reading).or_default() += 1;
        }
        let mut counts: Vec<usize> = by.values().copied().collect();
        let mut top: Vec<_> = by.into_iter().collect();
        top.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        top.truncate(TOP_READINGS);
        Self {
            readings: counts.len(),
            rows,
            per_reading: Stats::from(&mut counts),
            top,
        }
    }
}

pub fn render_reading_rows(by_order: &[(String, Vec<CapResult>)]) -> String {
    let mut out = String::from(
        "\n### 読みごとの行数（最後の保存のあと。lookup が複製する k）\n\n| 順 | 上限 | 行数 | 読みの数 | 平均 | 中央値 | p95 | 最大 | 最大の読み（行数） |\n|---|---|---|---|---|---|---|---|---|\n",
    );
    for (name, results) in by_order {
        for r in results {
            let d = &r.reading_rows;
            let top = d
                .top
                .iter()
                .map(|(reading, n)| format!("{reading}({n})"))
                .collect::<Vec<_>>()
                .join(" ");
            out.push_str(&format!(
                "| {name} | {} | {} | {} | {:.1} | {} | {} | {} | {top} |\n",
                if r.cap == usize::MAX {
                    "max".to_owned()
                } else {
                    r.cap.to_string()
                },
                d.rows,
                d.readings,
                d.per_reading.mean,
                d.per_reading.p50,
                d.per_reading.p95,
                d.per_reading.max,
            ));
        }
    }
    out
}
