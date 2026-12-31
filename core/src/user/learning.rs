//! 文脈付きの学習の保存先（ADR 0002 §8.2, §8.3）。
//!
//! 保存するのは (読み, 表記, 文脈の特徴量のハッシュ) ごとの回数だけで、左文脈の生テキストは持たない。
//! 文として残りうるのは、利用者が 1 回の変換で確定した候補（`phrase`、読みが
//! [`MAX_READING_CHARS`] 文字以下のものだけ）と、そのセグメントに限る。
//! 取り込み（`initial` 層）は 1 語ずつの `word` 記録だけを作り、文は持たない（NFR-19）。
//! 特徴量のプライバシー上の性質は [`super::features`] のモジュール doc を参照。

use std::collections::BTreeMap;
use std::ops::Bound;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use ikari_dict_format::MAX_READING_CHARS;
use ikari_dict_format::reading::normalize_key;

use super::features::{FeatureKind, extract_named};
use super::util::{
    MAX_USER_FILE_BYTES, check_schema, fnv1a64, fnv1a64_continue, has_cell_breaker, parse_error,
    parse_header, read_optional, write_atomic_with,
};
use super::{ContextFeatures, RecentChoices, RecentClock, UserDataError};
use crate::candidate::{CandidateOrigin, Segment};
use crate::converter::CommitEvent;
use crate::dict::Grammar;
use crate::pos::{PosAttr, PosScheme};
use crate::vectors::WordVectors;

pub const LEARNING_SCHEMA: u32 = 1;
/// 保存する行数の上限。超えたら `last_day` の古いものから捨てる。
pub const MAX_LEARNING_ROWS: usize = 200_000;
/// 保存する大きさの上限（バイト。ヘッダを含む）。行数の上限と両方を守る。
/// 暫定（未計測）。読む側の上限（`MAX_USER_FILE_BYTES`）より小さいことだけを条件に置いた
pub(super) const MAX_LEARNING_BYTES: usize = 48 * 1024 * 1024;
const _: () = assert!((MAX_LEARNING_BYTES as u64) < MAX_USER_FILE_BYTES);
/// インポートで受け取る学習の 1 行の長さの上限（バイト）。インポートの検証だけが見る（`open` は見ない）。
/// 暫定（未計測）。今の版が書ける最長の行の見積り（約 28 KB。32 文節がどれもユーザー辞書の最長の表記）より大きい値
pub(super) const MAX_LEARNING_LINE_BYTES: usize = 64 * 1024;
const PERCENT_FULL: usize = 100;
/// 上限を超えたとき、上限の何 % まで刈るか（余裕 5%。保存のたびに刈り込みが走らないように）。暫定（未計測）
const PRUNE_FLOOR_PERCENT: usize = 95;
/// 1 回の `save` で直列化をやり直す回数の上限。刈った直後に行が増え続けても、保存が終わらなくなるのを避ける
const SAVE_ATTEMPTS: usize = 3;
/// 残す退避ファイル（`.bad`）の数（新しいものから）。暫定（未計測。`backups/` の数に合わせた）
const KEPT_QUARANTINED: usize = 3;
/// 刈り込みの順を決める材料（1 行ぶん。キーの中身は見せない）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PruneRow {
    pub layer: Layer,
    pub unit: Unit,
    /// 文脈の特徴量を持たない行（`feature == 0`）
    pub unconditional: bool,
    pub count: u32,
    pub last_day: u32,
    /// キー（読み、表記、特徴量）の FNV-1a 64。同じ値の行の順を偏りなく決めるため
    pub key_hash: u64,
}

/// 刈り込みで捨てる順（小さい値から捨てる。同じ値ならキーの順）。製品の既定は [`default_prune_order`]。
pub type PruneOrderFn = fn(&PruneRow) -> u64;

#[cfg(any(test, feature = "dev-knobs"))]
const UNCONDITIONAL_SHIFT: u32 = 62;
#[cfg(any(test, feature = "dev-knobs"))]
const LAST_DAY_SHIFT: u32 = 30;
#[cfg(any(test, feature = "dev-knobs"))]
const HASH30_MASK: u64 = (1 << 30) - 1;
#[cfg(any(test, feature = "dev-knobs"))]
const COUNT_SHIFT: u32 = 14;
#[cfg(any(test, feature = "dev-knobs"))]
const COUNT16_MAX: u64 = (1 << 16) - 1;
#[cfg(any(test, feature = "dev-knobs"))]
const HASH14_MASK: u64 = (1 << 14) - 1;

/// 評価用の案 C: Unconditional 以外を `last_day` の古い順に先に刈り、Unconditional は最後。
/// 同じ `last_day` の中はキーのハッシュ順（五十音順の偏りを避ける）。
#[cfg(any(test, feature = "dev-knobs"))]
#[cfg_attr(not(feature = "dev-knobs"), allow(dead_code))]
pub fn prune_order_unconditional_last(row: &PruneRow) -> u64 {
    (u64::from(row.unconditional) << UNCONDITIONAL_SHIFT)
        | (u64::from(row.last_day) << LAST_DAY_SHIFT)
        | (row.key_hash & HASH30_MASK)
}

/// 評価用の案 C2: C に加えて、同じ `last_day` の中では `count` の大きい行を後に刈る。
#[cfg(any(test, feature = "dev-knobs"))]
#[cfg_attr(not(feature = "dev-knobs"), allow(dead_code))]
pub fn prune_order_unconditional_last_by_count(row: &PruneRow) -> u64 {
    (u64::from(row.unconditional) << UNCONDITIONAL_SHIFT)
        | (u64::from(row.last_day) << LAST_DAY_SHIFT)
        | (u64::from(row.count).min(COUNT16_MAX) << COUNT_SHIFT)
        | (row.key_hash & HASH14_MASK)
}

/// 既定: `last_day` の古い順（製品の挙動）。
pub fn default_prune_order(row: &PruneRow) -> u64 {
    u64::from(row.last_day)
}

/// Rewriter の候補は表記ではなく書式を学習する（`@rw:<name>:<format>`）。
pub const REWRITER_KEY_PREFIX: &str = "@rw:";

/// `save` が（刈り込みを含めて）ロックを持ち続ける行数の上限
const SAVE_CHUNK_ROWS: usize = 2048;
/// ヘッダと列の見出しの行数
const HEADER_LINES: usize = 2;
const HEADER_NAME: &str = "#ikari-learning";
/// ヘッダの、行の品詞名の体系の印（`pos=<PosScheme::name>` か `pos=mixed`。ADR 0002 §8.2）
const POS_SCHEME_KEY: &str = "pos";
/// 今の辞書と違う体系か、体系の分からない行が残っているかもしれないときの印
const POS_SCHEME_MIXED: &str = "mixed";
const COLUMNS: &str = "layer\tsource\tunit\treading\tsurface\tsegments\tfeature\tcount\tlast_day";
const COLUMN_COUNT: usize = 9;
const NO_SOURCE: &str = "-";
const USAGE_SOURCE: u32 = 0;
const SEGMENT_JOINER: &str = " + ";
const SEGMENT_FIELD_SEPARATOR: &str = "/";
const UNKNOWN_POS_NAME: &str = "*";
const SALT_HEX_DIGITS: usize = 16;

/// 学習の層
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerSel {
    Usage,
    Initial,
    All,
}

/// 記録の層（`LayerSel::All` は選択だけで、記録の層ではない）
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Layer {
    Usage,
    Initial,
}

impl Layer {
    pub fn as_str(self) -> &'static str {
        match self {
            Layer::Usage => "usage",
            Layer::Initial => "initial",
        }
    }
}

/// 記録の単位。`phrase` は確定した候補全体、`word` はセグメント。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Unit {
    Phrase,
    Word,
}

impl Unit {
    pub fn as_str(self) -> &'static str {
        match self {
            Unit::Phrase => "phrase",
            Unit::Word => "word",
        }
    }
}

/// 保存するセグメント（語IDは保存しない。文字列で持つ）
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SegmentKey {
    pub surface: String,
    pub reading: String,
    pub pos_name: String,
}

/// 学習の 1 行（読み出し用）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LearningRecord {
    pub layer: Layer,
    /// `initial` の取り込み元の番号。`usage` は None
    pub source: Option<u32>,
    pub unit: Unit,
    pub reading: String,
    pub surface: String,
    pub segments: String,
    pub feature: u64,
    pub count: u32,
    pub last_day: u32,
}

impl LearningRecord {
    /// 1 語の確定で作られた `phrase` の行か（内容語 1 つだけの `segments`。ADR 0098 §3.1）。
    /// 1 語の確定は `word` の行を作らないので、語の加点を引くときは `word` の行として読む。
    /// 保存された品詞名は `scheme`（使っている辞書の品詞体系）の名前として読む。
    pub(crate) fn is_single_word_phrase_in(&self, scheme: PosScheme) -> bool {
        if self.unit != Unit::Phrase || self.segments.contains(SEGMENT_JOINER) {
            return false;
        }
        let mut fields = self.segments.rsplitn(3, SEGMENT_FIELD_SEPARATOR);
        let (Some(pos), Some(reading), Some(surface)) =
            (fields.next(), fields.next(), fields.next())
        else {
            return false;
        };
        surface == self.surface
            && reading == self.reading
            && PosAttr::classify(scheme, pos).is_content()
    }
}

/// 並び順は読みが先頭（読みで範囲検索するため）。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    reading: String,
    unit: Unit,
    feature: u64,
    layer: Layer,
    source: u32,
    surface: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Stat {
    segments: String,
    count: u32,
    last_day: u32,
}

type Rows = BTreeMap<Key, Stat>;

/// 刈り込みの候補の 1 行。`count` と `last_day` は読んだときの値で、消す直前に変わっていないかを見る。
struct Ranked {
    rank: u64,
    key: Key,
    count: u32,
    last_day: u32,
    /// ファイルでの 1 行の大きさ（改行を含む）
    bytes: usize,
}

/// 評価用の人工の 1 確定（`LearningStore::record_synthetic_for_eval`）。
#[cfg(feature = "dev-knobs")]
#[derive(Clone, Debug)]
pub struct SyntheticCommit {
    pub reading: String,
    pub surface: String,
    /// `phrase` 行の `segments` 列
    pub segments: String,
    /// `word` 行を作るセグメント（内容語）
    pub words: Vec<SegmentKey>,
    /// 特徴量（種類と、ハッシュの代わりの数。`Unconditional` は 0）
    pub features: Vec<(FeatureKind, u64)>,
    /// 1 位以外を選んだ確定（`record` の `ev.explicit`）
    pub explicit: bool,
}

/// 保存の上限（行数とバイト数）と、超えたときに刈る先。
#[derive(Clone, Copy, Debug)]
struct SaveLimits {
    rows: usize,
    bytes: usize,
    floor_percent: usize,
}

impl SaveLimits {
    fn allows(&self, rows: usize, bytes: usize) -> bool {
        rows <= self.rows && bytes <= self.bytes
    }

    /// `limit` を超えていれば刈る先、超えていなければ今の値のまま。
    fn target(&self, current: usize, limit: usize) -> usize {
        if current <= limit {
            return current;
        }
        let pct = self.floor_percent;
        limit / PERCENT_FULL * pct + limit % PERCENT_FULL * pct / PERCENT_FULL
    }
}

/// 確定を記録するときの重み（ADR 0057）。ファイルの形式は変えず、`count` を何回分増やすかだけを決める。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordPolicy {
    /// 1 位以外を選んだ確定（人間の意図が明らか）の回数の重み
    pub explicit_weight: u32,
    /// 1 位のまま確定したもの（慌てて確定したかもしれない）の回数の重み。0 なら記録しない
    pub top_weight: u32,
    /// 1 位の確定で、記録がすでにあるときに `last_day` だけを更新する（`top_weight` が 0 のときの忘却の起点）
    pub top_refresh: bool,
}

impl Default for RecordPolicy {
    fn default() -> Self {
        Self {
            explicit_weight: 4,
            top_weight: 0,
            top_refresh: true,
        }
    }
}

/// `LearningStore::save` が書いた量。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SaveStats {
    /// 書いた行数（ヘッダを除く）
    pub rows: usize,
    /// 書いたバイト数
    pub bytes: usize,
    /// 刈り込みで消した行数（刈り込みがなければ 0）
    pub pruned: usize,
}

/// 学習の記録。メモリに全件を持ち、`save` で TSV に書く（一時ファイル + rename）。
pub struct LearningStore {
    policy: RwLock<RecordPolicy>,
    path: PathBuf,
    salt: u64,
    /// 開いたファイルにあった品詞体系の印（なければ None = 不明）。保存するヘッダを決めるためだけに使い、
    /// 今の辞書と違っても、読み方と順位は変えない
    file_pos_scheme: Option<String>,
    /// 開いたファイルの行が残っているかもしれない。1 度でも空になれば false
    has_file_rows: AtomicBool,
    rows: RwLock<Rows>,
    grammar: OnceLock<Arc<dyn Grammar>>,
    /// 保存時の行数の上限（既定は `MAX_LEARNING_ROWS`。変えられるのは `dev-knobs` だけ）
    max_rows: AtomicUsize,
    /// 保存時の大きさの上限（既定は `MAX_LEARNING_BYTES`。変えるのはテストだけ）
    max_bytes: AtomicUsize,
    /// 刈り込みの順（既定は `default_prune_order`。変えられるのは `dev-knobs` だけ）
    prune_order: RwLock<PruneOrderFn>,
    /// 上限を超えたとき、上限の何 % まで刈るか（既定は `PRUNE_FLOOR_PERCENT`。変えられるのは `dev-knobs` だけ）
    prune_floor_percent: AtomicUsize,
    /// 上限を超えて刈り込みが走った回数（評価用の計数）
    prune_events: AtomicUsize,
    /// 評価用の案 D: 1 位のままの確定では `Bag` の行を作らない（既定は false。変えられるのは `dev-knobs` だけ）
    #[cfg(feature = "dev-knobs")]
    skip_bag_on_top: AtomicBool,
    /// 同じ読みで直前に選んだ表記（保存しない。ADR 0045）
    recent: RecentChoices,
}

