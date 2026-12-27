//! 辞書の行から、活用形ごとの「語尾の変換規則」を投票で導く。
//!
//! 入力は、ある活用型の基本形の行（読み, 表記）の集合と、別の活用形の行の集合。活用形の行ごとに、基本形の行と語幹が共通になる
//! 切り方（読みの末尾 `remove_r` を外して `add_r` を足し、表記の末尾 `remove_s` を外して `add_s` を足す）をすべて数え、
//! 票の多い規則を使う。読みと表記は別々に切る（`来` の読みは形ごとに変わるが、表記の語幹は変わらない）。
//! 同じ票なら、外す文字が少ない規則を取る（一段の `食べ` -> `食べる` は、語幹 `食` に `べる` を足す規則と同じ票になる）。

use std::collections::{HashMap, HashSet};

/// 切る長さの上限（文字数）。活用語尾は最大でも 3〜4 文字（`行って` -> `行く` で読みの 2 文字）
const MAX_AFFIX_CHARS: usize = 4;
/// 票が最多の規則の何分の 1 未満の規則は捨てる
const MIN_VOTE_DIVISOR: usize = 1000;
/// 残す規則の数の上限
const MAX_RULES: usize = 40;

/// 語尾の変換規則
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub remove_reading: String,
    pub add_reading: String,
    pub remove_surface: String,
    pub add_surface: String,
}

impl Rule {
    /// 読みの末尾と表記の末尾が外す語尾に一致するときだけ、基本形の（読み, 表記）を返す
    pub fn apply(&self, reading: &str, surface: &str) -> Option<(String, String)> {
        let reading_stem = reading.strip_suffix(self.remove_reading.as_str())?;
        let surface_stem = surface.strip_suffix(self.remove_surface.as_str())?;
        Some((
            format!("{reading_stem}{}", self.add_reading),
            format!("{surface_stem}{}", self.add_surface),
        ))
    }

    /// 外す・足す表記の、かなでない文字の数（語尾は普通かなだけ。漢字を外したり足したりする規則は偶然の一致のことが多い）
    fn non_kana(&self) -> usize {
        let is_kana = |c: char| matches!(c, '\u{3040}'..='\u{30ff}');
        self.remove_surface
            .chars()
            .chain(self.add_surface.chars())
            .filter(|&c| !is_kana(c))
            .count()
    }

    fn strip_len(&self) -> (usize, usize) {
        (
            self.remove_reading.chars().count() + self.remove_surface.chars().count(),
            self.add_reading.chars().count() + self.add_surface.chars().count(),
        )
    }
}

/// 票の多い順の規則
#[derive(Debug, Clone, Default)]
pub struct RuleSet {
    pub rules: Vec<(Rule, usize)>,
}

impl RuleSet {
    /// 適用できる規則を票の多い順に、基本形の（読み, 表記）にして返す
    pub fn candidates<'s>(
        &'s self,
        reading: &'s str,
        surface: &'s str,
    ) -> impl Iterator<Item = (String, String)> + 's {
        self.rules
            .iter()
            .filter_map(move |(rule, _)| rule.apply(reading, surface))
    }

    /// 最も票の多い、適用できる規則で基本形を作る。規則が無い、または適用できる規則が無ければ `None`
    pub fn apply(&self, reading: &str, surface: &str) -> Option<(String, String)> {
        self.rules
            .iter()
            .find_map(|(rule, _)| rule.apply(reading, surface))
    }
}

type Pair<'a> = (&'a str, &'a str);

/// 基本形の行の（読み, 表記）を、語幹の組から引けるようにしたもの
pub struct BaseIndex<'a> {
    /// 語幹の組 -> 基本形の語尾の組
    stems: HashMap<Pair<'a>, Vec<Pair<'a>>>,
    words: HashSet<Pair<'a>>,
}

