//! `cargo xtask model sweep`（issue #757。ADR 0089 §11 の M6）。新しい LM モデルの測定を 1 コマンドにする。
//!
//! LM なしの基準（`nolm`）と、構成（`lm.alpha` × `lm.max_total`）ごとに、`eval/sets` の全セット（segments を除く）を
//! `ikari-eval --ranker full --out-cases` で測り、セットごとの 1 位の数を `summary.tsv` に、比較を Markdown に出す。
//! 手書きシェルの掃引（2026-12-24）と同じ引数・同じ集計。学習は使わない（`ikari-eval` は一時の学習ストアを使う）。
//! ユーザーデータには触れない。
//! 判断の置き場所: Rust（OS に依存しない）。モデルの名前は引数の `--model-dir` だけで、モデルごとの分岐は持たない。
//!
//! 出力の配置（`--out <dir>`）: `manifest.txt`（測った条件。再開のとき違えば止める）、
//! `res/<構成>/<セット>.{tsv,md,err,done}`（ケース別、`ikari-eval` の標準出力、標準エラー、終わりの印）、
//! `conf/<構成>.conf`、`probe/`、`summary.tsv`、`report.md`。
//!
//! 古い結果が混ざらないこと: 条件（モデルの中身、辞書、締め切り、セットの中身、git の版）を manifest に書き、
//! 再開のとき違えば止める。測る前にそのセットの古い結果を消し、`ikari-eval` が 0 か 1 で終わったときだけ `.done` を付ける。
//! 失敗は数えて、最後に終了コードで返す。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::XtaskError;
use crate::data::run::{capture, git, repo_root};
use crate::data::sha256::{sha256_file, sha256_hex};

/// LM なしの基準の名前（`--lm` を付けない `--ranker full`）
const BASELINE: &str = "nolm";
const SETS_DIR: &str = "eval/sets";
/// 文節の評価は別の道具で測る（掃引の対象外）
const EXCLUDED_SET: &str = "segments";
const CARRY_PREFIX: &str = "carry-";
const DEFAULT_PROBE_FILE: &str = "eval/probes/regression-words.tsv";
const DEFAULT_DICT: &str = "data/build/dict";
const DEFAULT_COMPUTE: &str = "neural-engine";
const DEFAULT_SET_TIMEOUT_SECS: &str = "3600";
/// 製品の締め切り（ADR 0089 §11 の掃引と同じ）
const LM_BUDGET_MS: &str = "2000";
const LM_DEADLINE_MS: &str = "2000";
const PROBE_ID_PREFIX: &str = "p";
/// probe のセットの kind（評価の種別。順位だけ見る）
const PROBE_KIND: &str = "守る";
const WORST_SETS_SHOWN: usize = 6;
const DONE_EXT: &str = "done";
const MANIFEST_FILE: &str = "manifest.txt";
/// manifest の、比べない（参考だけの）キーの接頭辞
const INFO_PREFIX: &str = "info.";
const SET_KEY_PREFIX: &str = "set.";
/// 辞書ディレクトリの、BUILD_INFO に入らない表（変換の結果に効く）
const DICT_EXTRA_FILES: [&str; 2] = ["postal.tsv", "emoji.tsv"];
const DICT_FILE_ABSENT: &str = "absent";
const LOCK_FILE: &str = ".sweep.lock";
const SUMMARY_HEADER: &str = "config\tset\tn\ttop1\tdev_n\tdev_top1\ttest_n\ttest_top1";
/// `--out-cases` の列（id kind context reading expected top1 rank cold_ms warm_p99_ms tags split）の位置
const COL_ID: usize = 0;
const COL_CONTEXT: usize = 2;
const COL_READING: usize = 3;
const COL_EXPECTED: usize = 4;
const COL_RANK: usize = 6;
const COL_SPLIT: usize = 10;
/// 12 列目 confident（1 なら確信あり。#787。古い出力にはない）
const COL_CONFIDENT: usize = 11;
const FLAG_ON: &str = "1";
const FLAG_OFF: &str = "0";
const SPLIT_DEV: &str = "dev";
const SPLIT_TEST: &str = "test";
const NOT_FOUND: &str = "圏外";
/// `ikari-eval` の標準出力の LM の行（`eval/src/report.rs`）の前置きと、時間切れの語
const LM_LINE_PREFIX: &str = "- LM: 呼び出し ";
const LM_TIMEOUT_WORD: &str = "時間切れ ";
/// LM の時間切れの率がこれを超えたら、report.md に注意を出す（表示だけ。測定は止めない）
const TIMEOUT_WARN_RATE: f64 = 0.01;
/// `ikari-eval` の終了コード（0 は成功、1 は期待を外した行がある）。これ以外は失敗
const EXIT_CODES_OK: [i32; 2] = [0, 1];
const POLL_INTERVAL: Duration = Duration::from_millis(200);
/// 既定の構成（`lm.alpha`, `lm.max_total`）。2026-12-24 の掃引と同じ
const DEFAULT_CONFIGS: &str = "a=1.0,t=6000;a=1.5,t=6000;a=2.0,t=6000;a=3.0,t=6000;a=4.0,t=6000;\
     a=2.0,t=12000;a=3.0,t=12000;a=2.0,t=24000;a=3.0,t=24000";

/// 新しい LM モデルの測定（M6 の掃引）
#[derive(Debug, clap::Args)]
pub struct Args {
    /// モデルのディレクトリ（ikari-reranker。`ikari-eval --lm` に渡す）。`--report-only` のときは要らない
    #[arg(long, required_unless_present = "report_only")]
    model_dir: Option<PathBuf>,
    /// 結果を置くディレクトリ（途中で止めても、同じ指定で再開できる。条件が違えば止まる）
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
    /// 1 セットの上限の秒数。超えたら `ikari-eval` を止めて、失敗に数える
    #[arg(long, default_value = DEFAULT_SET_TIMEOUT_SECS, value_parser = clap::value_parser!(u64).range(1..))]
    set_timeout_secs: u64,
    /// 測らず、あるぶんの結果から表だけ作り直す（manifest がない古い出力でも読める）
    #[arg(long)]
    report_only: bool,
}

/// 構成 1 つ（`lm.alpha` と `lm.max_total`。正規化した文字列で持ち、名前と設定ファイルに同じ書式で出す）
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

/// `lm.max_total` の「上限なし」の文字（`ikari_lm` の `MAX_TOTAL_UNLIMITED` と同じ）
const MAX_TOTAL_UNLIMITED: &str = "unlimited";

