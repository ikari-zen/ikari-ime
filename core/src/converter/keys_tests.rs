//! `Converter::resolve_key` / `resolve_with_hint`（書き戻しのキー）のテスト。辞書は人工のもの。

use std::sync::Arc;

use super::*;
use crate::dict::{Grammar, HintOutcome, IME_EXCLUDED, KeyLookup, KeyResolution, WordId, WordKey};
use crate::lattice::testutil::*;

const EXCLUDED_ROW: u32 = 7;

fn id(index: u32) -> WordId {
    WordId { dict: 0, index }
}

fn key(reading: &str, surface: &str, left: u16, right: u16, pos: u16) -> WordKey {
    WordKey {
        reading: reading.to_owned(),
        surface: surface.to_owned(),
        left_id: left,
        right_id: right,
        pos_id: pos,
    }
}

/// `filler` 行を先頭に足すと、あとの行の index がずれる（住所・外来語の行が増えたビルドの代わり）
fn build(filler: u32) -> Converter {
    let g = grammar();
    let mut d = TestDict::new(g.grammar_id());
    for i in 0..filler {
        d.add(
            "ちょう",
            &format!("町{i}"),
            ID_NOUN,
            ID_NOUN,
            4000,
            POS_ID_NOUN,
        );
    }
    // 0: 基準の行
    d.add("じき", "時期", ID_NOUN, ID_NOUN, 1000, POS_ID_NOUN);
    // 1: 読み・表記が同じで pos だけ違う
    d.add("じき", "時期", ID_NOUN, ID_NOUN, 1200, POS_ID_PARTICLE);
    // 2: 同じで left だけ違う
    d.add("じき", "時期", ID_VERB_SURU, ID_NOUN, 1300, POS_ID_NOUN);
    // 3, 4: まったく同じキーの 2 行
    d.add("じき", "次期", ID_NOUN, ID_NOUN, 1000, POS_ID_NOUN);
    d.add("じき", "次期", ID_NOUN, ID_NOUN, 1100, POS_ID_NOUN);
    // 5: 別の読み
    d.add("へん", "変", ID_NOUN, ID_NOUN, 2000, POS_ID_NOUN);
    // 6: 同じで right だけ違う
    d.add("じき", "時期", ID_NOUN, ID_VERB_SURU, 1400, POS_ID_NOUN);
    // 7: 除外済み
    let excluded = d.add("たいき", "待機", ID_NOUN, ID_NOUN, 500, POS_ID_NOUN);
    d.set_penalty(excluded, IME_EXCLUDED);
    Converter::builder(Arc::new(d), Arc::new(g))
        .build()
        .unwrap()
}

fn row(filler: u32, n: u32) -> u32 {
    filler + n
}

fn unique(l: &KeyLookup) -> WordId {
    match &l.resolution {
        KeyResolution::Unique(id) => *id,
        other => panic!("not unique: {other:?}"),
    }
}

#[test]
fn unique_key_matches_the_id_that_align_reports() {
    let conv = build(0);
    let r = conv.align("へん", &Context::new(), "変");
    let gold = r.gold.unwrap();
    let w = &gold.words[0];
    let k = w.key().unwrap();
    let l = conv.resolve_key(&k);
    assert_eq!(
        unique(&l),
        WordId {
            dict: w.dict.unwrap(),
            index: w.index.unwrap()
        }
    );
    assert!(!l.excluded);
    assert_eq!(l.hint, HintOutcome::NoHint);
    // ヒントが正しければ使う
    let l = conv.resolve_with_hint(&k, Some((w.dict.unwrap(), w.index.unwrap())), true);
    assert_eq!(unique(&l), id(row(0, 5)));
    assert_eq!(l.hint, HintOutcome::Used);
}

#[test]
fn unknown_word_has_no_key() {
    let conv = build(0);
    let r = conv.align("あ", &Context::new(), "あ");
    assert!(r.gold.unwrap().words[0].key().is_none());
}

#[test]
fn rows_that_differ_only_in_left_right_or_pos_are_told_apart() {
    let conv = build(0);
    let cases = [
        (key("じき", "時期", ID_NOUN, ID_NOUN, POS_ID_NOUN), 0),
        (key("じき", "時期", ID_NOUN, ID_NOUN, POS_ID_PARTICLE), 1),
        (key("じき", "時期", ID_VERB_SURU, ID_NOUN, POS_ID_NOUN), 2),
        (key("じき", "時期", ID_NOUN, ID_VERB_SURU, POS_ID_NOUN), 6),
    ];
    for (k, want) in cases {
        assert_eq!(unique(&conv.resolve_key(&k)), id(want), "{k:?}");
    }
}

