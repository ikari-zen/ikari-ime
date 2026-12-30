//! `settings.tsv` のうち、エンジンが読むキー（docs/phase2-contract.md §3）。
//!
//! 形式は `キー<TAB>値`。`#` で始まる行と空行は無視する。未知のキーと不正な値は無視して既定値を使う
//! （入力を止めない）。ファイルがなければ既定値。

use std::io;
use std::path::Path;
use std::time::Duration;

use ikari_stack::lm_cage::ComputeUnits;

use crate::model_select::ModelChoice;

pub const SETTINGS_FILE_NAME: &str = "settings.tsv";

const COMMENT_PREFIX: char = '#';
const SEPARATOR: char = '\t';
const KEY_LM: &str = "engine.lm";
const KEY_IDLE_UNLOAD_SECS: &str = "engine.idle_unload_secs";
const KEY_LM_DEADLINE_MS: &str = "engine.lm_deadline_ms";
/// 計算の装置（ADR 0089 §8.6、§19 Q4。`engine.lm_gpu` を置き換えた。古いキーは読まない）
const KEY_LM_COMPUTE: &str = "engine.lm_compute";
const KEY_CONVERT_WAIT_MS: &str = "engine.convert_wait_ms";
const KEY_PACK_IT: &str = "dict.pack_it";
const KEY_POSTAL_JAPANESE: &str = "postal.japanese";
const KEY_POSTAL_ENGLISH: &str = "postal.english";
const KEY_POSTAL_TE_PREFIX: &str = "postal.te_prefix";
const KEY_UNICODE_NOTATION: &str = "unicode.notation";
const KEY_DATE_WEEKDAY_DATES: &str = "date.weekday_dates";
const KEY_LM_MODEL: &str = "lm.model";
const VALUE_ON: &str = "on";
const VALUE_OFF: &str = "off";

/// `postal.japanese` の既定（住所 ↔ 郵便番号。ADR 0032）
pub const DEFAULT_POSTAL_JAPANESE: bool = true;
/// `postal.english` の既定（英語のモードで郵便番号の候補。殻が使う。ADR 0032 §9）
pub const DEFAULT_POSTAL_ENGLISH: bool = false;
/// `postal.te_prefix` の既定（`て` + 郵便番号 → 〒つき。ADR 0032 §8）
pub const DEFAULT_POSTAL_TE_PREFIX: bool = false;
/// `unicode.notation` の既定（1 文字のかな → `U+3042`）
pub const DEFAULT_UNICODE_NOTATION: bool = false;
/// `date.weekday_dates` の既定（曜日の読みに直近の日付の候補を足す。#265）
pub const DEFAULT_DATE_WEEKDAY_DATES: bool = false;

/// このビルドで `neural-engine` を使えるか（Neural Engine は macOS の ikari-reranker だけ。zenz（`lm-zenz` のビルド）と
/// ほかの OS では使えない。ADR 0089 §8.6）
pub const LM_COMPUTE_NEURAL_ENGINE_AVAILABLE: bool =
    cfg!(target_vendor = "apple") && !cfg!(feature = "lm-zenz");

/// `engine.lm_compute` の既定（ADR 0089 §8.6）。macOS の製品（reranker）は Neural Engine。Windows と `lm-zenz` の
/// ビルド（zenz）は GPU（今までの `engine.lm_gpu` の既定のオン。GPU があれば使う。なければ CPU。2026-11-14 ユーザー決定。
/// ADR 0059 §2.5）
pub const DEFAULT_LM_COMPUTE: ComputeUnits = if LM_COMPUTE_NEURAL_ENGINE_AVAILABLE {
    ComputeUnits::NeuralEngine
} else {
    ComputeUnits::Gpu
};

/// `engine.lm_compute` の値を読む。このビルドで使えない語・知らない語は None（呼び出し側は既定に倒し、ログに 1 行書く。
/// 誤りにはしない。ADR 0089 §8.6）。書ける語の一覧は `ikari_resource::platform::lm_compute_choices`（殻と同じ）
pub fn parse_lm_compute(value: &str) -> Option<ComputeUnits> {
    if !ikari_resource::platform::lm_compute_choices().contains(&value) {
        return None;
    }
    ComputeUnits::from_word(value)
        .filter(|c| *c != ComputeUnits::NeuralEngine || LM_COMPUTE_NEURAL_ENGINE_AVAILABLE)
}

