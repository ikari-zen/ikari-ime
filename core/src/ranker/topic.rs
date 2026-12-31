//! 話題スコア（chiVe。ADR 0002 §13.1）。
//!
//! 解析窓の内容語のベクトルを、新しいものほど重くして平均した「文脈ベクトル」を作り、
//! 候補の内容語セグメントのベクトルとのコサイン類似度で加点する。

use std::collections::BTreeMap;
use std::sync::Arc;

use super::common::{apply_bonus, content_segments, segment_lemma};
use super::config::ScopedKv;
use super::names;
use super::{RankInput, Ranker, RankerConfigError};
use crate::candidate::{Candidate, Segment};
use crate::vectors::WordVectors;

const CONFIG_PREFIX: &str = names::TOPIC;
const CONFIG_KEYS: [&str; 10] = [
    "weight",
    "tau",
    "max_total",
    "recent_tokens",
    "decay",
    "min_content",
    "carry_mult_empty",
    "carry_mult",
    "multi_exp",
    "borrow_kana",
];

/// 倍率は 0.0 以上（負はエラー）
fn non_negative(name: &str, value: f32) -> Result<f32, RankerConfigError> {
    if value >= 0.0 {
        Ok(value)
    } else {
        Err(RankerConfigError {
            key: format!("{CONFIG_PREFIX}.{name}"),
            message: "must be 0.0 or greater".to_owned(),
        })
    }
}

/// 仮名だけで無ベクトルのセグメントが、同じ読み・同じ品詞でベクトルのある候補の加点を借りる方式
/// （`topic.borrow_kana`。#895。掃引用）。Mozc 版では仮名の語と漢字の語が別のレンマで、
/// ベクトルが漢字側だけにあるため、仮名の候補（いたす）だけが加点 0 になる
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BorrowKana {
    /// 借りない（既定）
    #[default]
    Off,
    /// 借りる候補の加点の最大
    Max,
    /// 借りる候補の加点の平均
    Mean,
    /// 最大の半分
    Half,
}

impl BorrowKana {
    fn parse(raw: &str) -> Result<Self, RankerConfigError> {
        match raw {
            "off" => Ok(Self::Off),
            "max" => Ok(Self::Max),
            "mean" => Ok(Self::Mean),
            "half" => Ok(Self::Half),
            _ => Err(RankerConfigError {
                key: format!("{CONFIG_PREFIX}.borrow_kana"),
                message: format!("`{raw}` is not one of: off, max, mean, half"),
            }),
        }
    }
}

/// 同じ読み・同じ品詞のセグメントの加点の集計（最大、合計、個数）
#[derive(Clone, Copy)]
struct BorrowStat {
    max: f32,
    sum: f32,
    n: u32,
}

/// (読み, 品詞 id) -> 集計
type BorrowTable = BTreeMap<(String, u16), BorrowStat>;

#[derive(Clone, Debug, PartialEq)]
pub struct TopicConfig {
    /// `-weight * max(0, cos - tau)`
    pub weight: i32,
    pub tau: f32,
    /// 1候補あたりの合計の上限
    pub max_total: i32,
    /// 文脈ベクトルに使う直近の内容語の数
    pub recent_tokens: usize,
    /// 新しいものほど重く（`decay ^ 距離`）
    pub decay: f32,
    /// 内容語がこれ未満なら加点しない
    pub min_content: usize,
    /// 元の左が 0 字のときの、足した前文の加点の倍率（`topic.carry_mult_empty`。ADR 0049 K4）。
    pub carry_mult_empty: f32,
    /// 元の左があるときの倍率（`topic.carry_mult`）。契約のコミットでは 1.0、統合で 0.5
    pub carry_mult: f32,
    /// 内容語のセグメントが複数ある候補の加点を `セグメント数 ^ multi_exp` で割る（`topic.multi_exp`。#930）。
    /// 0.0 なら割らない（合計。以前の動作）、1.0 なら平均。語をつないだ候補（際+こう）が、
    /// セグメントの数だけ加点を重ねて 1 語の候補（最高）に勝つのを抑える
    pub multi_exp: f32,
    /// 仮名だけで無ベクトルのセグメントに、同じ読み・同じ品詞の候補の加点を借りる（`topic.borrow_kana`。#895）
    pub borrow_kana: BorrowKana,
}