impl LearningStore {
    /// ファイルがなければ空で作る（ソルトを生成する。ファイルは `save` で作られる）。
    /// ファイルが不正なら何も返さずエラー（既存のファイルは変更しない）。
    pub fn open(path: &Path) -> Result<Self, UserDataError> {
        Self::open_with_recent_clock(path, RecentClock::System)
    }

    /// `open` と同じで、直前の選択の時計を差し替える（eval とテスト用）。
    pub fn open_with_recent_clock(path: &Path, clock: RecentClock) -> Result<Self, UserDataError> {
        let (header, rows) = match read_optional(path)? {
            Some(text) => parse(&text, path)?,
            None => (Header::new(new_salt()), Rows::new()),
        };
        Ok(Self {
            policy: RwLock::new(RecordPolicy::default()),
            path: path.to_path_buf(),
            salt: header.salt,
            file_pos_scheme: header.pos_scheme,
            has_file_rows: AtomicBool::new(!rows.is_empty()),
            rows: RwLock::new(rows),
            grammar: OnceLock::new(),
            max_rows: AtomicUsize::new(MAX_LEARNING_ROWS),
            max_bytes: AtomicUsize::new(MAX_LEARNING_BYTES),
            prune_order: RwLock::new(default_prune_order),
            prune_floor_percent: AtomicUsize::new(PRUNE_FLOOR_PERCENT),
            prune_events: AtomicUsize::new(0),
            #[cfg(feature = "dev-knobs")]
            skip_bag_on_top: AtomicBool::new(false),
            recent: RecentChoices::new(clock),
        })
    }

    /// `open` と同じで、ファイルの中身が不正なとき（列、値、重複、UTF-8）、読む量の上限を超えるとき、通常のファイルでないときは、それを `<名前>.bad`（あれば `.bad.1`、`.2` …）へ
    /// 移し（rename。中身も権限も変えない）、空の学習で開く。壊れた学習ファイルで日本語が打てなくなるのを避けるため。
    /// 移した先を 2 つ目の値で返す（正常なら None）。退避したものは新しい `KEPT_QUARANTINED` 個だけ残す。移せなかったとき、読み取りの失敗（権限、I/O）、`Schema` の不一致（新しい版の形式）は、元のエラーを返して何も変えない（データを失わない側）。
    pub fn open_or_quarantine(path: &Path) -> Result<(Self, Option<PathBuf>), UserDataError> {
        match Self::open(path) {
            Ok(store) => Ok((store, None)),
            // 退避するのは、次の起動でも同じ理由で読めないものだけ。読み取りの失敗（権限、I/O）と、
            // 新しい版が書いた形式（Schema。ダウングレード）は、触らずエラーで止める
            Err(err) if !is_unusable_file(&err, path) => Err(err),
            Err(err) => {
                let moved = quarantine(path).map_err(|_| err)?;
                Ok((Self::open(path)?, Some(moved)))
            }
        }
    }

    /// 学習ファイルの中身を検証する（エクスポートのインポートの事前検証用）。
    pub fn validate_text(text: &str) -> Result<(), UserDataError> {
        parse(text, Path::new(LEARNING_SECTION_NAME)).map(|_| ())
    }

    /// インポートで受け取る学習の大きさ、行数、1 行の長さを確かめる。形式は見ない（`validate_text`）。
    /// 今あるファイルを開くときは使わない（長い行があるだけで、学習が全部退避されるのを避ける）。
    pub(super) fn check_import_limits(text: &str) -> Result<(), UserDataError> {
        if text.len() > MAX_LEARNING_BYTES {
            return Err(UserDataError::Invalid(format!(
                "学習が大きすぎます（{} バイト。上限 {MAX_LEARNING_BYTES} バイト）",
                text.len()
            )));
        }
        let mut rows = 0;
        for (i, line) in text.lines().enumerate() {
            if line.len() > MAX_LEARNING_LINE_BYTES {
                return Err(UserDataError::Invalid(format!(
                    "学習の {} 行目が長すぎます（{} バイト。上限 {MAX_LEARNING_LINE_BYTES} バイト）",
                    i + 1,
                    line.len()
                )));
            }
            rows += usize::from(i >= HEADER_LINES && !line.is_empty());
        }
        if rows > MAX_LEARNING_ROWS {
            return Err(UserDataError::Invalid(format!(
                "学習の行が多すぎます（{rows} 行。上限 {MAX_LEARNING_ROWS} 行）"
            )));
        }
        Ok(())
    }

    /// 退避した学習ファイル（`.bad`）をすべて消す（学習を全部リセットしたとき）。
    /// 消せないものがあっても残りは消し、最初の失敗を返す。フォルダは学習のファイルではないので触らない。
    pub fn remove_quarantined(&self) -> std::io::Result<()> {
        let mut result = Ok(());
        for (_, file) in list_quarantined(&self.path)? {
            match std::fs::remove_file(&file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound && !file.is_dir() => {
                    result = result.and(Err(e));
                }
                _ => {}
            }
        }
        result
    }

    /// 品詞名を引く文法を結びつける。結びつけると、特徴量の `Prev` が品詞1（`名詞` など）で作られ、
    /// 保存するセグメントに品詞名が入り、`word` 記録が内容語に限られる。
    /// 辞書を作り直しても学習が壊れないように、本番では必ず呼ぶ。最初の 1 回だけ有効。
    pub fn attach_grammar(&self, grammar: Arc<dyn Grammar>) {
        let _ = self.grammar.set(grammar);
    }

    /// 結びつけた文法。`LearningRanker` も同じものを使い、記録と加点で特徴量が食い違わないようにする。
    pub fn grammar(&self) -> Option<&dyn Grammar> {
        self.grammar.get().map(|g| &**g)
    }

    /// 記録の重み（既定は `RecordPolicy::default`）。
    pub fn record_policy(&self) -> RecordPolicy {
        *self.policy.read().unwrap_or_else(|e| e.into_inner())
    }

    /// 記録の重みを変える（設定から。`stack` が組み立てのときに呼ぶ）。
    pub fn set_record_policy(&self, policy: RecordPolicy) {
        *self.policy.write().unwrap_or_else(|e| e.into_inner()) = policy;
    }

    /// 確定を `usage` 層に記録する。secure の確定は `Conversion::commit` が None を返すので、ここには来ない。
    /// 保存される内容（行・回数・`last_day`）が実際に変わったときだけ true を返す（変わらないなら保存は要らない）。
    pub fn record(&self, ev: &CommitEvent, vectors: Option<&dyn WordVectors>, today: u32) -> bool {
        let feats = extract_named(&ev.analysis, self.grammar(), vectors, self.salt);
        let reading = normalize_key(&ev.reading);
        if reading.is_empty() {
            return false;
        }
        let cand = &ev.candidate;
        let policy = self.record_policy();
        let (weight, refresh) = if ev.explicit {
            (policy.explicit_weight, false)
        } else {
            (policy.top_weight, policy.top_refresh)
        };
        if weight == 0 && !refresh {
            return false;
        }
        let mut rows = self.write();
        let mut changed = false;

        let (surface_key, segments_text) = match cand.origin {
            CandidateOrigin::Rewriter { name, format } => {
                let key = rewriter_key(name, format);
                (key.clone(), key)
            }
            _ => (cand.surface.clone(), self.segments_text(&cand.segments)),
        };
        if has_cell_breaker(&surface_key) || has_cell_breaker(&segments_text) {
            return false;
        }
        if reading.chars().count() <= MAX_READING_CHARS {
            // 直前ボーナスの元になる「直前の選択」も、1 位のままの確定では覚えない（#931）。
            // `top_weight` を上げて 1 位の確定も学習する設定にしたときだけ覚える
            if ev.explicit || weight > 0 {
                self.recent.note(&reading, &surface_key);
            }
            for f in feats
                .features
                .iter()
                .filter(|f| self.keeps_feature(f.kind, ev.explicit))
            {
                changed |= bump(
                    &mut rows,
                    Key {
                        reading: reading.clone(),
                        unit: Unit::Phrase,
                        feature: f.hash,
                        layer: Layer::Usage,
                        source: USAGE_SOURCE,
                        surface: surface_key.clone(),
                    },
                    &segments_text,
                    today,
                    weight,
                    refresh,
                );
            }
        }

        let is_rewriter = matches!(cand.origin, CandidateOrigin::Rewriter { .. });
        if !is_rewriter && !ev.phrase_only && cand.segments.len() > 1 {
            for seg in &cand.segments {
                if !self.is_recordable_word(seg) {
                    continue;
                }
                let seg_reading = normalize_key(&seg.reading);
                let text = self.segments_text(std::slice::from_ref(seg));
                if seg_reading.is_empty()
                    || has_cell_breaker(&seg.surface)
                    || has_cell_breaker(&text)
                {
                    continue;
                }
                for f in feats
                    .features
                    .iter()
                    .filter(|f| self.keeps_feature(f.kind, ev.explicit))
                {
                    changed |= bump(
                        &mut rows,
                        Key {
                            reading: seg_reading.clone(),
                            unit: Unit::Word,
                            feature: f.hash,
                            layer: Layer::Usage,
                            source: USAGE_SOURCE,
                            surface: seg.surface.clone(),
                        },
                        &text,
                        today,
                        weight,
                        refresh,
                    );
                }
            }
        }
        changed
    }

    /// この特徴量の行を記録するか。製品は常に true（評価の案 D だけが、1 位のままの確定の `Bag` を止める）。
    #[cfg(not(feature = "dev-knobs"))]
    fn keeps_feature(&self, _kind: FeatureKind, _explicit: bool) -> bool {
        true
    }

    #[cfg(feature = "dev-knobs")]
    fn keeps_feature(&self, kind: FeatureKind, explicit: bool) -> bool {
        explicit || kind != FeatureKind::Bag || !self.skip_bag_on_top.load(Ordering::Relaxed)
    }

    /// 取り込みなどからの `initial` 層の記録。`segs` が 1 つなら `word`、複数なら連結した `phrase`。
    /// 特徴量ごとに 1 行を作る。表記や読みにタブ・改行があるものは無視する。
    pub fn add_initial(
        &self,
        source: u32,
        reading: &str,
        segs: &[SegmentKey],
        feats: &ContextFeatures,
        today: u32,
    ) {
        let reading = normalize_key(reading);
        if reading.is_empty() || segs.is_empty() {
            return;
        }
        let (unit, surface) = if segs.len() == 1 {
            (Unit::Word, segs[0].surface.clone())
        } else {
            (
                Unit::Phrase,
                segs.iter().map(|s| s.surface.as_str()).collect::<String>(),
            )
        };
        let text = segs
            .iter()
            .map(segment_text)
            .collect::<Vec<_>>()
            .join(SEGMENT_JOINER);
        if surface.is_empty()
            || has_cell_breaker(&reading)
            || has_cell_breaker(&surface)
            || has_cell_breaker(&text)
        {
            return;
        }
        let mut rows = self.write();
        for f in &feats.features {
            bump(
                &mut rows,
                Key {
                    reading: reading.clone(),
                    unit,
                    feature: f.hash,
                    layer: Layer::Initial,
                    source,
                    surface: surface.clone(),
                },
                &text,
                today,
                1,
                false,
            );
        }
    }

    pub fn reset(&self, layer: LayerSel) {
        if matches!(layer, LayerSel::All | LayerSel::Usage) {
            self.recent.clear();
        }
        let mut rows = self.write();
        match layer {
            LayerSel::All => rows.clear(),
            LayerSel::Usage => rows.retain(|k, _| k.layer != Layer::Usage),
            LayerSel::Initial => rows.retain(|k, _| k.layer != Layer::Initial),
        }
        self.note_removed(&rows);
    }

    /// 取り込み元の `initial` 記録を消す（NFR-26）。
    pub fn remove_source(&self, source: u32) {
        let mut rows = self.write();
        rows.retain(|k, _| !(k.layer == Layer::Initial && k.source == source));
        self.note_removed(&rows);
    }

    /// 行を消したあとに、書き込みロックを持ったまま呼ぶ。空になったら、開いたファイルの行はもうない。
    fn note_removed(&self, rows: &Rows) {
        if rows.is_empty() {
            self.has_file_rows.store(false, Ordering::Relaxed);
        }
    }

    /// 行数とバイト数の上限を守って保存する（一時ファイル + rename）。上限を超えるものは書かない
    /// （書いたファイルは、必ず次の `open` で読める大きさになる）。
    pub fn save(&self) -> Result<SaveStats, UserDataError> {
        let limits = self.save_limits();
        let mut pruned = 0;
        for _ in 0..SAVE_ATTEMPTS {
            if self.len() > limits.rows {
                pruned += self.prune(limits);
            }
            // 書いている間にも行は増えるので、書いた量で確かめる（超えたら置き換えずに刈り直す）
            let written = write_atomic_with(&self.path, |f| self.write_in_chunks(f, limits))?;
            if let Some((rows, bytes)) = written {
                return Ok(SaveStats {
                    rows,
                    bytes,
                    pruned,
                });
            }
            pruned += self.prune(limits);
        }
        Err(UserDataError::Invalid(
            "学習が保存の上限に収まりません".to_string(),
        ))
    }

    fn save_limits(&self) -> SaveLimits {
        SaveLimits {
            rows: self.max_rows.load(Ordering::Relaxed),
            bytes: self.max_bytes.load(Ordering::Relaxed),
            floor_percent: self.prune_floor_percent.load(Ordering::Relaxed),
        }
    }

