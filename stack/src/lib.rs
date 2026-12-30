//! ikari-stack: Converter、Ranker、LM の共有の組み立て（ADR 0004 §3.2）。
//!
//! `cli/src/stack.rs` と `eval/src/setup.rs` の共通部分。エンジン、CLI、eval が同じ組み立てを使う。
//! 移すときに挙動を変えない（確認は eval の ext test の `--out-cases` がビット単位で一致すること）。
//!
//! 使い分け:
//! - `build_stack`: 辞書ディレクトリから開いて組み立てる（エンジンと CLI）。
//! - `assemble`: 開いた辞書と文法から組み立てる（eval。モックの辞書でも使える）。
//!
//! CLI と eval で組み立ての規則が少し違う（学習やプロファイルの Ranker を常に入れるか、解析器に
//! 表記の索引を要求するか、など）。その違いは [`AssemblyMode`] に集めた。

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

/// LM の推論の取り消しの印と、スレッドの範囲（ADR 0074。エンジンが先行計算のジョブに付ける）
pub use ikari_lm::cancel as lm_cancel;
pub use ikari_lm::host::cage as lm_cage;
/// 別プロセスの LM（`ikari-lm-host`）の実行ファイルの名前（Windows は `.exe` つき）
pub use ikari_lm::host::host_exe_name as lm_host_exe_name;
pub use ikari_lm::host::{
    FullLoad as LmFullLoad, FullLoadOutcome as LmFullLoadOutcome, HostCage, HostLauncher,
    LmIsolation, ModelHandle as LmModelHandle,
};
/// LM の計測の型と記録（エンジンが `ikari-lm` を直接知らずに使う。ADR 0061）
pub use ikari_lm::trace as lm_trace;
pub use ikari_lm::{CancelToken, LmDevice, LmTrace};
/// モデルの記述（ADR 0060 §3。エンジンのモデルの解決が使う）
pub use ikari_lm::{ModelProfile, PromptFormat, profile_by_id};

use ikari_core::user::{IT_PACK_ID, UserDictionary, UserDir, builtin_it_pack};
use ikari_core::{
    CalculatorRewriter, Clock, CompositeRanker, ConvertOptions, Converter, CostRanker, DateOptions,
    DateRewriter, Dictionary, DictionarySet, DocumentCacheConfig, DocumentCacheRanker,
    EmoticonRewriter, GRAMMAR_FILE_NAME, Grammar, GrammarFile, KanaStyleConfig, KanaStyleRanker,
    KanaStyleTable, LatticeContextAnalyzer, LearningConfig, LearningRanker, LearningStore,
    LeftContextConfig, LeftContextRanker, NullAnalyzer, NumberRewriter, POSTAL_TSV_FILE_NAME,
    PostalOptions, PostalRewriter, PostalTable, Profile, ProfileConfig, ProfileRanker,
    ProfileWeight, Ranker, Rewriter, SYSTEM_DICT_FILE_NAME, SymbolRewriter, SystemDictionary,
    TopicConfig, TopicRanker, UnicodeOptions, UnicodeRewriter, VECTORS_FILE_NAME, WeekdayRewriter,
    WordVectors, open_dir, open_vectors,
};

mod assemble;
mod lm;
#[cfg(feature = "dev-knobs")]
pub use lm::parts_from_scorer;
mod dict_files;
mod load;
#[cfg(test)]
mod tests;

use assemble::assemble_with;
pub use assemble::{StackInputs, assemble};
pub use dict_files::{DictFiles, FileStamp, file_stamp};
use load::layer_opened;
pub use load::{
    Layered, LoadOptions, LoadedSet, layer_dictionaries, load_dictionaries, load_dictionaries_with,
    load_vectors,
};

