//! ikari の表記の方針を、Mozc の行に当てる（`policy/mozc.tsv`）。
//!
//! 結果は行の `ime_penalty`。変換では `cost + penalty`、文脈の解析では `cost` だけが使われる。行は落とさない。
//! Mozc の行には lemma が一部しか無いので、読み・表記・id.def の品詞だけで判定する。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;

use ikari_dict_format::Fnv1a64;

use super::MozcRow;
use super::id_def::IdTable;
use crate::BuildError;
use crate::kun::{KUN_TABLE_TEXT, KunEntry, KunTable};
use crate::policy::is_han;

const POLICY_TEXT: &str = include_str!("../../policy/mozc.tsv");

const MIMETIC_KATAKANA: &str = "mimetic_katakana";
const OFFICIAL_KA_COUNTER: &str = "official_ka_counter";
const KUN_READING_DEFAULT: &str = "kun_reading_default";
const OKURIGANA_ZUKE: &str = "okurigana_zuke";
/// 述語ではなく、読みと表記を指定する行
const WORD: &str = "word";

/// 値の絶対値の上限（コストとの和が i16 を超えないように、値の側でも抑える）
const MAX_ADD: i16 = 10_000;
/// 読みの組の既定を、いちばん安いほかの表記より安くする差（Sudachi 版の `kun_lemma_default` と同じ）
const KUN_MARGIN: i16 = 50;

const POS1_NOUN: &str = "名詞";
const POS1_VERB: &str = "動詞";
const POS1_ADJECTIVE: &str = "形容詞";
const POS2_MAIN: &str = "自立";
const POS_COUNTER_SUFFIX: &str = "名詞,接尾,助数詞,";

const KA_COUNTER_HEAD: char = 'か';
const KA_COUNTER_KANJI: [char; 3] = ['月', '国', '所'];

