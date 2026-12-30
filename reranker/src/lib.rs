//! ikari-reranker（ikari の自作の並べ替えモデル。Core ML）の読み込みと採点（ADR 0089 §8、§17 のレーン A）。
//!
//! 辞書が作った候補に点を付ける（点は小さいほど良い。zenz の NLL と同じ向き）。候補を足さない。
//! `ikari-lm` を知らない（依存は `ikari-lm` → この crate → `ikari-reranker-spm` の一方向）。
//!
//! | モジュール | 中身 | OS |
//! | --- | --- | --- |
//! | `spec` | 段、既知の入力の仕様、特殊記号の id、形式の識別子 | どこでも |
//! | `normalize` | 左文脈と読みの整え（子の中で呼ぶ） | どこでも |
//! | `build` | `Encoder` の上で 1 回の入力を組む（`Built`） | どこでも |
//! | `feeds` | `Built` から Core ML の入力を書く。長さだけで決まる表 | どこでも |
//! | `packed` | 詰めた並び（`layout` が `packed` のモデル）の入力と、候補ごとの点の平均 | どこでも |
//! | `api` | 読み込みと採点の型 | どこでも |
//! | `coreai` | Core AI の薄い口（ADR 0091 §4。今はスタブで、使えないと返す） | どこでも（中身は macOS、feature `coreai`） |
//! | `emb` | Core AI の形の埋め込みの表引きと、emb の入力の形 | どこでも |
//! | `coreai_reader` | Core AI の形の採点と確かめ、`CoreAiReranker`（読み込み） | どこでも（`CoreAiReranker` は macOS、feature `coreml`） |
//! | `coreai_record` | Core AI の詰めた並びの組の記述の照合 | macOS、feature `coreml` |
//! | `call` | 2 つの読み手が共に使う部分 | どこでも |
//! | `coreml` | `MLModel` の薄い口 | macOS、feature `coreml` |
//! | `reranker` | `Reranker`（M をその場で、L を裏で読む） | macOS、feature `coreml` |
//!
//! ログと誤りの文には、入力の文字列とパスを入れない（NFR-19）。

pub mod api;
pub mod build;
// 読み込みのない構成では、使わない物が残る
#[cfg_attr(not(all(feature = "coreml", target_os = "macos")), allow(dead_code))]
mod call;
pub mod coreai;
#[cfg_attr(not(all(feature = "coreml", target_os = "macos")), allow(dead_code))]
pub mod coreai_reader;
pub mod emb;
pub mod feeds;
pub mod normalize;
pub mod packed;
pub mod spec;

#[cfg(all(feature = "coreml", target_os = "macos"))]
mod coreai_record;
#[cfg(all(feature = "coreml", target_os = "macos"))]
pub mod coreml;
#[cfg(all(feature = "coreml", target_os = "macos"))]
mod reranker;

pub use api::{
    BackgroundDone, CallReport, FallbackReason, LoadError, LoadOptions, LoadReport, NotReady,
    ScoreError, Scored, StageState, Units,
};
pub use build::{BuildError, Built, EncodeError, Encoder, build};
pub use normalize::{normalize_left, normalize_reading};
pub use spec::Stage;

#[cfg(all(feature = "coreml", target_os = "macos"))]
pub use coreai_reader::{CoreAiLoadOptions, CoreAiReranker};
#[cfg(all(feature = "coreml", target_os = "macos"))]
pub use reranker::Reranker;
