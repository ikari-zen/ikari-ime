//! `cargo xtask model sweep`（issue #757。ADR 0089 §11 の M6）。新しい LM モデルの測定を 1 コマンドにする。
//!
//! LM なしの基準（`nolm`）と、構成（`lm.alpha` × `lm.max_total`）ごとに、`eval/sets` の全セット（segments を除く）を
//! `ikari-eval --ranker full --out-cases` で測り、セットごとの 1 位の数を `summary.tsv` に、比較を Markdown に出す。
//! 手書きシェルの掃引（2026-12-24）と同じ引数・同じ集計。学習は使わない（`ikari-eval` は一時の学習ストア）。
//! ユーザーデータには触れない（`ikari-eval` は一時の学習ストアを使う）。
//! 判断の置き場所: Rust（OS に依存しない）。モデルの名前は引数の `--model-dir` だけで、モデルごとの分岐は持たない。
//!
//! 出力の配置（`--out <dir>`）: `res/<構成>/<セット>.tsv`（ケース別。`.done` が終わりの印）、`conf/<構成>.conf`、
//! `summary.tsv`、`report.md`。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::XtaskError;
use crate::data::run::repo_root;

/// LM なしの基準の名前（`--lm` を付けない `--ranker full`）
const BASELINE: &str = "nolm";
const SETS_DIR: &str = "eval/sets";
/// 文節の評価は別の道具で測る（掃引の対象外）
const EXCLUDED_SET: &str = "segments";
const CARRY_PREFIX: &str = "carry-";
const DEFAULT_PROBE_FILE: &str = "eval/probes/regression-words.tsv";
const DEFAULT_DICT: &str = "data/build/dict";
const DEFAULT_COMPUTE: &str = "neural-engine";
/// 製品の締め切り（ADR 0089 §11 の掃引と同じ）
const LM_BUDGET_MS: &str = "2000";
const LM_DEADLINE_MS: &str = "2000";
/// probe は何位まで見るか
const PROBE_ID_PREFIX: &str = "p";
/// probe のセットの kind（評価の種別。順位だけ見る）
const PROBE_KIND: &str = "守る";
const WORST_SETS_SHOWN: usize = 6;
const DONE_EXT: &str = "done";
const SUMMARY_HEADER: &str = "config\tset\tn\ttop1\tdev_n\tdev_top1\ttest_n\ttest_top1";
/// `--out-cases` の列（id kind context reading expected top1 rank cold_ms warm_p99_ms tags split）の位置
const COL_RANK: usize = 6;
const COL_SPLIT: usize = 10;
const SPLIT_DEV: &str = "dev";
const SPLIT_TEST: &str = "test";
const NOT_FOUND: &str = "圏外";
/// 既定の構成（`lm.alpha`, `lm.max_total`）。2026-12-24 の掃引と同じ
const DEFAULT_CONFIGS: &str = "a=1.0,t=6000;a=1.5,t=6000;a=2.0,t=6000;a=3.0,t=6000;a=4.0,t=6000;\
     a=2.0,t=12000;a=3.0,t=12000;a=2.0,t=24000;a=3.0,t=24000";

/// 新しい LM モデルの測定（M6 の掃引）
#[derive(Debug, clap::Args)]
pub struct Args {
    /// モデルのディレクトリ（ikari-reranker。`ikari-eval --lm` にそのまま渡す）
    #[arg(long)]
    model_dir: PathBuf,
    /// 結果を置くディレクトリ（途中で止めても、同じ指定で再開できる）
    #[arg(long)]
    out: PathBuf,
    /// 構成の一覧。`a=2.0,t=6000;a=3.0,t=12000` の形（a は lm.alpha、t は lm.max_total）。省略時は 2026-12-24 の掃引と同じ
    #[arg(long, default_value = DEFAULT_CONFIGS)]
    configs: String,
    /// carry-* のセット（1 セット約 7 分）を測らない
    #[arg(long)]
    skip_carry: bool,
    /// 測るセットを絞る（カンマ区切り。拡張子なし。省略時は segments 以外の全部）
    #[arg(long, value_delimiter = ',')]
    sets: Vec<String>,
    /// LM の計算の装置（neural-engine / gpu / cpu。`--compute` にそのまま渡す）
    #[arg(long, default_value = DEFAULT_COMPUTE)]
    compute: String,
    /// 辞書ディレクトリ（省略時は ./data/build/dict）
    #[arg(long)]
    dict: Option<PathBuf>,
    /// 回帰の目印の語のファイル（TSV。列: 名前、左文脈、読み、期待）。値を省略すると eval/probes/regression-words.tsv。
    /// 付けると、各構成で期待の順位を表に出す（`ikari-eval` に probe のセットを渡して測る。セットの測定と同じ締め切り）
    #[arg(long, num_args = 0..=1, default_missing_value = DEFAULT_PROBE_FILE)]
    probe_file: Option<PathBuf>,
    /// 測らず、あるぶんの結果から表だけ作り直す
    #[arg(long)]
    report_only: bool,
}