/// `a=2.0,t=6000;a=3.0,t=12000` を読む。`a=2` と `a=2.0` は同じ構成（alpha は小数の書式に、t は整数に正規化する）。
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
            match key {
                "a" => {
                    let v = value
                        .parse::<f64>()
                        .ok()
                        .filter(|v| v.is_finite() && *v >= 0.0 && !v.is_sign_negative());
                    let v = v.ok_or_else(|| {
                        XtaskError(format!("alpha は 0 以上の数でなければなりません: {pair}"))
                    })?;
                    alpha = Some(format!("{v:?}"));
                }
                "t" => {
                    if value == MAX_TOTAL_UNLIMITED {
                        max_total = Some(MAX_TOTAL_UNLIMITED.to_owned());
                        continue;
                    }
                    let v = value.parse::<u64>().ok().filter(|v| *v > 0);
                    let v = v.ok_or_else(|| {
                        XtaskError(format!(
                            "t は 1 以上の整数か {MAX_TOTAL_UNLIMITED} でなければなりません: {pair}"
                        ))
                    })?;
                    max_total = Some(v.to_string());
                }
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

/// セット 1 つの 1 位の数と、LM の呼び出しの数
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Tally {
    n: u32,
    top1: u32,
    dev_n: u32,
    dev_top1: u32,
    test_n: u32,
    test_top1: u32,
    /// LM の呼び出しと時間切れ（`ikari-eval` の標準出力から。LM なし・古い出力は 0）
    lm_calls: u64,
    lm_timeouts: u64,
    /// `confident` 列のある行の数（古い出力は 0 で、確信の列は「-」にする）
    confident_n: u32,
    /// 確信あり（`confident` が 1）の行の数と、そのうち 1 位が正解でない行の数
    confident: u32,
    confident_wrong: u32,
}

/// `--out-cases` の TSV（1 行目はヘッダ）から 1 位の数を数える。7 列目 rank が 1 なら 1 位、11 列目 split で dev・test に分ける。
fn tally(cases_tsv: &str) -> Tally {
    let mut t = Tally::default();
    for line in cases_tsv.lines().skip(1) {
        let fields: Vec<&str> = line.split('\t').collect();
        let top = fields.get(COL_RANK).is_some_and(|r| *r == "1");
        t.n += 1;
        t.top1 += u32::from(top);
        if let Some(flag) = fields
            .get(COL_CONFIDENT)
            .copied()
            .filter(|f| *f == FLAG_ON || *f == FLAG_OFF)
        {
            t.confident_n += 1;
            if flag == FLAG_ON {
                t.confident += 1;
                t.confident_wrong += u32::from(!top);
            }
        }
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

/// セット単位で「LM が働いていない」とみなす、全部時間切れの呼び出しの数の下限（これ未満は偶然が多いので注意に回す）。
/// 呼び出しが 0 件のセットは、LM を使わない正当なセット（候補が 1 つだけなど）がありうるので失敗にしない。
const SET_ALL_TIMEOUT_MIN_CALLS: u64 = 20;

/// セット 1 つの結果が「LM が働いていない」理由（呼び出しが十分あって全部時間切れ）。働いている・判断できなければ None
fn lm_not_working(stats: Option<(u64, u64)>) -> Option<String> {
    match stats {
        Some((calls, timeouts)) if calls >= SET_ALL_TIMEOUT_MIN_CALLS && timeouts >= calls => {
            Some(format!("{calls} 件の呼び出しが全部時間切れ"))
        }
        _ => None,
    }
}

/// 構成の全セットの合計で「LM が働いていない」理由（呼び出しが 0 件、または全部時間切れ）
fn lm_config_not_working(calls: u64, timeouts: u64) -> Option<String> {
    if calls == 0 {
        Some("構成の全セットで LM の呼び出しが 0 件".to_owned())
    } else if timeouts >= calls {
        Some(format!("構成の {calls} 件の呼び出しが全部時間切れ"))
    } else {
        None
    }
}

fn with_ext(base: &Path, ext: &str) -> PathBuf {
    // 名前に小数点を含む（a2.0_t6000）ので、`with_extension` ではなく後ろに足す
    PathBuf::from(format!("{}.{ext}", base.display()))
}

/// `ikari-eval` の標準出力の「- LM: 呼び出し 147 / 時間切れ 0 (0.0%) / …」から（呼び出し, 時間切れ）
fn parse_lm_line(stdout: &str) -> Option<(u64, u64)> {
    let line = stdout.lines().find(|l| l.starts_with(LM_LINE_PREFIX))?;
    let number_after = |key: &str| -> Option<u64> {
        let rest = &line[line.find(key)? + key.len()..];
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        digits.parse().ok()
    };
    Some((
        number_after(LM_LINE_PREFIX)?,
        number_after(LM_TIMEOUT_WORD)?,
    ))
}

fn summary_line(config: &str, set: &str, t: &Tally) -> String {
    format!(
        "{config}\t{set}\t{}\t{}\t{}\t{}\t{}\t{}",
        t.n, t.top1, t.dev_n, t.dev_top1, t.test_n, t.test_top1
    )
}

/// 構成 → セット → 数
type Results = BTreeMap<String, BTreeMap<String, Tally>>;

/// 比べる表。構成は与えた順、セットは全構成に共通で、n が同じものだけで比べる。
#[derive(Debug, PartialEq, Eq)]
struct Comparison {
    /// 比べたセット（名前順）
    common: Vec<String>,
    rows: Vec<ComparisonRow>,
    /// 結果が 1 つもなく、比べから外した構成
    empty: Vec<String>,
    /// 構成によって n が違うので外したセット
    mismatched: Vec<String>,
    /// 全構成には揃っていないので外したセット
    uneven: Vec<String>,
    /// LM なしの基準の結果がない（差は出せない）
    no_baseline: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct ComparisonRow {
    config: String,
    total: Tally,
    /// 基準との差（1 位の数）。基準がなければ None
    diff: Option<i64>,
    dev_diff: Option<i64>,
    test_diff: Option<i64>,
    /// セットごとの差の、正の合計と負の合計（絶対値）
    improved: Option<u32>,
    worsened: Option<u32>,
    /// 悪化の大きいセット（セット名、差。大きい順、同じなら名前順）
    worst: Vec<(String, i64)>,
}

fn compare(order: &[String], results: &Results) -> Comparison {
    let (present, empty): (Vec<&String>, Vec<&String>) = order
        .iter()
        .partition(|c| results.get(*c).is_some_and(|m| !m.is_empty()));
    let no_baseline = !present.iter().any(|c| c.as_str() == BASELINE);
    let mut inter: Option<BTreeSet<&String>> = None;
    let mut union: BTreeSet<&String> = BTreeSet::new();
    for config in &present {
        let sets: BTreeSet<&String> = results[*config].keys().collect();
        union.extend(sets.iter().copied());
        inter = Some(match inter {
            None => sets,
            Some(c) => c.intersection(&sets).copied().collect(),
        });
    }
    let inter = inter.unwrap_or_default();
    let uneven: Vec<String> = union.difference(&inter).map(|s| (*s).clone()).collect();
    let mut common = Vec::new();
    let mut mismatched = Vec::new();
    for set in inter {
        let ns: BTreeSet<u32> = present.iter().map(|c| results[*c][set].n).collect();
        if ns.len() > 1 {
            mismatched.push(set.clone());
        } else {
            common.push(set.clone());
        }
    }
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
                total.lm_calls += t.lm_calls;
                total.lm_timeouts += t.lm_timeouts;
                total.confident_n += t.confident_n;
                total.confident += t.confident;
                total.confident_wrong += t.confident_wrong;
            }
        }
        total
    };
    let base_total = sum(BASELINE);
    let baseline = results.get(BASELINE);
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
            let diff = |a: u32, b: u32| (!no_baseline).then(|| i64::from(a) - i64::from(b));
            ComparisonRow {
                config: (*config).clone(),
                total,
                diff: diff(total.top1, base_total.top1),
                dev_diff: diff(total.dev_top1, base_total.dev_top1),
                test_diff: diff(total.test_top1, base_total.test_top1),
                improved: (!no_baseline).then_some(improved),
                worsened: (!no_baseline).then_some(worsened),
                worst,
            }
        })
        .collect();
    Comparison {
        common,
        rows,
        empty: empty.into_iter().cloned().collect(),
        mismatched,
        uneven,
        no_baseline,
    }
}