/// ranker の LM の kv のキーの名前（ADR 0089 §10 の表。契約）。
///
/// 組み立てはこの名前を読む（古い `zenz.*` は別名で受けず、「`lm.*` に改めた」と言って止める）。値は
/// `ikari_lm::LmRankerConfig::from_kv` の読むキーと同じ（試験が照らす）。エンジンの設定ファイル（`settings.tsv` の `lm.model`、`engine.lm_compute`）とは別の入れ物で、
/// 同じ名前を作らない（エンジンの試験が見る）。
pub mod lm_keys {
    /// 前置き（他の Ranker の設定には渡さない）
    pub const PREFIX: &str = "lm.";
    pub const ALPHA: &str = "lm.alpha";
    pub const MAX_CANDIDATES: &str = "lm.max_candidates";
    pub const MAX_TOTAL: &str = "lm.max_total";
    pub const BUDGET_MS: &str = "lm.budget_ms";
    pub const IDLE_UNLOAD_SECS: &str = "lm.idle_unload_secs";
    /// zenz の GPU だけの値（reranker では使わない）
    pub const IDLE_UNLOAD_GPU_SECS: &str = "lm.idle_unload_gpu_secs";
    /// 計算の装置（旧 `zenz.gpu`。値は `ikari_lm::host::cage::ComputeUnits::word` の語。zenz は `gpu`・`cpu`）
    pub const COMPUTE: &str = "lm.compute";
    /// モデルの種類（値は [`MODEL_KIND_ZENZ`]・[`MODEL_KIND_RERANKER`]）
    pub const MODEL_KIND: &str = "lm.model_kind";
    /// 準備の締め切り（ADR 0089 §8.3）
    pub const HOST_READY_MS: &str = "lm.host_ready_ms";
    pub const HOST_REQUEST_MS: &str = "lm.host_request_ms";
    pub const HOST_MAX_FAILURES: &str = "lm.host_max_failures";
    /// 開発用（`dev-knobs`。`eval/src/replay.rs`）
    pub const DEBUG_INFER_SCALE: &str = "lm.debug_infer_scale";
    pub const DEBUG_INFER_EXTRA_MS: &str = "lm.debug_infer_extra_ms";

    /// [`MODEL_KIND`] の値
    pub const MODEL_KIND_ZENZ: &str = "zenz";
    pub const MODEL_KIND_RERANKER: &str = "reranker";

    /// ranker の並びの名前（旧 `"zenz"`。評価の出力の列にも出る）
    pub const RANKER_NAME: &str = "lm";

    /// 全部のキー（試験が重なりと前置きを見る）
    pub const ALL: [&str; 13] = [
        ALPHA,
        MAX_CANDIDATES,
        MAX_TOTAL,
        BUDGET_MS,
        IDLE_UNLOAD_SECS,
        IDLE_UNLOAD_GPU_SECS,
        COMPUTE,
        MODEL_KIND,
        HOST_READY_MS,
        HOST_REQUEST_MS,
        HOST_MAX_FAILURES,
        DEBUG_INFER_SCALE,
        DEBUG_INFER_EXTRA_MS,
    ];
}

/// 古い LM のキーの前置き。別名で受けず、「`lm.*` に改めた」と言って止める（ADR 0089 §10）
const LEGACY_LM_KEY_PREFIX: &str = "zenz.";

/// 組み立てに使うパス。
#[derive(Clone, Debug, Default)]
pub struct StackPaths {
    pub dict_dir: PathBuf,
    /// ユーザーデータ（ユーザー辞書、学習、プロファイル）。None なら使わない
    pub user_dir: Option<PathBuf>,
    /// 明示した vectors.bin。None なら `dict_dir` の既定の vectors.bin を探す（なければ使わない）
    pub vectors: Option<PathBuf>,
    /// zenz の GGUF。None なら LM を使わない
    pub lm_model: Option<PathBuf>,
    /// LM の推論を頼む別プロセス（`ikari-lm-host`）の実行ファイル（ADR 0060 Q4）。絶対パスで渡す。
    /// None なら同じプロセスで動かす（feature `lm-zenz` が要る。CLI、評価、テスト）
    pub lm_host: Option<PathBuf>,
    /// 同梱の語彙集（IT）を使わない。既定は使う（ADR 0012 B20-4。設定 `dict.pack_it`）
    pub no_packs: bool,
}

