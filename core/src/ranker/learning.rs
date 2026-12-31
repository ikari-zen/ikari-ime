//! 文脈付きの学習の加点（ADR 0002 §8.4）。secure のときは加点しない。
//!
//! 現在の文脈から作った特徴量 f ごとに、その特徴量の下での選択の割合
//! `share = n(読み, f, 候補) / (N(読み, f) + prior_count)` を求め、`Σ_f w_f × share × base_bonus` を加点する。
//! n と N は層の重み（usage 1.0 / initial 0.4）と経過日数の減衰（半減期 90 日）をかけた回数。
//! `prior_count`（既定 1.0）は、観測が少ないうちは share を 1 にしないための平滑化で、
//! ADR 0002 §8.4 の `n/N` からの小さな逸脱（これがないと層の重みと減衰が share に効かない）。
//! 「最後に選んだものを 1 位にする」学習ではない（ただし同じ読みで直前に選んだ表記だけは、窓の間、
//! 文脈に依らない加点を受ける。ADR 0045）。`Unconditional` の重みは低い（0.2）ので、別の文脈
//! （`Prev`、`Bag`、`Topic` が一致しない）での選択はほとんど効かない。ただし、今の文脈の特徴量に
//! その読みの記録が 1 つもないときは、`Unconditional` の重みを 1.0 にする（back-off。ADR 0013）。
//! 記録のある特徴量があれば、その重みの合計に応じて 1.0 から 0.2 へ直線で下げる（ADR 0098 §3.3）。
//! 上限（`max_total`）は phrase の加点と word の加点に別々にかける。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use super::names;
use super::{RankInput, Ranker, RankerConfigError};
use crate::candidate::{Candidate, CandidateMarks, CandidateOrigin};
use crate::dict::Grammar;
use crate::pos::{PosAttr, PosClass, PosScheme};
use crate::user::features::UNCONDITIONAL_WEIGHT;
use crate::user::is_rewriter_key;
use crate::user::{
    FeatureKind, Layer, LearningRecord, LearningStore, RecordPolicy, Unit, extract_named,
    rewriter_key, today_unix_day,
};
use crate::vectors::WordVectors;

/// `from_kv` が見るキーの接頭辞（ranker-config は Ranker をまたいで共有されるため、他のキーは無視する）
pub const CONFIG_KEY_PREFIX: &str = "learning.";

/// 直前ボーナスの大きさの既定。LM ありで、15 回選んだ表記に直前の 1 回の別の表記が勝つ最小の値に余裕を足した
/// （5900 で負け、6000 で勝つ。6500 は余裕約 8%。ADR 0045 §6）
const DEFAULT_RECENT_BONUS: i32 = 6500;
/// 直前ボーナスが直線に 0 まで減る窓の既定（秒）。分単位の窓（ADR 0045 §6）
const DEFAULT_RECENT_WINDOW_SECS: u32 = 300;

const MILLIS_PER_SEC: u64 = 1000;

/// back-off のときの `Unconditional` の重みの既定（ADR 0013 §9 Q2）
const DEFAULT_BACKOFF_WEIGHT: f32 = 1.0;

/// back-off が終わる（`Unconditional` の重みが通常の値まで下がる）ときの、記録のある文脈の特徴量の重みの合計
/// （ADR 0098 §3.3 の M）。1.0（2026-12-30 ユーザー決定。根拠: eval/reports/learning-backoff-m-785-20261230.md（LM なし・Sudachi）と eval/reports/learning-backoff-m-mozc-lm-20261230.md（LM あり・Mozc））
const DEFAULT_BACKOFF_FULL_MATCH_WEIGHT: f32 = 1.0;

/// 役割が違う対抗と競うときの word の係数の既定。1.0 は弱めない（ADR 0044 §16。0.25 から ADR 0057 で 0.1 に下げた）
const DEFAULT_WORD_ROLE_MISMATCH_FACTOR: f32 = 0.1;

/// phrase の加点と word の加点それぞれの上限の既定（ADR 0057。6000 から上げた）。
/// 特徴量の重みの合計（最大およそ 3.5）× `base_bonus` で share が 1 に近づいたときの加点に届く手前で、
/// これより上げても結果が変わらない値（`base_bonus` 5000 の掃引で 10500 から先は同じ）
const DEFAULT_MAX_TOTAL: i32 = 10500;

/// 1 回の確定で付く加点の大きさの既定（ADR 0057。3000 から上げた。「ぽれーしょん」の例が 3 回で 1 位になる）
const DEFAULT_BASE_BONUS: i32 = 4000;

/// `share = n / (N + prior_count)` の平滑化の既定
const DEFAULT_PRIOR_COUNT: f32 = 1.0;

/// 記録の重みの既定（ADR 0057）
const DEFAULT_EXPLICIT_WEIGHT: u32 = 4;
/// 1 位のままの確定は学習しない（2026-12-29 ユーザー決定。#931。ADR 0057 §1 の 2）
const DEFAULT_TOP_WEIGHT: u32 = 0;
const DEFAULT_TOP_REFRESH: bool = true;

#[derive(Clone, Debug, PartialEq)]
pub struct LearningConfig {
    /// `Σ_f w_f * share * base_bonus`
    pub base_bonus: i32,
    pub usage_weight: f32,
    pub initial_weight: f32,
    /// `word` 記録（セグメント単位）の一致の係数
    pub word_factor: f32,
    /// word の加点を受けるセグメントが、同じ区間の「いちばん手前の対抗」（違う表記）と品詞1・活用形で
    /// 役割が違うときに、word の share にかける係数（0.0〜1.0。1.0 で弱めない。ADR 0044）。
    /// phrase の加点には効かない
    pub word_role_mismatch_factor: f32,
    pub half_life_days: u32,
    /// 1候補あたり、phrase の加点と word の加点それぞれの上限（ADR 0013 F2 で分けた。値は ADR 0057）
    pub max_total: i32,
    /// `Unconditional`（文脈によらない、その読みでの選択の割合）の重み
    pub unconditional_weight: f32,
    /// 今の文脈の特徴量に、その読みの記録が 1 つもないときの `Unconditional` の重み（ADR 0013 案 C）。
    /// `unconditional_weight` と同じ値にすると back-off をしない
    pub unconditional_backoff_weight: f32,
    /// 記録のある文脈の特徴量の重みの合計がこの値に届くまで、`Unconditional` の重みを
    /// `unconditional_backoff_weight` から `unconditional_weight` へ直線で下げる（ADR 0098 §3.3 の M）。
    /// 0 なら、記録が 1 つでもあればすぐ `unconditional_weight` にする（ADR 0013 のままの動き。比較用）。
    /// 設定のキーではない（`from_kv` は見ない）。評価だけが差し替える
    pub backoff_full_match_weight: f32,
    /// 経過日数の基準日（UNIX 日）。None なら現在の日。テスト用
    pub today: Option<u32>,
    /// `share = n / (N + prior_count)` の平滑化。観測が少ないほど、層の重みと経過日数による減衰が
    /// 加点の強さに効く（比だけにすると、1 通りしか選ばれていない記録は減衰しても share が 1 のままになる）
    pub prior_count: f32,
    /// 1 位以外を選んだ確定の回数の重み（記録のとき。ADR 0057）
    pub explicit_weight: u32,
    /// 1 位のまま確定したものの回数の重み。0 なら増やさない
    pub top_weight: u32,
    /// 1 位の確定で、すでにある記録の `last_day` だけを更新する（`top_weight` が 0 のとき）
    pub top_refresh: bool,
    /// 同じ読みで直前に選んだ表記への加点の大きさ（ADR 0045）。0 なら加点しない（今と同じ）。
    /// `0` 以上（`max_total` を超える分は切る）。文脈に依らない加点として LearningGuard が止める
    pub recent_bonus: i32,
    /// 直前ボーナスが直線に 0 まで減る窓（秒）。`recent_bonus` が 0 の間は効かない
    pub recent_window_secs: u32,
    /// 実験（#986。製品に入れない）: 助詞で始まる分割にも AC-03 の読み替えを使うか
    pub exp_particle_ac03: bool,
    /// 実験（#986）: 助詞で始まる分割の word の share にかける係数（1.0 で今と同じ）
    pub exp_particle_factor: f32,
    /// 実験（#986）: 上の 2 つを、左文脈が空のときだけ効かせる
    pub exp_particle_empty_left_only: bool,
}

impl Default for LearningConfig {
    fn default() -> Self {
        Self {
            base_bonus: DEFAULT_BASE_BONUS,
            usage_weight: 1.0,
            initial_weight: 0.4,
            word_factor: 0.5,
            word_role_mismatch_factor: DEFAULT_WORD_ROLE_MISMATCH_FACTOR,
            half_life_days: 90,
            max_total: DEFAULT_MAX_TOTAL,
            unconditional_weight: UNCONDITIONAL_WEIGHT,
            unconditional_backoff_weight: DEFAULT_BACKOFF_WEIGHT,
            backoff_full_match_weight: DEFAULT_BACKOFF_FULL_MATCH_WEIGHT,
            today: None,
            prior_count: DEFAULT_PRIOR_COUNT,
            explicit_weight: DEFAULT_EXPLICIT_WEIGHT,
            top_weight: DEFAULT_TOP_WEIGHT,
            top_refresh: DEFAULT_TOP_REFRESH,
            recent_bonus: DEFAULT_RECENT_BONUS,
            recent_window_secs: DEFAULT_RECENT_WINDOW_SECS,
            exp_particle_ac03: true,
            exp_particle_factor: 1.0,
            exp_particle_empty_left_only: false,
        }
    }
}

fn config_error(key: &str, message: impl Into<String>) -> RankerConfigError {
    RankerConfigError {
        key: key.to_string(),
        message: message.into(),
    }
}

fn parse_value<T: std::str::FromStr>(key: &str, value: &str) -> Result<T, RankerConfigError> {
    value
        .trim()
        .parse()
        .map_err(|_| config_error(key, format!("値 `{value}` を数値として読めません")))
}

