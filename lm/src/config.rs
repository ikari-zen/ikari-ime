use std::collections::BTreeMap;
use std::time::Duration;

use ikari_core::CandidateMarks;

use crate::error::LmError;
use crate::host::HostLimits;
use crate::host::cage::ComputeUnits;
use crate::profile::{ModelProfile, PromptFormat, ZENZ_V3_2_SMALL};

/// `--ranker-config` で上書きするときのキーの接頭辞（他の Ranker と同じファイルに書けるように）
pub const CONFIG_PREFIX: &str = "lm.";

/// 古い前置き（`zenz.*`）。別名で受けず、「`lm.*` に改めた」と言って止める（ADR 0089 §10。長い併存を持たない）
pub const LEGACY_CONFIG_PREFIX: &str = "zenz.";

/// 待ちの上限。実際の待ちは変換1回の締め切り（ADR 0004 §3.4。30ms〜300ms）が決める
const DEFAULT_BUDGET_MS: u64 = 300;
const DEFAULT_IDLE_UNLOAD_SECS: u64 = 300; // NFR-11
/// 既定の上限。無制限のとき、NLL が非有限の候補の加算の最後の拠り所にも使う
pub const DEFAULT_MAX_TOTAL: i32 = 6000;
/// 例外の上限の既定。`lm.max_total` と同じ 6000 なので、2 つの上限の小さいほうは今と変わらない（ADR 0090 §3.4）
pub const DEFAULT_MARKED_MAX_TOTAL: i32 = 6000;
/// 止める印の既定（ADR 0090 §3.3）
pub const DEFAULT_MARKED_CAP_MARKS: CandidateMarks =
    CandidateMarks::LEARNED.union(CandidateMarks::LEFT_COMPOUND);
/// 読みに合わない部品つなぎを加算の基準から外すか。既定は無効（出力を変えない。#917）
const DEFAULT_MISMATCH_BASELINE: bool = false;
const DEFAULT_TOPIC_WORDS: usize = 3;
const DEFAULT_MAX_CANDIDATES: usize = 32;
const DEFAULT_LOAD_RETRY_SECS: u64 = 10;
/// GPU を使う既定（2026-11-14 ユーザー決定。使えない機械では自動で CPU）
const DEFAULT_GPU: bool = true;
/// 設定で `lm.max_total` に書く「上限なし」の文字
pub const MAX_TOTAL_UNLIMITED: &str = "unlimited";

/// 1候補あたりの LM の加算（コスト）の上限
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaxTotal {
    /// この値で頭打ちにする（0 は「加点 0」＝ LM を実質使わない）
    Capped(i32),
    /// 頭打ちにしない（下限 0 は残る）。既定は未決（alpha 未定）で、いまの既定は `Capped(6000)`
    Unlimited,
}

impl MaxTotal {
    /// 設定の値を読む。`unlimited` か、0 以上の整数
    fn parse(value: &str) -> Result<Self, &'static str> {
        let v = value.trim();
        if v == MAX_TOTAL_UNLIMITED {
            return Ok(Self::Unlimited);
        }
        let n: i32 = v
            .parse()
            .map_err(|_| "expected a non-negative integer or `unlimited`")?;
        if n < 0 {
            return Err("must be non-negative");
        }
        Ok(Self::Capped(n))
    }
}

/// NLL（nat）の差 1 あたりのコスト（ADR 0002 §13.2 の `× 1000`）
pub const COST_PER_NAT: f32 = 1000.0;

