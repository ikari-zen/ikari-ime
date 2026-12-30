//! `Converter::align`（強制アラインメント）のテスト。全探索と A* の結果と照らす。

use std::collections::BTreeMap;
use std::sync::Arc;

use super::*;
use crate::analysis::{AnalyzedContext, ContextAnalyzer};
use crate::context::Commit;
use crate::dict::{DenseGrammar, Grammar};
use crate::lattice::testutil::*;
use crate::lattice::{Lattice, build_with_starts};
use crate::nbest::NBest;

const SUFFIX_POS: &str = "接尾辞,名詞的,一般,*,*,*";
const POS_ID_VERB: u16 = 1;

/// 左文脈に関係なく、決まった BOS の候補を返す解析器
struct FixedBos(Vec<(u16, i32)>);

impl ContextAnalyzer for FixedBos {
    fn analyze(&self, _: &str, _: &[Commit]) -> Arc<AnalyzedContext> {
        Arc::new(AnalyzedContext {
            bos_right_id: 0,
            bos_alternatives: self.0.clone(),
            ..AnalyzedContext::default()
        })
    }
}

fn fixture_grammar() -> (DenseGrammar, u16, u16) {
    let mut g = grammar();
    let adverb = g.add_pos(ADVERB_POS);
    let suffix = g.add_pos(SUFFIX_POS);
    // 連接コストに差をつける（0 ばかりだと内訳の検査にならない）
    g.set(ID_NOUN, ID_NOUN, 300);
    g.set(ID_NOUN, ID_VERB_SURU, 120);
    g.set(ID_VERB_SURU, 0, 40);
    g.set(ID_NOUN, 0, 70);
    (g, adverb, suffix)
}

fn fixture(analyzer: Option<Arc<dyn ContextAnalyzer>>) -> Converter {
    let (g, adverb, suffix) = fixture_grammar();
    let mut d = TestDict::new(g.grammar_id());
    d.add("そう", "そう", ID_NOUN, ID_NOUN, 1000, adverb);
    d.add("じき", "時期", ID_NOUN, ID_NOUN, 1000, POS_ID_NOUN);
    d.add("じき", "次期", ID_NOUN, ID_NOUN, 1000, POS_ID_NOUN);
    d.add("じき", "時機", ID_NOUN, ID_NOUN, 1500, POS_ID_NOUN);
    d.add("そうじき", "掃除機", ID_NOUN, ID_NOUN, 3000, POS_ID_NOUN);
    d.add("へんかん", "変換", ID_NOUN, ID_NOUN, 1000, POS_ID_NOUN);
    d.add("へん", "変", ID_NOUN, ID_NOUN, 2000, POS_ID_NOUN);
    d.add("かん", "缶", ID_NOUN, ID_NOUN, 2200, POS_ID_NOUN);
    d.add("する", "する", ID_VERB_SURU, ID_VERB_SURU, 500, POS_ID_VERB);
    d.add("てい", "低", ID_NOUN, ID_NOUN, 2000, POS_ID_NOUN);
    d.add("すう", "数", ID_NOUN, ID_NOUN, 2000, suffix);
    d.add("ていすう", "定数", ID_NOUN, ID_NOUN, 3000, POS_ID_NOUN);
    let mut b = Converter::builder(Arc::new(d), Arc::new(g));
    if let Some(a) = analyzer {
        b = b.analyzer(a);
    }
    b.build().unwrap()
}

const READINGS: [&str; 5] = ["そうじき", "へんかんする", "ていすう", "かんじき", "そう"];

fn lattice_of(conv: &Converter, reading: &str, ctx: &Context) -> (Lattice, Vec<(u16, i32)>) {
    let key = normalize_key(reading);
    let analysis = conv.analyze(&sanitize_context(ctx));
    let starts = analysis.bos_options();
    let lat = build_with_starts(&key, &*conv.dict, &*conv.grammar, &starts, &conv.edge_rules);
    (lat, starts)
}

fn surface_of(conv: &Converter, lat: &Lattice, nodes: &[u32]) -> String {
    nodes
        .iter()
        .map(|&id| {
            let n = lat.node(id);
            n.word
                .map_or(lat.slice(n), |w| conv.dict.entry(w).unwrap().surface)
        })
        .collect()
}

