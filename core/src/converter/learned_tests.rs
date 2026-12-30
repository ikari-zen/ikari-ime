//! 学習した表記を最初のプールに足す（ADR 0098 §2.4 案 B、#784）の単体テスト。

use std::sync::Arc;

use super::*;
use crate::candidate::CandidateOrigin;
use crate::context::Context;
use crate::dict::{Dictionary, Grammar, InMemoryDictionary};
use crate::lattice::testutil::*;
use crate::ranker::{CompositeRanker, LearningConfig, LearningRanker, Ranker};
use crate::user::LearningStore;

const READING: &str = "きこう";
/// 最初のプール（30 件）と 2 ページ分より多い同音語
const HOMOPHONES: usize = 60;
const COST_STEP: i16 = 10;
const TODAY: u32 = 20_000;

/// 安い同音語が 60 件あり、`帰校` はその後ろ。2 語に割れる `木` + `公` もある
fn kikou_dict(with_kikou: bool) -> (Arc<dyn Dictionary>, Arc<dyn Grammar>) {
    let g = grammar();
    let mut d = InMemoryDictionary::new(g.grammar_id());
    for i in 0..HOMOPHONES {
        let cost = COST_STEP * (i as i16 + 1);
        d.insert(READING, &format!("機{i:02}"), ID_NOUN, ID_NOUN, cost, 0);
    }
    if with_kikou {
        let cost = COST_STEP * (HOMOPHONES as i16 + 1);
        d.insert(READING, "帰校", ID_NOUN, ID_NOUN, cost, 0);
    }
    d.insert("き", "木", ID_NOUN, ID_NOUN, 1000, 0);
    d.insert("こう", "公", ID_NOUN, ID_NOUN, 1000, 0);
    (Arc::new(d), Arc::new(g))
}

struct Fixture {
    store: Arc<LearningStore>,
    _dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = LearningStore::open(&dir.path().join("learning.tsv")).unwrap();
        Self {
            store: Arc::new(store),
            _dir: dir,
        }
    }

    fn converter(&self, with_kikou: bool, opts: ConvertOptions) -> Converter {
        let cfg = LearningConfig {
            today: Some(TODAY),
            ..LearningConfig::default()
        };
        let learning = LearningRanker::new(Arc::clone(&self.store), None, cfg);
        // 製品と同じく CompositeRanker に包む
        let ranker = CompositeRanker::new(vec![Arc::new(learning) as Arc<dyn Ranker>]);
        let (d, g) = kikou_dict(with_kikou);
        Converter::new(d, g, Arc::new(ranker), opts).unwrap()
    }

    /// 候補の列から `surface` を選んで確定し、学習する
    fn choose(&self, conv: &Converter, reading: &str, surface: &str) {
        let mut c = conv.convert(reading, &Context::new());
        let list = drain(&mut c);
        let at = list.iter().position(|s| s == surface).expect("candidate");
        self.store.record(&c.commit(at).unwrap(), None, TODAY);
    }
}

fn drain(c: &mut Conversion) -> Vec<String> {
    let mut i = 0;
    while c.page(i).is_some() {
        i += 1;
    }
    c.generated().iter().map(|c| c.surface.clone()).collect()
}

fn first_page(conv: &Converter, ctx: &Context) -> Vec<String> {
    let mut c = conv.convert(READING, ctx);
    let page = c.page(0).unwrap();
    page.candidates.iter().map(|c| c.surface.clone()).collect()
}

#[test]
fn a_learned_surface_beyond_the_first_pool_reaches_the_first_page() {
    let f = Fixture::new();
    let conv = f.converter(true, ConvertOptions::default());
    let mut c = conv.convert(READING, &Context::new());
    assert!(c.generated().iter().all(|c| c.surface != "帰校"));
    assert!(drain(&mut c).contains(&"帰校".to_owned()));

    f.choose(&conv, READING, "帰校");
    let page = first_page(&conv, &Context::new());
    assert_eq!(page[0], "帰校", "{page:?}");

    // 足した候補は辞書の経路そのもの（コストも経路のまま）で、後ろのページに重ねて出ない
    let mut c = conv.convert(READING, &Context::new());
    let kikou = &c.generated()[0];
    assert_eq!(kikou.origin, CandidateOrigin::Dictionary);
    assert_eq!(
        kikou.base_cost,
        i32::from(COST_STEP) * (HOMOPHONES as i32 + 1)
    );
    assert!(kikou.segments.iter().all(|s| s.word.is_some()));
    assert_eq!(drain(&mut c).iter().filter(|s| *s == "帰校").count(), 1);
}

