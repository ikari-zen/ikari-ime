//! アプリに埋めたモデルの表（ADR 0058 §5.2、§6.1、ADR 0060 §5、ADR 0089 §6）。表は [`MODELS`] の 1 つだけ。
//!
//! **契約（ADR 0089 §17 の 0）**: モデル = 形式（[`ModelFormat`]）+ ファイルの列（[`ModelFile`]）+ 任意の取得元
//! （[`ModelSource`]）+ profile（[`ModelProfileKind`]）。表はデータで、feature で行を消さない（xtask は全行を読む）。
//! 実行のときに使えるかは `engine` が決める（製品（`lm-zenz` なし）は `CoreMlReranker` だけ。ADR 0089 §6）。
//!
//! 移行中: 旧い表の形 [`MODEL_PRESETS`]・[`KNOWN_MODELS`] は、[`MODELS`] の gguf の行から作る**写し**（別の表ではない）。
//! 読み手（`engine` の `model_check`・`model_select`、`fetch`、`xtask`）が [`MODELS`] に移ったら消す（レーン B・C）。
//!
//! inbox が受けるモデルは、この表にあるものだけ（gguf の中身は llama.cpp のパーサに渡り、こちらは検査していない）。
//! 取得元の URL と sha256 は、この表だけが持つ（xtask の取得もここから読む。ADR 0089 §5.2）。
//!
//! reranker の行（`ikari-reranker-130m-r1`）は、学習側の書き出し（E2）と `pack` の値が決まるまで**入れない**
//! （ADR 0089 §17 の順）。型と検査（[`check_spec`]）だけを先に置く。
//!
//! 注意（ADR 0089 §9 の 3）: reranker の**形式の識別子**（`ikari-reranker-coreml/1` など）の文字列は、このファイルに
//! 書かない。この crate はエンジンにリンクされ、配る束の検査が「エンジンに形式の識別子が無い」ことを見る。

use crate::profile::{ModelProfile, ZENZ_V3_2_SMALL_PROFILE};

/// 受けるモデル 1 件（`MODEL_PRESETS` から作る。入れるファイルの名前と sha256）。移行中の写し（モジュールの説明）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KnownModel {
    pub file_name: &'static str,
    pub sha256: &'static str,
    /// ファイルの大きさ（バイト）。sha256 を取る前に、安く弾くために使う
    pub size: u64,
}

/// zenz-v3.2 small の入れる名前（`engine` の `MODEL_FILE_NAME` と同じ）
pub const ZENZ_SMALL_FILE_NAME: &str = "zenz-v3.2-small-Q5_K_M.gguf";
/// 配布元（Hugging Face）のファイルの sha256
pub const ZENZ_SMALL_SHA256: &str =
    "29c223d4c23327b80fd13ebb5ab2555057a46317997d5da391584ffbef0db673";

/// 配布元のファイルの大きさ（バイト）
pub const ZENZ_SMALL_SIZE: u64 = 73_871_936;

/// zenz-v3.2 small の取得元（xtask の取得はここから読む）
pub const ZENZ_SMALL_URL: &str =
    "https://huggingface.co/Miwa-Keita/zenz-v3.2-small-gguf/resolve/main/ggml-model-Q5_K_M.gguf";

/// zenz-v3.2 small の ID（設定 `lm.model`、`ikari-data model fetch --preset` の ID）
pub const ZENZ_SMALL_ID: &str = "zenz-small";

// ---------------------------------------------------------------- 表の型（ADR 0089 §6。契約）

/// モデルの形式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModelFormat {
    /// gguf 1 ファイル（zenz。llama.cpp。製品の macOS では使わない。`lm-zenz` のビルドだけ）
    Gguf,
    /// ikari-reranker（Core ML の compiled のディレクトリと記述の JSON。ADR 0089 §4）
    CoreMlReranker,
}

/// モデルを成すファイル 1 つ。`path` はモデルのディレクトリ（束の `Resources/models/<ID>/`、データの
/// `raw/models/<ID>/`）からの相対で、区切りは `/`。`..` と絶対パスは持たない（[`check_spec`]）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelFile {
    pub path: &'static str,
    pub sha256: &'static str,
    /// 大きさ（バイト）
    pub size: u64,
}

/// 取得元（xtask が開発・リリースのビルドで取る。アプリからの取得の口ではない。ADR 0089 §0 の 3・14）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelSource {
    /// 1 ファイルをそのまま取る（gguf の zenz）。`host` は `url` のホスト（小文字。要求の前に照らす）
    File {
        url: &'static str,
        host: &'static str,
    },
    /// 圧縮しない ustar を取る（ikari-reranker の Release。ADR 0089 §5.2）。取ったら先に tar の sha256 と大きさを照らす
    Tar {
        url: &'static str,
        host: &'static str,
        sha256: &'static str,
        size: u64,
    },
}

impl ModelSource {
    pub const fn url(&self) -> &'static str {
        match self {
            ModelSource::File { url, .. } | ModelSource::Tar { url, .. } => url,
        }
    }

    pub const fn host(&self) -> &'static str {
        match self {
            ModelSource::File { host, .. } | ModelSource::Tar { host, .. } => host,
        }
    }
}

