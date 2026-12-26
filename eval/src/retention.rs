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
    /// 文脈つきの組（同じ読みで、文脈によって正解が違う 2 項目）の数
    pub pairs: usize,
    /// 上限を超えたとき、上限の何 % まで刈るか（100 なら今まで通り）
    pub floor_percent: usize,
}

/// 同じ読みで、文脈によって正解の表記が違う 2 項目
#[derive(Clone, Debug)]
pub struct Pair(pub Item, pub Item);

#[derive(Clone, Debug)]
pub struct Item {
    pub context: String,
    pub reading: String,
    pub surface: String,
    pub field: Option<crate::carry::FieldMode>,
    pub history: String,
}

/// K 回の確定のあとの状態
#[derive(Clone, Debug)]
pub struct Point {
    pub k: usize,
    /// 1 位のまま残った単独のターゲットの数
    pub single: usize,
    /// 組ごとの、1 位のままの側の数（0〜2。2 なら文脈の使い分けが残っている）
    pub pair_states: Vec<u8>,
    pub rows: usize,
}

impl Point {
    pub fn pair_both(&self) -> usize {
        self.pair_states.iter().filter(|&&n| n == 2).count()
    }
    pub fn pair_one(&self) -> usize {
        self.pair_states.iter().filter(|&&n| n == 1).count()
    }
}

#[derive(Clone, Debug)]
pub struct CapResult {
    pub cap: usize,
    /// 学習で 1 位になった単独のターゲット（K=0 のとき）
    pub learned: usize,
    pub points: Vec<Point>,
    /// 詰め物の確定 1 回あたりに増えた行数の平均
    pub rows_added_per_commit: f64,
    /// 確定に失敗した（候補に出なかった）詰め物の数
    pub skipped_fillers: usize,
    /// 上限を超えて刈り込みが走った回数
    pub prune_events: usize,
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
    pub fn pick_targets(
        &self,
        items: &[Item],
        n: usize,
        max_rank: usize,
        exclude_readings: &std::collections::HashSet<String>,
    ) -> Vec<Item> {
        self.store.reset(LayerSel::All);
        let mut picked = Vec::new();
        for it in items {
            if picked.len() >= n {
                break;
            }
            if !exclude_readings.contains(&it.reading)
                && matches!(self.rank(it, max_rank), Some(r) if r > 1)
            {
                picked.push(it.clone());
            }
        }
        picked
    }

    fn pair_states(&self, pairs: &[Pair], max_rank: usize) -> Vec<u8> {
        pairs
            .iter()
            .map(|p| {
                u8::from(self.rank(&p.0, max_rank) == Some(1))
                    + u8::from(self.rank(&p.1, max_rank) == Some(1))
            })
            .collect()
    }

    /// 学習なしで両方 1 位ではない組のうち、全部を学習させたあと（上限なし）に両方 1 位になるものだけを残す
    pub fn learnable_pairs(
        &self,
        targets: &[Item],
        pairs: Vec<Pair>,
        max_rank: usize,
    ) -> Vec<Pair> {
        self.store.reset(LayerSel::All);
        // 学習なしで両方 1 位の組は、学習の保持を測れないので除く
        let baseline = self.pair_states(&pairs, max_rank);
        let pairs: Vec<Pair> = pairs
            .into_iter()
            .zip(baseline)
            .filter(|(_, n)| *n < 2)
            .map(|(p, _)| p)
            .collect();
        self.store.set_max_rows_for_eval(usize::MAX);
        let day = ikari_core::user::today_unix_day().saturating_sub(START_DAYS_AGO);
        for t in targets {
            self.commit(t, max_rank, day);
        }
        for p in &pairs {
            self.commit(&p.0, max_rank, day);
            self.commit(&p.1, max_rank, day);
        }
        let states = self.pair_states(&pairs, max_rank);
        pairs
            .into_iter()
            .zip(states)
            .filter(|(_, n)| *n == 2)
            .map(|(p, _)| p)
            .collect()
    }

    pub fn run_cap(
        &self,
        cap: usize,
        targets: &[Item],
        pairs: &[Pair],
        fillers: &[Item],
        cfg: &RetentionConfig,
        order: PruneOrderFn,
    ) -> CapResult {
        self.store.reset(LayerSel::All);
        self.store.set_max_rows_for_eval(cap);
        self.store.set_prune_order_for_eval(order);
        self.store
            .set_prune_floor_percent_for_eval(cfg.floor_percent);
        let events_before = self.store.prune_events_for_eval();
        let base_day = ikari_core::user::today_unix_day().saturating_sub(START_DAYS_AGO);
        for t in targets {
            self.commit(t, cfg.max_rank, base_day);
        }
        for p in pairs {
            self.commit(&p.0, cfg.max_rank, base_day);
            self.commit(&p.1, cfg.max_rank, base_day);
        }
        let _ = self.store.save();
        let learned = self.count_top1(targets, cfg.max_rank);
        let mut points = vec![Point {
            k: 0,
            single: learned,
            pair_states: self.pair_states(pairs, cfg.max_rank),
            rows: self.store.len(),
        }];
        let (mut done, mut skipped) = (0usize, 0usize);
        let mut next_k = cfg.ks.iter().copied().filter(|&k| k > 0).peekable();
        let (mut added_total, mut commits_total) = (0usize, 0usize);
        let max_k = cfg.ks.iter().copied().max().unwrap_or(0);
        for it in fillers {
            if done >= max_k {
                break;
            }
            let day = base_day + 1 + (done / cfg.commits_per_day.max(1)) as u32;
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
                    points.push(Point {
                        k: done,
                        single: self.count_top1(targets, cfg.max_rank),
                        pair_states: self.pair_states(pairs, cfg.max_rank),
                        rows: self.store.len(),
                    });
                }
            } else {
                skipped += 1;
            }
        }
        CapResult {
            cap,
            learned,
            points,
            rows_added_per_commit: added_total as f64 / commits_total.max(1) as f64,
            skipped_fillers: skipped,
            prune_events: self.store.prune_events_for_eval() - events_before,
        }
    }
}