/// 全経路を深さ優先で列挙し、表記ごとの最小コストを求める（DP とは別の実装）
fn brute_force(conv: &Converter, lat: &Lattice, starts: &[(u16, i32)]) -> BTreeMap<String, i32> {
    #[allow(clippy::too_many_arguments)]
    fn rec(
        conv: &Converter,
        lat: &Lattice,
        starts: &[(u16, i32)],
        pos: u32,
        prev: Option<u32>,
        cost: i32,
        acc: &mut Vec<u32>,
        out: &mut BTreeMap<String, i32>,
    ) {
        let g = &*conv.grammar;
        if pos as usize == lat.len_chars() {
            let last = lat.node(prev.unwrap());
            let total = cost + i32::from(g.connection_cost(last.right_id, g.bos_eos_id()));
            let s = surface_of(conv, lat, acc);
            let e = out.entry(s).or_insert(i32::MAX);
            *e = (*e).min(total);
            return;
        }
        for id in 0..lat.node_count() as u32 {
            let n = lat.node(id);
            if n.start != pos {
                continue;
            }
            let edge = match prev {
                None => starts
                    .iter()
                    .map(|&(r, x)| x + i32::from(g.connection_cost(r, n.left_id)))
                    .min()
                    .unwrap(),
                Some(p) => {
                    let p = lat.node(p);
                    i32::from(g.connection_cost(p.right_id, n.left_id)) + lat.edge_extra(p, n)
                }
            };
            acc.push(id);
            rec(
                conv,
                lat,
                starts,
                n.end,
                Some(id),
                cost + edge + i32::from(n.cost),
                acc,
                out,
            );
            acc.pop();
        }
    }
    let mut out = BTreeMap::new();
    rec(conv, lat, starts, 0, None, 0, &mut Vec::new(), &mut out);
    out
}

/// 報告の total が各部分の合計と一致する
fn assert_sum(p: &PathReport) {
    let parts: i32 = p.bos.extra
        + p.words
            .iter()
            .map(|w| {
                w.node_cost + w.connection_in + w.edge_extra.iter().map(|e| e.value).sum::<i32>()
            })
            .sum::<i32>()
        + p.eos_connection;
    assert_eq!(p.total, parts);
    assert_eq!(p.bos.connection, p.words[0].connection_in);
    assert!(p.words[0].edge_extra.is_empty());
}

fn all_converters() -> Vec<(Converter, Context)> {
    let multi: Arc<dyn ContextAnalyzer> =
        Arc::new(FixedBos(vec![(ID_NOUN, 100), (ID_PARTICLE, 0)]));
    vec![
        (fixture(None), Context::new()),
        (fixture(Some(multi)), Context::new().with_left_text("あ")),
    ]
}

#[test]
fn dp_matches_exhaustive_search_for_every_surface() {
    for (conv, ctx) in all_converters() {
        for reading in READINGS {
            let (lat, starts) = lattice_of(&conv, reading, &ctx);
            let all = brute_force(&conv, &lat, &starts);
            assert!(!all.is_empty(), "{reading}");
            for (surface, best) in &all {
                let r = conv.align(reading, &ctx, surface);
                assert!(
                    matches!(r.status, AlignStatus::Found | AlignStatus::FoundWithUnknown),
                    "{reading} {surface}"
                );
                let gold = r.gold.as_ref().unwrap();
                assert_eq!(
                    r.status == AlignStatus::FoundWithUnknown,
                    gold.unknown_words > 0
                );
                assert_eq!(gold.total, *best, "{reading} {surface}");
                assert_sum(gold);
                let joined: String = gold.words.iter().map(|w| w.surface.as_str()).collect();
                assert_eq!(&joined, surface);
                let read: String = gold.words.iter().map(|w| w.reading.as_str()).collect();
                assert_eq!(read, normalize_key(reading));
            }
        }
    }
}