#[derive(Clone, Debug, PartialEq)]
pub struct LmRankerConfig {
    /// プロンプトの形式（profile から。既定は zenz v3。`lm.model_kind` で上書きできる）
    pub format: PromptFormat,
    /// `rank()` が結果を待つ時間の上限。実際は `min(budget, 締め切りまでの残り)`（NFR-04）
    pub budget: Duration,
    /// 最後の要求からこの時間が経ったらモデルを解放する（NFR-11）
    pub idle_unload: Duration,
    /// モデルを GPU に載せているときの解放までの時間。None なら `idle_unload` と同じ。GPU は読み直しが重い
    /// （N150 の VM で約 18 秒。ADR 0059）ので、エンジンが Vulkan のビルドで長くする
    pub idle_unload_gpu: Option<Duration>,
    /// 加点は `alpha * (NLL - min NLL) * 1000`（dev 分割で調整する）
    pub alpha: f32,
    /// 1候補あたりの加算の上限（コスト）。`unlimited` で上限なし
    pub max_total: MaxTotal,
    /// 例外の上限（コスト）。`marked_cap_marks` の印のある候補は、`max_total` にかかわらずここで止める
    /// （`min(raw, max_total, marked_max_total)`。ADR 0090 §3.3）
    pub marked_max_total: i32,
    /// 例外の上限で止める印（`lm.marked_cap_marks` にカンマ区切りの名前で書く。評価で 1 つずつ外して比べる）
    pub marked_cap_marks: CandidateMarks,
    /// 加算の基準（`min NLL`）を、読みに合わない部品つなぎ（`RankInput::reading_mismatch`。#917）でない候補から取る。
    /// 部品つなぎの候補が基準より良くても加算は 0 で止まるので、基準の候補より有利にならない
    /// （辞書の点の差は残るので、1 位にならない保証ではない）
    pub mismatch_baseline: bool,
    /// プロンプトに入れる左文脈の末尾の文字数
    pub context_chars: usize,
    /// プロンプトに入れる右文脈の先頭の文字数（0 = 渡さない。#270）
    pub right_context_chars: usize,
    /// プロンプトの話題に入れる内容語の数
    pub topic_words: usize,
    /// 1回の要求で採点する候補の数の上限（プールの先頭から）
    pub max_candidates: usize,
    /// モデルの読み込みに失敗したあと、次に試すまでの時間
    pub load_retry: Duration,
    /// GPU があれば使う（設定 `engine.lm_compute` の `gpu`。`cpu` で偽。既定は真。ADR 0059 §2.5、ADR 0089 §8.6）。GPU が使えなければ CPU。
    /// Vulkan のビルドだけで効く（Metal は常に GPU、CPU だけのビルドは常に CPU）
    pub gpu: bool,
    /// 推論を別プロセス（`ikari-lm-host`）で動かすときの締め切りと断念の回数（ADR 0060 Q4）。
    /// 同じプロセスで動かすときは使わない
    pub host: HostLimits,
    /// モデルの読み込みが済むまで、`rank()` が結果を待たずに辞書の順で戻る（要求は送る）。表のモデル（別プロセスの子。
    /// 冷えた読み込みは十数秒〜）だけ真。zenz は読み込みが短いので、今までどおり待つ
    pub no_wait_while_loading: bool,
    /// 検証用の人工の遅延（`lm.debug_infer_scale`、`lm.debug_infer_extra_ms`。ADR 0065 §3.4）。
    /// feature `dev-knobs` のときだけある。製品のビルドでは、この 2 つのキーは未知のキーとして拒まれる
    #[cfg(feature = "dev-knobs")]
    pub debug_infer: crate::delay::DebugInfer,
}

impl Default for LmRankerConfig {
    /// zenz-v3.2 small の profile から作る（今までの既定と同じ値）
    fn default() -> Self {
        Self::for_profile(&ZENZ_V3_2_SMALL)
    }
}

impl LmRankerConfig {
    /// profile の値（形式、`alpha`、文脈の文字数）から作る。ほかの値はモデルに依らない既定（ADR 0060 §3）
    pub fn for_profile(profile: &ModelProfile) -> Self {
        Self {
            format: profile.format,
            budget: Duration::from_millis(DEFAULT_BUDGET_MS),
            idle_unload: Duration::from_secs(DEFAULT_IDLE_UNLOAD_SECS),
            idle_unload_gpu: None,
            alpha: profile.alpha,
            max_total: MaxTotal::Capped(DEFAULT_MAX_TOTAL),
            marked_max_total: DEFAULT_MARKED_MAX_TOTAL,
            marked_cap_marks: DEFAULT_MARKED_CAP_MARKS,
            mismatch_baseline: DEFAULT_MISMATCH_BASELINE,
            context_chars: profile.limits.context_chars,
            right_context_chars: profile.limits.right_context_chars,
            topic_words: DEFAULT_TOPIC_WORDS,
            max_candidates: DEFAULT_MAX_CANDIDATES,
            load_retry: Duration::from_secs(DEFAULT_LOAD_RETRY_SECS),
            gpu: DEFAULT_GPU,
            host: HostLimits::default(),
            no_wait_while_loading: false,
            #[cfg(feature = "dev-knobs")]
            debug_infer: crate::delay::DebugInfer::default(),
        }
    }
}