/// eval の `--ranker` と同じ意味。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum RankerSet {
    /// 単語コストと連接コストだけ（フェーズ0。R0）
    Cost,
    /// R1: cost + 文脈の解析器 + Rewriter（Ranker は CostRanker のまま）
    Analyzer,
    /// R2: R1 + 左文脈、かなの表記、DocumentCache
    Doc,
    /// R3: R2 + Topic（vectors.bin が要る）
    Topic,
    /// 解析器、Rewriter、使える Ranker すべて（学習とプロファイルを含む）
    #[default]
    Full,
}

impl RankerSet {
    /// 受け付ける値の一覧（CLI の候補表示用）
    pub const ALL: [RankerSet; 5] = [
        RankerSet::Cost,
        RankerSet::Analyzer,
        RankerSet::Doc,
        RankerSet::Topic,
        RankerSet::Full,
    ];

    pub fn parse(s: &str) -> Option<RankerSet> {
        match s {
            "cost" => Some(RankerSet::Cost),
            "analyzer" => Some(RankerSet::Analyzer),
            "doc" => Some(RankerSet::Doc),
            "topic" => Some(RankerSet::Topic),
            "full" => Some(RankerSet::Full),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            RankerSet::Cost => "cost",
            RankerSet::Analyzer => "analyzer",
            RankerSet::Doc => "doc",
            RankerSet::Topic => "topic",
            RankerSet::Full => "full",
        }
    }

    fn uses_doc(self) -> bool {
        matches!(self, RankerSet::Doc | RankerSet::Topic | RankerSet::Full)
    }

    fn uses_topic(self) -> bool {
        matches!(self, RankerSet::Topic | RankerSet::Full)
    }
}

/// プロファイルの選び方（eval の `ProfileChoice` と同じ意味）。
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum ProfileSel {
    /// ユーザーのプロファイルファイルに従う
    #[default]
    User,
    /// プロファイルを使わない
    None,
    /// 名前付きのプリセット
    Named(String),
}

/// 組み立ての規則の違い（CLI／エンジンと eval で、既存の挙動を保つため）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum AssemblyMode {
    /// CLI とエンジン。使えるものだけを足す。
    /// - 文脈の解析器は、辞書が表記の索引を持つ（`dict_id` がある）ときだけ
    /// - 学習とプロファイルの Ranker は、データがあるときだけ
    /// - 既定の vectors.bin が壊れていれば警告にとどめる
    /// - Cost でも Rewriter を入れる
    #[default]
    Runtime,
    /// eval。構成を固定して比べるための組み立て。
    /// - 解析器は `no_analyzer` でなければ常に入れる
    /// - Full なら学習とプロファイルの Ranker を常に入れる（プロファイルはケースの文脈で渡る）
    /// - vectors.bin が開けなければエラー
    /// - Cost は Rewriter も解析器もなし。Cost 以外は Ranker を常に `CompositeRanker` で包む
    Eval,
}

/// 呼び出し側が明示した LM の設定。設定ファイル（`ranker_config` の `lm.*`）より優先する。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LmOverrides {
    /// LM の待ち時間の上限（`lm.budget_ms`）
    pub budget_ms: Option<u64>,
    /// 使われなくなってからモデルを解放するまでの秒数（`lm.idle_unload_secs`）
    pub idle_unload_secs: Option<u64>,
    /// モデルを GPU に載せているときの解放までの秒数（`lm.idle_unload_gpu_secs`。None なら `idle_unload_secs` と同じ）
    pub idle_unload_gpu_secs: Option<u64>,
    /// 計算の装置（設定 `engine.lm_compute`。ADR 0089 §8.6、§19 Q4 で `engine.lm_gpu` を置き換えた）。
    /// `lm.compute`（[`lm_keys::COMPUTE`]）として渡す。zenz は `Cpu` だけが GPU を使わない（今までの `engine.lm_gpu`
    /// と同じ意味。GPU は Vulkan のビルドだけで効く。ADR 0059 §2.5）
    pub compute: Option<lm_cage::ComputeUnits>,
}