#[test]
fn dp_matches_first_astar_path_with_the_same_surface() {
    for (conv, ctx) in all_converters() {
        for reading in READINGS {
            let (lat, _) = lattice_of(&conv, reading, &ctx);
            let mut nb = NBest::new(&lat, &*conv.grammar);
            let mut pops = usize::MAX;
            let mut first: BTreeMap<String, i32> = BTreeMap::new();
            while let Some(p) = nb.next(&lat, &*conv.grammar, &mut pops) {
                first
                    .entry(surface_of(&conv, &lat, &p.nodes))
                    .or_insert(p.cost);
            }
            for (surface, cost) in &first {
                let r = conv.align(reading, &ctx, surface);
                assert_eq!(r.gold.unwrap().total, *cost, "{reading} {surface}");
            }
        }
    }
}

#[test]
fn top1_total_equals_the_first_nbest_path() {
    for (conv, ctx) in all_converters() {
        for reading in READINGS {
            let (lat, _) = lattice_of(&conv, reading, &ctx);
            let mut nb = NBest::new(&lat, &*conv.grammar);
            let mut pops = usize::MAX;
            let path = nb.next(&lat, &*conv.grammar, &mut pops).unwrap();
            let r = conv.align(reading, &ctx, "存在しない表記");
            let top1 = r.top1.unwrap();
            assert_eq!(top1.total, path.cost);
            assert_sum(&top1);
            let ids: Vec<Option<u32>> = top1.words.iter().map(|w| w.index).collect();
            let want: Vec<Option<u32>> = path
                .nodes
                .iter()
                .map(|&i| lat.node(i).word.map(|w| w.index))
                .collect();
            assert_eq!(ids, want);
        }
    }
}

fn rules_of(w: &WordReport) -> Vec<(&'static str, i32)> {
    w.edge_extra.iter().map(|e| (e.rule, e.value)).collect()
}

#[test]
fn edge_rules_appear_by_name_and_sum_to_the_total() {
    let conv = fixture(None);
    let ctx = Context::new();

    let r = conv.align("そうじき", &ctx, "そう時期");
    let gold = r.gold.unwrap();
    assert_sum(&gold);
    assert_eq!(rules_of(&gold.words[1]), vec![("adverb_noun", 6000)]);
    assert_eq!(r.top1.as_ref().unwrap().words[0].surface, "掃除機");
    assert_eq!(r.diff, Some(gold.total - r.top1.unwrap().total));
    assert!(r.diff.unwrap() > 0);

    let r = conv.align("へんかんする", &ctx, "変換する");
    let gold = r.gold.unwrap();
    assert_sum(&gold);
    assert_eq!(rules_of(&gold.words[1]), vec![("noun_suru", 3000)]);

    let r = conv.align("ていすう", &ctx, "低数");
    let gold = r.gold.unwrap();
    assert_sum(&gold);
    assert_eq!(rules_of(&gold.words[1]), vec![("noun_suffix", 6000)]);
    assert_eq!(r.top1.unwrap().words[0].surface, "定数");
}

#[test]
fn edge_extra_equals_the_sum_of_its_parts() {
    for (conv, ctx) in all_converters() {
        for reading in READINGS {
            let (lat, _) = lattice_of(&conv, reading, &ctx);
            for a in 0..lat.node_count() as u32 {
                for b in 0..lat.node_count() as u32 {
                    let (p, n) = (lat.node(a), lat.node(b));
                    let sum: i32 = lat.edge_extra_parts(p, n).iter().map(|&(_, v)| v).sum();
                    assert_eq!(lat.edge_extra(p, n), sum);
                }
            }
        }
    }
}

#[test]
fn word_report_shows_dictionary_values() {
    let conv = fixture(None);
    let r = conv.align("そうじき", &Context::new(), "掃除機");
    let w = &r.gold.unwrap().words[0];
    assert_eq!(
        (w.cost, w.penalty, w.compound_bonus, w.node_cost),
        (3000, 0, 0, 3000)
    );
    assert!(!w.saturated);
    assert_eq!((w.dict, w.index, w.unknown), (Some(0), Some(4), false));
    // 未知語は cost_per_char
    let r = conv.align("あ", &Context::new(), "あ");
    let w = &r.gold.unwrap().words[0];
    assert_eq!((w.dict, w.index, w.unknown), (None, None, true));
    assert_eq!(
        (w.cost, w.node_cost),
        (i32::from(UNK_COST), i32::from(UNK_COST))
    );
}