    /// 上限を超えた分を刈り、消した行数を返す。順位付けと確定を待たせないよう、読み出しは分割した
    /// 読み取りロック、並べ替えはロックの外、削除は小分けの書き込みロックで行う。
    fn prune(&self, limits: SaveLimits) -> usize {
        self.prune_events.fetch_add(1, Ordering::Relaxed);
        let victims = select_victims(self.rank_in_chunks(), limits, &self.header());
        self.remove_unchanged(&victims)
    }

    /// 全行の刈り込みの順と大きさを読み出す。
    fn rank_in_chunks(&self) -> Vec<Ranked> {
        let order = *self.prune_order.read().unwrap_or_else(|e| e.into_inner());
        let mut ranked = Vec::with_capacity(self.len());
        let mut line = String::new();
        self.for_each_in_chunks(|k, v| {
            line.clear();
            serialize_row(&mut line, k, v);
            ranked.push(Ranked {
                rank: order(&prune_row(k, v)),
                key: k.clone(),
                count: v.count,
                last_day: v.last_day,
                bytes: line.len(),
            });
        });
        ranked
    }

    /// `victims` のうち、読み出したあとに変わっていない行だけを消す（刈り込み中に確定された行は残す）。
    fn remove_unchanged(&self, victims: &[Ranked]) -> usize {
        let mut removed = 0;
        for chunk in victims.chunks(SAVE_CHUNK_ROWS) {
            let mut rows = self.write();
            for v in chunk {
                let unchanged = rows
                    .get(&v.key)
                    .is_some_and(|s| s.count == v.count && s.last_day == v.last_day);
                if unchanged {
                    rows.remove(&v.key);
                    removed += 1;
                }
            }
            drop(rows);
            std::thread::yield_now();
        }
        removed
    }

    /// 評価用: 保存時の行数の上限を替える（製品は `MAX_LEARNING_ROWS` 固定）。
    #[cfg(feature = "dev-knobs")]
    pub fn set_max_rows_for_eval(&self, max: usize) {
        self.max_rows.store(max, Ordering::Relaxed);
    }

    /// 評価用: 上限を超えたとき、上限の何 % まで刈るか（1〜100。製品は `PRUNE_FLOOR_PERCENT` 固定）。
    #[cfg(feature = "dev-knobs")]
    pub fn set_prune_floor_percent_for_eval(&self, percent: usize) {
        self.prune_floor_percent
            .store(percent.clamp(1, PERCENT_FULL), Ordering::Relaxed);
    }

    /// 評価用: 保存時の大きさの上限（バイト）を替える（製品は `MAX_LEARNING_BYTES` 固定）。
    #[cfg(feature = "dev-knobs")]
    pub fn set_max_bytes_for_eval(&self, max: usize) {
        self.max_bytes.store(max, Ordering::Relaxed);
    }

    /// 評価用の案 D: 1 位のままの確定では `Bag` の行を作らない（製品は常にオフ）。
    #[cfg(feature = "dev-knobs")]
    pub fn set_skip_bag_on_top_for_eval(&self, skip: bool) {
        self.skip_bag_on_top.store(skip, Ordering::Relaxed);
    }

    /// 評価用: 全行の、ファイルでの大きさ（改行を含むバイト数）。分布を見るために使う。
    #[cfg(feature = "dev-knobs")]
    pub fn row_bytes_for_eval(&self) -> Vec<usize> {
        let mut out = Vec::with_capacity(self.len());
        let mut line = String::new();
        self.for_each_in_chunks(|k, v| {
            line.clear();
            serialize_row(&mut line, k, v);
            out.push(line.len());
        });
        out
    }

    /// 評価用: 人工の 1 確定を `usage` 層に記録する（`record` と同じ行の作り方。分析・辞書は使わない）。
    /// 特徴量は呼び出し側が作る（種類と、ハッシュの代わりの数）。案 D のときは `Bag` を止める。
    #[cfg(feature = "dev-knobs")]
    pub fn record_synthetic_for_eval(&self, c: &SyntheticCommit, today: u32) {
        let policy = self.record_policy();
        let (weight, refresh) = if c.explicit {
            (policy.explicit_weight, false)
        } else {
            (policy.top_weight, policy.top_refresh)
        };
        if weight == 0 && !refresh {
            return;
        }
        let mut rows = self.write();
        let feats = || {
            c.features
                .iter()
                .filter(|(kind, _)| self.keeps_feature(*kind, c.explicit))
        };
        for (_, hash) in feats() {
            bump(
                &mut rows,
                Key {
                    reading: c.reading.clone(),
                    unit: Unit::Phrase,
                    feature: *hash,
                    layer: Layer::Usage,
                    source: USAGE_SOURCE,
                    surface: c.surface.clone(),
                },
                &c.segments,
                today,
                weight,
                refresh,
            );
        }
        for seg in &c.words {
            let text = segment_text(seg);
            for (_, hash) in feats() {
                bump(
                    &mut rows,
                    Key {
                        reading: seg.reading.clone(),
                        unit: Unit::Word,
                        feature: *hash,
                        layer: Layer::Usage,
                        source: USAGE_SOURCE,
                        surface: seg.surface.clone(),
                    },
                    &text,
                    today,
                    weight,
                    refresh,
                );
            }
        }
    }

    /// 評価用: 上限を超えて刈り込みが走った回数。
    #[cfg(feature = "dev-knobs")]
    pub fn prune_events_for_eval(&self) -> usize {
        self.prune_events.load(Ordering::Relaxed)
    }

    /// 評価用: 刈り込みの順を替える（製品は `default_prune_order` 固定）。
    #[cfg(feature = "dev-knobs")]
    pub fn set_prune_order_for_eval(&self, order: PruneOrderFn) {
        *self.prune_order.write().unwrap_or_else(|e| e.into_inner()) = order;
    }

    /// 全行を、キーの順に `f` へ渡す（読み取りロックは [`Self::visit_chunk`] ごとに放す）。
    fn for_each_in_chunks(&self, mut f: impl FnMut(&Key, &Stat)) {
        let mut after = None;
        while self.visit_chunk(&mut after, &mut f) {
            // 放した直後に取り直すと、待っているスレッドが入れないことがある
            std::thread::yield_now();
        }
    }

    /// `after` の次から `SAVE_CHUNK_ROWS` 行までを、キーの順に `f` へ渡し、`after` を進める。行がなければ false。
    /// 読み取りロックはこの中だけで持つ。20 万行を 1 回のロックで読むと、書き込み待ちが入って lookup まで
    /// 約 0.1 秒止まる。行どうしは独立なので、途中の更新を拾う・拾わないは問題にならない（次の save で揃う）。
    fn visit_chunk(&self, after: &mut Option<Key>, mut f: impl FnMut(&Key, &Stat)) -> bool {
        let rows = self.read();
        let range = match after.take() {
            Some(k) => rows.range((Bound::Excluded(k), Bound::Unbounded)),
            None => rows.range::<Key, _>(..),
        };
        let mut last = None;
        for (k, v) in range.take(SAVE_CHUNK_ROWS) {
            f(k, v);
            last = Some(k);
        }
        *after = last.cloned();
        after.is_some()
    }

    /// ファイルの中身（ヘッダ付き）を `out` に書き、行数とバイト数を返す。上限を超えたら、そこでやめて None。
    /// ファイルへの書き込みは、読み取りロックを放してから行う（ディスクの遅さで順位付けと確定を待たせない）。
    fn write_in_chunks(
        &self,
        out: &mut impl std::io::Write,
        limits: SaveLimits,
    ) -> std::io::Result<Option<(usize, usize)>> {
        let mut buf = serialize_header(&self.header());
        let (mut rows, mut bytes) = (0, 0);
        let mut after = None;
        loop {
            let more = self.visit_chunk(&mut after, |k, v| {
                serialize_row(&mut buf, k, v);
                rows += 1;
            });
            bytes += buf.len();
            if !limits.allows(rows, bytes) {
                return Ok(None);
            }
            out.write_all(buf.as_bytes())?;
            buf.clear();
            if !more {
                return Ok(Some((rows, bytes)));
            }
        }
    }

    pub fn salt(&self) -> u64 {
        self.salt
    }

    /// 保存するヘッダ。品詞体系の印は今の辞書のもの。ただし、印が無いか違うファイルの行が残っている間は
    /// `mixed`（間違った印を残さない）。文法がなければ、開いたファイルの印をそのまま残す
    fn header(&self) -> Header {
        Header {
            salt: self.salt,
            pos_scheme: match self.grammar() {
                Some(g) => {
                    let current = g.pos_scheme().name();
                    let mixed = self.has_file_rows.load(Ordering::Relaxed)
                        && self.file_pos_scheme.as_deref() != Some(current);
                    Some(if mixed { POS_SCHEME_MIXED } else { current }.to_string())
                }
                None => self.file_pos_scheme.clone(),
            },
        }
    }

