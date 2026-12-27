//! ikari の表記の方針を、Mozc の行に当てる（`policy/mozc.tsv`）。
//!
//! 結果は行の `ime_penalty`。変換では `cost + penalty`、文脈の解析では `cost` だけが使われる。行は落とさない。
//! Mozc の行には lemma が一部しか無いので、読み・表記・id.def の品詞だけで判定する。
//!
//! 方針の表記を先に出す述語は、決まった値を足さず、同じ語のほかの表記のうち最も安いものの少し下（[`MARGIN`]）に置く。
//! 語としての安さは変わらないので、別の語（過酷 と か国、近々 と きんきん）との順は、もとの辞書のまま保たれる。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;

use ikari_dict_format::Fnv1a64;

use super::MozcRow;
use super::id_def::IdTable;
use crate::BuildError;
use crate::kun::{KUN_TABLE_TEXT, KunEntry, KunTable};
use crate::policy::is_han;

const POLICY_TEXT: &str = include_str!("../../policy/mozc.tsv");

const MIMETIC_HIRAGANA: &str = "mimetic_hiragana";
const OFFICIAL_KA_COUNTER: &str = "official_ka_counter";
const KUN_READING_DEFAULT: &str = "kun_reading_default";
const OKURIGANA_ZUKE: &str = "okurigana_zuke";
/// 述語ではなく、読みと表記を指定する行
const WORD: &str = "word";

/// 値の絶対値の上限（コストとの和が i16 を超えないように、値の側でも抑える）
const MAX_ADD: i16 = 10_000;
/// 方針の表記を、最も安いほかの表記より安くする差（Sudachi 版の `kun_lemma_default` と同じ）
const MARGIN: i32 = 50;

const POS1_NOUN: &str = "名詞";
const POS1_VERB: &str = "動詞";
const POS1_ADJECTIVE: &str = "形容詞";
const POS2_MAIN: &str = "自立";
const POS_COUNTER_SUFFIX: &str = "名詞,接尾,助数詞,";

const POS_PROPER_NOUN: &str = "名詞,固有名詞,";
/// ひらがなの行があっても、擬音語・擬態語とはみなさない品詞1（ちゃう + ちゃう、たる + たる、から + から）
const NOT_MIMETIC_POS1: [&str; 3] = [POS1_VERB, "助動詞", "助詞"];

const KA_COUNTER_HEAD: char = 'か';
/// か月 の「か」の、ほかの表記
const KA_COUNTER_OTHER_HEADS: [char; 6] = ['カ', 'ヵ', 'ヶ', 'ケ', '箇', '個'];
const KA_COUNTER_KANJI: [char; 3] = ['月', '国', '所'];

const ZUKE: &str = "づけ";
const TSUKE_KANJI: &str = "付け";
/// 読みの中の「づけ」（Mozc には「ずけ」の読みの行もある）
const ZUKE_READINGS: [&str; 2] = [ZUKE, "ずけ"];
/// 「づける」のままにする語の漢字。近づく・基づく は公用文でも仮名。気づく は五段の形に当てないので、気づける だけを変えない
const ZUKE_KANA_KANJI: [char; 3] = ['近', '基', '気'];

/// 1 つの単位を 2 回繰り返す読みの、いちばん短い長さ（ぺらぺら。ママ、ココ は対象にしない）
const REPEATED_UNIT_MIN_CHARS: usize = 4;
/// 同じ仮名だけの読みの、いちばん短い長さ（ぷぷぷ）
const SAME_KANA_MIN_CHARS: usize = 3;

/// 五段活用の終わりの文字と、1 文字の活用語尾（2 番目が連用形。縮約の「ゃ」が付く）
const GODAN_ENDINGS: [(char, &str); 9] = [
    ('う', "わいうえおっ"),
    ('く', "かきくけこいっ"),
    ('ぐ', "がぎぐげごい"),
    ('す', "さしすせそ"),
    ('つ', "たちつてとっ"),
    ('ぬ', "なにぬねのん"),
    ('ぶ', "ばびぶべぼん"),
    ('む', "まみむめもん"),
    ('る', "らりるれろっん"),
];
/// 一段活用の活用型（一段、一段・クレル など）
const ICHIDAN: &str = "一段";
const ICHIDAN_ENDINGS: [&str; 7] = ["", "る", "れ", "ろ", "よ", "ん", "りゃ"];
const ADJECTIVE_ENDINGS: [&str; 11] = [
    "",
    "い",
    "く",
    "かっ",
    "けれ",
    "き",
    "かろ",
    "けりゃ",
    "きゃ",
    "う",
    "ゅう",
];

