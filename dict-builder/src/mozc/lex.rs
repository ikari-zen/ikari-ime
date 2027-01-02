//! Mozc の dictionary00〜09.txt を読み、辞書に入れる行を選ぶ。

use std::collections::BTreeMap;
use std::path::Path;

use ikari_dict_format::MAX_READING_CHARS;
use ikari_dict_format::reading::is_indexable;

use crate::{
    BuildError, SKIP_DUPLICATE, SKIP_READING_NOT_INDEXABLE, SKIP_READING_TOO_LONG, input_error,
    open_reader, read_line_at,
};

/// 読みに数字がある行（`10がつのこと` など）。読みの中の数字は、変換が数詞の未知語として扱う（どの数でも同じ動きになる）
/// ので、一部の数だけの行は入れない
pub const SKIP_DIGIT_READING: &str = "mozc_digit_in_reading";
/// 誤った読みから正しい表記を出すための行。読みに無い表記を出すので入れない
pub const SKIP_SPELLING_CORRECTION: &str = "mozc_spelling_correction";

/// 読みに無い文字を足した・抜いた・別の文字にした行（`ややこしい` → `ややっこしい`、`れごーるど` → `ゴールド`、`しげ` → `志げ子`）。
/// 入力に忠実であるため、候補に出さない。かなは読みと順に合わせ、許容表（`TOLERANCE_*`。今は `え`/`ゑ`、`い`/`ゐ` だけ）の置き換えだけ残す。
/// `づ`/`ず`、`ヴ`/`ば` は入力できるので許容しない
pub const SKIP_KANA_EDIT: &str = "mozc_surface_kana_edit";
/// 読みに無い飾りの記号（`！？!?。、…‥♪♫♬★☆♡♥~`）を含む表記の行（`恋しよう♪`、`L'Arc~en~Ciel`）
pub const SKIP_DECORATION: &str = "mozc_decoration_mark";

/// 漢字だけの表記が、読みに無い音の字を足している行（`みよ`/`美代子`。「子」は読みに無い）。ユーザー決定（2026-12-27）で、
/// 見つかった 8 行を組で指定して除く。機械的な洗い出し（漢字数が読みの音数を超える行）は別 issue
pub const SKIP_KANJI_ADDED: &str = "mozc_kanji_adds_sound";
const KANJI_ADDED_ROWS: [(&str, &str); 8] = [
    ("ゆみ", "真由美"),
    ("みよ", "美代子"),
    ("ちえ", "智恵子"),
    ("まい", "真衣子"),
    ("とし", "登志子"),
    ("かず", "佳寿子"),
    ("みえ", "美枝子"),
    ("えみ", "絵美子"),
];

const DICTIONARY_FILES: usize = 10;
/// 和語・漢語の途中のハイフン（`す‐ぐ`/スグ）。音も表記の一部でもない
pub const SKIP_HYPHEN: &str = "mozc_hyphen_inside_native_word";
const SPELLING_CORRECTION_TAG: &str = "SPELLING_CORRECTION";

/// 品詞（左 ID）から決める、行の分類。固有名詞と記号は、飾りの記号を名前・記号そのものとして持つので除外しない
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IdClass {
    pub proper_noun: bool,
    pub symbol: bool,
}

const POS_SEPARATOR: char = ',';
const POS1_SYMBOL: &str = "記号";
const POS2_PROPER_NOUN: &str = "固有名詞";

impl IdClass {
    /// 左右どちらかの品詞が固有名詞・記号なら、行もそうみなす（`元モー娘。` は右 ID だけが固有名詞）
    pub fn either(self, other: Self) -> Self {
        Self {
            proper_noun: self.proper_noun || other.proper_noun,
            symbol: self.symbol || other.symbol,
        }
    }

    /// id.def の品詞名（`名詞,固有名詞,地域,一般,*,*,県名`）から
    pub fn of(pos_name: &str) -> Self {
        let mut fields = pos_name.split(POS_SEPARATOR);
        let pos1 = fields.next();
        Self {
            proper_noun: fields.next() == Some(POS2_PROPER_NOUN),
            symbol: pos1 == Some(POS1_SYMBOL),
        }
    }
}

