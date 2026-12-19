//! 辞書の行の penalty を、辞書を作り直さずに上書きする薄い層（開発用。feature `dev-knobs` のときだけ。ADR 0067 §6）。
//!
//! システム辞書は読み取り専用なので、`Dictionary` の上に被せて、`WordEntry.penalty` だけを差し替える。
//! 差し替えるのは検索（`common_prefix_search`、`lookup_exact`、`common_prefix_search_surface`）と `entry` が返す
//! `penalty` だけで、`cost` は変えない。変換のラティスは `cost + penalty` を使い、文脈解析は `cost` だけを使う
//! （ADR 0002 §2 ①。解析器は変換の辞書とは別に辞書を持つので、この層の影響を受けない）。
//!
//! 上書きが空なら層を被せない（`Converter::with_penalty_overrides`）ので、空のときの検索は元のまま。
//!
//! 将来: dict-builder の書き戻し（項目 2）ができたら、同じ総額で再ビルドした辞書の align の total と、
//! この層を被せた align の total を突き合わせるテストを足す。

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use super::{Dictionary, IME_EXCLUDED, Lemma, WordEntry, WordId};

/// 目標の総額（cost + penalty）から penalty を決められないとき
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetError {
    /// `target - cost` が i16 に収まらない
    OutOfRange { cost: i16, target: i32 },
    /// `target - cost` が `IME_EXCLUDED`（i16::MAX）になる。その値は「変換では使わない」の印なので使えない
    ExcludedMarker { cost: i16, target: i32 },
}

impl fmt::Display for TargetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TargetError::OutOfRange { cost, target } => write!(
                f,
                "target total {target} needs penalty {} (cost {cost}), which does not fit in i16",
                i64::from(*target) - i64::from(*cost)
            ),
            TargetError::ExcludedMarker { cost, target } => write!(
                f,
                "target total {target} with cost {cost} would make penalty {IME_EXCLUDED}, the excluded marker"
            ),
        }
    }
}

impl std::error::Error for TargetError {}

/// 総額（cost + penalty）が `target` になる penalty。純関数（dict-builder の書き戻しも同じ計算を使う）。
/// 負の penalty はそのまま通す。i16 に収まらないとき、または `IME_EXCLUDED` と同じ値になるときはエラー
pub fn penalty_for_target_total(cost: i16, target: i32) -> Result<i16, TargetError> {
    let penalty = target
        .checked_sub(i32::from(cost))
        .and_then(|p| i16::try_from(p).ok())
        .ok_or(TargetError::OutOfRange { cost, target })?;
    if penalty == IME_EXCLUDED {
        return Err(TargetError::ExcludedMarker { cost, target });
    }
    Ok(penalty)
}

/// 語ID → 上書きする penalty
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PenaltyOverrides {
    map: HashMap<WordId, i16>,
}

impl PenaltyOverrides {
    pub fn new() -> Self {
        Self::default()
    }

    /// 上書きを足す。同じ語が既にあれば、前の penalty を返す（呼び出し側が重複を検出できる）
    pub fn insert(&mut self, id: WordId, penalty: i16) -> Option<i16> {
        self.map.insert(id, penalty)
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

    fn prefault(&self) {
        self.inner.prefault();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn penalty_is_target_minus_cost() {
        assert_eq!(penalty_for_target_total(1000, 1500), Ok(500));
        assert_eq!(penalty_for_target_total(1000, 1000), Ok(0));
        // 負の penalty（総額が cost より小さい）
        assert_eq!(penalty_for_target_total(1000, 400), Ok(-600));
        // 負の総額
        assert_eq!(penalty_for_target_total(200, -300), Ok(-500));
        assert_eq!(penalty_for_target_total(-200, -300), Ok(-100));
    }

    #[test]
    fn i16_edges() {
        // 下端 -32768
        assert_eq!(penalty_for_target_total(0, -32768), Ok(i16::MIN));
        assert_eq!(penalty_for_target_total(100, -32668), Ok(i16::MIN));
        assert!(matches!(
            penalty_for_target_total(0, -32769),
            Err(TargetError::OutOfRange { .. })
        ));
        // 上端: 32767 は除外の印と同じなので使えない。32766 は通る
        assert_eq!(penalty_for_target_total(0, 32766), Ok(32766));
        assert!(matches!(
            penalty_for_target_total(0, 32767),
            Err(TargetError::ExcludedMarker { .. })
        ));
        assert!(matches!(
            penalty_for_target_total(0, 32768),
            Err(TargetError::OutOfRange { .. })
        ));
        // cost が負でも差が i16 を超えれば範囲外
        assert!(matches!(
            penalty_for_target_total(-1000, 32000),
            Err(TargetError::OutOfRange { .. })
        ));
        assert!(matches!(
            penalty_for_target_total(i16::MAX, i32::MIN),
            Err(TargetError::OutOfRange { .. })
        ));
    }

    #[test]
    fn display_mentions_the_numbers() {
        let e = penalty_for_target_total(0, 40000).unwrap_err().to_string();
        assert!(e.contains("40000"), "{e}");
    }
}
