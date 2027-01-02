//! `ikari-eval`: 評価セットを実行して Markdown のレポートを stdout に出す（ADR 0001 §6.2、ADR 0002 §15）。
//!
//! 終了コード: 0 = 成功、1 = 基準を満たさない（`--min-top1`、`--fail-on-regression`、`--profile-ab` の
//! 回帰、`--scenario` の失敗）、2 = 実行できなかった（ファイルが読めない、設定が不正など）。

use std::collections::HashSet;
use std::error::Error;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::Duration;

use clap::Parser;
use ikari_core::user::{RecentClock, today_unix_day};
use ikari_core::{Grammar, Profile, open_dir};
use ikari_engine::{CONFIDENT_GAP_WITH_LM, CONFIDENT_GAP_WITHOUT_LM};
use ikari_eval::ab::{render_profile_ab, run_profile_ab};
use ikari_eval::ajimee::load_ajimee;
use ikari_eval::align::{build_overrides, load_align_cases, write_align};
use ikari_eval::boundary::{evaluate_boundaries, render_boundaries};
use ikari_eval::compare::{compare_tables, load_table, render_comparison};
use ikari_eval::gates::{
    check_min_top1, find_regressions, load_baseline, parse_threshold, render_regressions,
};
use ikari_eval::holdout::{DEFAULT_CONTEXT_CHARS, holdout_cases, read_holdout};
use ikari_eval::ops::{OpsCase, OpsConfig, evaluate_ops, load_ops_cases, render_ops, worse_cases};
use ikari_eval::reach::{mark_unreachable, unreachable_ids};
use ikari_eval::reading::{evaluate_readings, pairs_from_cases, render_readings};
use ikari_eval::resolve_keys::{load_key_rows, load_keys, write_resolve_keys};
use ikari_eval::scenario::{ConverterHost, load_scenario, render_scenario, run_scenario};
use ikari_eval::segment_engine::CoreSegmentEngine;
use ikari_eval::setup::{
    ProfileChoice, Setup, SetupOptions, build, default_postal_path, default_vectors_path,
    preset_profile,
};
use ikari_eval::{
    EvalCase, EvalConfig, ReportMeta, RunOptions, SegmentCase, SplitSel, filter_cases, load_cases,
    load_segment_cases, render_cases_tsv, render_markdown, rss, run_with, summarize,
};
use ikari_stack::RankerSet;

mod args;

use args::{
    AlignArgs, ClauseOpsArgs, Cli, Command, EngineArgs, OpsArgs, ReachArgs, ReadingArgs,
    ReplayArgs, ResolveKeysArgs, RetentionArgs, RunArgs, SegmentsArgs, SetFormat, SplitArg,
};

const DICT_DIR_ENV: &str = "IKARI_DICT_DIR";
const DEFAULT_DICT_DIR: &str = "data/build/dict";
const DEFAULT_SET_PATH: &str = "eval/sets/homophones.tsv";
const DEFAULT_AJIMEE_PATH: &str = "data/raw/ajimee/evaluation_items.json";
const META_SOURCE_KEY: &str = "source=";
const UNKNOWN_SOURCE: &str = "(unknown)";
/// `reading` の既定のセット（表記と読みの組が取れる既存のセット）
const DEFAULT_READING_SETS: [&str; 4] = [
    "eval/sets/homophones.tsv",
    "eval/sets/homophones-ext.tsv",
    "eval/sets/hiragana.tsv",
    "eval/sets/katakana-suffix.tsv",
];
/// 候補ウィンドウの番号キーの数（`ConvertOptions.page_size` の上限）
const MAX_PAGE_SIZE: usize = 9;
const EXIT_GATE_FAILED: u8 = 1;
const EXIT_ERROR: u8 = 2;

fn dict_dir(arg: Option<PathBuf>) -> PathBuf {
    arg.or_else(|| std::env::var_os(DICT_DIR_ENV).map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from(DEFAULT_DICT_DIR))
}

/// 辞書の meta（`key=value\n`）から source を取り出す
fn source_of(meta: &str) -> String {
    meta.lines()
        .find_map(|l| l.strip_prefix(META_SOURCE_KEY))
        .unwrap_or(UNKNOWN_SOURCE)
        .to_owned()
}

fn read_file(path: &std::path::Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

fn main() -> ExitCode {
    match run_main() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(EXIT_ERROR)
        }
    }
}