/// 構成 1 つ（`lm.alpha` と `lm.max_total`。文字列のまま持ち、名前と設定ファイルに同じ書式で出す）
#[derive(Debug, Clone, PartialEq, Eq)]
struct Config {
    alpha: String,
    max_total: String,
}

impl Config {
    fn name(&self) -> String {
        format!("a{}_t{}", self.alpha, self.max_total)
    }

    /// `--ranker-config` のファイルの中身
    fn ranker_config(&self) -> String {
        format!("lm.alpha={}\nlm.max_total={}\n", self.alpha, self.max_total)
    }
}

/// `a=2.0,t=6000;a=3.0,t=12000` を読む。
fn parse_configs(text: &str) -> Result<Vec<Config>, XtaskError> {
    let mut configs: Vec<Config> = Vec::new();
    for entry in text.split(';').map(str::trim).filter(|e| !e.is_empty()) {
        let mut alpha = None;
        let mut max_total = None;
        for pair in entry.split(',') {
            let (key, value) = pair.split_once('=').ok_or_else(|| {
                XtaskError(format!("構成の書き方が違います: {pair}（a=2.0,t=6000）"))
            })?;
            let (key, value) = (key.trim(), value.trim());
            let valid = !value.is_empty() && value.parse::<f64>().is_ok_and(f64::is_finite);
            if !valid {
                return Err(XtaskError(format!("構成の値が数ではありません: {pair}")));
            }
            match key {
                "a" => alpha = Some(value.to_owned()),
                "t" => max_total = Some(value.to_owned()),
                other => return Err(XtaskError(format!("構成のキーは a か t だけです: {other}"))),
            }
        }
        let config = Config {
            alpha: alpha.ok_or_else(|| XtaskError(format!("構成に a がありません: {entry}")))?,
            max_total: max_total
                .ok_or_else(|| XtaskError(format!("構成に t がありません: {entry}")))?,
        };
        if configs.contains(&config) {
            return Err(XtaskError(format!("構成が重なっています: {entry}")));
        }
        configs.push(config);
    }
    if configs.is_empty() {
        return Err(XtaskError("構成が空です".to_owned()));
    }
    Ok(configs)
}

/// セット 1 つの 1 位の数
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Tally {
    n: u32,
    top1: u32,
    dev_n: u32,
    dev_top1: u32,
    test_n: u32,
    test_top1: u32,
}

/// `--out-cases` の TSV（1 行目はヘッダ）から 1 位の数を数える。7 列目 rank が 1 なら 1 位、11 列目 split で dev・test に分ける。
fn tally(cases_tsv: &str) -> Tally {
    let mut t = Tally::default();
    for line in cases_tsv.lines().skip(1) {
        let fields: Vec<&str> = line.split('\t').collect();
        let top = fields.get(COL_RANK).is_some_and(|r| *r == "1");
        t.n += 1;
        t.top1 += u32::from(top);
        match fields.get(COL_SPLIT).copied() {
            Some(SPLIT_DEV) => {
                t.dev_n += 1;
                t.dev_top1 += u32::from(top);
            }
            Some(SPLIT_TEST) => {
                t.test_n += 1;
                t.test_top1 += u32::from(top);
            }
            _ => {}
        }
    }
    t
}

fn summary_line(config: &str, set: &str, t: &Tally) -> String {
    format!(
        "{config}\t{set}\t{}\t{}\t{}\t{}\t{}\t{}",
        t.n, t.top1, t.dev_n, t.dev_top1, t.test_n, t.test_top1
    )
}

/// 構成 → セット → 数
type Results = BTreeMap<String, BTreeMap<String, Tally>>;