/// ikari-reranker の値（ADR 0089 §6、§8.2、§8.3、§11）。
///
/// - **§11 の値（`alpha`、締め切りなど）の既定の置き場はこの行**（表の reranker の行。エンジンの既定もここから読む）。
///   測る前は暫定で、行を足す PR に「暫定（ADR 0089 §11）」と書く。
/// - **優先の順**: 表の値 < ranker の kv（`--ranker-config` の `lm.*`。開発と評価だけ。製品は読まない）。
///   たとえば `lm.host_ready_ms` があれば [`RerankerProfile::ready_deadline_ms`] より勝つ（zenz の profile と
///   `lm.*` の関係と同じ。`profile.rs` の説明）。エンジンの設定ファイル（`engine.*`）は、この値を上書きしない
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RerankerProfile {
    /// 入力の仕様の版（入出力の記述の JSON の形式の識別子の末尾の数。今は 2）。子は、読んだ記述の版がこれと違えば
    /// 読み込みの失敗にする。識別子の文字列そのものはこの crate に書かない（モジュールの説明）
    pub inputs_version: u32,
    /// 1 回の採点に送る候補の上限（入出力の記述の k 以下。[`RERANKER_MAX_CANDIDATES_LIMIT`]）。超えた分は LM の点なし
    pub max_candidates: usize,
    /// 親（ranker）が子へ送る左文脈の末尾のコードポイントの数（ADR 0089 §8.2 の 1。暫定 128）。子が整えたあとに
    /// [`RERANKER_LEFT_CONTEXT_CHARS`] 以上残る量。[`RERANKER_LEFT_CONTEXT_CHARS`] 以上であること（[`check_spec`]）
    pub left_send_chars: usize,
    /// 加点の重み（zenz の `alpha` と同じ式。点の向きも同じ）
    pub alpha: f32,
    /// 準備の締め切り（子の起動から M の形の `Ready` まで。ミリ秒。ADR 0089 §8.3 の (1)）
    pub ready_deadline_ms: u32,
    /// 全部の読み込みの締め切り（L・XL の読み込みが固まっていないか。ミリ秒。ADR 0089 §8.3 の (2)）
    pub full_load_deadline_ms: u32,
}

// 表の定数だけが作る。`alpha` は NaN にならない（表の定数）ので、Eq とみなす
impl Eq for RerankerProfile {}

/// 形式ごとの profile
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelProfileKind {
    /// zenz（gguf）の profile（プロンプトの形式、`alpha`、上限。ADR 0060 §3）
    Zenz(ModelProfile),
    /// ikari-reranker の値
    Reranker(RerankerProfile),
}

/// Core AI の形が使う、モデルの外に置いた埋め込みの表（ADR 0091 §6.2）。型は fp16、little endian、ヘッダなし、行は ID の順。
/// 大きさは `rows * dim * 2` バイト（[`check_spec`] が見る）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmbeddingTable {
    /// 展開したあとのパス（[`crate::core_ai::TABLE_FILE`]）
    pub path: &'static str,
    pub rows: usize,
    pub dim: usize,
}

impl EmbeddingTable {
    /// 1 要素のバイト数（fp16）
    pub const ELEMENT_BYTES: u64 = 2;

    /// 表のファイルの大きさ（バイト。桁あふれなら None）
    pub fn byte_len(&self) -> Option<u64> {
        u64::try_from(self.rows)
            .ok()?
            .checked_mul(u64::try_from(self.dim).ok()?)?
            .checked_mul(Self::ELEMENT_BYTES)
    }
}

/// tar の中の manifest の値（ADR 0091 §6.3）。これと一致するまで、manifest の中身は解釈しない
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManifestPin {
    pub sha256: &'static str,
    /// 大きさ（バイト）
    pub size: u64,
}

/// 機種 1 つ分の Core AI の組（ADR 0091 §6.3、§10.2。契約）。束には入れず、利用者が取得した物を檻役のコンテナに置く
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoreAiPackage {
    /// 機種の語（`AIModel.deviceArchitectureName` と完全一致で引く。近い機種への読み替えはしない）
    pub arch: &'static str,
    /// 取得元（[`ModelSource::Tar`] だけ）
    pub source: ModelSource,
    /// tar の最初の項目の `manifest.json`。展開先のパスとファイルごとの sha256 は、これに合った manifest が決める
    /// （[`crate::core_ai::parse_manifest`]。檻役が検査する）
    pub manifest: ManifestPin,
    pub table: EmbeddingTable,
}

/// 表の 1 行（ADR 0089 §6）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelSpec {
    /// 表の ID（設定、檻役への起動の要求 `Preset(ID)`、子の `--preset` の値、束とデータの `models/<ID>/`）。
    /// reranker はモデル名と同じ（`ikari-reranker-130m-r1`。ADR 0089 §3）
    pub id: &'static str,
    /// 設定画面とメニューの語（Rust が返し、Swift はそれを出す。ADR 0089 §14）
    pub display_name: &'static str,
    pub format: ModelFormat,
    /// モデルを成すファイル（パスの昇順）。gguf は 1 つ、reranker は [`RERANKER_FILES`] の全部
    pub files: &'static [ModelFile],
    /// xtask の取得元（無ければ取らない）
    pub source: Option<ModelSource>,
    pub profile: ModelProfileKind,
    /// 機種ごとの Core AI の組（ADR 0091 §6.3）。**空なら Core ML だけ**（取得のボタンも形の切り替えも出ない）
    pub core_ai: &'static [CoreAiPackage],
}

/// 束の中のモデルの置き場（檻役の束の `Contents/Resources/<ここ>/<ID>/`。ADR 0089 §7）と、データの
/// `raw/<ここ>/<ID>/`（ADR 0089 §5.2）の名前
pub const MODELS_DIR: &str = "models";

/// 子が整えたあとに使う左文脈の長さ（コードポイント。ADR 0089 §8.2 の 1 の `normalize_left`）。
/// 整えは子の中の reranker のコードが行う。親はこれ以上を送る（[`RerankerProfile::left_send_chars`]）
pub const RERANKER_LEFT_CONTEXT_CHARS: usize = 40;

