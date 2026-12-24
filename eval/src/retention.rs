//! 学習の保持の曲線の測定（学習ファイルの上限での刈り込みが、先に学習した項目をどれだけ残すか）。
//!
//! 評価専用。確定の流れ（ターゲット → 詰め物の確定）を流し、保存（刈り込み）を挟みながら、
//! 「最初に学習した項目が、その後 K 回の確定のあとも 1 位のままか」を数える。
//! 上限と刈る順は [`LearningStore`] の評価用の口（`dev-knobs`）で替える。実機の学習ファイルは使わない。

use std::fmt::Write as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ikari_core::user::{LayerSel, PruneOrderFn, RecentClock};
use ikari_core::{Converter, LearningStore, WordVectors};

use crate::EvalCase;
use crate::carry::left_context;
use crate::run::find_rank_until;

/// 直前ボーナスの窓（ADR 0045）より十分長く、確定ごとに時計を進める秒数。直前ボーナスで 1 位になるのを避ける
const CLOCK_STEP_SECS: u64 = 3600;
const MILLIS_PER_SEC: u64 = 1000;
/// 学習の日の起点は「今日」からこの日数だけ前にする（順位付けは今日を基準に忘却するので、遠い過去にしない）
const START_DAYS_AGO: u32 = 60;

#[derive(Clone, Debug)]
pub struct RetentionConfig {
    /// ターゲット（最初に学習する項目）の数
    pub targets: usize,
    /// 行数の上限の一覧（`usize::MAX` は刈らない基準）
    pub caps: Vec<usize>,
    /// ターゲットのあとの確定の回数 K の一覧（昇順）
    pub ks: Vec<usize>,
    /// 1 日あたりの確定の回数（`last_day` を進める。同日内は読みの五十音順で刈られる）
    pub commits_per_day: usize,
    /// 何回の確定ごとに保存するか（製品は 5 秒ごと）
    pub save_every: usize,
    pub max_rank: usize,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub context: String,
    pub reading: String,
    pub surface: String,
    pub field: Option<crate::carry::FieldMode>,
    pub history: String,
}

#[derive(Clone, Debug)]
pub struct CapResult {
    pub cap: usize,
    /// 学習で 1 位になったターゲット（K=0 のとき）
    pub learned: usize,
    /// K ごとの（1 位のまま残った数、そのときの行数）
    pub points: Vec<(usize, usize, usize)>,
    /// 詰め物の確定 1 回あたりに増えた行数の平均（ここまでの刈りを含まない最初の期間の概算は基準の行で見る）
    pub rows_added_per_commit: f64,
    /// 確定に失敗した（候補に出なかった）詰め物の数
    pub skipped_fillers: usize,
}

pub struct Retention<'a> {
    pub converter: &'a Converter,
    pub store: &'a Arc<LearningStore>,
    pub vectors: Option<&'a dyn WordVectors>,
    pub clock: Arc<AtomicU64>,
}