impl Default for TopicConfig {
    fn default() -> Self {
        Self {
            weight: 10000,
            tau: 0.10,
            max_total: 5000,
            recent_tokens: 50,
            decay: 0.8, // ADR 0047（#178）。掃引: eval/reports/topic-decay-sweep-2026-11-04.md
            min_content: 1,
            carry_mult_empty: 1.0,
            multi_exp: 0.6, // #930。掃引: eval/reports/topic-multi-exp-sweep-2026-12-29.md
            borrow_kana: BorrowKana::Off,
            carry_mult: 0.5, // ADR 0049（掃引: eval/reports/0046-fill-topic-sweep-2026-11-04.md）
        }
    }
}

impl TopicConfig {
    /// `topic.weight` のように、`topic.` を前置したキーだけを読む。
    /// 他の接頭辞のキーは無視し、`topic.` で未知のキーや不正な値ならエラー。
    pub fn from_kv(kv: &BTreeMap<String, String>) -> Result<Self, RankerConfigError> {
        let scope = ScopedKv::new(CONFIG_PREFIX, &CONFIG_KEYS, kv)?;
        let d = Self::default();
        Ok(Self {
            weight: scope.get("weight", d.weight)?,
            tau: scope.get_float("tau", d.tau)?,
            max_total: scope.get("max_total", d.max_total)?,
            recent_tokens: scope.get("recent_tokens", d.recent_tokens)?,
            decay: scope.get_float("decay", d.decay)?,
            min_content: scope.get("min_content", d.min_content)?,
            carry_mult_empty: non_negative(
                "carry_mult_empty",
                scope.get_float("carry_mult_empty", d.carry_mult_empty)?,
            )?,
            carry_mult: non_negative("carry_mult", scope.get_float("carry_mult", d.carry_mult)?)?,
            multi_exp: non_negative("multi_exp", scope.get_float("multi_exp", d.multi_exp)?)?,
            borrow_kana: scope.get_enum("borrow_kana", d.borrow_kana, BorrowKana::parse)?,
        })
    }
}

pub struct TopicRanker {
    vectors: Arc<dyn WordVectors>,
    cfg: TopicConfig,
}

impl TopicRanker {
    pub fn new(vectors: Arc<dyn WordVectors>, cfg: TopicConfig) -> Self {
        Self { vectors, cfg }
    }

    /// 文脈ベクトル（L2 正規化済み）。使えるベクトルが `min_content` 個未満なら None。
    /// `part` で境目（`carried_from`）の手前・後ろのトークンだけに絞る。
    fn context_vector(&self, input: &RankInput<'_>, part: Part) -> Option<Vec<f32>> {
        let dims = self.vectors.dims();
        let mut mean = WeightedMean::new(dims);
        let mut used = 0;
        let mut weight = 1.0f32;
        let boundary = input.analysis.carried_from;
        let newest_first = input
            .analysis
            .tokens
            .iter()
            .rev()
            .filter(|t| t.is_content && part.contains(boundary, t.char_end));
        for token in newest_first {
            if used >= self.cfg.recent_tokens {
                break;
            }
            let Some(v) = token.lemma_id.and_then(|id| self.vectors.vector(id)) else {
                continue;
            };
            if mean.add(v, weight) {
                used += 1;
                weight *= self.cfg.decay;
            }
        }
        if used < self.cfg.min_content {
            return None;
        }
        mean.unit()
    }
}

/// 文脈ベクトルに使うトークンの範囲（ADR 0049 §4.3）
#[derive(Clone, Copy)]
enum Part {
    /// 境目なしの全体
    All,
    /// 元の左（`char_end < carried_from`）
    Own,
    /// 履歴から足した前文（`char_end >= carried_from`）
    Prior,
}

impl Part {
    fn contains(self, boundary: Option<u32>, char_end: u32) -> bool {
        match (self, boundary) {
            (Self::All, _) | (_, None) => true,
            (Self::Own, Some(b)) => char_end < b,
            (Self::Prior, Some(b)) => char_end >= b,
        }
    }
}

/// 文脈ベクトルと、その加点にかける倍率
type WeightedContext<'a> = (Option<&'a Vec<f32>>, f32);

