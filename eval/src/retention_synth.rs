//! 学習の保持の測定の詰め物（`ikari-eval retention`）。評価専用。
//!
//! - 実辞書の変換を通す詰め物（`Fillers::Items`）。短い左文脈のままのものと、前の項目をつないで長くしたもの
//!   （[`long_context_fillers`]。実機に近い 1 確定の行数）。
//! - 辞書も変換も通さない人工の詰め物（`Fillers::Synth`）。評価セットの項目は 9 セットで約 2,160 件しかなく、
//!   20 万行まで届かないので、文脈なし・文脈ありの比率と内容語の数を決めて、必要なだけ作る。
//!
//! 実機の学習の記録は読まない。値はすべて引数で決め、ここに既定の「正解」は持たない。

use ikari_core::user::{FeatureKind, SegmentKey, SyntheticCommit};

use crate::carry::COMPOSE_MAX_CHARS;
use crate::retention::Item;

const PERCENT_FULL: u64 = 100;
/// 乱数の流れを分けるための印（種類ごと）
const TAG_ROW: u64 = 1;
const TAG_CONTEXT: u64 = 2;
const TAG_PREV: u64 = 3;
const TAG_PREV_CONTENT: u64 = 4;
const TAG_BAG: u64 = 5;
const TAG_TOPIC: u64 = 6;
const TAG_EXPLICIT: u64 = 7;
/// `Topic` の特徴量が取りうる値の数（クラスタの数）
const TOPIC_CLUSTERS: u64 = 64;
/// `Prev` は品詞も含むので、同じ語でも別のハッシュになる
const POS_VARIANTS: u64 = 3;
const POS_NAME: &str = "名詞";

/// 詰め物の元
pub enum Fillers {
    Items(Vec<Item>),
    Synth(SynthSpec),
}

/// 人工の詰め物の形。同じ `spec` と番号からは、いつも同じ確定ができる。
#[derive(Clone, Debug)]
pub struct SynthSpec {
    /// 文脈ありの確定の内容語の数（`Bag` の行の数。エンジンは最大 20）
    pub content_words: usize,
    /// 文脈なし（特徴量が `Unconditional` だけ）の確定の割合（%）
    pub noctx_percent: u64,
    /// 1 確定が作る `word` のセグメントの数（`phrase` の行と同じ数の特徴量ごとに行を作る）
    pub words: usize,
    /// 読みの種類の数（小さいほど同じキーに重なって行が増えにくい）
    pub readings: u64,
    /// 文脈の内容語の語彙の大きさ
    pub vocab: u64,
    /// 1 位以外を選んだ確定（明示の選択）の割合（%）
    pub explicit_percent: u64,
    pub seed: u64,
}

fn mix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// `i` 番目の確定の `tag` 用の乱数（`salt` で同じ確定の中の別の値を分ける）
fn rng(seed: u64, i: usize, tag: u64, salt: u64) -> u64 {
    mix(mix(mix(seed ^ tag) ^ i as u64) ^ salt)
}

/// ハッシュの代わりの数。0 は `Unconditional` に使うので避ける
fn hash(tag: u64, id: u64) -> u64 {
    mix(tag.wrapping_shl(56) ^ id) | 1
}

impl SynthSpec {
    pub fn commit(&self, i: usize) -> SyntheticCommit {
        let id = rng(self.seed, i, TAG_ROW, 0) % self.readings.max(1);
        let reading = format!("よみ{id}");
        let surface = format!("表記{id}");
        let segments = format!("{surface}/{reading}/{POS_NAME}");
        let noctx = rng(self.seed, i, TAG_CONTEXT, 0) % PERCENT_FULL < self.noctx_percent;
        let mut features = vec![(FeatureKind::Unconditional, 0)];
        if !noctx {
            let vocab = self.vocab.max(1);
            let prev = rng(self.seed, i, TAG_PREV, 0) % (vocab * POS_VARIANTS);
            features.push((FeatureKind::Prev, hash(TAG_PREV, prev)));
            let pc = rng(self.seed, i, TAG_PREV_CONTENT, 0) % vocab;
            features.push((FeatureKind::PrevContent, hash(TAG_PREV_CONTENT, pc)));
            if self.content_words > 0 {
                let topic = rng(self.seed, i, TAG_TOPIC, 0) % TOPIC_CLUSTERS;
                features.push((FeatureKind::Topic, hash(TAG_TOPIC, topic)));
            }
            let mut bag: Vec<u64> = Vec::with_capacity(self.content_words);
            let mut salt = 0;
            while bag.len() < self.content_words.min(vocab as usize) {
                salt += 1;
                let lemma = rng(self.seed, i, TAG_BAG, salt) % vocab;
                if !bag.contains(&lemma) {
                    bag.push(lemma);
                }
            }
            features.extend(
                bag.into_iter()
                    .map(|l| (FeatureKind::Bag, hash(TAG_BAG, l))),
            );
        }
        // 語が増えるのは文脈ありだけ（文脈なしは複数セグメントでも内容語の行は少ない、とは限らないので
        // 区別せず `words` 個を作る。文脈なしの行数は特徴量が 1 つなので小さい）
        let words = (0..self.words)
            .map(|j| SegmentKey {
                surface: format!("語{id}_{j}"),
                reading: format!("ご{id}_{j}"),
                pos_name: POS_NAME.to_string(),
            })
            .collect();
        SyntheticCommit {
            reading,
            surface,
            segments,
            words,
            features,
            explicit: rng(self.seed, i, TAG_EXPLICIT, 0) % PERCENT_FULL < self.explicit_percent,
        }
    }
}