/// Mozc の辞書の 1 行（`読み<TAB>左 ID<TAB>右 ID<TAB>コスト<TAB>表記`）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MozcRow {
    pub reading: String,
    pub left_id: u16,
    pub right_id: u16,
    pub cost: i16,
    pub surface: String,
}

#[derive(Debug, Default)]
pub struct MozcLexicon {
    /// (読み, 表記, 左 ID, 右 ID) の昇順。重複なし
    pub rows: Vec<MozcRow>,
    pub rows_read: usize,
    pub skipped: BTreeMap<&'static str, usize>,
}

/// `raw` の dictionary00〜09.txt をすべて読む。1 つでも無ければエラー（欠けた辞書を黙って作らない）。
pub fn read_dictionaries(raw: &Path, ids: &[IdClass]) -> Result<MozcLexicon, BuildError> {
    let mut lexicon = MozcLexicon::default();
    for i in 0..DICTIONARY_FILES {
        lexicon.add_file(&raw.join(format!("dictionary{i:02}.txt")), ids)?;
    }
    lexicon.finish();
    Ok(lexicon)
}

impl MozcLexicon {
    fn add_file(&mut self, path: &Path, ids: &[IdClass]) -> Result<(), BuildError> {
        let mut reader = open_reader(path)?;
        let mut line = String::new();
        let mut lineno = 1;
        while read_line_at(&mut reader, &mut line, path, lineno)? > 0 {
            self.rows_read += 1;
            match parse_line(&line, ids).map_err(|m| input_error(path, lineno, m))? {
                Ok(row) => self.rows.push(row),
                Err(reason) => self.skip(reason, 1),
            }
            lineno += 1;
        }
        Ok(())
    }

    pub(super) fn skip(&mut self, reason: &'static str, count: usize) {
        *self.skipped.entry(reason).or_insert(0) += count;
    }

    /// 整列し、同じ（読み, 表記, 左右 ID）の行は最も安いものだけ残す
    pub(super) fn finish(&mut self) {
        fn key(row: &MozcRow) -> (&str, &str, u16, u16) {
            (&row.reading, &row.surface, row.left_id, row.right_id)
        }
        self.rows
            .sort_unstable_by(|a, b| key(a).cmp(&key(b)).then(a.cost.cmp(&b.cost)));
        let before = self.rows.len();
        self.rows.dedup_by(|a, b| key(a) == key(b));
        let duplicates = before - self.rows.len();
        if duplicates > 0 {
            self.skip(SKIP_DUPLICATE, duplicates);
        }
    }
}

/// 1 行を読む。`Ok(Err(理由))` は、形は正しいが辞書に入れない行。
fn parse_line(line: &str, ids: &[IdClass]) -> Result<Result<MozcRow, &'static str>, String> {
    let id_count = ids.len();
    let cols: Vec<&str> = line.split('\t').collect();
    let [reading, left, right, cost, surface, tags @ ..] = cols.as_slice() else {
        return Err(format!("expected 5 columns, found {}", cols.len()));
    };
    let parse_id = |text: &str| {
        text.parse::<u16>()
            .ok()
            .filter(|&id| usize::from(id) < id_count)
            .ok_or_else(|| format!("id `{text}` is not in id.def ({id_count} ids)"))
    };
    let row = MozcRow {
        reading: (*reading).to_owned(),
        left_id: parse_id(left)?,
        right_id: parse_id(right)?,
        cost: cost
            .parse()
            .map_err(|_| format!("cost `{cost}` does not fit in i16"))?,
        // 末尾などの空白（`日泰寺 `）は表記の一部ではない。読みには影響しない
        surface: surface.trim().to_owned(),
    };
    if row.surface.is_empty() {
        return Err("empty surface".into());
    }
    match tags {
        [] => {}
        [SPELLING_CORRECTION_TAG] => return Ok(Err(SKIP_SPELLING_CORRECTION)),
        // 意味の分からない印の行を、ふつうの語として入れない
        _ => return Err(format!("unknown tag {tags:?}")),
    }
    Ok(
        match skip_reason(&row.reading).or_else(|| {
            fidelity_skip_reason(
                &row,
                ids[usize::from(row.left_id)].either(ids[usize::from(row.right_id)]),
            )
        }) {
            Some(reason) => Err(reason),
            None => Ok(row),
        },
    )
}