impl Retention<'_> {
    fn convert(&self, it: &Item, max_rank: usize) -> (ikari_core::Conversion, Option<usize>) {
        let ctx = left_context(&it.context, it.field, &it.history, None);
        let mut conv = self.converter.convert(&it.reading, &ctx);
        let (rank, _) = find_rank_until(&mut conv, max_rank, &|s| s == it.surface, None);
        (conv, rank)
    }

    fn rank(&self, it: &Item, max_rank: usize) -> Option<usize> {
        self.convert(it, max_rank).1
    }

    /// 確定して学習させる。候補に出なければ false
    fn commit(&self, it: &Item, max_rank: usize, day: u32) -> bool {
        let (conv, rank) = self.convert(it, max_rank);
        let Some(event) = rank.and_then(|r| conv.commit(r - 1)) else {
            return false;
        };
        self.store.record(&event, self.vectors, day);
        self.clock
            .fetch_add(CLOCK_STEP_SECS * MILLIS_PER_SEC, Ordering::Relaxed);
        true
    }

    fn count_top1(&self, targets: &[Item], max_rank: usize) -> usize {
        targets
            .iter()
            .filter(|t| self.rank(t, max_rank) == Some(1))
            .count()
    }

    /// 学習のない状態で 1 位ではない（かつ候補に出る）項目を、先頭から `n` 個選ぶ
    pub fn pick_targets(&self, items: &[Item], n: usize, max_rank: usize) -> (Vec<Item>, usize) {
        self.store.reset(LayerSel::All);
        let mut picked = Vec::new();
        let mut used = 0;
        for it in items {
            if picked.len() >= n {
                break;
            }
            used += 1;
            if matches!(self.rank(it, max_rank), Some(r) if r > 1) {
                picked.push(it.clone());
            }
        }
        (picked, used)
    }

    pub fn run_cap(
        &self,
        cap: usize,
        targets: &[Item],
        fillers: &[Item],
        cfg: &RetentionConfig,
        order: Option<PruneOrderFn>,
    ) -> CapResult {
        self.store.reset(LayerSel::All);
        self.store.set_max_rows_for_eval(cap);
        if let Some(order) = order {
            self.store.set_prune_order_for_eval(order);
        }
        let base_day = ikari_core::user::today_unix_day().saturating_sub(START_DAYS_AGO);
        let mut day = base_day;
        for t in targets {
            self.commit(t, cfg.max_rank, day);
        }
        let _ = self.store.save();
        let rows_after_targets = self.store.len();
        let learned = self.count_top1(targets, cfg.max_rank);
        let mut points = vec![(0, learned, self.store.len())];
        let (mut done, mut skipped) = (0usize, 0usize);
        let mut next_k = cfg.ks.iter().copied().filter(|&k| k > 0).peekable();
        let mut added_total = 0usize;
        let mut commits_total = 0usize;
        let max_k = cfg.ks.iter().copied().max().unwrap_or(0);
        let target_readings: std::collections::HashSet<&str> =
            targets.iter().map(|t| t.reading.as_str()).collect();
        for it in fillers
            .iter()
            .filter(|f| !target_readings.contains(f.reading.as_str()))
        {
            if done >= max_k {
                break;
            }
            day = base_day + 1 + (done / cfg.commits_per_day.max(1)) as u32;
            let before = self.store.len();
            if self.commit(it, cfg.max_rank, day) {
                done += 1;
                commits_total += 1;
                added_total += self.store.len().saturating_sub(before);
                if done % cfg.save_every.max(1) == 0 {
                    let _ = self.store.save();
                }
                if next_k.peek() == Some(&done) {
                    next_k.next();
                    let _ = self.store.save();
                    points.push((
                        done,
                        self.count_top1(targets, cfg.max_rank),
                        self.store.len(),
                    ));
                }
            } else {
                skipped += 1;
            }
        }
        let _ = rows_after_targets;
        CapResult {
            cap,
            learned,
            points,
            rows_added_per_commit: added_total as f64 / commits_total.max(1) as f64,
            skipped_fillers: skipped,
        }
    }
}

/// 時計を手動にして共有する（直前ボーナスの窓を確実に越える）
pub fn manual_clock(store: &LearningStore) -> Arc<AtomicU64> {
    let clock = Arc::new(AtomicU64::new(0));
    store.recent().set_clock(RecentClock::Manual(clock.clone()));
    clock
}

/// 評価セットの行から項目を作る（同じ（文脈、読み、正解）は 1 つだけ。正解は `expected` の最初の別解）
pub fn items_from_cases(cases: &[EvalCase]) -> Vec<Item> {
    let mut seen = std::collections::HashSet::new();
    cases
        .iter()
        .filter(|c| {
            !c.is_unreachable()
                && seen.insert((
                    c.context.clone(),
                    c.reading.clone(),
                    c.alternatives()[0].to_owned(),
                ))
        })
        .map(|c| Item {
            context: c.context.clone(),
            reading: c.reading.clone(),
            surface: c.alternatives()[0].to_owned(),
            field: c.field,
            history: c.history.clone(),
        })
        .collect()
}

pub fn render(
    results: &[CapResult],
    cfg: &RetentionConfig,
    n_targets: usize,
    label: &str,
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# 学習の保持の曲線（{label}）\n");
    let _ = writeln!(
        out,
        "ターゲット {n_targets} 個、1 日 {} 回の確定、{} 回ごとに保存。セルは「K 回の確定のあとも 1 位のターゲット数 / K=0 で 1 位だった数」（括弧は学習の行数）。\n",
        cfg.commits_per_day, cfg.save_every
    );
    let mut head = String::from("| 上限（行） |");
    let mut sep = String::from("|---|");
    for k in &cfg.ks {
        let _ = write!(head, " K={k} |");
        sep.push_str("---|");
    }
    head.push_str(" 1 確定あたりの増加行 | 失敗した詰め物 |");
    sep.push_str("---|---|");
    let _ = writeln!(out, "{head}\n{sep}");
    for r in results {
        let cap = if r.cap == usize::MAX {
            "なし".to_owned()
        } else {
            r.cap.to_string()
        };
        let mut row = format!("| {cap} |");
        for k in &cfg.ks {
            match r.points.iter().find(|p| p.0 == *k) {
                Some((_, n, rows)) => {
                    let _ = write!(row, " {n}/{} ({rows}) |", r.learned);
                }
                None => row.push_str(" - |"),
            }
        }
        let _ = write!(
            row,
            " {:.1} | {} |",
            r.rows_added_per_commit, r.skipped_fillers
        );
        let _ = writeln!(out, "{row}");
    }
    out
}