/// 実辞書を通す詰め物の左文脈を、直前までの項目（文脈と正解）をつないで `chars` 字（最大 2000）に伸ばす。
/// `field` は外し、つないだ文をそのまま左文脈にする。
pub fn long_context_fillers(items: &[Item], chars: usize) -> Vec<Item> {
    let chars = chars.min(COMPOSE_MAX_CHARS);
    let mut buf: Vec<char> = Vec::new();
    items
        .iter()
        .map(|it| {
            let start = buf.len().saturating_sub(chars);
            let mut out = it.clone();
            out.context = buf[start..].iter().collect();
            out.field = None;
            out.history = String::new();
            buf.extend(it.context.chars());
            buf.extend(it.surface.chars());
            // 伸ばし続けないよう、必要な分より古い所は捨てる
            if buf.len() > chars * 2 {
                buf.drain(..buf.len() - chars);
            }
            out
        })
        .collect()
}

/// 数の分布（平均、中央値、95 パーセンタイル、最大）
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Stats {
    pub mean: f64,
    pub p50: usize,
    pub p95: usize,
    pub max: usize,
}

impl Stats {
    /// 並べ替える（`v` の順は変わる）
    pub fn from(v: &mut [usize]) -> Self {
        if v.is_empty() {
            return Self::default();
        }
        v.sort_unstable();
        let at = |pct: usize| v[((v.len() - 1) * pct).div_ceil(100)];
        Self {
            mean: v.iter().sum::<usize>() as f64 / v.len() as f64,
            p50: at(50),
            p95: at(95),
            max: v[v.len() - 1],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> SynthSpec {
        SynthSpec {
            content_words: 10,
            noctx_percent: 40,
            words: 2,
            readings: 1000,
            vocab: 500,
            explicit_percent: 20,
            seed: 7,
        }
    }

    #[test]
    fn synth_commit_is_deterministic_and_shaped() {
        let s = spec();
        let a = s.commit(5);
        let b = s.commit(5);
        assert_eq!(a.reading, b.reading);
        assert_eq!(a.features, b.features);
        let n = 2000;
        let noctx = (0..n).filter(|&i| s.commit(i).features.len() == 1).count();
        // 40% を中心に、ばらつきの幅に収まる
        assert!((n * 3 / 10..n * 5 / 10).contains(&noctx), "{noctx}");
        let with_ctx = (0..n)
            .map(|i| s.commit(i))
            .find(|c| c.features.len() > 1)
            .unwrap();
        // 固定 4（Unconditional・Prev・PrevContent・Topic）+ Bag 10
        assert_eq!(with_ctx.features.len(), 14);
        assert_eq!(
            with_ctx
                .features
                .iter()
                .filter(|(k, _)| *k == FeatureKind::Bag)
                .count(),
            10
        );
        assert!(with_ctx.features.iter().skip(1).all(|(_, h)| *h != 0));
        assert_eq!(with_ctx.words.len(), 2);
    }

    #[test]
    fn long_context_grows_to_the_limit_and_drops_field() {
        let item = |ctx: &str, surf: &str| Item {
            context: ctx.to_owned(),
            reading: "よみ".to_owned(),
            surface: surf.to_owned(),
            field: Some(crate::carry::FieldMode::Available),
            history: "h".to_owned(),
        };
        let items: Vec<Item> = (0..20).map(|_| item("あいうえお", "漢字")).collect();
        let out = long_context_fillers(&items, 30);
        assert_eq!(out[0].context, "");
        assert_eq!(out[1].context.chars().count(), 7);
        assert_eq!(out[19].context.chars().count(), 30);
        assert!(
            out.iter()
                .all(|o| o.field.is_none() && o.history.is_empty())
        );
        let big = long_context_fillers(&items, 100_000);
        assert!(big[19].context.chars().count() <= COMPOSE_MAX_CHARS);
    }

    #[test]
    fn stats_quantiles() {
        let mut v: Vec<usize> = (1..=100).collect();
        let s = Stats::from(&mut v);
        assert_eq!((s.p50, s.p95, s.max), (51, 96, 100));
        assert_eq!(Stats::from(&mut []), Stats::default());
    }
}
