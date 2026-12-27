//! 辞書の行から、活用形ごとの「語尾の変換規則」を投票で導く。
//!
//! 入力は、ある活用型の基本形の行（読み, 表記）の集合と、別の活用形の行の集合。活用形の行ごとに、基本形の行と語幹が共通になる
//! 切り方（読みの末尾 `remove_r` を外して `add_r` を足し、表記の末尾 `remove_s` を外して `add_s` を足す）をすべて数え、
//! 票の多い規則を使う。読みと表記は別々に切る（`来` の読みは形ごとに変わるが、表記の語幹は変わらない）。
//! 同じ票なら、かな以外の文字を外す・足す数が少ない規則、次に外す文字が少ない規則を取る（一段の `食べ` -> `食べる` は、語幹 `食` に
//! `べる` を足す規則と同じ票になる）。語幹の末尾を足しただけの規則（`べ`->`べる` は `` -> `る` の言い換え）は、短い規則が
//! あれば捨てる。
//!
//! 五段は語尾が行ごとに固定なので、投票でなく表（`godan_candidates`）で作る。語幹が空になる `サ変・スル` の `し`・`せ` なども固定（`suru_dictionary_form`）。

use std::collections::{HashMap, HashSet};

/// 切る長さの上限（文字数）。活用語尾は最大でも 3〜4 文字（`行って` -> `行く` で読みの 2 文字）
const MAX_AFFIX_CHARS: usize = 4;
/// 票が最多の規則の何分の 1 未満の規則は捨てる
const MIN_VOTE_DIVISOR: usize = 1000;
/// 残す規則の数の上限
const MAX_RULES: usize = 200;
/// 最初に適用できる規則の票のこの分の 1 未満の規則は、候補にしない（偶然の一致）
const WEAK_DIVISOR: usize = 50;
/// 規則に必要な最低の票数（行の少ない活用形を除く）
const MIN_VOTES: usize = 3;
/// この行数以下の活用形は、1 票の規則も認める
const SMALL_FORM_ROWS: usize = 3;

/// 語尾の変換規則
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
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
    #[cfg(test)]
    pub fn candidates<'s>(
        &'s self,
        reading: &'s str,
        surface: &'s str,
    ) -> impl Iterator<Item = (String, String)> + 's {
        self.rules
            .iter()
            .filter_map(move |(rule, _)| rule.apply(reading, surface))
    }

    /// 適用できる規則の候補を票の多い順に返す。あわせて、先頭から何個が「強い」か（最初に適用できる規則の票の
    /// `1 / divisor` 以上の規則のもの）。票の少ない規則は偶然の一致のことが多く、複数の候補をコストで選ぶときに混ぜると誤る
    pub fn candidates_with_strength(
        &self,
        reading: &str,
        surface: &str,
        divisor: usize,
    ) -> (Vec<(String, String)>, usize) {
        let mut top = None;
        let mut strong = 0;
        let mut out = Vec::new();
        for (rule, votes) in &self.rules {
            let Some(base) = rule.apply(reading, surface) else {
                continue;
            };
            let top = *top.get_or_insert(*votes);
            if votes * WEAK_DIVISOR < top {
                break;
            }
            if votes * divisor >= top {
                strong = out.len() + 1;
            }
            out.push(base);
        }
        (out, strong)
    }
}

type Pair<'a> = (&'a str, &'a str);

/// 基本形の行の（読み, 表記）を、語幹の組から引けるようにしたもの
pub struct BaseIndex<'a> {
    /// 語幹の組 -> 基本形の語尾の組
    stems: HashMap<Pair<'a>, Vec<Pair<'a>>>,
    /// 基本形の行の（読み, 表記）-> コスト（同じ組が複数あれば最小）
    words: HashMap<Pair<'a>, i16>,
}