/// 入出力の記述の候補の上限 k（ADR 0089 §1.3）。[`RerankerProfile::max_candidates`] はこれ以下
pub const RERANKER_MAX_CANDIDATES_LIMIT: usize = 32;

/// reranker のモデルのディレクトリの中で、子が読む 7 ファイル（ADR 0089 §1.3、§4。int8。パスの昇順）
pub const RERANKER_MODEL_FILES: [&str; 7] = [
    "compiled/ikari-reranker-int8.mlmodelc/analytics/coremldata.bin",
    "compiled/ikari-reranker-int8.mlmodelc/coremldata.bin",
    "compiled/ikari-reranker-int8.mlmodelc/model.mil",
    "compiled/ikari-reranker-int8.mlmodelc/weights/weight.bin",
    "ikari-reranker-coreml.json",
    "ikari-reranker-model.json",
    "tokenizer.model",
];

/// reranker のモデルのディレクトリの中で、表示と出どころのファイル（ADR 0089 §4。子は読まない。束には入れる）
pub const RERANKER_NOTICE_FILES: [&str; 4] =
    ["LICENSE.txt", "NOTICE.txt", "README.md", "manifest.json"];

/// reranker の 1 行が持つファイルの全部（[`RERANKER_MODEL_FILES`] と [`RERANKER_NOTICE_FILES`]。[`check_spec`] が見る）
pub const RERANKER_FILES: [&str; 11] = [
    "LICENSE.txt",
    "NOTICE.txt",
    "README.md",
    "compiled/ikari-reranker-int8.mlmodelc/analytics/coremldata.bin",
    "compiled/ikari-reranker-int8.mlmodelc/coremldata.bin",
    "compiled/ikari-reranker-int8.mlmodelc/model.mil",
    "compiled/ikari-reranker-int8.mlmodelc/weights/weight.bin",
    "ikari-reranker-coreml.json",
    "ikari-reranker-model.json",
    "manifest.json",
    "tokenizer.model",
];

/// `ModelSource::Tar` の取得元のホスト（GitHub Release だけ。ADR 0089 §0 の 5）
pub const RERANKER_SOURCE_HOST: &str = "github.com";

const ZENZ_SMALL_FILES: &[ModelFile] = &[ModelFile {
    path: ZENZ_SMALL_FILE_NAME,
    sha256: ZENZ_SMALL_SHA256,
    size: ZENZ_SMALL_SIZE,
}];

/// ikari-reranker の ID（モデル名と同じ。ADR 0089 §3）
pub const RERANKER_130M_R1_ID: &str = "ikari-reranker-130m-r1";

/// **暫定（ADR 0089 §11・§17。E2 の改名後の書き出しと `cargo xtask model pack` の値が決まるまで）**。
/// 値が未確定の欄の印。正しい sha256 の形だが、どのバイト列とも合わないので、取得と束への配置は止まる
pub const PROVISIONAL_SHA256: &str =
    "0000000000000000000000000000000000000000000000000000000000000000";
/// 値が未確定の大きさの印（同上）
pub const PROVISIONAL_SIZE: u64 = 1;

/// ikari-reranker 130m（int8）のファイル。**暫定**: 子が読む 7 ファイル（[`RERANKER_MODEL_FILES`]）の値は、学習側の
/// 書き出し（`ikari-reranker-130m-r1` の int8。2026-12-24）を測った値（改名の詰め替えで変わらない。ADR 0089 §1.3）。
/// 残り（表示と出どころの 4 ファイル）は `pack` のあとに貼る
const RERANKER_130M_R1_FILES: &[ModelFile] = &[
    ModelFile {
        path: "LICENSE.txt",
        sha256: PROVISIONAL_SHA256,
        size: PROVISIONAL_SIZE,
    },
    ModelFile {
        path: "NOTICE.txt",
        sha256: PROVISIONAL_SHA256,
        size: PROVISIONAL_SIZE,
    },
    ModelFile {
        path: "README.md",
        sha256: PROVISIONAL_SHA256,
        size: PROVISIONAL_SIZE,
    },
    ModelFile {
        path: "compiled/ikari-reranker-int8.mlmodelc/analytics/coremldata.bin",
        sha256: "e4914419c703452a219ebd68bb5cc00c68e9d93cd856d180dc6872aab01cbeb2",
        size: 243,
    },
    ModelFile {
        path: "compiled/ikari-reranker-int8.mlmodelc/coremldata.bin",
        sha256: "64356c606d22d360a91cd0ca8be19b75cc36327c8384c1601cf8d7862876a68d",
        size: 929,
    },
    ModelFile {
        path: "compiled/ikari-reranker-int8.mlmodelc/model.mil",
        sha256: "4bc5c94520ac30bf3fbe5a019be5dcd6c5a15f7d547b59e1d98e5c980b2c3e37",
        size: 2_797_312,
    },
    ModelFile {
        path: "compiled/ikari-reranker-int8.mlmodelc/weights/weight.bin",
        sha256: "af3ba0f20bb2182e7e879b87c5e5fcb6bca70bd7f3e1fef1e71562b012638353",
        size: 132_894_272,
    },
    ModelFile {
        path: "ikari-reranker-coreml.json",
        sha256: "0fa2b4aad3ea966445a1dbd646326fda8658f47a434f5abfc70d6ebde4122a64",
        size: 5_014,
    },
    ModelFile {
        path: "ikari-reranker-model.json",
        sha256: "5a47773d23848d8f1f29eaa7a720b81d8d9927ed649ef4e75d81534dba87217a",
        size: 1_827,
    },
    ModelFile {
        path: "manifest.json",
        sha256: PROVISIONAL_SHA256,
        size: PROVISIONAL_SIZE,
    },
    ModelFile {
        path: "tokenizer.model",
        sha256: "008293028e1a9d9a1038d9b63d989a2319797dfeaa03f171093a57b33a3a8277",
        size: 1_831_879,
    },
];