fn run_main() -> Result<ExitCode, Box<dyn Error>> {
    let cli = Cli::parse();
    match cli.command {
        Some(Command::Compare { a, b }) => {
            let ta = load_table(&read_file(&a)?).map_err(|e| format!("{}: {e}", a.display()))?;
            let tb = load_table(&read_file(&b)?).map_err(|e| format!("{}: {e}", b.display()))?;
            print!(
                "{}",
                render_comparison(
                    &compare_tables(&ta, &tb),
                    &a.display().to_string(),
                    &b.display().to_string()
                )
            );
            Ok(ExitCode::SUCCESS)
        }
        Some(Command::Reach(args)) => run_reach(args),
        Some(Command::Segments(args)) => run_segments(args),
        Some(Command::Ops(args)) => run_ops(args),
        Some(Command::ClauseOps(args)) => run_clause_ops(args),
        Some(Command::Reading(args)) => run_reading(args),
        Some(Command::Align(args)) => run_align(args),
        Some(Command::ResolveKeys(args)) => run_resolve_keys(args),
        Some(Command::Replay(args)) => run_replay_mode(args),
        Some(Command::Retention(args)) => run_retention(*args),
        None => run_eval(cli.run),
    }
}

fn open_setup(
    dict_dir: &std::path::Path,
    args: &RunArgs,
    description_suffix: &mut String,
) -> Result<(Setup, String, u64), Box<dyn Error>> {
    let loaded = open_dir(dict_dir)
        .map_err(|e| format!("cannot open dictionary {}: {e}", dict_dir.display()))?;
    let source = source_of(loaded.dict.meta());
    let grammar_id = loaded.grammar.grammar_id();
    let (mark_list, mark_mode) = load_mark_list(args)?;
    let opts = SetupOptions {
        mark_list,
        mark_mode,
        ranker: Some(args.ranker),
        no_analyzer: args.no_analyzer,
        vectors: args.vectors.clone(),
        default_vectors: Some(default_vectors_path(dict_dir)),
        ranker_config: args.ranker_config.clone(),
        lm: args.lm.clone(),
        lm_host: args.lm_host.clone(),
        compute: args.compute,
        lm_budget_ms: args.lm_budget_ms,
        learning_backoff_full_match: args.learning_backoff_m,
        user_dir: args.user_dir.clone(),
        clock: None,
        learned_reserve: None,
        packs: !args.no_packs,
        postal_tsv: Some(
            args.postal
                .clone()
                .unwrap_or_else(|| default_postal_path(dict_dir)),
        ),
    };
    let setup = build(loaded.dict, loaded.grammar, &opts)?;
    description_suffix.push_str(&setup.description);
    Ok((setup, source, grammar_id))
}

/// `--mark-list` を読む（ADR 0090 段 2b）。付けなければ (None, 既定)
fn load_mark_list(
    args: &RunArgs,
) -> Result<(Option<ikari_core::MarkList>, ikari_core::MarkMode), Box<dyn Error>> {
    let mode = ikari_core::MarkMode::from_name(&args.mark_mode)
        .ok_or_else(|| format!("--mark-mode: unknown mode {}", args.mark_mode))?;
    let Some(path) = &args.mark_list else {
        return Ok((None, mode));
    };
    let list = ikari_core::MarkList::parse(&read_file(path)?)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((Some(list), mode))
}

fn load_case_set(
    args: &RunArgs,
    dict_dir: &std::path::Path,
) -> Result<(Vec<EvalCase>, String), Box<dyn Error>> {
    if let Some(dir) = &args.ingest_holdout {
        // アライメントはシステム辞書で行う（取り込み時のユーザー辞書の語は未知語になり、その文は除かれる）
        let loaded = open_dir(dict_dir)
            .map_err(|e| format!("cannot open dictionary {}: {e}", dict_dir.display()))?;
        let sentences = read_holdout(dir, &*loaded.dict, &*loaded.grammar)?;
        return Ok((
            holdout_cases(&sentences, DEFAULT_CONTEXT_CHARS),
            format!("ingest-holdout:{}", dir.display()),
        ));
    }
    let (path, loaded) = match args.set_format {
        SetFormat::Ikari => {
            let p = args
                .set
                .clone()
                .unwrap_or_else(|| PathBuf::from(DEFAULT_SET_PATH));
            let cases = load_cases(&read_file(&p)?)?;
            (p, cases)
        }
        SetFormat::Ajimee => {
            let p = args
                .set
                .clone()
                .unwrap_or_else(|| PathBuf::from(DEFAULT_AJIMEE_PATH));
            let cases =
                load_ajimee(&read_file(&p)?).map_err(|e| format!("{}: {e}", p.display()))?;
            (p, cases)
        }
    };
    Ok((loaded, path.display().to_string()))
}

