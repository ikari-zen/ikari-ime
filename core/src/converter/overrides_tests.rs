//! `Converter::with_penalty_overrides` / `penalty_override_for` のテスト。辞書は人工のもの。

use std::sync::Arc;

use super::*;
use crate::analysis::LatticeContextAnalyzer;
use crate::dict::{
    Dictionary, Grammar, IME_EXCLUDED, OverridingDictionary, PenaltyOverrides, TargetError, WordId,
    WordKey,
};
use crate::lattice::testutil::*;

const SUFFIX_POS: &str = "接尾辞,名詞的,一般,*,*,*";
const POS_ID_VERB: u16 = 1;
/// 評価する読みと、その gold の表記
const CASES: [(&str, &[&str]); 4] = [
    (
        "そうじき",
        &["掃除機", "そう時期", "そう次期", "存在しない"],
    ),
    ("ていすう", &["定数", "低数", "ていすう"]),
    ("へんかんする", &["変換する", "変かんする"]),
    ("かんじき", &["缶じき", "缶時期"]),
];

fn grammar_for_test() -> DenseGrammar {
    let mut g = grammar();
    g.add_pos(ADVERB_POS);
    g.add_pos(SUFFIX_POS);
    g.set(ID_NOUN, ID_NOUN, 300);
    g.set(ID_NOUN, ID_VERB_SURU, 120);
    g.set(ID_VERB_SURU, 0, 40);
    g.set(ID_NOUN, 0, 70);
    g
}

use crate::dict::DenseGrammar;

/// `penalties` は (行, penalty)。同じ辞書を penalty ありで直接作ると、再ビルドした辞書の代わりになる
fn dict_with(penalties: &[(u32, i16)]) -> TestDict {
    let g = grammar_for_test();
    let (adverb, suffix) = (3, 4);
    let mut d = TestDict::new(g.grammar_id());
    d.add("そう", "そう", ID_NOUN, ID_NOUN, 1000, adverb); // 0
    d.add("じき", "時期", ID_NOUN, ID_NOUN, 1000, POS_ID_NOUN); // 1
    d.add("じき", "次期", ID_NOUN, ID_NOUN, 1000, POS_ID_NOUN); // 2
    d.add("じき", "時機", ID_NOUN, ID_NOUN, 1500, POS_ID_NOUN); // 3
    d.add("そうじき", "掃除機", ID_NOUN, ID_NOUN, 3000, POS_ID_NOUN); // 4
    d.add("へんかん", "変換", ID_NOUN, ID_NOUN, 1000, POS_ID_NOUN); // 5
    d.add("へん", "変", ID_NOUN, ID_NOUN, 2000, POS_ID_NOUN); // 6
    d.add("かん", "缶", ID_NOUN, ID_NOUN, 2200, POS_ID_NOUN); // 7
    d.add("する", "する", ID_VERB_SURU, ID_VERB_SURU, 500, POS_ID_VERB); // 8
    d.add("てい", "低", ID_NOUN, ID_NOUN, 2000, POS_ID_NOUN); // 9
    d.add("すう", "数", ID_NOUN, ID_NOUN, 2000, suffix); // 10
    d.add("ていすう", "定数", ID_NOUN, ID_NOUN, 3000, POS_ID_NOUN); // 11
    let excluded = d.add("たいき", "待機", ID_NOUN, ID_NOUN, 500, POS_ID_NOUN); // 12
    d.set_penalty(excluded, IME_EXCLUDED);
    d.add("ほし", "星", ID_NOUN, ID_NOUN, 900, POS_ID_NOUN); // 13
    d.add("ほし", "星", ID_NOUN, ID_NOUN, 950, POS_ID_NOUN); // 14（13 と同じキー）
    for &(row, p) in penalties {
        d.set_penalty(row, p);
    }
    d
}

fn converter_over(d: Arc<dyn Dictionary>) -> Converter {
    Converter::builder(d, Arc::new(grammar_for_test()))
        .build()
        .unwrap()
}

fn base() -> Converter {
    converter_over(Arc::new(dict_with(&[])))
}

fn key_of(conv: &Converter, reading: &str, gold: &str, word: usize) -> WordKey {
    conv.align(reading, &Context::new(), gold)
        .gold
        .unwrap()
        .words[word]
        .key()
        .unwrap()
}

fn id(index: u32) -> WordId {
    WordId { dict: 0, index }
}