impl LearningConfig {
    /// `from_kv` が見るキーの接頭辞
    pub const KEY_PREFIX: &'static str = CONFIG_KEY_PREFIX;

    /// `learning.<name>` のキーだけを見る（`base_bonus`、`usage_weight`、`initial_weight`、
    /// `word_factor`、`word_role_mismatch_factor`、`half_life_days`、`max_total`、`prior_count`、`recent_bonus`、`recent_window_secs`、`unconditional_weight`、`unconditional_backoff_weight`、`today`）。他の接頭辞のキーは無視する。
    /// `learning.` の下の未知のキーや、読めない値はエラー。
    pub fn from_kv(kv: &BTreeMap<String, String>) -> Result<Self, RankerConfigError> {
        let mut cfg = Self::default();
        for (key, value) in kv {
            let Some(name) = key.strip_prefix(CONFIG_KEY_PREFIX) else {
                continue;
            };
            match name {
                "base_bonus" => cfg.base_bonus = parse_value(key, value)?,
                "usage_weight" => cfg.usage_weight = parse_value(key, value)?,
                "initial_weight" => cfg.initial_weight = parse_value(key, value)?,
                "word_factor" => cfg.word_factor = parse_value(key, value)?,
                "word_role_mismatch_factor" => {
                    let factor: f32 = parse_value(key, value)?;
                    if !(0.0..=1.0).contains(&factor) {
                        return Err(config_error(key, "0.0〜1.0 の範囲で指定してください"));
                    }
                    cfg.word_role_mismatch_factor = factor;
                }
                "half_life_days" => cfg.half_life_days = parse_value(key, value)?,
                "max_total" => cfg.max_total = parse_value(key, value)?,
                "today" => cfg.today = Some(parse_value(key, value)?),
                "prior_count" => cfg.prior_count = parse_value(key, value)?,
                "explicit_weight" => cfg.explicit_weight = parse_value(key, value)?,
                "top_weight" => cfg.top_weight = parse_value(key, value)?,
                "top_refresh" => cfg.top_refresh = parse_value(key, value)?,
                "recent_bonus" => cfg.recent_bonus = parse_value(key, value)?,
                "recent_window_secs" => cfg.recent_window_secs = parse_value(key, value)?,
                "exp_particle_ac03" => cfg.exp_particle_ac03 = parse_value(key, value)?,
                "exp_particle_factor" => cfg.exp_particle_factor = parse_value(key, value)?,
                "exp_particle_empty_left_only" => {
                    cfg.exp_particle_empty_left_only = parse_value(key, value)?;
                }
                "unconditional_weight" => cfg.unconditional_weight = parse_value(key, value)?,
                "unconditional_backoff_weight" => {
                    cfg.unconditional_backoff_weight = parse_value(key, value)?;
                }
                _ => return Err(config_error(key, "未知のキーです")),
            }
        }
        if cfg.recent_bonus < 0 {
            return Err(config_error(
                "learning.recent_bonus",
                "0 以上にしてください（0 で直前ボーナスなし）",
            ));
        }
        Ok(cfg)
    }

    /// 記録（`LearningStore::record`）に渡す重み
    pub fn record_policy(&self) -> RecordPolicy {
        RecordPolicy {
            explicit_weight: self.explicit_weight,
            top_weight: self.top_weight,
            top_refresh: self.top_refresh,
        }
    }

    fn layer_weight(&self, layer: Layer) -> f32 {
        match layer {
            Layer::Usage => self.usage_weight,
            Layer::Initial => self.initial_weight,
        }
    }

    /// 記録のある文脈の特徴量の重みの合計が `matched` のときの、`Unconditional` の重み（ADR 0098 §3.3）
    fn unconditional_weight_for(&self, matched: f32) -> f32 {
        if matched <= 0.0 {
            return self.unconditional_backoff_weight;
        }
        if matched >= self.backoff_full_match_weight {
            return self.unconditional_weight;
        }
        let ratio = matched / self.backoff_full_match_weight;
        self.unconditional_backoff_weight
            + (self.unconditional_weight - self.unconditional_backoff_weight) * ratio
    }

    /// 層の重み × 経過日数による減衰（半減期）の後の回数。
    fn effective_count(&self, r: &LearningRecord, today: u32) -> f32 {
        let age = today.saturating_sub(r.last_day) as f32;
        let half_life = self.half_life_days.max(1) as f32;
        r.count as f32 * self.layer_weight(r.layer) * 0.5f32.powf(age / half_life)
    }
}

/// 直前ボーナス: `round(recent_bonus × max(0, 1 − 経過 / 窓))`（ADR 0045 §5）。窓が 0 なら加点しない。
fn recent_bonus(cfg: &LearningConfig, age_ms: u64) -> i64 {
    let window_ms = u64::from(cfg.recent_window_secs) * MILLIS_PER_SEC;
    if cfg.recent_bonus <= 0 || age_ms >= window_ms {
        return 0;
    }
    // 直前の 1 回が、長い学習で積める最大（max_total）より強くならないようにする
    let top = cfg.recent_bonus.min(cfg.max_total.max(0));
    let left = 1.0 - age_ms as f64 / window_ms as f64;
    (f64::from(top) * left).round() as i64
}

pub struct LearningRanker {
    store: Arc<LearningStore>,
    vectors: Option<Arc<dyn WordVectors>>,
    cfg: LearningConfig,
}

impl LearningRanker {
    pub fn new(
        store: Arc<LearningStore>,
        vectors: Option<Arc<dyn WordVectors>>,
        cfg: LearningConfig,
    ) -> Self {
        Self {
            store,
            vectors,
            cfg,
        }
    }
}

/// 1 つの読み・1 つの単位についての、特徴量ごとの重み付き回数。
#[derive(Default)]
struct ShareTable {
    /// 特徴量 -> 全表記の回数の合計
    totals: HashMap<u64, f32>,
    /// (特徴量, 表記) -> 回数
    by_surface: HashMap<(u64, String), f32>,
}

impl ShareTable {
    fn build(
        hits: &[LearningRecord],
        unit: Unit,
        weights: &HashMap<u64, f32>,
        cfg: &LearningConfig,
        today: u32,
        // 1 語の phrase の行も word として読むときの、品詞名の体系。None なら読まない
        single_word_phrases: Option<PosScheme>,
    ) -> Self {
        let mut t = Self::default();
        for r in hits.iter().filter(|r| {
            weights.contains_key(&r.feature)
                && (r.unit == unit
                    || (unit == Unit::Word
                        && single_word_phrases.is_some_and(|s| r.is_single_word_phrase_in(s))))
        }) {
            let e = cfg.effective_count(r, today);
            *t.totals.entry(r.feature).or_default() += e;
            *t.by_surface
                .entry((r.feature, r.surface.clone()))
                .or_default() += e;
        }
        t
    }

    /// 今の文脈の特徴量（`Unconditional` 以外）のうち、記録があるものの重みの合計。どの表記の記録かは問わない
    fn matched_context_weight(
        &self,
        weights: &HashMap<u64, f32>,
        unconditional: &HashSet<u64>,
    ) -> f32 {
        self.totals
            .keys()
            .filter(|f| !unconditional.contains(f))
            .filter_map(|f| weights.get(f))
            .sum()
    }

    /// `Σ_f w_f × n(f, surface) / (N(f) + prior)` を、文脈の特徴量の分と `Unconditional` の分に分けて返す。
    /// `Unconditional` の重みは `unconditional_weight`（この表の back-off で決めた値）を使う。
    fn weighted_share(
        &self,
        surface: &str,
        weights: &HashMap<u64, f32>,
        unconditional: &HashSet<u64>,
        unconditional_weight: f32,
        prior: f32,
    ) -> Share {
        let mut share = Share::default();
        for (&feature, &w) in weights {
            let Some(&total) = self.totals.get(&feature) else {
                continue;
            };
            if let Some(&n) = self.by_surface.get(&(feature, surface.to_string())) {
                let ratio = n / (total + prior.max(0.0)).max(f32::EPSILON);
                if unconditional.contains(&feature) {
                    share.unconditional += unconditional_weight * ratio;
                } else {
                    share.context += w * ratio;
                }
            }
        }
        share
    }
}

/// share の合計の内訳
#[derive(Clone, Copy, Default)]
struct Share {
    /// 文脈の特徴量（Prev、Bag、Topic など）の分
    context: f32,
    /// `Unconditional` の分
    unconditional: f32,
}

impl Share {
    fn scaled(self, factor: f32) -> Self {
        Self {
            context: self.context * factor,
            unconditional: self.unconditional * factor,
        }
    }

    fn add(&mut self, other: Self) {
        self.context += other.context;
        self.unconditional += other.unconditional;
    }
}

/// 入力の読みの上の区間（バイトの位置。`start..end`）
type Span = (usize, usize);

/// 1 つの区間に現れるセグメントの、表記と品詞ID
#[derive(Clone, Copy)]
struct SpanSeg<'a> {
    surface: &'a str,
    pos_id: u16,
}

/// 1 つの区間について、候補の並びで最初の表記と、それと違う最初の表記（ADR 0044 §2-2）
#[derive(Clone, Copy)]
struct SpanRivals<'a> {
    first: SpanSeg<'a>,
    first_other: Option<SpanSeg<'a>>,
}

impl<'a> SpanRivals<'a> {
    /// 並びの順に呼ぶ
    fn observe(&mut self, seg: SpanSeg<'a>) {
        if self.first_other.is_none() && seg.surface != self.first.surface {
            self.first_other = Some(seg);
        }
    }

    /// `surface` と違う、並びで最初の表記
    fn rival_of(&self, surface: &str) -> Option<SpanSeg<'a>> {
        if self.first.surface != surface {
            Some(self.first)
        } else {
            self.first_other
        }
    }
}

