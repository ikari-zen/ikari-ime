//! `Conversion::reading_mismatch`（#917）の単体テスト。

use std::ops::Range;
use std::sync::Arc;

use super::*;
use crate::candidate::CandidateMarks;
use crate::dict::{DenseGrammar, DictionarySet, Grammar, InMemoryDictionary};
use crate::lattice::testutil::*;
use crate::ranker::CostRanker;

const NOUN: &str = "名詞,普通名詞,一般,*,*,*";
const PARTICLE: &str = "助詞,格助詞,*,*,*,*";
const COST: i16 = 1000;

/// (読み, 表記, 品詞名)
type Word = (&'static str, &'static str, &'static str);

fn dict_of(g: &mut DenseGrammar, words: &[Word]) -> InMemoryDictionary {
    // grammar_id は品詞表で決まるので、品詞を足し終えてから辞書を作る
    let pos_ids: Vec<u16> = words.iter().map(|&(_, _, pos)| g.add_pos(pos)).collect();
    let mut d = InMemoryDictionary::new(g.grammar_id());
    for (&(reading, surface, _), pos_id) in words.iter().zip(pos_ids) {
        d.insert(reading, surface, ID_NOUN, ID_NOUN, COST, pos_id);
    }
    d
}

fn convert(g: DenseGrammar, dict: DictionarySet, reading: &str) -> Conversion {
    let opts = ConvertOptions::default();
    Converter::new(Arc::new(dict), Arc::new(g), Arc::new(CostRanker), opts)
        .unwrap()
        .convert(reading, &Context::new())
}

fn system_only(words: &[Word], reading: &str) -> Conversion {
    let mut g = grammar();
    let d = dict_of(&mut g, words);
    let mut set = DictionarySet::new();
    set.push(Arc::new(d)).unwrap();
    convert(g, set, reading)
}

/// `surface` の候補の印。候補が出ていなければ失敗する
fn mark(conv: &Conversion, surface: &str) -> Option<Range<usize>> {
    let cand = conv.generated().iter().find(|c| c.surface == surface);
    conv.reading_mismatch(cand.unwrap_or_else(|| panic!("{surface} is not generated")))
}

#[test]
fn composite_spelled_like_a_word_with_another_reading_is_marked() {
    let words = [
        ("さい", "最", "接頭辞,*,*,*,*,*"),
        ("こう", "後", NOUN),
        ("さいこう", "最高", NOUN),
        ("さいご", "最後", NOUN),
        ("に", "に", PARTICLE),
    ];
    let conv = system_only(&words, "さいこうに");
    assert_eq!(mark(&conv, "最後に"), Some(0..2));
    assert_eq!(mark(&conv, "最高に"), None);
    // かなの候補には付かない
    assert_eq!(mark(&conv, "さいこうに"), None);
}

#[test]
fn span_is_the_position_of_the_mismatched_parts() {
    let words = [
        ("この", "この", "連体詞,*,*,*,*,*"),
        ("さい", "最", NOUN),
        ("こう", "後", NOUN),
        ("さいご", "最後", NOUN),
    ];
    assert_eq!(
        mark(&system_only(&words, "このさいこう"), "この最後"),
        Some(1..3)
    );
}

/// 正しい読みでも、辞書にその読みがなければ付く（見分けられない。消さずに印だけにする理由）。
/// 辞書に読みがあれば付かない
#[test]
fn correct_readings_are_marked_only_when_the_dictionary_lacks_them() {
    let mimono = [
        ("み", "見", NOUN),
        ("もの", "物", NOUN),
        ("けんぶつ", "見物", NOUN),
    ];
    assert_eq!(mark(&system_only(&mimono, "みもの"), "見物"), Some(0..2));
    // 数詞のない助数詞だけでは例外にならない
    let dainin = [
        ("だい", "大", "接頭辞,*,*,*,*,*"),
        ("にん", "人", "接尾辞,名詞的,助数詞,*,*,*"),
        ("おとな", "大人", NOUN),
    ];
    assert_eq!(mark(&system_only(&dainin, "だいにん"), "大人"), Some(0..2));

    // 辞書の 1 語の行が高くて、部品つなぎの経路が先に出ても、読みがあれば付かない
    let mut g = grammar();
    let mut d = dict_of(&mut g, &dainin);
    d.insert("だいにん", "大人", ID_NOUN, ID_NOUN, i16::MAX, 0);
    let mut set = DictionarySet::new();
    set.push(Arc::new(d)).unwrap();
    let conv = convert(g, set, "だいにん");
    let cand = conv
        .generated()
        .iter()
        .find(|c| c.surface == "大人")
        .unwrap();
    assert_eq!(cand.segments.len(), 2);
    assert_eq!(conv.reading_mismatch(cand), None);
}

#[test]
fn boundaries_that_split_a_word_are_not_looked_at() {
    // 日|時計 の中の「日時」は、部品の区切りと一致しない
    let words = [
        ("ひ", "日", NOUN),
        ("どけい", "時計", NOUN),
        ("にちじ", "日時", NOUN),
    ];
    assert_eq!(mark(&system_only(&words, "ひどけい"), "日時計"), None);
}

#[test]
fn numeral_with_counter_is_exempt_in_both_pos_schemes() {
    let cases = [
        ("名詞,数詞,*,*,*,*", "接尾辞,名詞的,助数詞,*,*,*"),
        ("名詞,数詞,*,*,*,*", "名詞,普通名詞,助数詞可能,*,*,*"),
        ("名詞,数,漢数字,*,*,*,*", "名詞,接尾,助数詞,*,*,*,*"),
        ("接頭詞,数接続,*,*,*,*,*", "名詞,接尾,助数詞,*,*,*,*"),
    ];
    for (numeral, counter) in cases {
        let words = [
            ("じゅっ", "十", numeral),
            ("ぷん", "分", counter),
            ("じゅうぶん", "十分", NOUN),
        ];
        let conv = system_only(&words, "じゅっぷん");
        assert_eq!(mark(&conv, "十分"), None, "{numeral} + {counter}");
    }
    // 助数詞でない語が続くときは付く
    let words = [
        ("じゅっ", "十", "名詞,数詞,*,*,*,*"),
        ("ぷん", "分", NOUN),
        ("じゅうぶん", "十分", NOUN),
    ];
    assert_eq!(mark(&system_only(&words, "じゅっぷん"), "十分"), Some(0..2));
}

#[test]
fn honorific_prefix_with_noun_is_exempt() {
    let words = [
        ("お", "御", "接頭辞,*,*,*,*,*"),
        ("さけ", "酒", NOUN),
        ("みき", "御酒", NOUN),
    ];
    assert_eq!(mark(&system_only(&words, "おさけ"), "御酒"), None);
}

/// 左右の品詞が違う語（`左名>右名`）の、右の名前の先頭の欄も見る
#[test]
fn right_side_of_a_paired_pos_name_is_read() {
    let paired = "動詞,自立,*,*,一段,連用形,*>名詞,接尾,一般,*,*,*,*";
    let words = |pos| {
        [
            ("お", "御", "接頭詞,名詞接続,*,*,*,*,*"),
            ("さけ", "酒", pos),
            ("みき", "御酒", "名詞,一般,*,*,*,*,*"),
        ]
    };
    assert_eq!(mark(&system_only(&words(paired), "おさけ"), "御酒"), None);
    let verb = "動詞,自立,*,*,一段,連用形,*";
    let conv = system_only(&words(verb), "おさけ");
    assert_eq!(mark(&conv, "御酒"), Some(0..2));
}

/// 一般語との衝突だけに付ける。品詞の違う行があるときは、コストが最小の行で決める
#[test]
fn words_that_are_proper_nouns_are_exempt() {
    let proper = [
        "名詞,固有名詞,人名,姓,*,*",
        "名詞,固有名詞,地名,一般,*,*",
        "名詞,固有名詞,組織,*,*,*,*",
    ];
    for pos in proper {
        let words = [
            ("こ", "小", NOUN),
            ("はやし", "林", NOUN),
            ("おばやし", "小林", pos),
        ];
        assert_eq!(
            mark(&system_only(&words, "こはやし"), "小林"),
            None,
            "{pos}"
        );
    }
    let with_costs = |proper_cost: i16, general_cost: i16| {
        let mut g = grammar();
        let proper_id = g.add_pos(proper[0]);
        let mut d = InMemoryDictionary::new(g.grammar_id());
        d.insert("さい", "最", ID_NOUN, ID_NOUN, COST, POS_ID_NOUN);
        d.insert("こう", "後", ID_NOUN, ID_NOUN, COST, POS_ID_NOUN);
        d.insert("もなか", "最後", ID_NOUN, ID_NOUN, proper_cost, proper_id);
        d.insert(
            "さいご",
            "最後",
            ID_NOUN,
            ID_NOUN,
            general_cost,
            POS_ID_NOUN,
        );
        let mut set = DictionarySet::new();
        set.push(Arc::new(d)).unwrap();
        mark(&convert(g, set, "さいこう"), "最後")
    };
    assert_eq!(with_costs(2000, 1000), Some(0..2));
    assert_eq!(with_costs(1000, 1000), Some(0..2));
    assert_eq!(with_costs(1000, 2000), None);
}

#[test]
fn particles_are_not_parts() {
    // 今日|は は、辞書の 今日は（こんにちは）と同じ字面でも、部品つなぎではない
    let words = [
        ("きょう", "今日", NOUN),
        ("は", "は", PARTICLE),
        ("こんにちは", "今日は", "感動詞,一般,*,*,*,*"),
    ];
    assert_eq!(mark(&system_only(&words, "きょうは"), "今日は"), None);
}

#[test]
fn user_words_and_learned_candidates_are_exempt() {
    let system = [
        ("さい", "最", NOUN),
        ("こう", "後", NOUN),
        ("さいご", "最後", NOUN),
    ];
    let build = |user_words: &[Word], system: &[Word]| {
        // どちらも名詞だけなので、品詞は grammar() の POS_ID_NOUN で足りる
        let g = grammar();
        let dict = |words: &[Word]| {
            let mut d = InMemoryDictionary::new(g.grammar_id());
            for &(reading, surface, _) in words {
                d.insert(reading, surface, ID_NOUN, ID_NOUN, COST, POS_ID_NOUN);
            }
            d
        };
        let mut user = dict(user_words);
        user.mark_user_authored();
        let mut set = DictionarySet::new();
        set.push(Arc::new(dict(system))).unwrap();
        set.push(Arc::new(user)).unwrap();
        convert(g, set, "さいこう")
    };
    // 読みごと登録した語
    assert_eq!(
        mark(&build(&[("さいこう", "最後", NOUN)], &system), "最後"),
        None
    );
    // 部品がユーザー辞書の語
    let without_kou = [system[0], system[2]];
    assert_eq!(mark(&build(&[system[1]], &without_kou), "最後"), None);

    // 学習で加点された候補
    let conv = system_only(&system, "さいこう");
    let mut cand = conv
        .generated()
        .iter()
        .find(|c| c.surface == "最後")
        .unwrap()
        .clone();
    assert_eq!(conv.reading_mismatch(&cand), Some(0..2));
    cand.marks.insert(CandidateMarks::LEARNED);
    assert_eq!(conv.reading_mismatch(&cand), None);
}

/// 印を求めても求めなくても、候補の集合・順・点は同じ（後のページも含む）
#[test]
fn asking_for_marks_does_not_change_candidates() {
    let words = [
        ("さい", "最", NOUN),
        ("さい", "再", NOUN),
        ("こう", "後", NOUN),
        ("こう", "高", NOUN),
        ("さいこう", "最高", NOUN),
        ("さいご", "最後", NOUN),
        ("に", "に", PARTICLE),
        ("に", "二", "名詞,数詞,*,*,*,*"),
    ];
    let run = |ask: bool| {
        let mut conv = system_only(&words, "さいこうに");
        let mut page = 0;
        let mut marked = 0;
        while conv.page(page).is_some() {
            page += 1;
            if ask {
                let marks = conv
                    .generated()
                    .iter()
                    .filter(|c| conv.reading_mismatch(c).is_some());
                marked = marks.count();
            }
        }
        let rows: Vec<_> = conv
            .generated()
            .iter()
            .map(|c| (c.surface.clone(), c.base_cost, c.score, c.marks))
            .collect();
        (rows, marked)
    };
    let (plain, _) = run(false);
    let (asked, marked) = run(true);
    assert!(marked > 0);
    assert_eq!(plain, asked);
}