/// 読みに無い飾りの記号。波ダッシュは、読みに長音記号があるとき（`あま〜い`/`あまーい`）は長音の表記なので対象にしない。
/// `、` は除く（`。` と同じ。例外なし）。`・` は除かない: 外来語の名前の区切りとして付く行が約 3 万あり、読みから落ちる音の無い区切りで、
/// 語の意味を足す文字ではないため
const DECORATION_MARKS: [char; 16] = [
    '！', '？', '!', '?', '。', '、', '…', '‥', '♪', '♫', '♬', '★', '☆', '♡', '♥', '~',
];
const WAVE_DASHES: [char; 2] = ['\u{301C}', '\u{FF5E}'];
const PROLONGED_SOUND_MARK: char = 'ー';
/// 読みに音が無い区切り。照合から外す
const SILENT_SEPARATORS: [char; 6] = ['・', ' ', '　', '·', '.', '．'];
/// ハイフンの類。読みの長音に当たるか、音が無いか（`ケ−ジ`/`けーじ`、`セブン−イレブン`）
const HYPHENS: [char; 9] = [
    '\u{2010}', '\u{2011}', '\u{2012}', '\u{2013}', '\u{2014}', '\u{2015}', '\u{2212}', '-',
    '\u{FF0D}',
];
/// 「ヴ」の直後の小さい母音（`ヴァ` は `ば`・`ゔぁ` と同じ 1 音）
const SMALL_VOWELS: [char; 10] = ['ぁ', 'ぃ', 'ぅ', 'ぇ', 'ぉ', 'ァ', 'ィ', 'ゥ', 'ェ', 'ォ'];
const VU: [char; 2] = ['ヴ', 'ゔ'];

// 読み（左）と表記（右）のかなの許容される置き換え。ひらがなに直したあと（ひらがな・カタカナの違いは見ない）の文字で、
// 向きは問わない。ユーザーの決定（2026-12-27）: これ以外の置き換え（づ/ず、ヴ/ば行、を・ヲ/お、は/わ、大小のかな、
// ちゃあ/ちゃー のような長音、別の語や旧仮名）は除く。種類ごとに名前を付けてあるので、決定が変わったら表に足す。
//
// 原則（ユーザーの決定、2026-12-27）: ユーザーの意図に忠実であるべき。ただし、入力が直接できないものは候補として出す。
// ゑ・ゐ・ゞ・ゝ・ヶ・ヵ・々・〆 は直接打てないので残す。づ/ぢ・ヴ・ヲ は直接打てる（du、vu、wo）ので、読みと違えば除く。
/// ゑ/え、ゐ/い（普通は打てない文字なので、表記として残す）
const TOLERANCE_OLD_KANA: &[(char, char)] = &[('え', 'ゑ'), ('い', 'ゐ')];
const KANA_TOLERANCES: &[&[(char, char)]] = &[TOLERANCE_OLD_KANA];
/// 繰り返し記号（ゝ ゞ）。読みの任意の 1 音に当たる
const ITERATION_MARKS: [char; 2] = ['ゝ', 'ゞ'];
/// 漢字と同じに扱う（読みの 1 音以上に当たる）小書きの字。`霞ヶ関`、`三ヵ月`
const KANJI_LIKE_KANA: [char; 2] = ['\u{30F5}', '\u{30F6}'];

/// 漢字のあとにある、地名のつなぎのカタカナ（`駒ケ森`/`こまがもり`、`池ノ谷`、`三ッ子島`）。漢字の連なりの一部として扱う
const KANJI_LINK_KATAKANA: [char; 4] = ['ケ', 'カ', 'ノ', 'ッ'];

fn is_kana(c: char) -> bool {
    matches!(c, '\u{3041}'..='\u{3096}' | '\u{30A1}'..='\u{30FA}' | 'ゝ' | 'ゞ' | 'ヽ' | 'ヾ' | 'ー')
        && !KANJI_LIKE_KANA.contains(&c)
}