impl LmOverrides {
    /// 設定ファイルの値の上に、明示した値を重ねる。
    fn apply(self, kv: &mut BTreeMap<String, String>) {
        if let Some(ms) = self.budget_ms {
            kv.insert(lm_keys::BUDGET_MS.to_owned(), ms.to_string());
        }
        if let Some(secs) = self.idle_unload_secs {
            kv.insert(lm_keys::IDLE_UNLOAD_SECS.to_owned(), secs.to_string());
        }
        if let Some(secs) = self.idle_unload_gpu_secs {
            kv.insert(lm_keys::IDLE_UNLOAD_GPU_SECS.to_owned(), secs.to_string());
        }
        if let Some(compute) = self.compute {
            kv.insert(lm_keys::COMPUTE.to_owned(), compute.word().to_owned());
        }
    }
}

#[derive(Clone, Default)]
pub struct StackOptions {
    pub ranker: RankerSet,
    /// `--ranker-config` の key=value。`lm.*` は LM にだけ渡す
    pub ranker_config: BTreeMap<String, String>,
    /// 明示した LM の設定（`ranker_config` より優先）
    pub lm: LmOverrides,
    pub profile: ProfileSel,
    pub convert: ConvertOptions,
    pub mode: AssemblyMode,
    /// 文脈の解析器を使わない（`--no-analyzer`）
    pub no_analyzer: bool,
    /// Ranker が Cost でも学習ストアを開く（`--commit` やセッション）
    pub open_learning: bool,
    /// 学習データが空でも `LearningRanker` を入れる（セッションの途中で学習が増えるため。Runtime のみ）
    pub always_learning_ranker: bool,
    /// `LearningConfig::backoff_full_match_weight` の差し替え（評価の掃引だけ。設定のキーにはしない。ADR 0098 §3.3）。
    /// None なら既定
    pub learning_backoff_full_match: Option<f32>,
    /// 学習ファイルが不正なとき、`.bad` へ退避して空で始める（常駐エンジン用。Runtime のみ）。
    /// false なら、不正なファイルはエラーのまま触らない（CLI、eval）
    pub quarantine_learning: bool,
    /// Rewriter の時計。None なら SystemClock
    pub clock: Option<Arc<dyn Clock>>,
    /// 住所 ↔ 郵便番号の表（`postal.tsv`。ADR 0032）。None なら `build_stack_with` が
    /// `<dict_dir>/postal.tsv` を使う（`assemble` 単体では表なし = 何も出さない）。ファイルがなければ空の表
    pub postal_tsv: Option<PathBuf>,
    /// 住所 ↔ 郵便番号の動作（設定 `postal.japanese`、`postal.te_prefix`）
    pub postal: PostalOptions,
    /// Unicode 表記の動作（設定 `unicode.notation`）
    pub unicode: UnicodeOptions,
    /// 日付の動作（設定 `date.weekday_dates`）
    pub date: DateOptions,
    /// LM の子の檻（求める段と起動の口。別プロセスで動かすときだけ使う。既定は段 1 で自分で起動する。
    /// ADR 0072 §4、ADR 0077）
    pub lm_isolation: LmIsolation,
    /// LM のプロンプトの形式（モデルの記述から。自由指定のモデルは利用者が選んだ形式。ADR 0060 §3・§4）。
    /// None なら `ranker_config` の `lm.model_kind`、それも無ければ既定（zenz v3）
    pub lm_format: Option<PromptFormat>,
}

impl fmt::Debug for StackOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StackOptions")
            .field("ranker", &self.ranker)
            .field("ranker_config", &self.ranker_config)
            .field("lm", &self.lm)
            .field("profile", &self.profile)
            .field("convert", &self.convert)
            .field("mode", &self.mode)
            .field("no_analyzer", &self.no_analyzer)
            .field("open_learning", &self.open_learning)
            .field("always_learning_ranker", &self.always_learning_ranker)
            .field(
                "learning_backoff_full_match",
                &self.learning_backoff_full_match,
            )
            .field("quarantine_learning", &self.quarantine_learning)
            .field("clock", &self.clock.is_some())
            .field("postal_tsv", &self.postal_tsv)
            .field("postal", &self.postal)
            .field("unicode", &self.unicode)
            .field("date", &self.date)
            .field("lm_isolation", &self.lm_isolation)
            .field("lm_format", &self.lm_format)
            .finish()
    }
}