/// 比べる表。構成は与えた順、セットは全構成に共通のものだけで比べる。
#[derive(Debug, PartialEq, Eq)]
struct Comparison {
    /// 共通のセット（名前順）
    common: Vec<String>,
    rows: Vec<ComparisonRow>,
    /// 結果が 1 つもなく、比べから外した構成
    empty: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
struct ComparisonRow {
    config: String,
    total: Tally,
    /// 基準との差（1 位の数。全体）
    diff: i64,
    dev_diff: i64,
    test_diff: i64,
    /// セットごとの差の、正の合計と負の合計（絶対値）
    improved: u32,
    worsened: u32,
    /// 悪化の大きいセット（セット名、差。大きい順、同じなら名前順）
    worst: Vec<(String, i64)>,
}

fn compare(order: &[String], results: &Results) -> Comparison {
    let (present, empty): (Vec<&String>, Vec<&String>) = order
        .iter()
        .partition(|c| results.get(*c).is_some_and(|m| !m.is_empty()));
    let mut common: Option<BTreeSet<&String>> = None;
    for config in &present {
        let sets: BTreeSet<&String> = results[*config].keys().collect();
        common = Some(match common {
            None => sets,
            Some(c) => c.intersection(&sets).copied().collect(),
        });
    }
    let common: Vec<String> = common.unwrap_or_default().into_iter().cloned().collect();
    let baseline = results.get(BASELINE);
    let sum = |config: &str| {
        let mut total = Tally::default();
        for set in &common {
            if let Some(t) = results.get(config).and_then(|m| m.get(set)) {
                total.n += t.n;
                total.top1 += t.top1;
                total.dev_n += t.dev_n;
                total.dev_top1 += t.dev_top1;
                total.test_n += t.test_n;
                total.test_top1 += t.test_top1;
            }
        }
        total
    };
    let base_total = sum(BASELINE);
    let rows = present
        .iter()
        .map(|config| {
            let total = sum(config);
            let mut improved = 0;
            let mut worsened = 0;
            let mut worst: Vec<(String, i64)> = Vec::new();
            for set in &common {
                let (Some(t), Some(b)) =
                    (results[*config].get(set), baseline.and_then(|m| m.get(set)))
                else {
                    continue;
                };
                let d = i64::from(t.top1) - i64::from(b.top1);
                if d > 0 {
                    improved += d as u32;
                } else if d < 0 {
                    worsened += (-d) as u32;
                    worst.push((set.clone(), d));
                }
            }
            worst.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
            worst.truncate(WORST_SETS_SHOWN);
            ComparisonRow {
                config: (*config).clone(),
                total,
                diff: i64::from(total.top1) - i64::from(base_total.top1),
                dev_diff: i64::from(total.dev_top1) - i64::from(base_total.dev_top1),
                test_diff: i64::from(total.test_top1) - i64::from(base_total.test_top1),
                improved,
                worsened,
                worst,
            }
        })
        .collect();
    Comparison {
        common,
        rows,
        empty: empty.into_iter().cloned().collect(),
    }
}

fn signed(n: i64) -> String {
    format!("{n:+}")
}

fn render_comparison(c: &Comparison) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "## 1 位の数の比べ（共通の {} セットだけ）\n\n",
        c.common.len()
    ));
    out.push_str("| 構成 | 1 位（全体） | LM なしとの差 | dev | dev の差 | test | test の差 | 改善 | 悪化 |\n");
    out.push_str("| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |\n");
    for r in &c.rows {
        out.push_str(&format!(
            "| {} | {} / {} | {} | {} / {} | {} | {} / {} | {} | +{} | -{} |\n",
            r.config,
            r.total.top1,
            r.total.n,
            signed(r.diff),
            r.total.dev_top1,
            r.total.dev_n,
            signed(r.dev_diff),
            r.total.test_top1,
            r.total.test_n,
            signed(r.test_diff),
            r.improved,
            r.worsened
        ));
    }
    out.push_str(&format!(
        "\n## 悪化の大きいセット（LM なしとの 1 位の差。上位 {WORST_SETS_SHOWN}）\n\n"
    ));
    for r in c.rows.iter().filter(|r| r.config != BASELINE) {
        let worst = if r.worst.is_empty() {
            "なし".to_owned()
        } else {
            r.worst
                .iter()
                .map(|(set, d)| format!("{set} ({d})"))
                .collect::<Vec<_>>()
                .join("、")
        };
        out.push_str(&format!("- {}: {worst}\n", r.config));
    }
    if !c.empty.is_empty() {
        out.push_str(&format!(
            "\n結果がないので比べから外した構成: {}\n",
            c.empty.join("、")
        ));
    }
    out
}