/// reranker の ID（= モデル名 = 版の名前）の形の検査（ADR 0091 §0 の 6。ADR 0089 §0 の 8 の `<大きさ>-r<N>` を改めた）。
/// `ikari-reranker-<大きさ>-r<N>`（r1、r2。変えない）か、12-31 の書き出しからの
/// `ikari-reranker-<大きさ>-YYYYMMDD-HHMM`（JST。書き出しを始めた時刻）。大きさは小文字と数字（今は `130m`）。
/// 日付と時刻は桁数と範囲（月 1〜12、日 1〜31、時 0〜23、分 0〜59）まで見る
pub fn check_reranker_id(id: &str) -> Result<(), &'static str> {
    const BAD: &str =
        "reranker id must be ikari-reranker-<size>-r<N> or ikari-reranker-<size>-YYYYMMDD-HHMM";
    let rest = id.strip_prefix("ikari-reranker-").ok_or(BAD)?;
    let (size, version) = rest.split_once('-').ok_or(BAD)?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if size.is_empty()
        || !size
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    {
        return Err(BAD);
    }
    if let Some(n) = version.strip_prefix('r') {
        return if digits(n) { Ok(()) } else { Err(BAD) };
    }
    let (date, time) = version.split_once('-').ok_or(BAD)?;
    if date.len() != 8 || time.len() != 4 || !digits(date) || !digits(time) {
        return Err(BAD);
    }
    let num = |s: &str| s.parse::<u32>().unwrap_or(u32::MAX);
    let (month, day, hour, minute) = (
        num(&date[4..6]),
        num(&date[6..8]),
        num(&time[..2]),
        num(&time[2..]),
    );
    if (1..=12).contains(&month) && (1..=31).contains(&day) && hour < 24 && minute < 60 {
        Ok(())
    } else {
        Err(BAD)
    }
}

/// ikari-reranker 130m の Release の tar（ADR 0089 §4）。**暫定**（同上）
const RERANKER_130M_R1_URL: &str = "https://github.com/ikari-zen/ikari-reranker/releases/download/130m-r1/ikari-reranker-130m-r1-int8.tar";

/// reranker の行の Core AI の組（機種ごと。ADR 0091 §6.3）。12-31 に値を入れる PR がここを埋める。今は空
const RERANKER_130M_R1_CORE_AI: &[CoreAiPackage] = &[];

/// 行の Core AI の組を、`coreai` の feature があるときだけ載せる（ADR 0092 §3.2）。無いビルドでは空
/// （取得のボタンも形の切り替えも出ない。エンジン、檻役、設定画面、取得の部品のどれから見ても同じ）。
/// 切り替えはここ 1 か所。使う側に feature の条件を散らさない
const fn core_ai_rows(rows: &'static [CoreAiPackage]) -> &'static [CoreAiPackage] {
    if cfg!(feature = "coreai") { rows } else { &[] }
}

/// アプリに埋めたモデルの表（唯一。ADR 0060 §5、ADR 0089 §6）。足すときは評価してユーザーに聞く（CLAUDE.md）。
/// reranker の行の値は**暫定**（ADR 0089 §11。表とコードの注記）: `alpha` 3.0、締め切りは今の値、sha256 と大きさは
/// [`PROVISIONAL_SHA256`] の欄が `pack` のあとに決まる
pub const MODELS: &[ModelSpec] = &[
    ModelSpec {
        id: ZENZ_SMALL_ID,
        display_name: "zenz-v3.2 small",
        format: ModelFormat::Gguf,
        files: ZENZ_SMALL_FILES,
        source: Some(ModelSource::File {
            url: ZENZ_SMALL_URL,
            host: "huggingface.co",
        }),
        profile: ModelProfileKind::Zenz(ZENZ_V3_2_SMALL_PROFILE),
        core_ai: &[],
    },
    ModelSpec {
        id: RERANKER_130M_R1_ID,
        display_name: "ikari-reranker 130m",
        format: ModelFormat::CoreMlReranker,
        files: RERANKER_130M_R1_FILES,
        source: Some(ModelSource::Tar {
            url: RERANKER_130M_R1_URL,
            host: RERANKER_SOURCE_HOST,
            sha256: PROVISIONAL_SHA256,
            size: PROVISIONAL_SIZE,
        }),
        profile: ModelProfileKind::Reranker(RerankerProfile {
            inputs_version: 2,
            max_candidates: RERANKER_MAX_CANDIDATES_LIMIT,
            left_send_chars: 128,
            alpha: 3.0,
            ready_deadline_ms: 60_000,
            full_load_deadline_ms: 300_000,
        }),
        core_ai: core_ai_rows(RERANKER_130M_R1_CORE_AI),
    },
];

/// ID から表の行を引く
pub fn model_by_id(id: &str) -> Option<&'static ModelSpec> {
    MODELS.iter().find(|m| m.id == id)
}

/// 機種の語から Core AI の組を引く（完全一致だけ。無ければ None で、形は Core ML。ADR 0091 §3）
pub fn core_ai_package(spec: &ModelSpec, arch: &str) -> Option<&'static CoreAiPackage> {
    spec.core_ai.iter().find(|p| p.arch == arch)
}

/// 表のどれかの行が Core AI の組を持つか（空なら取得のボタンを出さない。ADR 0091 §10.2 の `core_ai_fetch`）
pub const CORE_AI_OFFERED: bool = {
    let mut offered = false;
    let mut i = 0;
    while i < MODELS.len() {
        if !MODELS[i].core_ai.is_empty() {
            offered = true;
        }
        i += 1;
    }
    offered
};