    /// ファイルの中身（ヘッダ付き）。
    pub fn to_text(&self) -> String {
        serialize(&self.header(), &self.read())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 同じ読みで直前に選んだ表記（ADR 0045）
    pub fn recent(&self) -> &RecentChoices {
        &self.recent
    }

    /// 読みが一致する行（加点の計算用）。
    pub fn lookup(&self, reading: &str) -> Vec<LearningRecord> {
        let rows = self.read();
        let lower = Key {
            reading: reading.to_string(),
            unit: Unit::Phrase,
            feature: 0,
            layer: Layer::Usage,
            source: 0,
            surface: String::new(),
        };
        rows.range(lower..)
            .take_while(|(k, _)| k.reading == reading)
            .map(|(k, v)| record_of(k, v))
            .collect()
    }

    /// 全行（`learn show` 用。読みの順）。
    pub fn records(&self) -> Vec<LearningRecord> {
        self.read().iter().map(|(k, v)| record_of(k, v)).collect()
    }

    pub fn len(&self) -> usize {
        self.read().len()
    }

    pub fn is_empty(&self) -> bool {
        self.read().is_empty()
    }

    /// (usage の行数, initial の行数)
    pub fn layer_counts(&self) -> (usize, usize) {
        let rows = self.read();
        let usage = rows.keys().filter(|k| k.layer == Layer::Usage).count();
        (usage, rows.len() - usage)
    }

    fn read(&self) -> RwLockReadGuard<'_, Rows> {
        self.rows
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write(&self) -> RwLockWriteGuard<'_, Rows> {
        self.rows
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn pos_name(&self, pos_id: u16) -> String {
        self.grammar()
            .and_then(|g| g.pos_name(pos_id))
            .unwrap_or(UNKNOWN_POS_NAME)
            .to_string()
    }

    fn segments_text(&self, segs: &[Segment]) -> String {
        segs.iter()
            .map(|s| {
                segment_text(&SegmentKey {
                    surface: s.surface.clone(),
                    reading: s.reading.clone(),
                    pos_name: self.pos_name(s.pos_id),
                })
            })
            .collect::<Vec<_>>()
            .join(SEGMENT_JOINER)
    }

    /// 文法があれば内容語だけ。なければ（品詞が分からないので）未知語でないセグメントを全部。
    fn is_recordable_word(&self, seg: &Segment) -> bool {
        match self.grammar().and_then(|g| g.known_pos_attr(seg.pos_id)) {
            Some(attr) => attr.is_content(),
            None => seg.word.is_some(),
        }
    }
}

pub const LEARNING_SECTION_NAME: &str = "learning";

/// Rewriter の候補の保存用キー。
pub fn rewriter_key(name: &str, format: u16) -> String {
    format!("{REWRITER_KEY_PREFIX}{name}:{format}")
}

/// 保存された表記が Rewriter の候補のキー（`rewriter_key`）か
pub(crate) fn is_rewriter_key(surface: &str) -> bool {
    surface.starts_with(REWRITER_KEY_PREFIX)
}

fn segment_text(s: &SegmentKey) -> String {
    [s.surface.as_str(), s.reading.as_str(), s.pos_name.as_str()].join(SEGMENT_FIELD_SEPARATOR)
}

/// `weight` 回分の確定を数える。`weight` が 0 のときは回数を増やさず、`refresh` なら既にある行の
/// `last_day` だけを更新する（忘却の起点を新しくする。行は作らない）
/// 戻り値は、保存される内容（行・回数・`last_day`）が実際に変わったか。
fn bump(rows: &mut Rows, key: Key, segments: &str, today: u32, weight: u32, refresh: bool) -> bool {
    if weight == 0 {
        if refresh && let Some(stat) = rows.get_mut(&key) {
            let before = stat.last_day;
            stat.last_day = before.max(today);
            return stat.last_day != before;
        }
        return false;
    }
    let mut created = false;
    let stat = rows.entry(key).or_insert_with(|| {
        created = true;
        Stat {
            segments: segments.to_string(),
            count: 0,
            last_day: today,
        }
    });
    let before = (stat.count, stat.last_day);
    stat.count = stat.count.saturating_add(weight);
    stat.last_day = stat.last_day.max(today);
    created || before != (stat.count, stat.last_day)
}

fn prune_row(k: &Key, v: &Stat) -> PruneRow {
    PruneRow {
        layer: k.layer,
        unit: k.unit,
        unconditional: k.feature == 0,
        count: v.count,
        last_day: v.last_day,
        key_hash: key_hash(k),
    }
}

/// 上限に収めるために消す行を、`rank` の小さい順（同じ値ならキーの順）に選ぶ。上限以内なら空。
/// 1 行だけで刈る先の大きさを超える行は残しようがないので、ほかの行を巻き込まないよう先に選ぶ。
fn select_victims(mut ranked: Vec<Ranked>, limits: SaveLimits, header: &Header) -> Vec<Ranked> {
    let header = serialize_header(header).len();
    let mut rows = ranked.len();
    let mut bytes = header + ranked.iter().map(|r| r.bytes).sum::<usize>();
    if limits.allows(rows, bytes) {
        return Vec::new();
    }
    let row_target = limits.target(rows, limits.rows);
    let byte_target = limits.target(bytes, limits.bytes);
    let fits_alone = |r: &Ranked| header + r.bytes <= byte_target;
    ranked.sort_unstable_by(|a, b| {
        (fits_alone(a), a.rank, &a.key).cmp(&(fits_alone(b), b.rank, &b.key))
    });
    let mut cut = 0;
    while cut < ranked.len() && (rows > row_target || bytes > byte_target) {
        rows -= 1;
        bytes -= ranked[cut].bytes;
        cut += 1;
    }
    ranked.truncate(cut);
    ranked
}

fn key_hash(k: &Key) -> u64 {
    let mut h = ikari_dict_format::Fnv1a64::new();
    h.update(k.reading.as_bytes());
    h.update(&[0]);
    h.update(k.surface.as_bytes());
    h.update(&k.feature.to_le_bytes());
    h.finish()
}

fn record_of(k: &Key, v: &Stat) -> LearningRecord {
    LearningRecord {
        layer: k.layer,
        source: (k.layer == Layer::Initial).then_some(k.source),
        unit: k.unit,
        reading: k.reading.clone(),
        surface: k.surface.clone(),
        segments: v.segments.clone(),
        feature: k.feature,
        count: v.count,
        last_day: v.last_day,
    }
}

/// ヘッダ行の中身（`schema` を除く）
struct Header {
    salt: u64,
    /// 品詞体系の印。知らない名前もそのまま持つ
    pos_scheme: Option<String>,
}

impl Header {
    fn new(salt: u64) -> Self {
        Self {
            salt,
            pos_scheme: None,
        }
    }
}

fn serialize_header(header: &Header) -> String {
    let salt = header.salt;
    let pos = header
        .pos_scheme
        .as_ref()
        .map_or_else(String::new, |name| format!("\t{POS_SCHEME_KEY}={name}"));
    format!("{HEADER_NAME}\tschema={LEARNING_SCHEMA}\tsalt={salt:016x}{pos}\n{COLUMNS}\n")
}

fn serialize_row(out: &mut String, k: &Key, v: &Stat) {
    use std::fmt::Write;
    let source: &dyn std::fmt::Display = match k.layer {
        Layer::Usage => &NO_SOURCE,
        Layer::Initial => &k.source,
    };
    let _ = writeln!(
        out,
        "{}\t{}\t{}\t{}\t{}\t{}\t{:016x}\t{}\t{}",
        k.layer.as_str(),
        source,
        k.unit.as_str(),
        k.reading,
        k.surface,
        v.segments,
        k.feature,
        v.count,
        v.last_day
    );
}

fn serialize(header: &Header, rows: &Rows) -> String {
    let mut out = serialize_header(header);
    for (k, v) in rows {
        serialize_row(&mut out, k, v);
    }
    out
}

/// 次の起動でも同じ理由で使えないファイルか（退避してよいエラー）。`read_optional` が `InvalidData` を返すのは
/// UTF-8 が不正なとき、`FileTooLarge` は読む量の上限を超えるとき、`InvalidInput` は通常のファイルでないとき
fn is_unusable_file(err: &UserDataError, path: &Path) -> bool {
    use std::io::ErrorKind;
    match err {
        UserDataError::Parse { .. } | UserDataError::Invalid(_) => true,
        UserDataError::Io(e) => match e.kind() {
            ErrorKind::InvalidData | ErrorKind::FileTooLarge => true,
            ErrorKind::InvalidInput => !std::fs::metadata(path).is_ok_and(|m| m.is_file()),
            _ => false,
        },
        UserDataError::Schema { .. } => false,
    }
}

/// 退避先の拡張子（`learning.tsv` → `learning.tsv.bad`）
const QUARANTINE_SUFFIX: &str = "bad";

/// `path` を同じフォルダの `.bad`（あれば、いちばん大きい番号の次の `.bad.<n>`。上書きしない）へ移し、
/// 古い退避ファイルを消して `KEPT_QUARANTINED` 個にする。移した先を返す。
fn quarantine(path: &Path) -> std::io::Result<PathBuf> {
    let next = list_quarantined(path)
        .unwrap_or_default()
        .last()
        .map_or(0, |(n, _)| n.wrapping_add(1));
    let mut n = next;
    let mut moved = quarantine_path(path, n);
    while std::fs::symlink_metadata(&moved).is_ok() {
        n = n.wrapping_add(1);
        moved = quarantine_path(path, n);
    }
    std::fs::rename(path, &moved)?;

    let others: Vec<PathBuf> = list_quarantined(path)
        .unwrap_or_default()
        .into_iter()
        .map(|(_, file)| file)
        .filter(|file| *file != moved)
        .collect();
    let excess = others.len().saturating_sub(KEPT_QUARANTINED - 1);
    for old in &others[..excess] {
        // 消せなくても、起動は続ける（次の退避でもう一度試す）
        let _ = std::fs::remove_file(old);
    }
    Ok(moved)
}

/// `n` 番目の退避先（0 は番号なしの `.bad`）。
fn quarantine_path(path: &Path, n: u64) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".");
    name.push(QUARANTINE_SUFFIX);
    if n > 0 {
        name.push(format!(".{n}"));
    }
    PathBuf::from(name)
}

/// `path` の退避ファイルを番号の昇順（古い順）に並べる。フォルダがなければ空。
fn list_quarantined(path: &Path) -> std::io::Result<Vec<(u64, PathBuf)>> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let entries = match std::fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let first = quarantine_path(path, 0);
    let first_name = first.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let mut found = Vec::new();
    for entry in entries {
        let name = entry?.file_name();
        let Some(rest) = name.to_str().and_then(|n| n.strip_prefix(first_name)) else {
            continue;
        };
        let number = match rest.strip_prefix('.') {
            Some(digits) => digits.parse().ok().filter(|n: &u64| *n > 0),
            None => rest.is_empty().then_some(0),
        };
        // `.bad.007` のような、ここで作らない名前は数えない
        if let Some(n) = number
            && quarantine_path(path, n).file_name() == Some(&*name)
        {
            found.push((n, quarantine_path(path, n)));
        }
    }
    found.sort();
    Ok(found)
}

/// ヘッダの知らないキーは無視する（あとの版が足した印を、前の版でも読めるように）。
fn parse(text: &str, file: &Path) -> Result<(Header, Rows), UserDataError> {
    let mut lines = text.lines();
    let header = lines
        .next()
        .ok_or_else(|| parse_error(file, 1, "空のファイルです"))?;
    let kv = parse_header(header, HEADER_NAME)
        .ok_or_else(|| parse_error(file, 1, format!("ヘッダが `{HEADER_NAME}` ではありません")))?;
    check_schema(file, &kv, LEARNING_SCHEMA)?;
    let salt_text = kv
        .iter()
        .find(|(k, _)| *k == "salt")
        .map(|(_, v)| *v)
        .ok_or_else(|| parse_error(file, 1, "ヘッダに salt=<16桁の16進> がありません"))?;
    let salt = parse_hex64(salt_text).ok_or_else(|| parse_error(file, 1, "salt が不正です"))?;
    let pos_scheme = kv
        .iter()
        .find(|(k, v)| *k == POS_SCHEME_KEY && !v.is_empty())
        .map(|(_, v)| (*v).to_string());
    if lines.next() != Some(COLUMNS) {
        return Err(parse_error(file, 2, "列の見出し行が不正です"));
    }
    let mut rows = Rows::new();
    for (i, line) in lines.enumerate() {
        let n = i + 3;
        if line.is_empty() {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() != COLUMN_COUNT {
            return Err(parse_error(
                file,
                n,
                format!("列数が {COLUMN_COUNT} ではありません ({})", f.len()),
            ));
        }
        let layer = match f[0] {
            "usage" => Layer::Usage,
            "initial" => Layer::Initial,
            other => return Err(parse_error(file, n, format!("未知の層: {other}"))),
        };
        let source = match (layer, f[1]) {
            (Layer::Usage, NO_SOURCE) => USAGE_SOURCE,
            (Layer::Initial, s) if s != NO_SOURCE => s
                .parse::<u32>()
                .map_err(|_| parse_error(file, n, "source が数値ではありません"))?,
            _ => return Err(parse_error(file, n, "層と source の組が不正です")),
        };
        let unit = match f[2] {
            "phrase" => Unit::Phrase,
            "word" => Unit::Word,
            other => return Err(parse_error(file, n, format!("未知の単位: {other}"))),
        };
        if f[3].is_empty() || f[4].is_empty() {
            return Err(parse_error(file, n, "読みか表記が空です"));
        }
        let feature = parse_hex64(f[6])
            .ok_or_else(|| parse_error(file, n, "feature が16進の数ではありません"))?;
        let count = f[7]
            .parse::<u32>()
            .ok()
            .filter(|c| *c >= 1)
            .ok_or_else(|| parse_error(file, n, "count は 1 以上の整数です"))?;
        let last_day = f[8]
            .parse::<u32>()
            .map_err(|_| parse_error(file, n, "last_day が整数ではありません"))?;
        let key = Key {
            reading: f[3].to_string(),
            unit,
            feature,
            layer,
            source,
            surface: f[4].to_string(),
        };
        let stat = Stat {
            segments: f[5].to_string(),
            count,
            last_day,
        };
        if rows.insert(key, stat).is_some() {
            return Err(parse_error(file, n, "同じキーの行が重複しています"));
        }
    }
    Ok((Header { salt, pos_scheme }, rows))
}

fn parse_hex64(s: &str) -> Option<u64> {
    if s.is_empty() || s.len() > SALT_HEX_DIGITS || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(s, 16).ok()
}

/// ソルトは秘密である必要はない（ファイルに保存する値）。時刻、PID、アドレスから作る。
fn new_salt() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let local = 0u8;
    let addr = std::ptr::from_ref(&local) as usize;
    let mut h = fnv1a64(&nanos.to_le_bytes());
    h = fnv1a64_continue(h, &std::process::id().to_le_bytes());
    fnv1a64_continue(h, &addr.to_le_bytes())
}

#[cfg(test)]
mod tests {
    use super::super::features::extract;
    use super::super::features::test_support::{
        FakeVectors, X_AXIS, Y_AXIS, analysis, token, x_topic,
    };
    use super::*;
    use crate::analysis::AnalyzedContext;
    use crate::candidate::Candidate;

    pub(crate) fn seg(surface: &str, reading: &str, word: bool) -> Segment {
        Segment {
            reading: reading.to_string(),
            surface: surface.to_string(),
            word: word.then_some(crate::dict::WordId { dict: 0, index: 0 }),
            left_id: 1,
            right_id: 1,
            pos_id: 0,
        }
    }

    /// 1 語の phrase の行か（ADR 0098 §3.1）は、使っている辞書の品詞体系で決まる（#967）
    #[test]
    fn single_word_phrase_is_read_in_the_scheme_of_the_dictionary() {
        let record = |pos: &str| LearningRecord {
            layer: Layer::Usage,
            source: None,
            unit: Unit::Phrase,
            reading: "きこう".to_string(),
            surface: "帰校".to_string(),
            segments: format!("帰校{SEGMENT_FIELD_SEPARATOR}きこう{SEGMENT_FIELD_SEPARATOR}{pos}"),
            feature: 0,
            count: 1,
            last_day: 0,
        };
        // 接頭詞は IPAdic だけの品詞名で、右の名詞まで見て内容語になる。代名詞は、IPAdic では名詞の細分類
        for (pos, ipadic, unidic) in [
            ("名詞,サ変接続,*,*,*,*,*", true, true),
            ("接頭詞,名詞接続,*,*,*,*,*>名詞,一般,*,*,*,*,*", true, false),
            ("名詞,代名詞,一般,*,*,*,私", false, true),
        ] {
            let r = record(pos);
            assert_eq!(
                r.is_single_word_phrase_in(PosScheme::IpaDic),
                ipadic,
                "{pos}"
            );
            assert_eq!(
                r.is_single_word_phrase_in(PosScheme::UniDic),
                unidic,
                "{pos}"
            );
        }
    }

    pub(crate) fn commit(reading: &str, segs: Vec<Segment>, ctx: AnalyzedContext) -> CommitEvent {
        let surface: String = segs.iter().map(|s| s.surface.as_str()).collect();
        CommitEvent {
            reading: reading.to_string(),
            candidate: Candidate {
                marks: Default::default(),
                surface,
                segments: segs,
                base_cost: 0,
                score: 0,
                origin: CandidateOrigin::Dictionary,
            },
            analysis: Arc::new(ctx),
            explicit: true,
            phrase_only: false,
        }
    }

    fn open_tmp() -> (tempfile::TempDir, LearningStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = LearningStore::open(&dir.path().join("learning.tsv")).unwrap();
        (dir, store)
    }

    fn tech() -> AnalyzedContext {
        analysis(vec![
            token("仕様", true, 1, None),
            token("を", false, 2, None),
        ])
    }

    /// `vectors` で引いたときに当たる、保存済みの特徴量の種類（Bag は 1 つにまとめる）
    fn matching_kinds(store: &LearningStore, vectors: &FakeVectors) -> Vec<FeatureKind> {
        let saved: Vec<u64> = store.lookup("ひんし").iter().map(|r| r.feature).collect();
        let mut kinds: Vec<FeatureKind> = extract(&x_topic(), Some(vectors), store.salt())
            .features
            .iter()
            .filter(|f| saved.contains(&f.hash))
            .map(|f| f.kind)
            .collect();
        kinds.dedup();
        kinds
    }

    const ALL_BUT_TOPIC: [FeatureKind; 4] = [
        FeatureKind::Unconditional,
        FeatureKind::Prev,
        FeatureKind::PrevContent,
        FeatureKind::Bag,
    ];