impl LmRankerConfig {
    /// `lm.` で始まるキーだけを読む（ほかのキーは他の Ranker のものとして無視する）。
    /// 未知の `lm.*` キーと、読めない値はエラー。古い `zenz.*` は、別名で受けずに「`lm.*` に改めた」と言って止める。
    ///
    /// キー: `lm.alpha`、`lm.max_total`（整数、または `unlimited` で上限なし。0 は加点 0）、
    /// `lm.marked_max_total`（例外の上限。整数）、`lm.marked_cap_marks`（止める印の名前のカンマ区切り。空は止める印なし）、
    /// `lm.mismatch_baseline`（`true` / `false`。#917）、`lm.budget_ms`、`lm.idle_unload_secs`、
    /// `lm.context_chars`、`lm.right_context_chars`、`lm.topic_words`、`lm.max_candidates`、`lm.load_retry_secs`、
    /// `lm.compute`（`neural-engine` / `gpu` / `cpu`。この経路（zenz）では `cpu` だけが GPU を使わない）、
    /// `lm.host_ready_ms`、`lm.host_request_ms`、`lm.host_max_failures`（別プロセスのとき。掃引用）
    pub fn from_kv(kv: &BTreeMap<String, String>) -> Result<Self, LmError> {
        let mut cfg = Self::default();
        for (key, value) in kv {
            if key.starts_with(LEGACY_CONFIG_PREFIX) {
                return Err(LmError::Config {
                    key: key.clone(),
                    message: format!(
                        "renamed: use `{CONFIG_PREFIX}*` instead of `{LEGACY_CONFIG_PREFIX}*`"
                    ),
                });
            }
            let Some(name) = key.strip_prefix(CONFIG_PREFIX) else {
                continue;
            };
            let bad = |message: &str| LmError::Config {
                key: key.clone(),
                message: format!("{message}: `{value}`"),
            };
            match name {
                "model_kind" => {
                    cfg.format = PromptFormat::parse(value)
                        .ok_or_else(|| bad("expected `zenz-v3` or `kanakanji-edge`"))?;
                }
                "alpha" => {
                    let v: f32 = value.trim().parse().map_err(|_| bad("not a number"))?;
                    if !v.is_finite() || v < 0.0 {
                        return Err(bad("must be a non-negative finite number"));
                    }
                    cfg.alpha = v;
                }
                "max_total" => {
                    cfg.max_total = MaxTotal::parse(value).map_err(bad)?;
                }
                "marked_max_total" => {
                    let v: i32 = value
                        .trim()
                        .parse()
                        .map_err(|_| bad("expected a non-negative integer"))?;
                    if v < 0 {
                        return Err(bad("must be non-negative"));
                    }
                    cfg.marked_max_total = v;
                }
                "marked_cap_marks" => {
                    cfg.marked_cap_marks = parse_marks(value).map_err(bad)?;
                }
                "mismatch_baseline" => {
                    cfg.mismatch_baseline = value
                        .trim()
                        .parse()
                        .map_err(|_| bad("expected `true` or `false`"))?;
                }
                "budget_ms" => {
                    cfg.budget = Duration::from_millis(
                        parse_u64(value).ok_or_else(|| bad("not an integer"))?,
                    );
                }
                "idle_unload_secs" => {
                    cfg.idle_unload =
                        Duration::from_secs(parse_u64(value).ok_or_else(|| bad("not an integer"))?);
                }
                "idle_unload_gpu_secs" => {
                    cfg.idle_unload_gpu = Some(Duration::from_secs(
                        parse_u64(value).ok_or_else(|| bad("not an integer"))?,
                    ));
                }
                "load_retry_secs" => {
                    cfg.load_retry =
                        Duration::from_secs(parse_u64(value).ok_or_else(|| bad("not an integer"))?);
                }
                "compute" => {
                    // zenz は GPU を使うか使わないかだけ（`Cpu` が使わない。`neural-engine` は GPU と同じ扱い）
                    cfg.gpu = match ComputeUnits::from_word(value.trim()) {
                        Some(ComputeUnits::Cpu) => false,
                        Some(_) => true,
                        None => return Err(bad("expected `neural-engine`, `gpu` or `cpu`")),
                    };
                }
                "host_ready_ms" => {
                    cfg.host.ready_deadline = Duration::from_millis(
                        parse_u64(value).ok_or_else(|| bad("not an integer"))?,
                    );
                }
                "host_request_ms" => {
                    cfg.host.request_deadline = Duration::from_millis(
                        parse_u64(value).ok_or_else(|| bad("not an integer"))?,
                    );
                }
                "host_max_failures" => {
                    let v: u32 = value.trim().parse().map_err(|_| bad("not an integer"))?;
                    if v == 0 {
                        return Err(bad("must be at least 1"));
                    }
                    cfg.host.max_failures = v;
                }
                #[cfg(feature = "dev-knobs")]
                "debug_infer_scale" => {
                    let v: f32 = value.trim().parse().map_err(|_| bad("not a number"))?;
                    if !v.is_finite() || v < crate::delay::MIN_SCALE {
                        return Err(bad("must be a finite number of at least 1"));
                    }
                    cfg.debug_infer.scale = v;
                }
                #[cfg(feature = "dev-knobs")]
                "debug_infer_extra_ms" => {
                    cfg.debug_infer.extra = Duration::from_millis(
                        parse_u64(value).ok_or_else(|| bad("not an integer"))?,
                    );
                }
                "context_chars" => {
                    cfg.context_chars = parse_usize(value).ok_or_else(|| bad("not an integer"))?;
                }
                "right_context_chars" => {
                    cfg.right_context_chars =
                        parse_usize(value).ok_or_else(|| bad("not an integer"))?;
                }
                "topic_words" => {
                    cfg.topic_words = parse_usize(value).ok_or_else(|| bad("not an integer"))?;
                }
                "max_candidates" => {
                    let v = parse_usize(value).ok_or_else(|| bad("not an integer"))?;
                    if v == 0 {
                        return Err(bad("must be at least 1"));
                    }
                    cfg.max_candidates = v;
                }
                _ => {
                    return Err(LmError::Config {
                        key: key.clone(),
                        message: "unknown key".to_owned(),
                    });
                }
            }
        }
        Ok(cfg)
    }
}

