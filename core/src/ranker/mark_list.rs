//! 辞書の語の一覧から、候補に `NEW_WORD`・`TOWN`・`FREQUENT_COMPOUND` の印を付ける（開発用。feature `dev-knobs` のときだけ。
//! ADR 0090 段 2b）。
//!
//! 一覧は dict-builder の `--mark-list-out` が書く TSV（`reading surface left_id right_id pos_id origin`）。
//! 辞書の形式は変えず、評価だけが読む。製品のビルドには入らない。
//!
//! 付け方（`MarkMode`）:
//! - `Single`: 候補が辞書の 1 語だけでできているとき、その語が一覧に当たれば印を付ける
//! - `Any`: 候補のどれか 1 語が一覧に当たれば印を付ける。ただし `TOWN` は `Any` でも 1 語の候補にしか付けない
//!   （町名を含むだけの長い経路を、減点の例外にしない。ユーザー決定）

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use super::{RankInput, Ranker};
use crate::candidate::{Candidate, CandidateMarks};
use crate::dict::{SYSTEM_SLOT, WordKey};

/// 由来の名前と印の対応。`webwords`（外来語）は `new_word`、`chain`（住所の連なり）は `town` と同じ印にする
const ORIGIN_MARKS: [(&str, CandidateMarks); 5] = [
    ("new_word", CandidateMarks::NEW_WORD),
    ("webwords", CandidateMarks::NEW_WORD),
    ("town", CandidateMarks::TOWN),
    ("chain", CandidateMarks::TOWN),
    ("frequent_compound", CandidateMarks::FREQUENT_COMPOUND),
];

const COLUMNS: usize = 6;
const COMMENT_PREFIX: char = '#';

/// 印の付け方
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MarkMode {
    /// 候補が 1 語だけのとき
    #[default]
    Single,
    /// どれか 1 語が当たれば（`TOWN` を除く）
    Any,
}

impl MarkMode {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "single" => Some(Self::Single),
            "any" => Some(Self::Any),
            _ => None,
        }
    }
}

/// 一覧の読み込みのエラー
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkListError {
    pub line: usize,
    pub message: String,
}

impl fmt::Display for MarkListError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "mark list line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for MarkListError {}

/// 当たった語の一覧（語のキー → 印）
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MarkList {
    marks: HashMap<WordKey, CandidateMarks>,
}

impl MarkList {
    /// TSV を読む。空行と `#` で始まる行は読み飛ばす。同じ語が複数の由来で出てきたら印を合わせる
    pub fn parse(text: &str) -> Result<Self, MarkListError> {
        let mut marks: HashMap<WordKey, CandidateMarks> = HashMap::new();
        for (i, line) in text.lines().enumerate() {
            let line_no = i + 1;
            if line.is_empty() || line.starts_with(COMMENT_PREFIX) {
                continue;
            }
            let err = |message: String| MarkListError {
                line: line_no,
                message,
            };
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() != COLUMNS {
                return Err(err(format!(
                    "expected {COLUMNS} columns, got {}",
                    cols.len()
                )));
            }
            let id = |s: &str, what: &str| {
                s.parse::<u16>()
                    .map_err(|_| err(format!("{what} is not a number: {s}")))
            };
            let mark = ORIGIN_MARKS
                .iter()
                .find(|(name, _)| *name == cols[5])
                .map(|&(_, m)| m)
                .ok_or_else(|| err(format!("unknown origin: {}", cols[5])))?;
            let key = WordKey {
                reading: cols[0].to_owned(),
                surface: cols[1].to_owned(),
                left_id: id(cols[2], "left_id")?,
                right_id: id(cols[3], "right_id")?,
                pos_id: id(cols[4], "pos_id")?,
            };
            marks.entry(key).or_default().insert(mark);
        }
        Ok(Self { marks })
    }

    pub fn len(&self) -> usize {
        self.marks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.marks.is_empty()
    }

    /// 候補に付ける印。辞書の語（システム辞書）でない部分（未知語、ユーザー辞書）は当たらない
    pub fn marks_for(&self, cand: &Candidate, mode: MarkMode) -> CandidateMarks {
        let hit = |seg: &crate::candidate::Segment| -> CandidateMarks {
            match seg.word {
                Some(w) if w.dict == SYSTEM_SLOT => {}
                _ => return CandidateMarks::EMPTY,
            }
            let key = WordKey {
                reading: seg.reading.clone(),
                surface: seg.surface.clone(),
                left_id: seg.left_id,
                right_id: seg.right_id,
                pos_id: seg.pos_id,
            };
            self.marks.get(&key).copied().unwrap_or_default()
        };
        match (cand.segments.as_slice(), mode) {
            ([only], _) => hit(only),
            (segments, MarkMode::Any) => segments
                .iter()
                .fold(CandidateMarks::EMPTY, |acc, s| acc | hit(s))
                .without(CandidateMarks::TOWN),
            _ => CandidateMarks::EMPTY,
        }
    }
}