#[test]
fn no_lattice_path_reports_the_origin_outside_the_lattice() {
    let conv = fixture(None);
    let ctx = Context::new();
    let r = conv.align("ていすう", &ctx, "テイスウ");
    assert_eq!(r.status, AlignStatus::NoLatticePath);
    assert!(r.gold.is_none() && r.diff.is_none());
    assert!(r.top1.is_some());
    assert_eq!(r.non_lattice_origin.as_deref(), Some("Katakana"));

    let r = conv.align("ていすう", &ctx, "存在しない");
    assert_eq!(r.status, AlignStatus::NoLatticePath);
    assert_eq!(r.non_lattice_origin, None);

    // 読みと同じひらがなは、未知語だけの経路でラティスに入る
    let r = conv.align("ていすう", &ctx, "ていすう");
    assert_eq!(r.status, AlignStatus::FoundWithUnknown);
    assert_eq!(r.gold.as_ref().unwrap().unknown_words, 4);
    assert!(r.non_lattice_origin.is_none());
}

#[test]
fn empty_reading_or_gold_is_no_lattice_path() {
    let conv = fixture(None);
    let ctx = Context::new();
    let r = conv.align("", &ctx, "定数");
    assert_eq!(r.status, AlignStatus::NoLatticePath);
    assert!(r.top1.is_none() && r.gold.is_none());
    let r = conv.align("ていすう", &ctx, "");
    assert_eq!(r.status, AlignStatus::NoLatticePath);
    assert!(r.top1.is_some() && r.gold.is_none());
}

#[test]
fn several_bos_options_pick_the_cheapest_first_connection() {
    let multi: Arc<dyn ContextAnalyzer> =
        Arc::new(FixedBos(vec![(ID_NOUN, 100), (ID_PARTICLE, 0)]));
    let conv = fixture(Some(multi));
    let ctx = Context::new().with_left_text("あ");
    let r = conv.align("ていすう", &ctx, "定数");
    let gold = r.gold.unwrap();
    assert_sum(&gold);
    // BOS(0)->名詞 は 0、名詞->名詞 は 300 + 100、助詞->名詞 は 0。最小は先頭の候補（連接 0、追加 0）
    assert_eq!(
        gold.bos,
        BosReport {
            right_id: 0,
            extra: 0,
            connection: 0
        }
    );

    // 先頭の語に連接が高くつくとき（名詞->名詞 300 より 助詞 の方が安いように）選び直される
    let (mut g, adverb, suffix) = fixture_grammar();
    g.set(0, ID_NOUN, 900);
    g.set(ID_NOUN, ID_NOUN, 100);
    g.set(ID_PARTICLE, ID_NOUN, 600);
    let mut d = TestDict::new(g.grammar_id());
    d.add("ていすう", "定数", ID_NOUN, ID_NOUN, 3000, POS_ID_NOUN);
    let _ = (adverb, suffix);
    let multi: Arc<dyn ContextAnalyzer> = Arc::new(FixedBos(vec![(ID_NOUN, 50), (ID_PARTICLE, 0)]));
    let conv = Converter::builder(Arc::new(d), Arc::new(g))
        .analyzer(multi)
        .build()
        .unwrap();
    let r = conv.align("ていすう", &ctx, "定数");
    let gold = r.gold.unwrap();
    assert_sum(&gold);
    assert_eq!(
        gold.bos,
        BosReport {
            right_id: ID_NOUN,
            extra: 50,
            connection: 100
        }
    );
    assert_eq!(gold.total, r.top1.unwrap().total);
    assert_eq!(r.diff, Some(0));
}

fn converter_of(d: impl crate::dict::Dictionary + 'static, g: DenseGrammar) -> Converter {
    Converter::builder(Arc::new(d), Arc::new(g))
        .build()
        .unwrap()
}