fn signed(n: Option<i64>) -> String {
    n.map_or_else(|| "-".to_owned(), |n| format!("{n:+}"))
}

fn unsigned(prefix: &str, n: Option<u32>) -> String {
    n.map_or_else(|| "-".to_owned(), |n| format!("{prefix}{n}"))
}

/// 時間切れの率（呼び出しが 0 なら None）
fn timeout_rate(t: &Tally) -> Option<f64> {
    (t.lm_calls > 0).then(|| t.lm_timeouts as f64 / t.lm_calls as f64)
}

fn confident_cells(t: &Tally) -> (String, String) {
    match confident_rates(t) {
        Some((rate, wrong)) => (
            format!("{:.1}% ({}/{})", rate * 100.0, t.confident, t.confident_n),
            format!(
                "{:.1}% ({}/{})",
                wrong * 100.0,
                t.confident_wrong,
                t.confident
            ),
        ),
        None => ("-".to_owned(), "-".to_owned()),
    }
}

/// 確信ありの割合（`confident` 列のある行に対して）と、確信ありのうち誤りの割合。列がなければ None
fn confident_rates(t: &Tally) -> Option<(f64, f64)> {
    (t.confident_n > 0).then(|| {
        let wrong = if t.confident == 0 {
            0.0
        } else {
            f64::from(t.confident_wrong) / f64::from(t.confident)
        };
        (f64::from(t.confident) / f64::from(t.confident_n), wrong)
    })
}

