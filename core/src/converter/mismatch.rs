//! 「読みに合わない部品つなぎ」の判定（#917）。
//!
//! 隣り合う部品の表記をつなぐと辞書の 1 語 W と同じ字面になるのに、つないだ読みが W の読みに無いもの
//! （さい|こう → 最|後 = 最後。辞書の読みは さいご だけ）。事実だけを返し、
//! 呼ばれたときに計算する。使うのは、評価の書き出しと、LM の加算の基準（`lm.mismatch_baseline`。既定は無効）。

use std::ops::Range;

use ikari_dict_format::POS_PAIR_SEPARATOR;

use super::conversion::{Conversion, is_composable_segment};
use crate::candidate::{Candidate, CandidateMarks, CandidateOrigin, Segment};
use crate::dict::{Dictionary, Grammar};
use crate::ranker::RankInput;

/// 「部品つなぎ」とみなす最小の部品の数
const MIN_PARTS: usize = 2;
/// 「御」＋名詞の「御」（御酒 = おさけ。読みが辞書に無くても正しいものが多い）
const HONORIFIC_PREFIX: &str = "御";
/// 名詞の品詞1（UniDic と IPAdic で共通）
const POS1_NOUN: &str = "名詞";
/// 固有名詞の細分類（UniDic と IPAdic で共通）
const PROPER_NOUN_FIELD: &str = "固有名詞";
/// 数を表す品詞の細分類（UniDic の 数詞、IPAdic の 数、何・数 などの接頭詞の 数接続）
const NUMERAL_FIELDS: [&str; 3] = ["数詞", "数", "数接続"];
/// 助数詞を表す品詞の細分類（UniDic の 助数詞・助数詞可能、IPAdic の 助数詞）
const COUNTER_FIELDS: [&str; 2] = ["助数詞", "助数詞可能"];

impl Conversion {
    /// 候補の中で、読みに合わない部品つなぎになっている最初の範囲（`segments` の添字）。なければ None。
    ///
    /// 部品の区切りと一致する範囲だけを見る（日|時計 の「日時」は見ない）。同じ位置から複数あれば短い方。
    /// 部品は語の予約枠の「合成」と同じ（辞書の語で、助詞・助動詞でない。きょう|は → 今日は を数えない）。
    /// W が固有名詞（人名・地名・組織名など）なら付けない。一般語との衝突だけを見る（#917、ユーザー決定 2026-12-29）。
    /// 数詞＋助数詞、「御」＋名詞、ユーザー辞書の語を含む範囲と、学習で加点された候補には付けない。
    pub fn reading_mismatch(&self, cand: &Candidate) -> Option<Range<usize>> {
        let probe = MismatchProbe {
            dict: &*self.dict,
            grammar: &*self.grammar,
        };
        probe.find(cand)
    }
}

impl RankInput<'_> {
    /// [`Conversion::reading_mismatch`] と同じ判定（並べ替えの途中で使う）
    pub fn reading_mismatch(&self, cand: &Candidate) -> Option<Range<usize>> {
        let probe = MismatchProbe {
            dict: self.dict,
            grammar: self.grammar,
        };
        probe.find(cand)
    }
}

/// 判定に使う辞書と品詞の表
struct MismatchProbe<'a> {
    dict: &'a dyn Dictionary,
    grammar: &'a dyn Grammar,
}

impl MismatchProbe<'_> {
    fn find(&self, cand: &Candidate) -> Option<Range<usize>> {
        if cand.origin != CandidateOrigin::Dictionary
            || cand.marks.intersects(CandidateMarks::LEARNED)
        {
            return None;
        }
        let segs = &cand.segments;
        (0..segs.len()).find_map(|start| {
            (start + MIN_PARTS..=segs.len())
                .take_while(|&end| is_composable_segment(self.grammar, &segs[end - 1]))
                .find(|&end| self.is_mismatched_span(&segs[start..end]))
                .map(|end| start..end)
        })
    }

    fn is_mismatched_span(&self, parts: &[Segment]) -> bool {
        if !parts.iter().all(|s| is_composable_segment(self.grammar, s))
            || self.is_exempt_span(parts)
        {
            return false;
        }
        let surface: String = parts.iter().map(|s| s.surface.as_str()).collect();
        if !self.is_general_word(&surface) {
            return false;
        }
        let reading: String = parts.iter().map(|s| s.reading.as_str()).collect();
        let mut has_reading = false;
        self.dict
            .lookup_exact(&reading, &mut |e| has_reading |= e.surface == surface);
        !has_reading
    }

    /// 表記が辞書の 1 語で、固有名詞でないか。品詞の違う行があるときは、コストが最小の行で決める
    /// （#917 の衝突の型の分類と同じ。同じコストなら一般語とみなす）
    fn is_general_word(&self, surface: &str) -> bool {
        let mut cheapest: Option<(i16, bool)> = None;
        self.dict
            .common_prefix_search_surface(surface, &mut |len, e| {
                if len == surface.len() {
                    let row = (e.cost, self.pos_has_field(e.pos_id, &[PROPER_NOUN_FIELD]));
                    cheapest = Some(cheapest.map_or(row, |best| best.min(row)));
                }
            });
        cheapest.is_some_and(|(_, proper)| !proper)
    }

    /// 辞書に読みが無くても正しいことが多いので、印を付けない範囲か
    fn is_exempt_span(&self, parts: &[Segment]) -> bool {
        let any_field = |fields: &[&str]| parts.iter().any(|s| self.has_pos_field(s, fields));
        (any_field(&NUMERAL_FIELDS) && any_field(&COUNTER_FIELDS))
            || (parts[0].surface == HONORIFIC_PREFIX && self.has_pos_field(&parts[1], &[POS1_NOUN]))
            || parts
                .iter()
                .any(|s| s.word.is_some_and(|w| self.dict.is_user_authored(w)))
    }

    fn has_pos_field(&self, seg: &Segment, fields: &[&str]) -> bool {
        self.pos_has_field(seg.pos_id, fields)
    }

    /// 品詞名（`,` 区切り）の欄のどれかが `fields` のどれかと一致するか。
    /// 左右の品詞が違う語（`左名>右名`。IPAdic だけ）は、左右どちらの欄も見る
    fn pos_has_field(&self, pos_id: u16, fields: &[&str]) -> bool {
        self.grammar.pos_name(pos_id).is_some_and(|name| {
            name.split([',', POS_PAIR_SEPARATOR])
                .any(|f| fields.contains(&f))
        })
    }
}