/// 区間ごとの対抗の表。Rewriter の候補は入れない（`variants` と同じ）。候補の数 × セグメントの数で作る
fn span_rivals(cands: &[Candidate]) -> HashMap<Span, SpanRivals<'_>> {
    let mut table: HashMap<Span, SpanRivals<'_>> = HashMap::new();
    for cand in cands {
        if matches!(cand.origin, CandidateOrigin::Rewriter { .. }) {
            continue;
        }
        let mut start = 0;
        for seg in &cand.segments {
            let end = start + seg.reading.len();
            let sg = SpanSeg {
                surface: &seg.surface,
                pos_id: seg.pos_id,
            };
            table
                .entry((start, end))
                .and_modify(|r| r.observe(sg))
                .or_insert(SpanRivals {
                    first: sg,
                    first_other: None,
                });
            start = end;
        }
    }
    table
}

/// word の share にかける、役割の違いによる係数。品詞が両方あり `same_word_role` が偽なら `factor`、それ以外は 1.0
fn word_role_factor(own: Option<PosAttr>, rival: Option<PosAttr>, factor: f32) -> f32 {
    match (own, rival) {
        (Some(a), Some(b)) if !a.same_word_role(b) => factor,
        _ => 1.0,
    }
}

/// 品詞の属性。品詞表に無い（品詞名がない）ときは None
fn pos_attr_of(grammar: &dyn Grammar, pos_id: u16) -> Option<PosAttr> {
    grammar.known_pos_attr(pos_id)
}

/// 今の文脈の特徴量
struct FeatureWeights {
    /// 特徴量 -> 重み
    weights: HashMap<u64, f32>,
    /// `weights` のうち `Unconditional` のもの
    unconditional: HashSet<u64>,
}

/// 候補ごとの加点（正の値）
struct Bonuses {
    /// 全体の加点（`rank` が引く値）
    total: Vec<i32>,
    /// 文脈の特徴量だけの加点（同じく phrase と word に別々に上限をかけた値）
    context_only: Vec<i32>,
}

impl LearningRanker {
    /// 今の文脈の特徴量。1 つもなければ None
    fn feature_weights(&self, input: &RankInput<'_>) -> Option<FeatureWeights> {
        let feats = extract_named(
            input.analysis,
            self.store.grammar(),
            self.vectors.as_deref(),
            self.store.salt(),
        );
        let mut weights: HashMap<u64, f32> = HashMap::new();
        let mut unconditional: HashSet<u64> = HashSet::new();
        for f in &feats.features {
            *weights.entry(f.hash).or_default() += f.weight;
            if f.kind == FeatureKind::Unconditional {
                unconditional.insert(f.hash);
            }
        }
        (!weights.is_empty()).then_some(FeatureWeights {
            weights,
            unconditional,
        })
    }

    /// 表ごとの `Unconditional` の重み。今の文脈の記録がなければ back-off の重み、あれば通常の重み
    fn unconditional_weight_of(
        &self,
        table: &ShareTable,
        weights: &HashMap<u64, f32>,
        unconditional: &HashSet<u64>,
    ) -> f32 {
        // 今の文脈の記録がなければ back-off の重み。記録のある特徴量の重みの合計が増えるほど通常の重みに近づける
        self.cfg
            .unconditional_weight_for(table.matched_context_weight(weights, unconditional))
    }

    /// share -> 加点（四捨五入して 0..=`max_total`）
    fn capped_bonus(&self, share: f32) -> i64 {
        let cap = i64::from(self.cfg.max_total.max(0));
        ((share * self.cfg.base_bonus as f32).round() as i64).clamp(0, cap)
    }

    /// 同じ読みで直前に選んだ表記（phrase のキー）と、そのときからの経過（ADR 0045 §4）
    fn recent_choice(&self, reading: &str) -> Option<(String, u64)> {
        (self.cfg.recent_bonus > 0)
            .then(|| self.store.recent().latest(reading))
            .flatten()
    }

    /// `recent_choice` が `phrase_key` のときの直前ボーナス
    fn recent_bonus_for(&self, recent: Option<&(String, u64)>, phrase_key: &str) -> i64 {
        recent
            .filter(|(surface, _)| surface == phrase_key)
            .map_or(0, |(_, age_ms)| recent_bonus(&self.cfg, *age_ms))
    }

    fn bonuses(&self, input: &RankInput<'_>, cands: &[Candidate]) -> Bonuses {
        let mut out = Bonuses {
            total: vec![0; cands.len()],
            context_only: vec![0; cands.len()],
        };
        if input.context.secure || cands.is_empty() || self.store.is_empty() {
            return out;
        }
        let Some(FeatureWeights {
            weights,
            unconditional,
        }) = self.feature_weights(input)
        else {
            return out;
        };
        let today = self.cfg.today.unwrap_or_else(today_unix_day);
        let uncond_weight_of =
            |table: &ShareTable| self.unconditional_weight_of(table, &weights, &unconditional);

        let phrase_hits = self.store.lookup(input.reading);
        let phrase_table =
            ShareTable::build(&phrase_hits, Unit::Phrase, &weights, &self.cfg, today, None);
        let phrase_uncond_weight = uncond_weight_of(&phrase_table);
        let mut word_tables: HashMap<(String, bool), (ShareTable, f32)> = HashMap::new();
        let input_word_table =
            ShareTable::build(&phrase_hits, Unit::Word, &weights, &self.cfg, today, None);
        let input_word_weight = uncond_weight_of(&input_word_table);
        word_tables.insert(
            (input.reading.to_string(), true),
            (input_word_table, input_word_weight),
        );
        let trace = std::env::var_os("IKARI_EXP986_TRACE").is_some();
        let exp_applies =
            !self.cfg.exp_particle_empty_left_only || input.context.left_text.is_empty();

        // 候補の間で表記が分かれているセグメント（同じ読みに 2 通り以上の表記がある）だけに word の加点をする。
        // どの候補にも同じ表記で現れるセグメントは、順位を決めず、上限だけを歪めるため。
        let mut variants: HashMap<String, HashSet<String>> = HashMap::new();
        for cand in cands.iter() {
            if matches!(cand.origin, CandidateOrigin::Rewriter { .. }) {
                continue;
            }
            for seg in &cand.segments {
                variants
                    .entry(seg.reading.clone())
                    .or_default()
                    .insert(seg.surface.clone());
            }
        }

        // 役割が違う対抗と競うときの係数（1.0 のときは表を作らず、今と同じ動きにする）
        let rivals = (self.cfg.word_role_mismatch_factor < 1.0).then(|| span_rivals(cands));

        // word には効かせない（ADR 0045 §4）
        let recent = self.recent_choice(input.reading);
        let capped = |share: f32| self.capped_bonus(share);
        for (i, cand) in cands.iter().enumerate() {
            let (phrase_key, is_rewriter) = match cand.origin {
                CandidateOrigin::Rewriter { name, format } => (rewriter_key(name, format), true),
                _ => (cand.surface.clone(), false),
            };
            let phrase = phrase_table.weighted_share(
                &phrase_key,
                &weights,
                &unconditional,
                phrase_uncond_weight,
                self.cfg.prior_count,
            );
            let mut word = Share::default();
            if !is_rewriter {
                let particle_start = exp_applies
                    && cand.segments.len() >= 2
                    && pos_attr_of(input.grammar, cand.segments[0].pos_id)
                        .is_some_and(|p| p.head.class == PosClass::Particle);
                let use_ac03 = !particle_start || self.cfg.exp_particle_ac03;
                let start_factor = if particle_start {
                    self.cfg.exp_particle_factor
                } else {
                    1.0
                };
                let mut seg_start = 0;
                for seg in &cand.segments {
                    let span = (seg_start, seg_start + seg.reading.len());
                    seg_start = span.1;
                    let own_pos = pos_attr_of(input.grammar, seg.pos_id);
                    let content = own_pos.is_some_and(PosAttr::is_content);
                    let contested = variants.get(&seg.reading).is_some_and(|v| v.len() >= 2);
                    if !content || !contested {
                        continue;
                    }
                    let (table, uncond_weight) = word_tables
                        .entry((seg.reading.clone(), use_ac03))
                        .or_insert_with(|| {
                            let hits = self.store.lookup(&seg.reading);
                            // 語の読みが入力の読みと違うときだけ、1 語の phrase の行も word として読む
                            let table = ShareTable::build(
                                &hits,
                                Unit::Word,
                                &weights,
                                &self.cfg,
                                today,
                                use_ac03.then(|| input.grammar.pos_scheme()),
                            );
                            let w = uncond_weight_of(&table);
                            (table, w)
                        });
                    let role_factor = rivals
                        .as_ref()
                        .and_then(|r| r.get(&span))
                        .and_then(|r| r.rival_of(&seg.surface))
                        .map_or(1.0, |rival| {
                            word_role_factor(
                                own_pos,
                                pos_attr_of(input.grammar, rival.pos_id),
                                self.cfg.word_role_mismatch_factor,
                            )
                        });
                    if trace {
                        let hits = self.store.lookup(&seg.reading);
                        let one = |scheme: Option<PosScheme>| {
                            let t = ShareTable::build(
                                &hits,
                                Unit::Word,
                                &weights,
                                &self.cfg,
                                today,
                                scheme,
                            );
                            let w = uncond_weight_of(&t);
                            let s = t.weighted_share(
                                &seg.surface,
                                &weights,
                                &unconditional,
                                w,
                                self.cfg.prior_count,
                            );
                            let k = self.cfg.word_factor * role_factor * self.cfg.base_bonus as f32;
                            (s.context * k, s.unconditional * k)
                        };
                        eprintln!(
                            "  seg {}/{} role={role_factor} pstart={particle_start} word-only(ctx,unc)={:?} with-ac03={:?}",
                            seg.surface,
                            seg.reading,
                            one(None),
                            one(Some(input.grammar.pos_scheme()))
                        );
                    }
                    word.add(
                        table
                            .weighted_share(
                                &seg.surface,
                                &weights,
                                &unconditional,
                                *uncond_weight,
                                self.cfg.prior_count,
                            )
                            .scaled(self.cfg.word_factor * role_factor * start_factor),
                    );
                }
            }
            let recent_bonus = self.recent_bonus_for(recent.as_ref(), &phrase_key);
            if trace {
                eprintln!(
                    "cand {} score-before={} phrase(ctx,unc)=({:.0},{:.0}) word={:.0} recent={recent_bonus}",
                    phrase_key,
                    cand.score,
                    phrase.context * self.cfg.base_bonus as f32,
                    phrase.unconditional * self.cfg.base_bonus as f32,
                    (word.context + word.unconditional) * self.cfg.base_bonus as f32,
                );
            }
            out.total[i] = (capped(phrase.context + phrase.unconditional)
                + capped(word.context + word.unconditional)
                + recent_bonus) as i32;
            out.context_only[i] = (capped(phrase.context) + capped(word.context)) as i32;
        }
        out
    }
}