fn render_comparison(c: &Comparison) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "## 1 位の数の比べ（共通の {} セットだけ）\n\n",
        c.common.len()
    ));
    out.push_str(
        "| 構成 | 1 位（全体） | LM なしとの差 | dev | dev の差 | test | test の差 | 改善 | 悪化 | LM の呼び出し | 時間切れ | 確信ありの割合 | 確信ありのうち誤り |\n",
    );
    out.push_str("| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |\n");
    for r in &c.rows {
        let (calls, timeouts) = match timeout_rate(&r.total) {
            Some(rate) => (
                r.total.lm_calls.to_string(),
                format!("{} ({:.1}%)", r.total.lm_timeouts, rate * 100.0),
            ),
            None => ("-".to_owned(), "-".to_owned()),
        };
        out.push_str(&format!(
            "| {} | {} / {} | {} | {} / {} | {} | {} / {} | {} | {} | {} | {} | {} | {} | {} |\n",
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
            unsigned("+", r.improved),
            unsigned("-", r.worsened),
            calls,
            timeouts,
            confident_cells(&r.total).0,
            confident_cells(&r.total).1,
        ));
    }
    if c.no_baseline {
        out.push_str("\n注意: LM なし（nolm）の結果がないので、差は出せません。\n");
    }
    for r in &c.rows {
        if let Some(rate) = timeout_rate(&r.total).filter(|rate| *rate > TIMEOUT_WARN_RATE) {
            out.push_str(&format!(
                "\n注意: {} は LM の時間切れが {:.1}% です（{} / {}）。1 位の数は、LM が間に合わなかった分を含みます。\n",
                r.config,
                rate * 100.0,
                r.total.lm_timeouts,
                r.total.lm_calls
            ));
        }
    }
    out.push_str(&format!(
        "\n## 悪化の大きいセット（LM なしとの 1 位の差。上位 {WORST_SETS_SHOWN}）\n\n"
    ));
    for r in c.rows.iter().filter(|r| r.config != BASELINE) {
        let worst = if c.no_baseline {
            "-".to_owned()
        } else if r.worst.is_empty() {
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
    let notes = [
        ("結果がないので比べから外した構成", &c.empty),
        (
            "構成によって n が違うので比べから外したセット",
            &c.mismatched,
        ),
        ("全構成には揃っていないので比べから外したセット", &c.uneven),
    ];
    for (label, names) in notes {
        if !names.is_empty() {
            out.push_str(&format!("\n{label}: {}\n", names.join("、")));
        }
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

/// probe のファイル（タブ区切り 4 列。`#` で始まる行と空行は飛ばす。左文脈は空でよい）。
/// 期待に `|` は使えない（評価セットでは複数の正解の区切りになるため）。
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
        if expected.contains('|') {
            return Err(XtaskError(format!(
                "probe の {} 行目の期待に `|` は使えません（評価セットでは複数の正解の区切りです）",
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

/// `--out-cases` の TSV から、probe ごとの期待の順位（圏外は None）。
/// 結果の読み・期待・左文脈が probe ファイルと違う、または行数が違うときは、古い結果とみなして誤りにする。
fn probe_ranks(cases_tsv: &str, probes: &[Probe]) -> Result<Vec<Option<u32>>, String> {
    let mut ranks = vec![None; probes.len()];
    let mut seen = 0;
    for line in cases_tsv.lines().skip(1) {
        let fields: Vec<&str> = line.split('\t').collect();
        let get = |i: usize| fields.get(i).copied().unwrap_or_default();
        let index = get(COL_ID)
            .strip_prefix(PROBE_ID_PREFIX)
            .and_then(|n| n.parse::<usize>().ok())
            .filter(|i| *i < probes.len())
            .ok_or_else(|| format!("知らない id の行があります: {}", get(COL_ID)))?;
        let p = &probes[index];
        if get(COL_READING) != p.reading
            || get(COL_EXPECTED) != p.expected
            || get(COL_CONTEXT) != p.context
        {
            return Err(format!(
                "{} の読み・期待・左文脈が probe ファイルと違います（古い結果）",
                p.name
            ));
        }
        ranks[index] = get(COL_RANK).parse().ok();
        seen += 1;
    }
    if seen != probes.len() {
        return Err(format!(
            "結果の行数（{seen}）が probe の数（{}）と違います",
            probes.len()
        ));
    }
    Ok(ranks)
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

// ---- manifest（測った条件。再開のとき違えば止める） ----

type Manifest = BTreeMap<String, String>;

fn render_manifest(m: &Manifest) -> String {
    m.iter().map(|(k, v)| format!("{k}={v}\n")).collect()
}

fn parse_manifest(text: &str) -> Manifest {
    text.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

/// 前回の条件と今回の条件の食い違い（両方にあるキーで値が違うもの。`info.` は参考なので比べない）。
/// セットが増えるのはよい（片方にしかないキーは食い違いではない）。
fn manifest_conflicts(old: &Manifest, new: &Manifest) -> Vec<String> {
    new.iter()
        .filter(|(k, _)| !k.starts_with(INFO_PREFIX))
        .filter_map(|(k, v)| {
            let before = old.get(k)?;
            (before != v).then(|| format!("{k}: 前回 {before} / 今回 {v}"))
        })
        .collect()
}

/// ディレクトリの中身の指紋（相対パスと各ファイルの sha256 を、パス順に並べて sha256）
fn hash_tree(dir: &Path) -> std::io::Result<String> {
    fn walk(dir: &Path, base: &Path, out: &mut Vec<(String, PathBuf)>) -> std::io::Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            // ドットで始まるファイル（.DS_Store など）は、OS が足すので指紋に入れない
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let path = entry.path();
            let file_type = entry.file_type()?;
            if file_type.is_symlink() {
                return Err(std::io::Error::other(format!(
                    "シンボリックリンクは指紋にできません: {}",
                    path.display()
                )));
            }
            if file_type.is_dir() {
                walk(&path, base, out)?;
            } else {
                let rel = path.strip_prefix(base).unwrap_or(&path);
                out.push((rel.to_string_lossy().into_owned(), path));
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    walk(dir, dir, &mut files)?;
    files.sort();
    let mut digest = String::new();
    for (rel, path) in files {
        digest.push_str(&format!("{rel}\0{}\n", sha256_file(&path)?));
    }
    Ok(sha256_hex(digest.as_bytes()))
}

/// 変換の結果に効く場所（git の pathspec）。ソース、Cargo の設定、reranker-spm の実装。文書（*.md）の変更では変わらない
const GIT_PATHSPEC: [&str; 5] = [
    "*.rs",
    "*Cargo.toml",
    "Cargo.lock",
    "reranker-spm",
    ":(exclude)*.md",
];

/// 変換に効く場所の git の版: その場所を最後に変えたコミットと、未コミットの差分の指紋。
/// 文書だけのコミットでは変わらない（再開が止まらない）。
fn git_version(root: &Path) -> String {
    let last = capture(
        git(root)
            .args(["log", "-1", "--format=%H", "--"])
            .args(GIT_PATHSPEC),
    )
    .map(|s| s.trim().to_owned())
    .filter(|s| !s.is_empty())
    .unwrap_or_else(|| "unknown".to_owned());
    let diff =
        capture(git(root).args(["diff", "HEAD", "--"]).args(GIT_PATHSPEC)).unwrap_or_default();
    if diff.is_empty() {
        last
    } else {
        format!("{last}+{}", &sha256_hex(diff.as_bytes())[..16])
    }
}

struct Conditions<'a> {
    root: &'a Path,
    model_dir: &'a Path,
    dict: &'a Path,
    compute: &'a str,
    sets: &'a [String],
    probes: Option<&'a [Probe]>,
}

/// manifest に書くパスの形。絶対パス（ユーザーのホームを含みうる）は書かない:
/// ホームの下なら `~/` からの相対、そうでなければ最後の名前だけ（`<dir>/名前`）
fn manifest_path_text(path: &Path) -> String {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    manifest_path_text_with_home(path, home.as_deref().map(Path::new))
}

fn manifest_path_text_with_home(path: &Path, home: Option<&Path>) -> String {
    if let Some(rest) = home.and_then(|h| path.strip_prefix(h).ok()) {
        return format!("~/{}", rest.display());
    }
    let name = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    format!("<dir>/{name}")
}

fn build_manifest(c: &Conditions<'_>) -> Result<Manifest, XtaskError> {
    let mut m = Manifest::new();
    let io = |what: &str, path: &Path, e: std::io::Error| {
        XtaskError(format!("{what}を読めません: {}: {e}", path.display()))
    };
    m.insert(
        format!("{INFO_PREFIX}model_dir"),
        manifest_path_text(c.model_dir),
    );
    m.insert(
        "model_sha256".into(),
        hash_tree(c.model_dir).map_err(|e| io("モデル", c.model_dir, e))?,
    );
    m.insert(format!("{INFO_PREFIX}dict"), manifest_path_text(c.dict));
    let build_info = c.dict.join("BUILD_INFO");
    m.insert(
        "dict_build_info_sha256".into(),
        sha256_file(&build_info).map_err(|e| io("辞書の BUILD_INFO ", &build_info, e))?,
    );
    // BUILD_INFO に入らない表（住所・絵文字）も、変換の結果に効く
    for file in DICT_EXTRA_FILES {
        let path = c.dict.join(file);
        let digest = if path.exists() {
            sha256_file(&path).map_err(|e| io("辞書の表を", &path, e))?
        } else {
            DICT_FILE_ABSENT.to_owned()
        };
        m.insert(format!("dict_{file}_sha256"), digest);
    }
    if let Some(probes) = c.probes {
        m.insert(
            "probes_sha256".into(),
            sha256_hex(probe_set(probes).as_bytes()),
        );
    }
    m.insert("compute".into(), c.compute.to_owned());
    m.insert("lm_budget_ms".into(), LM_BUDGET_MS.to_owned());
    m.insert("lm_deadline_ms".into(), LM_DEADLINE_MS.to_owned());
    m.insert("eval_git".into(), git_version(c.root));
    for set in c.sets {
        let path = c.root.join(SETS_DIR).join(format!("{set}.tsv"));
        m.insert(
            format!("{SET_KEY_PREFIX}{set}"),
            sha256_file(&path).map_err(|e| io("セットを", &path, e))?,
        );
    }
    Ok(m)
}

// ---- 実行 ----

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

/// 測るセット（`dir` の名前順。segments は除く）
fn list_sets(dir: &Path, only: &[String], skip_carry: bool) -> Result<Vec<String>, XtaskError> {
    let mut names: Vec<String> = fs::read_dir(dir)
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
        let mut t = tally(&text);
        if let Some((calls, timeouts)) = fs::read_to_string(path.with_extension("md"))
            .ok()
            .and_then(|md| parse_lm_line(&md))
        {
            t.lm_calls = calls;
            t.lm_timeouts = timeouts;
        }
        map.insert(set.to_owned(), t);
    }
    map
}

enum Outcome {
    Exited(Option<i32>),
    TimedOut,
}

/// 子を起こして、上限の時間まで待つ。超えたら kill する（標準出力・標準エラーはファイルに向けておくこと。詰まらない）。
fn run_with_timeout(command: &mut Command, limit: Duration) -> std::io::Result<Outcome> {
    let mut child = command.spawn()?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Outcome::Exited(status.code()));
        }
        if start.elapsed() >= limit {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(Outcome::TimedOut);
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

fn describe(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Exited(Some(code)) => format!("終了コード {code}"),
        Outcome::Exited(None) => "シグナルで終了".to_owned(),
        Outcome::TimedOut => "時間切れ（--set-timeout-secs）".to_owned(),
    }
}

fn is_ok(outcome: &Outcome) -> bool {
    matches!(outcome, Outcome::Exited(Some(code)) if EXIT_CODES_OK.contains(code))
}

fn create_dir(dir: &Path) -> Result<(), XtaskError> {
    fs::create_dir_all(dir).map_err(|e| XtaskError(format!("{} を作れません: {e}", dir.display())))
}

fn write_file(path: &Path, text: &str) -> Result<(), XtaskError> {
    fs::write(path, text).map_err(|e| XtaskError(format!("{} を書けません: {e}", path.display())))
}

struct Runner<'a> {
    root: &'a Path,
    model_dir: &'a Path,
    compute: &'a str,
    dict: PathBuf,
    eval_bin: PathBuf,
    out: PathBuf,
    timeout: Duration,
    /// LM ありで終わったセットの数（0 のまま失敗したら、モデルを読めないとみなして止める）
    lm_successes: usize,
    /// LM が働いていた構成の数（最初の構成が働いていなければ、モデルを読めないとみなして止める）
    lm_working_configs: usize,
    /// 失敗の一覧（最後に終了コードで返す）
    failures: Vec<String>,
}

impl Runner<'_> {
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
                .arg(self.model_dir)
                .args(["--compute", self.compute])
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

    /// 1 回の測定。古い結果を消してから測り、終了コードが 0 か 1 で、結果が出ていれば true。
    /// 標準出力は `<base>.md`、標準エラーは `<base>.err`、結果は `<base>.tsv`。
    fn measure(
        &mut self,
        label: &str,
        set_path: &Path,
        conf_path: Option<&Path>,
        base: &Path,
    ) -> Result<bool, XtaskError> {
        // 構成の名前は小数点を含む（a2.0_t6000）ので、`with_extension` ではなく後ろに足す
        let ext = |e: &str| with_ext(base, e);
        for e in ["tsv", DONE_EXT, "md", "err"] {
            let _ = fs::remove_file(ext(e));
        }
        let open = |e: &str| {
            fs::File::create(ext(e))
                .map_err(|err| XtaskError(format!("{} を作れません: {err}", ext(e).display())))
        };
        let mut command = self.eval_command(set_path, conf_path);
        command
            .arg("--out-cases")
            .arg(ext("tsv"))
            .stdout(Stdio::from(open("md")?))
            .stderr(Stdio::from(open("err")?));
        let outcome = run_with_timeout(&mut command, self.timeout)
            .map_err(|e| XtaskError(format!("ikari-eval を起動できません: {e}")))?;
        let produced = fs::metadata(ext("tsv")).is_ok_and(|m| m.len() > 0);
        let problem = if !(is_ok(&outcome) && produced) {
            Some(format!(
                "{label}: {}。{} を見てください",
                describe(&outcome),
                ext("err").display()
            ))
        } else if conf_path.is_some() {
            // LM が働いていない結果（呼び出し 0、全部時間切れ）は、LM なしと同じ数になる。成功に数えない
            let md = fs::read_to_string(ext("md")).unwrap_or_default();
            lm_not_working(parse_lm_line(&md)).map(|why| {
                format!(
                    "{label}: LM が働いていません（{why}）。{} を見てください",
                    ext("md").display()
                )
            })
        } else {
            None
        };
        let Some(reason) = problem else {
            return Ok(true);
        };
        eprintln!("warning: {reason}");
        if conf_path.is_some() && self.lm_successes == 0 {
            return Err(XtaskError(format!(
                "LM ありの最初の測定が失敗しました。モデルを読めない可能性があるので止めます（{reason}）"
            )));
        }
        self.failures.push(reason);
        Ok(false)
    }

    /// 構成 1 つの未完のセットを測る。`config` が None なら LM なしの基準。
    fn run_config(
        &mut self,
        name: &str,
        config: Option<&Config>,
        sets: &[String],
    ) -> Result<(), XtaskError> {
        let dir = self.out.join("res").join(name);
        create_dir(&dir)?;
        let conf_path = match config {
            Some(c) => Some(self.write_conf(name, c)?),
            None => None,
        };
        for set in sets {
            let base = dir.join(set);
            if with_ext(&base, DONE_EXT).exists() {
                continue;
            }
            println!("==> {name} {set}");
            let set_path = Path::new(SETS_DIR).join(format!("{set}.tsv"));
            if self.measure(
                &format!("{name} {set}"),
                &set_path,
                conf_path.as_deref(),
                &base,
            )? {
                write_file(&with_ext(&base, DONE_EXT), "")?;
                if config.is_some() {
                    self.lm_successes += 1;
                }
            }
        }
        if config.is_some() {
            let results = read_results(&self.out.join("res"), name);
            let calls: u64 = results.values().map(|t| t.lm_calls).sum();
            let timeouts: u64 = results.values().map(|t| t.lm_timeouts).sum();
            if let Some(why) =
                lm_config_not_working(calls, timeouts).filter(|_| !results.is_empty())
            {
                let reason = format!("{name}: LM が働いていません（{why}）");
                eprintln!("warning: {reason}");
                if self.lm_working_configs == 0 {
                    return Err(XtaskError(format!(
                        "最初の LM 構成が働いていません。モデルを読めない可能性があるので止めます（{reason}）"
                    )));
                }
                self.failures.push(reason);
            } else {
                self.lm_working_configs += 1;
            }
        }
        Ok(())
    }

    fn write_conf(&self, name: &str, config: &Config) -> Result<PathBuf, XtaskError> {
        let conf_dir = self.out.join("conf");
        create_dir(&conf_dir)?;
        let path = conf_dir.join(format!("{name}.conf"));
        write_file(&path, &config.ranker_config())?;
        Ok(path)
    }

    /// probe を 1 構成で測る（セットの測定と同じ `ikari-eval` と締め切り。結果は `probe/<構成>.tsv`、標準エラーは `.err`）
    fn run_probes(
        &mut self,
        name: &str,
        config: Option<&Config>,
        probes: &[Probe],
    ) -> Result<(), XtaskError> {
        let dir = self.out.join("probe");
        create_dir(&dir)?;
        let set_path = dir.join("probes.tsv");
        write_file(&set_path, &probe_set(probes))?;
        let conf_path = match config {
            Some(c) => Some(self.write_conf(name, c)?),
            None => None,
        };
        let base = dir.join(name);
        if with_ext(&base, DONE_EXT).exists() {
            return Ok(());
        }
        println!("==> probe {name}");
        if self.measure(
            &format!("probe {name}"),
            &set_path,
            conf_path.as_deref(),
            &base,
        )? {
            write_file(&with_ext(&base, DONE_EXT), "")?;
        }
        Ok(())
    }
}

/// `--out` の排他。同じ場所を 2 つの実行が同時に測らないための印（終わると消える）
struct LockGuard(PathBuf);

impl LockGuard {
    fn acquire(out: &Path) -> Result<Self, XtaskError> {
        let path = out.join(LOCK_FILE);
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                use std::io::Write;
                let _ = writeln!(file, "{}", std::process::id());
                Ok(Self(path))
            }
            Err(e) => Err(XtaskError(format!(
                "{} を使っている実行があります（{e}）。ほかに動いていなければ、このファイルを消してください",
                path.display()
            ))),
        }
    }
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn absolute(path: &Path) -> Result<PathBuf, XtaskError> {
    std::path::absolute(path)
        .map_err(|e| XtaskError(format!("パスを絶対にできません: {}: {e}", path.display())))
}

pub fn run(args: Args) -> Result<(), XtaskError> {
    let root = repo_root();
    let configs = parse_configs(&args.configs)?;
    // 作業ディレクトリが変わっても同じものを指すよう、最初に絶対パスにする
    let out = absolute(&args.out)?;
    let probes = match &args.probe_file {
        Some(path) => {
            let path = absolute(path)?;
            let text = fs::read_to_string(&path)
                .map_err(|e| XtaskError(format!("{} を読めません: {e}", path.display())))?;
            Some(parse_probes(&text)?)
        }
        None => None,
    };
    let mut order = vec![BASELINE.to_owned()];
    order.extend(configs.iter().map(Config::name));

    let mut failures = Vec::new();
    if !args.report_only {
        let model_dir = absolute(args.model_dir.as_deref().unwrap_or(Path::new("")))?;
        if !model_dir.is_dir() {
            return Err(XtaskError(format!(
                "--model-dir がディレクトリではありません: {}",
                model_dir.display()
            )));
        }
        let dict = match &args.dict {
            Some(d) => absolute(d)?,
            None => root.join(DEFAULT_DICT),
        };
        let sets = list_sets(&root.join(SETS_DIR), &args.sets, args.skip_carry)?;
        create_dir(&out)?;
        let _lock = LockGuard::acquire(&out)?;
        build(&root, "ikari-eval")?;

        // 条件を書く。前回と違えば止める（古い結果が混ざらないように）
        let manifest = build_manifest(&Conditions {
            root: &root,
            model_dir: &model_dir,
            dict: &dict,
            compute: &args.compute,
            sets: &sets,
            probes: probes.as_deref(),
        })?;
        let manifest_path = out.join(MANIFEST_FILE);
        let mut merged = manifest.clone();
        match fs::read_to_string(&manifest_path) {
            Ok(text) => {
                let old = parse_manifest(&text);
                let conflicts = manifest_conflicts(&old, &manifest);
                if !conflicts.is_empty() {
                    return Err(XtaskError(format!(
                        "{} の測定条件が前回と違います。古い結果が混ざるので止めます。別の --out を使ってください:\n  {}",
                        out.display(),
                        conflicts.join("\n  ")
                    )));
                }
                merged.extend(old.into_iter().filter(|(k, _)| !manifest.contains_key(k)));
            }
            Err(_) => {
                let has_results =
                    fs::read_dir(out.join("res")).is_ok_and(|mut d| d.next().is_some());
                if has_results {
                    return Err(XtaskError(format!(
                        "{} に manifest.txt のない結果があります（古い出力）。別の --out を使ってください（表だけなら --report-only）",
                        out.display()
                    )));
                }
            }
        }
        // 途中で止まっても壊れた manifest が残らないよう、一時ファイル経由で置き換える
        let tmp = out.join(format!(".{MANIFEST_FILE}.tmp"));
        write_file(&tmp, &render_manifest(&merged))?;
        fs::rename(&tmp, &manifest_path)
            .map_err(|e| XtaskError(format!("{} を置けません: {e}", manifest_path.display())))?;

        let targets = target_dir(&root).join("release");
        let res_dir = out.join("res");
        let existing_lm: usize = configs
            .iter()
            .map(|c| read_results(&res_dir, &c.name()).len())
            .sum();
        let mut runner = Runner {
            root: &root,
            model_dir: &model_dir,
            compute: &args.compute,
            dict,
            eval_bin: targets.join(format!("ikari-eval{}", std::env::consts::EXE_SUFFIX)),
            out: out.clone(),
            timeout: Duration::from_secs(args.set_timeout_secs),
            lm_successes: existing_lm,
            lm_working_configs: 0,
            failures: Vec::new(),
        };
        runner.run_config(BASELINE, None, &sets)?;
        for config in &configs {
            runner.run_config(&config.name(), Some(config), &sets)?;
        }
        if let Some(probes) = &probes {
            runner.run_probes(BASELINE, None, probes)?;
            for config in &configs {
                runner.run_probes(&config.name(), Some(config), probes)?;
            }
        }
        failures = runner.failures;
    }

    // 集計。summary.tsv は終わったセットから毎回作り直す（再開しても同じ並び）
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
    create_dir(&out)?;
    let summary_path = out.join("summary.tsv");
    write_file(&summary_path, &summary)?;

    let mut report = render_comparison(&compare(&order, &results));
    if let Some(probes) = &probes {
        let mut ranks = BTreeMap::new();
        for name in &order {
            let Ok(text) = fs::read_to_string(out.join("probe").join(format!("{name}.tsv"))) else {
                // 測定の失敗はすでに数えてある（二重に数えない）
                let counted = failures
                    .iter()
                    .any(|f| f.starts_with(&format!("probe {name}")));
                if !args.report_only && !counted {
                    failures.push(format!("probe {name}: 結果がありません"));
                }
                continue;
            };
            match probe_ranks(&text, probes) {
                Ok(list) => {
                    for (i, rank) in list.into_iter().enumerate() {
                        ranks.insert((name.clone(), i), rank);
                    }
                }
                Err(message) => failures.push(format!("probe {name}: {message}")),
            }
        }
        report.push('\n');
        report.push_str(&render_probes(probes, &order, &ranks));
    }
    if !failures.is_empty() {
        report.push_str(&format!(
            "\n## 失敗（{} 件）\n\n{}\n",
            failures.len(),
            failures
                .iter()
                .map(|f| format!("- {f}"))
                .collect::<Vec<_>>()
                .join("\n")
        ));
    }
    let report_path = out.join("report.md");
    write_file(&report_path, &report)?;
    println!("\n{report}");
    println!(
        "summary: {}\nreport: {}",
        summary_path.display(),
        report_path.display()
    );
    if failures.is_empty() {
        Ok(())
    } else {
        Err(XtaskError(format!(
            "{} 件の測定が失敗しました（report.md の「失敗」）",
            failures.len()
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CASES_HEADER: &str =
        "id\tkind\tcontext\treading\texpected\ttop1\trank\tcold_ms\twarm_p99_ms\ttags\tsplit\n";

    const CASES_HEADER_CONF: &str = "id\tkind\tcontext\treading\texpected\ttop1\trank\tcold_ms\twarm_p99_ms\ttags\tsplit\tconfident\n";

    fn cases(rows: &[(&str, &str)]) -> String {
        let mut text = String::from(CASES_HEADER);
        for (rank, split) in rows {
            text.push_str(&format!(
                "x\t守る\t\tよみ\t語\t語\t{rank}\t1.0\t1.0\tt\t{split}\n"
            ));
        }
        text
    }

    fn probe_cases(rows: &[(&str, &str, &str, &str, &str)]) -> String {
        let mut text = String::from(CASES_HEADER);
        for (id, ctx, reading, expected, rank) in rows {
            text.push_str(&format!(
                "{id}\t守る\t{ctx}\t{reading}\t{expected}\t語\t{rank}\t1\t1\t\tdev\n"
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
                test_top1: 1,
                ..Tally::default()
            }
        );
        assert_eq!(tally("header only\n"), Tally::default());
        // CRLF でも数が変わらない
        assert_eq!(tally(&cases(&[("1", "dev")]).replace('\n', "\r\n")).top1, 1);
    }

    #[test]
    fn tally_counts_confident_rows() {
        let row = |rank: &str, flag: &str| {
            format!("x\t守る\t\tよみ\t語\t語\t{rank}\t1\t1\tt\tdev\t{flag}\n")
        };
        let text = format!(
            "{CASES_HEADER_CONF}{}{}{}{}",
            row("1", "1"),
            row("2", "1"),
            row("1", "0"),
            row("", "0")
        );
        let t = tally(&text);
        assert_eq!(
            (t.n, t.confident_n, t.confident, t.confident_wrong),
            (4, 4, 2, 1)
        );
        assert_eq!(confident_rates(&t), Some((0.5, 0.5)));
        // 古い出力（confident 列なし）は数えない
        let old = tally(&cases(&[("1", "dev")]));
        assert_eq!(old.confident_n, 0);
        assert_eq!(confident_rates(&old), None);
        assert_eq!(confident_cells(&old).0, "-");
    }

    #[test]
    fn lm_line_is_parsed() {
        let md = "# x\n- LM: 呼び出し 147 / 時間切れ 3 (2.0%) / 遅れて届いた結果の利用 0\n";
        assert_eq!(parse_lm_line(md), Some((147, 3)));
        assert_eq!(parse_lm_line("- 構成: lm=x\n"), None);
    }

    #[test]
    fn summary_line_matches_the_shell_columns() {
        let t = Tally {
            n: 70,
            top1: 66,
            ..Tally::default()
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
    fn parse_configs_normalizes_and_rejects_bad_input() {
        assert!(parse_configs("").is_err());
        assert!(parse_configs("a=2.0").is_err());
        assert!(parse_configs("a=x,t=1").is_err());
        assert!(parse_configs("a=-1,t=1").is_err());
        assert!(parse_configs("a=nan,t=1").is_err());
        assert!(parse_configs("a=inf,t=1").is_err());
        assert!(parse_configs("a=1,t=-5").is_err());
        assert!(parse_configs("a=1,t=0").is_err());
        assert!(parse_configs("b=1,t=1").is_err());
        assert!(parse_configs("a=1,t=1;a=1,t=1").is_err());
        // a=2 と a=2.0 は同じ構成
        assert!(parse_configs("a=2,t=6000;a=2.0,t=6000").is_err());
        assert_eq!(parse_configs("a=2,t=6000").unwrap()[0].name(), "a2.0_t6000");
        assert_eq!(parse_configs(" a=1 , t=2 ; ").unwrap().len(), 1);
        // t=unlimited は上限なし。名前と ranker-config に出る
        let c = &parse_configs("a=2,t=unlimited").unwrap()[0];
        assert_eq!(c.name(), "a2.0_tunlimited");
        assert_eq!(c.ranker_config(), "lm.alpha=2.0\nlm.max_total=unlimited\n");
        assert!(parse_configs("a=2,t=Unlimited").is_err());
    }

    fn t(top1: u32, dev_top1: u32) -> Tally {
        Tally {
            n: 10,
            top1,
            dev_n: 6,
            dev_top1,
            test_n: 4,
            test_top1: top1 - dev_top1,
            ..Tally::default()
        }
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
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
        let mut slow = t(6, 4);
        slow.lm_calls = 100;
        slow.lm_timeouts = 5;
        results.insert(
            "a1".into(),
            BTreeMap::from([("a".into(), slow), ("b".into(), t(8, 5))]),
        );
        results.insert("a2".into(), BTreeMap::new());
        let c = compare(&names(&["nolm", "a1", "a2"]), &results);
        assert_eq!(c.common, ["a", "b"]);
        assert_eq!(c.empty, ["a2"]);
        assert_eq!(c.uneven, ["c"]);
        let a1 = &c.rows[1];
        assert_eq!(
            (a1.total.top1, a1.diff, a1.improved, a1.worsened),
            (14, Some(1), Some(3), Some(2))
        );
        assert_eq!(a1.worst, [("a".to_owned(), -2)]);
        assert_eq!(c.rows[0].diff, Some(0));
        let md = render_comparison(&c);
        assert!(md.contains("共通の 2 セット"));
        assert!(md.contains("| a1 | 14 / 20 | +1 |"));
        assert!(md.contains("| 100 | 5 (5.0%) |"));
        assert!(md.contains("注意: a1 は LM の時間切れが 5.0%"));
        assert!(!md.contains("注意: nolm"));
        assert!(md.contains("- a1: a (-2)"));
        assert!(md.contains("結果がないので比べから外した構成: a2"));
        assert!(md.contains("全構成には揃っていないので比べから外したセット: c"));
    }

    #[test]
    fn compare_without_baseline_shows_dashes() {
        let results = Results::from([("x".into(), BTreeMap::from([("a".into(), t(5, 3))]))]);
        let c = compare(&names(&["nolm", "x"]), &results);
        assert!(c.no_baseline);
        assert_eq!(c.rows[0].diff, None);
        let md = render_comparison(&c);
        assert!(md.contains("| x | 5 / 10 | - |"));
        assert!(md.contains("差は出せません"));
    }

    #[test]
    fn compare_drops_sets_with_different_n() {
        let mut other = t(5, 3);
        other.n = 11;
        let results = Results::from([
            (
                "nolm".into(),
                BTreeMap::from([("a".into(), t(5, 3)), ("b".into(), t(5, 3))]),
            ),
            (
                "x".into(),
                BTreeMap::from([("a".into(), other), ("b".into(), t(6, 3))]),
            ),
        ]);
        let c = compare(&names(&["nolm", "x"]), &results);
        assert_eq!(c.common, ["b"]);
        assert_eq!(c.mismatched, ["a"]);
        assert!(render_comparison(&c).contains("n が違うので比べから外したセット: a"));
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
        let c = compare(&names(&["nolm", "x"]), &results);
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
        assert!(parse_probes("a\t\tよみ\tあ|い\n").is_err());
        // CRLF のファイルでも読める
        assert_eq!(parse_probes(&text.replace('\n', "\r\n")).unwrap(), probes);
        let set = probe_set(&probes);
        assert!(set.contains("p1\t守る\t\t\t調べものを\tはじめて\t始めて\thajimete\n"));
        let ok = probe_cases(&[
            ("p0", "", "さいこうする", "再考する", "3"),
            ("p1", "調べものを", "はじめて", "始めて", ""),
        ]);
        assert_eq!(probe_ranks(&ok, &probes).unwrap(), [Some(3), None]);
        // 古い結果（読みが違う、行が足りない、知らない id）は誤り
        let stale = probe_cases(&[
            ("p0", "", "さいこう", "再考する", "3"),
            ("p1", "調べものを", "はじめて", "始めて", "1"),
        ]);
        assert!(probe_ranks(&stale, &probes).is_err());
        assert!(
            probe_ranks(
                &probe_cases(&[("p0", "", "さいこうする", "再考する", "3")]),
                &probes
            )
            .is_err()
        );
        assert!(probe_ranks(&probe_cases(&[("p9", "", "x", "y", "1")]), &probes).is_err());
        let ranks = BTreeMap::from([
            (("nolm".to_owned(), 0), Some(3)),
            (("nolm".to_owned(), 1), None),
        ]);
        let md = render_probes(&probes, &["nolm".to_owned(), "a1".to_owned()], &ranks);
        assert!(md.contains("| saikou | なし | さいこうする | 再考する | 3 | - |"));
        assert!(md.contains("| hajimete | 調べものを | はじめて | 始めて | 圏外 | - |"));
    }

    #[test]
    fn measure_paths_keep_the_dot_in_config_names() {
        // 回帰: `with_extension` だと a2.0_t6000.tsv が a2.tsv になる
        let base = Path::new("/x/probe/a2.0_t6000");
        assert_eq!(
            PathBuf::from(format!("{}.{}", base.display(), "tsv")),
            Path::new("/x/probe/a2.0_t6000.tsv")
        );
    }

    #[test]
    fn lm_not_working_is_detected() {
        // セット単位: 呼び出し 0 件は正当（失敗にしない）。少数の全部時間切れは注意に回す
        assert!(lm_not_working(None).is_none());
        assert!(lm_not_working(Some((0, 0))).is_none());
        assert!(lm_not_working(Some((5, 5))).is_none());
        assert!(lm_not_working(Some((20, 20))).is_some());
        assert!(lm_not_working(Some((147, 146))).is_none());
        // 構成単位
        assert!(lm_config_not_working(0, 0).is_some());
        assert!(lm_config_not_working(30, 30).is_some());
        assert!(lm_config_not_working(1000, 3).is_none());
    }

    #[test]
    fn configs_reject_negative_zero() {
        assert!(parse_configs("a=-0.0,t=1").is_err());
        assert!(parse_configs("a=0,t=1").is_ok());
    }

    #[test]
    fn hash_tree_skips_dotfiles_and_rejects_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("f"), "x").unwrap();
        let before = hash_tree(dir.path()).unwrap();
        fs::write(dir.path().join(".DS_Store"), "junk").unwrap();
        assert_eq!(hash_tree(dir.path()).unwrap(), before);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("f", dir.path().join("link")).unwrap();
            assert!(hash_tree(dir.path()).is_err());
        }
    }

    #[test]
    fn lock_is_exclusive_and_released() {
        let dir = tempfile::tempdir().unwrap();
        let first = LockGuard::acquire(dir.path()).unwrap();
        assert!(LockGuard::acquire(dir.path()).is_err());
        drop(first);
        assert!(LockGuard::acquire(dir.path()).is_ok());
    }

    #[test]
    fn with_ext_keeps_dots() {
        assert_eq!(
            with_ext(Path::new("/x/a2.0_t6000"), "done"),
            Path::new("/x/a2.0_t6000.done")
        );
    }

    #[test]
    fn manifest_roundtrip_and_conflicts() {
        let old = Manifest::from([
            ("model_sha256".to_owned(), "aaa".to_owned()),
            ("info.model_dir".to_owned(), "/old".to_owned()),
            ("set.a".to_owned(), "1".to_owned()),
        ]);
        assert_eq!(parse_manifest(&render_manifest(&old)), old);
        // パスの違い（info.）と、セットが増えるのはよい
        let same = Manifest::from([
            ("model_sha256".to_owned(), "aaa".to_owned()),
            ("info.model_dir".to_owned(), "/new".to_owned()),
            ("set.a".to_owned(), "1".to_owned()),
            ("set.b".to_owned(), "2".to_owned()),
        ]);
        assert!(manifest_conflicts(&old, &same).is_empty());
        // モデルの中身やセットの中身が違えば止める
        let changed = Manifest::from([
            ("model_sha256".to_owned(), "bbb".to_owned()),
            ("set.a".to_owned(), "9".to_owned()),
        ]);
        let conflicts = manifest_conflicts(&old, &changed);
        assert_eq!(conflicts.len(), 2);
        assert!(conflicts[0].contains("model_sha256"));
    }

    #[test]
    fn manifest_paths_never_carry_an_absolute_path() {
        let home = Path::new("/home/someone");
        assert_eq!(
            manifest_path_text_with_home(Path::new("/home/someone/m/zenz"), Some(home)),
            "~/m/zenz"
        );
        let outside = manifest_path_text_with_home(Path::new("/data/m/zenz"), Some(home));
        assert_eq!(outside, "<dir>/zenz");
        assert!(!outside.contains("/data"));
        assert_eq!(
            manifest_path_text_with_home(Path::new("/x/y"), None),
            "<dir>/y"
        );
    }

    #[test]
    fn hash_tree_depends_on_content_and_names() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("sub")).unwrap();
        fs::write(dir.path().join("sub/f"), "x").unwrap();
        let before = hash_tree(dir.path()).unwrap();
        assert_eq!(hash_tree(dir.path()).unwrap(), before);
        fs::write(dir.path().join("sub/f"), "y").unwrap();
        assert_ne!(hash_tree(dir.path()).unwrap(), before);
    }

    #[test]
    fn read_results_uses_only_done_sets_and_lm_stats() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("a1");
        fs::create_dir_all(&cfg).unwrap();
        fs::write(cfg.join("s1.tsv"), cases(&[("1", "dev"), ("3", "test")])).unwrap();
        fs::write(cfg.join("s1.done"), "").unwrap();
        fs::write(
            cfg.join("s1.md"),
            "- LM: 呼び出し 10 / 時間切れ 2 (20.0%) / 遅れて届いた結果の利用 0\n",
        )
        .unwrap();
        fs::write(cfg.join("s2.tsv"), cases(&[("1", "dev")])).unwrap();
        let map = read_results(dir.path(), "a1");
        assert_eq!(map.keys().collect::<Vec<_>>(), ["s1"]);
        assert_eq!(map["s1"].top1, 1);
        assert_eq!((map["s1"].lm_calls, map["s1"].lm_timeouts), (10, 2));
        assert!(read_results(dir.path(), "missing").is_empty());
    }

    #[test]
    fn list_sets_filters() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["weekday", "verbs", "segments", "carry-chat"] {
            fs::write(dir.path().join(format!("{name}.tsv")), "").unwrap();
        }
        fs::write(dir.path().join("README.md"), "").unwrap();
        let all = list_sets(dir.path(), &[], false).unwrap();
        assert_eq!(all, ["carry-chat", "verbs", "weekday"]);
        assert_eq!(
            list_sets(dir.path(), &[], true).unwrap(),
            ["verbs", "weekday"]
        );
        assert_eq!(
            list_sets(dir.path(), &names(&["weekday"]), false).unwrap(),
            ["weekday"]
        );
        assert!(list_sets(dir.path(), &names(&["segments"]), false).is_err());
        assert!(list_sets(dir.path(), &names(&["nonexistent"]), false).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn timeout_kills_the_child_and_exit_codes_are_judged() {
        let mut sleeper = Command::new("sleep");
        sleeper.arg("30");
        let started = Instant::now();
        let outcome = run_with_timeout(&mut sleeper, Duration::from_millis(300)).unwrap();
        assert!(matches!(outcome, Outcome::TimedOut));
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(!is_ok(&outcome));
        for (code, ok) in [(0, true), (1, true), (2, false), (137, false)] {
            let mut sh = Command::new("sh");
            sh.args(["-c", &format!("exit {code}")]);
            let outcome = run_with_timeout(&mut sh, Duration::from_secs(10)).unwrap();
            assert_eq!(is_ok(&outcome), ok, "exit {code}");
        }
    }
}
