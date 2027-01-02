//! `ikari-eval` のコマンドラインの定義（clap）。

use std::path::PathBuf;

use clap::builder::{PossibleValuesParser, TypedValueParser};
use clap::{Parser, Subcommand, ValueEnum};
use ikari_eval::EvalConfig;
use ikari_stack::RankerSet;

#[derive(Parser, Debug)]
#[command(
    name = "ikari-eval",
    about = "同音異義語の評価セットを実行してレポートを出す",
    args_conflicts_with_subcommands = true
)]
pub(crate) struct Cli {
    #[command(subcommand)]
    pub(crate) command: Option<Command>,
    #[command(flatten)]
    pub(crate) run: RunArgs,
}

#[derive(Subcommand, Debug)]
pub(crate) enum Command {
    /// 2つの結果（--out-cases の TSV）のケースごとの順位の差分を出す
    Compare { a: PathBuf, b: PathBuf },
    /// 期待値が候補に出ないケースを調べ、--write で tags に `unreachable` を書く
    Reach(ReachArgs),
    /// 文節の区切りの適合率・再現率・F1 と完全一致率（ADR 0006 §7.1-2。segments.tsv）
    Segments(SegmentsArgs),
    /// 目標の表記に届くまでの打鍵数を、今の UI と文節の UI で数える（ADR 0006 §7.1-3）
    Ops(OpsArgs),
    /// 「〜て＋補助の語」の区切りと Space の規則を、届く率・見る量・はみ出しなどで測る（ADR 0096 §6）
    ClauseOps(ClauseOpsArgs),
    /// 再変換で推定した読みの一致率（既存のセットの表記と読みの組。ADR 0006 §7.1-5）
    Reading(ReadingArgs),
    /// 強制アラインメント: 読みと正解の表記から、正解に一致するラティスの最良の経路と 1 位の内訳を JSON Lines で出す
    Align(AlignArgs),
    /// 書き戻しのキー（reading, surface, left_id, right_id, pos_id）をシステム辞書の行に解決し、JSON Lines で出す
    ResolveKeys(ResolveKeysArgs),
    /// 打鍵の間隔と Space までの間を再生して、LM が付く率を測る（ADR 0065 §3.4。実時間で流れる）
    Replay(ReplayArgs),
    /// 学習の上限での刈り込みが、先に学習した項目をどれだけ残すかを測る（評価専用。LM なし。実機の学習は使わない）
    Retention(Box<RetentionArgs>),
}