/// 述語ごとの値。書かれていない述語は `None`（何もしない）
#[derive(Debug, Default, PartialEq, Eq)]
pub struct MozcPolicy {
    mimetic_hiragana: Option<i16>,
    official_ka_counter: Option<i16>,
    kun_reading_default: Option<i16>,
    okurigana_zuke: Option<i16>,
    /// (読み, 表記) -> 値
    words: BTreeMap<(String, String), i16>,
}

impl MozcPolicy {
    /// 同梱のポリシー
    pub fn builtin() -> Result<Self, BuildError> {
        Self::parse(POLICY_TEXT).map_err(|m| BuildError::Config(format!("policy/mozc.tsv: {m}")))
    }

    /// タブ区切りの表を読む。`#` で始まる行と空行は無視する。知らない述語と重複はエラー。
    fn parse(text: &str) -> Result<Self, String> {
        let mut policy = Self::default();
        for (i, line) in text.lines().enumerate() {
            if line.trim().is_empty() || line.starts_with('#') {
                continue;
            }
            policy
                .add_line(line)
                .map_err(|m| format!("line {}: {m}", i + 1))?;
        }
        Ok(policy)
    }

    fn add_line(&mut self, line: &str) -> Result<(), String> {
        let cols: Vec<&str> = line.split('\t').collect();
        let duplicate = match cols.as_slice() {
            [WORD, reading, surface, value] => self
                .words
                .insert(
                    ((*reading).to_owned(), (*surface).to_owned()),
                    parse_value(value)?,
                )
                .is_some(),
            [name, value] => {
                let slot = match *name {
                    MIMETIC_HIRAGANA => &mut self.mimetic_hiragana,
                    OFFICIAL_KA_COUNTER => &mut self.official_ka_counter,
                    KUN_READING_DEFAULT => &mut self.kun_reading_default,
                    OKURIGANA_ZUKE => &mut self.okurigana_zuke,
                    _ => return Err(format!("unknown predicate `{name}`")),
                };
                let value = parse_value(value)?;
                if *name != OKURIGANA_ZUKE && value < 0 {
                    return Err(format!(
                        "`{name}` is a cost gap and must not be negative: {value}"
                    ));
                }
                slot.replace(value).is_some()
            }
            _ => {
                return Err(
                    "expected `predicate<TAB>value` or `word<TAB>reading<TAB>surface<TAB>value`"
                        .into(),
                );
            }
        };
        if duplicate {
            return Err(format!("`{line}` is defined twice"));
        }
        Ok(())
    }

    /// 内容のハッシュ（メタ情報の `policy=`）。コメントでは変わらない。異字同訓の表の内容も入る。
    pub fn fingerprint(&self) -> u64 {
        let mut text = String::new();
        for (name, value) in [
            (MIMETIC_HIRAGANA, self.mimetic_hiragana),
            (OFFICIAL_KA_COUNTER, self.official_ka_counter),
            (KUN_READING_DEFAULT, self.kun_reading_default),
            (OKURIGANA_ZUKE, self.okurigana_zuke),
        ] {
            if let Some(v) = value {
                let _ = writeln!(text, "{name}\t{v}");
            }
        }
        for ((reading, surface), v) in &self.words {
            let _ = writeln!(text, "{WORD}\t{reading}\t{surface}\t{v}");
        }
        let mut h = Fnv1a64::new();
        h.update(text.as_bytes());
        if self.kun_reading_default.is_some() {
            h.update(KunTable::builtin().canonical_text().as_bytes());
        }
        h.finish()
    }