fn to_hiragana(c: char) -> char {
    match c {
        '\u{30A1}'..='\u{30F6}' => char::from_u32(c as u32 - 0x60).unwrap_or(c),
        'ヽ' => 'ゝ',
        'ヾ' => 'ゞ',
        _ => c,
    }
}

/// 読みと表記の整合（入力に忠実）で入れない理由。読みは `skip_reason` を通ったあとのもの。
///
/// 飾りの記号・波ダッシュ・ハイフンの規則は、Sudachi 版の `ExclusionRule` に倣う（ただし飾りの記号の集合は
/// `DECORATION_MARKS` で、`★☆♡♥~、` の 6 字が多い）（2 文字以上、記号の品詞は対象外、
/// 飾りの記号は固有名詞なら対象外、波ダッシュとハイフンは読みに長音記号があれば対象外）。品詞は左右の ID のどちらかで決める。
pub(super) fn fidelity_skip_reason(row: &MozcRow, class: IdClass) -> Option<&'static str> {
    if KANJI_ADDED_ROWS.contains(&(row.reading.as_str(), row.surface.as_str())) {
        return Some(SKIP_KANJI_ADDED);
    }
    let multi_char = row.surface.chars().nth(1).is_some();
    if multi_char && !class.symbol {
        let long_vowel = row.reading.contains(PROLONGED_SOUND_MARK);
        let has_wave = row.surface.chars().any(|c| WAVE_DASHES.contains(&c));
        let has_mark = row.surface.chars().any(|c| DECORATION_MARKS.contains(&c));
        if (has_wave && !long_vowel) || (has_mark && !class.proper_noun) {
            return Some(SKIP_DECORATION);
        }
        if !long_vowel && has_hyphen_between_native(&row.surface) {
            return Some(SKIP_HYPHEN);
        }
    }
    if surface_fits_reading(&row.reading, &row.surface) {
        None
    } else {
        Some(SKIP_KANA_EDIT)
    }
}

/// ハイフンの両隣がひらがなか漢字（`す‐ぐ`/スグ）。カタカナや英字の綴りの区切りは名前の一部なので対象にしない
fn has_hyphen_between_native(surface: &str) -> bool {
    let is_native = |c: char| matches!(c, '\u{3041}'..='\u{3096}') || crate::policy::is_han(c);
    let chars: Vec<char> = surface.chars().collect();
    chars
        .windows(3)
        .any(|w| HYPHENS.contains(&w[1]) && is_native(w[0]) && is_native(w[2]))
}

/// 「ヴ」＋小さい母音を 1 音として数える文字列
fn sounds(text: &str) -> impl Iterator<Item = char> + '_ {
    let mut prev = ' ';
    text.chars().filter(move |&c| {
        let absorbed = SMALL_VOWELS.contains(&c) && VU.contains(&prev);
        if !absorbed {
            prev = c;
        }
        !absorbed
    })
}

/// 表記の一部
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Piece {
    Kana(char),
    /// かな以外（漢字・英字・記号）の連なり。読みの 1 音以上に当たる
    Gap,
    /// ハイフンの類。読みの長音 1 つに当たるか、何にも当たらない
    Hyphen,
    /// `ケ`。読みの `け`（ケーキ）か、地名のつなぎの `か`/`が`（`ひばりケ丘`）に当たる
    Ke,
}

fn pieces(surface: &str) -> Vec<Piece> {
    let mut out: Vec<Piece> = Vec::new();
    for c in sounds(surface).filter(|c| !SILENT_SEPARATORS.contains(c)) {
        // 語のあとの飾りの記号（固有名詞の `ミニモニ。`）は音を持たない。先頭や、かな以外の連なりの中では、ふつうの記号
        let silent_mark =
            DECORATION_MARKS.contains(&c) && matches!(out.last(), Some(Piece::Kana(_)));
        let piece = if silent_mark {
            continue;
        } else if HYPHENS.contains(&c) {
            Piece::Hyphen
        } else if KANJI_LINK_KATAKANA.contains(&c) && out.last() == Some(&Piece::Gap) {
            continue;
        } else if c == 'ケ' {
            Piece::Ke
        } else if is_kana(c) {
            Piece::Kana(to_hiragana(c))
        } else if out.last() == Some(&Piece::Gap) {
            continue;
        } else {
            Piece::Gap
        };
        out.push(piece);
    }
    out
}