#[derive(clap::Args, Debug)]
pub(crate) struct RetentionArgs {
    /// 構成（`--ranker` は無視して full にする。学習が要るため）
    #[command(flatten)]
    pub(crate) engine: EngineArgs,
    /// 確定の流れに使う評価セット（複数可。順に並べて使う）
    #[arg(long = "set", default_values = ["eval/sets/homophones-ext.tsv", "eval/sets/hiragana.tsv"])]
    pub(crate) sets: Vec<PathBuf>,
    /// ターゲット（最初に学習する項目）の数
    #[arg(long, default_value_t = 40)]
    pub(crate) targets: usize,
    /// 行数の上限（カンマ区切り。`max` は刈らない基準）
    #[arg(long, value_delimiter = ',', default_values = ["max", "20000", "10000", "5000", "2000", "1000", "500"])]
    pub(crate) caps: Vec<String>,
    /// ターゲットのあとの確定の回数 K（カンマ区切り）
    #[arg(long, value_delimiter = ',', default_values_t = [50usize, 100, 200, 400, 800])]
    pub(crate) ks: Vec<usize>,
    /// 1 日あたりの確定の回数。学習の日の起点は今日の 60 日前なので、`--ks` の最大 K が
    /// 60 × この値を超えると今日を越える（その場合はエラーで止める）
    #[arg(long, default_value_t = 50)]
    pub(crate) commits_per_day: usize,
    /// 何回の確定ごとに保存するか
    #[arg(long, default_value_t = 10)]
    pub(crate) save_every: usize,
    #[arg(long, default_value_t = 50)]
    pub(crate) max_rank: usize,
    /// 刈る順の案（カンマ区切り。current = 現行、c = Unconditional を最後、c2 = c + count の大きい行を後）。先頭を比較の基準にする
    #[arg(long, value_delimiter = ',', default_values = ["current", "c", "c2"])]
    pub(crate) orders: Vec<String>,
    /// 文脈つきの組（同じ読みで文脈によって正解が違う 2 項目）の数
    #[arg(long, default_value_t = 20)]
    pub(crate) pairs: usize,
    /// 刈る順の名前の後ろに `+d` を付けると、案 D（1 位のままの確定では Bag の行を作らない）を足す（例: `c+d`）。
    /// 上限を超えたとき、上限の何 % まで刈るか（カンマ区切りで掃引。100 なら上限ちょうどまで。製品の暫定値は 95）
    #[arg(long, value_delimiter = ',', default_values_t = [100usize])]
    pub(crate) floor_percent: Vec<usize>,
    /// 保存時のバイト上限（掃引はしない。省略すると製品の値のまま）
    #[arg(long)]
    pub(crate) max_bytes: Option<usize>,
    /// 詰め物の元。`real` = 評価セットの項目（短い左文脈のまま）、`long` = 項目をつないで左文脈を長くしたもの
    /// （実機に近い 1 確定の行数）、`synth` = 辞書を通さない人工の確定（20 万行まで届く量を作れる）
    #[arg(long, value_parser = ["real", "long", "synth"], default_value = "real")]
    pub(crate) fillers: String,
    /// `long` の左文脈の文字数（最大 2000。エンジンの上限）
    #[arg(long, default_value_t = 1500)]
    pub(crate) long_context_chars: usize,
    /// `synth` の文脈ありの確定の内容語の数（カンマ区切りで掃引。Bag の行の数。エンジンは最大 20）
    #[arg(long, value_delimiter = ',', default_values_t = [10usize])]
    pub(crate) content_words: Vec<usize>,
    /// `synth` の、文脈なしの確定（Unconditional の行だけ）の割合（%）
    #[arg(long, default_value_t = 40)]
    pub(crate) synth_noctx_percent: u64,
    /// `synth` の 1 確定が作る `word` のセグメントの数
    #[arg(long, default_value_t = 2)]
    pub(crate) synth_words: usize,
    /// `synth` の読みの種類の数（小さいほど同じ行に重なる）
    #[arg(long, default_value_t = 50_000)]
    pub(crate) synth_readings: u64,
    /// `synth` の文脈の内容語の語彙の大きさ
    #[arg(long, default_value_t = 5_000)]
    pub(crate) synth_vocab: u64,
    /// `synth` の、1 位以外を選んだ確定（明示）の割合（%）
    #[arg(long, default_value_t = 20)]
    pub(crate) synth_explicit_percent: u64,
    /// `synth` の乱数の種
    #[arg(long, default_value_t = 1)]
    pub(crate) synth_seed: u64,
    /// 害の確認用の項目（学習なしで 1 位）の数
    #[arg(long, default_value_t = 100)]
    pub(crate) probes: usize,
    /// 崩れた組の一覧を、上限・K ごとに何件まで出すか
    #[arg(long, default_value_t = 5)]
    pub(crate) list_limit: usize,
}