/// キー → 目標の総額、の一覧から上書きを作る
fn overrides_of(conv: &Converter, items: &[(WordKey, i32)]) -> PenaltyOverrides {
    let mut o = PenaltyOverrides::new();
    for (k, t) in items {
        let (id, p) = conv.penalty_override_for(k, *t).unwrap();
        assert_eq!(o.insert(id, p), Ok(None));
    }
    o
}

fn all_reports(conv: &Converter) -> Vec<AlignReport> {
    CASES
        .iter()
        .flat_map(|(reading, golds)| {
            golds
                .iter()
                .map(|g| conv.align(reading, &Context::new(), g))
        })
        .collect()
}

#[test]
fn empty_overrides_change_nothing() {
    let conv = base();
    let same = conv.with_penalty_overrides(PenaltyOverrides::new());
    assert_eq!(all_reports(&conv), all_reports(&same));
}

#[test]
fn overridden_words_get_the_target_total_and_keep_their_cost() {
    let conv = base();
    let k_sum = key_of(&conv, "ていすう", "定数", 0);
    let k_low = key_of(&conv, "ていすう", "低数", 0);
    // 定数: cost 3000 -> 総額 500（penalty -2500）、低: cost 2000 -> 総額 2600（penalty 600）
    let o = overrides_of(&conv, &[(k_sum, 500), (k_low, 2600)]);
    assert_eq!(o.get(id(11)), Some(-2500));
    assert_eq!(o.get(id(9)), Some(600));
    let over = conv.with_penalty_overrides(o);

    let before = conv
        .align("ていすう", &Context::new(), "定数")
        .gold
        .unwrap();
    let after = over
        .align("ていすう", &Context::new(), "定数")
        .gold
        .unwrap();
    let w = &after.words[0];
    assert_eq!((w.cost, w.penalty, w.node_cost), (3000, -2500, 500));
    assert!(!w.saturated);
    // total は目標の総額で組み直した値（手計算）
    let b = &before.words[0];
    assert_eq!(
        after.total,
        after.bos.extra + 500 + b.connection_in + after.eos_connection
    );
    assert_eq!(after.total - before.total, 500 - 3000);

    // 2 語の経路（低 + 数）は 低 の分だけ動く
    let before = conv
        .align("ていすう", &Context::new(), "低数")
        .gold
        .unwrap();
    let after = over
        .align("ていすう", &Context::new(), "低数")
        .gold
        .unwrap();
    assert_eq!(after.words[0].penalty, 600);
    assert_eq!(after.words[0].node_cost, 2600);
    assert_eq!(after.total - before.total, 600);
    assert_eq!(after.words[1].node_cost, before.words[1].node_cost);
}

#[test]
fn override_equals_a_dictionary_built_with_those_penalties() {
    // 再ビルドの代わり: 同じ penalty を最初から持つ辞書の結果と、全部の報告が一致する
    let conv = base();
    let k_a = key_of(&conv, "そうじき", "掃除機", 0);
    let k_b = key_of(&conv, "へんかんする", "変換する", 0);
    let k_c = key_of(&conv, "ていすう", "低数", 1);
    let o = overrides_of(&conv, &[(k_a, 9000), (k_b, -300), (k_c, 100)]);
    let over = conv.with_penalty_overrides(o);
    let rebuilt = converter_over(Arc::new(dict_with(&[(4, 6000), (5, -1300), (10, -1900)])));
    assert_eq!(all_reports(&over), all_reports(&rebuilt));
    assert_ne!(all_reports(&over), all_reports(&conv));
}

#[test]
fn override_can_make_gold_the_first() {
    let conv = base();
    let ctx = Context::new();
    let before = conv.align("そうじき", &ctx, "そう時期");
    assert!(before.diff.unwrap() > 0);
    assert_eq!(before.top1.as_ref().unwrap().surface, "掃除機");

    let k = key_of(&conv, "そうじき", "掃除機", 0);
    let over = conv.with_penalty_overrides(overrides_of(&conv, &[(k, 30000)]));
    let after = over.align("そうじき", &ctx, "そう時期");
    assert_eq!(after.diff, Some(0));
    assert_eq!(after.top1.unwrap().surface, "そう時期");
    // 元の Converter は変わらない
    assert_eq!(conv.align("そうじき", &ctx, "そう時期"), before);
}

#[test]
fn negative_target_total_works() {
    let conv = base();
    let k = key_of(&conv, "そうじき", "掃除機", 0);
    let over = conv.with_penalty_overrides(overrides_of(&conv, &[(k, -2000)]));
    let r = over
        .align("そうじき", &Context::new(), "掃除機")
        .gold
        .unwrap();
    let w = &r.words[0];
    assert_eq!((w.cost, w.penalty, w.node_cost), (3000, -5000, -2000));
    assert!(!w.saturated);
    assert_eq!(
        r.total,
        r.bos.extra + w.connection_in - 2000 + r.eos_connection
    );
}