/// 読みの `i` 番目の音に、表記のかな `s`（ひらがな）が当たるか
fn kana_matches(reading: &[char], i: usize, s: char) -> bool {
    let r = reading[i];
    if r == s {
        return true;
    }
    if ITERATION_MARKS.contains(&s) {
        return r != PROLONGED_SOUND_MARK;
    }
    KANA_TOLERANCES.iter().any(|table| {
        table
            .iter()
            .any(|&(a, b)| (a, b) == (r, s) || (a, b) == (s, r))
    })
}

/// 表記を読みに位置合わせできるか。
///
/// かなは読みと順に一致する（許容表 `KANA_TOLERANCES` の置き換えを除く）。かな以外の連なりは、読みの 1 音以上の部分に当たる。
/// かなの足し・抜き・許容表にない置き換えは合わなくなる。
fn surface_fits_reading(reading: &str, surface: &str) -> bool {
    let reading: Vec<char> = sounds(reading).map(to_hiragana).collect();
    let n = reading.len();
    // reach[i]: ここまでの表記で、読みの先頭 i 音を使い切れる
    let mut reach = vec![false; n + 1];
    reach[0] = true;
    for piece in pieces(surface) {
        let mut next = vec![false; n + 1];
        for i in (0..=n).filter(|&i| reach[i]) {
            match piece {
                Piece::Kana(s) => {
                    if i < n && kana_matches(&reading, i, s) {
                        next[i + 1] = true;
                    }
                }
                Piece::Ke => {
                    if i < n && matches!(reading[i], 'け' | 'か' | 'が') {
                        next[i + 1] = true;
                    }
                }
                Piece::Gap => next[i + 1..].fill(true),
                Piece::Hyphen => {
                    next[i] = true;
                    if i < n && reading[i] == PROLONGED_SOUND_MARK {
                        next[i + 1] = true;
                    }
                }
            }
        }
        reach = next;
    }
    reach[n]
}