#[test]
fn a_learned_surface_without_a_dictionary_path_is_not_shown() {
    let f = Fixture::new();
    f.choose(
        &f.converter(true, ConvertOptions::default()),
        READING,
        "帰校",
    );
    // 辞書から語が消えた（記録は残っている）
    let conv = f.converter(false, ConvertOptions::default());
    let list = drain(&mut conv.convert(READING, &Context::new()));
    assert!(!list.contains(&"帰校".to_owned()));
    assert_eq!(list, {
        let empty = Fixture::new();
        let conv = empty.converter(false, ConvertOptions::default());
        drain(&mut conv.convert(READING, &Context::new()))
    });
}

#[test]
fn secure_input_does_not_look_at_learning() {
    let f = Fixture::new();
    let conv = f.converter(true, ConvertOptions::default());
    let secure = Context::new().with_secure(true);
    let before = drain(&mut conv.convert(READING, &secure));
    f.choose(&conv, READING, "帰校");
    assert_eq!(drain(&mut conv.convert(READING, &secure)), before);
}

fn reserve(n: usize) -> ConvertOptions {
    ConvertOptions {
        learned_reserve: n,
        ..ConvertOptions::default()
    }
}

#[test]
fn without_learning_the_list_is_the_same_for_every_limit() {
    let f = Fixture::new();
    let list = |n: usize| {
        let conv = f.converter(true, reserve(n));
        let mut c = conv.convert(READING, &Context::new());
        drain(&mut c);
        c.generated()
            .iter()
            .map(|c| (c.surface.clone(), c.base_cost, c.score))
            .collect::<Vec<_>>()
    };
    let off = list(0);
    assert_eq!(list(1), off);
    assert_eq!(list(8), off);
    // ほかの読みの記録だけがあるときも同じ
    let conv = f.converter(true, reserve(8));
    f.choose(&conv, "こう", "公");
    assert_eq!(list(8), off);
}

#[test]
fn the_limit_keeps_the_strongest_records() {
    let f = Fixture::new();
    let all = f.converter(true, reserve(0));
    // 機58 は 2 回、ほかは 1 回（どれも最初のプールの外）。直前ボーナスは最後に選んだ 機50 に付く
    for surface in ["機58", "帰校", "機58", "機50"] {
        f.choose(&all, READING, surface);
    }
    let learned_in_pool = |n: usize| {
        let conv = f.converter(true, reserve(n));
        let c = conv.convert(READING, &Context::new());
        let pool: Vec<String> = c.generated().iter().map(|c| c.surface.clone()).collect();
        ["機50", "機58", "帰校"]
            .into_iter()
            .filter(|s| pool.iter().any(|p| p == s))
            .collect::<Vec<_>>()
    };
    assert!(learned_in_pool(0).is_empty());
    assert_eq!(learned_in_pool(1), ["機50"]);
    assert_eq!(learned_in_pool(2), ["機50", "機58"]);
    assert_eq!(learned_in_pool(3), ["機50", "機58", "帰校"]);
}

#[test]
fn surfaces_already_in_the_pool_do_not_use_up_the_limit() {
    let f = Fixture::new();
    let conv = f.converter(true, reserve(1));
    f.choose(&conv, READING, "帰校");
    // プールの中の候補のほうを強く覚えている
    for _ in 0..3 {
        f.choose(&conv, READING, "機05");
    }
    let c = conv.convert(READING, &Context::new());
    assert!(c.generated().iter().any(|c| c.surface == "帰校"));
}

#[test]
fn a_learned_surface_made_of_several_words_is_found() {
    let f = Fixture::new();
    let conv = f.converter(true, ConvertOptions::default());
    f.choose(&conv, READING, "木公");
    let c = conv.convert(READING, &Context::new());
    let top = &c.generated()[0];
    assert_eq!(top.surface, "木公");
    assert_eq!(top.segments.len(), 2);
}