#[test]
fn found_and_found_with_unknown_are_distinguished() {
    let conv = fixture(None);
    let ctx = Context::new();
    let r = conv.align("そうじき", &ctx, "掃除機");
    assert_eq!(r.status, AlignStatus::Found);
    assert_eq!(r.gold.unwrap().unknown_words, 0);
    // 辞書の語と未知語の混ざり（てい は辞書、す・う は未知語）
    let r = conv.align("ていすう", &ctx, "低すう");
    assert_eq!(r.status, AlignStatus::FoundWithUnknown);
    let gold = r.gold.unwrap();
    assert_eq!(gold.unknown_words, 2);
    assert!(!gold.words[0].unknown && gold.words[1].unknown);
    // 1 位と同じ表記なら 1 位の経路をそのまま使う
    let r = conv.align("そうじき", &ctx, "掃除機");
    assert_eq!(r.gold, r.top1);
    assert_eq!(r.diff, Some(0));
}

#[test]
fn budget_is_reported_when_the_state_limit_is_exceeded() {
    let conv = fixture(None);
    let r = conv.align_with_limit("そうじき", &Context::new(), "そう時期", 1, 1_000_000);
    assert_eq!(r.status, AlignStatus::Budget);
    assert!(r.top1.is_some() && r.gold.is_none());
}

#[test]
fn saturated_is_true_when_the_node_cost_does_not_fit_in_i16() {
    let g = grammar();
    let mut d = TestDict::new(g.grammar_id());
    let id = d.add("あ", "亜", ID_NOUN, ID_NOUN, i16::MAX - 10, POS_ID_NOUN);
    d.set_penalty(id, 100);
    let conv = converter_of(d, g);
    let r = conv.align("あ", &Context::new(), "亜");
    let w = &r.gold.unwrap().words[0];
    assert!(w.saturated);
    assert_eq!(w.node_cost, i32::from(i16::MAX));
    assert_eq!((w.cost, w.penalty), (i32::from(i16::MAX) - 10, 100));
}

#[test]
fn small_kana_additions_are_excluded_and_top1_skips_them() {
    let g = grammar();
    let mut d = TestDict::new(g.grammar_id());
    d.add("め", "目", ID_NOUN, ID_NOUN, 3000, POS_ID_NOUN);
    d.add("め", "目ぇ", ID_NOUN, ID_NOUN, 100, POS_ID_NOUN);
    let conv = converter_of(d, g);
    let r = conv.align("め", &Context::new(), "目ぇ");
    assert_eq!(r.status, AlignStatus::NoLatticePath);
    // A* の最初の経路は 目ぇ（安い）だが、候補にできないので 1 位は 目
    assert_eq!(r.top1.unwrap().words[0].surface, "目");
}

#[test]
fn kana_only_small_kana_additions_are_skipped_by_align_too() {
    // 目的: かなだけの表記（ねェ）も、候補にできない経路として 1 位・対抗にしない（#795）
    let g = grammar();
    let mut d = TestDict::new(g.grammar_id());
    d.add("ね", "ね", ID_NOUN, ID_NOUN, 3000, POS_ID_NOUN);
    d.add("ね", "ねェ", ID_NOUN, ID_NOUN, 100, POS_ID_NOUN);
    let conv = converter_of(d, g);
    let r = conv.align("ね", &Context::new(), "ねェ");
    assert_eq!(r.status, AlignStatus::NoLatticePath);
    assert_eq!(r.top1.unwrap().words[0].surface, "ね");
}

#[test]
fn dictionary_set_indices_are_told_apart_by_dict() {
    use crate::dict::DictionarySet;
    let g = grammar();
    let mut a = TestDict::new(g.grammar_id());
    a.add("あ", "亜", ID_NOUN, ID_NOUN, 1000, POS_ID_NOUN);
    let mut b = TestDict::new(g.grammar_id());
    b.add("あ", "阿", ID_NOUN, ID_NOUN, 1000, POS_ID_NOUN);
    let mut set = DictionarySet::new();
    set.push(Arc::new(a)).unwrap();
    set.push(Arc::new(b)).unwrap();
    let conv = converter_of(set, g);
    let first = conv.align("あ", &Context::new(), "亜").gold.unwrap();
    let second = conv.align("あ", &Context::new(), "阿").gold.unwrap();
    assert_eq!(
        (first.words[0].dict, first.words[0].index),
        (Some(0), Some(0))
    );
    assert_eq!(
        (second.words[0].dict, second.words[0].index),
        (Some(1), Some(0))
    );
}

