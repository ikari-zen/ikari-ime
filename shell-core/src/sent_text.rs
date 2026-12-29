//! ソフトが送った文字（漢直のソフトなど。`KeyInput::sent_text`）を、読みに入れるかの判定（ADR 0095 §3。#891）。
//!
//! 読みに入れるのは漢字だけ。かな、英字、記号、絵文字は、定型文を送るソフトなどの出力を変えないよう、素通しにする。

/// 漢字か。Unicode の Script=Han（々・〇、部首、互換漢字、拡張を含む）と 〆。ヶ・ヵ・ゑ・ゐ はかな（ADR 0095 §3）。
///
/// 面 2 と面 3 は漢字のための面なので、まだ割り当てのない位置も含める（拡張が増えても直さずに済む）。
pub fn is_kanji(c: char) -> bool {
    matches!(c,
        '\u{2E80}'..='\u{2FD5}' // 部首
        | '\u{3005}'..='\u{3007}' // 々〆〇
        | '\u{3021}'..='\u{3029}' // 蘇州数字
        | '\u{3038}'..='\u{303B}' // 蘇州数字の十・廿・卅、〻
        | '\u{3400}'..='\u{4DBF}'
        | '\u{4E00}'..='\u{9FFF}'
        | '\u{F900}'..='\u{FAFF}'
        | '\u{20000}'..='\u{3FFFD}'
    )
}

/// 異体字セレクタ。前の漢字と 1 単位（ADR 0095 §3）
fn is_variation_selector(c: char) -> bool {
    matches!(c, '\u{FE00}'..='\u{FE0F}' | '\u{E0100}'..='\u{E01EF}')
}

/// 送られた `text` は漢字だけか。異体字セレクタは、漢字の直後だけ認める。`before` は、いま打っている読みの表示
/// （セレクタだけが別に届いたときに、前の漢字を見る。なければ空）。
pub fn is_kanji_text(text: &str, before: &str) -> bool {
    let mut previous = before.chars().next_back();
    let mut found = false;
    for c in text.chars() {
        let accepted = is_kanji(c) || (is_variation_selector(c) && previous.is_some_and(is_kanji));
        if !accepted {
            return false;
        }
        previous = Some(c);
        found = true;
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kanji_includes_extensions_and_the_marks_of_the_adr() {
        for c in "漢々〇〆〻㐂﨑𠮷𩸽\u{2EBF0}\u{31350}".chars() {
            assert!(is_kanji(c), "U+{:04X}", u32::from(c));
        }
    }

    #[test]
    fn kana_ascii_symbols_and_emoji_are_not_kanji() {
        for c in "kaK1 かカヶヵゑゐー、。「」～〒：😀\u{FE0F}\r".chars() {
            assert!(!is_kanji(c), "U+{:04X}", u32::from(c));
        }
    }

    #[test]
    fn text_must_be_all_kanji() {
        assert!(is_kanji_text("漢", ""));
        assert!(is_kanji_text("漢字", ""));
        assert!(!is_kanji_text("", "漢"));
        assert!(!is_kanji_text("本や", ""));
        assert!(!is_kanji_text("k", "漢"));
    }

    #[test]
    fn variation_selector_belongs_to_the_kanji_before_it() {
        assert!(is_kanji_text("葛\u{E0100}", ""));
        assert!(is_kanji_text("\u{E0100}", "か葛"));
        assert!(!is_kanji_text("\u{E0100}", "か"));
        assert!(!is_kanji_text("\u{E0100}", ""));
    }
}
