//! 学習側と同じ整え方（ADR 0089 §8.2 の 1。子の中で呼ぶ。エンジンには入れない）。
//! 区間の外（LM 1 回の時間の外）で呼ぶ。
//!
//! かけるのは切る前の生の本文。学習データの left はすでに整えてあるので、もう一度かけない。

/// 左文脈に残すコードポイントの数（`ikari_resource::RERANKER_LEFT_CONTEXT_CHARS` と同じ。試験で照らす）
pub const LEFT_CHARS: usize = 40;

/// CRLF、CR、U+2028、U+2029 を改行にし、改行以外の制御文字（Cc）を消し、各行の頭の U+3000 を消す。
fn normalize_body(text: &str) -> String {
    let mut s = text.replace("\r\n", "\n");
    for b in ['\r', '\u{2028}', '\u{2029}'] {
        s = s.replace(b, "\n");
    }
    // char::is_control は一般カテゴリ Cc
    s.retain(|c| c == '\n' || !c.is_control());
    s.split('\n')
        .map(|line| line.trim_start_matches('\u{3000}'))
        .collect::<Vec<_>>()
        .join("\n")
}

/// 生の左文脈を整える。`normalize_body` のあと改行を除いてつなぎ、末尾の 40 コードポイントを取る。
pub fn normalize_left(raw: &str) -> String {
    let joined: String = normalize_body(raw).chars().filter(|&c| c != '\n').collect();
    let skip = joined.chars().count().saturating_sub(LEFT_CHARS);
    joined.chars().skip(skip).collect()
}

/// 読みを整える。ァ..ヶ を 0x60 引いてひらがなに、ヽ を ゝ に、ヾ を ゞ にする。ほかはそのまま。
pub fn normalize_reading(r: &str) -> String {
    r.chars()
        .map(|c| match c {
            '\u{30A1}'..='\u{30F6}' => char::from_u32(u32::from(c) - 0x60).unwrap_or(c),
            'ヽ' => 'ゝ',
            'ヾ' => 'ゞ',
            _ => c,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_left_context_is_cleaned_joined_and_cut_to_the_last_40_chars() {
        assert_eq!(
            normalize_left("今日は\r\n\u{3000}会議で\u{7}す"),
            "今日は会議です"
        );
        assert_eq!(normalize_left("a\rb\u{2028}c\u{2029}d"), "abcd");
        // 行頭以外の全角の空白は残す
        assert_eq!(normalize_left("あ\u{3000}い"), "あ\u{3000}い");
        let long: String = "あいうえお".repeat(10);
        let got = normalize_left(&long);
        assert_eq!(got.chars().count(), LEFT_CHARS);
        assert!(long.ends_with(&got));
        assert_eq!(normalize_left(""), "");
    }

    #[test]
    fn the_reading_becomes_hiragana() {
        assert_eq!(normalize_reading("カンジヴァヵヶ"), "かんじゔぁゕゖ");
        assert_eq!(normalize_reading("ヽヾ"), "ゝゞ");
        // 長音、ひらがな、記号はそのまま
        assert_eq!(normalize_reading("ラーメンと、x"), "らーめんと、x");
    }
}