#[test]
fn fullwidth_digits_become_unknown_words_and_align() {
    let conv = fixture(None);
    let key = normalize_key("１２");
    let r = conv.align("１２", &Context::new(), &key);
    assert_eq!(r.status, AlignStatus::FoundWithUnknown);
    let joined: String = r
        .gold
        .unwrap()
        .words
        .iter()
        .map(|w| w.surface.as_str())
        .collect();
    assert_eq!(joined, key);
}

#[test]
fn ties_are_decided_by_the_smaller_node_id() {
    let g = grammar();
    let mut d = TestDict::new(g.grammar_id());
    d.add("じき", "時期", ID_NOUN, ID_NOUN, 1000, POS_ID_NOUN);
    d.add("じき", "次期", ID_NOUN, ID_NOUN, 1500, POS_ID_NOUN);
    d.add("じき", "次期", ID_NOUN, ID_NOUN, 1500, POS_ID_NOUN);
    let conv = converter_of(d, g);
    for _ in 0..3 {
        // 1 位は 時期。gold（次期）は 1 位と表記が違うので、DP の同点処理（id の小さい方）が決める
        let r = conv.align("じき", &Context::new(), "次期");
        assert_eq!(r.top1.as_ref().unwrap().surface, "時期");
        assert_eq!(r.gold.unwrap().words[0].index, Some(1));
    }
}

#[test]
fn top1_missing_is_pops_limit_when_the_search_runs_out_of_pops() {
    let conv = fixture(None);
    let r = conv.align_with_limit("へんかんする", &Context::new(), "変換する", 5_000_000, 1);
    assert!(r.top1.is_none());
    assert_eq!(r.top1_missing.as_deref(), Some("pops_limit"));
    assert!(r.diff.is_none());

    // 最初に来る経路（目ぇ）が候補にできず、次を探す前に上限に届く
    let g = grammar();
    let mut d = TestDict::new(g.grammar_id());
    d.add("め", "目", ID_NOUN, ID_NOUN, 3000, POS_ID_NOUN);
    d.add("め", "目ぇ", ID_NOUN, ID_NOUN, 100, POS_ID_NOUN);
    let conv = converter_of(d, g);
    let r = conv.align_with_limit("め", &Context::new(), "目", 5_000_000, 1);
    assert_eq!(r.top1_missing.as_deref(), Some("pops_limit"));
    let r = conv.align_with_limit("め", &Context::new(), "目", 5_000_000, 100);
    assert!(r.top1_missing.is_none());
    assert_eq!(r.top1.unwrap().surface, "目");
}

/// 全経路の最小コスト（表記を問わない）と、`gold` と表記が違う経路の最小コスト
fn brute_min(all: &BTreeMap<String, i32>, exclude: Option<&str>) -> Option<i32> {
    all.iter()
        .filter(|(s, _)| Some(s.as_str()) != exclude)
        .map(|(_, &c)| c)
        .min()
}

#[test]
fn competitor_is_the_best_path_with_a_different_surface() {
    // 目的: 対抗が gold と表記が違い、内訳が total と合い、ブルートフォースの
    // 「gold 以外の最良」と一致する（gold がラティスの最良のときも、そうでないときも）
    let mut gold_was_best = 0;
    let mut gold_was_not_best = 0;
    for (conv, ctx) in all_converters() {
        for reading in READINGS {
            let (lat, starts) = lattice_of(&conv, reading, &ctx);
            let all = brute_force(&conv, &lat, &starts);
            let lattice_best = brute_min(&all, None).unwrap();
            let golds = all
                .keys()
                .map(String::as_str)
                .chain(["存在しない表記"])
                .collect::<Vec<_>>();
            for gold in golds {
                let r = conv.align(reading, &ctx, gold);
                let want = brute_min(&all, Some(gold));
                let Some(c) = &r.competitor else {
                    // gold 以外の表記の経路がない
                    assert_eq!(want, None, "{reading} {gold}");
                    continue;
                };
                assert_ne!(c.surface, gold, "{reading} {gold}");
                assert_sum(c);
                assert_eq!(Some(c.total), want, "{reading} {gold}");
                assert_eq!(all[&c.surface], c.total, "{reading} {gold}");
                if all.get(gold).is_some_and(|&g| g != lattice_best) || !all.contains_key(gold) {
                    // gold が最良でない: 対抗はラティスの最良
                    gold_was_not_best += 1;
                    assert_eq!(c.total, lattice_best, "{reading} {gold}");
                } else {
                    gold_was_best += 1;
                }
                // 既存の出力は変わらない
                assert_eq!(r.top1.as_ref().unwrap().total, lattice_best);
                if let Some(g) = &r.gold {
                    assert_eq!(g.total, all[gold]);
                }
            }
        }
    }
    assert!(gold_was_best > 0 && gold_was_not_best > 0);
}