fn run_eval(args: RunArgs) -> Result<ExitCode, Box<dyn Error>> {
    let is_debug = cfg!(debug_assertions);
    if is_debug {
        eprintln!(
            "warning: debug ビルドです。応答時間は参考値です（--release で実行してください）"
        );
    }
    let min_top1 = args
        .min_top1
        .as_deref()
        .map(parse_threshold)
        .transpose()
        .map_err(|e| format!("--min-top1: {e}"))?;
    let baseline = match &args.baseline {
        Some(p) => {
            Some(load_baseline(&read_file(p)?).map_err(|e| format!("{}: {e}", p.display()))?)
        }
        None => None,
    };

    // シナリオは自前のステップを持つので、評価セット（既定は cwd 相対のパス）は読まない
    let dir = dict_dir(args.dict.clone());
    let (all_cases, set_label) = if args.scenario.is_some() {
        (Vec::new(), String::new())
    } else {
        load_case_set(&args, &dir)?
    };
    let split = match args.split {
        SplitArg::Dev => SplitSel::Dev,
        SplitArg::Test => SplitSel::Test,
        SplitArg::All => SplitSel::All,
    };
    let filtered = filter_cases(all_cases, split, args.include_unreachable);

    let mut config_line = String::new();
    let (setup, source, grammar_id) = open_setup(&dir, &args, &mut config_line)?;

    let profile = match args.profile.as_deref() {
        None => ProfileChoice::PerCase,
        Some(p) => ProfileChoice::parse(p),
    };
    // 同梱プリセットの読み込みは、必要なときだけ行う（cost のときはケースの profile 列を使わない）
    let use_profiles = match (&profile, args.ranker) {
        (ProfileChoice::None, _) => false,
        (ProfileChoice::Named(_), _) => true,
        (ProfileChoice::PerCase, RankerSet::Full) => true,
        (ProfileChoice::PerCase, _) => false,
    } || args.profile_ab;
    let resolver = |name: &str| -> Option<Arc<Profile>> { preset_profile(name) };
    let forced = match &profile {
        ProfileChoice::Named(n) => Some(n.as_str()),
        _ => None,
    };
    let profile_label = match &profile {
        ProfileChoice::None => "none".to_owned(),
        ProfileChoice::Named(n) => format!("forced:{n}"),
        ProfileChoice::PerCase if use_profiles => "per-case".to_owned(),
        ProfileChoice::PerCase => "off".to_owned(),
    };
    config_line.push_str(&format!(" profile={profile_label}"));

    let cfg = EvalConfig {
        max_rank: args.max_rank,
        repeat: args.repeat,
    };

    if let Some(path) = &args.scenario {
        return run_scenario_mode(&args, &setup, path, &cfg);
    }

    let opts = RunOptions {
        resolver: use_profiles.then_some(&resolver as ikari_eval::ProfileResolver<'_>),
        forced_profile: forced,
        lm_deadline: args.lm_deadline_ms.map(std::time::Duration::from_millis),
        carry: Some(args.carry_params()),
    };
    let results = run_with(&setup.converter, &filtered.cases, &cfg, &opts);
    let summary = summarize(&results);
    // LM を付けた評価はエンジンの LM ありのしきい値、なしは LM なしの値（既定。--confident-gap で上書き）
    let confident_gap = args.confident_gap.unwrap_or(if setup.lm_report.is_some() {
        CONFIDENT_GAP_WITH_LM
    } else {
        CONFIDENT_GAP_WITHOUT_LM
    });
    let meta = ReportMeta {
        set_path: set_label,
        dict_source: source,
        grammar_id,
        ranker: setup.ranker_name.clone(),
        build: if is_debug { "debug" } else { "release" }.to_owned(),
        repeat: cfg.repeat,
        max_rank: cfg.max_rank,
        config: config_line,
        split: split.as_str().to_owned(),
        excluded_unreachable: filtered.excluded_unreachable,
        max_rss_bytes: rss::max_rss_bytes(),
        lm: setup.lm_report.as_ref().map(|f| f()),
        confident_gap: Some(confident_gap),
        mark_list: args.mark_list.as_ref().map(|p| {
            let name = p.file_name().map_or_else(
                || p.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
            format!("{name} mode={}", args.mark_mode)
        }),
    };
    print!("{}", render_markdown(&summary, &results, &meta));
    if let Some(f) = &setup.lm_timings {
        eprintln!("{}", f());
    }

    let mut failures: Vec<String> = Vec::new();

    if args.profile_ab {
        let ab = run_profile_ab(&setup.converter, &filtered.cases, &cfg, &resolver, forced);
        print!("{}", render_profile_ab(&ab));
        let guards = ab.guard_regressions();
        if !guards.is_empty() {
            failures.push(format!(
                "profile-ab: {} negative/grammar case(s) got worse with a profile: {}",
                guards.len(),
                guards
                    .iter()
                    .map(|g| g.case.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }

    if let Some(b) = &baseline {
        let report = find_regressions(b, &results);
        print!("{}", render_regressions(&report));
        if args.fail_on_regression && !report.regressions.is_empty() {
            failures.push(format!(
                "regression: {} case(s) were first in the baseline but are not now: {}",
                report.regressions.len(),
                report
                    .regressions
                    .iter()
                    .map(|r| r.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }

    if let Some(path) = &args.out_cases {
        std::fs::write(path, render_cases_tsv(&results, confident_gap))
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    }

    if let Some(min) = min_top1
        && let Err(m) = check_min_top1(&summary.overall, min)
    {
        failures.push(m);
    }

    if failures.is_empty() {
        Ok(ExitCode::SUCCESS)
    } else {
        for f in &failures {
            eprintln!("FAIL: {f}");
        }
        Ok(ExitCode::from(EXIT_GATE_FAILED))
    }
}

fn run_scenario_mode(
    args: &RunArgs,
    setup: &Setup,
    path: &std::path::Path,
    cfg: &EvalConfig,
) -> Result<ExitCode, Box<dyn Error>> {
    let steps = load_scenario(&read_file(path)?).map_err(|e| format!("{}: {e}", path.display()))?;
    let store = setup.store.clone();
    let vectors = setup.vectors.clone();
    let today = today_unix_day();
    // 直前ボーナスの時計は手動にして、`wait` の step で進める（ADR 0045）
    let manual_clock = Arc::new(AtomicU64::new(0));
    if let Some(store) = &setup.store {
        store
            .recent()
            .set_clock(RecentClock::Manual(manual_clock.clone()));
        if let Some(max) = args.learning_max_rows {
            store.set_max_rows_for_eval(max);
        }
    }
    let save_store = setup.store.clone();
    let mut host = ConverterHost {
        manual_clock: Some(manual_clock),
        on_save: Some(Box::new(move || {
            if let Some(store) = &save_store
                && let Err(e) = store.save()
            {
                eprintln!("warning: save failed: {e}");
            }
        })),
        converter: &setup.converter,
        lm_deadline: args.lm_deadline_ms.map(std::time::Duration::from_millis),
        carry: Some(args.carry_params()),
        on_commit: move |ev| {
            if let Some(store) = &store {
                store.record(&ev, vectors.as_deref(), today);
            }
        },
    };
    if setup.store.is_none() {
        eprintln!(
            "warning: --ranker cost has no learning, so commit steps are not recorded (use --ranker full)"
        );
    }
    let report = run_scenario(&mut host, &steps, cfg.max_rank);
    print!("{}", render_scenario(&report));
    let failed = report.failures();
    if failed.is_empty() {
        Ok(ExitCode::SUCCESS)
    } else {
        eprintln!(
            "FAIL: scenario: {} step(s) failed (lines {})",
            failed.len(),
            failed
                .iter()
                .map(|o| o.step.line.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
        Ok(ExitCode::from(EXIT_GATE_FAILED))
    }
}

/// 再生の評価（ADR 0065 §3.4）。製品と同じ `Engine` に、本物の時間で Prefetch と Convert を送る
fn run_replay_mode(args: ReplayArgs) -> Result<ExitCode, Box<dyn Error>> {
    use ikari_eval::replay::{
        DEFAULT_QUANTILES, EngineSetup, ReplayEngine, ReplayMeta, ReplayOptions, debug_infer_keys,
        file_name_of, load_average, parse_log_times, parse_quantiles,
        render_cases_tsv as render_replay_cases, render_markdown as render_replay,
        render_segments_markdown, run_replay, summarize as summarize_replay, summarize_segments,
    };

    if !cfg!(feature = "replay-dev") {
        return Err(
            "replay needs a build with the `replay-dev` feature: cargo build --release -p ikari-eval --features lm-metal,replay-dev \
             (on macOS the product engine only uses the LM cage and waits for its port, so without it the LM never becomes ready)"
                .into(),
        );
    }
    let quantiles = match &args.replay_quantiles {
        Some(path) => {
            parse_quantiles(&read_file(path)?).map_err(|e| format!("{}: {e}", path.display()))?
        }
        None => parse_quantiles(DEFAULT_QUANTILES)?,
    };
    let loaded =
        load_cases(&read_file(&args.set)?).map_err(|e| format!("{}: {e}", args.set.display()))?;
    let cases = filter_cases(loaded, split_sel(args.split), false).cases;
    if cases.is_empty() {
        return Err("no cases to replay".into());
    }
    let ranker_config = match &args.ranker_config {
        Some(path) => ikari_stack::read_ranker_config(path).map_err(|e| e.detail())?,
        None => Default::default(),
    };
    let setup = EngineSetup {
        dict_dir: dict_dir(args.dict.clone()),
        lm_model: Some(args.lm.clone()),
        lm_host: args.lm_host.clone(),
        ranker_config: ranker_config.clone(),
        lm_deadline: args.lm_deadline_ms.map(Duration::from_millis),
        engine_log: args.replay_segment_ops_ms.is_some() || args.replay_engine_log.is_some(),
    };
    let segment_ops = args
        .replay_segment_ops_ms
        .map(|ms| (Duration::from_millis(ms), args.replay_segment_op));
    let mut engine = ReplayEngine::open(&setup)?;
    let opts = ReplayOptions {
        seed: args.replay_seed,
        settle: Duration::from_millis(args.replay_settle_ms),
        limit: args.replay_limit,
        segment_ops,
    };
    let load_before = load_average();
    let started = std::time::Instant::now();
    let outcomes = run_replay(&mut engine, &cases, &quantiles, &opts, |done, total| {
        if done % 25 == 0 || done == total {
            eprintln!("replay: {done}/{total}");
        }
    })?;
    let meta = ReplayMeta {
        set_name: file_name_of(&args.set),
        rows_in_set: cases.len(),
        seed: opts.seed,
        settle: opts.settle,
        limit: opts.limit,
        lm_deadline: engine.lm_deadline,
        convert_wait: engine.convert_wait,
        debug_infer: debug_infer_keys(&ranker_config),
        model_name: file_name_of(&args.lm),
        load_before,
        load_after: load_average(),
        elapsed: started.elapsed(),
    };
    print!("{}", render_replay(&meta, &summarize_replay(&outcomes)));
    let log = setup.engine_log.then(|| engine.finish()).flatten();
    if let Some(path) = &args.replay_engine_log {
        let log = log.as_deref().ok_or("the engine wrote no engine.log")?;
        std::fs::write(path, log).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    }
    if segment_ops.is_some() {
        let log = log.unwrap_or_default();
        let times = parse_log_times(&log);
        print!(
            "{}",
            render_segments_markdown(&summarize_segments(&outcomes, &times), segment_ops)
        );
    }
    if let Some(path) = &args.out_cases {
        std::fs::write(path, render_replay_cases(&outcomes))
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    }
    Ok(ExitCode::SUCCESS)
}

/// 文節の評価の subcommand が使う構成を作る（辞書を開いて Converter を組む）
fn open_engine_setup(args: &EngineArgs) -> Result<Setup, Box<dyn Error>> {
    let dir = dict_dir(args.dict.clone());
    let loaded =
        open_dir(&dir).map_err(|e| format!("cannot open dictionary {}: {e}", dir.display()))?;
    let opts = SetupOptions {
        mark_list: None,
        mark_mode: Default::default(),
        ranker: Some(args.ranker),
        no_analyzer: args.no_analyzer,
        vectors: args.vectors.clone(),
        default_vectors: Some(default_vectors_path(&dir)),
        ranker_config: args.ranker_config.clone(),
        lm: args.lm.clone(),
        lm_host: args.lm_host.clone(),
        compute: args.compute,
        lm_budget_ms: args.lm_budget_ms,
        learning_backoff_full_match: None,
        user_dir: args.user_dir.clone(),
        clock: None,
        learned_reserve: None,
        packs: !args.no_packs,
        postal_tsv: Some(
            args.postal
                .clone()
                .unwrap_or_else(|| default_postal_path(&dir)),
        ),
    };
    Ok(build(loaded.dict, loaded.grammar, &opts)?)
}

fn run_retention(mut args: RetentionArgs) -> Result<ExitCode, Box<dyn Error>> {
    use ikari_core::user::{
        PruneOrderFn, default_prune_order, prune_order_unconditional_last,
        prune_order_unconditional_last_by_count,
    };
    use ikari_eval::retention::{
        Retention, RetentionConfig, check_days, items_from_cases, manual_clock, pick_pairs, render,
        render_cost, render_pair_regressions,
    };
    use ikari_eval::retention_synth::{Fillers, SynthSpec, long_context_fillers};
    args.engine.ranker = RankerSet::Full;
    let mut cases = Vec::new();
    for p in &args.sets {
        cases.extend(load_cases(&read_file(p)?).map_err(|e| format!("{}: {e}", p.display()))?);
    }
    let items = items_from_cases(&cases);
    let setup = open_engine_setup(&args.engine)?;
    let store = setup
        .store
        .clone()
        .ok_or("the full ranker has no learning store")?;
    let clock = manual_clock(&store);
    let caps = args
        .caps
        .iter()
        .map(|c| {
            if c == "max" {
                Ok(usize::MAX)
            } else {
                c.parse::<usize>().map_err(|e| format!("--caps {c}: {e}"))
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    let orders: Vec<(String, PruneOrderFn, bool)> = args
        .orders
        .iter()
        .map(|o| {
            let (base, skip_bag) = match o.strip_suffix("+d") {
                Some(base) => (base, true),
                None => (o.as_str(), false),
            };
            match base {
                "current" => Ok((o.clone(), default_prune_order as PruneOrderFn, skip_bag)),
                "c" => Ok((
                    o.clone(),
                    prune_order_unconditional_last as PruneOrderFn,
                    skip_bag,
                )),
                "c2" => Ok((
                    o.clone(),
                    prune_order_unconditional_last_by_count as PruneOrderFn,
                    skip_bag,
                )),
                other => Err(format!(
                    "--orders {other}: expected current, c or c2 (optionally with +d)"
                )),
            }
        })
        .collect::<Result<_, _>>()?;
    let cfg = RetentionConfig {
        targets: args.targets,
        caps,
        ks: args.ks.clone(),
        commits_per_day: args.commits_per_day,
        save_every: args.save_every,
        max_rank: args.max_rank,
        pairs: args.pairs,
        floor_percent: 0,
        max_bytes: args.max_bytes,
    };
    check_days(
        cfg.ks.iter().copied().max().unwrap_or(0),
        cfg.commits_per_day,
    )?;
    let runner = Retention {
        converter: &setup.converter,
        store: &store,
        vectors: setup.vectors.as_deref(),
        clock,
    };
    let candidate_pairs = pick_pairs(&items, cfg.pairs.saturating_mul(2));
    let pair_readings: HashSet<String> = candidate_pairs
        .iter()
        .map(|p| p.0.reading.clone())
        .collect();
    let targets = runner.pick_targets(&items, cfg.targets, cfg.max_rank, &pair_readings);
    let mut pairs = runner.learnable_pairs(&targets, candidate_pairs, cfg.max_rank);
    pairs.truncate(cfg.pairs);
    let mut used: HashSet<String> = targets
        .iter()
        .map(|t| t.reading.clone())
        .chain(pairs.iter().map(|p| p.0.reading.clone()))
        .collect();
    let probes = runner.pick_probes(&items, args.probes, cfg.max_rank, &used);
    used.extend(probes.iter().map(|p| p.reading.clone()));
    let real_fillers: Vec<_> = items
        .iter()
        .filter(|i| !used.contains(i.reading.as_str()))
        .cloned()
        .collect();
    eprintln!(
        "targets={} pairs={} probes={} fillers={} ({})",
        targets.len(),
        pairs.len(),
        probes.len(),
        real_fillers.len(),
        args.fillers
    );
    // 詰め物の元の組（`synth` だけ内容語の数で掃引する）
    let sources: Vec<(String, Fillers)> = match args.fillers.as_str() {
        "synth" => args
            .content_words
            .iter()
            .map(|&cw| {
                (
                    format!("synth 内容語 {cw}"),
                    Fillers::Synth(SynthSpec {
                        content_words: cw,
                        noctx_percent: args.synth_noctx_percent,
                        words: args.synth_words,
                        readings: args.synth_readings,
                        vocab: args.synth_vocab,
                        explicit_percent: args.synth_explicit_percent,
                        seed: args.synth_seed,
                    }),
                )
            })
            .collect(),
        "long" => vec![(
            format!("long {} 字", args.long_context_chars),
            Fillers::Items(long_context_fillers(&real_fillers, args.long_context_chars)),
        )],
        _ => vec![("real".to_owned(), Fillers::Items(real_fillers))],
    };
    for (source_name, fillers) in &sources {
        let by_order: Vec<_> = orders
            .iter()
            .flat_map(|(name, order, skip_bag)| {
                args.floor_percent
                    .iter()
                    .map(move |&f| (name, *order, *skip_bag, f))
            })
            .map(|(name, order, skip_bag, floor)| {
                let cfg = RetentionConfig {
                    floor_percent: floor,
                    ..cfg.clone()
                };
                let results: Vec<_> = cfg
                    .caps
                    .iter()
                    .map(|&cap| {
                        eprintln!("source={source_name} order={name} floor={floor} cap={cap}");
                        runner.run_cap(
                            cap, &targets, &pairs, &probes, fillers, &cfg, order, skip_bag,
                        )
                    })
                    .collect();
                (format!("{name}@{floor}%"), results)
            })
            .collect();
        let label = format!(
            "ranker=full・LM なし、{}、詰め物 {source_name}",
            setup.description
        );
        print!(
            "{}",
            render(&by_order, &cfg, targets.len(), pairs.len(), &label)
        );
        print!("{}", render_cost(&by_order, &cfg));
        print!(
            "{}",
            ikari_eval::reading_rows::render_reading_rows(&by_order)
        );
        print!(
            "{}",
            render_pair_regressions(&by_order, &pairs, args.list_limit)
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn split_sel(arg: SplitArg) -> SplitSel {
    match arg {
        SplitArg::Dev => SplitSel::Dev,
        SplitArg::Test => SplitSel::Test,
        SplitArg::All => SplitSel::All,
    }
}

fn run_segments(args: SegmentsArgs) -> Result<ExitCode, Box<dyn Error>> {
    let sel = split_sel(args.split);
    let cases: Vec<SegmentCase> = load_segment_cases(&read_file(&args.set)?)
        .map_err(|e| format!("{}: {e}", args.set.display()))?
        .into_iter()
        .filter(|c| sel.includes(c.case.split))
        .collect();
    let setup = open_engine_setup(&args.engine)?;
    let engine = CoreSegmentEngine::new(
        &setup.converter,
        args.engine.lm_deadline_ms.map(Duration::from_millis),
    );
    println!(
        "# 文節の区切り: {}（split={}、ranker={}）\n",
        args.set.display(),
        sel.as_str(),
        setup.ranker_name
    );
    let results = evaluate_boundaries(&engine, &cases);
    print!("{}", render_boundaries(&results, &cases));
    Ok(ExitCode::SUCCESS)
}

fn run_clause_ops(args: ClauseOpsArgs) -> Result<ExitCode, Box<dyn Error>> {
    let tsv = read_file(&args.set)?;
    let setup = open_engine_setup(&args.engine)?;
    let rows = ikari_eval::clause_ops::measure(&setup.converter, &tsv)
        .map_err(|e| format!("{}: {e}", args.set.display()))?;
    let baseline = match &args.baseline {
        Some(path) => Some(
            ikari_eval::clause_report::rows_from_tsv(&read_file(path)?)
                .map_err(|e| format!("{}: {e}", path.display()))?,
        ),
        None => None,
    };
    if let Some(path) = &args.rows_out {
        std::fs::write(path, ikari_eval::clause_report::rows_to_tsv(&rows))
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    }
    let ends = ikari_eval::clause_ops::unit_ends(&tsv)?;
    println!(
        "# 区切りと Space の測定: {}（ranker={}）\n",
        args.set.display(),
        setup.ranker_name
    );
    print!(
        "{}",
        ikari_eval::clause_report::render(&rows, &ends, baseline.as_deref())
    );
    Ok(ExitCode::SUCCESS)
}

fn run_ops(args: OpsArgs) -> Result<ExitCode, Box<dyn Error>> {
    if !(1..=MAX_PAGE_SIZE).contains(&args.page_size) {
        return Err(format!("--page-size must be 1..={MAX_PAGE_SIZE}").into());
    }
    let sel = split_sel(args.split);
    let cases: Vec<OpsCase> = load_ops_cases(&read_file(&args.set)?)
        .map_err(|e| format!("{}: {e}", args.set.display()))?
        .into_iter()
        .filter(|c| sel.includes(c.split))
        .collect();
    let setup = open_engine_setup(&args.engine)?;
    let engine = CoreSegmentEngine::new(
        &setup.converter,
        args.engine.lm_deadline_ms.map(Duration::from_millis),
    );
    let cfg = OpsConfig {
        max_rank: args.max_rank,
        page_size: args.page_size,
        max_keys: args.max_keys,
        ..OpsConfig::default()
    };
    println!(
        "# 打鍵数: {}（split={}、ranker={}、max_rank={}、page_size={}）\n",
        args.set.display(),
        sel.as_str(),
        setup.ranker_name,
        cfg.max_rank,
        cfg.page_size
    );
    let results = evaluate_ops(&engine, &cases, &cfg);
    print!("{}", render_ops(&results));
    let worse = worse_cases(&results);
    if args.fail_on_worse && !worse.is_empty() {
        eprintln!(
            "FAIL: ops: {} case(s) need more keys with segments: {}",
            worse.len(),
            worse
                .iter()
                .map(|r| r.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
        return Ok(ExitCode::from(EXIT_GATE_FAILED));
    }
    Ok(ExitCode::SUCCESS)
}

fn run_reading(args: ReadingArgs) -> Result<ExitCode, Box<dyn Error>> {
    let sel = split_sel(args.split);
    let paths: Vec<PathBuf> = if args.sets.is_empty() {
        DEFAULT_READING_SETS.iter().map(PathBuf::from).collect()
    } else {
        args.sets.clone()
    };
    let mut pairs = Vec::new();
    for path in &paths {
        let cases: Vec<EvalCase> = load_cases(&read_file(path)?)
            .map_err(|e| format!("{}: {e}", path.display()))?
            .into_iter()
            .filter(|c| sel.includes(c.split))
            .collect();
        let label = path.file_name().map_or_else(
            || path.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        pairs.extend(pairs_from_cases(&label, &cases));
    }
    let setup = open_engine_setup(&args.engine)?;
    let engine = CoreSegmentEngine::new(
        &setup.converter,
        args.engine.lm_deadline_ms.map(Duration::from_millis),
    );
    println!(
        "# 再変換の読みの推定（split={}、ranker={}）\n",
        sel.as_str(),
        setup.ranker_name
    );
    let results = evaluate_readings(&engine, &pairs);
    print!("{}", render_readings(&results, args.list));
    Ok(ExitCode::SUCCESS)
}

/// 強制アラインメント。学習なし・ユーザー辞書なしの構成（`--user-dir` の扱いは他の評価と同じ）で、
/// 1 件 1 行の JSON を標準出力に出す
fn run_align(args: AlignArgs) -> Result<ExitCode, Box<dyn Error>> {
    let input = load_align_cases(&read_file(&args.tsv)?)
        .map_err(|e| format!("{}: {e}", args.tsv.display()))?;
    if input.skipped_comments > 0 {
        eprintln!(
            "note: skipped {} line(s) starting with `#` (ids must not start with `#`)",
            input.skipped_comments
        );
    }
    let setup = open_engine_setup(&args.engine)?;
    let overridden = match &args.overrides {
        None => None,
        Some(path) => {
            let content = read_file(path)?;
            let rows =
                load_key_rows(&content, true).map_err(|e| format!("{}: {e}", path.display()))?;
            let (overrides, summary) = build_overrides(&setup.converter, &rows, path, &content)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            Some((setup.converter.with_penalty_overrides(overrides), summary))
        }
    };
    let (converter, summary) = match &overridden {
        Some((c, s)) => (c, Some(s)),
        None => (&*setup.converter, None),
    };
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    write_align(
        converter,
        &setup.dict_sources,
        setup.system_dict_id,
        setup.grammar_id,
        &input.cases,
        summary,
        args.timing,
        &mut out,
    )?;
    Ok(ExitCode::SUCCESS)
}

/// 書き戻しのキーの解決。`align` と同じ構成で辞書を開き、1 行 1 件の JSON を標準出力に出す
fn run_resolve_keys(args: ResolveKeysArgs) -> Result<ExitCode, Box<dyn Error>> {
    let rows =
        load_keys(&read_file(&args.tsv)?).map_err(|e| format!("{}: {e}", args.tsv.display()))?;
    let setup = open_engine_setup(&args.engine)?;
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    write_resolve_keys(
        &setup.converter,
        &setup.dict_sources,
        setup.system_dict_id,
        setup.grammar_id,
        &rows,
        &mut out,
    )?;
    Ok(ExitCode::SUCCESS)
}

fn run_reach(args: ReachArgs) -> Result<ExitCode, Box<dyn Error>> {
    let tsv = read_file(&args.set)?;
    let cases = load_cases(&tsv).map_err(|e| format!("{}: {e}", args.set.display()))?;
    let dir = dict_dir(args.dict);
    let loaded =
        open_dir(&dir).map_err(|e| format!("cannot open dictionary {}: {e}", dir.display()))?;
    let setup = build(loaded.dict, loaded.grammar, &SetupOptions::default())?;
    let cfg = EvalConfig {
        max_rank: args.max_rank,
        repeat: 0,
    };
    let results = run_with(&setup.converter, &cases, &cfg, &RunOptions::default());
    let ids = unreachable_ids(&results);
    println!(
        "{} of {} cases do not have the expected surface within the top {}",
        ids.len(),
        results.len(),
        cfg.max_rank
    );
    for r in results.iter().filter(|r| r.rank.is_none()) {
        println!(
            "{}\t{}\t{}\t{}",
            r.case.id, r.case.reading, r.case.expected, r.case.context
        );
    }
    if args.write {
        let set: HashSet<String> = ids.into_iter().collect();
        let out = mark_unreachable(&tsv, &set)?;
        std::fs::write(&args.set, out)
            .map_err(|e| format!("cannot write {}: {e}", args.set.display()))?;
        eprintln!(
            "marked {} case(s) as unreachable in {}",
            set.len(),
            args.set.display()
        );
    }
    Ok(ExitCode::SUCCESS)
}
