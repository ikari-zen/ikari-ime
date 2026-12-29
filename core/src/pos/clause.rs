//! 語の並びを文節にまとめる規則（ADR 0006 §2.2）。品詞の体系によらない。

/// 語が文節の中でどう振る舞うか（ADR 0006 §2.2 の表）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SegmentRole {
    /// 助詞、助動詞、接尾辞、補助記号。左の文節に付ける
    Attach,
    /// 品詞2 が 非自立可能 の名詞・動詞・形容詞。Sudachi は「行く」「切る」「ある」「いい」のような普通の用言も
    /// この品詞にしている（補助動詞の用法と同じ項目）ので、品詞だけでは補助かどうか決められない。
    /// 左の語が `ClauseWord::closes_phrase`（格助詞などで言い切った形）なら新しい文節を始め、そうでなければ左の文節に付ける
    Dependent,
    /// 名詞（非自立可能を除く）と未知語。左の文節の最後の語が名詞・接頭辞・接尾辞（名詞的）なら付け、そうでなければ新しい文節を始める
    Compound,
    /// 接頭辞。新しい文節を始め、次の語はその文節に付ける
    Prefix,
    /// 動詞、形容詞、形状詞、副詞、連体詞、接続詞、感動詞、代名詞、記号（補助記号以外）。新しい文節を始める。直前が接頭辞なら付ける
    Start,
}

/// 文節の区切りの規則に必要な、語ごとの情報
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClauseWord {
    pub role: SegmentRole,
    /// `joins_following_noun`
    pub joins_following_noun: bool,
    /// `closes_phrase`
    pub closes_phrase: bool,
    /// `PosAttr::is_te_conjunction`（接続助詞の「て」「で」そのもの。ADR 0096 §3.5）
    pub te_conjunction: bool,
    /// `PosAttr::is_predicate`（動詞・形容詞。ADR 0096 §3.5）
    pub predicate: bool,
}

/// 語の並びを文節にまとめる（ADR 0006 §2.2）。`true` の位置が新しい文節の先頭。最初の語は必ず先頭。
pub fn clause_starts(words: &[ClauseWord]) -> Vec<bool> {
    let mut starts = Vec::with_capacity(words.len());
    let mut prev: Option<ClauseWord> = None;
    // 先頭の語が付属語（読みが助詞から始まる「をしよう」）なら、それだけの文節にはしない
    let mut leading_attached = false;
    for word in words {
        let starts_here = match (prev, word.role) {
            (None, _) => true,
            (Some(_), SegmentRole::Dependent) if leading_attached => false,
            (Some(_), SegmentRole::Attach) => false,
            // 「て」のあとの補助の用言は新しい文節にする（ADR 0096 §3.5）。名詞（こと など）は付けたまま
            (Some(p), SegmentRole::Dependent) => {
                p.closes_phrase || (p.te_conjunction && word.predicate)
            }
            (Some(_), SegmentRole::Prefix) => true,
            (Some(p), SegmentRole::Start) => p.role != SegmentRole::Prefix,
            (Some(p), SegmentRole::Compound) => !p.joins_following_noun,
        };
        leading_attached =
            prev.is_none() && matches!(word.role, SegmentRole::Attach | SegmentRole::Dependent);
        starts.push(starts_here);
        prev = Some(*word);
    }
    starts
}