/// 構成の説明（`--timing` やエンジンの `HelloReply.dict_label` 用）。
#[derive(Clone, Debug, Default)]
pub struct StackMeta {
    pub description: String,
    pub dict_label: String,
    /// 辞書とユーザーデータを開くのにかかった時間
    pub open_elapsed: Duration,
    /// ユーザー辞書の語が1つ以上入っている
    pub has_user_dict: bool,
    /// 続行できた不具合（ユーザー辞書、プロファイル、既定の vectors.bin）。ユーザーの文字列は含まない
    pub warnings: Vec<String>,
    /// 学習ファイルが不正で退避したとき、退避先（この組み立てで 1 回だけ Some。殻への通知に使う）
    pub learning_quarantined: Option<PathBuf>,
}

/// LM の統計（ログと eval の欄用）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LmStats {
    /// 採点の対象があった `rank()` の呼び出し数
    pub calls: u64,
    pub timeouts: u64,
    /// 遅れて届いた結果を使った回数
    pub late_hits: u64,
    pub loads: u64,
    pub load_failures: u64,
    /// 読み込み中・長すぎで、採点せずに辞書の順で戻った回数（`timeouts` に含まない。LM が使われたとは数えない）
    pub not_scored: u64,
}

/// LM への操作の口（`ikari-lm` を知らずにエンジンが使うため）。
pub trait LmHandle: Send + Sync {
    /// ダミーの短い採点を1回実行し、Metal の初期化とモデルの読み込みを済ませる（`LmRanker::warm_up`）
    fn warm_up(&self);
    fn stats(&self) -> LmStats;
    fn is_loaded(&self) -> bool;
    /// いま読み込まれているモデルの装置（読まれていなければ `Unknown`。ADR 0061）
    fn device(&self) -> LmDevice {
        LmDevice::Unknown
    }
    /// `lm_load` のログに足す固定の語（GPU の扱いとデバイスの一覧。ADR 0059 §2.3）。なければ None
    fn load_note(&self) -> Option<String> {
        None
    }
    /// 推論 1 回と読み込み 1 回の所要（ADR 0059 §2.1。評価が使う）。測らない実装は空
    fn timings(&self) -> LmTimings {
        LmTimings::default()
    }
    /// 登録されたデバイスの要約（`cpu,vulkan:IntegratedGpu`。ADR 0059 §2.3）。読み込む前は None
    fn devices(&self) -> Option<String> {
        None
    }
    /// 檻役が「モデルを用意できない」と断って、子の監督が諦めたか（ADR 0089 §8.1、§8.3。`HostHealth::model_unavailable`）。
    /// 子を使わない実装は偽
    fn model_unavailable(&self) -> bool {
        false
    }
    /// 子の監督が諦めたか（`HostHealth::gave_up`。連続失敗、L の読み込みの失敗、モデルを用意できない）。
    /// 読み込みの失敗の数（`load_failures`）が増える前でも、諦めた直後から真。子を使わない実装は偽
    fn gave_up(&self) -> bool {
        false
    }
    /// 子の失敗の数えを作り直す（`HostHealth::reset`。ADR 0089 §8.3）。子を使わない実装は何もしない
    fn reset_health(&self) {}
    /// 利用者の操作で Core AI の組を置き直せた（`HostHealth::core_ai_replaced`。ADR 0091 §3）。子を使わない実装は何もしない
    fn core_ai_replaced(&self) {}
    /// モデルを降ろし、`resume` まで読み込ませない（取得した組を置く・消す間。ADR 0091 §5.2）。`wait` のうちに
    /// 降ろし終えたら真。モデルを持たない実装は真
    fn hold(&self, _wait: Duration) -> bool {
        true
    }
    /// `hold` を解く
    fn resume(&self) {}
    /// 表のモデルの子の、最後の全部の読み込みの決着（`HostHealth::full_load`。自己診断のログ）。無ければ None
    fn full_load(&self) -> Option<LmFullLoad> {
        None
    }
    /// 使っているモデルの形（`HostHealth::form`。ADR 0091 §3）。子がいない・表のモデルでなければ None
    fn form(&self) -> Option<lm_cage::ModelFormKind> {
        None
    }
    /// `core-ai` から `core-ml` に落ちた理由の固定の語（`HostHealth::form_fallback`）。落ちていなければ None
    fn form_fallback(&self) -> Option<&'static str> {
        None
    }
    /// この機械の機種の語（検査を通ったもの。`HostHealth::arch`）。分からなければ None
    fn arch(&self) -> Option<String> {
        None
    }
    /// 取得した Core AI の組の様子。分からなければ None
    fn core_ai(&self) -> Option<LmCoreAi> {
        None
    }
}