/// モデルを GPU に載せているとき、`engine.idle_unload_secs` が設定ファイルに無い場合の解放までの秒数（30 分）。
/// **計測なしの暫定値。ユーザー了承済み（2026-11-14）**（GPU の読み直しは N150 の VM で約 18 秒。ADR 0059）。CPU の既定（300 秒）は変えない
pub const DEFAULT_IDLE_UNLOAD_GPU_SECS: u32 = 1800;

/// `engine.lm_deadline_ms` の既定（先行計算で LM を待つ締め切り。`LmBudget.max` の既定と同じ）
pub const DEFAULT_LM_DEADLINE_MS: u32 = 300;
/// `engine.lm_deadline_ms` の範囲（暫定）。範囲外は丸める
pub const LM_DEADLINE_MS_RANGE: (u32, u32) = (50, 2000);
/// `engine.convert_wait_ms` の既定（Space で、先行計算の結果だけを待つ長さ。過ぎたら、先行計算とその場の変換の
/// 先にできたほうを返す）。100 はユーザー決定（2026-12-26。#808）
pub const DEFAULT_CONVERT_WAIT_MS: u32 = 100;
/// `engine.convert_wait_ms` の範囲（暫定。0 = 待たない）。範囲外は丸める
pub const CONVERT_WAIT_MS_RANGE: (u32, u32) = (0, 200);

fn parse_switch(value: &str) -> Option<bool> {
    match value {
        VALUE_ON => Some(true),
        VALUE_OFF => Some(false),
        _ => None,
    }
}

/// 設定ファイルに書かれていたものだけを持つ（書かれていなければ None）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    /// `engine.lm`
    pub lm: Option<bool>,
    /// `engine.idle_unload_secs`（0 = 解放しない）
    pub idle_unload_secs: Option<u32>,
    /// `engine.lm_compute`（読み取りは `lm_compute_or_default`）
    pub lm_compute: Option<ComputeUnits>,
    /// `engine.lm_compute` に、このビルドで使えない語が書いてあって無視した（エンジンがログに 1 行書く。ADR 0089 §8.6）
    pub lm_compute_ignored: bool,
    /// `engine.lm_deadline_ms`（書かれた値のまま。丸めは `lm_deadline_or_default`）
    pub lm_deadline_ms: Option<u32>,
    /// `engine.convert_wait_ms`（書かれた値のまま。丸めは `convert_wait_or_default`）
    pub convert_wait_ms: Option<u32>,
    /// `dict.pack_it`（IT の語彙集。既定は on。ADR 0012 B20-4）
    pub pack_it: Option<bool>,
    /// `postal.japanese`（既定は on。ADR 0032）
    pub postal_japanese: Option<bool>,
    /// `postal.english`（既定は off。ADR 0032）
    pub postal_english: Option<bool>,
    /// `postal.te_prefix`（既定は off。ADR 0032）
    pub postal_te_prefix: Option<bool>,
    /// `unicode.notation`（既定は off）
    pub unicode_notation: Option<bool>,
    /// `date.weekday_dates`（既定は off）
    pub date_weekday_dates: Option<bool>,
    /// `lm.model`（使うモデルの ID。無い・形の合わない値は既定のモデル。ADR 0060 §7）
    pub lm_model: Option<ModelChoice>,
}

impl Settings {
    /// GPU のときの解放までの秒数。設定ファイルの `engine.idle_unload_secs` が明示されていればそれ（GPU でも CPU でも
    /// 同じ値。`0` = 解放しない）、なければ `DEFAULT_IDLE_UNLOAD_GPU_SECS`。戻り値の `None` は解放しない
    pub fn idle_unload_gpu_secs(&self) -> Option<u32> {
        let secs = self
            .idle_unload_secs
            .unwrap_or(DEFAULT_IDLE_UNLOAD_GPU_SECS);
        (secs != 0).then_some(secs)
    }

    /// LM の計算の装置（既定は [`DEFAULT_LM_COMPUTE`]。zenz の GPU は、使えない機械では CPU に落ちる）
    pub fn lm_compute_or_default(&self) -> ComputeUnits {
        self.lm_compute.unwrap_or(DEFAULT_LM_COMPUTE)
    }

    /// 先行計算で LM を待てる締め切り。範囲外は範囲に丸める
    pub fn lm_deadline_or_default(&self) -> Duration {
        let (lo, hi) = LM_DEADLINE_MS_RANGE;
        let ms = self.lm_deadline_ms.unwrap_or(DEFAULT_LM_DEADLINE_MS);
        Duration::from_millis(u64::from(ms.clamp(lo, hi)))
    }