    /// 行ごとの `ime_penalty`（`rows` と同じ並び）。`edge_cost` は、（左 ID, 右 ID）の語を
    /// 1 語だけで変換するときの、文頭からと文末への連接コストの和。
    pub fn penalties(
        &self,
        ids: &IdTable,
        rows: &[MozcRow],
        edge_cost: impl Fn(u16, u16) -> i32,
    ) -> Vec<i16> {
        let mut penalties = vec![0i16; rows.len()];
        let mut add = |index: usize, value: i16| {
            penalties[index] = penalties[index].saturating_add(value);
        };
        if let Some(max_gap) = self.mimetic_hiragana {
            for (index, boost) in mimetic_boosts(ids, rows, edge_cost, max_gap) {
                add(index, boost);
            }
        }
        if let Some(max_gap) = self.official_ka_counter {
            for (index, boost) in ka_counter_boosts(ids, rows, max_gap) {
                add(index, boost);
            }
        }
        if let Some(max_gap) = self.kun_reading_default {
            let kun = KunIndex::new(&KunTable::builtin());
            for (index, boost) in kun_reading_boosts(&kun, ids, rows, max_gap) {
                add(index, boost);
            }
        }
        if let Some(penalty) = self.okurigana_zuke {
            for index in zuke_rows(ids, rows) {
                add(index, penalty);
            }
        }
        if !self.words.is_empty() {
            for (index, row) in rows.iter().enumerate() {
                if let Some(v) = self.words.get(&(row.reading.clone(), row.surface.clone())) {
                    add(index, *v);
                }
            }
        }
        penalties
    }
}

/// 同じ語の、方針の表記の行（コストと添字）と、ほかの表記の行のコストの、それぞれの最小
#[derive(Default)]
struct Rivals {
    preferred: Option<(i32, usize)>,
    other: Option<i32>,
}

impl Rivals {
    fn add(&mut self, is_preferred: bool, cost: i32, index: usize) {
        if is_preferred {
            let row = (cost, index);
            self.preferred = Some(self.preferred.map_or(row, |p| p.min(row)));
        } else {
            self.other = Some(self.other.map_or(cost, |c| c.min(cost)));
        }
    }

    /// 方針の表記が `max_gap` 以下の差で負けている（同じを含む）とき、[`MARGIN`] だけ安くする値（負）
    fn boost(&self, max_gap: i16) -> Option<(usize, i16)> {
        let (cost, index) = self.preferred?;
        let gap = cost - self.other?;
        if !(0..=i32::from(max_gap)).contains(&gap) {
            return None;
        }
        Some((index, i16::try_from(-gap - MARGIN).ok()?))
    }
}

fn boosts<K>(groups: BTreeMap<K, Rivals>, max_gap: i16) -> Vec<(usize, i16)> {
    groups
        .into_values()
        .filter_map(|g| g.boost(max_gap))
        .collect()
}

/// 擬音語・擬態語のひらがなの行に足す値。
///
/// ひらがなとカタカナで品詞が違うことが多い（副詞と名詞）ので、文頭からと文末への連接を含めて比べる。カタカナの行を後ろに回すと、間にある漢字の語（諤々、羊蹄）が 1 位になるので、ひらがなを前に出す。
fn mimetic_boosts(
    ids: &IdTable,
    rows: &[MozcRow],
    edge_cost: impl Fn(u16, u16) -> i32,
    max_gap: i16,
) -> Vec<(usize, i16)> {
    let mut groups: BTreeMap<&str, Rivals> = BTreeMap::new();
    for (index, row) in rows.iter().enumerate() {
        if !is_repeated(&row.reading) {
            continue;
        }
        let pos = ids.name(row.left_id);
        let is_hiragana = row.surface == row.reading;
        let is_target = if is_hiragana {
            !NOT_MIMETIC_POS1.contains(&pos.split(',').next().unwrap_or(""))
        } else {
            row.surface == to_katakana(&row.reading) && !pos.starts_with(POS_PROPER_NOUN)
        };
        if is_target {
            let cost = i32::from(row.cost) + edge_cost(row.left_id, row.right_id);
            groups
                .entry(&row.reading)
                .or_default()
                .add(is_hiragana, cost, index);
        }
    }
    boosts(groups, max_gap)
}