#[derive(clap::Args, Debug)]
pub(crate) struct AlignArgs {
    #[command(flatten)]
    pub(crate) engine: EngineArgs,
    /// 入力の TSV（ヘッダ行あり。`#` 始まりはコメント）。列: id, left, reading, right, gold。
    /// right は 1 段目のコストに効かないので読むだけで使わない
    #[arg(long)]
    pub(crate) tsv: PathBuf,
    /// 辞書を作り直さずに、行ごとの総額（cost + penalty）を上書きして align する TSV（ヘッダ行あり）。
    /// 列: reading, surface, left_id, right_id, pos_id, target_total。解決できない・曖昧・範囲外・除外済みは行番号つきで止める
    #[arg(long)]
    pub(crate) overrides: Option<PathBuf>,
    /// 各行に `elapsed_ns`（`Converter::align` 1 回の壁時計。ナノ秒）、メタ行に `"timing": true` を足す。
    /// elapsed は align 全体（ラティス構築・analyze・top1 の A*・gold と competitor の DP。gold がラティスにないときは通常変換がもう 1 回入る）の合計なので、status 別に集計する。
    /// 壁時計なので最初の数件（mmap のページフォルト）は捨てる。並列は TSV を分けた複数プロセスで測る
    #[arg(long)]
    pub(crate) timing: bool,
}

#[derive(clap::Args, Debug)]
pub(crate) struct ResolveKeysArgs {
    #[command(flatten)]
    pub(crate) engine: EngineArgs,
    /// 入力の TSV（ヘッダ行あり。`#` 始まりはコメント）。列: reading, surface, left_id, right_id, pos_id
    #[arg(long)]
    pub(crate) tsv: PathBuf,
}

#[derive(clap::Args, Debug)]
pub(crate) struct ReplayArgs {
    /// 辞書ディレクトリ。省略時は $IKARI_DICT_DIR、なければ ./data/build/dict
    #[arg(long)]
    pub(crate) dict: Option<PathBuf>,
    /// 評価セット（TSV）。各行の読みを 1 文字ずつ Prefetch して Convert する
    #[arg(long, default_value = "eval/sets/homophones-ext.tsv")]
    pub(crate) set: PathBuf,
    /// split 列で絞る
    #[arg(long, value_enum, default_value = "all")]
    pub(crate) split: SplitArg,
    /// zenz の GGUF
    #[arg(long)]
    pub(crate) lm: PathBuf,
    /// LM を別プロセスで動かす（`ikari-lm-host` の実行ファイル）。省略時は同じプロセス（feature lm が要る）
    #[arg(long)]
    pub(crate) lm_host: Option<PathBuf>,
    /// 人工の遅延は、ここに `lm.debug_infer_scale`（倍率 k）と `lm.debug_infer_extra_ms`（固定 d ms）を書く
    /// （ikari-lm の feature dev-knobs。製品には入らない）
    #[arg(long)]
    pub(crate) ranker_config: Option<PathBuf>,
    /// LM の締め切り（ms）。省略時は設定の既定（engine.lm_deadline_ms の既定）
    #[arg(long)]
    pub(crate) lm_deadline_ms: Option<u64>,
    /// 乱数の種（結果に書く）
    #[arg(long, default_value_t = ikari_eval::replay::DEFAULT_SEED)]
    pub(crate) replay_seed: u64,
    /// 再生する行数の上限（種で決まった行を、元の並びで）。省略時は全行。1 行あたり約 2〜3 秒かかる
    #[arg(long)]
    pub(crate) replay_limit: Option<usize>,
    /// 行と行の間の静まり（ms）。前の行の古い推論を持ち越さないため
    #[arg(long, default_value_t = ikari_eval::replay::DEFAULT_SETTLE_MS)]
    pub(crate) replay_settle_ms: u64,
    /// 打鍵の間隔と Space までの間の分位数の表（TSV）。省略時は同梱の eval/data/replay-quantiles.tsv
    #[arg(long)]
    pub(crate) replay_quantiles: Option<PathBuf>,
    /// 行ごとの結果を TSV で書き出すパス
    #[arg(long)]
    pub(crate) out_cases: Option<PathBuf>,
    /// 2 文節以上の変換で、Convert の返事からこの時間（ms）のあとに → と Shift+← を送り、所要を測る。
    /// engine.log を一時ディレクトリに書き、先行計算と文節の先読みの所要も表に足す（#751、#753）
    #[arg(long)]
    pub(crate) replay_segment_ops_ms: Option<u64>,
    /// エンジンの engine.log を、終了時にこのパスへ写す（`convert` と `dict_rewarm` の `majflt` を見るため。#808）。
    /// 写すのは今のファイルだけ（4 MB を超えるか日付が変わると回るので、再生はその前に終える）
    #[arg(long)]
    pub(crate) replay_engine_log: Option<PathBuf>,
    /// 送る文節の操作: nav（→ のあと Shift+←）、resize（Shift+← だけ）、commit（Enter だけ。学習は一時ディレクトリの中）、
    /// pages（文節 1 以降の 1 ページ目を順に開く。`--out-cases` の候補の順の比較用）
    #[arg(long, default_value = "nav", value_parser = parse_seg_op)]
    pub(crate) replay_segment_op: ikari_eval::replay::SegOpKind,
}

