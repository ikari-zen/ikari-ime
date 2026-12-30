//! 強制アラインメント（開発用の口。feature `dev-knobs` のときだけ。ADR 0067 §6）。
//!
//! 辞書の識別学習のため、「読み」と「正解の表記」から、正解の表記に一致するラティスの経路のうち
//! 最良のものを、動的計画法で返す（A* の打ち切りに依存しない）。あわせてラティスの 1 位（Viterbi）の
//! 経路の内訳も返す。変換の結果は変えない（ラティスと辺のコストは `convert_until` と同じものを使う）。

use std::collections::HashMap;

use ikari_dict_format::reading::normalize_key;

use super::conversion::excludes_uninput_small_kana;
use super::{Converter, sanitize_context};
use crate::candidate::CandidateOrigin;
use crate::context::Context;
use crate::dict::WordKey;
use crate::lattice::{self, Lattice, Node};
use crate::nbest::NBest;

/// DP の状態数の上限。ふつうは超えない
const MAX_STATES: usize = 5_000_000;
/// top1 を探す A* の展開数の上限（候補にできない経路を飛ばす分を含む）
const TOP1_MAX_POPS: usize = 1_000_000;
/// `top1_missing` の理由
pub const TOP1_MISSING_POPS_LIMIT: &str = "pops_limit";
pub const TOP1_MISSING_NO_CANDIDATE_PATH: &str = "no_candidate_path";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlignStatus {
    /// 正解の表記に一致する経路が見つかった。経路は辞書の語だけでできている
    Found,
    /// 正解の表記に一致する経路が見つかったが、未知語（辞書にない 1 文字のノード）を 1 つ以上含む。
    /// 読みと同じひらがなの正解は、全部が未知語の経路なのでここになる。
    /// 未知語のコストは辞書の cost ではない（`WordReport::unknown`）ので、学習には使わない方がよい
    FoundWithUnknown,
    /// ラティスに正解の表記に一致する経路がない（空の読み・空の正解を含む）
    NoLatticePath,
    /// 状態数の上限を超えた
    Budget,
}

/// 選ばれた BOS（連接と追加コストの合計が最小のもの）。
/// `connection` は先頭の語の `WordReport::connection_in` と同じ値（BOS からの連接コスト）。
/// `PathReport::total` には 1 回しか入らない（`connection_in` の側で数える）。
/// JSON には `connection` を出さない（`words[0].connection_in` が BOS からの連接）
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BosReport {
    pub right_id: u16,
    pub extra: i32,
    pub connection: i32,
}