    /// 辞書を作り直したあとの学習ファイル（#721）。Topic は中心が同じときだけ当たり、ほかはいつも当たる
    #[test]
    fn saved_topic_rows_follow_the_centroid_not_the_number() {
        let (_dir, store) = open_tmp();
        let ev = commit("ひんし", vec![seg("品詞", "ひんし", true)], x_topic());
        store.record(&ev, Some(&FakeVectors::default()), 100);
        store.save().unwrap();
        let store = LearningStore::open(store.path()).unwrap();

        let renumbered = FakeVectors {
            centroids: [Y_AXIS, X_AXIS],
        };
        let mut all = ALL_BUT_TOPIC.to_vec();
        all.push(FeatureKind::Topic);
        assert_eq!(matching_kinds(&store, &renumbered), all);

        let moved = FakeVectors {
            centroids: [[126, 13], Y_AXIS],
        };
        assert_eq!(matching_kinds(&store, &moved), ALL_BUT_TOPIC);
    }

    /// 番号をハッシュしていた頃の Topic の行は、当たらないが消さない（ADR 0098 §4.3）
    #[test]
    fn topic_rows_hashed_from_the_number_are_kept_but_never_match() {
        let (_dir, store) = open_tmp();
        let old = |cluster: u16| {
            let h = fnv1a64(&store.salt().to_le_bytes());
            fnv1a64_continue(h, format!("t:{cluster}").as_bytes())
        };
        let ev = commit("ひんし", vec![seg("品詞", "ひんし", true)], x_topic());
        store.record(&ev, None, 100);
        let text = store.to_text();
        let zero = store.lookup("ひんし").len();
        let row = text
            .lines()
            .find(|l| l.contains("品詞") && l.contains("0000000000000000"))
            .unwrap();
        let mut old_text = text.clone();
        for cluster in [0, 1] {
            let hash = format!("{:016x}", old(cluster));
            old_text.push_str(&row.replace("0000000000000000", &hash));
            old_text.push('\n');
        }
        std::fs::write(store.path(), old_text).unwrap();

        let store = LearningStore::open(store.path()).unwrap();
        assert_eq!(store.lookup("ひんし").len(), zero + 2);
        assert_eq!(
            matching_kinds(&store, &FakeVectors::default()),
            ALL_BUT_TOPIC
        );
        store.save().unwrap();
        let reopened = LearningStore::open(store.path()).unwrap();
        assert_eq!(reopened.lookup("ひんし").len(), zero + 2);
    }

    #[test]
    fn missing_file_opens_empty_and_save_creates_it() {
        let (dir, store) = open_tmp();
        assert!(store.is_empty());
        store.save().unwrap();
        let text = std::fs::read_to_string(dir.path().join("learning.tsv")).unwrap();
        assert!(text.starts_with("#ikari-learning\tschema=1\tsalt="));
        let again = LearningStore::open(&dir.path().join("learning.tsv")).unwrap();
        assert_eq!(again.salt(), store.salt());
    }

    #[test]
    fn roundtrip_preserves_every_row() {
        let (dir, store) = open_tmp();
        let ev = commit(
            "はじめてしった",
            vec![
                seg("初めて", "はじめて", true),
                seg("知った", "しった", true),
            ],
            tech(),
        );
        store.record(&ev, None, 100);
        store.record(&ev, None, 101);
        let feats = extract(&tech(), None, store.salt());
        store.add_initial(
            3,
            "ひんし",
            &[SegmentKey {
                surface: "品詞".into(),
                reading: "ひんし".into(),
                pos_name: "名詞,普通名詞,一般,*,*,*".into(),
            }],
            &feats,
            100,
        );
        store.save().unwrap();
        let reopened = LearningStore::open(store.path()).unwrap();
        assert_eq!(reopened.records(), store.records());
        assert_eq!(reopened.salt(), store.salt());
        assert!(!store.is_empty());
        drop(dir);
    }

    #[test]
    fn record_counts_and_updates_last_day() {
        let (_d, store) = open_tmp();
        let ev = commit("ひんし", vec![seg("品詞", "ひんし", true)], tech());
        store.record(&ev, None, 10);
        store.record(&ev, None, 12);
        let hits = store.lookup("ひんし");
        assert!(!hits.is_empty());
        let w = store.record_policy().explicit_weight;
        assert!(hits.iter().all(|h| h.count == 2 * w && h.last_day == 12));
        assert!(hits.iter().all(|h| h.unit == Unit::Phrase));
        assert!(hits.iter().all(|h| h.layer == Layer::Usage));
    }

    #[test]
    fn default_policy_learns_nothing_from_a_top_choice() {
        // #931（2026-12-29 ユーザー決定）: 1 位のままの確定は、記録も直前の選択も作らない
        let (_d, store) = open_tmp();
        let mut ev = commit("ひんし", vec![seg("品詞", "ひんし", true)], tech());
        ev.explicit = false;
        store.record(&ev, None, 10);
        assert!(store.is_empty());
        assert!(store.recent().latest("ひんし").is_none());
        // 1 位以外を選べば学習する
        ev.explicit = true;
        store.record(&ev, None, 10);
        assert!(!store.is_empty());
        assert!(store.recent().latest("ひんし").is_some());
    }

    #[test]
    fn record_reports_whether_the_saved_content_changed() {
        let (_d, store) = open_tmp();
        // 製品の既定: 1 位の確定は数えず、すでにある行の last_day だけ更新する
        store.set_record_policy(RecordPolicy::default());
        let mut ev = commit("ひんし", vec![seg("品詞", "ひんし", true)], tech());
        // 行がないうちの 1 位の確定は何も変えない
        ev.explicit = false;
        assert!(!store.record(&ev, None, 10));
        assert!(store.is_empty());
        // 1 位以外の確定は行を作る
        ev.explicit = true;
        assert!(store.record(&ev, None, 10));
        // 同じ日の 1 位の確定は何も変えない（何度でも）
        ev.explicit = false;
        assert!(!store.record(&ev, None, 10));
        assert!(!store.record(&ev, None, 10));
        // 古い日の記録で last_day は戻らない（変わらない）
        assert!(!store.record(&ev, None, 5));
        // 日をまたぐと、その日の最初の更新は変化（last_day が上がる）。2 回目は変わらない
        assert!(store.record(&ev, None, 11));
        assert!(!store.record(&ev, None, 11));
        assert!(store.lookup("ひんし").iter().all(|h| h.last_day == 11));
        // 更新をやめる設定なら、日をまたいでも変わらない
        store.set_record_policy(RecordPolicy {
            top_refresh: false,
            ..RecordPolicy::default()
        });
        assert!(!store.record(&ev, None, 99));
        // 1 位の確定に重みを付ければ、毎回回数が増える
        store.set_record_policy(RecordPolicy {
            top_weight: 1,
            ..RecordPolicy::default()
        });
        assert!(store.record(&ev, None, 99));
        assert!(store.record(&ev, None, 99));
    }

    #[test]
    fn bump_reports_changes_exactly() {
        let key = || test_key(7);
        let mut rows = Rows::default();
        // 行を作る / 回数が増える
        assert!(bump(&mut rows, key(), "", 3, 1, false));
        assert!(bump(&mut rows, key(), "", 3, 1, false));
        // 重み 0: refresh が無効、または古い日は変わらない
        assert!(!bump(&mut rows, key(), "", 9, 0, false));
        assert!(!bump(&mut rows, key(), "", 2, 0, true));
        assert!(!bump(&mut rows, key(), "", 3, 0, true));
        assert!(bump(&mut rows, key(), "", 4, 0, true));
        // 行がなければ作らない
        assert!(!bump(&mut rows, test_key(8), "", 4, 0, true));
        // 回数も日も上限・過去で変わらないとき
        rows.get_mut(&key()).unwrap().count = u32::MAX;
        assert!(!bump(&mut rows, key(), "", 4, 1, false));
    }

    #[test]
    fn top_choice_adds_no_count_but_refreshes_last_day() {
        // ADR 0057: 1 位のままの確定は回数を増やさない。すでにある記録の last_day だけを更新する
        let (_d, store) = open_tmp();
        // 1 位の確定を 0 回扱いにする設定（既定は弱い重み 1。ADR 0057）
        store.set_record_policy(RecordPolicy {
            top_weight: 0,
            ..store.record_policy()
        });
        let mut ev = commit("ひんし", vec![seg("品詞", "ひんし", true)], tech());
        // 記録がないうちの 1 位の確定は何も作らない
        ev.explicit = false;
        store.record(&ev, None, 10);
        assert!(store.is_empty());
        // 1 位以外を選んだ確定は、重みの分だけ数える
        ev.explicit = true;
        store.record(&ev, None, 10);
        let w = store.record_policy().explicit_weight;
        assert!(
            store
                .lookup("ひんし")
                .iter()
                .all(|h| h.count == w && h.last_day == 10)
        );
        // 1 位の確定: 回数はそのまま、last_day だけ新しくなる
        ev.explicit = false;
        store.record(&ev, None, 50);
        assert!(
            store
                .lookup("ひんし")
                .iter()
                .all(|h| h.count == w && h.last_day == 50)
        );
        // 更新をやめる設定なら last_day も動かない
        store.set_record_policy(RecordPolicy {
            top_refresh: false,
            ..store.record_policy()
        });
        store.record(&ev, None, 90);
        assert!(store.lookup("ひんし").iter().all(|h| h.last_day == 50));
        // 1 位の確定に重みを付ければ数える
        store.set_record_policy(RecordPolicy {
            top_weight: 1,
            ..store.record_policy()
        });
        store.record(&ev, None, 90);
        assert!(
            store
                .lookup("ひんし")
                .iter()
                .all(|h| h.count == w + 1 && h.last_day == 90)
        );
    }

    #[test]
    fn phrase_only_event_makes_no_word_rows() {
        let (_d, store) = open_tmp();
        let mut ev = commit(
            "はじめてしった",
            vec![
                seg("初めて", "はじめて", true),
                seg("知った", "しった", true),
            ],
            tech(),
        );
        ev.phrase_only = true;
        store.record(&ev, None, 1);
        assert!(!store.lookup("はじめてしった").is_empty());
        assert!(store.lookup("はじめて").is_empty());
        assert!(store.lookup("しった").is_empty());
    }

    #[test]
    fn one_row_per_feature_and_words_for_multi_segment_commits() {
        let (_d, store) = open_tmp();
        let ctx = tech();
        let n_features = extract(&ctx, None, store.salt()).features.len();
        let ev = commit(
            "はじめてしった",
            vec![
                seg("初めて", "はじめて", true),
                seg("知った", "しった", true),
            ],
            ctx,
        );
        store.record(&ev, None, 1);
        assert_eq!(
            store
                .lookup("はじめてしった")
                .iter()
                .filter(|r| r.unit == Unit::Phrase)
                .count(),
            n_features
        );
        let words = store.lookup("はじめて");
        assert_eq!(words.len(), n_features);
        assert!(words.iter().all(|r| r.unit == Unit::Word));
        // 1 セグメントの確定は phrase だけ（二重に数えない）
        let single = commit("ひんし", vec![seg("品詞", "ひんし", true)], tech());
        store.record(&single, None, 1);
        assert!(
            store
                .lookup("ひんし")
                .iter()
                .all(|r| r.unit == Unit::Phrase)
        );
    }

    #[test]
    fn long_readings_are_not_recorded_as_phrases() {
        let (_d, store) = open_tmp();
        let long = "あ".repeat(MAX_READING_CHARS + 1);
        let ev = commit(&long, vec![seg("亜", &long, true)], tech());
        store.record(&ev, None, 1);
        assert!(store.is_empty());
        assert!(store.recent().latest(&long).is_none());
    }

    #[test]
    fn record_notes_recent_choice_and_reset_clears_it() {
        let (_d, store) = open_tmp();
        store.record(
            &commit("ひんし", vec![seg("品詞", "ひんし", true)], tech()),
            None,
            1,
        );
        assert_eq!(
            store.recent().latest("ひんし").map(|(s, _)| s),
            Some("品詞".into())
        );
        store.reset(LayerSel::Initial);
        assert!(store.recent().latest("ひんし").is_some());
        store.reset(LayerSel::Usage);
        assert!(store.recent().latest("ひんし").is_none());
    }

    #[test]
    fn rewriter_candidates_are_stored_by_format_not_text() {
        let (_d, store) = open_tmp();
        let mut ev = commit("きょう", vec![seg("2026/10/11", "きょう", false)], tech());
        ev.candidate.origin = CandidateOrigin::Rewriter {
            name: "date",
            format: 1,
        };
        store.record(&ev, None, 1);
        let text = store.to_text();
        assert!(text.contains("@rw:date:1"));
        assert!(!text.contains("2026/10/11"));
    }

    #[test]
    fn reset_by_layer_and_remove_source() {
        let (_d, store) = open_tmp();
        let feats = extract(&tech(), None, store.salt());
        let one = |s: &str| {
            vec![SegmentKey {
                surface: s.into(),
                reading: "ひんし".into(),
                pos_name: "名詞".into(),
            }]
        };
        store.add_initial(1, "ひんし", &one("品詞"), &feats, 1);
        store.add_initial(2, "ひんし", &one("瀕死"), &feats, 1);
        store.record(
            &commit("ひんし", vec![seg("品詞", "ひんし", true)], tech()),
            None,
            1,
        );
        let (usage, initial) = store.layer_counts();
        assert!(usage > 0 && initial == usage * 2);

        store.remove_source(1);
        let (u2, i2) = store.layer_counts();
        assert_eq!((u2, i2), (usage, usage));
        assert!(
            store
                .records()
                .iter()
                .all(|r| r.source != Some(1) && (r.layer == Layer::Usage || r.surface == "瀕死"))
        );

        store.reset(LayerSel::Initial);
        assert_eq!(store.layer_counts(), (usage, 0));
        store.add_initial(1, "ひんし", &one("品詞"), &feats, 1);
        store.reset(LayerSel::Usage);
        assert_eq!(store.layer_counts(), (0, usage));
        store.reset(LayerSel::All);
        assert!(store.is_empty());
    }