/// 同じ読みで、文脈も正解も違う 2 項目の組を、評価セットの順に最大 `n` 組選ぶ
pub fn pick_pairs(items: &[Item], n: usize) -> Vec<Pair> {
    let mut by_reading: std::collections::BTreeMap<&str, Vec<&Item>> = Default::default();
    for it in items {
        by_reading.entry(it.reading.as_str()).or_default().push(it);
    }
    let mut out = Vec::new();
    for group in by_reading.values() {
        if out.len() >= n {
            break;
        }
        let Some(a) = group.first() else { continue };
        if let Some(b) = group
            .iter()
            .find(|b| b.surface != a.surface && b.context != a.context)
        {
            out.push(Pair((*a).clone(), (*b).clone()));
        }
    }
    out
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

fn cap_label(cap: usize) -> String {
    if cap == usize::MAX {
        "なし".to_owned()
    } else {
        cap.to_string()
    }
}

/// 案ごとの結果（`(案の名前, 上限ごとの結果)`）を 3 つの表にする
pub fn render(
    by_order: &[(String, Vec<CapResult>)],
    cfg: &RetentionConfig,
    n_targets: usize,
    n_pairs: usize,
    label: &str,
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# 学習の保持の曲線（{label}）\n");
    let _ = writeln!(
        out,
        "単独のターゲット {n_targets} 個、文脈つきの組 {n_pairs} 組、1 日 {} 回の確定、{} 回ごとに保存、上限を超えたら {}% まで刈る。\n",
        cfg.commits_per_day, cfg.save_every, cfg.floor_percent
    );
    let mut head = String::from("| 案 | 上限（行） |");
    let mut sep = String::from("|---|---|");
    for k in &cfg.ks {
        let _ = write!(head, " K={k} |");
        sep.push_str("---|");
    }
    head.push_str(" 刈り込みの回数 |");
    sep.push_str("---|");
    let _ = writeln!(
        out,
        "## 単独のターゲット（1 位のまま残った数 / {n_targets}）\n\n{head}\n{sep}"
    );
    for (name, results) in by_order {
        for r in results {
            let mut row = format!("| {name} | {} |", cap_label(r.cap));
            for k in &cfg.ks {
                match r.points.iter().find(|p| p.k == *k) {
                    Some(p) => {
                        let _ = write!(row, " {} |", p.single);
                    }
                    None => row.push_str(" - |"),
                }
            }
            let _ = writeln!(row, " {} |", r.prune_events);
            out.push_str(&row);
        }
    }
    let _ = writeln!(
        out,
        "\n## 文脈つきの組（両方の文脈で 1 位が残った組数 / 片方だけ。全 {n_pairs} 組）\n\n{head}\n{sep}"
    );
    for (name, results) in by_order {
        for r in results {
            let mut row = format!("| {name} | {} |", cap_label(r.cap));
            for k in &cfg.ks {
                match r.points.iter().find(|p| p.k == *k) {
                    Some(p) => {
                        let _ = write!(row, " {} / {} |", p.pair_both(), p.pair_one());
                    }
                    None => row.push_str(" - |"),
                }
            }
            let _ = writeln!(row, " {} |", r.prune_events);
            out.push_str(&row);
        }
    }
    out
}

/// 先頭の案（現行）で両方 1 位だった組が、ほかの案で崩れたものを列挙する（上限ごと、K ごとに最大 `limit` 件）
pub fn render_pair_regressions(
    by_order: &[(String, Vec<CapResult>)],
    pairs: &[Pair],
    limit: usize,
) -> String {
    let mut out = String::from("\n## 現行で両方 1 位なのに、案で崩れた組\n\n");
    let Some((_, base)) = by_order.first() else {
        return out;
    };
    for (name, results) in &by_order[1..] {
        for (b, r) in base.iter().zip(results) {
            for (pb, pr) in b.points.iter().zip(&r.points) {
                let lost: Vec<usize> = (0..pairs.len())
                    .filter(|&i| pb.pair_states[i] == 2 && pr.pair_states[i] < 2)
                    .collect();
                if lost.is_empty() {
                    continue;
                }
                let _ = writeln!(
                    out,
                    "- {name}・上限 {}・K={}: {} 組（現行で崩れた組は {}）",
                    cap_label(r.cap),
                    pr.k,
                    lost.len(),
                    pb.pair_states.iter().filter(|&&n| n < 2).count()
                );
                for &i in lost.iter().take(limit) {
                    let p = &pairs[i];
                    let _ = writeln!(
                        out,
                        "  - {}: 「{}」→{}、「{}」→{}（{}側が 1 位でなくなった）",
                        p.0.reading,
                        p.0.context,
                        p.0.surface,
                        p.1.context,
                        p.1.surface,
                        if pr.pair_states[i] == 1 { "片" } else { "両" }
                    );
                }
            }
        }
    }
    out
}
