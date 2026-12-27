//! 算用数字と漢数字の表記の優先順（Mozc の辞書の行のコスト）。

use super::id_def::IdTable;
use super::lex::MozcRow;

const PROPER_NOUN_PREFIX: &str = "名詞,固有名詞,";
/// 漢数字に直す数の上限。月・日・個数の行が対象で、年号や型番のような大きい数は書き方が決まっているので触らない
const MAX_NUMBER: usize = 99;
const KANJI_DIGITS: [&str; 10] = ["", "一", "二", "三", "四", "五", "六", "七", "八", "九"];
const KANJI_TEN: &str = "十";
/// 漢数字を先にする語の末尾（表記, 読み）。日は、訓読み（ふつか、むいか、ついたち）も含める。外すと しがつむいか が
/// 四月6日 になる
const COUNTED_UNITS: [(&str, &[&str]); 3] = [
    ("月", &["がつ"]),
    ("日", &["にち", "じつ", "か", "ついたち"]),
    ("つ", &["つ"]),
];

/// かなの読みの語は、漢数字の表記（二月）を算用数字の表記（2月）より先にする。`rows` は（読み, 表記, 左右 ID）で整列済み。
///
/// Mozc の辞書は 2月 を 二月 より一律 500 安く持つ。ほかの語は漢数字なので、そのままでは にがつじゅうごにち が
/// 2月十五日 になる。（読み, 左右 ID）が同じで数字の書き方だけが違う 2 行があり、算用数字の方が安ければ、コストを入れ替える
/// （どちらも候補に残る）。
///
/// 対象は、月・日・個数で終わる語だけ（`ends_with_counted_unit`）。それ以外は算用数字の書き方が正しい名前（3月のライオン）や、
/// どちらでもよい語（高3、単3）を含むので、Mozc の値のままにする。固有名詞（北1条）も替えない。
pub(super) fn prefer_kanji(rows: &mut [MozcRow], ids: &IdTable) {
    for group in rows.chunk_by_mut(|a, b| a.reading == b.reading) {
        for i in 0..group.len() {
            let row = &group[i];
            if !ends_with_counted_unit(row) {
                continue;
            }
            if is_proper(ids, row.left_id) || is_proper(ids, row.right_id) {
                continue;
            }
            let Some(kanji) = with_kanji_numerals(&row.surface) else {
                continue;
            };
            let twin = group.iter().position(|r| {
                r.surface == kanji && r.left_id == row.left_id && r.right_id == row.right_id
            });
            if let Some(j) = twin
                && group[i].cost < group[j].cost
            {
                let cheaper = group[i].cost;
                group[i].cost = group[j].cost;
                group[j].cost = cheaper;
            }
        }
    }
}

/// 表記が 月・日・つ で終わり、読みもその読み方で終わるか（もう2月、5日、2つ）
fn ends_with_counted_unit(row: &MozcRow) -> bool {
    COUNTED_UNITS.iter().any(|(surface, readings)| {
        row.surface.ends_with(surface) && readings.iter().any(|r| row.reading.ends_with(r))
    })
}

fn is_proper(ids: &IdTable, id: u16) -> bool {
    ids.name(id).starts_with(PROPER_NOUN_PREFIX)
}

/// 表記の中の算用数字の並びをすべて漢数字（十二）にする。数字がない、または直せない数（0、先頭が 0、上限を超える）があれば `None`
fn with_kanji_numerals(surface: &str) -> Option<String> {
    let mut out = String::with_capacity(surface.len());
    let mut rest = surface;
    let mut found = false;
    while let Some(start) = rest.find(|c: char| c.is_ascii_digit()) {
        let digits_end = rest[start..]
            .find(|c: char| !c.is_ascii_digit())
            .map_or(rest.len(), |len| start + len);
        out.push_str(&rest[..start]);
        out.push_str(&kanji_number(&rest[start..digits_end])?);
        rest = &rest[digits_end..];
        found = true;
    }
    out.push_str(rest);
    found.then_some(out)
}

fn kanji_number(digits: &str) -> Option<String> {
    let n: usize = digits.parse().ok()?;
    if digits.starts_with('0') || n > MAX_NUMBER {
        return None;
    }
    let (tens, ones) = (n / 10, n % 10);
    let mut s = String::new();
    if tens > 0 {
        // 十の前の一は書かない
        if tens > 1 {
            s.push_str(KANJI_DIGITS[tens]);
        }
        s.push_str(KANJI_TEN);
    }
    s.push_str(KANJI_DIGITS[ones]);
    Some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digits_become_kanji_numerals() {
        for (from, to) in [
            ("2月", Some("二月")),
            ("10日", Some("十日")),
            ("12月25日", Some("十二月二十五日")),
            ("あっという間に1月", Some("あっという間に一月")),
            ("99", Some("九十九")),
            ("二月", None),
            ("100日", None),
            ("0時", None),
            ("07", None),
            ("99999999999999999999999", None),
        ] {
            assert_eq!(with_kanji_numerals(from).as_deref(), to, "{from}");
        }
    }

    #[test]
    fn only_a_cheaper_digit_row_of_the_same_part_of_speech_is_swapped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("id.def");
        std::fs::write(
            &path,
            "0 BOS/EOS,*,*,*,*,*,*\n1 名詞,副詞可能,*,*,*,*,*\n2 名詞,固有名詞,地域,一般,*,*,*\n",
        )
        .unwrap();
        let ids = IdTable::read(&path).unwrap();
        let row = |reading: &str, surface: &str, id: u16, cost: i16| MozcRow {
            reading: reading.into(),
            left_id: id,
            right_id: id,
            cost,
            surface: surface.into(),
        };
        let mut rows = vec![
            row("きたいちじょう", "北1条", 2, 100),
            row("きたいちじょう", "北一条", 2, 200),
            row("にがつ", "2月", 1, 2775),
            row("にがつ", "二月", 1, 3275),
            row("さんがつのらいおん", "3月のライオン", 1, 5638),
            row("さんがつのらいおん", "三月のライオン", 1, 6138),
            row("こうさん", "高3", 1, 10),
            row("こうさん", "高三", 1, 20),
            row("むいか", "6日", 1, 4401),
            row("むいか", "六日", 1, 6399),
            row("ひとつ", "1つ", 1, 900),
            row("ひとつ", "一つ", 1, 800),
            row("ふつか", "2日", 1, 10),
            row("ふつか", "二日", 2, 20),
        ];
        prefer_kanji(&mut rows, &ids);
        let costs: Vec<i16> = rows.iter().map(|r| r.cost).collect();
        assert_eq!(
            costs,
            [
                100, 200, 3275, 2775, 5638, 6138, 10, 20, 6399, 4401, 900, 800, 10, 20
            ]
        );
    }
}