    /// Space で先行計算の結果だけを待つ長さ。範囲外は範囲に丸める
    pub fn convert_wait_or_default(&self) -> Duration {
        let (lo, hi) = CONVERT_WAIT_MS_RANGE;
        let ms = self.convert_wait_ms.unwrap_or(DEFAULT_CONVERT_WAIT_MS);
        Duration::from_millis(u64::from(ms.clamp(lo, hi)))
    }

    pub fn postal_japanese_or_default(&self) -> bool {
        self.postal_japanese.unwrap_or(DEFAULT_POSTAL_JAPANESE)
    }

    pub fn postal_english_or_default(&self) -> bool {
        self.postal_english.unwrap_or(DEFAULT_POSTAL_ENGLISH)
    }

    pub fn postal_te_prefix_or_default(&self) -> bool {
        self.postal_te_prefix.unwrap_or(DEFAULT_POSTAL_TE_PREFIX)
    }

    pub fn unicode_notation_or_default(&self) -> bool {
        self.unicode_notation.unwrap_or(DEFAULT_UNICODE_NOTATION)
    }

    pub fn date_weekday_dates_or_default(&self) -> bool {
        self.date_weekday_dates
            .unwrap_or(DEFAULT_DATE_WEEKDAY_DATES)
    }
}

pub fn parse(text: &str) -> Settings {
    let mut settings = Settings::default();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with(COMMENT_PREFIX) {
            continue;
        }
        let Some((key, value)) = line.split_once(SEPARATOR) else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            KEY_LM => match value {
                VALUE_ON => settings.lm = Some(true),
                VALUE_OFF => settings.lm = Some(false),
                _ => {}
            },
            KEY_LM_COMPUTE => {
                settings.lm_compute = parse_lm_compute(value);
                settings.lm_compute_ignored = settings.lm_compute.is_none();
            }
            KEY_PACK_IT => match value {
                VALUE_ON => settings.pack_it = Some(true),
                VALUE_OFF => settings.pack_it = Some(false),
                _ => {}
            },
            KEY_POSTAL_JAPANESE => settings.postal_japanese = parse_switch(value),
            KEY_POSTAL_ENGLISH => settings.postal_english = parse_switch(value),
            KEY_POSTAL_TE_PREFIX => settings.postal_te_prefix = parse_switch(value),
            KEY_UNICODE_NOTATION => settings.unicode_notation = parse_switch(value),
            KEY_DATE_WEEKDAY_DATES => settings.date_weekday_dates = parse_switch(value),
            KEY_IDLE_UNLOAD_SECS => {
                if let Ok(secs) = value.parse::<u32>() {
                    settings.idle_unload_secs = Some(secs);
                }
            }
            // ID だけを受ける（プリセットの ID か `user-<12 桁>`）。パスやほかの値は無視して既定のモデル（D-4 の条件 4）
            KEY_LM_MODEL => settings.lm_model = ModelChoice::parse(value),
            KEY_LM_DEADLINE_MS => settings.lm_deadline_ms = value.parse().ok(),
            KEY_CONVERT_WAIT_MS => settings.convert_wait_ms = value.parse().ok(),
            _ => {}
        }
    }
    settings
}

/// この実行物が `lm.model`（モデルの自由指定とプリセットの ID）と、モデルの取り込み（`inbox/`）を読むか
/// （ADR 0089 §0 の 14）。製品の LM は 1 つなので、macOS の製品は読まない。段 2 つきで自由指定を出す OS
/// （Windows。`USER_MODELS_OFFERED`）、開発用の feature `lm-zenz`、開発用のビルド（`dev-knobs`）、テストは読む
pub const fn reads_lm_model() -> bool {
    reads_lm_model_with(
        ikari_resource::platform::USER_MODELS_OFFERED,
        cfg!(any(test, feature = "lm-zenz", feature = "dev-knobs")),
    )
}

const fn reads_lm_model_with(user_models_offered: bool, development: bool) -> bool {
    user_models_offered || development
}

/// 設定ファイルがあるのに読めなかった理由の種類（ログに書く語。ADR 0073 §5）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SettingsReadFailure {
    /// 通常のファイルではない
    NotRegularFile,
    /// 上限（`MAX_SETTINGS_FILE_BYTES`）を超える
    TooLarge,
    NotUtf8,
    PermissionDenied,
    /// そのほかの入出力の誤り
    Io,
}