#[test]
fn competitor_is_the_runner_up_when_top1_has_the_gold_surface() {
    // 目的: 1 位の表記が gold と同じとき、対抗が 2 位相当の別表記になる
    let conv = fixture(None);
    let r = conv.align("じき", &Context::new(), "時期");
    assert_eq!(r.top1.as_ref().unwrap().surface, "時期");
    let c = r.competitor.unwrap();
    assert_eq!(c.surface, "次期");
    // 次期 は 時期 と同点（1000 + EOS への連接 70）。同じ表記の別経路（分割違い）ではなく別表記を選ぶ
    assert_eq!(c.total, r.top1.unwrap().total);
    assert_eq!(r.gold.unwrap().surface, "時期");
}

#[test]
fn competitor_ignores_same_surface_paths_with_a_different_split() {
    // 目的: 表記が同じで分割だけ違う経路は gold と同じ表記なので対抗にならない
    let g = grammar();
    let mut d = TestDict::new(g.grammar_id());
    d.add("あい", "AB", ID_NOUN, ID_NOUN, 3000, POS_ID_NOUN);
    d.add("あ", "A", ID_NOUN, ID_NOUN, 100, POS_ID_NOUN);
    d.add("い", "B", ID_NOUN, ID_NOUN, 100, POS_ID_NOUN);
    let conv = converter_of(d, g);
    let r = conv.align("あい", &Context::new(), "AB");
    // AB は 1 語でも A + B でも書ける（どちらも gold と同じ表記）。対抗は別表記（未知語まじりなど）
    assert_eq!(r.gold.as_ref().unwrap().words.len(), 2);
    let c = r.competitor.unwrap();
    // gold は A + B（100 + 100）。対抗は 未知語 あ + B（UNK_COST + 100 + 連接）で、1 語の AB（3000）より安い別表記
    assert_eq!((c.surface.as_str(), c.total), ("あB", 5100));
    assert_eq!(r.gold.unwrap().total, 200);
}

#[test]
fn competitor_is_none_when_every_path_has_the_gold_surface() {
    // 目的: gold と異なる表記の経路がないとき None。空の gold でも None
    let g = grammar();
    let d = TestDict::new(g.grammar_id());
    let conv = converter_of(d, g);
    let r = conv.align("あ", &Context::new(), "あ");
    assert_eq!(r.status, AlignStatus::FoundWithUnknown);
    assert!(r.competitor.is_none());
    let r = conv.align("あ", &Context::new(), "");
    assert!(r.competitor.is_none());
}

#[test]
fn competitor_skips_paths_that_add_uninput_small_kana() {
    // 目的: 候補にできない経路（読みにない小書き母音かなを足す）は対抗にしない
    let g = grammar();
    let mut d = TestDict::new(g.grammar_id());
    d.add("め", "目", ID_NOUN, ID_NOUN, 3000, POS_ID_NOUN);
    d.add("め", "目ぇ", ID_NOUN, ID_NOUN, 100, POS_ID_NOUN);
    let conv = converter_of(d, g);
    let r = conv.align("め", &Context::new(), "目");
    let c = r.competitor.unwrap();
    // 目ぇ（安い）は除外され、未知語の め が対抗
    assert_eq!(c.surface, "め");
}