impl TopicRanker {
    /// 1 セグメントの加点（文脈ごとの倍率をかけたあと）
    fn segment_bonus(&self, v: &[i8], contexts: &[WeightedContext<'_>]) -> f32 {
        let weight = self.cfg.weight as f32;
        let mut total = 0.0f32;
        for (ctx_vec, mult) in contexts {
            let Some(ctx_vec) = ctx_vec else { continue };
            if let Some(cos) = cosine(v, ctx_vec) {
                total += mult * weight * (cos - self.cfg.tau).max(0.0);
            }
        }
        total
    }

    /// ベクトルのあるセグメントの加点を、(読み, 品詞) ごとに集める（`borrow_kana` が on のときだけ）
    fn borrow_table(
        &self,
        input: &RankInput<'_>,
        cands: &[Candidate],
        contexts: &[WeightedContext<'_>],
    ) -> BorrowTable {
        let mut table = BorrowTable::new();
        for cand in cands {
            for seg in content_segments(input.grammar, cand) {
                let Some(v) = segment_lemma(input.dict, seg)
                    .1
                    .and_then(|id| self.vectors.vector(id))
                else {
                    continue;
                };
                let bonus = self.segment_bonus(v, contexts);
                let stat = table
                    .entry((seg.reading.clone(), seg.pos_id))
                    .or_insert(BorrowStat {
                        max: 0.0,
                        sum: 0.0,
                        n: 0,
                    });
                stat.max = stat.max.max(bonus);
                stat.sum += bonus;
                stat.n += 1;
            }
        }
        table
    }

    /// 借りる加点。仮名だけの表記（surface が読みと同じ）で、借りる先があるときだけ Some
    fn borrowed(&self, seg: &Segment, table: &BorrowTable) -> Option<f32> {
        // 既定（Off）では、候補ごとの読みの複製と表引きをしない
        if self.cfg.borrow_kana == BorrowKana::Off || table.is_empty() || seg.surface != seg.reading
        {
            return None;
        }
        let stat = table.get(&(seg.reading.clone(), seg.pos_id))?;
        match self.cfg.borrow_kana {
            BorrowKana::Off => None,
            BorrowKana::Max => Some(stat.max),
            BorrowKana::Mean => Some(stat.sum / stat.n as f32),
            BorrowKana::Half => Some(stat.max * 0.5),
        }
    }

    /// 候補の内容語ごとの加点の合計（倍率をかけたあと。上限の前）
    fn candidate_total(
        &self,
        input: &RankInput<'_>,
        cand: &Candidate,
        contexts: &[WeightedContext<'_>],
        table: &BorrowTable,
    ) -> f32 {
        let mut total = 0.0f32;
        let mut scored_segments = 0u32;
        for seg in content_segments(input.grammar, cand) {
            let vector = segment_lemma(input.dict, seg)
                .1
                .and_then(|id| self.vectors.vector(id));
            let bonus = match vector {
                Some(v) => self.segment_bonus(v, contexts),
                None => match self.borrowed(seg, table) {
                    Some(b) => b,
                    None => continue,
                },
            };
            scored_segments += 1;
            total += bonus;
        }
        // 語をつないだ候補が、セグメントの数だけ加点を重ねて前に出ないようにする（#930）
        total / (scored_segments.max(1) as f32).powf(self.cfg.multi_exp)
    }
}

impl Ranker for TopicRanker {
    fn rank(&self, input: &RankInput<'_>, cands: &mut [Candidate]) {
        if input.context.secure {
            return;
        }
        // 境目がなければ今までどおりベクトル 1 つ。あれば元の左（own）と足した前文（prior）で
        // 別々に作り、前文の加点に倍率をかける（元の左が 0 字なら carry_mult_empty、他は carry_mult）
        let parts: Vec<(Option<Vec<f32>>, f32)> = match input.analysis.carried_from {
            None => vec![(self.context_vector(input, Part::All), 1.0)],
            Some(b) => {
                let m = if b == 0 {
                    self.cfg.carry_mult_empty
                } else {
                    self.cfg.carry_mult
                };
                vec![
                    (self.context_vector(input, Part::Own), 1.0),
                    (self.context_vector(input, Part::Prior), m),
                ]
            }
        };
        if parts.iter().all(|(v, _)| v.is_none()) {
            return;
        }
        let contexts: Vec<WeightedContext<'_>> =
            parts.iter().map(|(v, m)| (v.as_ref(), *m)).collect();
        let table = if self.cfg.borrow_kana == BorrowKana::Off {
            BorrowTable::new()
        } else {
            self.borrow_table(input, cands, &contexts)
        };
        for cand in cands.iter_mut() {
            let total = self.candidate_total(input, cand, &contexts, &table);
            apply_bonus(cand, (total.round() as i32).min(self.cfg.max_total));
        }
    }

    fn name(&self) -> &str {
        names::TOPIC
    }
}

// ---- ベクトルの計算（profile.rs からも使う） ----

/// i8 のベクトルを重み付きで足していく。
pub(super) struct WeightedMean {
    sum: Vec<f32>,
}

impl WeightedMean {
    pub(super) fn new(dims: usize) -> Self {
        Self {
            sum: vec![0.0; dims],
        }
    }

    /// 次元が合わなければ足さずに false。
    pub(super) fn add(&mut self, v: &[i8], weight: f32) -> bool {
        if v.len() != self.sum.len() {
            return false;
        }
        for (s, &x) in self.sum.iter_mut().zip(v) {
            *s += weight * f32::from(x);
        }
        true
    }

    /// L2 正規化したベクトル。ゼロベクトルなら None。
    pub(super) fn unit(mut self) -> Option<Vec<f32>> {
        let norm = self.sum.iter().map(|x| x * x).sum::<f32>().sqrt();
        if !norm.is_finite() || norm <= f32::EPSILON {
            return None;
        }
        for x in &mut self.sum {
            *x /= norm;
        }
        Some(self.sum)
    }
}

/// i8 のベクトルと、L2 正規化済みの f32 ベクトルのコサイン類似度。
/// 次元が違う、またはゼロベクトルなら None。
pub(super) fn cosine(v: &[i8], unit: &[f32]) -> Option<f32> {
    if v.len() != unit.len() {
        return None;
    }
    let (mut dot, mut norm_sq) = (0.0f32, 0.0f32);
    for (&a, &b) in v.iter().zip(unit) {
        let a = f32::from(a);
        dot += a * b;
        norm_sq += a * a;
    }
    (norm_sq > 0.0).then(|| dot / norm_sq.sqrt())
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;
    use crate::analysis::AnalyzedContext;
    use crate::context::Context;

    const IT: u32 = 1;
    const IT2: u32 = 2;
    const NOVEL: u32 = 3;
    const FAR: u32 = 4;

    /// 4次元。IT 系は軸0、小説系は軸1、IT2 は軸0 に少し軸1 が混じる
    fn vectors() -> Arc<dyn WordVectors> {
        Arc::new(FakeVectors::new(
            4,
            &[
                (IT, &[1.0, 0.0, 0.0, 0.0]),
                (IT2, &[0.8, 0.6, 0.0, 0.0]),
                (NOVEL, &[0.0, 1.0, 0.0, 0.0]),
                (FAR, &[0.0, 0.0, 1.0, 0.0]),
            ],
        ))
    }

    /// ADR 0002 §13.1 の値（W=4000、上限 2500、内容語 3 個未満は加点しない）。
    /// 既定値は dev 分割の調整で変えたので、テストはこの値を明示して使う。
    fn adr_config() -> TopicConfig {
        TopicConfig {
            weight: 4000,
            max_total: 2500,
            min_content: 3,
            ..TopicConfig::default()
        }
    }

    #[test]
    fn defaults_are_the_tuned_values() {
        let d = TopicConfig::default();
        assert_eq!((d.weight, d.max_total, d.min_content), (10000, 5000, 1));
        assert_eq!(d.tau, 0.10);
    }

    fn ranker() -> TopicRanker {
        TopicRanker::new(vectors(), adr_config())
    }

    /// 同音異義語の2候補（IT 側が 更生 的、小説側が 構成 的、のつもり）
    fn two_candidates(env: &mut Env) -> Vec<Candidate> {
        let it = env.word("構成", "構成", Some(IT), POS_NOUN);
        let novel = env.word("更生", "更生", Some(NOVEL), POS_NOUN);
        vec![cand(vec![novel], 5000), cand(vec![it], 5004)]
    }

    #[test]
    fn matching_topic_gets_bonus_and_other_does_not() {
        let mut env = Env::new();
        let mut cands = two_candidates(&mut env);
        env.rank(&ranker(), &Context::new(), &analysis_of(IT, 5), &mut cands);
        // cos = 1.0 -> 4000 * 0.9 = 3600 を 2500 に切り詰める。直交する側は 0
        assert_eq!(cands[1].score, 5004 - 2500);
        assert_eq!(cands[0].score, 5000);
    }

    #[test]
    fn bonus_is_proportional_below_the_cap() {
        let mut env = Env::new();
        let it2 = env.word("近い", "近い", Some(IT2), POS_NOUN);
        let mut cands = vec![cand(vec![it2], 10_000)];
        env.rank(&ranker(), &Context::new(), &analysis_of(IT, 5), &mut cands);
        // cos(IT2, IT) は約 0.8 なので 4000 * (0.8 - 0.1) = 2800 -> 上限の 2500 に当たるはずだが、
        // 量子化の誤差を含めて上限以下かつ大きな加点であること
        let bonus = 10_000 - cands[0].score;
        assert!((2400..=2500).contains(&bonus), "{bonus}");

        let weak = TopicConfig {
            weight: 1000,
            ..adr_config()
        };
        let mut cands = vec![cand(
            vec![env.word("近い2", "近い", Some(IT2), POS_NOUN)],
            10_000,
        )];
        env.rank(
            &TopicRanker::new(vectors(), weak),
            &Context::new(),
            &analysis_of(IT, 5),
            &mut cands,
        );
        let bonus = 10_000 - cands[0].score;
        assert!((650..=720).contains(&bonus), "{bonus}");
    }

    #[test]
    fn below_tau_gives_nothing() {
        let mut env = Env::new();
        let mut cands = vec![cand(
            vec![env.word("遠い", "遠い", Some(FAR), POS_NOUN)],
            100,
        )];
        env.rank(&ranker(), &Context::new(), &analysis_of(IT, 5), &mut cands);
        assert_eq!(cands[0].score, 100);
    }

    #[test]
    fn fewer_than_three_content_words_gives_nothing() {
        let mut env = Env::new();
        let mut cands = two_candidates(&mut env);
        env.rank(&ranker(), &Context::new(), &analysis_of(IT, 2), &mut cands);
        assert_eq!(cands[1].score, 5004);
        // ちょうど3個なら効く
        env.rank(&ranker(), &Context::new(), &analysis_of(IT, 3), &mut cands);
        assert!(cands[1].score < 5004);
    }

    #[test]
    fn non_content_tokens_and_tokens_without_vectors_do_not_count() {
        let mut env = Env::new();
        let mut cands = two_candidates(&mut env);
        let tokens = vec![
            token("に", "に", Some(IT), false, 5),
            token("に", "に", Some(IT), false, 4),
            token("未知", "未知", None, true, 3),
            token("語彙外", "語彙外", Some(999), true, 2),
            token("語", "語", Some(IT), true, 1),
        ];
        env.rank(&ranker(), &Context::new(), &analysis(tokens), &mut cands);
        assert_eq!(cands[1].score, 5004);
    }

    #[test]
    fn newer_words_weigh_more() {
        let mut env = Env::new();
        // 古い 4 語が IT、新しい 4 語が小説。上限に当たらない設定で比べる
        let mut tokens: Vec<_> = (0..4)
            .map(|i| token("it", "it", Some(IT), true, 20 - i))
            .collect();
        tokens.extend((0..4).map(|i| token("nv", "nv", Some(NOVEL), true, 4 - i)));
        let mut cands = two_candidates(&mut env);
        let cfg = TopicConfig {
            weight: 1000,
            max_total: 100_000,
            ..adr_config()
        };
        let r = TopicRanker::new(vectors(), cfg);
        env.rank(&r, &Context::new(), &analysis(tokens), &mut cands);
        let novel_bonus = 5000 - cands[0].score;
        let it_bonus = 5004 - cands[1].score;
        assert!(novel_bonus > it_bonus, "{novel_bonus} {it_bonus}");
    }

    #[test]
    fn only_recent_tokens_are_used() {
        let mut env = Env::new();
        // 新しい 3 語だけが使われ、それより古い IT の語は文脈ベクトルに入らない
        let mut tokens: Vec<_> = (0..10)
            .map(|i| token("it", "it", Some(IT), true, 30 - i))
            .collect();
        tokens.extend((0..3).map(|i| token("nv", "nv", Some(NOVEL), true, 3 - i)));
        let cfg = TopicConfig {
            recent_tokens: 3,
            ..adr_config()
        };
        let mut cands = two_candidates(&mut env);
        env.rank(
            &TopicRanker::new(vectors(), cfg),
            &Context::new(),
            &analysis(tokens),
            &mut cands,
        );
        assert_eq!(cands[1].score, 5004);
        assert!(cands[0].score < 5000);
    }

    #[test]
    fn only_content_segments_of_dictionary_candidates_are_scored() {
        let mut env = Env::new();
        let it = env.word("構成", "構成", Some(IT), POS_NOUN);
        let particle = env.word("に", "に", Some(IT), POS_PARTICLE);
        let mut cands = vec![
            cand(vec![particle], 100),
            cand(vec![it.clone(), it.clone()], 100),
        ];
        env.rank(&ranker(), &Context::new(), &analysis_of(IT, 5), &mut cands);
        assert_eq!(cands[0].score, 100);
        // 2セグメント分でも上限を超えない
        assert_eq!(cands[1].score, 100 - 2500);
    }

    #[test]
    fn empty_analysis_and_secure_change_nothing() {
        let mut env = Env::new();
        let mut cands = two_candidates(&mut env);
        env.rank(
            &ranker(),
            &Context::new(),
            &AnalyzedContext::default(),
            &mut cands,
        );
        assert_eq!((cands[0].score, cands[1].score), (5000, 5004));
        env.rank(
            &ranker(),
            &Context::new().with_secure(true),
            &analysis_of(IT, 5),
            &mut cands,
        );
        assert_eq!((cands[0].score, cands[1].score), (5000, 5004));
    }

    /// 足した前文（IT。遠い）と元の左（小説。近い）。境目は呼び出し側が渡す
    fn carried_analysis(boundary: Option<u32>) -> AnalyzedContext {
        let mut tokens: Vec<_> = (0..3)
            .map(|i| token("it", "it", Some(IT), true, 8 - i))
            .collect();
        tokens.extend((0..3).map(|i| token("nv", "nv", Some(NOVEL), true, 3 - i)));
        let mut a = analysis(tokens);
        a.carried_from = boundary;
        a
    }

    /// 元の左が 0 字の形（前文のトークンだけ）
    fn prior_only(boundary: Option<u32>) -> AnalyzedContext {
        let mut a = carried_analysis(boundary);
        a.tokens.retain(|t| t.char_end > 3);
        a
    }

    #[test]
    fn multi_segment_bonus_is_divided_by_count_to_the_exp() {
        let mut env = Env::new();
        let a = env.word("構成", "構成", Some(IT), POS_NOUN);
        let b = env.word("構成2", "構成", Some(IT), POS_NOUN);
        let bonus = |exp: f32, words: Vec<_>| {
            let cfg = TopicConfig {
                weight: 1000,
                max_total: 100_000,
                multi_exp: exp,
                ..adr_config()
            };
            let mut cands = vec![cand(words, 10_000)];
            env.rank(
                &TopicRanker::new(vectors(), cfg),
                &Context::new(),
                &analysis_of(IT, 5),
                &mut cands,
            );
            10_000 - cands[0].score
        };
        let one = bonus(1.0, vec![a.clone()]);
        assert!(one > 0);
        // 1 セグメントは割られない
        assert_eq!(bonus(0.0, vec![a.clone()]), one);
        // 0.0 は合計、1.0 は平均、0.6 はその間
        let sum = bonus(0.0, vec![a.clone(), b.clone()]);
        let mean = bonus(1.0, vec![a.clone(), b.clone()]);
        let mid = bonus(0.6, vec![a, b]);
        assert!((sum - 2 * one).abs() <= 1, "{sum} {one}");
        assert!((mean - one).abs() <= 1, "{mean} {one}");
        assert!(mean < mid && mid < sum, "{mean} {mid} {sum}");
    }

    #[test]
    fn multi_exp_default_and_validation() {
        assert_eq!(TopicConfig::default().multi_exp, 0.6);
        let cfg = TopicConfig::from_kv(&kv(&[("topic.multi_exp", "1.0")])).unwrap();
        assert_eq!(cfg.multi_exp, 1.0);
        assert!(TopicConfig::from_kv(&kv(&[("topic.multi_exp", "-0.1")])).is_err());
    }

    /// 上限に当たらない設定で IT 候補の加点を測る
    fn it_bonus(analysis: &AnalyzedContext, cfg: TopicConfig) -> i32 {
        let mut env = Env::new();
        let it = env.word("構成", "構成", Some(IT), POS_NOUN);
        let mut cands = vec![cand(vec![it], 10_000)];
        let cfg = TopicConfig {
            weight: 1000,
            max_total: 100_000,
            ..cfg
        };
        env.rank(
            &TopicRanker::new(vectors(), cfg),
            &Context::new(),
            analysis,
            &mut cands,
        );
        10_000 - cands[0].score
    }

    fn mult(empty: f32, other: f32) -> TopicConfig {
        TopicConfig {
            carry_mult_empty: empty,
            carry_mult: other,
            ..adr_config()
        }
    }

    #[test]
    fn without_boundary_the_multipliers_do_not_matter() {
        let a = carried_analysis(None);
        let base = it_bonus(&a, adr_config());
        assert!(base > 0);
        assert_eq!(it_bonus(&a, mult(0.0, 0.0)), base);
        assert_eq!(it_bonus(&a, mult(3.0, 3.0)), base);
    }

    #[test]
    fn empty_original_left_with_unit_multiplier_equals_no_boundary() {
        // 元の左が 0 字（b = 0）。own は空で、前文だけのベクトル 1 つと同じ点
        assert_eq!(
            it_bonus(&prior_only(Some(0)), mult(1.0, 0.5)),
            it_bonus(&prior_only(None), adr_config())
        );
    }

    #[test]
    fn empty_original_left_uses_carry_mult_empty() {
        let a = prior_only(Some(0));
        assert!(it_bonus(&a, mult(1.0, 0.0)) > 0);
        assert_eq!(it_bonus(&a, mult(0.0, 1.0)), 0);
    }

    #[test]
    fn prior_bonus_is_scaled_when_original_left_exists() {
        let a = carried_analysis(Some(4));
        // 元の左（小説）は IT 候補に加点しない。加点は前文だけから来るので m に比例する
        let full = it_bonus(&a, mult(1.0, 1.0));
        let half = it_bonus(&a, mult(1.0, 0.5));
        assert!(full > 0);
        assert!((full - 2 * half).abs() <= 1, "{full} {half}");
        assert_eq!(it_bonus(&a, mult(1.0, 0.0)), 0);
        // carry_mult_empty は元の左があるときは使わない
        assert_eq!(it_bonus(&a, mult(0.0, 0.5)), half);
    }

    /// dims() と実際の行の長さが食い違う壊れた vectors
    struct Broken;

    impl WordVectors for Broken {
        fn dims(&self) -> usize {
            4
        }
        fn vector(&self, _lemma_id: u32) -> Option<&[i8]> {
            Some(&[1, 2])
        }
        fn nearest_cluster(&self, _v: &[f32]) -> Option<u16> {
            None
        }
        fn cluster_fingerprint(&self, _cluster: u16) -> Option<u64> {
            None
        }
        fn rank(&self, _lemma_id: u32) -> Option<u32> {
            None
        }
    }

    #[test]
    fn mismatched_dims_are_ignored_without_panicking() {
        let mut env = Env::new();
        let r = TopicRanker::new(Arc::new(Broken), adr_config());
        let mut cands = two_candidates(&mut env);
        env.rank(&r, &Context::new(), &analysis_of(IT, 5), &mut cands);
        assert_eq!((cands[0].score, cands[1].score), (5000, 5004));
    }

    #[test]
    fn cosine_and_mean_helpers() {
        assert_eq!(cosine(&[1, 0], &[1.0]), None);
        assert_eq!(cosine(&[0, 0], &[1.0, 0.0]), None);
        let c = cosine(&[127, 0], &[1.0, 0.0]).unwrap();
        assert!((c - 1.0).abs() < 1e-6);
        let mut m = WeightedMean::new(2);
        assert!(!m.add(&[1, 2, 3], 1.0));
        assert!(m.unit().is_none());
    }

    #[test]
    fn config_from_kv() {
        let kv: BTreeMap<String, String> = [("topic.weight", "100"), ("topic.tau", "0.2")]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        let cfg = TopicConfig::from_kv(&kv).unwrap();
        assert_eq!((cfg.weight, cfg.tau), (100, 0.2));
        assert_eq!(cfg.recent_tokens, 50);
        let bad: BTreeMap<String, String> = [("topic.tau".to_owned(), "x".to_owned())]
            .into_iter()
            .collect();
        assert!(TopicConfig::from_kv(&bad).is_err());
    }

    fn kv(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn carry_mult_defaults_and_overrides() {
        let d = TopicConfig::from_kv(&BTreeMap::new()).unwrap();
        assert_eq!((d.carry_mult_empty, d.carry_mult), (1.0, 0.5));
        let cfg = TopicConfig::from_kv(&kv(&[
            ("topic.carry_mult_empty", "0.25"),
            ("topic.carry_mult", "0.75"),
        ]))
        .unwrap();
        assert_eq!((cfg.carry_mult_empty, cfg.carry_mult), (0.25, 0.75));
    }

    #[test]
    fn carry_mult_rejects_bad_values_and_unknown_keys() {
        for bad in ["x", "-0.1", "NaN", "inf"] {
            assert!(TopicConfig::from_kv(&kv(&[("topic.carry_mult", bad)])).is_err());
            assert!(TopicConfig::from_kv(&kv(&[("topic.carry_mult_empty", bad)])).is_err());
        }
        assert!(TopicConfig::from_kv(&kv(&[("topic.carry_mul", "1")])).is_err());
    }

    // ---- borrow_kana（#895） ----

    fn borrow_cfg(mode: BorrowKana) -> TopicConfig {
        TopicConfig {
            borrow_kana: mode,
            max_total: 100_000,
            multi_exp: 0.0,
            ..adr_config()
        }
    }

    /// 読み「いた」: 仮名（無ベクトル）、漢字（IT のベクトル）
    fn kana_and_kanji(env: &mut Env) -> Vec<Candidate> {
        let mut kana = env.word("いた", "いた", None, POS_NOUN);
        kana.reading = "いた".to_owned();
        let mut kanji = env.word("致", "致", Some(IT), POS_NOUN);
        kanji.reading = "いた".to_owned();
        vec![cand(vec![kana], 5000), cand(vec![kanji], 5000)]
    }

    fn bonuses(cfg: TopicConfig, mut cands: Vec<Candidate>, env: &Env) -> Vec<i32> {
        let before: Vec<i32> = cands.iter().map(|c| c.score).collect();
        env.rank(
            &TopicRanker::new(vectors(), cfg),
            &Context::new(),
            &analysis_of(IT, 5),
            &mut cands,
        );
        cands.iter().zip(before).map(|(c, b)| b - c.score).collect()
    }

    #[test]
    fn borrow_kana_defaults_to_off_and_changes_nothing() {
        assert_eq!(TopicConfig::default().borrow_kana, BorrowKana::Off);
        let mut env = Env::new();
        let cands = kana_and_kanji(&mut env);
        let b = bonuses(borrow_cfg(BorrowKana::Off), cands, &env);
        assert_eq!(b[0], 0);
        assert!(b[1] > 0);
    }

    #[test]
    fn borrow_kana_parses_and_rejects_unknown() {
        for (raw, want) in [
            ("off", BorrowKana::Off),
            ("max", BorrowKana::Max),
            ("mean", BorrowKana::Mean),
            ("half", BorrowKana::Half),
        ] {
            let cfg = TopicConfig::from_kv(&kv(&[("topic.borrow_kana", raw)])).unwrap();
            assert_eq!(cfg.borrow_kana, want);
        }
        assert!(TopicConfig::from_kv(&kv(&[("topic.borrow_kana", "x")])).is_err());
    }

    #[test]
    fn borrow_kana_kana_segment_borrows_from_same_reading_and_pos() {
        let mut env = Env::new();
        let cands = kana_and_kanji(&mut env);
        let max = bonuses(borrow_cfg(BorrowKana::Max), cands, &env);
        assert_eq!(max[0], max[1]);
        assert!(max[0] > 0);

        let cands = kana_and_kanji(&mut env);
        let half = bonuses(borrow_cfg(BorrowKana::Half), cands, &env);
        assert!((half[0] * 2 - max[1]).abs() <= 1);
    }

    #[test]
    fn borrow_kana_mean_averages_candidates() {
        let mut env = Env::new();
        let mut cands = kana_and_kanji(&mut env);
        // 同じ読み・品詞で、話題に合わない（NOVEL。加点 0）漢字をもう 1 つ
        let mut other = env.word("板", "板", Some(NOVEL), POS_NOUN);
        other.reading = "いた".to_owned();
        cands.push(cand(vec![other], 5000));
        let b = bonuses(borrow_cfg(BorrowKana::Mean), cands, &env);
        assert!((b[0] * 2 - b[1]).abs() <= 1, "{b:?}");
        assert_eq!(b[2], 0);
    }

    #[test]
    fn borrow_kana_does_not_equalize_kanji_homophones() {
        let mut env = Env::new();
        let mut a = env.word("橋", "橋", Some(IT), POS_NOUN);
        a.reading = "はし".to_owned();
        let mut b = env.word("箸", "箸", Some(NOVEL), POS_NOUN);
        b.reading = "はし".to_owned();
        let cands = vec![cand(vec![a], 5000), cand(vec![b], 5000)];
        let got = bonuses(borrow_cfg(BorrowKana::Max), cands, &env);
        assert!(got[0] > 0);
        assert_eq!(got[1], 0);
    }

    #[test]
    fn borrow_kana_needs_same_pos_and_a_lender() {
        let mut env = Env::new();
        let mut kana = env.word("いた", "いた", None, POS_NOUN);
        kana.reading = "いた".to_owned();
        // 品詞が違う（非自立可能。内容語ではないので借り元にならない）
        let mut other_pos = env.word("致", "致", Some(IT), POS_NON_INDEPENDENT);
        other_pos.reading = "いた".to_owned();
        let cands = vec![cand(vec![kana.clone()], 5000), cand(vec![other_pos], 5000)];
        assert_eq!(bonuses(borrow_cfg(BorrowKana::Max), cands, &env)[0], 0);
        // 貸す候補がない
        let cands = vec![cand(vec![kana], 5000)];
        assert_eq!(bonuses(borrow_cfg(BorrowKana::Max), cands, &env), vec![0]);
    }
}