/// ファイルの列の形（sha256、パス、並び。パスは ASCII で、大文字と小文字を区別しない置き場でも重ならない）
fn check_files(files: &[ModelFile]) -> Result<(), &'static str> {
    if files.is_empty() {
        return Err("no files");
    }
    let mut folded = std::collections::BTreeSet::new();
    for (i, f) in files.iter().enumerate() {
        if !crate::sha256::is_sha256_hex(f.sha256) {
            return Err("malformed sha256");
        }
        let p = f.path;
        if p.is_empty()
            || !p.is_ascii()
            || p.starts_with('/')
            || p.contains('\\')
            || p.split('/').any(|c| c.is_empty() || c == "." || c == "..")
        {
            return Err("bad path");
        }
        if i > 0 && files[i - 1].path >= p {
            return Err("paths not sorted or duplicated");
        }
        if !folded.insert(p.to_ascii_lowercase()) {
            return Err("paths differ only in case");
        }
    }
    Ok(())
}

/// 取得元の URL の形（https で、ホストが表の値と同じ）
fn check_source_url(src: &ModelSource) -> Result<(), &'static str> {
    let Some(rest) = src.url().strip_prefix("https://") else {
        return Err("source is not https");
    };
    if rest.split('/').next() != Some(src.host()) {
        return Err("source host differs from url");
    }
    Ok(())
}

/// reranker の tar の取得元の形
fn check_tar_source(src: &ModelSource) -> Result<(), &'static str> {
    match src {
        ModelSource::Tar { host, sha256, .. } => {
            if *host != RERANKER_SOURCE_HOST || !crate::sha256::is_sha256_hex(sha256) {
                return Err("bad tar source");
            }
            Ok(())
        }
        ModelSource::File { .. } => Err("reranker source must be a tar"),
    }
}

/// Core AI の組 1 つの形（ADR 0091 §6）。ファイルの並びは manifest を読むときに見る（[`crate::core_ai`]）
fn check_core_ai(package: &CoreAiPackage) -> Result<(), &'static str> {
    // 置き場のディレクトリと inbox のファイルの名前の一部になる
    if !crate::core_ai::is_arch_word(package.arch) {
        return Err("bad core ai arch");
    }
    check_tar_source(&package.source)?;
    check_source_url(&package.source)?;
    if !matches!(package.source, ModelSource::Tar { size, .. } if size > 0) {
        return Err("core ai tar is empty");
    }
    let manifest = &package.manifest;
    if !crate::sha256::is_sha256_hex(manifest.sha256)
        || !(1..=crate::core_ai::MAX_MANIFEST_BYTES).contains(&manifest.size)
    {
        return Err("bad core ai manifest");
    }
    if package.table.path != crate::core_ai::TABLE_FILE
        || package.table.byte_len().is_none_or(|n| n == 0)
    {
        return Err("bad core ai table");
    }
    Ok(())
}

/// 表の 1 行の形を確かめる（試験と xtask が使う。ADR 0089 §6 の試験）。誤りは固定の語と ID
pub fn check_spec(spec: &ModelSpec) -> Result<(), String> {
    let fail = |what: &str| Err(format!("{}: {what}", spec.id));
    if spec.id.is_empty() || spec.display_name.is_empty() {
        return fail("empty id or display name");
    }
    if let Err(what) = check_files(spec.files) {
        return fail(what);
    }
    match (spec.format, &spec.profile) {
        (ModelFormat::Gguf, ModelProfileKind::Zenz(_)) => {
            if spec.files.len() != 1 {
                return fail("gguf must be one file");
            }
            if matches!(spec.source, Some(ModelSource::Tar { .. })) {
                return fail("gguf source must be a file");
            }
            if !spec.core_ai.is_empty() {
                return fail("gguf has no core ai packages");
            }
        }
        (ModelFormat::CoreMlReranker, ModelProfileKind::Reranker(r)) => {
            if let Err(what) = check_reranker_id(spec.id) {
                return fail(what);
            }
            let paths: Vec<&str> = spec.files.iter().map(|f| f.path).collect();
            if paths != RERANKER_FILES {
                return fail("reranker files differ from RERANKER_FILES");
            }
            if r.max_candidates == 0 || r.max_candidates > RERANKER_MAX_CANDIDATES_LIMIT {
                return fail("max_candidates out of range");
            }
            if r.left_send_chars < RERANKER_LEFT_CONTEXT_CHARS {
                return fail("left_send_chars shorter than the model's left context");
            }
            if r.inputs_version == 0 {
                return fail("inputs_version is zero");
            }
            if r.ready_deadline_ms == 0 || r.full_load_deadline_ms < r.ready_deadline_ms {
                return fail("bad deadlines");
            }
            if let Some(Err(what)) = spec.source.as_ref().map(check_tar_source) {
                return fail(what);
            }
            for (i, package) in spec.core_ai.iter().enumerate() {
                if let Err(what) = check_core_ai(package) {
                    return fail(what);
                }
                // 大文字と小文字だけの違いも、置き場の名前が重なる
                if spec.core_ai[..i]
                    .iter()
                    .any(|p| p.arch.eq_ignore_ascii_case(package.arch))
                {
                    return fail("duplicated core ai arch");
                }
            }
        }
        _ => return fail("format and profile disagree"),
    }
    if let Some(Err(what)) = spec.source.as_ref().map(check_source_url) {
        return fail(what);
    }
    Ok(())
}

// ---------------------------------------------------------------- 移行中の写し（モジュールの説明。レーン B・C が消す）