impl Ranker for LearningRanker {
    fn rank(&self, input: &RankInput<'_>, cands: &mut [Candidate]) {
        let bonuses = self.bonuses(input, cands).total;
        for (cand, bonus) in cands.iter_mut().zip(bonuses) {
            cand.score = cand.score.saturating_sub(bonus);
            if bonus > 0 {
                cand.marks.insert(CandidateMarks::LEARNED);
            }
        }
    }

    fn context_free_bonus(&self, input: &RankInput<'_>, cands: &[Candidate]) -> Option<Vec<i32>> {
        // 文脈の特徴量だけで説明できる分は、文脈の証拠のある加点なので Guard に渡さない（ADR 0013 F1）
        let b = self.bonuses(input, cands);
        Some(
            b.total
                .iter()
                .zip(&b.context_only)
                .map(|(all, ctx)| (all - ctx).max(0))
                .collect(),
        )
    }

    /// 順は `rank` の phrase の加点（直前ボーナスを含む）の大きい順。加点が 0 の表記は返さない。
    /// `known` にない表記の記録がなければ、特徴量は作らない（読みの行を引くだけで終わる）
    fn learned_surfaces(&self, input: &RankInput<'_>, known: &HashSet<String>) -> Vec<String> {
        if input.context.secure || self.store.is_empty() {
            return Vec::new();
        }
        let hits = self.store.lookup(input.reading);
        let outside: BTreeSet<&str> = hits
            .iter()
            .filter(|r| r.unit == Unit::Phrase)
            .map(|r| r.surface.as_str())
            .filter(|s| !is_rewriter_key(s) && !known.contains(*s))
            .collect();
        if outside.is_empty() {
            return Vec::new();
        }
        let Some(features) = self.feature_weights(input) else {
            return Vec::new();
        };
        let today = self.cfg.today.unwrap_or_else(today_unix_day);
        let table = ShareTable::build(
            &hits,
            Unit::Phrase,
            &features.weights,
            &self.cfg,
            today,
            None,
        );
        let uncond_weight =
            self.unconditional_weight_of(&table, &features.weights, &features.unconditional);
        let recent = self.recent_choice(input.reading);
        let mut scored: Vec<(i64, &str)> = outside
            .into_iter()
            .map(|surface| {
                let share = table.weighted_share(
                    surface,
                    &features.weights,
                    &features.unconditional,
                    uncond_weight,
                    self.cfg.prior_count,
                );
                let bonus = self.capped_bonus(share.context + share.unconditional)
                    + self.recent_bonus_for(recent.as_ref(), surface);
                (bonus, surface)
            })
            .filter(|(bonus, _)| *bonus > 0)
            .collect();
        // 同点は表記の順（決定的にするため）
        scored.sort_by_key(|&(bonus, _)| std::cmp::Reverse(bonus));
        scored.into_iter().map(|(_, s)| s.to_owned()).collect()
    }