#[test]
fn context_analysis_does_not_see_the_overrides() {
    let g = Arc::new(grammar_for_test());
    let plain: Arc<dyn Dictionary> = Arc::new(dict_with(&[]));
    let conv = converter_over(Arc::clone(&plain));
    let mut o = PenaltyOverrides::new();
    for row in [4, 1, 0, 11] {
        o.insert(id(row), 20000).unwrap();
    }
    let over_dict: Arc<dyn Dictionary> =
        Arc::new(OverridingDictionary::new(Arc::clone(&plain), o.clone()));
    // 上書きが当たっていること（penalty は変わり、cost は変わらない）
    let (a, b) = (plain.entry(id(4)).unwrap(), over_dict.entry(id(4)).unwrap());
    assert_eq!(
        (a.penalty, b.penalty, a.cost, b.cost),
        (0, 20000, 3000, 3000)
    );

    let analyze = |dict: &Arc<dyn Dictionary>, left: &str| {
        let a = LatticeContextAnalyzer::new(Arc::clone(dict), g.clone());
        let conv = Converter::builder(Arc::clone(dict), g.clone())
            .analyzer(Arc::new(a))
            .build()
            .unwrap();
        format!(
            "{:?}",
            conv.analyze(&sanitize_context(&Context::new().with_left_text(left)))
        )
    };
    for left in ["そうじき", "ていすう", "へんかんする", "そう時期"] {
        // 解析器が上書き済みの辞書を使っても、cost だけを使うので同じ結果になる
        assert_eq!(analyze(&plain, left), analyze(&over_dict, left), "{left}");
    }
    // Converter 経由（解析器は元の辞書のまま）も同じ
    let with_over = conv.with_penalty_overrides(o);
    let left = Context::new().with_left_text("そうじき");
    assert_eq!(
        format!("{:?}", conv.analyze(&sanitize_context(&left))),
        format!("{:?}", with_over.analyze(&sanitize_context(&left)))
    );
}

fn key(reading: &str, surface: &str, pos: u16) -> WordKey {
    WordKey {
        reading: reading.to_owned(),
        surface: surface.to_owned(),
        left_id: ID_NOUN,
        right_id: ID_NOUN,
        pos_id: pos,
    }
}

#[test]
fn bad_targets_and_keys_are_errors() {
    let conv = base();
    let k = key("そうじき", "掃除機", POS_ID_NOUN);
    // 範囲外（penalty が i16 に収まらない）
    for target in [40_000, -40_000] {
        assert!(matches!(
            conv.penalty_override_for(&k, target),
            Err(OverrideError::Target(_, TargetError::OutOfRange { .. }))
        ));
    }
    // 目標そのものが i16 の範囲外（penalty が収まっても、ラティスの cost が飽和して届かない）
    assert!(matches!(
        conv.penalty_override_for(&key("てい", "低", POS_ID_NOUN), 32768),
        Err(OverrideError::Target(_, TargetError::OutOfRange { .. }))
    ));
    // 端は通る
    assert_eq!(
        conv.penalty_override_for(&k, 3000 - 32768),
        Ok((id(4), i16::MIN))
    );
    // 除外済みの行
    assert_eq!(
        conv.penalty_override_for(&key("たいき", "待機", POS_ID_NOUN), 100),
        Err(OverrideError::Excluded(id(12)))
    );
    // 曖昧（同じキーの 2 行）
    assert_eq!(
        conv.penalty_override_for(&key("ほし", "星", POS_ID_NOUN), 100),
        Err(OverrideError::Ambiguous(vec![id(13), id(14)]))
    );
    // 見つからない
    assert_eq!(
        conv.penalty_override_for(&key("ほし", "存在しない", POS_ID_NOUN), 100),
        Err(OverrideError::NotFound)
    );
}

#[test]
fn only_system_slot_words_can_be_overridden() {
    let mut o = PenaltyOverrides::new();
    let other = WordId { dict: 1, index: 0 };
    assert!(o.insert(other, 10).is_err());
    assert!(o.is_empty());
    assert_eq!(o.insert(id(0), 10), Ok(None));
    assert_eq!(o.insert(id(0), 20), Ok(Some(10)));
}