fn parse_seg_op(value: &str) -> Result<ikari_eval::replay::SegOpKind, String> {
    ikari_eval::replay::SegOpKind::parse(value)
        .ok_or_else(|| "expected nav, resize, commit or pages".to_owned())
}

#[derive(clap::Args, Debug)]
pub(crate) struct ReadingArgs {
    #[command(flatten)]
    pub(crate) engine: EngineArgs,
    /// 評価セット（TSV、複数可）。省略時は既存の 4 セット
    #[arg(long = "set")]
    pub(crate) sets: Vec<PathBuf>,
    /// split 列で絞る。split 列のないケースはどれにも含める
    #[arg(long, value_enum, default_value = "all")]
    pub(crate) split: SplitArg,
    /// 一致しなかった組を先頭からこの件数まで表に出す
    #[arg(long, default_value_t = 30)]
    pub(crate) list: usize,
}

#[derive(clap::Args, Debug)]
pub(crate) struct ClauseOpsArgs {
    #[command(flatten)]
    pub(crate) engine: EngineArgs,
    /// 評価セット（te-aux.tsv の形式）
    #[arg(long, default_value = "eval/sets/te-aux.tsv")]
    pub(crate) set: PathBuf,
    /// 1 目標 1 行の結果を TSV に保存する（あとで --baseline に渡せる）
    #[arg(long)]
    pub(crate) rows_out: Option<PathBuf>,
    /// 前の結果（--rows-out の TSV）。打鍵数の増減を比べる
    #[arg(long)]
    pub(crate) baseline: Option<PathBuf>,
}

#[derive(clap::Args, Debug)]
pub(crate) struct OpsArgs {
    #[command(flatten)]
    pub(crate) engine: EngineArgs,
    /// 評価セット（TSV）。expected_segments 列があれば segments.tsv の形式（target を目標にする）、
    /// なければ既存のセット（expected の別解のどれかを目標にする）
    #[arg(long, default_value = "eval/sets/segments.tsv")]
    pub(crate) set: PathBuf,
    /// split 列で絞る。split 列のないケースはどれにも含める
    #[arg(long, value_enum, default_value = "all")]
    pub(crate) split: SplitArg,
    /// 各文節でこの順位までの候補を使う
    #[arg(long, default_value_t = 50)]
    pub(crate) max_rank: usize,
    /// 候補ウィンドウの 1 ページの候補数（番号キーの数）
    #[arg(long, default_value_t = 9)]
    pub(crate) page_size: usize,
    /// 文節の UI の探索の打鍵数の上限
    #[arg(long, default_value_t = 40)]
    pub(crate) max_keys: usize,
    /// 文節の UI のほうが打鍵が多い（または届かない）ケースがあれば終了コード 1
    #[arg(long)]
    pub(crate) fail_on_worse: bool,
}

