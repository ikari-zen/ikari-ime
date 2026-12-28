//! 辞書の行の penalty を、辞書を作り直さずに上書きする薄い層（開発用。feature `dev-knobs` のときだけ。ADR 0067 §6）。
//!
//! システム辞書は読み取り専用なので、`Dictionary` の上に被せて、`WordEntry.penalty` だけを差し替える。
//! 差し替えるのは検索（`common_prefix_search`、`lookup_exact`、`common_prefix_search_surface`）と `entry` が返す
//! `penalty` だけで、`cost` は変えない。変換のラティスは `cost + penalty` を使い、文脈解析は `cost` だけを使う
//! （ADR 0002 §2 ①。解析器は変換の辞書とは別に辞書を持つので、この層の影響を受けない）。
//!
//! 上書きが空なら層を被せない（`Converter::with_penalty_overrides`）ので、空のときの検索は元のまま。
//!
//! 総額から penalty を決める純関数は `ikari-dict-format`（`penalty_for_target_total`）にあり、ここから再公開する。
//!
//! 確かめ済み: dict-builder の書き戻し（項目 2）で同じ総額から再ビルドした辞書の align の total と、この層を被せた align の total の
//! 突き合わせは、`eval/tests/total_overrides_match.rs`（`rebuilt_dictionary_and_the_override_layer_agree_on_every_total`。ADR 0087 §3.6 の 3）で行う。

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use super::{Dictionary, Lemma, SYSTEM_SLOT, WordEntry, WordId};

/// 上書きの対象がシステム辞書（slot 0）でない
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotSystemSlot(pub WordId);

impl fmt::Display for NotSystemSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} is not in the system dictionary (dict 0)", self.0)
    }
}

impl std::error::Error for NotSystemSlot {}

/// 語ID → 上書きする penalty（システム辞書の語だけ）
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PenaltyOverrides {
    map: HashMap<WordId, i16>,
}

impl PenaltyOverrides {
    pub fn new() -> Self {
        Self::default()
    }

    /// 上書きを足す。書き戻せるのはシステム辞書（slot 0）だけなので、`id.dict` が 0 でなければ Err。
    /// 同じ語が既にあれば、前の penalty を `Ok(Some(..))` で返す（呼び出し側が重複を検出できる）。
    /// 通常は `Converter::penalty_override_for` の結果を入れる
    pub fn insert(&mut self, id: WordId, penalty: i16) -> Result<Option<i16>, NotSystemSlot> {
        if id.dict != SYSTEM_SLOT {
            return Err(NotSystemSlot(id));
        }
        Ok(self.map.insert(id, penalty))
    }

    pub fn get(&self, id: WordId) -> Option<i16> {
        self.map.get(&id).copied()
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

/// `inner` の `WordEntry.penalty` を、`overrides` にある語だけ差し替える。ほかは素通し
pub(crate) struct OverridingDictionary {
    inner: Arc<dyn Dictionary>,
    overrides: PenaltyOverrides,
}

impl OverridingDictionary {
    pub(crate) fn new(inner: Arc<dyn Dictionary>, overrides: PenaltyOverrides) -> Self {
        Self { inner, overrides }
    }

    fn apply<'a>(&self, entry: WordEntry<'a>) -> WordEntry<'a> {
        match self.overrides.get(entry.id) {
            Some(penalty) => WordEntry { penalty, ..entry },
            None => entry,
        }
    }
}

impl Dictionary for OverridingDictionary {
    fn common_prefix_search(&self, key: &str, f: &mut dyn FnMut(usize, WordEntry<'_>)) {
        self.inner
            .common_prefix_search(key, &mut |len, e| f(len, self.apply(e)));
    }

    fn lookup_exact(&self, reading: &str, f: &mut dyn FnMut(WordEntry<'_>)) {
        self.inner.lookup_exact(reading, &mut |e| f(self.apply(e)));
    }

    fn entry(&self, id: WordId) -> Option<WordEntry<'_>> {
        self.inner.entry(id).map(|e| self.apply(e))
    }

    fn grammar_id(&self) -> u64 {
        self.inner.grammar_id()
    }

    fn common_prefix_search_surface(&self, text: &str, f: &mut dyn FnMut(usize, WordEntry<'_>)) {
        self.inner
            .common_prefix_search_surface(text, &mut |len, e| f(len, self.apply(e)));
    }

    fn lemma(&self, id: WordId) -> Option<Lemma<'_>> {
        self.inner.lemma(id)
    }

    fn is_user_authored(&self, id: WordId) -> bool {
        self.inner.is_user_authored(id)
    }

    fn dict_id(&self) -> Option<u64> {
        self.inner.dict_id()
    }

    fn reading(&self, id: WordId) -> Option<Cow<'_, str>> {
        self.inner.reading(id)
    }

    fn warm_reading_index(&self) {
        self.inner.warm_reading_index();
    }

    fn prefault(&self, keep_going: &dyn Fn() -> bool) -> bool {
        self.inner.prefault(keep_going)
    }
}