    /// 余裕なしで `max` 行まで刈る。
    fn prune_to(store: &LearningStore, max: usize) -> usize {
        store.prune(SaveLimits {
            rows: max,
            bytes: usize::MAX,
            floor_percent: PERCENT_FULL,
        })
    }

    #[test]
    fn prune_drops_oldest_rows_first() {
        let (_d, store) = open_tmp();
        let mut rows = store.write();
        for (i, day) in [5u32, 1, 9, 3].into_iter().enumerate() {
            rows.insert(
                Key {
                    reading: format!("r{i}"),
                    unit: Unit::Word,
                    feature: 0,
                    layer: Layer::Usage,
                    source: 0,
                    surface: "x".into(),
                },
                Stat {
                    segments: String::new(),
                    count: 1,
                    last_day: day,
                },
            );
        }
        drop(rows);
        assert_eq!(prune_to(&store, 2), 2);
        let mut days: Vec<u32> = store.read().values().map(|s| s.last_day).collect();
        days.sort();
        assert_eq!(days, vec![5, 9]);
    }

    #[test]
    fn prune_order_is_replaceable() {
        let (_d, store) = open_tmp();
        let mut rows = store.write();
        for (i, (count, day)) in [(1u32, 9u32), (7, 1), (3, 5)].into_iter().enumerate() {
            rows.insert(
                Key {
                    reading: format!("r{i}"),
                    unit: Unit::Word,
                    feature: 0,
                    layer: Layer::Usage,
                    source: 0,
                    surface: "x".into(),
                },
                Stat {
                    segments: String::new(),
                    count,
                    last_day: day,
                },
            );
        }
        // 回数の少ない順に捨てる案: 古くても回数の多い行が残る
        drop(rows);
        *store.prune_order.write().unwrap() = |r| u64::from(r.count);
        assert_eq!(prune_to(&store, 1), 2);
        assert_eq!(store.read().values().next().map(|s| s.count), Some(7));
    }

    #[test]
    fn unconditional_last_orders_keep_unconditional_rows_longest() {
        let row = |unconditional, count, last_day, key_hash| PruneRow {
            layer: Layer::Usage,
            unit: Unit::Phrase,
            unconditional,
            count,
            last_day,
            key_hash,
        };
        // 新しい文脈つきの行より、古い Unconditional のほうが後に刈られる
        assert!(
            prune_order_unconditional_last(&row(false, 1, 9, 5))
                < prune_order_unconditional_last(&row(true, 1, 1, 5))
        );
        // 同じ last_day: C はハッシュ順、C2 は count の少ない順が先
        assert!(
            prune_order_unconditional_last(&row(false, 9, 3, 1))
                < prune_order_unconditional_last(&row(false, 1, 3, 2))
        );
        assert!(
            prune_order_unconditional_last_by_count(&row(false, 1, 3, 2))
                < prune_order_unconditional_last_by_count(&row(false, 9, 3, 1))
        );
        // last_day が古いほうが先（count より優先）
        assert!(
            prune_order_unconditional_last_by_count(&row(false, 99, 2, 1))
                < prune_order_unconditional_last_by_count(&row(false, 1, 3, 1))
        );
    }

    /// 計測用（`cargo test -p ikari-core --release --lib prune_cost -- --ignored --nocapture`）。
    /// 刈り込みの計算だけの所要（キーの作り、ソート、削除）。現行と案 C・C2、20 万〜22 万行（上限 20 万）。
    #[test]
    #[ignore = "measurement"]
    fn prune_cost_measurement() {
        use std::time::Instant;
        const DAY_SPREAD: usize = 3650;
        const REPEATS: usize = 7;
        let orders: [(&str, PruneOrderFn); 3] = [
            ("current", default_prune_order),
            ("C", prune_order_unconditional_last),
            ("C2", prune_order_unconditional_last_by_count),
        ];
        for total in [210_000usize, 220_000, 400_000] {
            let mut base = Rows::new();
            for i in 0..total {
                base.insert(
                    Key {
                        reading: format!("よみ{i:06}"),
                        unit: Unit::Phrase,
                        // 約 1 割を Unconditional にする
                        feature: if i % 10 == 0 { 0 } else { i as u64 },
                        layer: Layer::Usage,
                        source: 0,
                        surface: format!("表記{i:06}"),
                    },
                    Stat {
                        segments: String::new(),
                        count: 1 + (i % 7) as u32,
                        last_day: 1 + (i.wrapping_mul(2_654_435_761) % DAY_SPREAD) as u32,
                    },
                );
            }
            // 負荷の揺れが案の差に乗らないよう、案を交互に回す
            let mut times: Vec<Vec<std::time::Duration>> = vec![Vec::new(); orders.len()];
            for _ in 0..REPEATS {
                for (i, (_, order)) in orders.iter().enumerate() {
                    let (_d, store) = open_tmp();
                    *store.write() = base.clone();
                    *store.prune_order.write().unwrap() = *order;
                    let t = Instant::now();
                    prune_to(&store, MAX_LEARNING_ROWS);
                    times[i].push(t.elapsed());
                    assert_eq!(store.len(), MAX_LEARNING_ROWS);
                }
            }
            for (i, (name, _)) in orders.iter().enumerate() {
                times[i].sort();
                eprintln!(
                    "prune_cost rows={total} order={name} median={:?} min={:?} max={:?}",
                    times[i][REPEATS / 2],
                    times[i][0],
                    times[i][REPEATS - 1]
                );
            }
        }
    }

    /// 計測用（`cargo test -p ikari-core --release --lib retention_save_blocking -- --ignored --nocapture`）。
    /// 20 万・22 万・40 万行（`IKARI_SAVE_ROWS_LIST` でカンマ区切りに替えられる）で、`last_day` を散らした人工データを作り、
    /// save のたびに新しい行を足して刈り込みを走らせながら、lookup と record 相当の最大の待ちを出す。実機のファイルは使わない。
    #[test]
    #[ignore = "measurement"]
    fn retention_save_blocking_measurement() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::{Duration, Instant};
        const DAY_SPREAD: u32 = 3650;
        const NEWEST_DAY: u32 = DAY_SPREAD + 1;
        const ROWS_ADDED_BEFORE_SAVE: usize = 2000;
        const SAVES: usize = 5;
        let sizes: Vec<usize> = std::env::var("IKARI_SAVE_ROWS_LIST")
            .ok()
            .map(|v| v.split(',').filter_map(|x| x.parse().ok()).collect())
            .unwrap_or_else(|| vec![MAX_LEARNING_ROWS, 220_000, 400_000]);
        for total in sizes {
            let (_d, store) = open_tmp();
            let make = |i: usize, day: u32| {
                (
                    Key {
                        reading: format!("よみ{i:06}"),
                        unit: Unit::Phrase,
                        feature: i as u64,
                        layer: Layer::Usage,
                        source: 0,
                        surface: format!("表記{i:06}"),
                    },
                    Stat {
                        segments: format!("表記{i:06}/よみ{i:06}/0"),
                        count: 1,
                        last_day: day,
                    },
                )
            };
            {
                let mut rows = store.write();
                for i in 0..total {
                    // 日を散らす（読みの順と日の順を一致させない）
                    let (k, v) = make(
                        i,
                        1 + (i.wrapping_mul(2_654_435_761) % DAY_SPREAD as usize) as u32,
                    );
                    rows.insert(k, v);
                }
            }
            let stop = AtomicBool::new(false);
            let (mut max_lookup, mut max_write) = (Duration::ZERO, Duration::ZERO);
            let (mut first_save, mut max_save) = (Duration::ZERO, Duration::ZERO);
            let mut rows_after = 0;
            std::thread::scope(|sc| {
                let reader = sc.spawn(|| {
                    let mut max = Duration::ZERO;
                    while !stop.load(Ordering::Relaxed) {
                        let t = Instant::now();
                        let _ = store.lookup("よみ100000");
                        max = max.max(t.elapsed());
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    max
                });
                let writer = sc.spawn(|| {
                    let mut max = Duration::ZERO;
                    let mut n = 0usize;
                    while !stop.load(Ordering::Relaxed) {
                        let t = Instant::now();
                        let (k, _) = make(total + n, 0);
                        bump(&mut store.write(), k, "", NEWEST_DAY, 1, false);
                        n += 1;
                        max = max.max(t.elapsed());
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    max
                });
                std::thread::sleep(Duration::from_millis(50));
                for round in 0..SAVES {
                    {
                        let mut rows = store.write();
                        for j in 0..ROWS_ADDED_BEFORE_SAVE {
                            let (k, v) = make(
                                total + 1_000_000 + round * ROWS_ADDED_BEFORE_SAVE + j,
                                NEWEST_DAY,
                            );
                            rows.insert(k, v);
                        }
                    }
                    let t = Instant::now();
                    store.save().unwrap();
                    let e = t.elapsed();
                    if round == 0 {
                        first_save = e;
                    }
                    max_save = max_save.max(e);
                }
                stop.store(true, Ordering::Relaxed);
                max_lookup = reader.join().unwrap();
                max_write = writer.join().unwrap();
                rows_after = store.len();
            });
            eprintln!(
                "rows={total} first_save={first_save:?} max_save={max_save:?} max_lookup_wait={max_lookup:?} max_record_wait={max_write:?} rows_after={rows_after}"
            );
        }
    }

    /// 計測用（`cargo test -p ikari-core --release --lib line_bytes -- --ignored --nocapture`）。
    /// 1 行の最大バイト（読み 32 文字、表記 32 文字、多文節の segments）と、20 万行のときのファイルサイズ。
    #[test]
    #[ignore = "measurement"]
    fn line_bytes_measurement() {
        use ikari_dict_format::MAX_READING_CHARS;
        const POS: &str = "名詞-普通名詞-一般";
        const SEG_CHARS: usize = 4;
        let hira = |i: usize, n: usize| -> String {
            (0..n)
                .map(|j| char::from_u32(0x3042 + ((i + j) % 80) as u32).unwrap())
                .collect()
        };
        let kanji = |i: usize, n: usize| -> String {
            (0..n)
                .map(|j| char::from_u32(0x4E00 + ((i * 7 + j * 13) % 4000) as u32).unwrap())
                .collect()
        };
        // 1 行を作る: 文字数 n の読みと表記、SEG_CHARS 文字ずつの文節の segments
        let row = |i: usize, n: usize| {
            let segs: Vec<String> = (0..n / SEG_CHARS)
                .map(|s| {
                    segment_text(&SegmentKey {
                        surface: kanji(i + s, SEG_CHARS),
                        reading: hira(i + s, SEG_CHARS),
                        pos_name: POS.to_string(),
                    })
                })
                .collect();
            (
                Key {
                    reading: hira(i, n),
                    unit: Unit::Phrase,
                    feature: i as u64,
                    layer: Layer::Usage,
                    source: 0,
                    surface: kanji(i, n),
                },
                Stat {
                    segments: segs.join(SEGMENT_JOINER),
                    count: u32::MAX,
                    last_day: u32::MAX,
                },
            )
        };
        for (label, n) in [
            ("最大（32 文字）", MAX_READING_CHARS),
            ("典型（8 文字）", 8),
        ] {
            let mut rows = Rows::new();
            for i in 0..MAX_LEARNING_ROWS {
                let (k, v) = row(i, n);
                rows.insert(k, v);
            }
            let text = serialize(&Header::new(new_salt()), &rows);
            let max_line = text.lines().map(str::len).max().unwrap_or(0);
            eprintln!(
                "{label}: rows={} max_line_bytes={max_line} file_bytes={} ({:.1} MiB)",
                rows.len(),
                text.len(),
                text.len() as f64 / (1024.0 * 1024.0)
            );
        }
    }

    #[test]
    fn invalid_files_are_rejected_and_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("learning.tsv");
        let good = "#ikari-learning\tschema=1\tsalt=00000000000000ff\n";
        let cases = [
            "".to_string(),
            "#other\tschema=1\tsalt=00ff\n".to_string(),
            "#ikari-learning\tschema=2\tsalt=00ff\n".to_string(),
            "#ikari-learning\tschema=1\n".to_string(),
            format!("{good}wrong columns\n"),
            format!("{good}{COLUMNS}\nusage\t-\tword\tあ\t亜\t\tzz\t1\t1\n"),
            format!("{good}{COLUMNS}\nusage\t-\tword\tあ\t亜\t\t00ff\t0\t1\n"),
            format!("{good}{COLUMNS}\nusage\t3\tword\tあ\t亜\t\t00ff\t1\t1\n"),
            format!("{good}{COLUMNS}\ninitial\t-\tword\tあ\t亜\t\t00ff\t1\t1\n"),
            format!("{good}{COLUMNS}\nusage\t-\tword\tあ\n"),
        ];
        for (i, text) in cases.iter().enumerate() {
            std::fs::write(&p, text).unwrap();
            assert!(LearningStore::open(&p).is_err(), "case {i} accepted");
            assert!(LearningStore::validate_text(text).is_err(), "case {i}");
            assert_eq!(&std::fs::read_to_string(&p).unwrap(), text);
        }
        let dup = format!(
            "{good}{COLUMNS}\nusage\t-\tword\tあ\t亜\t\t00ff\t1\t1\nusage\t-\tword\tあ\t亜\t\t00ff\t1\t1\n"
        );
        assert!(LearningStore::validate_text(&dup).is_err());
    }