/// 構成を選ぶフラグ（`RunArgs` と同じ意味。文節の評価の subcommand が共有する）
#[derive(clap::Args, Debug)]
pub(crate) struct EngineArgs {
    /// 辞書ディレクトリ。省略時は $IKARI_DICT_DIR、なければ ./data/build/dict
    #[arg(long)]
    pub(crate) dict: Option<PathBuf>,
    /// 再現性のため、既定は cost（LM なし）
    #[arg(long, value_parser = ranker_value_parser(), default_value = RankerSet::Cost.as_str())]
    pub(crate) ranker: RankerSet,
    /// 文脈の解析をしない（BOS を固定する）。full のとき
    #[arg(long)]
    pub(crate) no_analyzer: bool,
    /// vectors.bin（省略時は <dict>/vectors.bin があれば使う）
    #[arg(long)]
    pub(crate) vectors: Option<PathBuf>,
    /// Ranker の重みの上書き（key=value の行）
    #[arg(long)]
    pub(crate) ranker_config: Option<PathBuf>,
    /// LM のモデル: ikari-reranker のモデルのディレクトリ（feature lm-reranker、macOS）か、zenz の GGUF（feature
    /// lm-zenz だけ）。付けると LM つきの数値になる（参考）
    #[arg(long)]
    pub(crate) lm: Option<PathBuf>,
    /// LM を別プロセスで動かす（`ikari-lm-host` の実行ファイル。製品のエンジンと同じ経路。ADR 0060 Q4）。
    /// 付けなければ同じプロセス（feature lm が要る）
    #[arg(long, requires = "lm")]
    pub(crate) lm_host: Option<PathBuf>,
    /// LM の計算の装置（neural-engine / gpu / cpu）。省略時は ikari-reranker は neural-engine、zenz は gpu
    #[arg(long, requires = "lm", value_parser = parse_compute)]
    pub(crate) compute: Option<ikari_stack::lm_cage::ComputeUnits>,
    /// LM の待ち時間の上限（ms）
    #[arg(long)]
    pub(crate) lm_budget_ms: Option<u64>,
    /// 変換 1 回の LM の締め切り（ms）。省略時は `ConvertOptions.lm_budget`
    #[arg(long)]
    pub(crate) lm_deadline_ms: Option<u64>,
    /// 学習ストアの置き場所。省略時は一時ディレクトリ（利用者のデータを評価に混ぜない）。
    /// 指定したディレクトリに user_dict.tsv があれば、ユーザー辞書として重ねる
    #[arg(long)]
    pub(crate) user_dir: Option<PathBuf>,
    /// 同梱の語彙集（IT）を重ねない（比較用。既定は重ねる。エンジンと同じ構成）
    #[arg(long)]
    pub(crate) no_packs: bool,
    /// 住所 ↔ 郵便番号の表（postal.tsv）。既定は `<dict>/postal.tsv`（なければ郵便番号の候補は出ない。ADR 0032）
    #[arg(long)]
    pub(crate) postal: Option<PathBuf>,
}

#[derive(clap::Args, Debug)]
pub(crate) struct SegmentsArgs {
    #[command(flatten)]
    pub(crate) engine: EngineArgs,
    /// 文節の評価セット（TSV）
    #[arg(long, default_value = "eval/sets/segments.tsv")]
    pub(crate) set: PathBuf,
    /// split 列で絞る
    #[arg(long, value_enum, default_value = "all")]
    pub(crate) split: SplitArg,
}