    fn name(&self) -> &str {
        names::LEARNING
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::AnalyzedContext;
    use crate::candidate::Segment;
    use crate::context::Context;
    use crate::converter::CommitEvent;
    use crate::dict::{DenseGrammar, InMemoryDictionary, UnknownParams, WordId};
    use crate::user::features::test_support::{analysis, token};
    use crate::user::{ContextFeatures, LayerSel, SegmentKey, extract};

    const READING: &str = "はじめてしった";
    const TODAY: u32 = 20_000;
    const WORK_VERB: &str = "動詞,一般,*,*,五段-ラ行,終止形-一般";

    struct Fixture {
        grammar: Arc<DenseGrammar>,
        dict: InMemoryDictionary,
        adv: u16,
        verb: u16,
        noun: u16,
        particle: u16,
    }

    fn fixture() -> Fixture {
        let mut grammar = DenseGrammar::new(
            2,
            2,
            0,
            UnknownParams {
                left_id: 1,
                right_id: 1,
                pos_id: 0,
                cost_per_char: 1,
            },
        );
        let adv = grammar.add_pos("副詞,*,*,*,*,*");
        let verb = grammar.add_pos(WORK_VERB);
        let noun = grammar.add_pos("名詞,普通名詞,一般,*,*,*");
        let particle = grammar.add_pos("助詞,格助詞,*,*,*,*");
        Fixture {
            grammar: Arc::new(grammar),
            dict: InMemoryDictionary::new(0),
            adv,
            verb,
            noun,
            particle,
        }
    }

    fn seg(surface: &str, reading: &str, pos_id: u16) -> Segment {
        Segment {
            reading: reading.to_string(),
            surface: surface.to_string(),
            word: Some(WordId { dict: 0, index: 0 }),
            left_id: 1,
            right_id: 1,
            pos_id,
        }
    }

    fn cand(segs: Vec<Segment>, base: i32) -> Candidate {
        Candidate {
            marks: Default::default(),
            surface: segs.iter().map(|s| s.surface.as_str()).collect(),
            segments: segs,
            base_cost: base,
            score: base,
            origin: CandidateOrigin::Dictionary,
        }
    }

    /// 初めて知った（副詞 + 動詞）と 始めて知った（動詞 + 動詞）。ベースは 初めて が 2000 有利
    fn pool(f: &Fixture) -> Vec<Candidate> {
        vec![
            cand(
                vec![
                    seg("初めて", "はじめて", f.adv),
                    seg("知った", "しった", f.verb),
                ],
                1000,
            ),
            cand(
                vec![
                    seg("始めて", "はじめて", f.verb),
                    seg("知った", "しった", f.verb),
                ],
                3000,
            ),
        ]
    }

    fn work_context(f: &Fixture) -> AnalyzedContext {
        analysis(vec![
            token("作業", true, f.noun, None),
            token("を", false, f.particle, None),
        ])
    }

    fn story_context(f: &Fixture) -> AnalyzedContext {
        analysis(vec![
            token("その", false, f.particle, None),
            token("話", true, f.noun, None),
            token("は", false, f.particle, None),
        ])
    }

    fn open_store(dir: &tempfile::TempDir, f: &Fixture) -> Arc<LearningStore> {
        let store = LearningStore::open(&dir.path().join("learning.tsv")).unwrap();
        store.attach_grammar(f.grammar.clone());
        Arc::new(store)
    }

    fn commit(c: &Candidate, ctx: AnalyzedContext) -> CommitEvent {
        CommitEvent {
            reading: READING.to_string(),
            candidate: c.clone(),
            analysis: Arc::new(ctx),
            explicit: true,
            phrase_only: false,
        }
    }

    fn rank(
        ranker: &LearningRanker,
        f: &Fixture,
        analysis: &AnalyzedContext,
        secure: bool,
        mut cands: Vec<Candidate>,
    ) -> Vec<Candidate> {
        let ctx = Context::new().with_secure(secure);
        let input = RankInput {
            reading: READING,
            context: &ctx,
            grammar: &*f.grammar,
            analysis,
            dict: &f.dict,
            deadline: None,
        };
        ranker.rank(&input, &mut cands);
        cands.sort_by_key(|c| c.score);
        cands
    }

    fn top(cands: &[Candidate]) -> &str {
        &cands[0].surface
    }

    fn score_of(cands: &[Candidate], surface: &str) -> i32 {
        cands.iter().find(|c| c.surface == surface).unwrap().score
    }

    fn cfg() -> LearningConfig {
        LearningConfig {
            today: Some(TODAY),
            // 既存のテストは役割の違いを見ない動きを確かめる。既定の係数は別のテストで見る
            word_role_mismatch_factor: 1.0,
            // 既存のテストは直前の選択を見ない動きを確かめる。直前ボーナスは recent_cfg で見る
            recent_bonus: 0,
            ..LearningConfig::default()
        }
    }

    fn no_backoff_cfg() -> LearningConfig {
        LearningConfig {
            unconditional_backoff_weight: LearningConfig::default().unconditional_weight,
            ..cfg()
        }
    }

    /// `始めて知った` に付く加点（ベース 3000 からの差）
    fn learned_bonus(
        store: &Arc<LearningStore>,
        f: &Fixture,
        cfg: LearningConfig,
        analysis: &AnalyzedContext,
    ) -> i32 {
        let ranker = LearningRanker::new(Arc::clone(store), None, cfg);
        let r = rank(&ranker, f, analysis, false, pool(f));
        3000 - score_of(&r, "始めて知った")
    }

    fn store_with_work_commits(
        f: &Fixture,
        dir: &tempfile::TempDir,
        n: usize,
    ) -> Arc<LearningStore> {
        let store = open_store(dir, f);
        let p = pool(f);
        for _ in 0..n {
            store.record(&commit(&p[1], work_context(f)), None, TODAY);
        }
        store
    }

    #[test]
    fn backoff_raises_unconditional_only_when_the_context_has_no_record() {
        let f = fixture();
        let dir = tempfile::tempdir().unwrap();
        let store = store_with_work_commits(&f, &dir, 1);
        let strong = LearningConfig {
            unconditional_weight: 1.0,
            unconditional_backoff_weight: 1.0,
            ..cfg()
        };

        // 記録のない文脈（その話は）: back-off で Unconditional の重みが 1.0 になる
        let story = story_context(&f);
        let backoff = learned_bonus(&store, &f, cfg(), &story);
        assert_eq!(backoff, learned_bonus(&store, &f, strong.clone(), &story));
        assert!(backoff > learned_bonus(&store, &f, no_backoff_cfg(), &story) * 3);
        // 左文脈が空でも同じ（Unconditional の特徴量しかない）
        let empty = AnalyzedContext::default();
        assert_eq!(
            learned_bonus(&store, &f, cfg(), &empty),
            learned_bonus(&store, &f, strong, &empty)
        );

        // 記録のある文脈（同じ文脈）: 0.2 のまま
        let work = work_context(&f);
        assert_eq!(
            learned_bonus(&store, &f, cfg(), &work),
            learned_bonus(&store, &f, no_backoff_cfg(), &work)
        );
    }

    /// 記録したときの左文脈の内容語の数（ADR 0098 §3.3 の表と同じ）
    const OVERLAP_BAG_LEMMAS: usize = 11;

    /// 内容語 `OVERLAP_BAG_LEMMAS` 個と助詞 1 つの左文脈。はじめの `shared` 個は記録した文脈と同じ語で、残りは違う語。
    /// `same_prev` なら最後の助詞も同じにする
    fn overlap_context(f: &Fixture, shared: usize, same_prev: bool) -> AnalyzedContext {
        let mut tokens: Vec<_> = (0..OVERLAP_BAG_LEMMAS)
            .map(|i| {
                let side = if i < shared { "共通" } else { "別" };
                token(&format!("{side}{i}"), true, f.noun, None)
            })
            .collect();
        let last = if same_prev { "を" } else { "は" };
        tokens.push(token(last, false, f.particle, None));
        analysis(tokens)
    }

    /// 重なりなし・1 語・半分・全部の内容語（直前の助詞は違う）・直前の語まで同じ、の順の加点
    fn overlap_bonuses(store: &Arc<LearningStore>, f: &Fixture, cfg: &LearningConfig) -> Vec<i32> {
        [
            (0, false),
            (1, false),
            (OVERLAP_BAG_LEMMAS / 2, false),
            (OVERLAP_BAG_LEMMAS, false),
            (OVERLAP_BAG_LEMMAS, true),
        ]
        .into_iter()
        .map(|(shared, same_prev)| {
            learned_bonus(
                store,
                f,
                cfg.clone(),
                &overlap_context(f, shared, same_prev),
            )
        })
        .collect()
    }

    fn store_with_overlap_record(f: &Fixture, dir: &tempfile::TempDir) -> Arc<LearningStore> {
        let store = open_store(dir, f);
        let ctx = overlap_context(f, OVERLAP_BAG_LEMMAS, true);
        store.record(&commit(&pool(f)[1], ctx), None, TODAY);
        store
    }

    #[test]
    fn more_shared_context_never_lowers_the_bonus() {
        // ADR 0098 §3.3 AC-06: 左文脈の語が 1 つ重なっただけで、加点が大きく減らない
        let f = fixture();
        let dir = tempfile::tempdir().unwrap();
        let store = store_with_overlap_record(&f, &dir);
        let bonuses = overlap_bonuses(&store, &f, &cfg());
        assert!(bonuses[0] > 0);
        assert!(bonuses.is_sorted(), "{bonuses:?}");
        assert!(bonuses[0] < bonuses[bonuses.len() - 1]);
        // 両端（重なりなしと、直前の語まで同じ）は、これまでの切り替えと同じ
        let step = LearningConfig {
            backoff_full_match_weight: 0.0,
            ..cfg()
        };
        let before = overlap_bonuses(&store, &f, &step);
        assert_eq!(bonuses[0], before[0]);
        assert_eq!(bonuses.last(), before.last());
        assert!(before[1] < before[0], "切り替えでは 1 語の重なりで減る");
    }

    #[test]
    fn more_shared_context_never_lowers_the_bonus_after_many_other_contexts() {
        // いろいろな文脈で選んだ読みは、文脈に依らない分の割合（n / (N + 1)）が 1 に近く、1 回だけの文脈の割合（0.8）より高い。
        // M が 0.8 だとこの差で加点が減る（M = 1.0 なら、今日の記録どうしでは減らない）
        let f = fixture();
        let dir = tempfile::tempdir().unwrap();
        let store = store_with_overlap_record(&f, &dir);
        for i in 0..5 {
            let ctx = analysis(vec![token(&format!("無関係{i}"), true, f.noun, None)]);
            store.record(&commit(&pool(&f)[1], ctx), None, TODAY);
        }
        let bonuses = overlap_bonuses(&store, &f, &cfg());
        assert!(bonuses.is_sorted(), "{bonuses:?}");
        let narrow = LearningConfig {
            backoff_full_match_weight: 0.8,
            ..cfg()
        };
        assert!(!overlap_bonuses(&store, &f, &narrow).is_sorted());
    }

    #[test]
    fn unconditional_weight_falls_linearly_with_the_matched_context() {
        let with = |m: f32| LearningConfig {
            backoff_full_match_weight: m,
            ..cfg()
        };
        let close = |a: f32, b: f32| (a - b).abs() < 1e-6;
        let c = with(1.0);
        assert_eq!(c.unconditional_weight_for(0.0), 1.0);
        assert!(close(c.unconditional_weight_for(0.5), 0.6));
        assert_eq!(c.unconditional_weight_for(1.0), 0.2);
        assert_eq!(c.unconditional_weight_for(3.3), 0.2);
        assert!(close(
            with(3.3).unconditional_weight_for(0.4),
            1.0 - 0.8 * 0.4 / 3.3
        ));
        // 0 は、記録が 1 つでもあればすぐ通常の重み
        assert_eq!(with(0.0).unconditional_weight_for(0.0), 1.0);
        assert_eq!(with(0.0).unconditional_weight_for(0.01), 0.2);
    }

    #[test]
    fn backoff_full_match_weight_is_not_a_config_key() {
        let kv = BTreeMap::from([(
            "learning.backoff_full_match_weight".to_string(),
            "0.8".to_string(),
        )]);
        assert!(LearningConfig::from_kv(&kv).is_err());
    }

    #[test]
    fn learned_candidates_get_the_learned_mark_and_others_do_not() {
        let f = fixture();
        let dir = tempfile::tempdir().unwrap();
        let store = store_with_work_commits(&f, &dir, 1);
        let ranker = LearningRanker::new(Arc::clone(&store), None, cfg());
        let r = rank(&ranker, &f, &work_context(&f), false, pool(&f));
        let marks = |s: &str| r.iter().find(|c| c.surface == s).unwrap().marks;
        assert!(marks("始めて知った").contains(CandidateMarks::LEARNED));
        assert!(marks("初めて知った").is_empty());
        // 学習の記録がなければ、だれにも付かない
        let empty = open_store(&tempfile::tempdir().unwrap(), &f);
        let ranker = LearningRanker::new(empty, None, cfg());
        let r = rank(&ranker, &f, &work_context(&f), false, pool(&f));
        assert!(r.iter().all(|c| c.marks.is_empty()));
    }

    #[test]
    fn recording_without_context_leaves_only_unconditional_rows() {
        // 空の解析の CommitEvent の行は Unconditional（hash 0）だけ
        let f = fixture();
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(&dir, &f);
        let p = pool(&f);
        store.record(&commit(&p[1], AnalyzedContext::default()), None, TODAY);
        let rows = store.records();
        assert!(!rows.is_empty());
        assert!(rows.iter().all(|r| r.feature == 0));
    }

    #[test]
    fn backoff_is_off_when_the_weights_are_equal_and_other_readings_do_not_count() {
        let f = fixture();
        let dir = tempfile::tempdir().unwrap();
        let store = store_with_work_commits(&f, &dir, 1);
        // 別の読みの記録は、この読みの back-off の判断に使わない（今の文脈と一致する記録があっても）
        let single = cand(vec![seg("別", "べつのよみ", f.verb)], 3000);
        let mut other = commit(&single, story_context(&f));
        other.reading = "べつのよみ".to_string();
        store.record(&other, None, TODAY);
        let story = story_context(&f);
        assert!(
            learned_bonus(&store, &f, cfg(), &story)
                > learned_bonus(&store, &f, no_backoff_cfg(), &story)
        );
    }

    #[test]
    fn learned_surface_survives_the_guard_value_after_the_cap() {
        // F1: 同じ文脈で何度も選んで上限に届いた候補は、文脈によらない部分が 0（Guard で戻されない）
        let f = fixture();
        let dir = tempfile::tempdir().unwrap();
        let store = store_with_work_commits(&f, &dir, 30);
        let capped = LearningConfig {
            max_total: 500,
            ..cfg()
        };
        let ranker = LearningRanker::new(Arc::clone(&store), None, capped);
        let ctx = Context::new();
        let analysis = work_context(&f);
        let input = RankInput {
            reading: READING,
            context: &ctx,
            grammar: &*f.grammar,
            analysis: &analysis,
            dict: &f.dict,
            deadline: None,
        };
        let free = ranker.context_free_bonus(&input, &pool(&f)).unwrap();
        assert_eq!(free, vec![0, 0]);
        // 別の文脈では、文脈によらない加点がそのまま Guard に渡る
        let story = story_context(&f);
        let input = RankInput {
            analysis: &story,
            ..input
        };
        let free = ranker.context_free_bonus(&input, &pool(&f)).unwrap();
        assert!(free[1] > 0);
    }

    #[test]
    fn default_cap_lets_many_commits_exceed_the_former_cap() {
        // ADR 0057: 同じ文脈で何度も選んだ候補の加点が、以前の上限（6000）で止まらない
        let f = fixture();
        let dir = tempfile::tempdir().unwrap();
        let store = store_with_work_commits(&f, &dir, 30);
        let former = LearningConfig {
            max_total: 6000,
            ..cfg()
        };
        let analysis = work_context(&f);
        let old = learned_bonus(&store, &f, former, &analysis);
        let now = learned_bonus(&store, &f, cfg(), &analysis);
        assert!(
            now > old,
            "既定の上限 {now} が以前の上限での加点 {old} を超えること"
        );
        assert!(now <= 2 * LearningConfig::default().max_total);
    }

    #[test]
    fn learned_surface_is_forgotten_by_decay_and_a_newer_choice() {
        // ADR 0057: 加点を上げても、経過日数の減衰（半減期）で忘れる。何日もあとに別の表記を使い続けたら元に戻る
        let f = fixture();
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(&dir, &f);
        let p = pool(&f);
        let ctx = work_context(&f);
        // 始めて知った（ベースは 初めて知った より 2000 不利）を 3 回選ぶ
        for _ in 0..3 {
            store.record(&commit(&p[1], work_context(&f)), None, TODAY);
        }
        let at = |day: u32| LearningConfig {
            today: Some(day),
            ..cfg()
        };
        let top_at = |day: u32| {
            let ranker = LearningRanker::new(Arc::clone(&store), None, at(day));
            top(&rank(&ranker, &f, &ctx, false, pool(&f))).to_string()
        };
        assert_eq!(top_at(TODAY), "始めて知った", "3 回選んだら 1 位");
        // 十分な日数（半減期 90 日の 8 倍）がたてば、加点が減衰して元の順位に戻る
        let later = TODAY + 8 * LearningConfig::default().half_life_days;
        assert_eq!(top_at(later), "初めて知った", "忘れる");
        // あとから別の表記（初めて知った）を使い続けたら、新しい記録が優先される
        for _ in 0..3 {
            store.record(&commit(&p[0], work_context(&f)), None, later);
        }
        assert_eq!(top_at(later), "初めて知った");
    }

    #[test]
    fn top_choices_keep_a_learned_surface_from_being_forgotten() {
        // ADR 0057: 1 位のまま確定した記録は回数を増やさないが、忘却の起点（last_day）は新しくする。
        // いつも 1 位で確定している候補（学習で 1 位に上がったもの）が、更新されずに減衰して落ちないようにする
        let f = fixture();
        let p = pool(&f);
        let ctx = work_context(&f);
        let run = |refresh: bool| {
            let dir = tempfile::tempdir().unwrap();
            let store = open_store(&dir, &f);
            // 1 位の確定は回数を増やさない設定（0 回扱い）で、忘却の起点の更新だけを比べる
            store.set_record_policy(RecordPolicy {
                top_weight: 0,
                top_refresh: refresh,
                ..store.record_policy()
            });
            // 1 位以外を 1 回選ぶ（同じ文脈で 1 位になる）
            store.record(&commit(&p[1], work_context(&f)), None, TODAY);
            let at = |day: u32| LearningConfig {
                today: Some(day),
                ..cfg()
            };
            let top_at = |day: u32| {
                let ranker = LearningRanker::new(Arc::clone(&store), None, at(day));
                top(&rank(&ranker, &f, &ctx, false, pool(&f))).to_string()
            };
            assert_eq!(top_at(TODAY), "始めて知った", "1 回の選択で 1 位");
            // そのあと 1 位のまま確定し続ける（80 日ごと）
            let half = LearningConfig::default().half_life_days;
            for k in 1..=9 {
                let mut ev = commit(&p[1], work_context(&f));
                ev.explicit = false;
                store.record(&ev, None, TODAY + k * (half - 10));
            }
            top_at(TODAY + 9 * (half - 10) + half / 2)
        };
        assert_eq!(
            run(true),
            "始めて知った",
            "確定のたびに忘却の起点が新しくなる"
        );
        assert_eq!(run(false), "初めて知った", "更新しなければ減衰して元に戻る");
    }

    #[test]
    fn cap_is_applied_to_phrase_and_word_separately() {
        // F2: 上限は phrase と word に別々にかかる（合計は 2 倍まで）
        let f = fixture();
        let dir = tempfile::tempdir().unwrap();
        let store = store_with_work_commits(&f, &dir, 30);
        let capped = LearningConfig {
            max_total: 500,
            ..cfg()
        };
        assert_eq!(
            learned_bonus(&store, &f, capped, &work_context(&f)),
            1000,
            "phrase 500 + word 500"
        );
    }

    #[test]
    fn a02_learning_does_not_override_other_contexts() {
        let f = fixture();
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(&dir, &f);
        // back-off（ADR 0013）なしの重み。別の文脈で記録がなければ back-off がかかる（下の別のテスト）
        let ranker = LearningRanker::new(Arc::clone(&store), None, no_backoff_cfg());
        let p = pool(&f);

        // 学習前: ベースの順位どおり
        let before = rank(&ranker, &f, &story_context(&f), false, p.clone());
        assert_eq!(top(&before), "初めて知った");

        // 作業の文脈で 始めて知った を 3 回選ぶ
        for _ in 0..3 {
            store.record(&commit(&p[1], work_context(&f)), None, TODAY);
        }
        // 同じ文脈では、学習した方が勝つ
        let same = rank(&ranker, &f, &work_context(&f), false, p.clone());
        assert_eq!(top(&same), "始めて知った");
        // 別の文脈（その話は）では、初めて知った のまま（a-02）
        let other = rank(&ranker, &f, &story_context(&f), false, p.clone());
        assert_eq!(top(&other), "初めて知った");
        // 文脈なしでも元の順位
        let none = rank(&ranker, &f, &AnalyzedContext::default(), false, p.clone());
        assert_eq!(top(&none), "初めて知った");
        // 別の文脈での加点は、文脈の一致した場合よりずっと小さい
        let bonus = |r: &[Candidate]| 3000 - score_of(r, "始めて知った");
        assert!(bonus(&other) > 0, "弱い無条件の加点はある");
        assert!(
            bonus(&other) * 3 < bonus(&same),
            "{} vs {}",
            bonus(&other),
            bonus(&same)
        );
    }

    fn recent_cfg(bonus: i32, window_secs: u32) -> LearningConfig {
        LearningConfig {
            recent_bonus: bonus,
            recent_window_secs: window_secs,
            ..cfg()
        }
    }

    /// 手動の時計で開いた store に、work の文脈で `始めて知った` を 1 回確定させる
    fn recent_store(
        f: &Fixture,
        dir: &tempfile::TempDir,
    ) -> (Arc<LearningStore>, Arc<std::sync::atomic::AtomicU64>) {
        let ms = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let store = LearningStore::open_with_recent_clock(
            &dir.path().join("learning.tsv"),
            crate::user::RecentClock::Manual(ms.clone()),
        )
        .unwrap();
        store.attach_grammar(f.grammar.clone());
        let store = Arc::new(store);
        store.record(&commit(&pool(f)[1], work_context(f)), None, TODAY);
        (store, ms)
    }

    fn set_ms(ms: &std::sync::atomic::AtomicU64, v: u64) {
        ms.store(v, std::sync::atomic::Ordering::Relaxed);
    }

    #[test]
    fn recent_bonus_shape_is_linear_and_zero_at_window_end() {
        let c = recent_cfg(2000, 100);
        assert_eq!(recent_bonus(&c, 0), 2000);
        assert_eq!(recent_bonus(&c, 50_000), 1000);
        assert_eq!(recent_bonus(&c, 100_000), 0);
        assert_eq!(recent_bonus(&c, 999_999), 0);
        assert_eq!(recent_bonus(&recent_cfg(0, 100), 0), 0);
        assert_eq!(recent_bonus(&recent_cfg(2000, 0), 0), 0);
        // max_total を超える分は切る
        let capped = LearningConfig {
            max_total: 500,
            ..recent_cfg(9000, 100)
        };
        assert_eq!(recent_bonus(&capped, 0), 500);
    }

    #[test]
    fn recent_bonus_is_added_only_to_the_last_chosen_within_the_window() {
        let f = fixture();
        let dir = tempfile::tempdir().unwrap();
        let (store, ms) = recent_store(&f, &dir);
        let ctx = work_context(&f);
        let base = learned_bonus(&store, &f, recent_cfg(0, 100), &ctx);
        set_ms(&ms, 25_000);
        assert_eq!(
            learned_bonus(&store, &f, recent_cfg(2000, 100), &ctx),
            base + 1500
        );
        set_ms(&ms, 100_000);
        assert_eq!(learned_bonus(&store, &f, recent_cfg(2000, 100), &ctx), base);
        // 選ばれていない候補には付かない
        set_ms(&ms, 0);
        let ranker = LearningRanker::new(Arc::clone(&store), None, recent_cfg(2000, 100));
        let r = rank(&ranker, &f, &ctx, false, pool(&f));
        assert_eq!(score_of(&r, "初めて知った"), 1000);
    }

    #[test]
    fn recent_bonus_zero_is_identical_to_before() {
        let f = fixture();
        let dir = tempfile::tempdir().unwrap();
        let (store, _ms) = recent_store(&f, &dir);
        let ctx = work_context(&f);
        let a = LearningRanker::new(Arc::clone(&store), None, cfg());
        let b = LearningRanker::new(Arc::clone(&store), None, recent_cfg(0, 1));
        let ra = rank(&a, &f, &ctx, false, pool(&f));
        let rb = rank(&b, &f, &ctx, false, pool(&f));
        let scores = |r: &[Candidate]| {
            r.iter()
                .map(|c| (c.surface.clone(), c.score))
                .collect::<Vec<_>>()
        };
        assert_eq!(scores(&ra), scores(&rb));
        assert_eq!(cfg().recent_bonus, 0);
        assert_eq!(LearningConfig::default().recent_bonus, DEFAULT_RECENT_BONUS);
    }

    #[test]
    fn recent_bonus_does_not_apply_to_other_readings_or_secure() {
        let f = fixture();
        let dir = tempfile::tempdir().unwrap();
        let (store, _ms) = recent_store(&f, &dir);
        let ctx = work_context(&f);
        let plain = Context::new();
        let secure = Context::new().with_secure(true);
        let score_with = |reading: &str, c: &Context, cfg: LearningConfig| {
            let ranker = LearningRanker::new(Arc::clone(&store), None, cfg);
            let input = RankInput {
                reading,
                context: c,
                grammar: &*f.grammar,
                analysis: &ctx,
                dict: &f.dict,
                deadline: None,
            };
            let mut cands = pool(&f);
            ranker.rank(&input, &mut cands);
            cands.iter().map(|c| c.score).collect::<Vec<_>>()
        };
        let on = recent_cfg(2000, 100);
        let off = recent_cfg(0, 100);
        assert_eq!(
            score_with("はじめてしった", &secure, on.clone()),
            vec![1000, 3000]
        );
        // 読みが違えば（学習の記録もないので）効かない
        assert_eq!(
            score_with("はじめて", &plain, on),
            score_with("はじめて", &plain, off)
        );
    }

    #[test]
    fn recent_bonus_is_context_free_and_not_context_only() {
        let f = fixture();
        let dir = tempfile::tempdir().unwrap();
        let (store, _ms) = recent_store(&f, &dir);
        let other = story_context(&f);
        let ctx = Context::new();
        let free = |cfg: LearningConfig| {
            let ranker = LearningRanker::new(Arc::clone(&store), None, cfg);
            let input = RankInput {
                reading: READING,
                context: &ctx,
                grammar: &*f.grammar,
                analysis: &other,
                dict: &f.dict,
                deadline: None,
            };
            ranker.context_free_bonus(&input, &pool(&f)).unwrap()
        };
        let off = free(recent_cfg(0, 100));
        let on = free(recent_cfg(2000, 100));
        assert_eq!(on[1], off[1] + 2000);
        assert_eq!(on[0], 0);
    }

    #[test]
    fn recent_config_keys_are_validated() {
        let mut kv = BTreeMap::new();
        kv.insert("learning.recent_bonus".to_string(), "1000".to_string());
        kv.insert("learning.recent_window_secs".to_string(), "120".to_string());
        let c = LearningConfig::from_kv(&kv).unwrap();
        assert_eq!((c.recent_bonus, c.recent_window_secs), (1000, 120));
        kv.insert("learning.recent_bonus".to_string(), "-1".to_string());
        assert_eq!(
            LearningConfig::from_kv(&kv).unwrap_err().key,
            "learning.recent_bonus"
        );
    }

    #[test]
    fn context_free_bonus_is_only_the_unconditional_part() {
        let f = fixture();
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(&dir, &f);
        let ranker = LearningRanker::new(Arc::clone(&store), None, cfg());
        let p = pool(&f);
        for _ in 0..3 {
            store.record(&commit(&p[1], work_context(&f)), None, TODAY);
        }
        let ctx = Context::new();
        let free_in = |analysis: &AnalyzedContext| {
            let input = RankInput {
                reading: READING,
                context: &ctx,
                grammar: &*f.grammar,
                analysis,
                dict: &f.dict,
                deadline: None,
            };
            ranker.context_free_bonus(&input, &p).unwrap()
        };
        // 同じ文脈: 全体の加点の一部だけが「文脈に依らない」部分
        let same = free_in(&work_context(&f));
        let total = rank(&ranker, &f, &work_context(&f), false, p.clone());
        let total_bonus = 3000 - score_of(&total, "始めて知った");
        assert!(
            same[1] > 0 && same[1] * 3 < total_bonus,
            "{same:?} {total_bonus}"
        );
        assert_eq!(same[0], 0, "選ばれていない候補には付かない");
        // 別の文脈: 全体の加点は文脈に依らない部分だけ（同じ値）
        let other_ctx = story_context(&f);
        let other = free_in(&other_ctx);
        let all = rank(&ranker, &f, &other_ctx, false, p.clone());
        assert_eq!(other[1], 3000 - score_of(&all, "始めて知った"));
        // secure は 0
        let secure_ctx = Context::new().with_secure(true);
        let input = RankInput {
            reading: READING,
            context: &secure_ctx,
            grammar: &*f.grammar,
            analysis: &other_ctx,
            dict: &f.dict,
            deadline: None,
        };
        assert_eq!(ranker.context_free_bonus(&input, &p).unwrap(), vec![0, 0]);
    }

    #[test]
    fn learning_survives_a_save_and_reload() {
        let f = fixture();
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(&dir, &f);
        let p = pool(&f);
        for _ in 0..3 {
            store.record(&commit(&p[1], work_context(&f)), None, TODAY);
        }
        store.save().unwrap();
        let reloaded = open_store(&dir, &f);
        assert_eq!(reloaded.salt(), store.salt());
        let ranker = LearningRanker::new(reloaded, None, cfg());
        let r = rank(&ranker, &f, &work_context(&f), false, p);
        assert_eq!(top(&r), "始めて知った");
    }

    #[test]
    fn secure_context_gets_no_bonus() {
        let f = fixture();
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(&dir, &f);
        let ranker = LearningRanker::new(Arc::clone(&store), None, cfg());
        let p = pool(&f);
        for _ in 0..3 {
            store.record(&commit(&p[1], AnalyzedContext::default()), None, TODAY);
        }
        let normal = rank(&ranker, &f, &AnalyzedContext::default(), false, p.clone());
        assert!(normal.iter().any(|c| c.score < c.base_cost));
        let secure = rank(&ranker, &f, &AnalyzedContext::default(), true, p);
        assert!(secure.iter().all(|c| c.score == c.base_cost));
    }

    #[test]
    fn other_readings_are_untouched() {
        let f = fixture();
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(&dir, &f);
        let p = pool(&f);
        let single = cand(vec![seg("始めて", "べつのよみ", f.verb)], 3000);
        let mut other = commit(&single, work_context(&f));
        other.reading = "べつのよみ".to_string();
        store.record(&other, None, TODAY);
        let ranker = LearningRanker::new(store, None, cfg());
        let r = rank(&ranker, &f, &work_context(&f), false, p);
        assert!(r.iter().all(|c| c.score == c.base_cost));
    }

    #[test]
    fn initial_layer_is_weaker_and_resettable_and_removable_by_source() {
        let f = fixture();
        let p = pool(&f);
        let ctx = work_context(&f);

        let dir = tempfile::tempdir().unwrap();
        let store = open_store(&dir, &f);
        let ranker = LearningRanker::new(Arc::clone(&store), None, cfg());
        let feats: ContextFeatures = extract(&ctx, None, store.salt());
        let key = SegmentKey {
            surface: "始めて".to_string(),
            reading: "はじめて".to_string(),
            pos_name: WORK_VERB.to_string(),
        };
        store.add_initial(7, "はじめて", std::slice::from_ref(&key), &feats, TODAY);

        let usage_dir = tempfile::tempdir().unwrap();
        let usage_store = open_store(&usage_dir, &f);
        let usage_ranker = LearningRanker::new(Arc::clone(&usage_store), None, cfg());
        usage_store.record(&commit(&p[1], work_context(&f)), None, TODAY);

        let initial_score = score_of(&rank(&ranker, &f, &ctx, false, p.clone()), "始めて知った");
        let usage_score = score_of(
            &rank(&usage_ranker, &f, &ctx, false, p.clone()),
            "始めて知った",
        );
        assert!(initial_score < 3000, "取り込みの記録も効く");
        assert!(usage_score < initial_score, "usage の方が強い");

        let now =
            |s: &LearningRanker| score_of(&rank(s, &f, &ctx, false, p.clone()), "始めて知った");
        store.remove_source(7);
        assert_eq!(now(&ranker), 3000);
        store.add_initial(7, "はじめて", std::slice::from_ref(&key), &feats, TODAY);
        store.record(&commit(&p[1], work_context(&f)), None, TODAY);
        store.reset(LayerSel::Usage);
        assert!(now(&ranker) < 3000, "usage のリセットで initial は残る");
        store.reset(LayerSel::Initial);
        assert_eq!(now(&ranker), 3000);
    }

    #[test]
    fn bonus_decays_with_age_and_is_capped() {
        let f = fixture();
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(&dir, &f);
        let p = pool(&f);
        for _ in 0..3 {
            store.record(&commit(&p[1], work_context(&f)), None, TODAY);
        }
        let bonus_at = |today: u32, cfg: LearningConfig| {
            let c = LearningConfig {
                today: Some(today),
                ..cfg
            };
            let r = rank(
                &LearningRanker::new(Arc::clone(&store), None, c),
                &f,
                &work_context(&f),
                false,
                p.clone(),
            );
            3000 - score_of(&r, "始めて知った")
        };
        let weak = LearningConfig {
            base_bonus: 300,
            ..LearningConfig::default()
        };
        let fresh = bonus_at(TODAY, weak.clone());
        let aged = bonus_at(TODAY + 90, weak.clone());
        let ancient = bonus_at(TODAY + 900, weak);
        assert!(fresh > 0 && aged > 0 && ancient < aged);
        assert!(aged < fresh, "{fresh} {aged}");
        let capped = bonus_at(
            TODAY,
            LearningConfig {
                max_total: 500,
                // 役割の係数（既定 0.1）で word の加点が上限より小さくならないようにする
                word_role_mismatch_factor: 1.0,
                recent_bonus: 0,
                ..LearningConfig::default()
            },
        );
        // 上限は phrase と word の加点にそれぞれかかる
        assert_eq!(capped, 500 * 2);
    }

    #[test]
    fn rewriter_candidates_are_learned_by_format() {
        let f = fixture();
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(&dir, &f);
        let mk = |surface: &str, format: u16| Candidate {
            marks: Default::default(),
            surface: surface.to_string(),
            segments: vec![seg(surface, "きょう", f.noun)],
            base_cost: 1000,
            score: 1000,
            origin: CandidateOrigin::Rewriter {
                name: "date",
                format,
            },
        };
        let ctx = work_context(&f);
        let mut ev = commit(&mk("2026年10月11日", 2), ctx.clone());
        ev.reading = "きょう".to_string();
        for _ in 0..3 {
            store.record(&ev, None, TODAY);
        }
        // 日付が変わって表記が違っても、書式 2 が上がる
        let mut cands = vec![mk("2026/10/12", 1), mk("2026年10月12日", 2)];
        let ranker = LearningRanker::new(store, None, cfg());
        let c = Context::new();
        let input = RankInput {
            reading: "きょう",
            context: &c,
            grammar: &*f.grammar,
            analysis: &ctx,
            dict: &f.dict,
            deadline: None,
        };
        ranker.rank(&input, &mut cands);
        assert_eq!(cands[0].score, 1000);
        assert!(cands[1].score < 1000);
    }

    #[test]
    fn from_kv_reads_only_learning_keys() {
        let mut kv = BTreeMap::new();
        kv.insert("learning.base_bonus".to_string(), "1500".to_string());
        kv.insert("learning.today".to_string(), "20001".to_string());
        kv.insert(
            "learning.unconditional_backoff_weight".to_string(),
            "0.6".to_string(),
        );
        kv.insert("profile.k".to_string(), "9".to_string());
        kv.insert("unrelated".to_string(), "x".to_string());
        let c = LearningConfig::from_kv(&kv).unwrap();
        assert_eq!(c.base_bonus, 1500);
        assert_eq!(c.today, Some(20_001));
        assert_eq!(c.unconditional_backoff_weight, 0.6);
        assert_eq!(c.unconditional_weight, 0.2);
        assert_eq!(c.max_total, LearningConfig::default().max_total);

        kv.insert("learning.nope".to_string(), "1".to_string());
        assert_eq!(
            LearningConfig::from_kv(&kv).unwrap_err().key,
            "learning.nope"
        );
        kv.remove("learning.nope");
        kv.insert("learning.max_total".to_string(), "many".to_string());
        assert!(LearningConfig::from_kv(&kv).is_err());
        assert_eq!(
            LearningConfig::from_kv(&BTreeMap::new()).unwrap(),
            LearningConfig::default()
        );
    }

    fn mismatch_cfg(factor: f32) -> LearningConfig {
        LearningConfig {
            word_role_mismatch_factor: factor,
            ..cfg()
        }
    }

    #[test]
    fn mismatch_factor_one_is_the_same_as_before() {
        let f = fixture();
        let dir = tempfile::tempdir().unwrap();
        let store = store_with_work_commits(&f, &dir, 3);
        let ctx = work_context(&f);
        assert_eq!(LearningConfig::default().word_role_mismatch_factor, 0.1);
        let base = learned_bonus(&store, &f, cfg(), &ctx);
        assert!(base > 0);
        assert_eq!(learned_bonus(&store, &f, mismatch_cfg(1.0), &ctx), base);
    }

    #[test]
    fn mismatch_factor_weakens_only_the_word_bonus_against_a_different_role() {
        // 始めて（動詞）は、同じ区間のいちばん手前の対抗 初めて（副詞）と役割が違う
        let f = fixture();
        let dir = tempfile::tempdir().unwrap();
        let store = store_with_work_commits(&f, &dir, 3);
        let ctx = work_context(&f);
        let full = learned_bonus(&store, &f, cfg(), &ctx);
        let half = learned_bonus(&store, &f, mismatch_cfg(0.5), &ctx);
        let zero = learned_bonus(&store, &f, mismatch_cfg(0.0), &ctx);
        let no_word = LearningConfig {
            word_factor: 0.0,
            ..cfg()
        };
        assert!(zero < half && half < full, "{zero} {half} {full}");
        // 係数 0 は word の学習を切ったのと同じ（phrase の加点は残る）
        assert_eq!(zero, learned_bonus(&store, &f, no_word, &ctx));
        assert!(zero > 0);
    }

    #[test]
    fn mismatch_factor_is_not_applied_against_the_same_role() {
        // 初めて/始めて をどちらも動詞にすると、役割が同じなので弱めない
        let f = fixture();
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(&dir, &f);
        let mut p = pool(&f);
        p[0].segments[0].pos_id = f.verb;
        for _ in 0..3 {
            store.record(&commit(&p[1], work_context(&f)), None, TODAY);
        }
        let bonus = |cfg: LearningConfig| {
            let ranker = LearningRanker::new(Arc::clone(&store), None, cfg);
            let r = rank(&ranker, &f, &work_context(&f), false, p.clone());
            3000 - score_of(&r, "始めて知った")
        };
        assert_eq!(bonus(mismatch_cfg(0.0)), bonus(cfg()));
    }

    #[test]
    fn mismatch_factor_is_not_applied_without_a_rival_in_the_span() {
        // 同じ区間に違う表記がなければ、対抗はない
        let f = fixture();
        let only = cand(
            vec![seg("始", "はじ", f.noun), seg("知った", "しった", f.verb)],
            0,
        );
        let rivals = span_rivals(std::slice::from_ref(&only));
        assert!(rivals.values().all(|r| r.first_other.is_none()));
        assert!(
            rivals
                .values()
                .all(|r| r.rival_of(r.first.surface).is_none())
        );
    }

    #[test]
    fn rival_is_the_first_different_surface_in_slice_order() {
        let f = fixture();
        let noun = |s: &str| cand(vec![seg(s, "し", f.noun)], 0);
        let verb = |s: &str| cand(vec![seg(s, "し", f.verb)], 0);
        let cands = vec![noun("死"), verb("為"), noun("氏"), noun("死")];
        let rivals = span_rivals(&cands);
        let r = rivals[&(0, "し".len())];
        // 死 の対抗は、最初の違う表記 為（動詞）。氏 と 為 の対抗は、いちばん手前の 死
        assert_eq!(r.rival_of("死").unwrap().surface, "為");
        assert_eq!(r.rival_of("氏").unwrap().surface, "死");
        assert_eq!(r.rival_of("為").unwrap().surface, "死");
        assert_eq!(r.rival_of("死").unwrap().pos_id, f.verb);
    }

    #[test]
    fn rewriter_candidates_are_not_rivals() {
        let f = fixture();
        let mut rewriter = cand(vec![seg("1", "し", f.noun)], 0);
        rewriter.origin = CandidateOrigin::Rewriter {
            name: "x",
            format: 0,
        };
        let cands = vec![rewriter, cand(vec![seg("死", "し", f.noun)], 0)];
        let rivals = span_rivals(&cands);
        let r = rivals[&(0, "し".len())];
        assert_eq!(r.first.surface, "死");
        assert!(r.first_other.is_none());
    }

    #[test]
    fn role_factor_depends_on_the_pos_names() {
        let attr = |name: &str| PosAttr::classify(crate::pos::PosScheme::UniDic, name);
        let noun = attr("名詞,普通名詞,一般,*,*,*");
        let verb = attr(WORK_VERB);
        assert_eq!(word_role_factor(Some(verb), Some(noun), 0.25), 0.25);
        assert_eq!(word_role_factor(Some(noun), Some(noun), 0.25), 1.0);
        assert_eq!(word_role_factor(Some(noun), None, 0.25), 1.0);
        assert_eq!(word_role_factor(None, Some(noun), 0.25), 1.0);
    }

    #[test]
    fn mismatch_factor_must_be_in_range() {
        for (value, ok) in [
            ("0", true),
            ("0.5", true),
            ("1.0", true),
            ("1.5", false),
            ("-0.1", false),
        ] {
            let mut kv = BTreeMap::new();
            kv.insert(
                "learning.word_role_mismatch_factor".to_string(),
                value.to_string(),
            );
            assert_eq!(LearningConfig::from_kv(&kv).is_ok(), ok, "{value}");
        }
    }
    /// ADR 0098 §3.1 AC-03: 1 語の確定（`word` の行を持たない）が、助詞つきの読みの語の加点に効く
    #[test]
    fn ac03_single_word_commit_reaches_the_reading_with_a_particle() {
        ac03(fixture(), true);
    }

    /// 1 語かどうかは、使っている辞書の品詞体系で読む（#967）。接頭詞つきの名詞は IPAdic だけの品詞名
    #[test]
    fn ac03_reads_the_stored_pos_name_in_the_scheme_of_the_dictionary() {
        for (scheme, reaches) in [(PosScheme::IpaDic, true), (PosScheme::UniDic, false)] {
            let mut f = fixture();
            let grammar = Arc::get_mut(&mut f.grammar).unwrap();
            grammar.set_pos_scheme(scheme);
            f.noun = grammar.add_pos("接頭詞,名詞接続,*,*,*,*,*>名詞,一般,*,*,*,*,*");
            ac03(f, reaches);
        }
    }

    fn ac03(f: Fixture, reaches: bool) {
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(&dir, &f);
        let one = |s: &str| cand(vec![seg(s, "きこう", f.noun)], 1000);
        let with_particle = |s: &str, base: i32| {
            cand(
                vec![seg(s, "きこう", f.noun), seg("を", "を", f.particle)],
                base,
            )
        };
        let learned = one("帰校");
        let event = CommitEvent {
            reading: "きこう".to_string(),
            candidate: learned.clone(),
            analysis: Arc::new(work_context(&f)),
            explicit: true,
            phrase_only: false,
        };
        store.record(&event, None, TODAY);
        let ranker = LearningRanker::new(Arc::clone(&store), None, cfg());
        let bonus = |reading: &str, cands: Vec<Candidate>, surface: &str| {
            let ctx = Context::new();
            let analysis = work_context(&f);
            let input = RankInput {
                reading,
                context: &ctx,
                grammar: &*f.grammar,
                analysis: &analysis,
                dict: &f.dict,
                deadline: None,
            };
            let mut cands = cands;
            let before = score_of(&cands, surface);
            ranker.rank(&input, &mut cands);
            before - score_of(&cands, surface)
        };
        // 「きこう」での加点は、1 語の phrase の行そのもの
        let same = bonus("きこう", vec![one("帰校"), one("機構")], "帰校");
        assert!(same > 0);
        // 「きこうを」の「帰校を」にも付く。覚えていない「機構を」には付かない
        let pool = || vec![with_particle("帰校", 3000), with_particle("機構", 3000)];
        assert_eq!(bonus("きこうを", pool(), "帰校を") > 0, reaches);
        assert_eq!(bonus("きこうを", pool(), "機構を"), 0);
    }
}
