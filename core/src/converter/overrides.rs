//! 再ビルドなしの penalty の上書き（開発用。feature `dev-knobs` のときだけ。層の説明は `dict::overrides`）。

use std::fmt;
use std::sync::Arc;

use super::Converter;
use crate::dict::{
    KeyResolution, OverridingDictionary, PenaltyOverrides, TargetError, WordId, WordKey,
    penalty_for_target_total,
};
use crate::ranker::{MarkList, MarkListRanker, MarkMode, Ranker};

/// 「キー → 目標の総額」から上書きを作れないとき
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OverrideError {
    NotFound,
    /// キーに当たる行が複数ある（黙って 1 つを選ばない）
    Ambiguous(Vec<WordId>),
    /// 除外済み（`IME_EXCLUDED`）の行。上書きの対象外
    Excluded(WordId),
    /// 総額から penalty を決められない（i16 に収まらない、除外の印と同じ値になる）
    Target(WordId, TargetError),
    /// 解決した行が辞書から引けない（ふつうは起きない）
    MissingEntry(WordId),
}

impl fmt::Display for OverrideError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OverrideError::NotFound => write!(
                f,
                "key not found in the system dictionary (reading is matched as is: use the reading from the align output)"
            ),
            OverrideError::Ambiguous(ids) => {
                write!(f, "key matches {} rows: {ids:?}", ids.len())
            }
            OverrideError::Excluded(id) => write!(f, "row {id:?} is excluded"),
            OverrideError::Target(id, e) => write!(f, "row {id:?}: {e}"),
            OverrideError::MissingEntry(id) => write!(f, "row {id:?} has no entry"),
        }
    }
}

impl std::error::Error for OverrideError {}

impl Converter {
    /// キーの行を `target_total`（cost + penalty の目標）にする penalty を求める。上書きの 1 件分。
    /// 辞書は変えない（`PenaltyOverrides` に入れて `with_penalty_overrides` で当てる）
    pub fn penalty_override_for(
        &self,
        key: &WordKey,
        target_total: i32,
    ) -> Result<(WordId, i16), OverrideError> {
        let lookup = self.resolve_key(key);
        let id = match lookup.resolution {
            KeyResolution::Unique(id) => id,
            KeyResolution::NotFound => return Err(OverrideError::NotFound),
            KeyResolution::Ambiguous(ids) => return Err(OverrideError::Ambiguous(ids)),
        };
        if lookup.excluded {
            return Err(OverrideError::Excluded(id));
        }
        let entry = self.dict.entry(id).ok_or(OverrideError::MissingEntry(id))?;
        let penalty = penalty_for_target_total(entry.cost, target_total)
            .map_err(|e| OverrideError::Target(id, e))?;
        Ok((id, penalty))
    }

    /// 辞書の `penalty` を `overrides` で差し替えた Converter を返す（`self` は変えない）。
    /// 差し替わるのはラティスの cost（`cost + penalty`）だけで、`cost` と文脈解析（解析器の辞書）には効かない。
    /// `overrides` が空なら層を被せない（検索は元のまま）
    pub fn with_penalty_overrides(&self, overrides: PenaltyOverrides) -> Converter {
        let dict = if overrides.is_empty() {
            Arc::clone(&self.dict)
        } else {
            Arc::new(OverridingDictionary::new(Arc::clone(&self.dict), overrides))
        };
        Converter {
            dict,
            grammar: Arc::clone(&self.grammar),
            ranker: Arc::clone(&self.ranker),
            opts: self.opts.clone(),
            analyzer: Arc::clone(&self.analyzer),
            rewriters: self.rewriters.clone(),
            clock: Arc::clone(&self.clock),
            edge_rules: self.edge_rules.clone(),
        }
    }

    /// 辞書の語の一覧（`MarkList`）で、候補に `NEW_WORD`・`TOWN`・`FREQUENT_COMPOUND` の印を付ける Converter を返す
    /// （`self` は変えない。ADR 0090 段 2b）。印は内側の Ranker（学習、文脈、LM）が動く前に付ける。
    /// 一覧が空なら層を被せず、結果は `self` と同じ
    pub fn with_mark_list(&self, list: MarkList, mode: MarkMode) -> Converter {
        let ranker: Arc<dyn Ranker> = if list.is_empty() {
            Arc::clone(&self.ranker)
        } else {
            Arc::new(MarkListRanker::new(Arc::clone(&self.ranker), list, mode))
        };
        Converter {
            dict: Arc::clone(&self.dict),
            grammar: Arc::clone(&self.grammar),
            ranker,
            opts: self.opts.clone(),
            analyzer: Arc::clone(&self.analyzer),
            rewriters: self.rewriters.clone(),
            clock: Arc::clone(&self.clock),
            edge_rules: self.edge_rules.clone(),
        }
    }
}