/// 取得した Core AI の組の様子（ADR 0091 §5.1）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LmCoreAi {
    /// 表に、この機種の組が無い
    NoPackage,
    /// 表にあるが、置いてない
    NotFetched,
    Fetched,
}

/// 推論と読み込みの所要（`ikari_lm::LmTimings` の写し。評価が `ikari-lm` を知らずに使うため）
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LmTimings {
    pub inference: Vec<Duration>,
    pub loads: Vec<Duration>,
}

pub struct Stack {
    pub converter: Arc<Converter>,
    pub learning: Option<Arc<LearningStore>>,
    pub lm: Option<Arc<dyn LmHandle>>,
    pub meta: StackMeta,
    /// 確定の学習（`LearningStore::record`）に渡す
    pub vectors: Option<Arc<dyn WordVectors>>,
    pub profile: Option<Arc<Profile>>,
    pub dict: Arc<dyn Dictionary>,
    pub grammar: Arc<dyn Grammar>,
    /// LM の Ranker（組み立て直すときに使い回す）
    pub lm_ranker: Option<Arc<dyn Ranker>>,
    /// 住所 ↔ 郵便番号の表（組み立て直すときに使い回す。読み込みが重いので、ファイルが変わるまで読み直さない）
    pub postal: Option<Arc<PostalTable>>,
    /// 開いた辞書の組（組み立て直すときに使い回す）。`build_stack_with` で開いたときだけ Some
    pub dict_files: Option<DictFiles>,
}

#[derive(Debug)]
pub enum StackError {
    /// 辞書、vectors、ユーザーデータ、LM のどれかを開けない
    Open(String),
    /// 設定（ranker_config など）が不正
    Config(String),
    /// `RankerSet::Topic` なのに vectors.bin がない
    MissingVectors,
    /// LM を同じプロセスで動かすよう求められたが、このビルドに `lm-zenz` feature がない
    LmNotBuilt,
    /// 指定された LM のモデルのファイルがない
    LmModelNotFound(PathBuf),
}

impl StackError {
    /// 種類の接頭辞を除いた説明（CLI が自分の書式で出すため）。
    pub fn detail(&self) -> String {
        match self {
            StackError::Open(m) | StackError::Config(m) => m.clone(),
            StackError::MissingVectors => {
                "ranker topic needs vectors.bin (explicit path, or <dict>/vectors.bin)".into()
            }
            StackError::LmNotBuilt => {
                "LM needs a build with the `lm-zenz` feature (cargo build --features lm-metal; requires cmake)"
                    .into()
            }
            StackError::LmModelNotFound(p) => format!("LM model not found: {}", p.display()),
        }
    }
}

impl fmt::Display for StackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StackError::Open(_) | StackError::LmModelNotFound(_) => {
                write!(f, "open: {}", self.detail())
            }
            StackError::Config(_) | StackError::MissingVectors | StackError::LmNotBuilt => {
                write!(f, "config: {}", self.detail())
            }
        }
    }
}

impl std::error::Error for StackError {}

fn open_err(e: impl fmt::Display) -> StackError {
    StackError::Open(e.to_string())
}

fn config_err(name: &str, e: impl fmt::Display) -> StackError {
    StackError::Config(format!("{name}: {e}"))
}

/// 設定ファイルの行頭がこれなら、コメントとして読み飛ばす
const CONFIG_COMMENT_PREFIX: char = '#';