const ZUKE: &str = "づけ";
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
    mimetic_katakana: Option<i16>,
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
                    MIMETIC_KATAKANA => &mut self.mimetic_katakana,
                    OFFICIAL_KA_COUNTER => &mut self.official_ka_counter,
                    KUN_READING_DEFAULT => &mut self.kun_reading_default,
                    OKURIGANA_ZUKE => &mut self.okurigana_zuke,
                    _ => return Err(format!("unknown predicate `{name}`")),
                };
                let value = parse_value(value)?;
                if *name == KUN_READING_DEFAULT && value < 0 {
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
            (MIMETIC_KATAKANA, self.mimetic_katakana),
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

    /// 行ごとの `ime_penalty`（`rows` と同じ並び）。`rows` は読みで整列していること。
    pub fn penalties(&self, ids: &IdTable, rows: &[MozcRow]) -> Vec<i16> {
        let hiragana: HashSet<&str> = rows
            .iter()
            .filter(|r| r.reading == r.surface)
            .map(|r| r.reading.as_str())
            .collect();
        let mut penalties: Vec<i16> = rows
            .iter()
            .map(|row| self.row_penalty(ids, row, &hiragana))
            .collect();
        if let Some(max_gap) = self.kun_reading_default {
            let kun = KunIndex::new(&KunTable::builtin());
            for (index, boost) in kun_reading_boosts(&kun, ids, rows, max_gap) {
                penalties[index] = penalties[index].saturating_add(boost);
            }
        }
        penalties
    }

    /// 1 行だけで決まる述語の合計
    fn row_penalty(&self, ids: &IdTable, row: &MozcRow, hiragana: &HashSet<&str>) -> i16 {
        let mut total: i16 = 0;
        let mut add = |value: Option<i16>, hit: &dyn Fn() -> bool| {
            if let Some(v) = value
                && hit()
            {
                total = total.saturating_add(v);
            }
        };
        add(self.mimetic_katakana, &|| {
            is_repeated(&row.reading)
                && row.surface == to_katakana(&row.reading)
                && hiragana.contains(row.reading.as_str())
        });
        add(self.official_ka_counter, &|| {
            ids.name(row.left_id).starts_with(POS_COUNTER_SUFFIX)
                && starts_with_ka_counter(&row.surface)
        });
        add(self.okurigana_zuke, &|| {
            is_noun_or_ichidan(ids.name(row.left_id)) && has_kanji_before_zuke(&row.surface)
        });
        if let Some(v) = self.words.get(&(row.reading.clone(), row.surface.clone())) {
            total = total.saturating_add(*v);
        }
        total
    }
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

fn starts_with_ka_counter(surface: &str) -> bool {
    let mut chars = surface.chars();
    chars.next() == Some(KA_COUNTER_HEAD)
        && chars.next().is_some_and(|c| KA_COUNTER_KANJI.contains(&c))
}

/// 「漢字 + づけ」を含み、その漢字が仮名の「づける」の語（近づける）でないか
fn has_kanji_before_zuke(surface: &str) -> bool {
    surface
        .split_once(ZUKE)
        .and_then(|(before, _)| before.chars().next_back())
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

/// 読みの組の既定の行に足す値（負）。同じ読み・同じ ID の表のほかの表記のうち最も安いものに、差が `max_gap` 以下で
/// 負けている既定の行だけが対象で、`KUN_MARGIN` だけ安くする。
fn kun_reading_boosts(
    kun: &KunIndex,
    ids: &IdTable,
    rows: &[MozcRow],
    max_gap: i16,
) -> Vec<(usize, i16)> {
    /// 同じ読み・同じ ID の、既定の行（コストと添字）と、ほかの表記の行のコストの最小
    #[derive(Default)]
    struct Group {
        default: Option<(i16, usize)>,
        other: Option<i16>,
    }
    let mut groups: BTreeMap<(&str, u16), Group> = BTreeMap::new();
    for (i, row) in rows.iter().enumerate() {
        let Some(is_group_default) = kun.classify(ids, row) else {
            continue;
        };
        let group = groups.entry((&row.reading, row.left_id)).or_default();
        if is_group_default {
            let candidate = (row.cost, i);
            group.default = Some(group.default.map_or(candidate, |d| d.min(candidate)));
        } else {
            group.other = Some(group.other.map_or(row.cost, |c| c.min(row.cost)));
        }
    }
    groups
        .into_values()
        .filter_map(|group| {
            let (cost, index) = group.default?;
            let gap = i32::from(cost) - i32::from(group.other?);
            if !(0..=i32::from(max_gap)).contains(&gap) {
                return None;
            }
            Some((index, i16::try_from(-gap - i32::from(KUN_MARGIN)).ok()?))
        })
        .collect()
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
        6 動詞,自立,*,*,五段動詞,連用形,*\n";
    const NOUN: u16 = 1;
    const COUNTER: u16 = 2;
    const GODAN_TA: u16 = 3;
    const ICHIDAN_CONT: u16 = 4;
    const AUX: u16 = 5;
    const GODAN_CONT: u16 = 6;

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
        MozcPolicy::parse(policy).unwrap().penalties(&ids(), rows)
    }

    #[test]
    fn the_builtin_policy_sets_every_predicate() {
        let p = MozcPolicy::builtin().unwrap();
        assert!(p.mimetic_katakana.is_some_and(|v| v > 0));
        assert!(p.official_ka_counter.is_some_and(|v| v < 0));
        assert!(p.kun_reading_default.is_some_and(|v| v > 0));
        assert!(p.okurigana_zuke.is_some_and(|v| v > 0));
        assert!(!p.words.is_empty());
    }

    #[test]
    fn parse_rejects_bad_lines() {
        for bad in [
            "unknown\t1",
            "mimetic_katakana",
            "mimetic_katakana\tx",
            "mimetic_katakana\t10001",
            "mimetic_katakana\t1\nmimetic_katakana\t2",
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
        let base = print("mimetic_katakana\t1");
        assert_eq!(base, print("# c\nmimetic_katakana\t1"));
        assert_ne!(base, print("mimetic_katakana\t2"));
        assert_ne!(base, print("mimetic_katakana\t1\nword\tあ\t亜\t1"));
    }

    #[test]
    fn mimetic_katakana_needs_a_repeated_reading_and_a_hiragana_row() {
        let rows = [
            row("ぷぷぷ", NOUN, 0, "ぷぷぷ"),
            row("ぷぷぷ", NOUN, 0, "プププ"),
            row("ぺらぺら", NOUN, 0, "ぺらぺら"),
            row("ぺらぺら", NOUN, 0, "ペラペラ"),
            // ひらがなの行が無い
            row("うぃきうぃき", NOUN, 0, "ウィキウィキ"),
            // 繰り返しでない、短い
            row("ふぐ", NOUN, 0, "ふぐ"),
            row("ふぐ", NOUN, 0, "フグ"),
            row("まま", NOUN, 0, "まま"),
            row("まま", NOUN, 0, "ママ"),
        ];
        assert_eq!(
            penalties("mimetic_katakana\t7", &rows),
            [0, 7, 0, 7, 0, 0, 0, 0, 0]
        );
    }

    #[test]
    fn official_ka_counter_hits_only_counter_suffixes_in_the_official_notation() {
        let rows = [
            row("かげつ", COUNTER, 0, "か月"),
            row("かげつ", COUNTER, 0, "ヶ月"),
            row("かこくご", COUNTER, 0, "か国語"),
            row("かじょう", COUNTER, 0, "か条"),
            row("かしょ", NOUN, 0, "か所"),
        ];
        assert_eq!(
            penalties("official_ka_counter\t-7", &rows),
            [-7, 0, -7, 0, 0]
        );
    }

    #[test]
    fn okurigana_zuke_needs_the_ichidan_verb_or_its_noun_with_a_kanji_before_it() {
        let rows = [
            row("けつろんづけ", ICHIDAN_CONT, 0, "結論づけ"),
            row("けつろんづけ", ICHIDAN_CONT, 0, "結論付け"),
            row("ちかづけ", ICHIDAN_CONT, 0, "近づけ"),
            row("とりかたづけ", ICHIDAN_CONT, 0, "取りかたづけ"),
            row("づけ", ICHIDAN_CONT, 0, "づけ"),
            row("いちづけ", NOUN, 0, "位置づけ"),
            row("きづけ", ICHIDAN_CONT, 0, "気づけ"),
            // 五段の「づく」
            row("いろづけ", GODAN_CONT, 0, "色づけ"),
        ];
        assert_eq!(
            penalties("okurigana_zuke\t7", &rows),
            [7, 0, 0, 0, 0, 7, 0, 0]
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
