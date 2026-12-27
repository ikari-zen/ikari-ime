//! 町字マスターの行のうち、表記に、読みに無い語が付いているもの（`春光町番外地`/しゅんこうちょう）を見つける。
//!
//! 入力に忠実であるため、Mozc に足す町名と、その町名の住所の連なりから除く。規則は町名の書き方だけを前提にした粗いもので、
//! 熟字訓（七五三/しめ）を巻き込むので、Mozc が持つ語には当てない。

/// 表記にあれば、読みにもなければならない語（表記, 読み）
const TERMS: [(&str, &str); 5] = [
    ("不明", "ふめい"),
    ("番外地", "ばんがいち"),
    ("番地", "ばんち"),
    ("国有", "こくゆう"),
    ("官有", "かんゆう"),
];

const CHO: char = '町';
/// 語の途中の「町」の読み
const CHO_READINGS: [&str; 5] = ["ちょう", "まち", "じょう", "ぢょう", "ちよう"];

const TORI_SUFFIXES: [&str; 2] = ["通", "通り"];
/// 「通」で終わる町名の読みの終わり（町字マスターにあるもの）。`とう` は入れない: 中通/なかとう が落ちるが、入れると
/// 港東通/こうとう のように「通」の読みが無い行が通る
const TORI_READINGS: [&str; 14] = [
    "とおり",
    "どおり",
    "とうり",
    "どうり",
    "づうり",
    "ずうり",
    "とおし",
    "どおし",
    "とうし",
    "どうし",
    "つう",
    "づう",
    "づい",
    "よう",
];

/// 1 字で 1 音に数えないかな
const SMALL_KANA: [char; 9] = ['ぁ', 'ぃ', 'ぅ', 'ぇ', 'ぉ', 'ゃ', 'ゅ', 'ょ', 'ゎ'];

/// 上の規則に当たらないが、目で見て、表記の終わりか始めの語が読みに無いと分かった行（読み, 表記）
const ROWS: [(&str, &str); 4] = [
    ("くりこまいなやしき", "栗駒稲屋敷上清水田"),
    ("わがちょういわさきしんでんあさひ", "和賀町岩崎新田旭ヶ丘"),
    ("すぎのさわ", "杉ノ沢山"),
    ("どうがさわ", "上堂ヶ沢"),
];

/// 町名の表記に、読み（ひらがな）に無い語があるか
pub(super) fn has_unread_word(reading: &str, surface: &str) -> bool {
    lacks_term_reading(reading, surface)
        || han_count(surface) > sound_count(reading)
        || lacks_cho_or_tail(reading, surface)
        || lacks_tori(reading, surface)
        || ROWS.contains(&(reading, surface))
}

/// `TERMS` の語が、表記にあって読みに無いか。住所の連なりにもそのまま当てられる
pub(super) fn lacks_term_reading(reading: &str, surface: &str) -> bool {
    TERMS
        .iter()
        .any(|(term, sound)| surface.contains(term) && !reading.contains(sound))
}

/// 漢字は 1 字に 1 音以上ある。漢字の数が音の数より多ければ、読みの無い漢字がある（栗駒片子沢新西原/かたござわ）
fn han_count(surface: &str) -> usize {
    surface
        .chars()
        .filter(|&c| crate::policy::is_han(c) || c == '々')
        .count()
}

fn sound_count(reading: &str) -> usize {
    reading.chars().filter(|c| !SMALL_KANA.contains(c)).count()
}

/// 途中に「町」がある表記（`安積町成田`）で、読みに「町」が無い（あさかなりた）か、「町」のあとの読みが無い
/// （西坂部町山之平/にしさかべちょう）か
fn lacks_cho_or_tail(reading: &str, surface: &str) -> bool {
    let has_inner_cho = surface
        .char_indices()
        .any(|(i, c)| c == CHO && i + c.len_utf8() < surface.len());
    has_inner_cho
        && CHO_READINGS
            .iter()
            .filter_map(|cho| reading.find(cho).map(|i| i + cho.len()))
            .min()
            .is_none_or(|end| end == reading.len())
}

fn lacks_tori(reading: &str, surface: &str) -> bool {
    TORI_SUFFIXES.iter().any(|s| surface.ends_with(s))
        && !TORI_READINGS.iter().any(|r| reading.ends_with(r))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_words_that_the_reading_lacks() {
        for (reading, surface, expected) in [
            // 読みの無い語
            ("つくであわら", "作手荒原不明", true),
            ("しゅんこうちょう", "春光町番外地", true),
            ("たけしま", "竹島官有無番地", true),
            ("かつしちょう", "甲子町上小川大松倉国有林内", true),
            (
                "あいおいちょうかんゆうちむばんち",
                "相生町官有地無番地",
                false,
            ),
            // 漢字の数が音の数を超える
            ("かたござわ", "栗駒片子沢新西原", true),
            ("かめ", "片瀬目白山", true),
            ("びるわ", "美留和砂湯", true),
            ("いおくぼ", "五百久保", false),
            ("たたらげし", "多々羅下司", false),
            // 途中の町
            ("あさかなりた", "安積町成田", true),
            ("にしさかべちょう", "西坂部町山之平", true),
            ("くろかみちょう", "黒神町枦ノ木ヶ谷", true),
            ("あまがせまちほんじょう", "天瀬町本城", false),
            ("こくふちょうちょう", "国府町庁", false),
            ("ぜまんぢょうちょう", "千万町町", false),
            ("まちやしき", "町屋敷", false),
            ("きくいちょう", "喜久井町", false),
            // 通
            ("やちよ", "八千代通", true),
            ("こうとう", "港東通", true),
            ("いなばじほん", "稲葉地本通", true),
            ("やちよどおり", "八千代通", false),
            ("きりとうし", "切通", false),
            ("やつおまちにしじんづう", "八尾町西神通", false),
            ("くりこまいなやしき", "栗駒稲屋敷上清水田", true),
        ] {
            assert_eq!(has_unread_word(reading, surface), expected, "{surface}");
        }
    }
}