#[derive(clap::Args, Debug)]
pub(crate) struct ReachArgs {
    /// 評価セット（TSV。tags 列が必要）
    #[arg(long)]
    pub(crate) set: PathBuf,
    #[arg(long)]
    pub(crate) dict: Option<PathBuf>,
    /// この順位までに出なければ候補にないとみなす
    #[arg(long, default_value_t = EvalConfig::default().max_rank)]
    pub(crate) max_rank: usize,
    /// 評価セットのファイルに `unreachable` の印を書き込む
    #[arg(long)]
    pub(crate) write: bool,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub(crate) enum SetFormat {
    /// ikari-eval の TSV
    Ikari,
    /// AJIMEE-Bench の JSON（eval/scripts/fetch_ajimee.sh で取得）
    Ajimee,
}

/// `--carry-joint` の値（`ikari_core::CarryJoint` に対応）
#[derive(Clone, Copy, Debug, ValueEnum)]
pub(crate) enum CarryJointArg {
    None,
    Period,
    Newline,
}

impl From<ikari_core::CarryJoint> for CarryJointArg {
    fn from(j: ikari_core::CarryJoint) -> Self {
        match j {
            ikari_core::CarryJoint::None => Self::None,
            ikari_core::CarryJoint::Period => Self::Period,
            ikari_core::CarryJoint::Newline => Self::Newline,
        }
    }
}

impl RunArgs {
    /// `--carry-fill`・`--carry-joint` から作る組み立ての値
    pub(crate) fn carry_params(&self) -> ikari_core::CarryParams {
        ikari_core::CarryParams {
            fill_chars: self.carry_fill,
            joint: match self.carry_joint {
                CarryJointArg::None => ikari_core::CarryJoint::None,
                CarryJointArg::Period => ikari_core::CarryJoint::Period,
                CarryJointArg::Newline => ikari_core::CarryJoint::Newline,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub(crate) enum SplitArg {
    Dev,
    Test,
    All,
}

/// `--ranker` の値の解釈（候補の表示は `RankerSet::ALL` から作る）
fn ranker_value_parser() -> impl TypedValueParser<Value = RankerSet> {
    PossibleValuesParser::new(RankerSet::ALL.map(RankerSet::as_str)).map(|s| {
        RankerSet::parse(&s).expect("PossibleValuesParser only passes names of RankerSet::ALL")
    })
}

#[derive(clap::Args, Debug)]
pub(crate) struct RunArgs {
    /// 辞書ディレクトリ（grammar.bin と system.dict）。省略時は $IKARI_DICT_DIR、なければ ./data/build/dict
    #[arg(long)]
    pub(crate) dict: Option<PathBuf>,
    /// 評価セット。省略時は eval/sets/homophones.tsv（--set-format ajimee なら data/raw/ajimee/evaluation_items.json）
    #[arg(long)]
    pub(crate) set: Option<PathBuf>,
    /// 評価セットの形式
    #[arg(long, value_enum, default_value = "ikari")]
    pub(crate) set_format: SetFormat,
    /// split 列で絞る。split 列のないケースはどれにも含める
    #[arg(long, value_enum, default_value = "all")]
    pub(crate) split: SplitArg,
    /// `unreachable` の印があるケースも評価する
    #[arg(long)]
    pub(crate) include_unreachable: bool,
    /// ケースごとの warm 計測の繰り返し回数
    #[arg(long, default_value_t = EvalConfig::default().repeat)]
    pub(crate) repeat: usize,
    /// この順位まで正解を探す
    #[arg(long, default_value_t = EvalConfig::default().max_rank)]
    pub(crate) max_rank: usize,
    /// ケース別の結果を TSV で書き出すパス
    #[arg(long)]
    pub(crate) out_cases: Option<PathBuf>,
    /// 全体の1位正解率（0..1）がこれを下回れば終了コード 1
    #[arg(long)]
    pub(crate) min_top1: Option<String>,
    /// 基準の結果（--out-cases の TSV）。基準で1位だったケースが1位でなくなれば、その一覧を出す
    #[arg(long)]
    pub(crate) baseline: Option<PathBuf>,
    /// --baseline との比較で回帰があれば終了コード 1
    #[arg(long, requires = "baseline")]
    pub(crate) fail_on_regression: bool,
    /// profile 列のあるケースをプロファイルの有無の両方で実行して差分を出す。否定・文法ケースが下がれば終了コード 1
    #[arg(long)]
    pub(crate) profile_ab: bool,
    /// 学習のシナリオ（TSV: step, context, reading, surface）。一時的なユーザーディレクトリで実行する
    #[arg(long)]
    pub(crate) scenario: Option<PathBuf>,
    /// 学習の行数の上限を替える（評価専用。製品は 20 万行固定）。`save` の step で刈り込みが走る。シナリオだけに効く
    #[arg(long)]
    pub(crate) learning_max_rows: Option<usize>,
    /// 学習の back-off が終わる重なりの量（ADR 0098 §3.3 の M）を替える（評価専用。製品は固定）。
    /// 0 なら、文脈の記録が 1 つでもあればすぐ終わる以前の動き。既定は 1.0（2026-12-30 決定）。`--ranker full` のときだけ効く
    #[arg(long, value_parser = parse_backoff_m)]
    pub(crate) learning_backoff_m: Option<f32>,
    /// 取り込んだ文章の評価用 2 割から作ったケースを評価する（ユーザーディレクトリ）。--set の代わりになる
    #[arg(long)]
    pub(crate) ingest_holdout: Option<PathBuf>,
    /// 辞書の語の一覧（dict-builder の `--mark-list-out` が書く TSV）。候補に NEW_WORD・TOWN・FREQUENT_COMPOUND の印を付ける
    /// （開発用。ADR 0090 段 2b）。印を見て動くのは LM（`--ranker-config` の `lm.marked_cap_marks`）。付けなければ今と同じ
    #[arg(long)]
    pub(crate) mark_list: Option<PathBuf>,
    /// `--mark-list` の印の付け方。single = 候補が辞書の 1 語だけのとき、any = どれか 1 語が当たれば
    /// （TOWN は any でも 1 語の候補にだけ付ける）
    #[arg(long, value_parser = ["single", "any"], default_value = "single", requires = "mark_list")]
    pub(crate) mark_mode: String,

    // --- 構成を変えるフラグ（ikari と同じ意味）
    /// cost = 単語と連接のコストだけ（フェーズ0の構成 R0）、analyzer = R1（解析器と Rewriter）、doc = R2、topic = R3（vectors が要る）、
    /// full = 学習とプロファイルを含むすべて。
    /// 比較実験が主なので、既定は cost（構成はレポートに書く）
    #[arg(long, value_parser = ranker_value_parser(), default_value = RankerSet::Cost.as_str())]
    pub(crate) ranker: RankerSet,
    /// 文脈の解析をしない（BOS を固定する）。full のとき
    #[arg(long)]
    pub(crate) no_analyzer: bool,
    /// vectors.bin（省略時は <dict>/vectors.bin があれば使う）
    #[arg(long)]
    pub(crate) vectors: Option<PathBuf>,
    /// プロファイル: none = 使わない、名前 = 全ケースにそのプリセットを使う。省略時はケースの profile 列（full のとき）
    #[arg(long)]
    pub(crate) profile: Option<String>,
    /// Ranker の重みの上書き（key=value の行。lm.alpha など）
    #[arg(long)]
    pub(crate) ranker_config: Option<PathBuf>,
    /// zenz の GGUF（feature lm が要る）
    #[arg(long)]
    pub(crate) lm: Option<PathBuf>,
    /// LM を別プロセスで動かす（`ikari-lm-host` の実行ファイル。製品のエンジンと同じ経路。ADR 0060 Q4）。
    /// 付けなければ同じプロセス（feature lm が要る）
    #[arg(long, requires = "lm")]
    pub(crate) lm_host: Option<PathBuf>,
    /// LM の計算の装置（neural-engine / gpu / cpu）。省略時は ikari-reranker は neural-engine、zenz は gpu
    #[arg(long, requires = "lm", value_parser = parse_compute)]
    pub(crate) compute: Option<ikari_stack::lm_cage::ComputeUnits>,
    /// LM の待ち時間の上限（ms）。省略時は LmRankerConfig の既定（300ms）。実際の待ちは変換1回の締め切りで決まる
    #[arg(long)]
    pub(crate) lm_budget_ms: Option<u64>,
    /// 変換1回の締め切り（ms）。先行計算が済んでいる状況（エンジンの Prefetch は最大 300ms）の再現用。
    /// 省略時は `ConvertOptions.lm_budget`（max(30ms, 6ms×読みの文字数)、上限 300ms）
    #[arg(long)]
    pub(crate) lm_deadline_ms: Option<u64>,
    /// 確信ありとする、1位と2位の score の差のしきい値（#787）。省略時はエンジンと同じ値
    /// （`--lm` なしは `CONFIDENT_GAP_WITHOUT_LM`、あり（`--lm` 付き）は `CONFIDENT_GAP_WITH_LM`）
    #[arg(long)]
    pub(crate) confident_gap: Option<i32>,
    /// 左文脈の目標の長さ（文字数。ADR 0046 の `carry_fill_chars`）。0 なら履歴を足さない。
    /// 既定は `CarryParams::DEFAULT`（engine と同じ。ADR 0049）。
    /// `field` 列のあるセットとシナリオにだけ効く
    #[arg(long, default_value_t = ikari_core::CarryParams::DEFAULT.fill_chars)]
    pub(crate) carry_fill: usize,
    /// 足した履歴と入力欄の左のあいだの区切り（ADR 0046 の `carry_joint`）
    /// 既定は `CarryParams::DEFAULT`
    #[arg(long, value_enum, default_value_t = CarryJointArg::from(ikari_core::CarryParams::DEFAULT.joint))]
    pub(crate) carry_joint: CarryJointArg,
    /// 学習ストアの置き場所。省略時は一時ディレクトリ（利用者のデータを評価に混ぜない）。
    /// 指定したディレクトリに user_dict.tsv があれば、ユーザー辞書として重ねる
    #[arg(long)]
    pub(crate) user_dir: Option<PathBuf>,
    /// 同梱の語彙集（IT）を重ねない（比較用。既定は重ねる。エンジンと同じ構成）
    #[arg(long)]
    pub(crate) no_packs: bool,
    /// 住所 ↔ 郵便番号の表（postal.tsv）。既定は `<dict>/postal.tsv`（なければ郵便番号の候補は出ない。ADR 0032）
    #[arg(long)]
    pub(crate) postal: Option<PathBuf>,
}

/// `--learning-backoff-m` の値（0 以上の有限の数）
fn parse_backoff_m(value: &str) -> Result<f32, String> {
    value
        .parse::<f32>()
        .ok()
        .filter(|m| m.is_finite() && *m >= 0.0)
        .ok_or_else(|| "expected a finite number, 0 or greater".to_owned())
}

/// `--compute` の値（`neural-engine` / `gpu` / `cpu`）
fn parse_compute(value: &str) -> Result<ikari_stack::lm_cage::ComputeUnits, String> {
    ikari_stack::lm_cage::ComputeUnits::from_word(value)
        .ok_or_else(|| "expected neural-engine, gpu or cpu".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn carry_params_default_follows_core_default() {
        let cli = Cli::try_parse_from(["ikari-eval"]).expect("no flags parse");
        assert_eq!(cli.run.carry_params(), ikari_core::CarryParams::DEFAULT);
    }

    #[test]
    fn learning_backoff_m_rejects_negative_and_non_finite_values() {
        let parse = |v: &str| {
            Cli::try_parse_from(["ikari-eval".to_owned(), format!("--learning-backoff-m={v}")])
                .map(|c| c.run.learning_backoff_m)
        };
        assert_eq!(parse("0").expect("zero"), Some(0.0));
        assert_eq!(parse("1.7").expect("positive"), Some(1.7));
        for bad in ["-1", "NaN", "inf", "x"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn carry_fill_zero_means_no_carry() {
        let cli = Cli::try_parse_from(["ikari-eval", "--carry-fill", "0"]).expect("parse");
        assert_eq!(cli.run.carry_params().fill_chars, 0);
    }
}