/// probe の 1 行
#[derive(Debug, Clone, PartialEq, Eq)]
struct Probe {
    name: String,
    context: String,
    reading: String,
    expected: String,
}

/// probe のファイル（タブ区切り 4 列。`#` で始まる行と空行は飛ばす。左文脈は空でよい）
fn parse_probes(text: &str) -> Result<Vec<Probe>, XtaskError> {
    let mut probes = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        let [name, context, reading, expected] = fields[..] else {
            return Err(XtaskError(format!(
                "probe の {} 行目は 4 列（名前、左文脈、読み、期待）でなければなりません",
                i + 1
            )));
        };
        if reading.is_empty() || expected.is_empty() {
            return Err(XtaskError(format!(
                "probe の {} 行目の読みと期待は空にできません",
                i + 1
            )));
        }
        probes.push(Probe {
            name: name.to_owned(),
            context: context.to_owned(),
            reading: reading.to_owned(),
            expected: expected.to_owned(),
        });
    }
    Ok(probes)
}

/// probe を `ikari-eval` の評価セット（TSV）にする。id は `p<番号>`
fn probe_set(probes: &[Probe]) -> String {
    let mut text = String::from("id\tkind\ttags\tprofile\tcontext\treading\texpected\tnote\n");
    for (i, p) in probes.iter().enumerate() {
        text.push_str(&format!(
            "{PROBE_ID_PREFIX}{i}\t{PROBE_KIND}\t\t\t{}\t{}\t{}\t{}\n",
            p.context, p.reading, p.expected, p.name
        ));
    }
    text
}

/// `--out-cases` の TSV から、probe ごとの期待の順位（圏外・空は None）。id は `p<番号>`
fn probe_ranks(cases_tsv: &str, count: usize) -> Vec<Option<u32>> {
    let mut ranks = vec![None; count];
    for line in cases_tsv.lines().skip(1) {
        let fields: Vec<&str> = line.split('\t').collect();
        let index = fields
            .first()
            .and_then(|id| id.strip_prefix(PROBE_ID_PREFIX))
            .and_then(|n| n.parse::<usize>().ok());
        let rank = fields.get(COL_RANK).and_then(|r| r.parse().ok());
        if let Some(slot) = index.and_then(|i| ranks.get_mut(i)) {
            *slot = rank;
        }
    }
    ranks
}

/// probe の表。行は probe、列は構成。
fn render_probes(
    probes: &[Probe],
    configs: &[String],
    ranks: &BTreeMap<(String, usize), Option<u32>>,
) -> String {
    let mut out = String::from("## 回帰の目印の語（期待の順位）\n\n| 語 | 左文脈 | 読み | 期待 |");
    for c in configs {
        out.push_str(&format!(" {c} |"));
    }
    out.push_str("\n| --- | --- | --- | --- |");
    for _ in configs {
        out.push_str(" ---: |");
    }
    out.push('\n');
    for (i, p) in probes.iter().enumerate() {
        let context = if p.context.is_empty() {
            "なし"
        } else {
            &p.context
        };
        out.push_str(&format!(
            "| {} | {} | {} | {} |",
            p.name, context, p.reading, p.expected
        ));
        for c in configs {
            let cell = match ranks.get(&(c.clone(), i)) {
                Some(Some(rank)) => rank.to_string(),
                Some(None) => NOT_FOUND.to_owned(),
                None => "-".to_owned(),
            };
            out.push_str(&format!(" {cell} |"));
        }
        out.push('\n');
    }
    out
}

fn cargo() -> std::ffi::OsString {
    std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into())
}

fn target_dir(root: &Path) -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| root.join("target"), PathBuf::from)
}

fn build(root: &Path, package: &str) -> Result<(), XtaskError> {
    let status = Command::new(cargo())
        .current_dir(root)
        .args([
            "build",
            "--release",
            "-p",
            package,
            "--features",
            "lm-reranker",
        ])
        .status()
        .map_err(|e| XtaskError(format!("cargo を起動できません: {e}")))?;
    if status.success() {
        Ok(())
    } else {
        Err(XtaskError(format!(
            "{package} のビルドに失敗しました（{status}）"
        )))
    }
}