#[test]
fn competitor_ties_are_decided_by_the_smaller_node_id() {
    // 目的: 同点の対抗が毎回同じ（ノード id の小さい方）
    let g = grammar();
    let mut d = TestDict::new(g.grammar_id());
    d.add("じき", "時期", ID_NOUN, ID_NOUN, 1000, POS_ID_NOUN);
    d.add("じき", "次期", ID_NOUN, ID_NOUN, 1500, POS_ID_NOUN);
    d.add("じき", "時機", ID_NOUN, ID_NOUN, 1500, POS_ID_NOUN);
    let conv = converter_of(d, g);
    for _ in 0..3 {
        let r = conv.align("じき", &Context::new(), "時期");
        assert_eq!(r.competitor.unwrap().words[0].index, Some(1));
    }
}

#[test]
fn competitor_budget_is_reported_separately_from_the_gold_status() {
    // 目的: gold の DP は収まるが対抗の DP だけ上限を超える範囲があり、そのとき
    // status は Found のまま、gold・diff もそのままで、competitor は None・competitor_missing は "budget"
    let conv = fixture(None);
    let ctx = Context::new();
    let mut found = false;
    for limit in 1..500 {
        let r = conv.align_with_limit("そうじき", &ctx, "掃除機", limit, 1_000_000);
        if r.status == AlignStatus::Found && r.competitor.is_none() {
            assert_eq!(r.competitor_missing.as_deref(), Some("budget"));
            assert!(r.gold.is_some() && r.diff.is_some());
            found = true;
            break;
        }
    }
    assert!(found, "対抗だけが上限を超える limit が見つからない");
}

#[test]
fn gold_budget_skips_the_competitor_search() {
    // 目的: gold の DP が先に Budget なら、対抗の DP は走らせず competitor は None・competitor_missing も None
    let conv = fixture(None);
    let r = conv.align_with_limit("そうじき", &Context::new(), "そう時期", 1, 1_000_000);
    assert_eq!(r.status, AlignStatus::Budget);
    assert!(r.competitor.is_none() && r.competitor_missing.is_none());
}

/// 負の node_cost を持つ語がある辞書（cost + penalty が負）
fn negative_cost_converter() -> Converter {
    let (g, _, _) = fixture_grammar();
    let mut d = TestDict::new(g.grammar_id());
    let id = d.add("じき", "時期", ID_NOUN, ID_NOUN, 1000, POS_ID_NOUN);
    d.set_penalty(id, -3000);
    d.add("じき", "次期", ID_NOUN, ID_NOUN, 1000, POS_ID_NOUN);
    let id = d.add("へん", "変", ID_NOUN, ID_NOUN, 500, POS_ID_NOUN);
    d.set_penalty(id, -2500);
    let id = d.add("かん", "缶", ID_NOUN, ID_NOUN, 500, POS_ID_NOUN);
    d.set_penalty(id, -2500);
    d.add("へんかん", "変換", ID_NOUN, ID_NOUN, 1000, POS_ID_NOUN);
    converter_of(d, g)
}

#[test]
fn negative_total_nodes_agree_between_astar_and_align() {
    // 目的: cost + penalty が負のノードがあっても、A*（top1）と DP（gold・competitor）が
    // ブルートフォースと同じ合計を返す
    let conv = negative_cost_converter();
    let ctx = Context::new();
    let mut saw_negative_total = false;
    for reading in ["じき", "へんかん"] {
        let (lat, starts) = lattice_of(&conv, reading, &ctx);
        assert!(
            (0..lat.node_count() as u32)
                .any(|i| lat.node(i).word.is_some() && lat.node(i).cost < 0)
        );
        let all = brute_force(&conv, &lat, &starts);
        let best = brute_min(&all, None).unwrap();
        saw_negative_total |= best < 0;
        let mut nb = NBest::new(&lat, &*conv.grammar);
        let mut pops = usize::MAX;
        let first = nb.next(&lat, &*conv.grammar, &mut pops).unwrap();
        assert_eq!(first.cost, best, "{reading}");
        for (surface, cost) in &all {
            let r = conv.align(reading, &ctx, surface);
            assert_eq!(r.top1.as_ref().unwrap().total, best, "{reading}");
            assert_eq!(r.gold.as_ref().unwrap().total, *cost, "{reading} {surface}");
            assert_sum(r.gold.as_ref().unwrap());
            if let Some(c) = &r.competitor {
                assert_eq!(Some(c.total), brute_min(&all, Some(surface)));
                assert_sum(c);
            }
        }
    }
    assert!(saw_negative_total);
}