/// 内側の Ranker の前に印を付ける Ranker。順位は変えない（内側の Ranker が印を見て動く）
pub struct MarkListRanker {
    inner: Arc<dyn Ranker>,
    list: MarkList,
    mode: MarkMode,
}

impl MarkListRanker {
    pub fn new(inner: Arc<dyn Ranker>, list: MarkList, mode: MarkMode) -> Self {
        Self { inner, list, mode }
    }
}

impl Ranker for MarkListRanker {
    fn rank(&self, input: &RankInput<'_>, cands: &mut [Candidate]) {
        for c in cands.iter_mut() {
            let marks = self.list.marks_for(c, self.mode);
            c.marks.insert(marks);
        }
        self.inner.rank(input, cands);
    }

    fn name(&self) -> &str {
        self.inner.name()
    }

    fn context_free_bonus(&self, input: &RankInput<'_>, cands: &[Candidate]) -> Option<Vec<i32>> {
        self.inner.context_free_bonus(input, cands)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::candidate::{CandidateOrigin, Segment};
    use crate::dict::WordId;

    fn seg(surface: &str, dict: u8) -> Segment {
        Segment {
            reading: surface.to_owned(),
            surface: surface.to_owned(),
            word: Some(WordId { dict, index: 0 }),
            left_id: 1,
            right_id: 2,
            pos_id: 3,
        }
    }

    fn cand(segments: Vec<Segment>) -> Candidate {
        Candidate {
            surface: String::new(),
            segments,
            base_cost: 0,
            score: 0,
            origin: CandidateOrigin::Dictionary,
            marks: CandidateMarks::EMPTY,
        }
    }

    const TEXT: &str = "# header\n\nあ\tあ\t1\t2\t3\tnew_word\nい\tい\t1\t2\t3\ttown\nい\tい\t1\t2\t3\twebwords\nう\tう\t1\t2\t3\tfrequent_compound\n";

    #[test]
    fn parse_merges_origins_and_rejects_bad_lines() {
        let list = MarkList::parse(TEXT).unwrap();
        assert_eq!(list.len(), 3);
        let m = list.marks_for(&cand(vec![seg("い", SYSTEM_SLOT)]), MarkMode::Single);
        assert!(m.contains(CandidateMarks::TOWN | CandidateMarks::NEW_WORD));
        assert_eq!(MarkList::parse("a\tb\n").unwrap_err().line, 1);
        assert!(MarkList::parse("a\tb\t1\t2\t3\tzzz\n").is_err());
        assert!(MarkList::parse("a\tb\tx\t2\t3\ttown\n").is_err());
        assert!(MarkList::parse("").unwrap().is_empty());
    }

    #[test]
    fn single_marks_only_one_word_candidates() {
        let list = MarkList::parse(TEXT).unwrap();
        let one = cand(vec![seg("あ", SYSTEM_SLOT)]);
        let two = cand(vec![seg("あ", SYSTEM_SLOT), seg("え", SYSTEM_SLOT)]);
        assert_eq!(
            list.marks_for(&one, MarkMode::Single),
            CandidateMarks::NEW_WORD
        );
        assert_eq!(
            list.marks_for(&two, MarkMode::Single),
            CandidateMarks::EMPTY
        );
    }

    #[test]
    fn any_marks_a_candidate_with_one_hit_but_never_adds_town() {
        let list = MarkList::parse(TEXT).unwrap();
        let two = cand(vec![seg("あ", SYSTEM_SLOT), seg("え", SYSTEM_SLOT)]);
        assert_eq!(
            list.marks_for(&two, MarkMode::Any),
            CandidateMarks::NEW_WORD
        );
        let town = cand(vec![seg("い", SYSTEM_SLOT), seg("え", SYSTEM_SLOT)]);
        assert_eq!(
            list.marks_for(&town, MarkMode::Any),
            CandidateMarks::NEW_WORD,
            "webwords の印は付くが、町名の印は付かない"
        );
        let town_only = cand(vec![seg("え", SYSTEM_SLOT), seg("い", SYSTEM_SLOT)]);
        assert!(
            !list
                .marks_for(&town_only, MarkMode::Any)
                .intersects(CandidateMarks::TOWN)
        );
    }

    #[test]
    fn user_dictionary_words_and_unknown_words_never_match() {
        let list = MarkList::parse(TEXT).unwrap();
        let user = cand(vec![seg("あ", SYSTEM_SLOT + 1)]);
        assert!(list.marks_for(&user, MarkMode::Single).is_empty());
        let mut unk = seg("あ", SYSTEM_SLOT);
        unk.word = None;
        assert!(
            list.marks_for(&cand(vec![unk]), MarkMode::Single)
                .is_empty()
        );
    }
}
