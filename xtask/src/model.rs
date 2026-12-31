//! `cargo xtask model`（ADR 0089 §5。レーン C）。ikari-reranker のアーカイブを作る（`pack`）、データの場所から束へ写す
//! （`stage`）。取る（`fetch`）は `cargo xtask data fetch --only reranker` から呼ぶ（入口は `data` のまま）。
//!
//! 契約（ADR 0089 §17 の 0。PR #738）の引数と関数の型のまま、中身を書いた（レーン C）。
//! 判断の置き場所: Rust（`build.sh` と `release.yml` はこれを呼ぶだけ。シェルは判断しない）。
//!
//! 約束（中身を書くレーン C が守る）:
//! - 表は `ikari_resource::MODELS` の 1 つだけ。パス・sha256・大きさ・取得元はそこから読む（ここに書き写さない）
//! - モデルのディレクトリには、表の `files` だけがある（余分なファイルがあれば止める。ADR 0089 §5.2）
//! - `pack` は入力を書き換えない。`stage` は表と照らしてから写し、写した先を書き換えない（ADR 0089 §7）

use std::path::PathBuf;

use crate::XtaskError;

pub(crate) mod audit;
pub(crate) mod fetch;
pub(crate) mod pack;
pub(crate) mod row;
pub(crate) mod stage;
pub(crate) mod sweep;
pub(crate) mod ustar;
pub(crate) mod verify_coreai;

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
        /// 非公開の語の一覧（1 行 1 語。リポジトリの外に置く。ADR 0089 §5.1）。`--no-deny-words` と、どちらか一方が要る
        #[arg(
            long,
            required_unless_present = "no_deny_words",
            conflicts_with = "no_deny_words"
        )]
        deny_words: Option<PathBuf>,
        /// 非公開の語の走査を飛ばす（試験用。公開する tar には使わない）
        #[arg(long)]
        no_deny_words: bool,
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
    /// 学習側の公開用の束（`bundle.json`・`files.tsv`・tar）から、表の製品の reranker の行の値を作る（通信しない。
    /// docs/reranker-release-swap.md）
    Row(row::Args),
    /// Core AI の tar を、檻役と同じ読み手と検査で一時の場所に展開し、表に貼る値を出す（ADR 0091 §6.3 の「表に入れる前の
    /// 確認」の 1。公開した asset を取り直した物に流す。通信しない）
    VerifyCoreai(verify_coreai::Args),
    /// `.aimodelc`・tar・書き出しに、手元のパス・内部の語・非公開の語が（UTF-8・UTF-16 のどれでも）無いことを調べる（ADR 0091 L5）
    AuditStrings(audit::AuditArgs),
    /// 新しいモデルの測定（M6 の掃引、回帰の目印の語、比較の表。ADR 0089 §11。docs/model-sweep.md）
    Sweep(sweep::Args),
}

pub fn run(args: Args) -> Result<(), XtaskError> {
    match args.command {
        Command::Pack {
            from,
            out,
            deny_words,
            no_deny_words: _,
        } => pack::pack(&pack::PackRequest {
            from,
            out,
            // clap が「一覧か --no-deny-words のどちらか」を保証する
            deny: deny_words.map_or(pack::DenyWords::Skip, pack::DenyWords::File),
        })
        .map(|packed| println!("{}", packed.report())),
        Command::Stage { data, dest, id } => {
            let models = stage::models_for(id.as_deref())?;
            for model in models {
                stage::stage(model, &data, &dest)?;
            }
            Ok(())
        }
        Command::Row(args) => row::run(&args),
        Command::VerifyCoreai(args) => verify_coreai::run(&args),
        Command::AuditStrings(args) => audit::run_audit(args),
        Command::Sweep(args) => sweep::run(args),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Debug, Parser)]
    struct Cli {
        #[command(flatten)]
        args: Args,
    }

    fn parse(extra: &[&str]) -> Result<Cli, clap::Error> {
        let mut argv = vec!["x", "pack", "--from", "a", "--out", "b"];
        argv.extend_from_slice(extra);
        Cli::try_parse_from(argv)
    }

    #[test]
    fn pack_needs_a_deny_list_or_an_explicit_skip() {
        assert!(parse(&[]).is_err());
        assert!(parse(&["--deny-words", "w.txt"]).is_ok());
        assert!(parse(&["--no-deny-words"]).is_ok());
        assert!(parse(&["--deny-words", "w.txt", "--no-deny-words"]).is_err());
    }
}
