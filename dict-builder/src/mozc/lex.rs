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

/// 読みに無い文字を表記に足した行（`ややこしい` → `ややっこしい`、`れごーるど` → `ゴールド`、`しげ` → `志げ子`）。
/// 入力に忠実であるため、候補に出さない（同じ長さのかなの置き換え `ず`/`づ`、`ば`/`ヴ` は表記の揺れなので残す）
pub const SKIP_KANA_EDIT: &str = "mozc_surface_kana_edit";
/// 読みに無い飾りの記号（`♪★☆！？。…`、`~`）を含む表記の行（`恋しよう♪`、`L'Arc~en~Ciel`）
pub const SKIP_DECORATION: &str = "mozc_decoration_mark";

const DICTIONARY_FILES: usize = 10;
const SPELLING_CORRECTION_TAG: &str = "SPELLING_CORRECTION";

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
pub fn read_dictionaries(raw: &Path, id_count: usize) -> Result<MozcLexicon, BuildError> {
    let mut lexicon = MozcLexicon::default();
    for i in 0..DICTIONARY_FILES {
        lexicon.add_file(&raw.join(format!("dictionary{i:02}.txt")), id_count)?;
    }
    lexicon.finish();
    Ok(lexicon)
}

impl MozcLexicon {
    fn add_file(&mut self, path: &Path, id_count: usize) -> Result<(), BuildError> {
        let mut reader = open_reader(path)?;
        let mut line = String::new();
        let mut lineno = 1;
        while read_line_at(&mut reader, &mut line, path, lineno)? > 0 {
            self.rows_read += 1;
            match parse_line(&line, id_count).map_err(|m| input_error(path, lineno, m))? {
                Ok(row) => self.rows.push(row),
                Err(reason) => self.skip(reason, 1),
            }
            lineno += 1;
        }
        Ok(())
    }

    fn skip(&mut self, reason: &'static str, count: usize) {
        *self.skipped.entry(reason).or_insert(0) += count;
    }

    /// 整列し、同じ（読み, 表記, 左右 ID）の行は最も安いものだけ残す
    fn finish(&mut self) {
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
fn parse_line(line: &str, id_count: usize) -> Result<Result<MozcRow, &'static str>, String> {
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
        surface: (*surface).to_owned(),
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
        match skip_reason(&row.reading).or_else(|| fidelity_skip_reason(&row)) {
            Some(reason) => Err(reason),
            None => Ok(row),
        },
    )
}

/// 読みに無い飾りの記号。波ダッシュは、読みに長音記号があるとき（`あま〜い`/`あまーい`）は長音の表記なので対象にしない
const DECORATION_MARKS: [char; 15] = [
    '！', '？', '!', '?', '。', '…', '‥', '♪', '♫', '♬', '★', '☆', '♡', '♥', '~',
];
const WAVE_DASHES: [char; 2] = ['\u{301C}', '\u{FF5E}'];
const PROLONGED_SOUND_MARK: char = 'ー';
/// 読みに音が無い区切り（語の一部として読みから落ちる）。読みの数えから外す
const SILENT_SEPARATORS: [char; 10] = ['・', ' ', '　', '·', '.', '．', '、', ',', '-', '‐'];
/// 「ヴ」の直後の小さい母音（`ヴァ` は `ば`・`ゔぁ` と同じ 1 音）
const SMALL_VOWELS: [char; 10] = ['ぁ', 'ぃ', 'ぅ', 'ぇ', 'ぉ', 'ァ', 'ィ', 'ゥ', 'ェ', 'ォ'];
const VU: [char; 2] = ['ヴ', 'ゔ'];
/// 最低 1 音ある、かな以外の連なり（漢字・英字・記号）が読みに持つ音数
const MIN_READING_PER_NON_KANA_RUN: usize = 1;

fn is_kana(c: char) -> bool {
    matches!(c, '\u{3041}'..='\u{3096}' | '\u{30A1}'..='\u{30FA}' | 'ゝ' | 'ゞ' | 'ヽ' | 'ヾ' | 'ー')
}

/// 読みと表記の整合（入力に忠実）で入れない理由。読みは `skip_reason` を通ったあとのもの。
fn fidelity_skip_reason(row: &MozcRow) -> Option<&'static str> {
    let multi_char = row.surface.chars().nth(1).is_some();
    let has_wave = row.surface.chars().any(|c| WAVE_DASHES.contains(&c));
    let has_mark = row.surface.chars().any(|c| DECORATION_MARKS.contains(&c));
    if multi_char && (has_mark || (has_wave && !row.reading.contains(PROLONGED_SOUND_MARK))) {
        Some(SKIP_DECORATION)
    } else if !surface_fits_reading(&row.reading, &row.surface) {
        Some(SKIP_KANA_EDIT)
    } else {
        None
    }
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

/// 表記のかな部分の音数が、読みの音数と合うか。
///
/// かな以外の連なり（漢字・英字など）は、読みの 1 音以上に当たる。同じ長さのかなの置き換えは通す
/// （内容は見ない）。かなの足し・抜きは、音数が合わなくなるので落ちる。
fn surface_fits_reading(reading: &str, surface: &str) -> bool {
    let reading_sounds = sounds(reading).count();
    let (mut kana, mut runs, mut in_run) = (0, 0, false);
    for c in sounds(surface).filter(|c| !SILENT_SEPARATORS.contains(c)) {
        if is_kana(c) {
            kana += 1;
            in_run = false;
        } else {
            if !in_run {
                runs += 1;
            }
            in_run = true;
        }
    }
    if runs == 0 {
        kana == reading_sounds
    } else {
        kana + runs * MIN_READING_PER_NON_KANA_RUN <= reading_sounds
    }
}

/// 読みから見て、辞書に入れない理由。
///
/// ひらがなと長音以外（`・`、`～`、英字、記号、アイヌ語の小書き仮名）は打てない読みなので入れない。
/// `・` の行は、`・` の無い読みで同じ表記の行が別にあるので、Sudachi 版のように取り除いて足すこともしない。
fn skip_reason(reading: &str) -> Option<&'static str> {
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

    fn parse(line: &str) -> Result<Result<MozcRow, &'static str>, String> {
        parse_line(line, ID_COUNT)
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
            ("こいしよう", "恋しよう♪", Some(SKIP_DECORATION)),
            ("あきえだ", "秋★枝", Some(SKIP_DECORATION)),
            (
                "えるあーくあんしえる",
                "L'Arc~en~Ciel",
                Some(SKIP_DECORATION),
            ),
            ("おはよう", "おはよう！", Some(SKIP_DECORATION)),
            // 同じ長さのかなの置き換え、ヴァ、区切り、漢字は残す
            ("かず", "かづ", None),
            ("みえ", "ミヱ", None),
            ("ばいおりん", "ヴァイオリン", None),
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