/// か月・か国・か所 で始まる行に足す値。同じ読み・同じ ID・同じ続きの ヶ月・カ月・箇月 などとだけ比べる。
///
/// 助数詞の接尾は数詞のあとで安く、ほかの所では高い連接なので、数の無い所の語（過酷、名詞の 箇所）には勝たない。
fn ka_counter_boosts(ids: &IdTable, rows: &[MozcRow], max_gap: i16) -> Vec<(usize, i16)> {
    let mut groups: BTreeMap<(&str, u16, u16, &str), Rivals> = BTreeMap::new();
    for (index, row) in rows.iter().enumerate() {
        let mut chars = row.surface.chars();
        let Some(head) = chars.next() else {
            continue;
        };
        let rest = chars.as_str();
        let is_official = head == KA_COUNTER_HEAD;
        if (is_official || KA_COUNTER_OTHER_HEADS.contains(&head))
            && rest.starts_with(KA_COUNTER_KANJI)
            && ids.name(row.left_id).starts_with(POS_COUNTER_SUFFIX)
        {
            groups
                .entry((&row.reading, row.left_id, row.right_id, rest))
                .or_default()
                .add(is_official, i32::from(row.cost), index);
        }
    }
    boosts(groups, max_gap)
}

/// 「づけ」を「付け」より後ろに回す行。同じ語の「付け」の行（結論付けよう など、どの活用形でもよい）が辞書にあるものだけ。
fn zuke_rows(ids: &IdTable, rows: &[MozcRow]) -> Vec<usize> {
    // (「づけ」の前の読み, 「付け」の前の表記)
    let with_kanji: HashSet<(&str, &str)> = rows
        .iter()
        .filter_map(|row| {
            let (surface, _) = row.surface.split_once(TSUKE_KANJI)?;
            Some((reading_before_zuke(&row.reading)?, surface))
        })
        .collect();
    rows.iter()
        .enumerate()
        .filter(|(_, row)| {
            row.surface.split_once(ZUKE).is_some_and(|(before, _)| {
                ends_with_zuke_kanji(before)
                    && is_noun_or_ichidan(ids.name(row.left_id))
                    && reading_before_zuke(&row.reading)
                        .is_some_and(|reading| with_kanji.contains(&(reading, before)))
            })
        })
        .map(|(index, _)| index)
        .collect()
}

fn reading_before_zuke(reading: &str) -> Option<&str> {
    ZUKE_READINGS
        .iter()
        .find_map(|zuke| reading.split_once(zuke))
        .map(|(before, _)| before)
}

fn parse_value(text: &str) -> Result<i16, String> {
    text.parse::<i16>()
        .ok()
        .filter(|v| (-MAX_ADD..=MAX_ADD).contains(v))
        .ok_or_else(|| format!("value `{text}` is not an integer in -{MAX_ADD}..={MAX_ADD}"))
}

/// 擬音語・擬態語の形（同じ並びの繰り返し、または同じ仮名だけ）の読みか
fn is_repeated(reading: &str) -> bool {
    let chars: Vec<char> = reading.chars().collect();
    let (first, second) = chars.split_at(chars.len() / 2);
    (chars.len() >= REPEATED_UNIT_MIN_CHARS && first == second)
        || (chars.len() >= SAME_KANA_MIN_CHARS && chars.iter().all(|c| *c == chars[0]))
}

/// ひらがなをカタカナにする（ほかの文字はそのまま）
fn to_katakana(hiragana: &str) -> String {
    const OFFSET: u32 = 'ァ' as u32 - 'ぁ' as u32;
    hiragana
        .chars()
        .map(|c| match c {
            'ぁ'..='ゖ' => char::from_u32(u32::from(c) + OFFSET).unwrap_or(c),
            _ => c,
        })
        .collect()
}

/// 漢字で終わり、その漢字が仮名の「づける」の語（近づける）でないか
fn ends_with_zuke_kanji(before: &str) -> bool {
    before
        .chars()
        .next_back()
        .is_some_and(|c| is_han(c) && !ZUKE_KANA_KANJI.contains(&c))
}