/// 取得できるプリセットのモデル 1 件（ADR 0076 §4.2）。[`MODELS`] の gguf の行の写し
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelPreset {
    /// `ikari-data model fetch --preset <id>` の ID
    pub id: &'static str,
    pub file_name: &'static str,
    pub sha256: &'static str,
    pub size: u64,
    /// 取得元（https。始めの URL のホストを、要求の前に確かめる）
    pub url: &'static str,
    /// `url` のホスト（小文字。表の書き損じで別のホストに行かないよう、`ikari-data` が要求の前に照らす）
    pub host: &'static str,
    /// モデルの記述（プロンプトの形式、加点の重み、上限。ADR 0060 §3）。`profile_by_id` が引く
    pub profile: ModelProfile,
}

/// gguf で、1 ファイルの取得元と zenz の profile を持つ行か（旧い形に写せる行）
const fn is_preset_row(s: &ModelSpec) -> bool {
    matches!(
        (s.format, s.source, s.profile),
        (
            ModelFormat::Gguf,
            Some(ModelSource::File { .. }),
            ModelProfileKind::Zenz(_)
        )
    ) && s.files.len() == 1
}

/// 旧い形に写す（`is_preset_row` の行だけを渡す）
const fn preset_of(s: &ModelSpec) -> ModelPreset {
    let (url, host) = match s.source {
        Some(ModelSource::File { url, host }) => (url, host),
        _ => panic!("not a preset row"),
    };
    let profile = match s.profile {
        ModelProfileKind::Zenz(p) => p,
        ModelProfileKind::Reranker(_) => panic!("not a preset row"),
    };
    ModelPreset {
        id: s.id,
        file_name: s.files[0].path,
        sha256: s.files[0].sha256,
        size: s.files[0].size,
        url,
        host,
        profile,
    }
}

const PRESET_COUNT: usize = {
    let mut n = 0;
    let mut i = 0;
    while i < MODELS.len() {
        if is_preset_row(&MODELS[i]) {
            n += 1;
        }
        i += 1;
    }
    n
};

const FIRST_PRESET: usize = {
    let mut i = 0;
    while !is_preset_row(&MODELS[i]) {
        i += 1;
    }
    i
};

/// 旧い表の形（[`MODELS`] の gguf の行の写し。別の表ではない）。取得元（`ikari-data`、xtask）と profile（lm）の読み手が使う
pub const MODEL_PRESETS: &[ModelPreset] = &{
    let mut out = [preset_of(&MODELS[FIRST_PRESET]); PRESET_COUNT];
    let mut i = 0;
    let mut n = 0;
    while i < MODELS.len() {
        if is_preset_row(&MODELS[i]) {
            out[n] = preset_of(&MODELS[i]);
            n += 1;
        }
        i += 1;
    }
    out
};

/// 受けるモデル 1 件を、表の行から作る
const fn known_of(p: &ModelPreset) -> KnownModel {
    KnownModel {
        file_name: p.file_name,
        sha256: p.sha256,
        size: p.size,
    }
}

/// 今アプリが受けるモデル（gguf）。`MODEL_PRESETS` から作る（別の表ではない）
pub const KNOWN_MODELS: &[KnownModel] = &{
    let mut out = [known_of(&MODEL_PRESETS[0]); PRESET_COUNT];
    let mut i = 0;
    while i < PRESET_COUNT {
        out[i] = known_of(&MODEL_PRESETS[i]);
        i += 1;
    }
    out
};