#[test]
fn broken_hint_falls_back_to_the_key() {
    // 古いビルドの index（filler なし）で見つけた語を、行が増えたビルドで引く
    let old = build(0);
    let new = build(50);
    let k = key("じき", "時期", ID_NOUN, ID_NOUN, POS_ID_PARTICLE);
    let old_id = unique(&old.resolve_key(&k));
    assert_eq!(old_id, id(1));
    let want = id(row(50, 1));
    // 古い index は別の行を指す（キーが違う）→ 引き直す
    let l = new.resolve_with_hint(&k, Some((0, old_id.index)), true);
    assert_eq!((unique(&l), l.hint), (want, HintOutcome::Rejected));
    // 範囲外
    let l = new.resolve_with_hint(&k, Some((0, u32::MAX)), true);
    assert_eq!((unique(&l), l.hint), (want, HintOutcome::Rejected));
    // 別の行を指すヒント（同じ読み・表記で pos だけ違う行）
    let l = new.resolve_with_hint(&k, Some((0, row(50, 0))), true);
    assert_eq!((unique(&l), l.hint), (want, HintOutcome::Rejected));
    // システム辞書以外の slot
    let l = new.resolve_with_hint(&k, Some((1, want.index)), true);
    assert_eq!((unique(&l), l.hint), (want, HintOutcome::Rejected));
}

#[test]
fn hint_is_not_used_when_system_dict_id_differs() {
    let conv = build(0);
    let k = key("へん", "変", ID_NOUN, ID_NOUN, POS_ID_NOUN);
    let l = conv.resolve_with_hint(&k, Some((0, 5)), false);
    assert_eq!((unique(&l), l.hint), (id(5), HintOutcome::Rejected));
    // ヒントがなければ NoHint
    let l = conv.resolve_with_hint(&k, None, false);
    assert_eq!(l.hint, HintOutcome::NoHint);
}

#[test]
fn missing_key_is_not_found() {
    let conv = build(0);
    for k in [
        key("じき", "存在しない", ID_NOUN, ID_NOUN, POS_ID_NOUN),
        key("ないよみ", "時期", ID_NOUN, ID_NOUN, POS_ID_NOUN),
        key("じき", "時期", ID_NOUN, ID_NOUN, ID_NOUN + 3),
    ] {
        let l = conv.resolve_key(&k);
        assert_eq!(l.resolution, KeyResolution::NotFound, "{k:?}");
        assert!(!l.excluded);
        let l = conv.resolve_with_hint(&k, Some((0, 0)), true);
        assert_eq!(l.resolution, KeyResolution::NotFound);
    }
}

#[test]
fn duplicate_key_is_ambiguous_and_never_picks_one() {
    let conv = build(0);
    let k = key("じき", "次期", ID_NOUN, ID_NOUN, POS_ID_NOUN);
    let l = conv.resolve_key(&k);
    assert_eq!(l.resolution, KeyResolution::Ambiguous(vec![id(3), id(4)]));
    assert!(!l.excluded);
    // 同じキーの行を指す正しいヒントでも、黙って Unique にしない
    for hint in [3, 4] {
        let l = conv.resolve_with_hint(&k, Some((0, hint)), true);
        assert_eq!(l.resolution, KeyResolution::Ambiguous(vec![id(3), id(4)]));
        assert_eq!(l.hint, HintOutcome::Rejected);
    }
    // ヒントが外れていても同じ
    let l = conv.resolve_with_hint(&k, Some((0, 5)), true);
    assert_eq!(l.resolution, KeyResolution::Ambiguous(vec![id(3), id(4)]));
    assert_eq!(l.hint, HintOutcome::Rejected);
}

#[test]
fn excluded_row_is_resolved_and_reported() {
    let conv = build(0);
    let k = key("たいき", "待機", ID_NOUN, ID_NOUN, POS_ID_NOUN);
    let l = conv.resolve_key(&k);
    assert_eq!(unique(&l), id(EXCLUDED_ROW));
    assert!(l.excluded);
    let l = conv.resolve_with_hint(&k, Some((0, EXCLUDED_ROW)), true);
    assert_eq!(
        (unique(&l), l.excluded, l.hint),
        (id(EXCLUDED_ROW), true, HintOutcome::Used)
    );
}