impl<'a> BaseIndex<'a> {
    pub fn new(base: &[Pair<'a>]) -> Self {
        let mut stems: HashMap<Pair<'a>, Vec<Pair<'a>>> = HashMap::new();
        for &(reading, surface) in base {
            for (stem, add) in splits(reading, surface) {
                stems.entry(stem).or_default().push(add);
            }
        }
        Self {
            stems,
            words: base.iter().copied().collect(),
        }
    }

    pub fn contains(&self, reading: &str, surface: &str) -> bool {
        self.words.contains(&(reading, surface))
    }
}

/// `base`（基本形の行）を手がかりに、`forms`（ある活用形の行の（読み, 表記））の規則を導く
pub fn learn(base: &BaseIndex<'_>, forms: &[Pair<'_>]) -> RuleSet {
    let index = &base.stems;
    type RuleKey<'a> = (&'a str, &'a str, &'a str, &'a str);
    let mut votes: HashMap<RuleKey<'_>, usize> = HashMap::new();
    let mut seen: Vec<RuleKey<'_>> = Vec::new();
    for &(reading, surface) in forms {
        seen.clear();
        for (stem, remove) in splits(reading, surface) {
            let Some(adds) = index.get(&stem) else {
                continue;
            };
            for &(add_reading, add_surface) in adds {
                let key = (remove.0, add_reading, remove.1, add_surface);
                if !seen.contains(&key) {
                    seen.push(key);
                }
            }
        }
        for &key in &seen {
            *votes.entry(key).or_insert(0) += 1;
        }
    }

    let mut ranked: Vec<(Rule, usize)> = votes
        .into_iter()
        .map(|((rr, ar, rs, a_s), n)| {
            (
                Rule {
                    remove_reading: rr.to_owned(),
                    add_reading: ar.to_owned(),
                    remove_surface: rs.to_owned(),
                    add_surface: a_s.to_owned(),
                },
                n,
            )
        })
        .collect();
    ranked.sort_by(|(a, na), (b, nb)| {
        nb.cmp(na)
            .then_with(|| a.non_kana().cmp(&b.non_kana()))
            .then_with(|| a.strip_len().cmp(&b.strip_len()))
            .then_with(|| {
                (
                    &a.remove_reading,
                    &a.add_reading,
                    &a.remove_surface,
                    &a.add_surface,
                )
                    .cmp(&(
                        &b.remove_reading,
                        &b.add_reading,
                        &b.remove_surface,
                        &b.add_surface,
                    ))
            })
    });
    let top = ranked.first().map_or(0, |(_, n)| *n);
    ranked.retain(|(_, n)| *n * MIN_VOTE_DIVISOR >= top);
    ranked.truncate(MAX_RULES);
    RuleSet { rules: ranked }
}

/// 読みと表記を、末尾の `(読み k 文字, 表記 j 文字)` を切り分ける全部の方法に分ける。
/// 返す値は（語幹の組, 切った末尾の組）
fn splits<'a>(reading: &'a str, surface: &'a str) -> Vec<(Pair<'a>, Pair<'a>)> {
    let reading_cuts = tail_cuts(reading);
    let surface_cuts = tail_cuts(surface);
    let mut out = Vec::new();
    for &(rs, rt) in &reading_cuts {
        for &(ss, st) in &surface_cuts {
            // 読みも表記も語幹が空になる切り方は、どの短い語とも一致してしまうので使わない
            if rs.is_empty() && ss.is_empty() {
                continue;
            }
            out.push(((rs, ss), (rt, st)));
        }
    }
    out
}

/// 末尾を 0〜`MAX_AFFIX_CHARS` 文字切ったときの（語幹, 末尾）
fn tail_cuts(text: &str) -> Vec<Pair<'_>> {
    let mut offsets: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    offsets.push(text.len());
    let chars = offsets.len() - 1;
    (0..=MAX_AFFIX_CHARS.min(chars))
        .map(|k| text.split_at(offsets[chars - k]))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn learns_ichidan_with_no_cut() {
        let base = [("たべる", "食べる"), ("みる", "見る"), ("おきる", "起きる")];
        let forms = [("たべ", "食べ"), ("み", "見"), ("おき", "起き")];
        let rules = learn(&BaseIndex::new(&base), &forms);
        assert_eq!(
            rules.apply("かけ", "掛け"),
            Some(("かける".into(), "掛ける".into()))
        );
    }

    #[test]
    fn learns_godan_endings_and_the_kuru_reading() {
        let base = [("かく", "書く"), ("きく", "聞く"), ("くる", "来る")];
        let forms = [("かき", "書き"), ("きき", "聞き"), ("き", "来")];
        let rules = learn(&BaseIndex::new(&base), &forms);
        assert_eq!(
            rules.apply("あるき", "歩き"),
            Some(("あるく".into(), "歩く".into()))
        );
        assert_eq!(
            rules.apply("き", "来"),
            Some(("くる".into(), "来る".into()))
        );
    }
}