/// ID からプリセット（旧い形）を引く
pub fn preset_by_id(id: &str) -> Option<&'static ModelPreset> {
    MODEL_PRESETS.iter().find(|p| p.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_are_known_models_with_https_urls() {
        for p in MODEL_PRESETS {
            assert!(p.url.starts_with("https://"), "{}", p.id);
            let authority = p.url["https://".len()..].split('/').next().unwrap();
            assert_eq!(authority, p.host, "{}", p.id);
            assert!(
                KNOWN_MODELS.iter().any(|k| k.file_name == p.file_name
                    && k.sha256 == p.sha256
                    && k.size == p.size),
                "{}",
                p.id
            );
        }
        assert!(preset_by_id(ZENZ_SMALL_ID).is_some());
        assert!(preset_by_id("nope").is_none());
    }

    #[test]
    fn file_name_matches_engine() {
        let engine = include_str!("../../engine/src/lib.rs");
        let want = format!("pub const MODEL_FILE_NAME: &str = \"{ZENZ_SMALL_FILE_NAME}\";");
        assert!(
            engine.contains(&want),
            "engine の MODEL_FILE_NAME と食い違っています"
        );
    }

    /// 受けるモデルは表の行から作る。行の数と ID の重なりを見つける（足すときの取り違え）
    #[test]
    fn known_models_follow_the_table_and_ids_are_unique() {
        assert_eq!(KNOWN_MODELS.len(), MODEL_PRESETS.len());
        for (k, p) in KNOWN_MODELS.iter().zip(MODEL_PRESETS) {
            assert_eq!(
                (k.file_name, k.sha256, k.size),
                (p.file_name, p.sha256, p.size)
            );
        }
        for (i, m) in MODELS.iter().enumerate() {
            assert!(MODELS[..i].iter().all(|q| q.id != m.id), "{}", m.id);
        }
        for (i, p) in MODEL_PRESETS.iter().enumerate() {
            assert!(
                MODEL_PRESETS[..i]
                    .iter()
                    .all(|q| q.file_name != p.file_name)
            );
        }
    }

    #[test]
    fn known_sha256_are_well_formed() {
        for m in KNOWN_MODELS {
            assert!(crate::sha256::is_sha256_hex(m.sha256), "{}", m.file_name);
        }
    }

    /// 写しは表の gguf の行と同じ値（移行の間に値が変わらない）
    #[test]
    fn the_preset_copy_keeps_the_zenz_values() {
        let m = model_by_id(ZENZ_SMALL_ID).unwrap();
        let p = preset_by_id(ZENZ_SMALL_ID).unwrap();
        assert_eq!(p.file_name, m.files[0].path);
        assert_eq!(p.sha256, m.files[0].sha256);
        assert_eq!(p.size, m.files[0].size);
        assert_eq!(Some(p.url), m.source.map(|s| s.url()));
        assert_eq!(Some(p.host), m.source.map(|s| s.host()));
        assert_eq!(ModelProfileKind::Zenz(p.profile), m.profile);
        assert!(model_by_id("nope").is_none());
    }

    #[test]
    fn every_row_passes_the_shape_check() {
        for m in MODELS {
            assert_eq!(check_spec(m), Ok(()), "{}", m.id);
        }
    }

    /// 製品の LM の行は暫定の値で入っている（ADR 0089 §11）。値が決まったら [`PROVISIONAL_SHA256`] が表に無くなる
    #[test]
    fn the_reranker_row_is_well_formed_and_provisional_values_are_marked() {
        let row = model_by_id(RERANKER_130M_R1_ID).unwrap();
        check_spec(row).unwrap();
        assert_eq!(row.format, ModelFormat::CoreMlReranker);
        for f in row.files {
            assert_eq!(
                f.sha256 == PROVISIONAL_SHA256,
                f.size == PROVISIONAL_SIZE,
                "{}",
                f.path
            );
        }
    }

    #[test]
    fn reranker_id_shape() {
        for ok in [
            "ikari-reranker-130m-r1",
            "ikari-reranker-130m-r12",
            "ikari-reranker-130m-20261231-0930",
            "ikari-reranker-test-r1",
        ] {
            assert_eq!(check_reranker_id(ok), Ok(()), "{ok}");
        }
        for bad in [
            "",
            "ikari-reranker-",
            "ikari-reranker-130m",
            "ikari-reranker-130m-r",
            "ikari-reranker-130m-rx",
            "ikari-reranker-130m-2026123-0930",
            "ikari-reranker-130m-20261231-930",
            "ikari-reranker-130m-20261331-0930",
            "ikari-reranker-130m-20261231-2460",
            "ikari-reranker-130m-20261231",
            "ikari-reranker-130m-20261231-0930-x",
            "ikari-reranker-130M-r1",
            "reranker-130m-r1",
        ] {
            assert!(check_reranker_id(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn reranker_file_lists_are_sorted_and_partition_the_whole() {
        assert!(RERANKER_FILES.windows(2).all(|w| w[0] < w[1]));
        let mut both: Vec<&str> = RERANKER_MODEL_FILES
            .iter()
            .chain(RERANKER_NOTICE_FILES.iter())
            .copied()
            .collect();
        both.sort_unstable();
        assert_eq!(both, RERANKER_FILES);
    }

    const SHA: &str = "0000000000000000000000000000000000000000000000000000000000000000";

    fn sample_reranker(files: &'static [ModelFile], profile: RerankerProfile) -> ModelSpec {
        ModelSpec {
            id: "ikari-reranker-sample-r1",
            display_name: "sample",
            format: ModelFormat::CoreMlReranker,
            files,
            source: Some(ModelSource::Tar {
                url: "https://github.com/example/example/releases/download/x/x.tar",
                host: RERANKER_SOURCE_HOST,
                sha256: SHA,
                size: 1,
            }),
            profile: ModelProfileKind::Reranker(profile),
            core_ai: &[],
        }
    }

    const SAMPLE_PROFILE: RerankerProfile = RerankerProfile {
        max_candidates: RERANKER_MAX_CANDIDATES_LIMIT,
        inputs_version: 2,
        left_send_chars: 128,
        alpha: 1.0,
        ready_deadline_ms: 60_000,
        full_load_deadline_ms: 300_000,
    };

    const SAMPLE_FILES: &[ModelFile] = &{
        let mut out = [ModelFile {
            path: "",
            sha256: SHA,
            size: 1,
        }; 11];
        let mut i = 0;
        while i < 11 {
            out[i].path = RERANKER_FILES[i];
            i += 1;
        }
        out
    };

    /// 形の検査（試験の中だけの行。製品の表には入らない）
    #[test]
    fn the_shape_check_accepts_a_reranker_row_and_rejects_bad_ones() {
        assert_eq!(
            check_spec(&sample_reranker(SAMPLE_FILES, SAMPLE_PROFILE)),
            Ok(())
        );
        // ファイルが足りない
        assert!(check_spec(&sample_reranker(&SAMPLE_FILES[1..], SAMPLE_PROFILE)).is_err());
        // 候補の上限が k を超える
        let too_many = RerankerProfile {
            max_candidates: RERANKER_MAX_CANDIDATES_LIMIT + 1,
            ..SAMPLE_PROFILE
        };
        assert!(check_spec(&sample_reranker(SAMPLE_FILES, too_many)).is_err());
        // 送る左文脈が、子の使う長さより短い
        let short_left = RerankerProfile {
            left_send_chars: RERANKER_LEFT_CONTEXT_CHARS - 1,
            ..SAMPLE_PROFILE
        };
        assert!(check_spec(&sample_reranker(SAMPLE_FILES, short_left)).is_err());
        // 取得元が GitHub でない
        let mut other_host = sample_reranker(SAMPLE_FILES, SAMPLE_PROFILE);
        other_host.source = Some(ModelSource::Tar {
            url: "https://huggingface.co/x.tar",
            host: "huggingface.co",
            sha256: SHA,
            size: 1,
        });
        assert!(check_spec(&other_host).is_err());
        // 形式と profile の食い違い
        let mut mixed = sample_reranker(SAMPLE_FILES, SAMPLE_PROFILE);
        mixed.format = ModelFormat::Gguf;
        assert!(check_spec(&mixed).is_err());
    }

    #[test]
    fn the_shape_check_rejects_parent_and_absolute_paths() {
        for bad in ["../x", "/x", "a/../b", "a//b", "a\\b", "./a", "あ"] {
            let files: &'static [ModelFile] = Box::leak(Box::new([ModelFile {
                path: bad,
                sha256: SHA,
                size: 1,
            }]));
            let spec = ModelSpec { files, ..MODELS[0] };
            assert!(check_spec(&spec).is_err(), "{bad}");
        }
    }

    #[test]
    fn paths_that_differ_only_in_case_are_rejected() {
        let file = |path| ModelFile {
            path,
            sha256: SHA,
            size: 1,
        };
        assert!(check_files(&[file("A/x"), file("a/x")]).is_err());
        assert_eq!(check_files(&[file("A/x"), file("a/y")]), Ok(()));
    }

    /// Core AI の組を持つ行は 1 つまで。機種の語だけから組を引く所（L4 の `core_ai_target`）が曖昧にならない
    #[test]
    fn at_most_one_row_offers_core_ai() {
        assert!(MODELS.iter().filter(|m| !m.core_ai.is_empty()).count() <= 1);
    }

    /// `coreai` が無いビルドでは、行に組を足しても空になる（Core AI なしの dmg。ADR 0092 §3.2）
    #[test]
    #[cfg(not(feature = "coreai"))]
    fn without_the_coreai_feature_rows_are_gated_empty() {
        static ROW: [CoreAiPackage; 1] = [SAMPLE_CORE_AI];
        assert!(core_ai_rows(&ROW).is_empty());
        const { assert!(!CORE_AI_OFFERED) };
    }

    /// `coreai` があるビルドでは、組がそのまま載る
    #[test]
    #[cfg(feature = "coreai")]
    fn with_the_coreai_feature_rows_are_kept() {
        static ROW: [CoreAiPackage; 1] = [SAMPLE_CORE_AI];
        assert_eq!(core_ai_rows(&ROW).len(), 1);
    }

    /// 今の表は Core ML だけ（ADR 0091 §10.1 の (a)・(b)）: どの行も、どの機種の語でも Core AI の組を返さない
    #[test]
    fn the_table_has_no_core_ai_packages_yet() {
        const { assert!(!CORE_AI_OFFERED) };
        for m in MODELS {
            assert!(m.core_ai.is_empty(), "{}", m.id);
            for arch in ["h16g", "H16G", "h16", ""] {
                assert_eq!(core_ai_package(m, arch), None, "{} {arch}", m.id);
            }
        }
    }

    const SAMPLE_CORE_AI: CoreAiPackage = CoreAiPackage {
        arch: "h16g",
        source: ModelSource::Tar {
            url: "https://github.com/example/example/releases/download/x/x-h16g.tar",
            host: RERANKER_SOURCE_HOST,
            sha256: SHA,
            size: 1,
        },
        manifest: ManifestPin {
            sha256: SHA,
            size: 1,
        },
        table: EmbeddingTable {
            path: "embedding.fp16.bin",
            rows: 3,
            dim: 2,
        },
    };

    fn with_core_ai(packages: Vec<CoreAiPackage>) -> ModelSpec {
        let mut spec = sample_reranker(SAMPLE_FILES, SAMPLE_PROFILE);
        spec.core_ai = Vec::leak(packages);
        spec
    }

    #[test]
    fn core_ai_packages_are_looked_up_by_the_exact_arch() {
        let spec = with_core_ai(vec![SAMPLE_CORE_AI]);
        assert_eq!(check_spec(&spec), Ok(()));
        assert_eq!(core_ai_package(&spec, "h16g"), Some(&SAMPLE_CORE_AI));
        for other in ["h16", "h16gx", "H16G", ""] {
            assert_eq!(core_ai_package(&spec, other), None, "{other}");
        }
    }

    #[test]
    fn the_shape_check_rejects_bad_core_ai_packages() {
        let base = SAMPLE_CORE_AI;
        let table = |path, rows| EmbeddingTable { path, rows, dim: 2 };
        for bad in [
            CoreAiPackage { arch: "", ..base },
            CoreAiPackage {
                arch: "../x",
                ..base
            },
            CoreAiPackage {
                arch: "h16g h17g",
                ..base
            },
            CoreAiPackage {
                manifest: ManifestPin {
                    sha256: "x",
                    size: 1,
                },
                ..base
            },
            CoreAiPackage {
                manifest: ManifestPin {
                    sha256: SHA,
                    size: 0,
                },
                ..base
            },
            CoreAiPackage {
                manifest: ManifestPin {
                    sha256: SHA,
                    size: crate::core_ai::MAX_MANIFEST_BYTES + 1,
                },
                ..base
            },
            CoreAiPackage {
                table: table("../table.bin", 3),
                ..base
            },
            CoreAiPackage {
                table: table("embedding.fp16.bin", 0),
                ..base
            },
            CoreAiPackage {
                source: ModelSource::File {
                    url: "https://github.com/x.tar",
                    host: RERANKER_SOURCE_HOST,
                },
                ..base
            },
        ] {
            assert!(check_spec(&with_core_ai(vec![bad])).is_err(), "{bad:?}");
        }
        assert!(check_spec(&with_core_ai(vec![base, base])).is_err());
        let gguf = ModelSpec {
            core_ai: Vec::leak(vec![base]),
            ..MODELS[0]
        };
        assert!(check_spec(&gguf).is_err());
    }
}