/// `--ranker-config` の `key=value` の行（空行と `#` の行は読み飛ばす）を読む。
/// `=` のない行と、キーが空の行はエラー。
pub fn parse_ranker_config(text: &str) -> Result<BTreeMap<String, String>, String> {
    let mut kv = BTreeMap::new();
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with(CONFIG_COMMENT_PREFIX) {
            continue;
        }
        let (k, v) = line
            .split_once('=')
            .ok_or_else(|| format!("line {}: expected `key=value`", i + 1))?;
        let k = k.trim();
        if k.is_empty() {
            return Err(format!("line {}: empty key", i + 1));
        }
        kv.insert(k.to_owned(), v.trim().to_owned());
    }
    Ok(kv)
}

/// `--ranker-config` のファイルを読む。
pub fn read_ranker_config(path: &Path) -> Result<BTreeMap<String, String>, StackError> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| StackError::Config(format!("cannot read {}: {e}", path.display())))?;
    parse_ranker_config(&text).map_err(|e| StackError::Config(format!("{}: {e}", path.display())))
}

/// LM の Ranker と、その操作の口。
pub type LmParts = (Arc<dyn Ranker>, Arc<dyn LmHandle>);

/// 組み立て直すときに使い回すもの（LM のモデルを読み直さず、学習のメモリを失わないため）。
#[derive(Default, Clone)]
pub struct Reuse {
    pub learning: Option<Arc<LearningStore>>,
    pub lm: Option<LmParts>,
    /// 読み込み済みの郵便番号の表。`postal.tsv` が変わったときは None にして読み直させる
    pub postal: Option<Arc<PostalTable>>,
    /// 開いてある辞書の組。使うのは、ファイルの印が開いたときと同じ間だけ（違えば開き直す）
    pub dict_files: Option<DictFiles>,
}

impl Reuse {
    /// 作った Stack から取り出す。
    pub fn from_stack(stack: &Stack) -> Reuse {
        Reuse {
            learning: stack.learning.clone(),
            lm: stack.lm_ranker.clone().zip(stack.lm.clone()),
            postal: stack.postal.clone(),
            dict_files: stack.dict_files.clone(),
        }
    }

    /// 学習ストアのほかを使い回す。学習ストアはファイルから開き直す（インポートで学習ファイルを差し替えたあと、
    /// 古いメモリが次の保存でファイルを上書きしないように。ADR 0005 §8.3）。
    pub fn without_learning(stack: &Stack) -> Reuse {
        Reuse {
            learning: None,
            ..Reuse::from_stack(stack)
        }
    }
}

/// 辞書ディレクトリから開いて組み立てる。
pub fn build_stack(paths: &StackPaths, opts: &StackOptions) -> Result<Stack, StackError> {
    build_stack_with(paths, opts, &Reuse::default())
}

/// `build_stack` の、学習ストア、LM、辞書の組、郵便番号の表を使い回す版（ユーザー辞書の更新で組み立て直すとき）。
pub fn build_stack_with(
    paths: &StackPaths,
    opts: &StackOptions,
    reuse: &Reuse,
) -> Result<Stack, StackError> {
    let user_dir = paths.user_dir.as_ref().map(UserDir::new);
    let load = LoadOptions {
        it_pack: !paths.no_packs,
    };
    let started = Instant::now();
    let default_vectors = paths.dict_dir.join(VECTORS_FILE_NAME);
    let vectors_path = paths.vectors.as_deref().unwrap_or(&default_vectors);
    let mut files = match &reuse.dict_files {
        Some(files) if files.is_current(&paths.dict_dir, vectors_path) => files.clone(),
        _ => DictFiles::open(&paths.dict_dir, vectors_path)?,
    };
    let set = layer_opened(&files, user_dir.as_ref(), load, started)?;
    let inputs = StackInputs {
        dict: set.dict.clone(),
        grammar: set.grammar_dyn(),
        opened_vectors: files.vectors.clone(),
        default_vectors: Some(default_vectors.clone()),
        has_user_dict: set.has_user_dict,
        open_elapsed: set.open_elapsed,
        dict_label: dict_label(set.system.dict_id()),
        warnings: set.warnings,
    };
    // 郵便番号の表は辞書と同じ dict/ に置く（なければ空の表。emoji.tsv と同じ流儀）
    let mut opts = opts.clone();
    if opts.postal_tsv.is_none() {
        opts.postal_tsv = Some(paths.dict_dir.join(POSTAL_TSV_FILE_NAME));
    }
    let mut stack = assemble_with(inputs, paths, &opts, reuse)?;
    files.vectors = stack.vectors.clone();
    stack.dict_files = Some(files);
    Ok(stack)
}