impl<'a> BaseIndex<'a> {
    /// コストを持たない（0 とみなす）基本形の行から作る
    #[cfg(test)]
    pub fn new(base: &[Pair<'a>]) -> Self {
        Self::with_costs(base.iter().map(|&pair| (pair, 0)).collect())
    }

    pub fn with_costs(words: HashMap<Pair<'a>, i16>) -> Self {
        let mut stems: HashMap<Pair<'a>, Vec<Pair<'a>>> = HashMap::new();
        let mut keys: Vec<Pair<'a>> = words.keys().copied().collect();
        keys.sort_unstable();
        for (reading, surface) in keys {
            for (stem, add) in splits(reading, surface) {
                stems.entry(stem).or_default().push(add);
            }
        }
        Self { stems, words }
    }

    pub fn contains(&self, reading: &str, surface: &str) -> bool {
        self.words.contains_key(&(reading, surface))
    }

    /// 基本形の行のコスト（最小）。行が無ければ `None`
    pub fn cost(&self, reading: &str, surface: &str) -> Option<i16> {
        self.words.get(&(reading, surface)).copied()
    }
}

/// `base`（基本形の行）を手がかりに、`forms`（ある活用形の行の（読み, 表記））の規則を導く
pub fn learn(base: &BaseIndex<'_>, forms: &[Pair<'_>]) -> RuleSet {
    let index = &base.stems;
    type RuleKey<'a> = (&'a str, &'a str, &'a str, &'a str);
    let mut votes: HashMap<RuleKey<'_>, usize> = HashMap::new();
    let mut seen: HashSet<RuleKey<'_>> = HashSet::new();
    for &(reading, surface) in forms {
        seen.clear();
        for (stem, remove) in splits(reading, surface) {
            let Some(adds) = index.get(&stem) else {
                continue;
            };
            for &(add_reading, add_surface) in adds {
                let key = (remove.0, add_reading, remove.1, add_surface);
                seen.insert(key);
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
    // 語尾の規則は、かな以外を外したり足したりしない（漢字を別の語に替える規則は偶然の一致）
    ranked.retain(|(rule, _)| rule.non_kana() == 0);
    drop_redundant(&mut ranked);
    let top = ranked.first().map_or(0, |(_, n)| *n);
    // 1 票だけの規則は偶然の一致のことが多い。行が少ない活用形（`サ変` の 1〜2 行など）だけは 1 票を認める
    let min_votes = if forms.len() <= SMALL_FORM_ROWS {
        1
    } else {
        MIN_VOTES
    };
    ranked.retain(|(_, n)| *n * MIN_VOTE_DIVISOR >= top && *n >= min_votes);
    ranked.truncate(MAX_RULES);
    RuleSet { rules: ranked }
}

/// 語幹の末尾の文字を足しただけの規則（読みも表記も、外す語尾と足す語尾が同じ文字で始まる）を、その文字を除いた規則が
/// あれば捨てる
fn drop_redundant(ranked: &mut Vec<(Rule, usize)>) {
    fn reduce<'a>(remove: &'a str, add: &'a str) -> (&'a str, &'a str) {
        let (mut remove, mut add) = (remove, add);
        while let (Some(r), Some(a)) = (remove.chars().next(), add.chars().next()) {
            if r != a {
                break;
            }
            remove = &remove[r.len_utf8()..];
            add = &add[a.len_utf8()..];
        }
        (remove, add)
    }
    let all: HashSet<Rule> = ranked.iter().map(|(r, _)| r.clone()).collect();
    ranked.retain(|(rule, _)| {
        let (rr, ar) = reduce(&rule.remove_reading, &rule.add_reading);
        let (rs, a_s) = reduce(&rule.remove_surface, &rule.add_surface);
        let reduced = Rule {
            remove_reading: rr.to_owned(),
            add_reading: ar.to_owned(),
            remove_surface: rs.to_owned(),
            add_surface: a_s.to_owned(),
        };
        reduced == *rule || !all.contains(&reduced)
    });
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

/// 五段の語尾の表。基本形の語尾（く ぐ す つ ぬ ぶ む る う の順）ごとの、活用形ごとの語尾
const GODAN_BASE_ENDINGS: [char; 9] = ['く', 'ぐ', 'す', 'つ', 'ぬ', 'ぶ', 'む', 'る', 'う'];
const GODAN_FORMS: [(&str, [&str; 9]); 7] = [
    (
        "未然形",
        ["か", "が", "さ", "た", "な", "ば", "ま", "ら", "わ"],
    ),
    (
        "未然ウ接続",
        ["こ", "ご", "そ", "と", "の", "ぼ", "も", "ろ", "お"],
    ),
    (
        "連用形",
        ["き", "ぎ", "し", "ち", "に", "び", "み", "り", "い"],
    ),
    (
        "仮定形",
        ["け", "げ", "せ", "て", "ね", "べ", "め", "れ", "え"],
    ),
    (
        "命令ｅ",
        ["け", "げ", "せ", "て", "ね", "べ", "め", "れ", "え"],
    ),
    (
        "仮定縮約１",
        [
            "きゃ", "ぎゃ", "しゃ", "ちゃ", "にゃ", "びゃ", "みゃ", "りゃ", "いゃ",
        ],
    ),
    (
        "連用タ接続",
        ["い", "い", "し", "っ", "ん", "ん", "ん", "っ", "っ"],
    ),
];
/// 表の外の語尾（`行く` の `行っ`、`乞う` の `乞う`、`ください` の `い`）。（活用形, 語尾, 基本形の語尾）
const GODAN_EXTRA: [(&str, &str, char); 4] = [
    ("連用タ接続", "っ", 'く'),
    ("連用タ接続", "う", 'う'),
    ("連用形", "い", 'る'),
    ("命令ｅ", "い", 'る'),
];

/// 五段の活用形の行から、基本形の（読み, 表記）の候補を作る。表にない活用形は `None`（空の列ではない）。
/// 候補は `nominal`（活用型の行の基本形の語尾。`五段動詞` は `None`）のものを先にする。
pub fn godan_candidates(
    form: &str,
    nominal: Option<char>,
    reading: &str,
    surface: &str,
) -> Option<Vec<(String, String)>> {
    let (_, tails) = GODAN_FORMS.iter().find(|(name, _)| *name == form)?;
    let mut options: Vec<(&str, char)> = GODAN_BASE_ENDINGS
        .iter()
        .zip(tails)
        .map(|(&base, &tail)| (tail, base))
        .collect();
    options.extend(
        GODAN_EXTRA
            .iter()
            .filter(|(name, _, _)| *name == form)
            .map(|&(_, tail, base)| (tail, base)),
    );
    options.sort_by_key(|&(_, base)| Some(base) != nominal);
    let mut out = Vec::new();
    for (tail, base) in options {
        let (Some(r), Some(s)) = (reading.strip_suffix(tail), surface.strip_suffix(tail)) else {
            continue;
        };
        let candidate = (format!("{r}{base}"), format!("{s}{base}"));
        if !out.contains(&candidate) {
            out.push(candidate);
        }
    }
    Some(out)
}

/// 基本形の候補 `candidate` を作るために、`reading` `surface` から外した文字数（共通の先頭を除いた分）
pub fn removed_chars(reading: &str, surface: &str, candidate: &(String, String)) -> usize {
    let common = |a: &str, b: &str| a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count();
    (reading.chars().count() - common(reading, &candidate.0))
        + (surface.chars().count() - common(surface, &candidate.1))
}

/// `サ変・スル` の語幹が空になる形（`し` `せ` `しろ` `すれ` など）の辞書形。表記がこの形のかなのときだけ `する`。
/// 規則では読みも表記も語幹が空になり、導けない。
pub fn suru_dictionary_form(surface: &str) -> Option<&'static str> {
    const FORMS: [&str; 11] = [
        "し",
        "さ",
        "せ",
        "しろ",
        "せよ",
        "せい",
        "しよ",
        "しょ",
        "すれ",
        "すん",
        "すりゃ",
    ];
    FORMS.contains(&surface).then_some("する")
}

/// `カ変` の `やって来` `やって来い` `やって来よ`（読みが `やってき` `やってこい` `やってこよ` で、規則では導けない）の
/// 辞書形（読み, 表記）
pub fn kuru_dictionary_form(surface: &str) -> Option<(&'static str, &'static str)> {
    ["やって来", "やって来い", "やって来よ"]
        .contains(&surface)
        .then_some(("やってくる", "やって来る"))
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
            rules.candidates("かけ", "掛け").next(),
            Some(("かける".into(), "掛ける".into()))
        );
    }

    #[test]
    fn learns_godan_endings_and_the_kuru_reading() {
        let base = [("かく", "書く"), ("きく", "聞く"), ("くる", "来る")];
        let forms = [("かき", "書き"), ("きき", "聞き"), ("き", "来")];
        let rules = learn(&BaseIndex::new(&base), &forms);
        assert_eq!(
            rules.candidates("あるき", "歩き").next(),
            Some(("あるく".into(), "歩く".into()))
        );
        assert_eq!(
            rules.candidates("き", "来").next(),
            Some(("くる".into(), "来る".into()))
        );
    }

    #[test]
    fn keeps_more_than_forty_distinct_rules_and_drops_stem_extensions() {
        // 60 通りの語尾の対応（各 3 語）と、一段のような語幹の末尾を足しただけの規則
        let kana = |i: u32| char::from_u32(0x3042 + 2 * i).unwrap();
        let mut owned: Vec<(String, String, String, String)> = Vec::new();
        for i in 0..60 {
            for stem in ["あ", "い", "う"] {
                let (c, d) = (kana(i), char::from_u32(kana(i) as u32 + 1).unwrap());
                owned.push((
                    format!("{stem}{c}"),
                    format!("{stem}{c}"),
                    format!("{stem}{d}"),
                    format!("{stem}{d}"),
                ));
            }
        }
        let base: Vec<(&str, &str)> = owned.iter().map(|o| (o.2.as_str(), o.3.as_str())).collect();
        let forms: Vec<(&str, &str)> = owned.iter().map(|o| (o.0.as_str(), o.1.as_str())).collect();
        let rules = learn(&BaseIndex::new(&base), &forms);
        assert!(rules.rules.len() >= 60, "{}", rules.rules.len());

        let base = [("たべる", "食べる"), ("みる", "見る")];
        let forms = [("たべ", "食べ"), ("み", "見")];
        let rules = learn(&BaseIndex::new(&base), &forms);
        assert!(
            rules
                .rules
                .iter()
                .all(|(r, _)| r.remove_reading.is_empty() && r.remove_surface.is_empty()),
            "{:?}",
            rules.rules
        );
    }

    #[test]
    fn godan_table_resolves_each_row_by_its_ending() {
        let first = |form, nominal, r, s| {
            godan_candidates(form, nominal, r, s)
                .unwrap()
                .into_iter()
                .next()
        };
        assert_eq!(
            first("仮定形", None, "しね", "死ね"),
            Some(("しぬ".into(), "死ぬ".into()))
        );
        assert_eq!(
            first("未然形", None, "しな", "死な"),
            Some(("しぬ".into(), "死ぬ".into()))
        );
        assert_eq!(
            first("連用タ接続", Some('う'), "いいはなっ", "言い放っ"),
            Some(("いいはなう".into(), "言い放う".into()))
        );
        // 語尾が同じ `っ` でも、型の語尾を先に出す。実在確認は呼び出し側
        let all = godan_candidates("連用タ接続", None, "いいはなっ", "言い放っ").unwrap();
        assert!(all.contains(&("いいはなつ".into(), "言い放つ".into())));
        assert!(godan_candidates("体言接続特殊", None, "かん", "書ん").is_none());
        assert_eq!(suru_dictionary_form("しろ"), Some("する"));
        assert_eq!(suru_dictionary_form("書く"), None);
    }
}