impl SettingsReadFailure {
    pub(crate) fn as_word(self) -> &'static str {
        match self {
            SettingsReadFailure::NotRegularFile => "not_regular_file",
            SettingsReadFailure::TooLarge => "too_large",
            SettingsReadFailure::NotUtf8 => "not_utf8",
            SettingsReadFailure::PermissionDenied => "permission_denied",
            SettingsReadFailure::Io => "io",
        }
    }

    /// ファイルがないのはふつうの状態なので None
    fn from_error(error: &io::Error) -> Option<SettingsReadFailure> {
        match error.kind() {
            io::ErrorKind::NotFound => None,
            io::ErrorKind::InvalidInput => Some(SettingsReadFailure::NotRegularFile),
            io::ErrorKind::FileTooLarge => Some(SettingsReadFailure::TooLarge),
            io::ErrorKind::InvalidData => Some(SettingsReadFailure::NotUtf8),
            io::ErrorKind::PermissionDenied => Some(SettingsReadFailure::PermissionDenied),
            _ => Some(SettingsReadFailure::Io),
        }
    }
}

/// 読めなければ既定値。ファイルがあるのに読めなかったときは、その理由の種類も返す（呼び出し側がログに 1 行書く）。
/// 読み方は殻（`shell-core` の `SettingsStore`）と同じ
pub(crate) fn load(data_dir: &Path) -> (Settings, Option<SettingsReadFailure>) {
    let text = match ikari_textfile::read_to_string_limited_no_follow(
        data_dir.join(SETTINGS_FILE_NAME),
        ikari_textfile::MAX_SETTINGS_FILE_BYTES,
    ) {
        Ok(text) => text,
        Err(error) => {
            return (Settings::default(), SettingsReadFailure::from_error(&error));
        }
    };
    let mut settings = parse(&text);
    if !reads_lm_model() {
        settings.lm_model = None;
    }
    (settings, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 製品（自由指定を出さない OS で、開発用でもない）は `lm.model` を読まない。ほかは読む（ADR 0089 §0 の 14）
    #[test]
    fn the_product_does_not_read_lm_model_but_windows_and_development_do() {
        assert!(!reads_lm_model_with(false, false));
        assert!(reads_lm_model_with(true, false));
        assert!(reads_lm_model_with(false, true));
        // このテストのビルドは開発用に当たる
        assert!(reads_lm_model());
    }

    #[test]
    fn reads_the_engine_keys() {
        let s = parse("# c\n\nengine.lm\toff\nengine.idle_unload_secs\t60\ninput.method\tkana\n");
        assert_eq!(
            s,
            Settings {
                lm: Some(false),
                idle_unload_secs: Some(60),
                pack_it: None,
                ..Settings::default()
            }
        );
    }

    #[test]
    fn lm_model_takes_only_ids() {
        let s = parse("lm.model\tzenz-small\n");
        assert_eq!(s.lm_model.map(|c| c.id()), Some("zenz-small".to_owned()));
        let s = parse("lm.model\tuser-ba7816bf8f01\n");
        assert_eq!(
            s.lm_model.map(|c| c.id()),
            Some("user-ba7816bf8f01".to_owned())
        );
        for bad in [
            "/tmp/evil.gguf",
            "../models/x.gguf",
            "user-ba7816bf8f01.gguf",
            "USER-BA7816BF8F01",
            "zenz-v3.2-small-Q5_K_M.gguf",
            "",
        ] {
            assert_eq!(parse(&format!("lm.model\t{bad}\n")).lm_model, None, "{bad}");
        }
    }

    #[test]
    fn load_reads_lf_crlf_and_bom_files() {
        let dir =
            std::env::temp_dir().join(format!("ikari-engine-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (v, text) in
            ikari_textfile::testing::read_variants("engine.lm\toff\nengine.idle_unload_secs\t60\n")
        {
            std::fs::write(dir.join(SETTINGS_FILE_NAME), text).unwrap();
            let (s, failure) = load(&dir);
            assert_eq!(failure, None, "{v:?}");
            assert_eq!(s.lm, Some(false), "{v:?}");
            assert_eq!(s.idle_unload_secs, Some(60), "{v:?}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn read_failures_map_to_fixed_words() {
        let word = |kind: io::ErrorKind| {
            SettingsReadFailure::from_error(&kind.into()).map(SettingsReadFailure::as_word)
        };
        assert_eq!(word(io::ErrorKind::NotFound), None);
        assert_eq!(word(io::ErrorKind::InvalidInput), Some("not_regular_file"));
        assert_eq!(word(io::ErrorKind::FileTooLarge), Some("too_large"));
        assert_eq!(word(io::ErrorKind::InvalidData), Some("not_utf8"));
        assert_eq!(
            word(io::ErrorKind::PermissionDenied),
            Some("permission_denied")
        );
        assert_eq!(word(io::ErrorKind::Other), Some("io"));
    }

    #[test]
    fn reads_the_pack_switch() {
        assert_eq!(parse("dict.pack_it\toff\n").pack_it, Some(false));
        assert_eq!(parse("dict.pack_it\ton\n").pack_it, Some(true));
        assert_eq!(parse("dict.pack_it\tmaybe\n").pack_it, None);
        assert_eq!(parse("").pack_it, None);
    }

    #[test]
    fn postal_keys_have_defaults_and_read_both_values() {
        let none = parse("");
        assert_eq!(none.postal_japanese, None);
        assert!(none.postal_japanese_or_default());
        assert!(!none.postal_english_or_default());
        assert!(!none.postal_te_prefix_or_default());
        let s = parse("postal.japanese\toff\npostal.english\ton\npostal.te_prefix\ton\n");
        assert_eq!(s.postal_japanese, Some(false));
        assert_eq!(s.postal_english, Some(true));
        assert_eq!(s.postal_te_prefix, Some(true));
        assert!(!s.postal_japanese_or_default());
        assert!(s.postal_english_or_default() && s.postal_te_prefix_or_default());
        // 不正な値は書かれていないものとして扱う（既定に戻る）
        let bad = parse("postal.japanese\tmaybe\npostal.te_prefix\t1\n");
        assert_eq!(bad, Settings::default());
    }

    #[test]
    fn unicode_notation_defaults_off_and_reads_both_values() {
        assert!(!parse("").unicode_notation_or_default());
        assert!(parse("unicode.notation\ton\n").unicode_notation_or_default());
        assert_eq!(
            parse("unicode.notation\toff\n").unicode_notation,
            Some(false)
        );
        assert_eq!(parse("unicode.notation\t1\n"), Settings::default());
    }

    #[test]
    fn date_weekday_dates_defaults_off_and_reads_both_values() {
        assert!(!parse("").date_weekday_dates_or_default());
        assert!(parse("date.weekday_dates\ton\n").date_weekday_dates_or_default());
        assert_eq!(
            parse("date.weekday_dates\toff\n").date_weekday_dates,
            Some(false)
        );
        assert_eq!(parse("date.weekday_dates\t1\n"), Settings::default());
    }

    #[test]
    fn gpu_idle_unload_is_longer_unless_explicit() {
        assert_eq!(
            parse("").idle_unload_gpu_secs(),
            Some(DEFAULT_IDLE_UNLOAD_GPU_SECS)
        );
        assert_eq!(
            parse("engine.idle_unload_secs\t60\n").idle_unload_gpu_secs(),
            Some(60)
        );
        assert_eq!(
            parse("engine.idle_unload_secs\t0\n").idle_unload_gpu_secs(),
            None
        );
    }

    #[test]
    fn lm_compute_defaults_per_platform_and_reads_the_words() {
        let default = if LM_COMPUTE_NEURAL_ENGINE_AVAILABLE {
            ComputeUnits::NeuralEngine
        } else {
            ComputeUnits::Gpu
        };
        assert_eq!(parse("").lm_compute_or_default(), default);
        assert_eq!(
            parse("engine.lm_compute\tcpu\n").lm_compute,
            Some(ComputeUnits::Cpu)
        );
        assert_eq!(
            parse("engine.lm_compute\tgpu\n").lm_compute_or_default(),
            ComputeUnits::Gpu
        );
        // Neural Engine は macOS の製品だけ。ほかでは無視して既定（無視した印が立つ）
        let ne = parse("engine.lm_compute\tneural-engine\n");
        assert_eq!(
            ne.lm_compute,
            LM_COMPUTE_NEURAL_ENGINE_AVAILABLE.then_some(ComputeUnits::NeuralEngine)
        );
        assert_eq!(ne.lm_compute_ignored, !LM_COMPUTE_NEURAL_ENGINE_AVAILABLE);
        // 書き方が違う値は無視して既定。誤りにはせず、印だけ立てる
        let bad = parse("engine.lm_compute\toff\n");
        assert_eq!(bad.lm_compute, None);
        assert!(bad.lm_compute_ignored);
        assert_eq!(bad.lm_compute_or_default(), default);
        assert!(!parse("engine.lm_compute\tcpu\n").lm_compute_ignored);
        // 古いキー `engine.lm_gpu` は読まない（互換を持たない。ADR 0089 §19 Q4）
        assert_eq!(parse("engine.lm_gpu\toff\n"), Settings::default());
    }

    /// エンジンが読める語と、殻（`shell-core` の `lm_compute_word_is_valid`）が受ける語は、同じ一覧
    /// （`ikari_resource::platform::lm_compute_choices`）から決まる。エンジンだけが、このビルドで使えない語（`lm-zenz` の
    /// `neural-engine`）を外す
    #[test]
    fn engine_words_follow_the_shared_choices() {
        for word in ["neural-engine", "gpu", "cpu", "on", "ane", ""] {
            let offered = ikari_resource::platform::lm_compute_choices().contains(&word);
            let usable = !(word == "neural-engine" && !LM_COMPUTE_NEURAL_ENGINE_AVAILABLE);
            assert_eq!(
                parse_lm_compute(word).is_some(),
                offered && usable,
                "{word}"
            );
        }
    }

    /// エンジンの設定のキーと、ranker の kv の改めた後のキー（`lm.*`）は同じ名前を作らない（ADR 0089 §10）
    #[test]
    fn engine_keys_do_not_collide_with_ranker_lm_keys() {
        for key in [KEY_LM_MODEL, KEY_LM_COMPUTE, KEY_LM, KEY_LM_DEADLINE_MS] {
            assert!(!ikari_stack::lm_keys::ALL.contains(&key), "{key}");
        }
    }

    #[test]
    fn bad_values_and_unknown_keys_are_ignored() {
        let s = parse("engine.lm\tmaybe\nengine.idle_unload_secs\t-1\nx\ty\nno tab line\n");
        assert_eq!(s, Settings::default());
        assert_eq!(
            parse("engine.idle_unload_secs\t0\n").idle_unload_secs,
            Some(0)
        );
        assert_eq!(parse("engine.lm\ton\r\n").lm, Some(true));
    }

    /// 検証用の人工の遅延（ADR 0065 §3.4）は、利用者の設定ファイルからは届かない。
    /// エンジンは `lm.*` を読まず（`Settings` に欄がない）、Stack の `ranker_config` も渡さない
    #[test]
    fn debug_infer_keys_in_the_settings_file_are_ignored() {
        let s = parse("lm.debug_infer_scale\t6\nlm.debug_infer_extra_ms\t500\n");
        assert_eq!(s, Settings::default());
        assert!(
            crate::stack_options(0, ikari_core::LmBudget::default())
                .ranker_config
                .is_empty()
        );
    }

    #[test]
    fn timeout_keys_default_to_the_current_constants() {
        let none = parse("");
        assert_eq!(none.lm_deadline_ms, None);
        assert_eq!(none.lm_deadline_or_default(), Duration::from_millis(300));
        assert_eq!(none.convert_wait_or_default(), Duration::from_millis(100));
    }

    #[test]
    fn timeout_keys_are_read_and_clamped() {
        let s = parse("engine.lm_deadline_ms\t500\nengine.convert_wait_ms\t0\n");
        assert_eq!(s.lm_deadline_or_default(), Duration::from_millis(500));
        assert_eq!(s.convert_wait_or_default(), Duration::ZERO);
        let low = parse("engine.lm_deadline_ms\t1\n");
        assert_eq!(low.lm_deadline_or_default(), Duration::from_millis(50));
        let high = parse("engine.lm_deadline_ms\t99999\nengine.convert_wait_ms\t99999\n");
        assert_eq!(high.lm_deadline_or_default(), Duration::from_millis(2000));
        assert_eq!(high.convert_wait_or_default(), Duration::from_millis(200));
    }

    #[test]
    fn bad_timeout_values_fall_back_to_the_default() {
        let s = parse("engine.lm_deadline_ms\t-1\nengine.convert_wait_ms\tabc\n");
        assert_eq!(s, Settings::default());
        assert_eq!(s.lm_deadline_or_default(), Duration::from_millis(300));
        assert_eq!(s.convert_wait_or_default(), Duration::from_millis(100));
    }

    #[test]
    fn missing_file_is_the_default() {
        assert_eq!(
            load(Path::new("/nonexistent/ikari")),
            (Settings::default(), None)
        );
    }
}