/// 印の名前のカンマ区切り（`learned,left_compound`）を読む。空の値は「止める印なし」。未知の名前と空の要素は誤り
fn parse_marks(value: &str) -> Result<CandidateMarks, &'static str> {
    let v = value.trim();
    if v.is_empty() {
        return Ok(CandidateMarks::EMPTY);
    }
    let mut marks = CandidateMarks::EMPTY;
    for name in v.split(',') {
        let mark = CandidateMarks::from_name(name.trim()).ok_or(
            "expected comma-separated names from learned, left_compound, new_word, town, frequent_compound",
        )?;
        marks.insert(mark);
    }
    Ok(marks)
}

fn parse_u64(s: &str) -> Option<u64> {
    s.trim().parse().ok()
}

fn parse_usize(s: &str) -> Option<usize> {
    s.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kv(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn defaults_match_the_adr() {
        let c = LmRankerConfig::default();
        assert_eq!(c.budget, Duration::from_millis(300));
        assert_eq!(c.idle_unload, Duration::from_secs(300));
        assert_eq!(c.context_chars, 40);
        assert_eq!(c.right_context_chars, 10);
        assert_eq!(c.topic_words, 3);
    }

    #[test]
    fn max_total_reads_integer_unlimited_and_keeps_zero_as_a_cap() {
        let get =
            |v: &str| LmRankerConfig::from_kv(&kv(&[("lm.max_total", v)])).map(|c| c.max_total);
        assert_eq!(
            LmRankerConfig::default().max_total,
            MaxTotal::Capped(DEFAULT_MAX_TOTAL)
        );
        assert_eq!(get("1500").unwrap(), MaxTotal::Capped(1500));
        assert_eq!(get(" 12000 ").unwrap(), MaxTotal::Capped(12000));
        // 0 は今までどおり「加点 0」。無制限ではない
        assert_eq!(get("0").unwrap(), MaxTotal::Capped(0));
        assert_eq!(get("unlimited").unwrap(), MaxTotal::Unlimited);
        assert_eq!(get(" unlimited ").unwrap(), MaxTotal::Unlimited);
    }

    #[test]
    fn idle_unload_gpu_is_unset_by_default_and_read_from_kv() {
        assert_eq!(LmRankerConfig::default().idle_unload_gpu, None);
        let c = LmRankerConfig::from_kv(&kv(&[("lm.idle_unload_gpu_secs", "1800")])).unwrap();
        assert_eq!(c.idle_unload_gpu, Some(Duration::from_secs(1800)));
    }

    #[test]
    fn gpu_defaults_on_and_reads_on_off() {
        assert!(LmRankerConfig::default().gpu);
        assert!(
            !LmRankerConfig::from_kv(&kv(&[("lm.compute", "cpu")]))
                .unwrap()
                .gpu
        );
        assert!(
            LmRankerConfig::from_kv(&kv(&[("lm.compute", "gpu")]))
                .unwrap()
                .gpu
        );
        assert!(LmRankerConfig::from_kv(&kv(&[("lm.compute", "maybe")])).is_err());
    }

    #[test]
    fn from_kv_overrides_and_ignores_other_prefixes() {
        let c = LmRankerConfig::from_kv(&kv(&[
            ("lm.alpha", "0.5"),
            ("lm.budget_ms", "50"),
            ("lm.idle_unload_secs", "10"),
            ("topic.weight", "123"),
            ("surface_bonus", "9"),
        ]))
        .unwrap();
        assert_eq!(c.alpha, 0.5);
        assert_eq!(c.budget, Duration::from_millis(50));
        assert_eq!(c.idle_unload, Duration::from_secs(10));
        assert_eq!(c.max_total, LmRankerConfig::default().max_total);
    }

    #[test]
    fn model_kind_defaults_to_zenz_and_parses_both_names() {
        assert_eq!(LmRankerConfig::default().format, PromptFormat::ZenzV3);
        let c = LmRankerConfig::from_kv(&kv(&[("lm.model_kind", "kanakanji-edge")])).unwrap();
        assert_eq!(c.format, PromptFormat::KanakanjiEdge);
        let c = LmRankerConfig::from_kv(&kv(&[("lm.model_kind", "zenz-v3")])).unwrap();
        assert_eq!(c.format, PromptFormat::ZenzV3);
        assert!(LmRankerConfig::from_kv(&kv(&[("lm.model_kind", "gpt")])).is_err());
    }

    #[test]
    fn host_limits_are_read_from_kv() {
        let c = LmRankerConfig::from_kv(&kv(&[
            ("lm.host_ready_ms", "1500"),
            ("lm.host_request_ms", "250"),
            ("lm.host_max_failures", "5"),
        ]))
        .unwrap();
        assert_eq!(c.host.ready_deadline, Duration::from_millis(1500));
        assert_eq!(c.host.request_deadline, Duration::from_millis(250));
        assert_eq!(c.host.max_failures, 5);
        assert_eq!(LmRankerConfig::default().host, HostLimits::default());
        assert!(LmRankerConfig::from_kv(&kv(&[("lm.host_max_failures", "0")])).is_err());
    }

    /// 製品のビルド（feature `dev-knobs` なし）では、人工の遅延のキーは未知のキーで、拒まれる（ADR 0065 §3.4）
    #[cfg(not(feature = "dev-knobs"))]
    #[test]
    fn debug_infer_keys_are_unknown_without_dev_knobs() {
        for k in ["lm.debug_infer_scale", "lm.debug_infer_extra_ms"] {
            assert!(LmRankerConfig::from_kv(&kv(&[(k, "3")])).is_err(), "{k}");
        }
    }

    #[cfg(feature = "dev-knobs")]
    #[test]
    fn debug_infer_keys_are_read_with_dev_knobs() {
        let c = LmRankerConfig::from_kv(&kv(&[
            ("lm.debug_infer_scale", "3"),
            ("lm.debug_infer_extra_ms", "40"),
        ]))
        .unwrap();
        assert_eq!(c.debug_infer.scale, 3.0);
        assert_eq!(c.debug_infer.extra, Duration::from_millis(40));
        assert!(LmRankerConfig::default().debug_infer.is_noop());
        for (k, v) in [
            ("lm.debug_infer_scale", "0.5"),
            ("lm.debug_infer_scale", "inf"),
            ("lm.debug_infer_scale", "x"),
            ("lm.debug_infer_extra_ms", "-1"),
        ] {
            assert!(LmRankerConfig::from_kv(&kv(&[(k, v)])).is_err(), "{k}={v}");
        }
    }

    #[test]
    fn marked_cap_defaults_to_the_current_cap_and_learned_and_left_compound() {
        let c = LmRankerConfig::default();
        assert_eq!(c.marked_max_total, 6000);
        assert_eq!(c.marked_max_total, DEFAULT_MAX_TOTAL);
        assert_eq!(
            c.marked_cap_marks,
            CandidateMarks::LEARNED | CandidateMarks::LEFT_COMPOUND
        );
    }

    #[test]
    fn marked_cap_keys_are_read() {
        let c = LmRankerConfig::from_kv(&kv(&[
            ("lm.marked_max_total", " 9000 "),
            ("lm.marked_cap_marks", "learned, town"),
        ]))
        .unwrap();
        assert_eq!(c.marked_max_total, 9000);
        assert_eq!(
            c.marked_cap_marks,
            CandidateMarks::LEARNED | CandidateMarks::TOWN
        );
        let get = |v: &str| {
            LmRankerConfig::from_kv(&kv(&[("lm.marked_cap_marks", v)])).map(|c| c.marked_cap_marks)
        };
        assert_eq!(get("").unwrap(), CandidateMarks::EMPTY);
        assert_eq!(get("left_compound").unwrap(), CandidateMarks::LEFT_COMPOUND);
        assert_eq!(
            get("new_word,frequent_compound").unwrap(),
            CandidateMarks::NEW_WORD | CandidateMarks::FREQUENT_COMPOUND
        );
        assert_eq!(
            LmRankerConfig::from_kv(&kv(&[("lm.marked_max_total", "0")]))
                .unwrap()
                .marked_max_total,
            0
        );
    }

    #[test]
    fn mismatch_baseline_is_off_by_default_and_reads_true_or_false() {
        assert!(!LmRankerConfig::default().mismatch_baseline);
        let get = |v: &str| {
            LmRankerConfig::from_kv(&kv(&[("lm.mismatch_baseline", v)]))
                .map(|c| c.mismatch_baseline)
        };
        assert!(get(" true ").unwrap());
        assert!(!get("false").unwrap());
        for bad in ["", "1", "on", "True"] {
            assert!(get(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn from_kv_rejects_bad_marked_cap_values() {
        for (k, v) in [
            ("lm.marked_max_total", "-1"),
            ("lm.marked_max_total", "unlimited"),
            ("lm.marked_max_total", "1.5"),
            ("lm.marked_max_total", ""),
            ("lm.marked_cap_marks", "Learned"),
            ("lm.marked_cap_marks", "learned,"),
            ("lm.marked_cap_marks", "learned;town"),
            ("lm.marked_cap_marks", "unknown"),
        ] {
            assert!(LmRankerConfig::from_kv(&kv(&[(k, v)])).is_err(), "{k}={v}");
        }
    }

    #[test]
    fn from_kv_rejects_bad_values() {
        for (k, v) in [
            ("lm.alpha", "x"),
            ("lm.alpha", "-1"),
            ("lm.alpha", "inf"),
            ("lm.alpha", "NaN"),
            ("lm.max_total", "-5"),
            ("lm.max_total", "Unlimited"),
            ("lm.max_total", "1.5"),
            ("lm.max_total", ""),
            ("lm.budget_ms", "-1"),
            ("lm.max_candidates", "0"),
            ("lm.nonexistent", "1"),
        ] {
            assert!(LmRankerConfig::from_kv(&kv(&[(k, v)])).is_err(), "{k}={v}");
        }
    }

    #[test]
    fn legacy_zenz_keys_are_refused_with_a_rename_message() {
        for k in [
            "zenz.alpha",
            "zenz.gpu",
            "zenz.max_total",
            "zenz.nonexistent",
        ] {
            match LmRankerConfig::from_kv(&kv(&[(k, "1")])) {
                Err(LmError::Config { key, message }) => {
                    assert_eq!(key, k);
                    assert!(message.contains("renamed"), "{message}");
                }
                other => panic!("{k}: {other:?}"),
            }
        }
    }
}