    fn bad_texts() -> Vec<Vec<u8>> {
        let good = "#ikari-learning\tschema=1\tsalt=00000000000000ff\n";
        vec![
            format!("{good}wrong columns\n").into_bytes(),
            format!("{good}{COLUMNS}\nusage\t-\tword\tあ\t亜\t\t00ff\t0\t1\n").into_bytes(),
            format!(
                "{good}{COLUMNS}\nusage\t-\tword\tあ\t亜\t\t00ff\t1\t1\nusage\t-\tword\tあ\t亜\t\t00ff\t1\t1\n"
            )
            .into_bytes(),
            vec![0xff, 0xfe, 0x00, b'\n'],
        ]
    }

    #[test]
    fn invalid_file_is_moved_to_bad_and_opens_empty() {
        for (i, bytes) in bad_texts().iter().enumerate() {
            let dir = tempfile::tempdir().unwrap();
            let p = dir.path().join("learning.tsv");
            std::fs::write(&p, bytes).unwrap();
            let (store, moved) = LearningStore::open_or_quarantine(&p).unwrap();
            let bad = dir.path().join("learning.tsv.bad");
            assert_eq!(moved.as_deref(), Some(bad.as_path()), "case {i}");
            assert_eq!(&std::fs::read(&bad).unwrap(), bytes, "case {i}");
            assert!(!p.exists(), "case {i}");
            assert!(store.is_empty(), "case {i}");
        }
    }