/// 「づける」の活用（一段）か、その名詞（位置づけ）か。五段の仮定形（色づけば）は「づく」の語なので外す
fn is_noun_or_ichidan(pos: &str) -> bool {
    let mut fields = pos.split(',');
    match fields.next() {
        Some(POS1_NOUN) => true,
        Some(POS1_VERB) => fields.nth(3).is_some_and(|t| t.starts_with(ICHIDAN)),
        _ => false,
    }
}

/// 異字同訓の表の 1 項目（`KunEntry`）と、その送り仮名
struct KunItem {
    entry: KunEntry,
    tail: String,
}

/// 異字同訓の表を、漢字から引けるようにしたもの
struct KunIndex {
    items: Vec<KunItem>,
    /// 漢字 -> `items` の添字
    by_kanji: HashMap<char, Vec<usize>>,
}

impl KunIndex {
    fn new(table: &KunTable) -> Self {
        // 表の項目の名前（辞書形）は、表の本文の 1 列目
        let items: Vec<KunItem> = KUN_TABLE_TEXT
            .lines()
            .filter_map(|line| {
                let lemma = line.split('\t').next()?;
                Some(KunItem {
                    entry: table.get(lemma)?.clone(),
                    tail: lemma.chars().skip(1).collect(),
                })
            })
            .collect();
        let mut by_kanji: HashMap<char, Vec<usize>> = HashMap::new();
        for (i, item) in items.iter().enumerate() {
            for &kanji in &item.entry.kanji {
                by_kanji.entry(kanji).or_default().push(i);
            }
        }
        Self { items, by_kanji }
    }

    /// 動詞・形容詞の行が、表の中の表記なら `Some(読みの組の既定か)`。表の表記でなければ `None`。
    fn classify(&self, ids: &IdTable, row: &MozcRow) -> Option<bool> {
        if row.left_id != row.right_id {
            return None;
        }
        let mut pos = ids.name(row.left_id).split(',');
        if !matches!(pos.next(), Some(POS1_VERB | POS1_ADJECTIVE)) || pos.next() != Some(POS2_MAIN)
        {
            return None;
        }
        let conj_type = pos.nth(2)?;
        let kanji = row.surface.chars().next()?;
        let okurigana = &row.surface[kanji.len_utf8()..];
        let stem_reading = row
            .reading
            .strip_suffix(okurigana)
            .filter(|s| !s.is_empty())?;
        let item = self
            .by_kanji
            .get(&kanji)?
            .iter()
            .map(|&i| &self.items[i])
            .find(|item| inflects(&item.tail, conj_type, okurigana))?;
        // 組の読みは辞書形の読みなので、漢字の読み + 表の送り仮名と比べる
        let is_group_default = item.entry.default == Some(kanji)
            && item
                .entry
                .reading_group
                .as_deref()
                .and_then(|group| group.strip_suffix(item.tail.as_str()))
                == Some(stem_reading);
        Some(is_group_default)
    }
}

/// 辞書形の送り仮名 `tail`（む、める、い）の語が、`conj_type` の活用で `okurigana` の形になるか
fn inflects(tail: &str, conj_type: &str, okurigana: &str) -> bool {
    let Some(last) = tail.chars().next_back() else {
        return false;
    };
    let Some(ending) = okurigana.strip_prefix(&tail[..tail.len() - last.len_utf8()]) else {
        return false;
    };
    if conj_type.starts_with(ICHIDAN) {
        last == 'る' && ICHIDAN_ENDINGS.contains(&ending)
    } else if conj_type.starts_with("形容詞") {
        last == 'い' && ADJECTIVE_ENDINGS.contains(&ending)
    } else if conj_type.starts_with("五段") {
        GODAN_ENDINGS
            .iter()
            .find(|(c, _)| *c == last)
            .is_some_and(|(_, endings)| {
                let mut chars = ending.chars();
                match (chars.next(), chars.next(), chars.next()) {
                    (Some(c), None, None) => endings.contains(c),
                    // 仮定形の縮約（書きゃ）
                    (Some(c), Some('ゃ'), None) => endings.chars().nth(1) == Some(c),
                    _ => false,
                }
            })
    } else {
        false
    }
}