/// 辞書の組（`grammar.bin`、`system.dict`、`vectors.bin`）を使えない理由（ADR 0080 §3.2）。ログに書く固定の語
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DictSetReject {
    /// 組が置かれていない（`dict/` が無い、または `grammar.bin` か `system.dict` が無い）
    Missing,
    /// 開けない、形式が合わない、`grammar_id` が合わない（壊れた辞書、形式の古い辞書）
    Invalid,
    /// `vectors.bin` が置かれているのに開けない、または `dict_id` が合わない（別の辞書の物）
    Vectors,
}

impl DictSetReject {
    pub fn as_word(self) -> &'static str {
        match self {
            DictSetReject::Missing => "missing",
            DictSetReject::Invalid => "invalid",
            DictSetReject::Vectors => "vectors",
        }
    }
}

/// 辞書の組を検査する（ADR 0080 §3.2 の「組の検査」。開くときと同じ magic、形式の版、`grammar_id`・`dict_id` の照合）。
/// 3 ファイルは組で見る（場所をまたいで混ぜない）。`vectors.bin` は無くてもよい（無ければ話題の手がかりなしで動く。
/// 今の組み立てと同じ）が、置かれているのに通らなければ組ごと落とす。
/// 開いた物は捨てる（mmap とヘッダの検査だけ。組み立ては [`build_stack`] がもう一度開く）
pub fn check_dictionary_set(dict_dir: &Path) -> Result<(), DictSetReject> {
    if !dict_dir.is_dir() {
        return Err(DictSetReject::Missing);
    }
    let loaded = open_dir(dict_dir).map_err(|e| match e {
        ikari_core::DictError::Io(io) if io.kind() == std::io::ErrorKind::NotFound => {
            DictSetReject::Missing
        }
        _ => DictSetReject::Invalid,
    })?;
    let vectors = dict_dir.join(VECTORS_FILE_NAME);
    // 形式 v1 の辞書（`dict_id` が無い）は、組み立てでも vectors.bin を使わない（`load_vectors`）。ここでも見ない
    // 何かが置かれているのに通常ファイルでなければ（FIFO、ディレクトリ、リンク先なし）、組ごと落とす
    let vectors_present = match std::fs::symlink_metadata(&vectors) {
        Ok(_) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => return Err(DictSetReject::Vectors),
    };
    if let Some(dict_id) = loaded.dict.dict_id()
        && vectors_present
    {
        open_vectors(&vectors, dict_id).map_err(|_| DictSetReject::Vectors)?;
    }
    Ok(())
}

fn dict_label(dict_id: Option<u64>) -> String {
    dict_id.map_or_else(|| "unknown".to_owned(), |id| format!("{id:016x}"))
}

#[cfg(test)]
mod dict_set_tests {
    use super::*;

    #[test]
    fn a_missing_set_and_a_broken_set_are_told_apart() {
        let root = std::env::temp_dir().join(format!("ikari-stack-dictset-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        // dict/ が無い、中が空 → 置かれていない
        assert_eq!(
            check_dictionary_set(&root.join("dict")),
            Err(DictSetReject::Missing)
        );
        let dict = root.join("dict");
        std::fs::create_dir_all(&dict).unwrap();
        assert_eq!(check_dictionary_set(&dict), Err(DictSetReject::Missing));
        // 置かれているのに開けない → 壊れている
        std::fs::write(dict.join("grammar.bin"), b"not a grammar").unwrap();
        std::fs::write(dict.join("system.dict"), b"not a dictionary").unwrap();
        assert_eq!(check_dictionary_set(&dict), Err(DictSetReject::Invalid));
        assert_eq!(DictSetReject::Invalid.as_word(), "invalid");
        let _ = std::fs::remove_dir_all(&root);
    }
}