    // 権限のビット（mode）は Unix だけの概念なので、Windows では確かめない
    #[cfg(unix)]
    #[test]
    fn quarantine_keeps_mode_and_never_overwrites() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("learning.tsv");
        let mut expected = Vec::new();
        for n in 0..3u8 {
            let body = vec![b'x', n];
            std::fs::write(&p, &body).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
            let (_, moved) = LearningStore::open_or_quarantine(&p).unwrap();
            let moved = moved.unwrap();
            let mode = std::fs::metadata(&moved).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
            expected.push((moved, body));
        }
        let names: Vec<String> = expected
            .iter()
            .map(|(m, _)| m.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            [
                "learning.tsv.bad",
                "learning.tsv.bad.1",
                "learning.tsv.bad.2"
            ]
        );
        for (m, body) in &expected {
            assert_eq!(&std::fs::read(m).unwrap(), body);
        }
    }

    fn quarantined_names(dir: &Path) -> Vec<String> {
        list_quarantined(&dir.join("learning.tsv"))
            .unwrap()
            .iter()
            .map(|(_, p)| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn file_over_the_read_limit_is_quarantined_and_opens_empty() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("learning.tsv");
        // 中身は読まれないので、大きさだけを作る（スパースファイル）
        let file = std::fs::File::create(&p).unwrap();
        file.set_len(MAX_USER_FILE_BYTES + 1).unwrap();
        drop(file);
        let (store, moved) = LearningStore::open_or_quarantine(&p).unwrap();
        assert!(store.is_empty());
        assert_eq!(
            std::fs::metadata(moved.unwrap()).unwrap().len(),
            MAX_USER_FILE_BYTES + 1
        );
        // 次の起動は、ふつうに開ける
        store.save().unwrap();
        assert!(LearningStore::open_or_quarantine(&p).unwrap().1.is_none());
    }

    #[test]
    fn directory_in_place_of_the_file_is_quarantined() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("learning.tsv");
        std::fs::create_dir(&p).unwrap();
        std::fs::write(p.join("inside"), "x").unwrap();
        let (store, moved) = LearningStore::open_or_quarantine(&p).unwrap();
        // フォルダの中身には触らない（リセットでも消さない）
        store.remove_quarantined().unwrap();
        assert!(moved.unwrap().join("inside").exists());
        store.save().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn fifo_in_place_of_the_file_is_quarantined() {
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::FileTypeExt;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("learning.tsv");
        let c = std::ffi::CString::new(p.as_os_str().as_bytes()).unwrap();
        // SAFETY: `c` は NUL で終わる有効な文字列で、呼び出しの間生きている
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        let (store, moved) = LearningStore::open_or_quarantine(&p).unwrap();
        assert!(store.is_empty());
        let kind = std::fs::symlink_metadata(moved.unwrap()).unwrap();
        assert!(kind.file_type().is_fifo());
        store.save().unwrap();
        assert!(LearningStore::open_or_quarantine(&p).unwrap().1.is_none());
    }

    #[test]
    fn open_keeps_long_lines() {
        let (_d, store) = open_tmp();
        store.write().insert(
            Key {
                surface: "長".repeat(MAX_LEARNING_LINE_BYTES),
                ..test_key(0)
            },
            test_stat(1),
        );
        store.save().unwrap();
        let (again, moved) = LearningStore::open_or_quarantine(store.path()).unwrap();
        assert!(moved.is_none());
        assert_eq!(again.records(), store.records());
    }

    #[test]
    fn only_the_newest_quarantined_files_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("learning.tsv");
        let unrelated = ["learning.tsv.bad.x", "learning.tsv.bad.007", "other.bad"];
        for name in unrelated {
            std::fs::write(dir.path().join(name), "x").unwrap();
        }
        const ROUNDS: usize = KEPT_QUARANTINED + 3;
        for n in 0..ROUNDS {
            std::fs::write(&p, format!("broken {n}\n")).unwrap();
            let (_, moved) = LearningStore::open_or_quarantine(&p).unwrap();
            let body = std::fs::read_to_string(moved.unwrap()).unwrap();
            assert_eq!(body, format!("broken {n}\n"));
        }
        let expected: Vec<String> = (ROUNDS - KEPT_QUARANTINED..ROUNDS)
            .map(|n| format!("learning.tsv.bad.{n}"))
            .collect();
        assert_eq!(quarantined_names(dir.path()), expected);

        // 番号が端まで来ていても、上書きせずに退避でき、今のものが残る
        std::fs::write(quarantine_path(&p, u64::MAX), "last").unwrap();
        std::fs::write(&p, "broken again\n").unwrap();
        let (store, moved) = LearningStore::open_or_quarantine(&p).unwrap();
        assert_eq!(
            std::fs::read_to_string(moved.unwrap()).unwrap(),
            "broken again\n"
        );
        assert_eq!(quarantined_names(dir.path()).len(), KEPT_QUARANTINED);

        store.remove_quarantined().unwrap();
        assert!(quarantined_names(dir.path()).is_empty());
        for name in unrelated {
            assert!(dir.path().join(name).exists(), "{name}");
        }
    }

    fn test_key(i: usize) -> Key {
        Key {
            reading: format!("よみ{i:04}"),
            unit: Unit::Phrase,
            feature: i as u64,
            layer: Layer::Usage,
            source: 0,
            surface: format!("表記{i:04}"),
        }
    }

    fn test_stat(last_day: u32) -> Stat {
        Stat {
            segments: String::new(),
            count: 1,
            last_day,
        }
    }

    fn days(store: &LearningStore) -> Vec<u32> {
        let mut days: Vec<u32> = store.records().iter().map(|r| r.last_day).collect();
        days.sort_unstable();
        days
    }

    /// ファイルのバイト列の固定（形式が変わると、書いた学習を別の版で読めなくなる）
    #[test]
    fn save_writes_the_exact_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("learning.tsv");
        let want = "#ikari-learning\tschema=1\tsalt=00000000000000ab\n\
            layer\tsource\tunit\treading\tsurface\tsegments\tfeature\tcount\tlast_day\n\
            usage\t-\tphrase\tきしゃ\t記者\t記者/きしゃ/名詞\t0000000000000000\t4\t20000\n\
            initial\t4294967295\tword\tきしゃ\t汽車\t汽車/きしゃ/名詞\t00000000000000ff\t1\t0\n\
            usage\t-\tword\tきしゃ\t帰社\t帰社/きしゃ/名詞\tffffffffffffffff\t4294967295\t4294967295\n";
        std::fs::write(&path, want).unwrap();
        let store = LearningStore::open(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let stats = store.save().unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), want);
        assert_eq!((stats.rows, stats.bytes, stats.pruned), (3, want.len(), 0));
    }

    fn header_line(store: &LearningStore) -> String {
        store.save().unwrap();
        let text = std::fs::read_to_string(store.path()).unwrap();
        text.lines().next().unwrap().to_string()
    }

    fn write_with_header(path: &Path, header: &str) {
        let row = "usage\t-\tphrase\tきしゃ\t記者\t記者/きしゃ/名詞\t0000000000000000\t4\t20000";
        std::fs::write(path, format!("{header}\n{COLUMNS}\n{row}\n")).unwrap();
    }

    fn grammar_of(scheme: PosScheme) -> Arc<dyn Grammar> {
        let mut g = crate::lattice::testutil::grammar();
        g.set_pos_scheme(scheme);
        Arc::new(g)
    }

    const UNMARKED: &str = "#ikari-learning\tschema=1\tsalt=00000000000000ab";

    /// `path` を `scheme` の辞書で開く
    fn open_with(path: &Path, scheme: PosScheme) -> LearningStore {
        let store = LearningStore::open(path).unwrap();
        store.attach_grammar(grammar_of(scheme));
        store
    }

    /// 新しい学習は今の辞書の体系の印になり、同じ体系で保存し直しても、文法なしで保存し直しても変わらない
    #[test]
    fn save_marks_the_pos_scheme_of_the_dictionary() {
        for (scheme, name) in [(PosScheme::UniDic, "unidic"), (PosScheme::IpaDic, "ipadic")] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("learning.tsv");
            let mark = format!("\tpos={name}");
            let new = open_with(&path, scheme);
            new.write().insert(test_key(0), test_stat(1));
            assert!(header_line(&new).ends_with(&mark));

            let again = open_with(&path, scheme);
            again.write().insert(test_key(1), test_stat(1));
            assert!(header_line(&again).ends_with(&mark));
            assert!(header_line(&LearningStore::open(&path).unwrap()).ends_with(&mark));
        }
    }

    /// 印が無い・違うファイルの行が残っている間は `mixed`。元の体系に戻しても `mixed` のまま
    #[test]
    fn rows_of_an_unknown_or_other_scheme_are_marked_mixed() {
        let mixed = format!("{UNMARKED}\tpos=mixed");
        for mark in ["", "\tpos=unidic", "\tpos=another", "\tpos=mixed"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("learning.tsv");
            write_with_header(&path, &format!("{UNMARKED}{mark}"));
            let store = open_with(&path, PosScheme::IpaDic);
            assert_eq!(header_line(&store), mixed, "{mark:?}");
            assert!(store.to_text().starts_with(&mixed));

            let back = open_with(&path, PosScheme::UniDic);
            assert_eq!(back.records(), store.records());
            assert_eq!(header_line(&back), mixed, "{mark:?}");
            let plain = LearningStore::open(&path).unwrap();
            assert_eq!(header_line(&plain), mixed, "{mark:?}");
        }
    }

    /// 前の行が 1 行もなくなれば（リセット、取り込み元の削除、空のファイル）、今の辞書の印に戻る
    #[test]
    fn mixed_mark_ends_when_no_old_row_is_left() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("learning.tsv");
        let ipadic = format!("{UNMARKED}\tpos=ipadic");

        write_with_header(&path, UNMARKED);
        let store = open_with(&path, PosScheme::IpaDic);
        store.reset(LayerSel::Initial);
        assert!(header_line(&store).ends_with("\tpos=mixed"));
        store.reset(LayerSel::All);
        store.write().insert(test_key(0), test_stat(1));
        assert_eq!(header_line(&store), ipadic);

        let row = "initial\t3\tword\tきしゃ\t汽車\t汽車/きしゃ/名詞\t00000000000000ff\t1\t0";
        std::fs::write(&path, format!("{UNMARKED}\n{COLUMNS}\n{row}\n")).unwrap();
        let store = open_with(&path, PosScheme::IpaDic);
        store.remove_source(3);
        store.write().insert(test_key(0), test_stat(1));
        assert_eq!(header_line(&store), ipadic);

        std::fs::write(&path, format!("{UNMARKED}\tpos=mixed\n{COLUMNS}\n")).unwrap();
        assert_eq!(header_line(&open_with(&path, PosScheme::IpaDic)), ipadic);
    }

    /// 印のないファイル（前の版）は、不明のまま今のとおり読める。文法なしで保存しても印を作らない
    #[test]
    fn file_without_the_pos_mark_stays_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("learning.tsv");
        for tail in ["", "\tpos="] {
            let header = "#ikari-learning\tschema=1\tsalt=00000000000000ab";
            write_with_header(&path, &format!("{header}{tail}"));
            let store = LearningStore::open(&path).unwrap();
            assert_eq!((store.len(), store.salt()), (1, 0xab));
            assert_eq!(header_line(&store), header);
        }
    }

    /// 知らないキーと知らない体系の名前は、エラーにも退避にもしない。この性質が崩れると、
    /// ヘッダに印を足した版のあとで前の版に戻したとき、学習が全部退避される
    #[test]
    fn unknown_header_keys_and_values_are_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("learning.tsv");
        for header in [
            "#ikari-learning\tschema=1\tsalt=00000000000000ab\tfuture=x=y",
            "#ikari-learning\tfuture=\tschema=1\tpos=another\tsalt=00000000000000ab",
        ] {
            write_with_header(&path, header);
            let (store, moved) = LearningStore::open_or_quarantine(&path).unwrap();
            assert!(moved.is_none(), "{header}");
            assert_eq!((store.len(), store.salt()), (1, 0xab), "{header}");
        }
    }

    /// 分割して書いても、1 回で直列化したものと同じバイト列になる（分割の境目の前後の行数で）
    #[test]
    fn save_in_chunks_writes_the_same_bytes_as_to_text() {
        for n in [
            0,
            1,
            SAVE_CHUNK_ROWS,
            SAVE_CHUNK_ROWS + 1,
            SAVE_CHUNK_ROWS * 2 + 7,
        ] {
            let (_d, store) = open_tmp();
            for i in 0..n {
                store.write().insert(test_key(i), test_stat(i as u32));
            }
            let stats = store.save().unwrap();
            let written = std::fs::read(store.path()).unwrap();
            assert!(written == store.to_text().as_bytes(), "{n} rows differ");
            assert_eq!((stats.rows, stats.bytes), (n, written.len()));
        }
    }

    #[test]
    fn save_over_the_row_limit_prunes_to_the_floor() {
        let (_d, store) = open_tmp();
        store.max_rows.store(100, Ordering::Relaxed);
        for i in 0..101 {
            store.write().insert(test_key(i), test_stat(i as u32));
        }
        let stats = store.save().unwrap();
        assert_eq!(stats.rows, PRUNE_FLOOR_PERCENT);
        assert_eq!(stats.pruned, 101 - PRUNE_FLOOR_PERCENT);
        assert_eq!(days(&store)[0] as usize, stats.pruned);
        // 上限以内なら刈らない
        assert_eq!(store.save().unwrap().pruned, 0);
    }

    #[test]
    fn save_over_the_byte_limit_prunes_oldest_and_reopens() {
        let (_d, store) = open_tmp();
        for i in 0..200 {
            store.write().insert(test_key(i), test_stat(i as u32));
        }
        let full = store.save().unwrap();
        let limit = full.bytes - 1;
        store.max_bytes.store(limit, Ordering::Relaxed);
        let stats = store.save().unwrap();
        assert!(stats.pruned > 0);
        assert!(stats.bytes <= limit * PRUNE_FLOOR_PERCENT / PERCENT_FULL);
        assert_eq!(
            std::fs::metadata(store.path()).unwrap().len(),
            stats.bytes as u64
        );
        // 古い行から消えている
        assert_eq!(days(&store)[0] as usize, stats.pruned);
        let again = LearningStore::open(store.path()).unwrap();
        assert_eq!(again.records(), store.records());
    }

    /// 上限に収められないときは、エラーにして元のファイルを残す
    #[test]
    fn a_save_that_cannot_fit_keeps_the_old_file() {
        let (dir, store) = open_tmp();
        store.write().insert(test_key(1), test_stat(1));
        store.save().unwrap();
        let old = std::fs::read(store.path()).unwrap();
        // ヘッダだけでも収まらない
        store.max_bytes.store(1, Ordering::Relaxed);
        assert!(store.save().is_err());
        assert_eq!(std::fs::read(store.path()).unwrap(), old);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_row_that_can_never_fit_does_not_take_the_others_with_it() {
        let (_d, store) = open_tmp();
        const LIMIT: usize = 2000;
        store.max_bytes.store(LIMIT, Ordering::Relaxed);
        for i in 0..3 {
            store.write().insert(test_key(i), test_stat(1));
        }
        let big = Key {
            surface: "x".repeat(LIMIT),
            ..test_key(9)
        };
        // いちばん新しい行でも、収まらなければ先に消える
        store.write().insert(big, test_stat(9));
        let stats = store.save().unwrap();
        assert_eq!((stats.rows, stats.pruned), (3, 1));
    }

    /// 製品の上限そのもので、最大の行（685 バイト）が 20 万行を超えても、書いたファイルを必ず開ける
    #[test]
    fn the_largest_rows_beyond_the_limit_save_and_reopen() {
        let (_d, store) = open_tmp();
        const LINE_BYTES: usize = 685;
        {
            let mut rows = store.write();
            let mut stat = test_stat(1);
            stat.segments = "x".repeat(LINE_BYTES);
            for i in 0..=MAX_LEARNING_ROWS {
                rows.insert(
                    Key {
                        reading: format!("{i:06}"),
                        surface: "y".into(),
                        ..test_key(i)
                    },
                    stat.clone(),
                );
            }
        }
        let stats = store.save().unwrap();
        assert!(stats.bytes <= MAX_LEARNING_BYTES);
        assert_eq!(stats.rows + stats.pruned, MAX_LEARNING_ROWS + 1);
        assert_eq!(LearningStore::open(store.path()).unwrap().len(), stats.rows);
    }

    #[test]
    fn rows_updated_while_pruning_are_kept() {
        let (_d, store) = open_tmp();
        for i in 0..4 {
            store.write().insert(test_key(i), test_stat(i as u32));
        }
        let limits = SaveLimits {
            rows: 1,
            bytes: usize::MAX,
            floor_percent: PERCENT_FULL,
        };
        let victims = select_victims(store.rank_in_chunks(), limits, &store.header());
        assert_eq!(victims.len(), 3);
        // 選んだあと、消す前に、1 行は確定され、1 行は日付だけ新しくなり、1 行は先に消えている
        bump(&mut store.write(), test_key(0), "", 0, 1, false);
        bump(&mut store.write(), test_key(1), "", 9, 0, true);
        store.write().remove(&test_key(2));
        assert_eq!(store.remove_unchanged(&victims), 0);
        let rows = store.read();
        assert_eq!(rows[&test_key(0)].count, 2);
        assert_eq!(rows[&test_key(1)].last_day, 9);
        assert_eq!(rows.len(), 3);
    }

    #[test]
    fn valid_or_missing_file_is_not_moved() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("learning.tsv");
        let (store, moved) = LearningStore::open_or_quarantine(&p).unwrap();
        assert!(moved.is_none());
        store.save().unwrap();
        let before = std::fs::read(&p).unwrap();
        let (_, moved) = LearningStore::open_or_quarantine(&p).unwrap();
        assert!(moved.is_none());
        assert_eq!(std::fs::read(&p).unwrap(), before);
        assert!(!dir.path().join("learning.tsv.bad").exists());
    }

    #[test]
    fn schema_mismatch_is_not_moved() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("learning.tsv");
        let text = "#ikari-learning\tschema=9\tsalt=00000000000000ff\n";
        std::fs::write(&p, text).unwrap();
        let err = LearningStore::open_or_quarantine(&p).err().unwrap();
        assert!(matches!(err, UserDataError::Schema { found: 9, .. }));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), text);
        assert!(!dir.path().join("learning.tsv.bad").exists());
    }

    // 権限のビット（mode）は Unix だけの概念なので、Windows では確かめない
    #[cfg(unix)]
    #[test]
    fn read_failures_are_not_moved() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("learning.tsv");
        // 読めない権限（root は権限を無視するので、読めてしまうときは確かめない）
        std::fs::write(&p, b"broken\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&p).is_err() {
            assert!(matches!(
                LearningStore::open_or_quarantine(&p),
                Err(UserDataError::Io(_))
            ));
            assert!(p.exists());
            assert!(!dir.path().join("learning.tsv.bad").exists());
        }
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    // 権限のビット（mode）は Unix だけの概念なので、Windows では確かめない
    #[cfg(unix)]
    #[test]
    fn unmovable_invalid_file_stays_an_error() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("learning.tsv");
        std::fs::write(&p, b"broken\n").unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o500)).unwrap();
        let result = LearningStore::open_or_quarantine(&p);
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        // root はフォルダの権限を無視して移せてしまうので、その場合は確かめない
        if let Err(e) = result {
            assert!(matches!(
                e,
                UserDataError::Parse { .. } | UserDataError::Invalid(_)
            ));
            assert_eq!(std::fs::read(&p).unwrap(), b"broken\n");
        }
    }

    #[test]
    fn schema_mismatch_is_reported_as_schema_error() {
        let err = LearningStore::validate_text("#ikari-learning\tschema=9\tsalt=ff\n").unwrap_err();
        assert!(matches!(
            err,
            UserDataError::Schema {
                found: 9,
                expected: 1
            }
        ));
    }

    #[test]
    fn learning_file_has_no_left_context_text() {
        // 左文脈の語（lemma）は特徴量のハッシュとしてしか現れない
        let (_d, store) = open_tmp();
        let ctx = analysis(vec![
            token("極秘プロジェクト", true, 1, None),
            token("の", false, 2, None),
        ]);
        store.record(
            &commit("ひんし", vec![seg("品詞", "ひんし", true)], ctx),
            None,
            1,
        );
        let text = store.to_text();
        assert!(!text.contains("極秘"));
        assert!(store.records().iter().any(|r| r.feature != 0));
    }

    #[test]
    fn save_returns_stats_matching_the_file() {
        let (_d, store) = open_tmp();
        {
            let mut rows = store.write();
            for i in 0..3 {
                rows.insert(
                    Key {
                        reading: format!("よみ{i}"),
                        unit: Unit::Phrase,
                        feature: i,
                        layer: Layer::Usage,
                        source: 0,
                        surface: format!("表記{i}"),
                    },
                    Stat {
                        segments: format!("表記{i}/よみ{i}/0"),
                        count: 1,
                        last_day: 1,
                    },
                );
            }
        }
        let stats = store.save().unwrap();
        let text = std::fs::read_to_string(store.path()).unwrap();
        assert_eq!(stats.bytes, text.len());
        assert_eq!(stats.rows, 3);
        assert_eq!(stats.pruned, 0);
        let data_lines = text.lines().filter(|l| !l.starts_with('#')).count();
        assert!(data_lines >= stats.rows);
    }

    /// 計測用（`cargo test -p ikari-core --release save_blocking -- --ignored --nocapture`）。
    /// 人工の 20 万行で、save の所要と、その間の lookup（読み取り）・record（書き込み）の最大の待ちを出す。
    #[test]
    #[ignore = "measurement"]
    fn save_blocking_measurement() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::{Duration, Instant};
        let (_d, store) = open_tmp();
        {
            let mut rows = store.write();
            let total: usize = std::env::var("IKARI_SAVE_ROWS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(MAX_LEARNING_ROWS);
            for i in 0..total {
                let key = Key {
                    reading: format!("よみ{i:06}"),
                    unit: Unit::Phrase,
                    feature: i as u64,
                    layer: Layer::Usage,
                    source: 0,
                    surface: format!("表記{i:06}"),
                };
                rows.insert(
                    key,
                    Stat {
                        segments: format!("表記{i:06}/よみ{i:06}/0"),
                        count: 1,
                        last_day: 1,
                    },
                );
            }
        }
        let probe_key = || Key {
            reading: "ぷろーぶ".to_string(),
            unit: Unit::Word,
            feature: 0,
            layer: Layer::Usage,
            source: 0,
            surface: "probe".to_string(),
        };
        let stop = AtomicBool::new(false);
        let (mut max_lookup, mut max_write, mut save_ms) =
            (Duration::ZERO, Duration::ZERO, Duration::ZERO);
        std::thread::scope(|sc| {
            let reader = sc.spawn(|| {
                let mut max = Duration::ZERO;
                while !stop.load(Ordering::Relaxed) {
                    let t = Instant::now();
                    let _ = store.lookup("よみ100000");
                    max = max.max(t.elapsed());
                    std::thread::sleep(Duration::from_millis(1));
                }
                max
            });
            let writer = sc.spawn(|| {
                let mut max = Duration::ZERO;
                while !stop.load(Ordering::Relaxed) {
                    let t = Instant::now();
                    bump(&mut store.write(), probe_key(), "", 1, 1, false);
                    max = max.max(t.elapsed());
                    std::thread::sleep(Duration::from_millis(1));
                }
                max
            });
            std::thread::sleep(Duration::from_millis(50));
            for _ in 0..5 {
                let t = Instant::now();
                store.save().unwrap();
                save_ms = save_ms.max(t.elapsed());
            }
            stop.store(true, Ordering::Relaxed);
            max_lookup = reader.join().unwrap();
            max_write = writer.join().unwrap();
        });
        eprintln!(
            "save(max of 5)={save_ms:?} max_lookup_wait={max_lookup:?} max_record_wait={max_write:?}"
        );
    }

    #[cfg(feature = "dev-knobs")]
    fn synthetic(explicit: bool) -> SyntheticCommit {
        SyntheticCommit {
            reading: "よみ".to_string(),
            surface: "表記".to_string(),
            segments: "表記/よみ/名詞".to_string(),
            words: vec![SegmentKey {
                surface: "語".to_string(),
                reading: "ご".to_string(),
                pos_name: "名詞".to_string(),
            }],
            features: vec![
                (FeatureKind::Unconditional, 0),
                (FeatureKind::Prev, 11),
                (FeatureKind::Bag, 21),
                (FeatureKind::Bag, 22),
            ],
            explicit,
        }
    }

    /// 案 D は、1 位のままの確定の `Bag` だけを止める。選び直し（explicit）と既定では止めない
    #[cfg(feature = "dev-knobs")]
    #[test]
    fn synthetic_commit_skips_bag_only_for_top_when_enabled() {
        let (_dir, store) = open_tmp();
        // 1 位の確定も学習する設定（`top_weight=1`。#931 で既定は 0 になった）で、案 D の有無を比べる
        store.set_record_policy(RecordPolicy {
            top_weight: 1,
            ..store.record_policy()
        });
        store.record_synthetic_for_eval(&synthetic(false), 100);
        // phrase 4 行 + word 4 行
        assert_eq!(store.len(), 8);
        store.reset(LayerSel::All);
        store.set_skip_bag_on_top_for_eval(true);
        store.record_synthetic_for_eval(&synthetic(false), 100);
        assert_eq!(store.len(), 4);
        store.record_synthetic_for_eval(&synthetic(true), 100);
        assert_eq!(store.len(), 8);
        assert_eq!(store.row_bytes_for_eval().len(), 8);
    }

    #[cfg(feature = "dev-knobs")]
    #[test]
    fn max_bytes_knob_limits_saved_file() {
        let (dir, store) = open_tmp();
        for i in 0..200 {
            let mut c = synthetic(true);
            c.reading = format!("よみ{i}");
            store.record_synthetic_for_eval(&c, 100);
        }
        store.set_max_bytes_for_eval(20 * 1024);
        let stats = store.save().unwrap();
        assert!(stats.pruned > 0 && stats.bytes <= 20 * 1024);
        let len = std::fs::metadata(dir.path().join("learning.tsv"))
            .unwrap()
            .len();
        assert_eq!(len as usize, stats.bytes);
    }
}
