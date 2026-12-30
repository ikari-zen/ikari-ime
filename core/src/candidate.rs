//! 変換候補（ADR 0001 §4.3）。

use crate::dict::WordId;

#[derive(Clone, Debug)]
pub struct Segment {
    pub reading: String,
    pub surface: String,
    /// 未知語ノードなら None
    pub word: Option<WordId>,
    pub left_id: u16,
    pub right_id: u16,
    /// 未知語は `UnknownParams.pos_id`
    pub pos_id: u16,
}

#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CandidateOrigin {
    Dictionary,
    Hiragana,
    Katakana,
    /// Rewriter の候補。学習は表記ではなく書式ID（`format`）で行う
    Rewriter {
        name: &'static str,
        format: u16,
    },
    /// 再変換で読めなかった部分の、元の表記だけの候補（ADR 0006 §9.3）。学習しない
    Literal,
}

/// 候補に付く印（ADR 0090 §3.1）。**事実**だけを表すビット集合で、エンジンの中だけで使う
/// （proto・`CandidateKind` には出さない）。どの印をどう扱うかは、読む側（LM など）の設定が決める。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct CandidateMarks(u8);

impl CandidateMarks {
    pub const EMPTY: Self = Self(0);
    /// ユーザーの学習で加点された（`LearningRanker`。LearningGuard が戻しても残る。#966）
    pub const LEARNED: Self = Self(1 << 0);
    /// 左文脈の複合語の加点が当たった（`LeftContextRanker`）
    pub const LEFT_COMPOUND: Self = Self(1 << 1);
    /// 辞書の新語（段 2b・2c で付ける）
    pub const NEW_WORD: Self = Self(1 << 2);
    /// 辞書の地名など（段 2b・2c で付ける）
    pub const TOWN: Self = Self(1 << 3);
    /// 辞書の頻出の複合語（段 2b・2c で付ける）
    pub const FREQUENT_COMPOUND: Self = Self(1 << 4);

    /// 設定で使う名前と印の対応
    pub const NAMES: [(&'static str, Self); 5] = [
        ("learned", Self::LEARNED),
        ("left_compound", Self::LEFT_COMPOUND),
        ("new_word", Self::NEW_WORD),
        ("town", Self::TOWN),
        ("frequent_compound", Self::FREQUENT_COMPOUND),
    ];

    /// 名前から印を引く（未知の名前は None）
    pub fn from_name(name: &str) -> Option<Self> {
        Self::NAMES
            .iter()
            .find(|(n, _)| *n == name)
            .map(|&(_, m)| m)
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// `other` の印を 1 つでも持つか
    pub const fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    /// `other` の印をすべて持つか
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn intersection(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    pub const fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    pub fn insert(&mut self, other: Self) {
        *self = self.union(other);
    }

    pub fn remove(&mut self, other: Self) {
        *self = self.without(other);
    }
}

impl std::ops::BitOr for CandidateMarks {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        self.union(rhs)
    }
}

#[derive(Clone, Debug)]
pub struct Candidate {
    pub surface: String,
    /// 語の分割（FR-06。「へんかんする」なら 変換 + する）
    pub segments: Vec<Segment>,
    /// パス全体のコスト（単語コストと連接コスト）
    pub base_cost: i32,
    /// Ranker が付けた最終スコア。小さいほど上位。初期値は base_cost
    pub score: i32,
    pub origin: CandidateOrigin,
    /// 印（ADR 0090）。`Ranker` が自分の印を付けるだけ。既定は空
    pub marks: CandidateMarks,
}
