//! `cargo xtask model`（ADR 0089 §5。レーン C）。ikari-reranker のアーカイブを作る（`pack`）、データの場所から束へ写す
//! （`stage`）。取る（`fetch`）は `cargo xtask data fetch --only reranker` から呼ぶ（入口は `data` のまま）。
//!
//! **契約（ADR 0089 §17 の 0）**: ここにあるのは引数と関数の型だけ。中身は未実装で、呼ぶと誤り（[`NOT_YET`]）を返す。
//! 判断の置き場所: Rust（`build.sh` と `release.yml` はこれを呼ぶだけ。シェルは判断しない）。
//!
//! 約束（中身を書くレーン C が守る）:
//! - 表は `ikari_resource::MODELS` の 1 つだけ。パス・sha256・大きさ・取得元はそこから読む（ここに書き写さない）
//! - モデルのディレクトリには、表の `files` だけがある（余分なファイルがあれば止める。ADR 0089 §5.2）
//! - `pack` は入力を書き換えない。`stage` は表と照らしてから写し、写した先を書き換えない（ADR 0089 §7）

// 契約の段では、呼び出し側（`data fetch --only reranker`、`build.sh`）と中身がまだ無い
#![allow(dead_code)]

use std::path::PathBuf;

use crate::XtaskError;

pub(crate) mod fetch;
pub(crate) mod pack;
pub(crate) mod stage;
pub(crate) mod ustar;

/// 契約の段の、未実装の誤りの文
pub(crate) const NOT_YET: &str = "cargo xtask model: 未実装です（ADR 0089 §17 のレーン C）";

/// ikari-reranker のアーカイブと束への配置
#[derive(Debug, clap::Args)]
pub struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, clap::Subcommand)]
enum Command {
    /// 学習側の書き出しのディレクトリから、Release に上げる tar と、表に貼る値を作る（通信しない。ADR 0089 §5.1）
    Pack {
        /// 学習側の書き出しのディレクトリ（最上位の `ikari-reranker-<版>/` を含む場所）
        #[arg(long)]
        from: PathBuf,
        /// tar を書くディレクトリ
        #[arg(long)]
        out: PathBuf,
        /// 非公開の語の一覧（1 行 1 語。リポジトリの外に置く。ADR 0089 §5.1）
        #[arg(long)]
        deny_words: Option<PathBuf>,
    },
    /// データの場所（`<data>/raw/models/<ID>/`）のモデルを、表と照らして束の `Resources/models/<ID>/` へ写す（ADR 0089 §7）
    Stage {
        /// データの場所（`data/`）
        #[arg(long)]
        data: PathBuf,
        /// 写す先（檻役の束の `Contents/Resources/models`）
        #[arg(long)]
        dest: PathBuf,
        /// 表の reranker の行の ID（省略時は reranker の行の全部。gguf の行は受けない）
        #[arg(long)]
        id: Option<String>,
    },
}

pub fn run(args: Args) -> Result<(), XtaskError> {
    match args.command {
        Command::Pack {
            from,
            out,
            deny_words,
        } => pack::pack(&pack::PackRequest {
            from,
            out,
            deny_words,
        })
        .map(|packed| println!("{}", packed.report())),
        Command::Stage { data, dest, id } => {
            let models = stage::models_for(id.as_deref())?;
            for model in models {
                stage::stage(model, &data, &dest)?;
            }
            Ok(())
        }
    }
}