/// 測るセット（`eval/sets` の名前順。segments は除く）
fn list_sets(root: &Path, only: &[String], skip_carry: bool) -> Result<Vec<String>, XtaskError> {
    let dir = root.join(SETS_DIR);
    let mut names: Vec<String> = fs::read_dir(&dir)
        .map_err(|e| XtaskError(format!("{} を読めません: {e}", dir.display())))?
        .filter_map(Result::ok)
        .filter_map(|e| {
            let path = e.path();
            (path.extension()? == "tsv").then(|| path.file_stem()?.to_str().map(str::to_owned))?
        })
        .filter(|n| n != EXCLUDED_SET)
        .filter(|n| !(skip_carry && n.starts_with(CARRY_PREFIX)))
        .collect();
    names.sort();
    if !only.is_empty() {
        if let Some(unknown) = only.iter().find(|s| !names.contains(s)) {
            return Err(XtaskError(format!(
                "--sets のセットが見つかりません（segments と --skip-carry の carry-* は対象外）: {unknown}"
            )));
        }
        names.retain(|n| only.contains(n));
    }
    Ok(names)
}

/// 構成 1 つぶんの結果（`.done` のあるセット）を読む。
fn read_results(res_dir: &Path, config: &str) -> BTreeMap<String, Tally> {
    let mut map = BTreeMap::new();
    let Ok(entries) = fs::read_dir(res_dir.join(config)) else {
        return map;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if path.extension().is_none_or(|e| e != DONE_EXT) {
            continue;
        }
        let (Some(set), Ok(text)) = (
            path.file_stem().and_then(|s| s.to_str()),
            fs::read_to_string(path.with_extension("tsv")),
        ) else {
            continue;
        };
        map.insert(set.to_owned(), tally(&text));
    }
    map
}

struct Runner<'a> {
    root: &'a Path,
    args: &'a Args,
    dict: PathBuf,
    eval_bin: PathBuf,
    out: PathBuf,
}

impl Runner<'_> {
    /// 構成 1 つの未完のセットを測る。`config` が None なら LM なしの基準。
    fn run_config(
        &self,
        name: &str,
        config: Option<&Config>,
        sets: &[String],
    ) -> Result<(), XtaskError> {
        let dir = self.out.join("res").join(name);
        fs::create_dir_all(&dir)
            .map_err(|e| XtaskError(format!("{} を作れません: {e}", dir.display())))?;
        let conf_path = match config {
            Some(c) => {
                let conf_dir = self.out.join("conf");
                fs::create_dir_all(&conf_dir)
                    .map_err(|e| XtaskError(format!("{} を作れません: {e}", conf_dir.display())))?;
                let path = conf_dir.join(format!("{name}.conf"));
                fs::write(&path, c.ranker_config())
                    .map_err(|e| XtaskError(format!("{} を書けません: {e}", path.display())))?;
                Some(path)
            }
            None => None,
        };
        for set in sets {
            let cases = dir.join(format!("{set}.tsv"));
            let done = dir.join(format!("{set}.{DONE_EXT}"));
            if done.exists() {
                continue;
            }
            println!("==> {name} {set}");
            let mut command = self.eval_command(
                &Path::new(SETS_DIR).join(format!("{set}.tsv")),
                conf_path.as_deref(),
            );
            let status = command
                .arg("--out-cases")
                .arg(&cases)
                .stdout(Stdio::null())
                .stderr(
                    fs::File::create(dir.join(format!("{set}.err")))
                        .map_or_else(|_| Stdio::null(), Stdio::from),
                )
                .status()
                .map_err(|e| XtaskError(format!("ikari-eval を起動できません: {e}")))?;
            let produced = fs::metadata(&cases).is_ok_and(|m| m.len() > 0);
            if produced {
                // ikari-eval の終了コードは、ゲート（期待を外した行）でも 0 でないことがある。結果の TSV が出ていれば数える
                fs::write(&done, "")
                    .map_err(|e| XtaskError(format!("{} を書けません: {e}", done.display())))?;
            } else {
                eprintln!(
                    "warning: {name} {set} の結果が出ませんでした（{status}）。{set}.err を見てください"
                );
            }
        }
        Ok(())
    }

    /// `ikari-eval` の呼び出し（LM なしの基準は `conf_path` が None）。結果の出し先は呼ぶ側が足す
    fn eval_command(&self, set_path: &Path, conf_path: Option<&Path>) -> Command {
        let mut command = Command::new(&self.eval_bin);
        command
            .current_dir(self.root)
            .args(["--ranker", "full", "--set"])
            .arg(set_path)
            .arg("--dict")
            .arg(&self.dict);
        if let Some(conf) = conf_path {
            command
                .arg("--lm")
                .arg(&self.args.model_dir)
                .args(["--compute", &self.args.compute])
                .arg("--ranker-config")
                .arg(conf)
                .args([
                    "--lm-budget-ms",
                    LM_BUDGET_MS,
                    "--lm-deadline-ms",
                    LM_DEADLINE_MS,
                ]);
        }
        command
    }

    /// probe を 1 構成で測る（セットの測定と同じ `ikari-eval` と締め切り。結果は `probe/<構成>.tsv`）
    fn run_probes(
        &self,
        name: &str,
        config: Option<&Config>,
        probes: &[Probe],
    ) -> Result<(), XtaskError> {
        let dir = self.out.join("probe");
        fs::create_dir_all(&dir)
            .map_err(|e| XtaskError(format!("{} を作れません: {e}", dir.display())))?;
        let set_path = dir.join("probes.tsv");
        fs::write(&set_path, probe_set(probes))
            .map_err(|e| XtaskError(format!("{} を書けません: {e}", set_path.display())))?;
        let conf_path = config.map(|_| self.out.join("conf").join(format!("{name}.conf")));
        let cases = dir.join(format!("{name}.tsv"));
        let _ = fs::remove_file(&cases);
        println!("==> probe {name}");
        let status = self
            .eval_command(&set_path, conf_path.as_deref())
            .arg("--out-cases")
            .arg(&cases)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|e| XtaskError(format!("ikari-eval を起動できません: {e}")))?;
        if !fs::metadata(&cases).is_ok_and(|m| m.len() > 0) {
            eprintln!("warning: probe {name} の結果が出ませんでした（{status}）");
        }
        Ok(())
    }
}