/// 辺の規則の加減点（0 でないものだけ）。`rule` と ADR の呼び名:
/// adverb_noun = 副詞 → 名詞（ADR 0008）、noun_suru = 規則 S（ADR 0016 §2）、noun_suffix = 規則 B25（ADR 0008 §13）、
/// numeral_cover = 規則 N（ADR 0019）、volitional = 規則 V（ADR 0016 §10）、numeral_counter = 数詞 → 助数詞（#219。ADR 0019 §15）。
/// 未知語を含む gold は、未知語の部分を定数として扱えば、同じ経路の辞書の語は学習に使える（文ごと捨てる選択もある）
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EdgeRuleReport {
    pub rule: &'static str,
    pub value: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WordReport {
    /// 辞書番号（`WordId.dict`）。未知語は None。
    /// 書き戻せるのはシステム辞書（出どころ "system"）だけ。system 以外の語は学習しない
    pub dict: Option<u8>,
    /// その辞書の中の語の番号（`WordId.index`）。未知語は None。`dict` と組で語を決める
    pub index: Option<u32>,
    /// 未知語（辞書にない 1 文字のノード）か。`index` が None と同じ意味。
    /// 未知語の `cost` は `unknown.cost_per_char` であって、辞書の cost ではない
    pub unknown: bool,
    pub reading: String,
    pub surface: String,
    pub left_id: u16,
    pub right_id: u16,
    pub pos_id: u16,
    /// 辞書の値。未知語は cost = unknown.cost_per_char（辞書の値ではない）、penalty と compound_bonus は 0
    pub cost: i32,
    pub penalty: i32,
    pub compound_bonus: i32,
    /// ラティスのノードの cost（i16 に飽和した後）
    /// i16 に飽和した後の値。`saturated` が真の語は、cost や penalty を動かしても node_cost が動かない
    /// （勾配が 0。書き戻す値は i16 に切る）
    pub node_cost: i32,
    /// cost + penalty - compound_bonus が i16 に収まらず、node_cost と合わない
    pub saturated: bool,
    /// 直前（先頭は BOS）からの連接コスト。先頭は `BosReport::connection` と同じ値
    pub connection_in: i32,
    /// 直前からの辺の規則の加減点（先頭は空）
    pub edge_extra: Vec<EdgeRuleReport>,
}

impl WordReport {
    /// 書き戻しのキー（`resolve_key` に渡す）。未知語は None（辞書の行ではない）
    pub fn key(&self) -> Option<WordKey> {
        (!self.unknown).then(|| WordKey {
            reading: self.reading.clone(),
            surface: self.surface.clone(),
            left_id: self.left_id,
            right_id: self.right_id,
            pos_id: self.pos_id,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathReport {
    /// 語の表記をつなげたもの
    pub surface: String,
    /// 各語の node_cost + connection_in + edge_extra の合計 + bos.extra + eos_connection
    /// （`NBest` の `Path.cost` と一致する）
    pub total: i32,
    pub bos: BosReport,
    pub words: Vec<WordReport>,
    pub eos_connection: i32,
    /// `words` のうち未知語の数
    pub unknown_words: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlignReport {
    pub status: AlignStatus,
    /// `normalize_key` 後の読み
    pub key: String,
    /// ラティスの 1 位（候補にできる経路の最小。Ranker・LM・Rewriter の前。画面の 1 位ではない）。
    /// 候補にできる経路は `path_to_candidate` と同じ条件（辞書から引ける、読みにない小書き母音かなを足さない）を通るもの
    pub top1: Option<PathReport>,
    /// `top1` が None の理由（`TOP1_MISSING_*`）。空の読みでは None
    pub top1_missing: Option<String>,
    /// `Found` / `FoundWithUnknown` のときだけ。1 位と表記が同じなら 1 位の経路をそのまま使う（差は 0）
    pub gold: Option<PathReport>,
    /// `gold.total - top1.total`。常に 0 以上。0 で表記が違うときは同点（実際の順は A* の順で、どちらが先かは決めない）。
    /// `top1_missing` のとき（top1 が None）は None
    pub diff: Option<i32>,
    /// `NoLatticePath` のとき、正解が通常の変換（LM なし）の候補に Dictionary 以外の origin で出るなら、その名前
    pub non_lattice_origin: Option<String>,
    /// 表記が `gold` と違う経路のうち、ラティスで最良のもの（候補にできる経路だけ）。`gold` を探した（空でない）ときだけ。
    /// 1 位の表記が `gold` と同じとき、比べる相手になる。`gold` が `NoLatticePath` のときも、`gold` 以外の最良として入る。
    /// 表記が同じで分割だけ違う経路は、どれも「`gold` と同じ表記」なので対抗にならない。
    /// 同点は DP の処理順（ノード id の小さい方）で決める。`gold` と違う表記の経路がなければ None。
    ///
    /// 将来の拡張（N 本）: DP ではなく A*（`NBest`）で、表記の重複なしに取る。
    /// 展開数（pops）の上限は呼ぶ側が決める。N 本に届かないまま上限に来たときは budget として扱う。
    ///
    /// 同点のとき、`competitor.surface` が `top1.surface` と一致するとは限らない（top1 は A* の順、competitor は DP の処理順）。
    /// 一致が保証されるのは、gold がラティスの最良と違うときの total だけ。
    pub competitor: Option<PathReport>,
    /// `competitor` が None の理由のうち、対抗の DP が状態数の上限を超えたとき `"budget"`（`top1_missing` と同じ形。
    /// status・gold・diff には触らない）。gold の DP が先に上限を超えた（status が Budget）ときは、対抗の DP は走らせず None
    pub competitor_missing: Option<String>,
}

/// `competitor_missing` の理由
pub const COMPETITOR_MISSING_BUDGET: &str = "budget";

/// 対抗の DP で、表記が正解の接頭辞から外れた状態の印
const DIVERGED: usize = usize::MAX;

/// DP の 1 状態。ノードを通って、正解の表記の `gend` 文字目まで進んだ最小コスト
struct State {
    gend: usize,
    /// このノードの単語コストまで含む
    cost: i32,
    /// 前の（ノード id、そのノードの状態の添字）。先頭は None
    prev: Option<(u32, usize)>,
}

impl Converter {
    /// 強制アラインメント。`gold`（正解の表記）に一致するラティスの経路のうち最良のものと、ラティスの 1 位を返す。
    /// `gold` は正規化せず、文字列のまま比べる。右文脈はラティスに入らないので受け取らない。
    pub fn align(&self, reading: &str, ctx: &Context, gold: &str) -> AlignReport {
        self.align_with_limit(reading, ctx, gold, MAX_STATES, TOP1_MAX_POPS)
    }

    /// `align` の上限つき（テストで `Budget` と `top1_missing` を出すため）。
    /// `max_states` は DP の状態数、`top1_pops` は top1 を探す A* の展開数の上限
    pub(super) fn align_with_limit(
        &self,
        reading: &str,
        ctx: &Context,
        gold: &str,
        max_states: usize,
        top1_pops: usize,
    ) -> AlignReport {
        let key = normalize_key(reading);
        let mut report = AlignReport {
            status: AlignStatus::NoLatticePath,
            key: key.clone(),
            top1: None,
            top1_missing: None,
            gold: None,
            diff: None,
            non_lattice_origin: None,
            competitor: None,
            competitor_missing: None,
        };
        if key.is_empty() {
            return report;
        }
        let sanitized = sanitize_context(ctx);
        let analysis = self.analyze(&sanitized);
        let starts = analysis.bos_options();
        let lattice = lattice::build_with_starts(
            &key,
            &*self.dict,
            &*self.grammar,
            &starts,
            &self.edge_rules,
        );

        let mut nbest = NBest::new(&lattice, &*self.grammar);
        let mut pops = top1_pops;
        loop {
            let Some(path) = nbest.next(&lattice, &*self.grammar, &mut pops) else {
                // 未知語の経路はいつも候補にできるので、`no_candidate_path` はふつう起きない（防御の分岐）
                report.top1_missing = Some(
                    if pops == 0 {
                        TOP1_MISSING_POPS_LIMIT
                    } else {
                        TOP1_MISSING_NO_CANDIDATE_PATH
                    }
                    .to_owned(),
                );
                break;
            };
            if !path
                .nodes
                .iter()
                .all(|&id| self.node_surface(&lattice, lattice.node(id)).is_some())
            {
                continue;
            }
            let top1 = self.path_report(&lattice, &path.nodes, &starts);
            debug_assert_eq!(top1.total, path.cost);
            report.top1 = Some(top1);
            break;
        }
        if gold.is_empty() {
            return report;
        }

        match self.best_gold_path(&lattice, &starts, gold, max_states) {
            Err(()) => report.status = AlignStatus::Budget,
            Ok(None) => {
                report.non_lattice_origin = self.non_lattice_origin(reading, ctx, gold);
            }
            Ok(Some((cost, nodes))) => {
                let mut gold_report = self.path_report(&lattice, &nodes, &starts);
                debug_assert_eq!(gold_report.total, cost);
                // 1 位と表記が同じなら、区切りの違う同点の経路ではなく 1 位の経路を採る（内訳のノイズを避ける）
                if let Some(t) = &report.top1
                    && t.total == gold_report.total
                    && t.surface == gold
                {
                    gold_report = t.clone();
                    // 差し替えても合計は DP の最小のまま（表記が同じなのに合計が違う状態を黙って通さない）
                    debug_assert_eq!(gold_report.total, cost);
                }
                report.status = if gold_report.unknown_words > 0 {
                    AlignStatus::FoundWithUnknown
                } else {
                    AlignStatus::Found
                };
                report.diff = report.top1.as_ref().map(|t| gold_report.total - t.total);
                report.gold = Some(gold_report);
            }
        }
        if report.status != AlignStatus::Budget {
            match self.best_competitor_path(&lattice, &starts, gold, max_states) {
                Err(()) => {
                    report.competitor_missing = Some(COMPETITOR_MISSING_BUDGET.to_owned());
                }
                Ok(None) => {}
                Ok(Some((cost, nodes))) => {
                    let competitor = self.path_report(&lattice, &nodes, &starts);
                    debug_assert_eq!(competitor.total, cost);
                    debug_assert_ne!(competitor.surface, gold);
                    report.competitor = Some(competitor);
                }
            }
        }
        report
    }

    /// 通常の変換（LM なし）の最初のプールに、`gold` が辞書以外の出どころで出るなら、その名前
    fn non_lattice_origin(&self, reading: &str, ctx: &Context, gold: &str) -> Option<String> {
        let conv = self.convert_until(reading, ctx, None);
        conv.generated()
            .iter()
            .filter(|c| c.surface == gold)
            .find_map(|c| match c.origin {
                CandidateOrigin::Dictionary => None,
                CandidateOrigin::Hiragana => Some("Hiragana".to_owned()),
                CandidateOrigin::Katakana => Some("Katakana".to_owned()),
                CandidateOrigin::Rewriter { name, .. } => Some(format!("Rewriter:{name}")),
                CandidateOrigin::Literal => Some("Literal".to_owned()),
            })
    }

    /// ノードの表記。候補にできないノード（辞書から引けない、読みにない小書き母音かなを足す）は None
    /// （`path_to_candidate` と同じ条件）。未知語は読みの切り片
    fn node_surface<'a>(&'a self, lattice: &'a Lattice, node: &Node) -> Option<&'a str> {
        let reading = lattice.slice(node);
        let surface = match node.word {
            Some(word) => self.dict.entry(word)?.surface,
            None => reading,
        };
        (!excludes_uninput_small_kana(node.word, surface, reading)).then_some(surface)
    }

    /// 先頭のノード（左ID `left`）への BOS の選び方。連接 + 追加コストが最小のもの（同点は先の方）
    fn best_bos(&self, starts: &[(u16, i32)], left: u16) -> BosReport {
        let default = [(self.grammar.bos_eos_id(), 0)];
        let starts = if starts.is_empty() {
            &default[..]
        } else {
            starts
        };
        let mut best: Option<(i32, BosReport)> = None;
        for &(right_id, extra) in starts {
            let connection = i32::from(self.grammar.connection_cost(right_id, left));
            let sum = extra.saturating_add(connection);
            if best.as_ref().is_none_or(|(b, _)| sum < *b) {
                best = Some((
                    sum,
                    BosReport {
                        right_id,
                        extra,
                        connection,
                    },
                ));
            }
        }
        best.map(|(_, b)| b).unwrap_or(BosReport {
            right_id: self.grammar.bos_eos_id(),
            extra: 0,
            connection: 0,
        })
    }

    /// `gold` の表記に一致する経路のうち、コストが最小のもの（同点はノード id の小さい方）。
    /// ただし `align` は、1 位と表記が同じときこの結果を 1 位の経路（A* の順）に差し替える（合計は同じ）。
    /// `Err(())` は状態数の上限超え、`Ok(None)` は経路なし
    #[allow(clippy::result_unit_err)]
    fn best_gold_path(
        &self,
        lattice: &Lattice,
        starts: &[(u16, i32)],
        gold: &str,
        max_states: usize,
    ) -> Result<Option<(i32, Vec<u32>)>, ()> {
        // 文字位置 -> バイト位置（長さは文字数 + 1）
        let gold_bytes: Vec<usize> = gold
            .char_indices()
            .map(|(i, _)| i)
            .chain(std::iter::once(gold.len()))
            .collect();
        let gold_len = gold_bytes.len() - 1;
        let n = lattice.len_chars() as u32;
        let bos_eos = self.grammar.bos_eos_id();

        let mut states: HashMap<u32, Vec<State>> = HashMap::new();
        let mut total_states = 0usize;
        // 終了位置の昇順。前のノードは必ず小さい終了位置にあるので、前向きに確定できる
        for pos in 1..=n {
            for &id in lattice.ending_at(pos) {
                let node = lattice.node(id);
                let Some(surface) = self.node_surface(lattice, node) else {
                    continue;
                };
                let surface_chars = surface.chars().count();
                let node_cost = i32::from(node.cost);
                let matches_at = |g: usize| gold[gold_bytes[g]..].starts_with(surface);
                let mut mine: Vec<State> = Vec::new();
                let mut offer = |gend: usize, cost: i32, prev: Option<(u32, usize)>| match mine
                    .iter_mut()
                    .find(|s| s.gend == gend)
                {
                    Some(s) if cost < s.cost => {
                        s.cost = cost;
                        s.prev = prev;
                    }
                    Some(_) => {}
                    None => {
                        mine.push(State { gend, cost, prev });
                        total_states += 1;
                    }
                };
                if node.start == 0 {
                    if matches_at(0) {
                        let bos = self.best_bos(starts, node.left_id);
                        let cost = bos.extra.saturating_add(bos.connection) + node_cost;
                        offer(surface_chars, cost, None);
                    }
                } else {
                    for &p in lattice.ending_at(node.start) {
                        let Some(prev_states) = states.get(&p) else {
                            continue;
                        };
                        let prev = lattice.node(p);
                        let edge =
                            i32::from(self.grammar.connection_cost(prev.right_id, node.left_id))
                                + lattice.edge_extra(prev, node);
                        for (si, st) in prev_states.iter().enumerate() {
                            if st.gend + surface_chars > gold_len || !matches_at(st.gend) {
                                continue;
                            }
                            offer(
                                st.gend + surface_chars,
                                st.cost + edge + node_cost,
                                Some((p, si)),
                            );
                        }
                    }
                }
                if total_states > max_states {
                    return Err(());
                }
                if !mine.is_empty() {
                    states.insert(id, mine);
                }
            }
        }

        let mut best: Option<(i32, u32, usize)> = None;
        for &id in lattice.ending_at(n) {
            let Some(list) = states.get(&id) else {
                continue;
            };
            let right = lattice.node(id).right_id;
            let eos = i32::from(self.grammar.connection_cost(right, bos_eos));
            for (si, st) in list.iter().enumerate() {
                if st.gend != gold_len {
                    continue;
                }
                let total = st.cost + eos;
                if best.is_none_or(|(b, _, _)| total < b) {
                    best = Some((total, id, si));
                }
            }
        }
        let Some((total, last, last_si)) = best else {
            return Ok(None);
        };
        let mut nodes = Vec::new();
        let mut cur = Some((last, last_si));
        while let Some((id, si)) = cur {
            nodes.push(id);
            cur = states[&id][si].prev;
        }
        nodes.reverse();
        Ok(Some((total, nodes)))
    }

    /// 表記が `gold` と違う経路のうち、コストが最小のもの（同点はノード id の小さい方）。
    /// DP の状態は（ノード、ここまでの表記が `gold` の接頭辞として何文字目まで一致しているか）に、
    /// 「一致から外れた」状態（`DIVERGED`）を足したもの。一致から外れたら、あとは `gold` と同じ表記にならない。
    /// 終端では `DIVERGED` と、`gold` の途中までで終わった状態（`gend != gold_len`）を対象にする。
    /// `Err(())` は状態数の上限超え、`Ok(None)` は経路なし
    #[allow(clippy::result_unit_err)]
    fn best_competitor_path(
        &self,
        lattice: &Lattice,
        starts: &[(u16, i32)],
        gold: &str,
        max_states: usize,
    ) -> Result<Option<(i32, Vec<u32>)>, ()> {
        let gold_bytes: Vec<usize> = gold
            .char_indices()
            .map(|(i, _)| i)
            .chain(std::iter::once(gold.len()))
            .collect();
        let gold_len = gold_bytes.len() - 1;
        let n = lattice.len_chars() as u32;
        let bos_eos = self.grammar.bos_eos_id();

        // 一致を続けているときの次の状態（`surface` を足して gold の先頭 gend 文字からの続きが一致するか）
        let next_gend = |gend: usize, surface: &str, chars: usize| {
            if gend != DIVERGED && gold[gold_bytes[gend]..].starts_with(surface) {
                gend + chars
            } else {
                DIVERGED
            }
        };

        let mut states: HashMap<u32, Vec<State>> = HashMap::new();
        let mut total_states = 0usize;
        for pos in 1..=n {
            for &id in lattice.ending_at(pos) {
                let node = lattice.node(id);
                let Some(surface) = self.node_surface(lattice, node) else {
                    continue;
                };
                let surface_chars = surface.chars().count();
                let node_cost = i32::from(node.cost);
                let mut mine: Vec<State> = Vec::new();
                let mut offer = |gend: usize, cost: i32, prev: Option<(u32, usize)>| match mine
                    .iter_mut()
                    .find(|s| s.gend == gend)
                {
                    Some(s) if cost < s.cost => {
                        s.cost = cost;
                        s.prev = prev;
                    }
                    Some(_) => {}
                    None => {
                        mine.push(State { gend, cost, prev });
                        total_states += 1;
                    }
                };
                if node.start == 0 {
                    let bos = self.best_bos(starts, node.left_id);
                    let cost = bos.extra.saturating_add(bos.connection) + node_cost;
                    offer(next_gend(0, surface, surface_chars), cost, None);
                } else {
                    for &p in lattice.ending_at(node.start) {
                        let Some(prev_states) = states.get(&p) else {
                            continue;
                        };
                        let prev = lattice.node(p);
                        let edge =
                            i32::from(self.grammar.connection_cost(prev.right_id, node.left_id))
                                + lattice.edge_extra(prev, node);
                        for (si, st) in prev_states.iter().enumerate() {
                            offer(
                                next_gend(st.gend, surface, surface_chars),
                                st.cost + edge + node_cost,
                                Some((p, si)),
                            );
                        }
                    }
                }
                if total_states > max_states {
                    return Err(());
                }
                if !mine.is_empty() {
                    states.insert(id, mine);
                }
            }
        }

        let mut best: Option<(i32, u32, usize)> = None;
        for &id in lattice.ending_at(n) {
            let Some(list) = states.get(&id) else {
                continue;
            };
            let right = lattice.node(id).right_id;
            let eos = i32::from(self.grammar.connection_cost(right, bos_eos));
            for (si, st) in list.iter().enumerate() {
                if st.gend == gold_len {
                    continue;
                }
                let total = st.cost + eos;
                if best.is_none_or(|(b, _, _)| total < b) {
                    best = Some((total, id, si));
                }
            }
        }
        let Some((total, last, last_si)) = best else {
            return Ok(None);
        };
        let mut nodes = Vec::new();
        let mut cur = Some((last, last_si));
        while let Some((id, si)) = cur {
            nodes.push(id);
            cur = states[&id][si].prev;
        }
        nodes.reverse();
        Ok(Some((total, nodes)))
    }

    /// 経路（ノード id の列。読みの先頭から順）の内訳を組み立てる。`top1` と `gold` で共通
    fn path_report(&self, lattice: &Lattice, nodes: &[u32], starts: &[(u16, i32)]) -> PathReport {
        let bos_eos = self.grammar.bos_eos_id();
        let first_left = nodes
            .first()
            .map_or(bos_eos, |&id| lattice.node(id).left_id);
        let bos = self.best_bos(starts, first_left);
        let mut words = Vec::with_capacity(nodes.len());
        let mut prev: Option<&Node> = None;
        let mut total = bos.extra;
        for &id in nodes {
            let node = lattice.node(id);
            let (connection_in, edge_extra) = match prev {
                None => (bos.connection, Vec::new()),
                Some(p) => (
                    i32::from(self.grammar.connection_cost(p.right_id, node.left_id)),
                    lattice
                        .edge_extra_parts(p, node)
                        .into_iter()
                        .filter(|&(_, value)| value != 0)
                        .map(|(rule, value)| EdgeRuleReport { rule, value })
                        .collect(),
                ),
            };
            let word = self.word_report(lattice, node, connection_in, edge_extra);
            total += word.node_cost
                + word.connection_in
                + word.edge_extra.iter().map(|e| e.value).sum::<i32>();
            words.push(word);
            prev = Some(node);
        }
        let eos_connection = prev.map_or(0, |p| {
            i32::from(self.grammar.connection_cost(p.right_id, bos_eos))
        });
        total += eos_connection;
        let unknown_words = words.iter().filter(|w| w.unknown).count();
        PathReport {
            surface: words.iter().map(|w| w.surface.as_str()).collect(),
            total,
            bos,
            words,
            eos_connection,
            unknown_words,
        }
    }

    fn word_report(
        &self,
        lattice: &Lattice,
        node: &Node,
        connection_in: i32,
        edge_extra: Vec<EdgeRuleReport>,
    ) -> WordReport {
        let reading = lattice.slice(node).to_owned();
        let node_cost = i32::from(node.cost);
        let entry = node.word.and_then(|w| self.dict.entry(w));
        let (surface, cost, penalty, compound_bonus) = match &entry {
            Some(e) => (
                e.surface.to_owned(),
                i32::from(e.cost),
                i32::from(e.penalty),
                lattice.compound_bonus_of(node, e.surface),
            ),
            None if node.word.is_none() => (reading.clone(), node_cost, 0, 0),
            // 辞書から引けない語（ラティスの語は引けるはずなので、ふつうは来ない）
            None => (String::new(), node_cost, 0, 0),
        };
        WordReport {
            dict: node.word.map(|w| w.dict),
            index: node.word.map(|w| w.index),
            unknown: node.word.is_none(),
            reading,
            surface,
            left_id: node.left_id,
            right_id: node.right_id,
            pos_id: node.pos_id,
            cost,
            penalty,
            compound_bonus,
            node_cost,
            saturated: cost + penalty - compound_bonus != node_cost,
            connection_in,
            edge_extra,
        }
    }
}