/// 読みから見て、辞書に入れない理由。
///
/// ひらがなと長音以外（`・`、`～`、英字、記号、アイヌ語の小書き仮名）は打てない読みなので入れない。
/// `・` の行は、`・` の無い読みで同じ表記の行が別にあるので、Sudachi 版のように取り除いて足すこともしない。
pub(super) fn skip_reason(reading: &str) -> Option<&'static str> {
    if reading.chars().any(char::is_numeric) {
        Some(SKIP_DIGIT_READING)
    } else if is_indexable(reading) {
        None
    } else if reading.chars().count() > MAX_READING_CHARS {
        Some(SKIP_READING_TOO_LONG)
    } else {
        Some(SKIP_READING_NOT_INDEXABLE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID_COUNT: usize = 10;
    const PROPER_ID: u16 = 5;
    const SYMBOL_ID: u16 = 6;

    fn parse(line: &str) -> Result<Result<MozcRow, &'static str>, String> {
        let mut ids = [IdClass::default(); ID_COUNT];
        ids[usize::from(PROPER_ID)].proper_noun = true;
        ids[usize::from(SYMBOL_ID)].symbol = true;
        parse_line(line, &ids)
    }

    #[test]
    fn keeps_kana_readings_with_the_cost_as_is() {
        let row = parse("らーめん\t1\t2\t18271\tラーメン").unwrap().unwrap();
        assert_eq!(
            row,
            MozcRow {
                reading: "らーめん".into(),
                left_id: 1,
                right_id: 2,
                cost: 18271,
                surface: "ラーメン".into(),
            }
        );
    }

    #[test]
    fn skips_rows_by_reading_and_tag() {
        let long = "あ".repeat(MAX_READING_CHARS + 1);
        for (reading, reason) in [
            ("10がつ", SKIP_DIGIT_READING),
            ("１", SKIP_DIGIT_READING),
            ("あ・い", SKIP_READING_NOT_INDEXABLE),
            ("で～す", SKIP_READING_NOT_INDEXABLE),
            ("FAQ", SKIP_READING_NOT_INDEXABLE),
            ("あ い", SKIP_READING_NOT_INDEXABLE),
            ("おㇿ", SKIP_READING_NOT_INDEXABLE),
            ("", SKIP_READING_NOT_INDEXABLE),
            (long.as_str(), SKIP_READING_TOO_LONG),
        ] {
            let result = parse(&format!("{reading}\t1\t1\t0\t語")).unwrap();
            assert_eq!(result, Err(reason), "{reading}");
        }
        assert_eq!(
            parse("あ\t1\t1\t0\t語\tSPELLING_CORRECTION").unwrap(),
            Err(SKIP_SPELLING_CORRECTION)
        );
    }

    #[test]
    fn skips_surfaces_that_add_what_the_reading_lacks() {
        for (reading, surface, reason) in [
            ("ややこしい", "ややっこしい", Some(SKIP_KANA_EDIT)),
            ("れごーるど", "ゴールド", Some(SKIP_KANA_EDIT)),
            ("せつ", "せつ子", Some(SKIP_KANA_EDIT)),
            ("いやみたらしい", "嫌味ったらしい", Some(SKIP_KANA_EDIT)),
            ("こがしこい", "こざかしい", Some(SKIP_KANA_EDIT)),
            ("こがしこい", "小ざかしい", Some(SKIP_KANA_EDIT)),
            ("くちうるさゅう", "くちゅうるさう", Some(SKIP_KANA_EDIT)),
            ("すぬい", "スニイ", Some(SKIP_KANA_EDIT)),
            ("てぃぬくぶ", "ティヌクビ", Some(SKIP_KANA_EDIT)),
            ("みやこ", "みよ子", Some(SKIP_KANA_EDIT)),
            ("さきじゅうあ", "酒じゅうかあ", Some(SKIP_KANA_EDIT)),
            ("ゆえ", "いえ", Some(SKIP_KANA_EDIT)),
            ("みよ", "美代子", Some(SKIP_KANJI_ADDED)),
            ("みよこ", "美代子", None),
            // 長音の省略は、表記が読みに足りない（長音つきの表記が別にある）
            ("ぷろしーじゃー", "プロシージャ", Some(SKIP_KANA_EDIT)),
            ("きょうはきみ", "今日は、きみ", Some(SKIP_DECORATION)),
            ("せつこ", "せつ子", None),
            ("いやみったらしい", "嫌味ったらしい", None),
            ("らるくあんしえる", "L'Arc～en～Ciel", Some(SKIP_DECORATION)),
            ("やばい", "ヤヴァイ", Some(SKIP_KANA_EDIT)),
            ("ことずかれ", "ことづかれ", Some(SKIP_KANA_EDIT)),
            ("たけお", "タケヲ", Some(SKIP_KANA_EDIT)),
            ("ちゃあ", "ちゃー", Some(SKIP_KANA_EDIT)),
            ("あおい", "あをい", Some(SKIP_KANA_EDIT)),
            ("こんにちは", "こんにちわ", Some(SKIP_KANA_EDIT)),
            ("すず", "すゞ", None),
            ("ふみえ", "フミヱ", None),
            ("いずみ", "ゐずみ", None),
            ("かすみがせき", "霞ヶ関", None),
            ("みかづき", "三ヶ月", None),
            ("あげ", "上ケ", None),
            ("あげ", "あげケ", Some(SKIP_KANA_EDIT)),
            ("ひばりがおか", "ひばりケ丘", None),
            ("かげつ", "ケ月", None),
            ("けーき", "ケーキ", None),
            ("ちじまっ", "ちぢまっ", Some(SKIP_KANA_EDIT)),
            ("あまがすか", "天カ須賀", None),
            ("けーじ", "ケ−ジ", None),
            ("せぶんいれぶんじゃぱん", "セブン−イレブン・ジャパン", None),
            ("こいしよう", "恋しよう♪", Some(SKIP_DECORATION)),
            ("あきえだ", "秋★枝", Some(SKIP_DECORATION)),
            (
                "えるあーくあんしえる",
                "L'Arc~en~Ciel",
                Some(SKIP_DECORATION),
            ),
            ("おはよう", "おはよう！", Some(SKIP_DECORATION)),
            // 同じ長さのかなの置き換え、ヴァ、区切り、漢字は残す
            ("かず", "かづ", Some(SKIP_KANA_EDIT)),
            ("みえ", "ミヱ", None),
            ("ばいおりん", "ヴァイオリン", Some(SKIP_KANA_EDIT)),
            ("ゔぁいおりん", "ヴァイオリン", None),
            ("みっきーまうす", "ミッキー・マウス", None),
            ("あまーい", "あま〜い", None),
            ("ほし", "★", None),
            ("かんじ", "漢字", None),
            ("てぃーしゃつ", "Tシャツ", None),
        ] {
            let got = parse(&format!("{reading}\t1\t1\t0\t{surface}")).unwrap();
            assert_eq!(got.err(), reason, "{reading} {surface}");
        }
    }

    #[test]
    fn decoration_marks_stay_in_proper_nouns_and_symbols() {
        for (reading, id, surface, kept) in [
            ("あきえだ", 1, "秋★枝", false),
            ("あきえだ", PROPER_ID, "秋★枝", true),
            ("もーむす", PROPER_ID, "モー娘。", true),
            ("もーむす", 1, "モー娘。", false),
            ("えがお", SYMBOL_ID, "(^^)!", true),
            ("えがお", 1, "(^^)!", false),
            // 波ダッシュは固有名詞でも、読みに長音記号がなければ除く
            ("らるくあんしえる", PROPER_ID, "L'Arc～en～Ciel", false),
            ("あまーい", PROPER_ID, "あま〜い", true),
        ] {
            let got = parse(&format!("{reading}\t{id}\t{id}\t0\t{surface}")).unwrap();
            assert_eq!(got.is_ok(), kept, "{surface} id {id}");
        }
        let got = parse("すぐ\t1\t1\t0\tす‐ぐ").unwrap();
        assert_eq!(got.err(), Some(SKIP_HYPHEN));
        let got = parse("せぶんいれぶん\t1\t1\t0\tセブン‐イレブン").unwrap();
        assert!(got.is_ok());
    }

    #[test]
    fn right_id_proper_noun_keeps_marks_and_surface_is_trimmed() {
        let got = parse(&format!("もとももーむす\t1\t{PROPER_ID}\t0\t元モー娘。")).unwrap();
        assert!(got.is_ok());
        let got = parse("にったいじ\t1\t1\t0\t日泰寺 ").unwrap().unwrap();
        assert_eq!(got.surface, "日泰寺");
    }

    #[test]
    fn malformed_rows_are_errors() {
        for bad in [
            "",
            "あ\t1\t1\t0",
            "あ\t10\t1\t0\t語",
            "あ\t1\t-1\t0\t語",
            "あ\t1\t1\t32768\t語",
            "あ\t1\t1\t0\t",
            "あ\t1\t1\t0\t語\tUNKNOWN",
            "あ\t1\t1\t0\t語\tSPELLING_CORRECTION\tx",
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn duplicates_keep_the_cheapest_row() {
        let mut lexicon = MozcLexicon::default();
        for line in [
            "い\t1\t1\t5\t胃",
            "あ\t1\t1\t300\t亜",
            "あ\t1\t1\t100\t亜",
            "あ\t1\t2\t200\t亜",
        ] {
            lexicon.rows.push(parse(line).unwrap().unwrap());
        }
        lexicon.finish();
        let got: Vec<(&str, u16, i16)> = lexicon
            .rows
            .iter()
            .map(|r| (r.reading.as_str(), r.right_id, r.cost))
            .collect();
        assert_eq!(got, [("あ", 1, 100), ("あ", 2, 200), ("い", 1, 5)]);
        assert_eq!(lexicon.skipped[SKIP_DUPLICATE], 1);
    }
}