pub fn run(args: Args) -> Result<(), XtaskError> {
    let root = repo_root();
    let configs = parse_configs(&args.configs)?;
    let probes = match &args.probe_file {
        Some(path) => {
            let path = if path.is_absolute() {
                path.clone()
            } else {
                root.join(path)
            };
            let text = fs::read_to_string(&path)
                .map_err(|e| XtaskError(format!("{} を読めません: {e}", path.display())))?;
            Some(parse_probes(&text)?)
        }
        None => None,
    };
    if !args.report_only && !args.model_dir.is_dir() {
        return Err(XtaskError(format!(
            "--model-dir がディレクトリではありません: {}",
            args.model_dir.display()
        )));
    }
    let dict = args.dict.clone().unwrap_or_else(|| root.join(DEFAULT_DICT));
    let sets = list_sets(&root, &args.sets, args.skip_carry)?;
    let out = args.out.clone();
    fs::create_dir_all(&out)
        .map_err(|e| XtaskError(format!("{} を作れません: {e}", out.display())))?;

    let targets = target_dir(&root).join("release");
    let runner = Runner {
        root: &root,
        args: &args,
        dict,
        eval_bin: targets.join(format!("ikari-eval{}", std::env::consts::EXE_SUFFIX)),
        out: out.clone(),
    };
    if !args.report_only {
        build(&root, "ikari-eval")?;
        runner.run_config(BASELINE, None, &sets)?;
        for config in &configs {
            runner.run_config(&config.name(), Some(config), &sets)?;
        }
    }

    // 集計。summary.tsv は終わったセットから毎回作り直す（再開しても同じ並び）
    let mut order = vec![BASELINE.to_owned()];
    order.extend(configs.iter().map(Config::name));
    let res_dir = out.join("res");
    let results: Results = order
        .iter()
        .map(|c| (c.clone(), read_results(&res_dir, c)))
        .collect();
    let mut summary = String::from(SUMMARY_HEADER);
    summary.push('\n');
    for config in &order {
        for (set, t) in &results[config] {
            summary.push_str(&summary_line(config, set, t));
            summary.push('\n');
        }
    }
    let summary_path = out.join("summary.tsv");
    fs::write(&summary_path, summary)
        .map_err(|e| XtaskError(format!("{} を書けません: {e}", summary_path.display())))?;

    let mut report = render_comparison(&compare(&order, &results));
    if let Some(probes) = &probes {
        if !args.report_only {
            runner.run_probes(BASELINE, None, probes)?;
            for config in &configs {
                runner.run_probes(&config.name(), Some(config), probes)?;
            }
        }
        let mut ranks = BTreeMap::new();
        for name in &order {
            let text = fs::read_to_string(out.join("probe").join(format!("{name}.tsv")))
                .unwrap_or_default();
            if text.is_empty() {
                continue;
            }
            for (i, rank) in probe_ranks(&text, probes.len()).into_iter().enumerate() {
                ranks.insert((name.clone(), i), rank);
            }
        }
        report.push('\n');
        report.push_str(&render_probes(probes, &order, &ranks));
    }
    let report_path = out.join("report.md");
    fs::write(&report_path, &report)
        .map_err(|e| XtaskError(format!("{} を書けません: {e}", report_path.display())))?;
    println!("\n{report}");
    println!(
        "summary: {}\nreport: {}",
        summary_path.display(),
        report_path.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cases(rows: &[(&str, &str)]) -> String {
        let mut text = String::from(
            "id\tkind\tcontext\treading\texpected\ttop1\trank\tcold_ms\twarm_p99_ms\ttags\tsplit\n",
        );
        for (rank, split) in rows {
            text.push_str(&format!(
                "x\t守る\t\tよみ\t語\t語\t{rank}\t1.0\t1.0\tt\t{split}\n"
            ));
        }
        text
    }

    fn cases_for_probes(rows: &[(&str, &str)]) -> String {
        let mut text = String::from(
            "id\tkind\tcontext\treading\texpected\ttop1\trank\tcold_ms\twarm_p99_ms\ttags\tsplit\n",
        );
        for (id, rank) in rows {
            text.push_str(&format!(
                "{id}\t守る\t\tよみ\t語\t語\t{rank}\t1\t1\t\tdev\n"
            ));
        }
        text
    }

    #[test]
    fn tally_counts_rank_one_and_splits() {
        let t = tally(&cases(&[
            ("1", "dev"),
            ("2", "dev"),
            ("1", "test"),
            ("", "test"),
            ("1", ""),
        ]));
        assert_eq!(
            t,
            Tally {
                n: 5,
                top1: 3,
                dev_n: 2,
                dev_top1: 1,
                test_n: 2,
                test_top1: 1
            }
        );
        assert_eq!(tally("header only\n"), Tally::default());
    }

    #[test]
    fn summary_line_matches_the_shell_columns() {
        let t = Tally {
            n: 70,
            top1: 66,
            dev_n: 0,
            dev_top1: 0,
            test_n: 0,
            test_top1: 0,
        };
        assert_eq!(
            summary_line("nolm", "address-chain", &t),
            "nolm\taddress-chain\t70\t66\t0\t0\t0\t0"
        );
    }

    #[test]
    fn default_configs_are_the_2026_12_24_sweep() {
        let names: Vec<String> = parse_configs(DEFAULT_CONFIGS)
            .unwrap()
            .iter()
            .map(Config::name)
            .collect();
        assert_eq!(
            names,
            [
                "a1.0_t6000",
                "a1.5_t6000",
                "a2.0_t6000",
                "a3.0_t6000",
                "a4.0_t6000",
                "a2.0_t12000",
                "a3.0_t12000",
                "a2.0_t24000",
                "a3.0_t24000"
            ]
        );
        let c = &parse_configs("a=2.0,t=6000").unwrap()[0];
        assert_eq!(c.ranker_config(), "lm.alpha=2.0\nlm.max_total=6000\n");
    }

    #[test]
    fn parse_configs_rejects_bad_input() {
        assert!(parse_configs("").is_err());
        assert!(parse_configs("a=2.0").is_err());
        assert!(parse_configs("a=x,t=1").is_err());
        assert!(parse_configs("b=1,t=1").is_err());
        assert!(parse_configs("a=1,t=1;a=1,t=1").is_err());
        assert_eq!(parse_configs(" a=1 , t=2 ; ").unwrap().len(), 1);
    }

    fn t(top1: u32, dev_top1: u32) -> Tally {
        Tally {
            n: 10,
            top1,
            dev_n: 6,
            dev_top1,
            test_n: 4,
            test_top1: top1 - dev_top1,
        }
    }

    #[test]
    fn compare_uses_common_sets_and_reports_worst() {
        let mut results = Results::new();
        results.insert(
            "nolm".into(),
            BTreeMap::from([
                ("a".into(), t(8, 5)),
                ("b".into(), t(5, 3)),
                ("c".into(), t(7, 4)),
            ]),
        );
        // c は a1 では未実行 → 共通は a と b
        results.insert(
            "a1".into(),
            BTreeMap::from([("a".into(), t(6, 4)), ("b".into(), t(8, 5))]),
        );
        results.insert("a2".into(), BTreeMap::new());
        let order: Vec<String> = ["nolm", "a1", "a2"].iter().map(|s| s.to_string()).collect();
        let c = compare(&order, &results);
        assert_eq!(c.common, ["a", "b"]);
        assert_eq!(c.empty, ["a2"]);
        let a1 = &c.rows[1];
        assert_eq!(
            (a1.total.top1, a1.diff, a1.improved, a1.worsened),
            (14, 1, 3, 2)
        );
        assert_eq!(a1.worst, [("a".to_owned(), -2)]);
        assert_eq!(c.rows[0].diff, 0);
        let md = render_comparison(&c);
        assert!(md.contains("共通の 2 セット"));
        assert!(md.contains("| a1 | 14 / 20 | +1 |"));
        assert!(md.contains("- a1: a (-2)"));
        assert!(md.contains("比べから外した構成: a2"));
    }

    #[test]
    fn worst_is_limited_and_sorted() {
        let mut base = BTreeMap::new();
        let mut lm = BTreeMap::new();
        for (i, name) in ["s1", "s2", "s3", "s4", "s5", "s6", "s7", "s8"]
            .iter()
            .enumerate()
        {
            base.insert((*name).to_owned(), t(9, 5));
            lm.insert((*name).to_owned(), t(8 - (i as u32 % 4), 4));
        }
        let results = Results::from([("nolm".into(), base), ("x".into(), lm)]);
        let c = compare(&["nolm".into(), "x".into()], &results);
        let worst = &c.rows[1].worst;
        assert_eq!(worst.len(), WORST_SETS_SHOWN);
        assert!(worst.windows(2).all(|w| w[0].1 <= w[1].1));
        assert_eq!(worst[0].1, -4);
    }

    #[test]
    fn probes_parse_and_rank() {
        let text =
            "# c\n\nsaikou\t\tさいこうする\t再考する\nhajimete\t調べものを\tはじめて\t始めて\n";
        let probes = parse_probes(text).unwrap();
        assert_eq!(probes.len(), 2);
        assert_eq!(probes[0].context, "");
        assert_eq!(probes[1].context, "調べものを");
        assert!(parse_probes("a\tb\tc\n").is_err());
        assert!(parse_probes("a\tb\t\t期待\n").is_err());
        let set = probe_set(&probes);
        assert!(set.contains("p1\t守る\t\t\t調べものを\tはじめて\t始めて\thajimete\n"));
        let cases = cases_for_probes(&[("p0", "3"), ("p1", "")]);
        assert_eq!(probe_ranks(&cases, 2), [Some(3), None]);
        assert_eq!(probe_ranks("", 2), [None, None]);
        let ranks = BTreeMap::from([
            (("nolm".to_owned(), 0), Some(3)),
            (("nolm".to_owned(), 1), None),
        ]);
        let md = render_probes(&probes, &["nolm".to_owned(), "a1".to_owned()], &ranks);
        assert!(md.contains("| saikou | なし | さいこうする | 再考する | 3 | - |"));
        assert!(md.contains("| hajimete | 調べものを | はじめて | 始めて | 圏外 | - |"));
    }

    #[test]
    fn read_results_uses_only_done_sets() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("a1");
        fs::create_dir_all(&cfg).unwrap();
        fs::write(cfg.join("s1.tsv"), cases(&[("1", "dev"), ("3", "test")])).unwrap();
        fs::write(cfg.join("s1.done"), "").unwrap();
        fs::write(cfg.join("s2.tsv"), cases(&[("1", "dev")])).unwrap();
        let map = read_results(dir.path(), "a1");
        assert_eq!(map.keys().collect::<Vec<_>>(), ["s1"]);
        assert_eq!(map["s1"].top1, 1);
        assert!(read_results(dir.path(), "missing").is_empty());
    }

    #[test]
    fn list_sets_filters() {
        let root = repo_root();
        let all = list_sets(&root, &[], false).unwrap();
        assert!(all.contains(&"weekday".to_owned()));
        assert!(!all.contains(&EXCLUDED_SET.to_owned()));
        assert!(all.iter().any(|s| s.starts_with(CARRY_PREFIX)));
        let no_carry = list_sets(&root, &[], true).unwrap();
        assert!(!no_carry.iter().any(|s| s.starts_with(CARRY_PREFIX)));
        assert_eq!(
            list_sets(&root, &["weekday".to_owned()], false).unwrap(),
            ["weekday"]
        );
        assert!(list_sets(&root, &["nonexistent".to_owned()], false).is_err());
    }
}