#[test]
fn bos_from_a_lattice_analyzer_is_unchanged_by_overrides() {
    // 解析器（LatticeContextAnalyzer）つきの Converter に上書きを当てても、左文脈つき align の bos は変わらない
    let g = Arc::new(grammar_for_test());
    let plain: Arc<dyn Dictionary> = Arc::new(dict_with(&[]));
    let conv = Converter::builder(Arc::clone(&plain), g.clone())
        .analyzer(Arc::new(LatticeContextAnalyzer::new(
            Arc::clone(&plain),
            g.clone(),
        )))
        .build()
        .unwrap();
    // 左文脈に出る語（そう・時期・掃除機・定数）を大きく動かし、読みの側の語にも当てる
    let mut o = PenaltyOverrides::new();
    for row in [0, 1, 4, 11] {
        o.insert(id(row), 20000).unwrap();
    }
    let over = conv.with_penalty_overrides(o);
    let mut checked = 0;
    for left in ["そうじき", "そう時期", "ていすう", "定数", "へんかんする"] {
        let ctx = Context::new().with_left_text(left);
        for (reading, golds) in CASES {
            for gold in golds {
                let (a, b) = (
                    conv.align(reading, &ctx, gold),
                    over.align(reading, &ctx, gold),
                );
                for (x, y) in [(&a.top1, &b.top1), (&a.gold, &b.gold)] {
                    if let (Some(x), Some(y)) = (x, y) {
                        assert_eq!(x.bos.right_id, y.bos.right_id, "{left} {reading} {gold}");
                        assert_eq!(x.bos.extra, y.bos.extra, "{left} {reading} {gold}");
                        checked += 1;
                    }
                }
            }
        }
    }
    assert!(checked > 0);
}

// ---- with_mark_list（ADR 0090 段 2b） ----

use crate::candidate::CandidateMarks;
use crate::ranker::{MarkList, MarkMode};

/// 「そうじき」の候補ごとの (表記, 印)
fn marks_of(conv: &Converter, reading: &str) -> Vec<(String, CandidateMarks)> {
    let mut c = conv.convert(reading, &Context::new());
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(page) = c.page(i) {
        out.extend(page.candidates.iter().map(|c| (c.surface.clone(), c.marks)));
        i += 1;
    }
    out
}

/// 掃除機（1 語）と、そう + 時期（2 語）の両方を一覧に入れる。由来は 掃除機=new_word、時期=frequent_compound
fn mark_list_for(conv: &Converter) -> MarkList {
    let row = |reading: &str, gold: &str, word: usize, origin: &str| {
        let k = key_of(conv, reading, gold, word);
        format!(
            "{}\t{}\t{}\t{}\t{}\t{origin}\n",
            k.reading, k.surface, k.left_id, k.right_id, k.pos_id
        )
    };
    let text = row("そうじき", "掃除機", 0, "new_word") + &row("そうじき", "そう時期", 1, "town");
    MarkList::parse(&text).unwrap()
}

#[test]
fn without_a_mark_list_no_candidate_has_marks_and_an_empty_list_changes_nothing() {
    let conv = base();
    let plain = marks_of(&conv, "そうじき");
    assert!(plain.iter().all(|(_, m)| m.is_empty()));
    let empty = conv.with_mark_list(MarkList::default(), MarkMode::Any);
    assert_eq!(marks_of(&empty, "そうじき"), plain);
}

#[test]
fn single_marks_the_one_word_candidate_only() {
    let conv = base();
    let marked = conv.with_mark_list(mark_list_for(&conv), MarkMode::Single);
    let got = marks_of(&marked, "そうじき");
    let marks = |s: &str| got.iter().find(|(x, _)| x == s).unwrap().1;
    assert_eq!(marks("掃除機"), CandidateMarks::NEW_WORD);
    assert!(marks("そう時期").is_empty());
    // 順位（表記の並び）は変わらない
    let order =
        |v: &[(String, CandidateMarks)]| v.iter().map(|(s, _)| s.clone()).collect::<Vec<_>>();
    assert_eq!(order(&got), order(&marks_of(&conv, "そうじき")));
}

#[test]
fn any_marks_a_multi_word_candidate_but_never_with_town() {
    let conv = base();
    let marked = conv.with_mark_list(mark_list_for(&conv), MarkMode::Any);
    let got = marks_of(&marked, "そうじき");
    let marks = |s: &str| got.iter().find(|(x, _)| x == s).unwrap().1;
    assert_eq!(marks("掃除機"), CandidateMarks::NEW_WORD);
    // 時期は town の由来なので、2 語の候補には付かない
    assert!(marks("そう時期").is_empty());
}