/// 読みの組の既定の行に足す値。同じ読み・同じ ID の、表のほかの表記とだけ比べる。
fn kun_reading_boosts(
    kun: &KunIndex,
    ids: &IdTable,
    rows: &[MozcRow],
    max_gap: i16,
) -> Vec<(usize, i16)> {
    let mut groups: BTreeMap<(&str, u16), Rivals> = BTreeMap::new();
    for (index, row) in rows.iter().enumerate() {
        if let Some(is_group_default) = kun.classify(ids, row) {
            groups.entry((&row.reading, row.left_id)).or_default().add(
                is_group_default,
                i32::from(row.cost),
                index,
            );
        }
    }
    boosts(groups, max_gap)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID_DEF: &str = "0 BOS/EOS,*,*,*,*,*,*\n\
        1 名詞,一般,*,*,*,*,*\n\
        2 名詞,接尾,助数詞,*,*,*,*\n\
        3 動詞,自立,*,*,五段動詞,連用タ接続,*\n\
        4 動詞,自立,*,*,一段,連用形,*\n\
        5 動詞,非自立,*,*,五段動詞,連用タ接続,*\n\
        6 動詞,自立,*,*,五段動詞,連用形,*\n\
        7 副詞,一般,*,*,*,*,*\n\
        8 名詞,固有名詞,一般,*,*,*,*\n\
        9 助動詞,*,*,*,文語・ナリ,体言接続,*\n";
    const NOUN: u16 = 1;
    const COUNTER: u16 = 2;
    const GODAN_TA: u16 = 3;
    const ICHIDAN_CONT: u16 = 4;
    const AUX: u16 = 5;
    const GODAN_CONT: u16 = 6;
    const ADVERB: u16 = 7;
    const PROPER: u16 = 8;
    const AUXILIARY: u16 = 9;
    /// 副詞の、文頭からの連接コスト（ほかは 0）
    const ADVERB_BOS_COST: i16 = 100;

    fn ids() -> IdTable {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("id.def");
        std::fs::write(&path, ID_DEF).unwrap();
        IdTable::read(&path).unwrap()
    }

    fn row(reading: &str, id: u16, cost: i16, surface: &str) -> MozcRow {
        MozcRow {
            reading: reading.into(),
            left_id: id,
            right_id: id,
            cost,
            surface: surface.into(),
        }
    }

    fn penalties(policy: &str, rows: &[MozcRow]) -> Vec<i16> {
        MozcPolicy::parse(policy)
            .unwrap()
            .penalties(&ids(), rows, |left_id, _| {
                if left_id == ADVERB {
                    i32::from(ADVERB_BOS_COST)
                } else {
                    0
                }
            })
    }

    #[test]
    fn the_builtin_policy_sets_every_predicate() {
        let p = MozcPolicy::builtin().unwrap();
        assert!(p.mimetic_hiragana.is_some_and(|v| v > 0));
        assert!(p.official_ka_counter.is_some_and(|v| v > 0));
        assert!(p.kun_reading_default.is_some_and(|v| v > 0));
        assert!(p.okurigana_zuke.is_some_and(|v| v > 0));
        assert!(!p.words.is_empty());
    }

    #[test]
    fn parse_rejects_bad_lines() {
        for bad in [
            "unknown\t1",
            "mimetic_hiragana",
            "mimetic_hiragana\tx",
            "mimetic_hiragana\t10001",
            "mimetic_hiragana\t1\nmimetic_hiragana\t2",
            "kun_reading_default\t-1",
            "word\tあ\t1",
            "word\tあ\t亜\t1\nword\tあ\t亜\t2",
        ] {
            assert!(MozcPolicy::parse(bad).is_err(), "{bad:?}");
        }
        assert_eq!(MozcPolicy::parse("# c\n\n"), Ok(MozcPolicy::default()));
    }

    #[test]
    fn fingerprint_ignores_comments_but_not_values() {
        let print = |text: &str| MozcPolicy::parse(text).unwrap().fingerprint();
        let base = print("mimetic_hiragana\t1");
        assert_eq!(base, print("# c\nmimetic_hiragana\t1"));
        assert_ne!(base, print("mimetic_hiragana\t2"));
        assert_ne!(base, print("mimetic_hiragana\t1\nword\tあ\t亜\t1"));
    }

    #[test]
    fn mimetic_hiragana_overtakes_the_cheapest_katakana_row() {
        let rows = [
            row("ぷぷぷ", NOUN, 300, "ぷぷぷ"),
            row("ぷぷぷ", NOUN, 100, "プププ"),
            // 文頭からの連接を含めて比べる
            row("ぺらぺら", ADVERB, 200, "ぺらぺら"),
            row("ぺらぺら", NOUN, 200, "ペラペラ"),
            row("ぺらぺら", NOUN, 250, "ペラペラ"),
            // 差が値を超える
            row("ぽれぽれ", NOUN, 1101, "ぽれぽれ"),
            row("ぽれぽれ", NOUN, 100, "ポレポレ"),
            // 繰り返しでない、短い
            row("ふぐ", NOUN, 200, "ふぐ"),
            row("ふぐ", NOUN, 100, "フグ"),
            row("まま", NOUN, 200, "まま"),
            row("まま", NOUN, 100, "ママ"),
        ];
        assert_eq!(
            penalties("mimetic_hiragana\t1000", &rows),
            [-250, 0, -150, 0, 0, 0, 0, 0, 0, 0, 0]
        );
    }

    /// カタカナを後ろに回すと、間にある漢字の語（近々）が 1 位になる。ひらがなは、その語より安くなること
    #[test]
    fn mimetic_hiragana_does_not_let_a_kanji_word_come_first() {
        let rows = [
            row("きんきん", ADVERB, 4768, "キンキン"),
            row("きんきん", ADVERB, 5554, "近々"),
            row("きんきん", ADVERB, 6046, "きんきん"),
        ];
        let p = penalties("mimetic_hiragana\t1500", &rows);
        let cheapest = (0..rows.len())
            .min_by_key(|&i| rows[i].cost + p[i])
            .map(|i| rows[i].surface.as_str());
        assert_eq!(cheapest, Some("きんきん"));
        assert_eq!(p[..2], [0, 0]);
    }

    #[test]
    fn mimetic_hiragana_ignores_proper_nouns_and_repeated_function_words() {
        let rows = [
            // 固有名詞のカタカナだけ
            row("きれいきれい", NOUN, 200, "きれいきれい"),
            row("きれいきれい", PROPER, 100, "キレイキレイ"),
            // ひらがなが動詞・助動詞だけ
            row("ちゃうちゃう", AUX, 200, "ちゃうちゃう"),
            row("ちゃうちゃう", NOUN, 100, "チャウチャウ"),
            row("たるたる", AUXILIARY, 200, "たるたる"),
            row("たるたる", NOUN, 100, "タルタル"),
        ];
        assert_eq!(penalties("mimetic_hiragana\t1000", &rows), [0; 6]);
    }

    #[test]
    fn official_ka_counter_overtakes_only_the_other_notations_of_the_counter() {
        let rows = [
            row("かげつ", COUNTER, 300, "か月"),
            row("かげつ", COUNTER, 100, "ヶ月"),
            row("かげつ", COUNTER, 200, "箇月"),
            row("かこくご", COUNTER, 100, "か国語"),
            row("かこくご", COUNTER, 100, "カ国語"),
            // もう安い
            row("かしょ", COUNTER, 90, "か所"),
            row("かしょ", COUNTER, 100, "箇所"),
            // 対象でない助数詞
            row("かじょう", COUNTER, 200, "か条"),
            row("かじょう", COUNTER, 100, "箇条"),
        ];
        assert_eq!(
            penalties("official_ka_counter\t500", &rows),
            [-250, 0, 0, -50, 0, 0, 0, 0, 0]
        );
    }

    /// 数の無い所で勝つべき語（過酷、名詞の 箇所）とは比べず、助数詞の最も安い表記より [`MARGIN`] 安いだけにする
    #[test]
    fn official_ka_counter_does_not_compete_with_other_words() {
        let rows = [
            row("かこく", COUNTER, 3674, "カ国"),
            row("かこく", NOUN, 3000, "過酷"),
            row("かこく", COUNTER, 4006, "か国"),
            row("かしょ", NOUN, 3000, "箇所"),
            row("かしょ", COUNTER, 3381, "か所"),
        ];
        assert_eq!(
            penalties("official_ka_counter\t500", &rows),
            [0, 0, -382, 0, 0]
        );
    }

    #[test]
    fn okurigana_zuke_needs_the_ichidan_verb_or_its_noun_with_a_kanji_before_it() {
        let rows = [
            row("けつろんづけ", ICHIDAN_CONT, 0, "結論づけ"),
            // 別の活用形の「付け」があればよい
            row("けつろんづけよう", ICHIDAN_CONT, 0, "結論付けよう"),
            row("いちづけ", NOUN, 0, "位置づけ"),
            row("いちずけ", NOUN, 0, "位置づけ"),
            row("いちづけ", NOUN, 0, "位置付け"),
            // 「付け」の行が無い
            row("こころづけ", NOUN, 0, "心づけ"),
            row("ちかづけ", ICHIDAN_CONT, 0, "近づけ"),
            row("ちかづけ", ICHIDAN_CONT, 0, "近付け"),
            row("きづけ", ICHIDAN_CONT, 0, "気づけ"),
            row("きづけ", ICHIDAN_CONT, 0, "気付け"),
            // 五段の「づく」
            row("いろづけ", GODAN_CONT, 0, "色づけ"),
            row("いろづけ", NOUN, 0, "色付け"),
        ];
        assert_eq!(
            penalties("okurigana_zuke\t7", &rows),
            [7, 0, 7, 7, 0, 0, 0, 0, 0, 0, 0, 0]
        );
    }

    #[test]
    fn words_match_the_reading_and_the_surface() {
        let rows = [
            row("がんのまえ", NOUN, 0, "眼の前"),
            row("めのまえ", NOUN, 0, "目の前"),
            row("めのまえ", NOUN, 0, "眼の前"),
        ];
        assert_eq!(penalties("word\tめのまえ\t眼の前\t7", &rows), [0, 0, 7]);
    }

    #[test]
    fn kun_reading_default_overtakes_only_close_rows_of_the_table() {
        let policy = "kun_reading_default\t500";
        // 直る が なおる の組の既定
        let rows = |gap: i16| {
            [
                row("なおっ", GODAN_TA, 3000, "治っ"),
                row("なおっ", GODAN_TA, 3000 + gap, "直っ"),
            ]
        };
        assert_eq!(penalties(policy, &rows(0)), [0, -50]);
        assert_eq!(penalties(policy, &rows(500)), [0, -550]);
        assert_eq!(penalties(policy, &rows(501)), [0, 0]);
        // もう安い
        assert_eq!(penalties(policy, &rows(-1)), [0, 0]);
    }

    #[test]
    fn kun_reading_default_ignores_other_words() {
        let rows = [
            // 表の表記でない同音の語とは比べない
            row("かき", NOUN, 3000, "下記"),
            row("かき", GODAN_CONT, 3100, "書き"),
            // 非自立の動詞と、送り仮名が合わない表記は対象外
            row("なおっ", AUX, 3000, "治っ"),
            row("なおっ", AUX, 3100, "直っ"),
            row("なおっ", GODAN_TA, 3000, "治おっ"),
            row("なおっ", GODAN_TA, 3100, "直っ"),
        ];
        assert_eq!(penalties("kun_reading_default\t500", &rows), [0; 6]);
    }

    #[test]
    fn inflects_accepts_the_forms_of_one_word() {
        for (tail, conj_type, okurigana) in [
            ("る", "五段動詞", "っ"),
            ("く", "五段・カ行イ音便", "きゃ"),
            ("める", "一段", "め"),
            ("める", "一段", "めれ"),
            ("い", "形容詞・アウオ段", "かっ"),
        ] {
            assert!(inflects(tail, conj_type, okurigana), "{tail} {okurigana}");
        }
        for (tail, conj_type, okurigana) in [
            // 複合語（打ちまくっ）、ほかの活用、送り仮名の違い
            ("つ", "五段動詞", "ちまくっ"),
            ("る", "一段", "っ"),
            ("る", "五段動詞", ""),
            ("める", "一段", "る"),
            ("く", "カ変・クル", "く"),
        ] {
            assert!(!inflects(tail, conj_type, okurigana), "{tail} {okurigana}");
        }
    }
}
