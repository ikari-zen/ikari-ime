//! Core AI の形の読み手（ADR 0091 §3、§5.3、§6.2）。モデルを呼ぶ口（[`crate::coreai`]）の上で、入力の組み立て、表引き、
//! ID の検査、読み直し、読み込みの確かめをする。判断は全部ここ（Rust）で、Swift には無い。
//!
//! 読み込みの順は Core ML の読み手（`reranker`）と同じ: M をその場で、L を別のスレッドで読む（XL は読まない）。
//! 段ごとに、端末のキャッシュは消さずに読む（`LoadFailed` のときだけ、項目を消して 1 回だけ読み直す。§7）→ 温め →
//! golden の確かめ（`GoldenMismatch`・`WarmUp` のときは、項目を消して、読み直さずに失敗を返す。次の起動は冷えた読み込み）。
//!
//! **golden は第二の守り**: 壊れたファイルを見つけるのは、檻役の sha256 の照合。キャッシュが温かいと、壊れた `.aimodelc` でも
//! 前の正しい結果が出て golden を通りうる。毎回は消さないので、その守りは檻役の照合と、確かめの失敗のときに消すことに
//! 任せる。消し切れる保証は無い（OS の側のキャッシュが残ることがある）。golden が見つけるのは、この機種で点が合わない・遅い・推論できないこと。
//!
//! モデルの記述の `layout` が `packed`（詰めた並び）なら、段の代わりに `T` の枠の関数を、1 つの `.aimodelc` から名前で読む
//! （組の記述の照合は `coreai_record`）。分け方と平均は Core ML の読み手と同じ物（[`crate::packed`]、`call::run_packed`）。
//!
//! 採点の口を [`Runner`] に分けてあるので、組み立てと確かめは Core AI なしで試験できる。

use std::time::{Duration, Instant};

use crate::api::{LoadError, ScoreError};
use crate::build::{Built, Encoder, build};
use crate::call::{all_finite, run_packed};
use crate::coreai::{CoreAiError, CoreAiInput, CoreAiModel, CoreAiOutput};
use crate::emb::{CoreAiSource, EmbTable, ReadAt, core_ai_inputs, core_ai_packed_inputs};
use crate::feeds::{DType, Dst, FeedError, InputDesc, ModelDims, Tables, f16_to_f64};
use crate::packed::{self, Packed};
use crate::spec::{self, Shape, Stage};

/// 暫定（学習側の案。ユーザーの決定ではない。ADR 0091 §5.3）: golden の点（PyTorch FP32）との差の絶対値の上限
pub const GOLDEN_MAX_DIFF: f32 = 0.5;

/// 読んだ関数 1 つの採点
pub trait Runner {
    fn score(
        &self,
        inputs: &[CoreAiInput<'_>],
        outputs: &mut [CoreAiOutput<'_>],
    ) -> Result<(), CoreAiError>;
}

impl Runner for CoreAiModel {
    fn score(
        &self,
        inputs: &[CoreAiInput<'_>],
        outputs: &mut [CoreAiOutput<'_>],
    ) -> Result<(), CoreAiError> {
        CoreAiModel::score(self, inputs, outputs)
    }
}

/// 読み込みの確かめ（ADR 0091 §5.3）。合格は、点が全部有限、1 位が同じ、差が `max_diff` 以下、時間が上限の中
#[derive(Debug, Clone, PartialEq)]
pub struct LoadCheck {
    pub cases: Vec<GoldenCase>,
    pub max_diff: f32,
    /// 1 回の採点（表引きを含む。温めのあと）の時間の上限。None なら見ない（値は測ってから決める）
    pub max_time: Option<Duration>,
}

/// 小さな golden の 1 件（左文脈と読みは整えたあとの値）
#[derive(Debug, Clone, PartialEq)]
pub struct GoldenCase {
    pub left: String,
    pub reading: String,
    pub candidates: Vec<String>,
    pub scores: Vec<f32>,
}

/// 点が golden と合うか。NaN はどの比較も通らない
fn golden_agrees(got: &[f32], want: &[f32], max_diff: f32) -> bool {
    // 点は小さいほど上。同点は前の候補
    let top = |s: &[f32]| {
        s.iter()
            .enumerate()
            .min_by(|a, b| a.1.total_cmp(b.1))
            .map(|(i, _)| i)
    };
    got.len() == want.len()
        && all_finite(got)
        && got.iter().zip(want).all(|(g, w)| (g - w).abs() <= max_diff)
        && top(got) == top(want)
}

/// 読んだ段か枠（関数）1 つ
pub(crate) struct StageRunner<F> {
    pub(crate) shape: Shape,
    inputs: Vec<CoreAiSource>,
    output: InputDesc,
    func: F,
}

fn le_bytes(v: &[u16]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

impl<F: Runner> StageRunner<F> {
    pub(crate) fn new(shape: Shape, dims: &ModelDims, func: F) -> Self {
        let (inputs, scores) = match &shape {
            Shape::Stage(stage) => (core_ai_inputs(stage, dims), spec::K),
            // トークンごとの点
            Shape::Frame(frame) => (core_ai_packed_inputs(frame, dims), frame.t),
        };
        StageRunner {
            shape,
            inputs,
            output: InputDesc {
                name: spec::OUTPUT,
                shape: vec![scores],
                dtype: DType::F16,
            },
            func,
        }
    }

    /// 段の関数で 1 回採点する（先頭の `n` 個の点）
    pub(crate) fn run<R: ReadAt>(
        &self,
        stage: &Stage,
        tables: &Tables,
        table: &EmbTable<R>,
        b: &Built,
        n: usize,
    ) -> Result<(Vec<f32>, [Duration; 3]), ScoreError> {
        self.call(table, n, |d, dst| tables.write(b, stage, d, dst))
    }

    /// 枠の関数を 1 回呼ぶ。返すのは列のトークンごとの点（余りを除く）
    pub(crate) fn run_row<R: ReadAt>(
        &self,
        tables: &Tables,
        table: &EmbTable<R>,
        row: &Packed,
    ) -> Result<(Vec<f32>, [Duration; 3]), ScoreError> {
        self.call(table, row.used(), |d, dst| row.write(tables, d, dst))
    }

    /// この関数だけで `b` の全部の候補を採点する（温めと golden の確かめ）
    fn score_alone<R: ReadAt>(
        &self,
        tables: &Tables,
        table: &EmbTable<R>,
        b: &Built,
    ) -> Result<(Vec<f32>, [Duration; 3]), ScoreError> {
        match &self.shape {
            Shape::Stage(stage) => self.run(stage, tables, table, b, b.cands.len()),
            Shape::Frame(frame) => {
                let groups = packed::split(b, &[*frame])
                    .ok_or_else(|| ScoreError::Input("input does not fit the frame".into()))?;
                run_packed(b, &groups, &|| false, |_, row| {
                    self.run_row(tables, table, row)
                })
            }
        }
    }

    /// golden の 1 件をこの関数で確かめるか。段は、その段を使う入力。枠は、1 回の呼び出しに入る入力（時間の上限が 1 回の
    /// 呼び出しのものになるように、分ける入力は使わない）
    fn covers(&self, b: &Built) -> bool {
        match &self.shape {
            Shape::Stage(stage) => b.stage == Some(*stage),
            Shape::Frame(frame) => {
                b.fallback.is_none() && packed::split(b, &[*frame]).is_some_and(|g| g.len() == 1)
            }
        }
    }

    /// 関数を 1 回呼ぶ（出力の先頭の `n` 個）。`write` は入力 1 つを組み立てる。返す時間は [入力の用意と表引き, 推論, 取り出し]
    fn call<R: ReadAt>(
        &self,
        table: &EmbTable<R>,
        n: usize,
        write: impl Fn(&InputDesc, Dst<'_>) -> Result<(), FeedError>,
    ) -> Result<(Vec<f32>, [Duration; 3]), ScoreError> {
        let name = self.shape.name();
        let core = |word: &'static str| ScoreError::CoreAi {
            function: name.to_owned(),
            word,
        };
        let feed = |e: FeedError| ScoreError::Input(format!("feeds（{name}）: {e}"));
        let t0 = Instant::now();
        let data = self
            .inputs
            .iter()
            .map(|src| match src {
                CoreAiSource::Feed(d) => {
                    let mut v = vec![0u16; d.len()];
                    write(d, Dst::F16(&mut v)).map_err(feed)?;
                    Ok(le_bytes(&v))
                }
                CoreAiSource::Emb { ids, emb } => {
                    let mut v = vec![0i32; ids.len()];
                    write(ids, Dst::I32(&mut v)).map_err(feed)?;
                    let mut rows = vec![0u8; emb.len() * 2];
                    table.look_up(&v, &mut rows).map_err(|e| core(e.word()))?;
                    Ok(rows)
                }
            })
            .collect::<Result<Vec<_>, ScoreError>>()?;
        let inputs: Vec<CoreAiInput<'_>> = self
            .inputs
            .iter()
            .zip(&data)
            .map(|(src, data)| CoreAiInput {
                desc: src.desc(),
                data,
            })
            .collect();
        let t1 = Instant::now();
        let mut out = vec![0u8; self.output.len() * 2];
        self.func
            .score(
                &inputs,
                &mut [CoreAiOutput {
                    desc: &self.output,
                    data: &mut out,
                }],
            )
            .map_err(|e| core(e.word()))?;
        let t2 = Instant::now();
        let scores = out
            .as_chunks::<2>()
            .0
            .iter()
            .take(n)
            .map(|c| f16_to_f64(u16::from_le_bytes(*c)) as f32)
            .collect();
        Ok((scores, [t1 - t0, t2 - t1, t2.elapsed()]))
    }

    /// 決まった短い入力（`warm_up`）を 1 回流してから、この関数の golden を確かめる。使える golden が 1 件も無ければ
    /// 確かめられないので誤り
    pub(crate) fn verify<R: ReadAt, E: Encoder + ?Sized>(
        &self,
        tables: &Tables,
        table: &EmbTable<R>,
        enc: &E,
        stages: &[Stage],
        warm_up: &Built,
        check: &LoadCheck,
    ) -> Result<(), LoadError> {
        let function = || self.shape.name().to_owned();
        let failed = |message: String| LoadError::WarmUp {
            function: function(),
            message,
        };
        let score = |b: &Built| {
            self.score_alone(tables, table, b)
                .map_err(|e| failed(e.to_string()))
        };
        if !all_finite(&score(warm_up)?.0) {
            return Err(failed("non-finite score".to_owned()));
        }
        let mut checked = 0;
        for case in &check.cases {
            let cands: Vec<&str> = case.candidates.iter().map(String::as_str).collect();
            let b = build(&case.left, &case.reading, &cands, enc, stages)
                .map_err(|e| failed(format!("build: {e}")))?;
            if !self.covers(&b) {
                continue;
            }
            checked += 1;
            let (scores, phases) = score(&b)?;
            if !golden_agrees(&scores, &case.scores, check.max_diff) {
                return Err(LoadError::GoldenMismatch {
                    function: function(),
                });
            }
            if check
                .max_time
                .is_some_and(|max| phases.iter().sum::<Duration>() > max)
            {
                return Err(LoadError::TooSlow {
                    function: function(),
                });
            }
        }
        if checked == 0 {
            return Err(LoadError::Manifest(format!(
                "{}: no case for {}",
                spec::CORE_AI_GOLDEN_FILE,
                self.shape.name()
            )));
        }
        Ok(())
    }
}

/// 端末のキャッシュは消さずに読む（温かければ 0.3〜0.55 秒、毎回消すと 13〜21 秒。2026-12-27 ユーザー決定）。
/// 読めなければ（`LoadFailed`）、そのときだけ項目を消して 1 回だけ読み直す（ADR 0091 §7）。
/// 消せなくても読み直す（golden は第二の守りなので、キャッシュが残っても読み込みは止めない）。使えない OS・ビルドと
/// 引数の誤りは、読み直しても同じなのでそのまま返す
fn load_cold<F>(
    load: impl Fn() -> Result<F, CoreAiError>,
    delete: impl Fn() -> Result<(), CoreAiError>,
) -> Result<F, CoreAiError> {
    match load() {
        Err(CoreAiError::LoadFailed) => {
            let _ = delete();
            load()
        }
        other => other,
    }
}

/// 確かめが、キャッシュの中身が不正なことを示す失敗（`GoldenMismatch`・`WarmUp`）なら、項目を消す。読み直しはしない
/// （次の起動が冷えた読み込みになる）。`TooSlow` などは、キャッシュのせいとは限らないので消さない。消せなくても失敗を返す
fn clear_cache_on_bad_result<T>(
    result: Result<T, LoadError>,
    delete: impl Fn() -> Result<(), CoreAiError>,
) -> Result<T, LoadError> {
    if matches!(
        result,
        Err(LoadError::GoldenMismatch { .. } | LoadError::WarmUp { .. })
    ) {
        let _ = delete();
    }
    result
}

#[cfg(all(feature = "coreml", target_os = "macos"))]
mod reader {
    use std::marker::PhantomData;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, mpsc};

    use ikari_reranker_spm::Processor;
    use objc2::rc::autoreleasepool;
    use serde_json::Value;

    use super::*;
    use crate::api::{BackgroundDone, NotReady, Scored};
    use crate::call::{Pending, build_call, check_cands, finish};
    use crate::coreai;
    use crate::coreai_record::{TableShape, check_packed_record};
    use crate::reranker::{
        LOAD_THREAD_NAME, WARM_UP_CANDS, WARM_UP_LEFT, WARM_UP_READING, check_model, layout_of,
        sha256_hex, spec_err, str_field,
    };
    use crate::spec::Layout;

    /// Core AI の組の読み込みの指定
    #[derive(Debug, Clone)]
    pub struct CoreAiLoadOptions {
        /// 表（組の置き場からの相対）と、行数、列数
        pub table_path: String,
        pub rows: usize,
        pub dim: usize,
        /// 呼ぶ側が知っている入力の仕様の版（`LoadOptions::inputs_version` と同じ）
        pub inputs_version: u32,
        /// golden の採点 1 回の時間の上限（[`LoadCheck::max_time`]）
        pub golden_max_time: Option<Duration>,
    }

    /// 段をまたいで使う物（M の採点と、L の読み込みのスレッドで共有する）
    struct Shared {
        tables: Tables,
        table: EmbTable,
        dims: ModelDims,
        stages: &'static [Stage],
        layout: Layout,
        warm_up: Built,
        check: LoadCheck,
    }

    /// 読んだ Core AI の組。受け取ったスレッドだけで使う（`!Send`）
    pub struct CoreAiReranker {
        spm: Processor,
        shared: Arc<Shared>,
        funcs: Vec<StageRunner<CoreAiModel>>,
        pending: Pending<StageRunner<CoreAiModel>>,
        _not_send: PhantomData<*const ()>,
    }

    /// `golden.json` を読む。欄は学習側の見本（`tests/golden.rs`）と同じ形: `cases[]` の `left`・`reading`・`candidates`・
    /// `scores[]`（数、または `{"f32_hex": …}`）。**暫定**（書き出しの実物はまだ無い。ほかの欄は読まない）
    pub(super) fn parse_golden(json: &[u8]) -> Option<Vec<GoldenCase>> {
        let v: Value = serde_json::from_slice(json).ok()?;
        let score = |v: &Value| match v.get("f32_hex") {
            Some(hex) => u32::from_str_radix(hex.as_str()?, 16)
                .ok()
                .map(f32::from_bits),
            None => v.as_f64().map(|x| x as f32),
        };
        v.get("cases")?
            .as_array()?
            .iter()
            .map(|c| {
                let text = |key: &str| c.get(key)?.as_str().map(str::to_owned);
                let list = |key: &str| c.get(key)?.as_array();
                Some(GoldenCase {
                    left: text("left")?,
                    reading: text("reading")?,
                    candidates: list("candidates")?
                        .iter()
                        .map(|s| s.as_str().map(str::to_owned))
                        .collect::<Option<_>>()?,
                    scores: list("scores")?.iter().map(score).collect::<Option<_>>()?,
                })
            })
            .collect()
    }

    fn load_stage(
        dir: &Path,
        shape: Shape,
        shared: &Shared,
        spm: &Processor,
    ) -> Result<StageRunner<CoreAiModel>, LoadError> {
        let (path, function) = match &shape {
            Shape::Stage(stage) => (
                dir.join(spec::core_ai_bundle(stage)),
                spec::CORE_AI_FUNCTION,
            ),
            Shape::Frame(frame) => (dir.join(spec::CORE_AI_PACKED_BUNDLE), frame.name),
        };
        let func = load_cold(
            || CoreAiModel::load(&path, function),
            || coreai::delete_cache_entries(&path),
        )
        .map_err(|e| LoadError::CoreAi {
            function: shape.name().to_owned(),
            word: e.word(),
        })?;
        let runner = StageRunner::new(shape, &shared.dims, func);
        clear_cache_on_bad_result(
            runner.verify(
                &shared.tables,
                &shared.table,
                spm,
                shared.stages,
                &shared.warm_up,
                &shared.check,
            ),
            || coreai::delete_cache_entries(&path),
        )?;
        Ok(runner)
    }

    fn open_spm(path: &Path) -> Result<Processor, LoadError> {
        Processor::open(path).map_err(|e| LoadError::Tokenizer(e.to_string()))
    }

    impl CoreAiReranker {
        /// `dir` は組の置き場（表、`.aimodelc`、モデルの記述、`tokenizer.model`、`golden.json`、詰めた並びは組の記述も）。
        /// 最初の 1 つ（M、詰めた並びは短い枠）だけを読んで返し、残り（XL を除く）は別のスレッドで読んで、済んだら（失敗したら）`done` を 1 回呼ぶ。照合と M の失敗は `LoadError`
        /// （`done` は呼ばない）
        pub fn load(
            dir: &Path,
            o: &CoreAiLoadOptions,
            done: BackgroundDone,
        ) -> Result<Self, LoadError> {
            let (mo, go) = (spec::MODEL_FILE, spec::CORE_AI_GOLDEN_FILE);
            let read = |name: &str| {
                std::fs::read(dir.join(name))
                    .map_err(|e| LoadError::Manifest(format!("cannot read {name}: {}", e.kind())))
            };
            let model_json = read(mo)?;
            let model: Value = serde_json::from_slice(&model_json)
                .map_err(|_| LoadError::Manifest(format!("{mo}: not json")))?;
            let raw_spec = str_field(&model, "inputs_spec", mo)?;
            let (inputs_spec, stages) =
                spec::KNOWN
                    .iter()
                    .find(|(s, _)| *s == raw_spec)
                    .copied()
                    .ok_or_else(|| spec_err(format!("{mo}: unknown inputs_spec")))?;
            if spec::inputs_version(inputs_spec) != Some(o.inputs_version) {
                return Err(spec_err(format!("{mo}: inputs_spec version differs")));
            }
            let layout = layout_of(&model, mo)?;
            let tokenizer = read(spec::TOKENIZER_FILE)?;
            let (dims, _) = check_model(&model, inputs_spec, stages, &sha256_hex(&tokenizer))?;
            if o.rows != spec::VOCAB_SIZE || o.dim != dims.hidden_size {
                return Err(LoadError::Table("table shape"));
            }
            if layout != Layout::Stages {
                let record = read(spec::CORE_AI_RECORD_FILE)?;
                let table = TableShape {
                    path: &o.table_path,
                    rows: o.rows,
                    dim: o.dim,
                };
                check_packed_record(&record, &model_json, &model, &layout, stages, &dims, &table)?;
            }
            let table = EmbTable::open(&dir.join(&o.table_path), o.rows, o.dim)
                .map_err(|e| LoadError::Table(e.word()))?;
            let cases = parse_golden(&read(go)?)
                .ok_or_else(|| LoadError::Manifest(format!("{go}: unknown shape")))?;
            let tok_path = dir.join(spec::TOKENIZER_FILE);
            let spm = open_spm(&tok_path)?;
            let warm_up = build(WARM_UP_LEFT, WARM_UP_READING, WARM_UP_CANDS, &spm, stages)
                .map_err(|e| LoadError::WarmUp {
                    function: String::new(),
                    message: format!("build: {e}"),
                })?;
            let shared = Arc::new(Shared {
                tables: Tables::new(&dims, stages),
                table,
                dims,
                stages,
                layout,
                warm_up,
                check: LoadCheck {
                    cases,
                    max_diff: GOLDEN_MAX_DIFF,
                    max_time: o.golden_max_time,
                },
            });
            let shapes = shared.layout.shapes(stages);
            let (first, later) = shapes.split_first().ok_or_else(|| spec_err("no stages"))?;
            let first = autoreleasepool(|_| load_stage(dir, *first, &shared, &spm))?;
            let later: Vec<Shape> = later
                .iter()
                .filter(|s| **s != Shape::Stage(spec::XL))
                .copied()
                .collect();
            let pending = spawn_loader(dir.to_path_buf(), tok_path, later, &shared, done)?;
            Ok(CoreAiReranker {
                spm,
                shared,
                funcs: vec![first],
                pending,
                _not_send: PhantomData,
            })
        }

        /// `left` と `reading` は整えたあとの値。返す点は候補と同じ数で、小さいほど上（`Reranker::score` と同じ約束）
        pub fn score(
            &mut self,
            left: &str,
            reading: &str,
            cands: &[&str],
        ) -> Result<Scored, ScoreError> {
            self.score_until(left, reading, cands, &|| false)
        }

        /// [`Self::score`] と同じ。詰めた並びでは、呼び出しごとの前に `cancelled` を見る（`Reranker::score_until` と同じ約束）
        pub fn score_until(
            &mut self,
            left: &str,
            reading: &str,
            cands: &[&str],
            cancelled: &dyn Fn() -> bool,
        ) -> Result<Scored, ScoreError> {
            if let Some(empty) = check_cands(cands)? {
                return Ok(empty);
            }
            let funcs = &mut self.funcs;
            self.pending.receive(false, |f| funcs.push(f));
            autoreleasepool(|_| {
                let t0 = Instant::now();
                let sh = &self.shared;
                let (b, st) = build_call(left, reading, cands, &self.spm, sh.stages)?;
                let (name, t_build, (scores, [feeds, predict, read])) = match &sh.layout {
                    Layout::Stages => {
                        let f = self.func(Shape::Stage(st))?;
                        let t_build = t0.elapsed();
                        let got = f.run(&st, &sh.tables, &sh.table, &b, cands.len())?;
                        (st.name, t_build, got)
                    }
                    Layout::Packed(frames) => {
                        let name = spec::LAYOUT_PACKED;
                        // どの枠にも入らない候補がある入力は、読まない段（XL）と同じく採点しない
                        let groups = packed::split(&b, frames).ok_or(ScoreError::NotReady {
                            stage: name,
                            reason: NotReady::NotRequested,
                        })?;
                        // 使う枠が全部読めているときだけ呼び始める
                        let funcs = groups
                            .iter()
                            .map(|g| self.func(Shape::Frame(g.frame)))
                            .collect::<Result<Vec<_>, _>>()?;
                        let t_build = t0.elapsed();
                        let got = run_packed(&b, &groups, cancelled, |i, row| {
                            funcs[i].run_row(&sh.tables, &sh.table, row)
                        })?;
                        (name, t_build, got)
                    }
                };
                finish(&b, name, scores, [t_build, feeds, predict, read])
            })
        }

        /// 読めている関数。まだなら、使えない理由を返す
        fn func(&self, shape: Shape) -> Result<&StageRunner<CoreAiModel>, ScoreError> {
            self.funcs
                .iter()
                .find(|f| f.shape == shape)
                .ok_or_else(|| ScoreError::NotReady {
                    stage: shape.name(),
                    reason: self.pending.not_ready(shape.name()),
                })
        }
    }

    /// `later` の段を順に読むスレッドを起こす（Core ML の読み手と同じ約束）。読んだ `CoreAiModel` は所有権ごと渡す
    /// （`CoreAiModel` は `Send` であること。口の実装が満たさなければ、ここでコンパイルが止まる）
    fn spawn_loader(
        dir: PathBuf,
        tok_path: PathBuf,
        later: Vec<Shape>,
        shared: &Arc<Shared>,
        done: BackgroundDone,
    ) -> Result<Pending<StageRunner<CoreAiModel>>, LoadError> {
        let names: Vec<&'static str> = later.iter().map(Shape::name).collect();
        let shared = Arc::clone(shared);
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name(LOAD_THREAD_NAME.into())
            .spawn(move || {
                let mut first_failure = None;
                // トークナイザはスレッドをまたいで共有しない
                let spm = open_spm(&tok_path);
                for shape in later {
                    let r = match &spm {
                        Ok(spm) => autoreleasepool(|_| load_stage(&dir, shape, &shared, spm)),
                        Err(e) => Err(e.clone()),
                    };
                    let r = r.map_err(|e| {
                        let m = e.to_string();
                        first_failure.get_or_insert(e);
                        m
                    });
                    // 受け手が捨てられていたら、残りは読まない
                    if tx.send((shape.name(), r)).is_err() {
                        return;
                    }
                }
                done(first_failure.map_or(Ok(()), Err));
            })
            .map_err(|_| LoadError::CoreAi {
                function: names.join(","),
                word: "load thread",
            })?;
        Ok(Pending::new(rx, names))
    }
}

#[cfg(all(feature = "coreml", target_os = "macos"))]
pub use reader::{CoreAiLoadOptions, CoreAiReranker};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::EncodeError;
    use crate::emb::tests::Mem;
    use crate::feeds::f16_bits;
    use crate::spec::{Frame, L, M, T160, T256};
    use std::cell::{Cell, RefCell};

    const DIMS: ModelDims = ModelDims {
        hidden_size: 4,
        num_attention_heads: 2,
        global_rope_theta: 1e4,
        local_rope_theta: 1e4,
    };
    const ROWS: usize = 300;

    /// 1 文字 1 トークン（ID は 10 + コードポイントの下位）
    struct Chars;
    impl Encoder for Chars {
        fn encode(&self, text: &str) -> Result<Vec<u32>, EncodeError> {
            Ok(text.chars().map(|c| 10 + c as u32 % 200).collect())
        }
    }

    /// 入力 1 つの名前、形、中身
    type Seen = (&'static str, Vec<usize>, Vec<u8>);

    /// 渡された入力を覚え、`j` 番目の候補に `base + j` の点を返す
    struct Fake {
        base: f64,
        delay: Duration,
        fail: Option<CoreAiError>,
        seen: RefCell<Vec<Seen>>,
    }

    impl Fake {
        fn new(base: f64) -> Fake {
            Fake {
                base,
                delay: Duration::ZERO,
                fail: None,
                seen: RefCell::default(),
            }
        }
    }

    impl Runner for Fake {
        fn score(
            &self,
            inputs: &[CoreAiInput<'_>],
            outputs: &mut [CoreAiOutput<'_>],
        ) -> Result<(), CoreAiError> {
            std::thread::sleep(self.delay);
            if let Some(e) = self.fail {
                return Err(e);
            }
            *self.seen.borrow_mut() = inputs
                .iter()
                .map(|i| (i.desc.name, i.desc.shape.clone(), i.data.to_vec()))
                .collect();
            for (j, c) in outputs[0]
                .data
                .as_chunks_mut::<2>()
                .0
                .iter_mut()
                .enumerate()
            {
                c.copy_from_slice(&f16_bits(self.base + j as f64).to_le_bytes());
            }
            Ok(())
        }
    }

    /// どの行も、行の番号を並べた表
    fn table(rows: usize) -> EmbTable<Mem> {
        let bytes: Vec<u8> = (0..rows)
            .flat_map(|r| (r as u16).to_le_bytes().repeat(DIMS.hidden_size))
            .collect();
        let len = bytes.len() as u64;
        EmbTable::new(Mem(bytes, Cell::new(0)), len, rows, DIMS.hidden_size).unwrap()
    }

    fn built(reading: &str) -> Built {
        build("左", reading, &["あ", "い"], &Chars, &[M, L]).unwrap()
    }

    #[test]
    fn the_ids_are_replaced_by_their_rows_and_the_scores_come_back() {
        let tables = Tables::new(&DIMS, &[M, L]);
        let long = "よ".repeat(100);
        for (reading, stage, names) in
            [("よみ", M, &["emb"][..]), (&long, L, &["pemb", "cemb"][..])]
        {
            let b = built(reading);
            assert_eq!(b.stage, Some(stage));
            let f = StageRunner::new(Shape::Stage(stage), &DIMS, Fake::new(2.0));
            let (scores, _) = f.run(&stage, &tables, &table(ROWS), &b, 2).unwrap();
            assert_eq!(scores, [2.0, 3.0]);
            let seen = f.func.seen.borrow();
            for (name, shape, data) in seen.iter() {
                assert_eq!(data.len(), shape.iter().product::<usize>() * 2, "{name}");
            }
            let got: Vec<&str> = seen.iter().take(names.len()).map(|s| s.0).collect();
            assert_eq!(got, names);
            // 共有部分の ID のあとは、ゼロではなく `<pad>` の行
            let ids: Vec<u32> = seen[0]
                .2
                .as_chunks::<{ DIMS.hidden_size * 2 }>()
                .0
                .iter()
                .map(|row| u32::from(u16::from_le_bytes([row[0], row[1]])))
                .collect();
            assert_eq!(ids[..b.p()], b.shared);
            assert!(ids[b.p()..stage.p].iter().all(|id| *id == spec::PAD));
        }
    }

    /// 表より大きい ID は、推論を呼ばずに失敗（panic しない）
    #[test]
    fn an_id_outside_the_table_is_a_failure_without_a_call() {
        let tables = Tables::new(&DIMS, &[M, L]);
        let f = StageRunner::new(Shape::Stage(M), &DIMS, Fake::new(0.0));
        let got = f.run(&M, &tables, &table(8), &built("よみ"), 2);
        assert_eq!(
            got.unwrap_err(),
            ScoreError::CoreAi {
                function: "M".to_owned(),
                word: "id out of range"
            }
        );
        assert!(f.func.seen.borrow().is_empty());
    }

    #[test]
    fn the_golden_needs_finite_scores_the_same_top_and_a_small_difference() {
        let ok = |got: &[f32], want: &[f32]| golden_agrees(got, want, GOLDEN_MAX_DIFF);
        assert!(ok(&[1.0, 2.5], &[1.0, 3.0]));
        assert!(!ok(&[1.0, 2.4], &[1.0, 3.0]));
        // 差は小さいが 1 位が違う
        assert!(!ok(&[1.1, 1.0], &[1.0, 1.1]));
        assert!(!ok(&[1.0], &[1.0, 3.0]));
        assert!(!ok(&[f32::NAN, 3.0], &[1.0, 3.0]));
        assert!(!ok(&[1.0, f32::INFINITY], &[1.0, f32::INFINITY]));
        assert!(!ok(&[1.0, 3.0], &[1.0, f32::NAN]));
    }

    fn check(scores: &[f32], max_time: Option<Duration>) -> LoadCheck {
        LoadCheck {
            cases: vec![GoldenCase {
                left: "左".to_owned(),
                reading: "よみ".to_owned(),
                candidates: vec!["あ".to_owned(), "い".to_owned()],
                scores: scores.to_vec(),
            }],
            max_diff: GOLDEN_MAX_DIFF,
            max_time,
        }
    }

    #[test]
    fn the_load_check_tells_mismatch_slowness_and_failure_apart() {
        let tables = Tables::new(&DIMS, &[M, L]);
        let verify = |stage: Stage, func: Fake, check: &LoadCheck| {
            StageRunner::new(Shape::Stage(stage), &DIMS, func).verify(
                &tables,
                &table(ROWS),
                &Chars,
                &[M, L],
                &built("よみ"),
                check,
            )
        };
        let good = check(&[2.0, 3.0], None);
        assert_eq!(verify(M, Fake::new(2.0), &good), Ok(()));
        assert_eq!(
            verify(M, Fake::new(4.0), &good),
            Err(LoadError::GoldenMismatch {
                function: "M".to_owned()
            })
        );
        let slow = Fake {
            delay: Duration::from_millis(5),
            ..Fake::new(2.0)
        };
        let limited = check(&[2.0, 3.0], Some(Duration::from_millis(1)));
        assert_eq!(
            verify(M, slow, &limited),
            Err(LoadError::TooSlow {
                function: "M".to_owned()
            })
        );
        // この段の golden が無ければ、確かめられないので通さない
        let none = verify(L, Fake::new(2.0), &good);
        assert!(matches!(none, Err(LoadError::Manifest(_))), "{none:?}");
        for broken in [
            Fake::new(f64::NAN),
            Fake {
                fail: Some(CoreAiError::ScoreFailed),
                ..Fake::new(2.0)
            },
        ] {
            let got = verify(M, broken, &good);
            assert!(matches!(got, Err(LoadError::WarmUp { .. })), "{got:?}");
        }
    }

    /// 表の行の番号（[`table`] の行）に戻す
    fn row_ids(rows: &[u8]) -> Vec<u32> {
        rows.as_chunks::<{ DIMS.hidden_size * 2 }>()
            .0
            .iter()
            .map(|row| u32::from(u16::from_le_bytes([row[0], row[1]])))
            .collect()
    }

    /// 枠の関数は、ID を行に替えた列（余りは `<pad>` の行）を受け、返したトークンごとの点が候補ごとの平均になる
    #[test]
    fn a_frame_takes_the_rows_of_the_packed_ids_and_returns_the_means() {
        let tables = Tables::new(&DIMS, &[M, L]);
        let b = built("よみ");
        for frame in [T160, T256] {
            let f = StageRunner::new(Shape::Frame(frame), &DIMS, Fake::new(0.0));
            let (scores, _) = f.score_alone(&tables, &table(ROWS), &b).unwrap();
            // 偽の関数は列の番号を点にするので、平均は候補の範囲の中央
            let mut start = b.p();
            let middles: Vec<f32> = b
                .cands
                .iter()
                .map(|c| {
                    let middle = start as f32 + (c.len() - 1) as f32 / 2.0;
                    start += c.len();
                    middle
                })
                .collect();
            assert_eq!(scores, middles);
            let seen = f.func.seen.borrow();
            let t = frame.t;
            let shapes: Vec<_> = seen.iter().map(|s| (s.0, s.1.clone())).collect();
            let rope = |name| (name, vec![1, DIMS.head_dim(), 1, t]);
            let bias = |name| (name, vec![1, t, 1, t]);
            assert_eq!(
                shapes,
                [
                    ("emb", vec![1, t, DIMS.hidden_size]),
                    rope("cos_g"),
                    rope("sin_g"),
                    rope("cos_l"),
                    rope("sin_l"),
                    bias("bias_g"),
                    bias("bias_l"),
                ]
            );
            for (name, shape, data) in seen.iter() {
                assert_eq!(data.len(), shape.iter().product::<usize>() * 2, "{name}");
            }
            let mut row = b.shared.clone();
            row.extend(b.cands.iter().flatten());
            row.resize(t, spec::PAD);
            assert_eq!(row_ids(&seen[0].2), row);
        }
    }

    #[test]
    fn a_frame_is_checked_with_the_golden_that_fits_one_call() {
        let tables = Tables::new(&DIMS, &[M, L]);
        let b = built("よみ");
        let verify = |frame: Frame, func: Fake, check: &LoadCheck| {
            StageRunner::new(Shape::Frame(frame), &DIMS, func).verify(
                &tables,
                &table(ROWS),
                &Chars,
                &[M, L],
                &b,
                check,
            )
        };
        let (want, _) = StageRunner::new(Shape::Frame(T160), &DIMS, Fake::new(0.0))
            .score_alone(&tables, &table(ROWS), &b)
            .unwrap();
        let good = check(&want, None);
        for frame in [T160, T256] {
            assert_eq!(verify(frame, Fake::new(0.0), &good), Ok(()));
        }
        assert_eq!(
            verify(T160, Fake::new(9.0), &good),
            Err(LoadError::GoldenMismatch {
                function: "T160".to_owned()
            })
        );
        // 1 回の呼び出しに入らない golden だけでは、確かめられないので通さない
        let mut long = good.clone();
        long.cases[0].candidates = vec!["あ".repeat(31); 8];
        long.cases[0].scores = vec![0.0; 8];
        let none = verify(T160, Fake::new(0.0), &long);
        assert!(matches!(none, Err(LoadError::Manifest(_))), "{none:?}");
    }

    /// 学習側の実物の組で、推論より前の全部（記述の照合、トークン、分け方、表引き）を CPU だけで確かめる。Core AI は呼ばない:
    ///
    /// ```sh
    /// IKARI_PACKED_COREAI_DIR=<展開した組の置き場> \
    ///   cargo test -p ikari-reranker --features coreml --lib real_package -- --ignored
    /// ```
    ///
    /// feature `coreai` の無いビルドでは、読み込みが「使えない」で止まる所まで見る
    #[cfg(all(feature = "coreml", target_os = "macos"))]
    #[test]
    #[ignore = "IKARI_PACKED_COREAI_DIR（実物の組）が要る"]
    fn the_real_package_is_right_up_to_the_call() {
        use crate::spec::{FRAMES, KNOWN};
        use serde_json::Value;

        const TABLE_FILE: &str = "embedding.fp16.bin";
        let dir = std::env::var_os("IKARI_PACKED_COREAI_DIR").expect("IKARI_PACKED_COREAI_DIR");
        let dir = std::path::PathBuf::from(dir);
        #[cfg(not(feature = "coreai"))]
        {
            let opts = CoreAiLoadOptions {
                table_path: TABLE_FILE.to_owned(),
                rows: spec::VOCAB_SIZE,
                dim: 512,
                inputs_version: 2,
                golden_max_time: None,
            };
            let got = CoreAiReranker::load(&dir, &opts, Box::new(|_| {})).err();
            assert_eq!(
                got,
                Some(LoadError::CoreAi {
                    function: "T160".to_owned(),
                    word: CoreAiError::Unavailable.word()
                })
            );
        }
        let spm = ikari_reranker_spm::Processor::open(&dir.join(spec::TOKENIZER_FILE)).unwrap();
        let table = EmbTable::open(&dir.join(TABLE_FILE), spec::VOCAB_SIZE, 512).unwrap();
        let table_bytes = std::fs::read(dir.join(TABLE_FILE)).unwrap();
        let dims = ModelDims {
            hidden_size: 512,
            num_attention_heads: 8,
            global_rope_theta: 160000.0,
            local_rope_theta: 10000.0,
        };
        let tables = Tables::new(&dims, KNOWN[0].1);
        let json = std::fs::read(dir.join(spec::CORE_AI_GOLDEN_FILE)).unwrap();
        let cases = reader::parse_golden(&json).unwrap();
        let golden: Value = serde_json::from_slice(&json).unwrap();
        assert_eq!(golden["max_abs_diff"], serde_json::json!(GOLDEN_MAX_DIFF));
        let raw = golden["cases"].as_array().unwrap();
        assert_eq!(cases.len(), raw.len());
        let mut used = Vec::new();
        for (case, raw) in cases.iter().zip(raw) {
            let id = &raw["id"];
            let cands: Vec<&str> = case.candidates.iter().map(String::as_str).collect();
            let b = build(&case.left, &case.reading, &cands, &spm, KNOWN[0].1).unwrap();
            assert_eq!(serde_json::json!(b.shared), raw["shared_ids"], "{id}");
            assert_eq!(serde_json::json!(b.cands), raw["cand_ids"], "{id}");
            let groups = packed::split(&b, FRAMES).unwrap();
            let names: Vec<&str> = groups.iter().map(|g| g.frame.name).collect();
            assert_eq!(serde_json::json!(names), raw["functions"], "{id}");
            for g in &groups {
                let row = Packed::new(&b, g).unwrap();
                let f = StageRunner::new(Shape::Frame(g.frame), &dims, Fake::new(0.0));
                f.run_row(&tables, &table, &row).unwrap();
                let mut ids = b.shared.clone();
                ids.extend(b.cands[g.cands.clone()].iter().flatten());
                ids.resize(g.frame.t, spec::PAD);
                let rows: Vec<u8> = ids
                    .iter()
                    .flat_map(|id| table_bytes.as_chunks::<1024>().0[*id as usize])
                    .collect();
                assert!(f.func.seen.borrow()[0].2 == rows, "{id}: emb");
            }
            used.extend(FRAMES.iter().filter(|fr| {
                StageRunner::new(Shape::Frame(**fr), &dims, Fake::new(0.0)).covers(&b)
            }));
        }
        // どちらの枠にも、読み込みの確かめに使う golden がある
        assert!(FRAMES.iter().all(|f| used.contains(&f)));
    }

    #[cfg(all(feature = "coreml", target_os = "macos"))]
    #[test]
    fn the_golden_file_is_read_in_both_score_forms_and_refused_when_broken() {
        let parse = |s: &str| reader::parse_golden(s.as_bytes());
        let case = |scores: &str| {
            format!(
                r#"{{"cases":[{{"id":"m03","left":"左","reading":"よみ","candidates":["あ","い"],"scores":[{scores}]}}]}}"#
            )
        };
        let want = check(&[1.0, 2.5], None).cases;
        assert_eq!(parse(&case("1.0, 2.5")), Some(want.clone()));
        assert_eq!(
            parse(&case(r#"{"f32_hex":"3f800000"}, {"f32_hex":"40200000"}"#)),
            Some(want)
        );
        for bad in ["", "{}", r#"{"cases":[{}]}"#, &case(r#""x""#)] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    /// 消さずに読み、`LoadFailed` のときだけ 1 回消して読み直す。消せなくても読み直す
    #[test]
    fn load_keeps_the_cache_and_deletes_only_after_a_load_failure() {
        let run = |results: &[Result<u8, CoreAiError>], deleted: Result<(), CoreAiError>| {
            let calls = RefCell::new(String::new());
            let loads = Cell::new(0);
            let got = load_cold(
                || {
                    calls.borrow_mut().push('L');
                    loads.set(loads.get() + 1);
                    results[loads.get() - 1]
                },
                || {
                    calls.borrow_mut().push('D');
                    deleted
                },
            );
            (got, calls.into_inner())
        };
        let failed = Err(CoreAiError::LoadFailed);
        for deleted in [Ok(()), Err(CoreAiError::CacheFailed)] {
            assert_eq!(run(&[Ok(1)], deleted), (Ok(1), "L".to_owned()));
            assert_eq!(run(&[failed, Ok(2)], deleted), (Ok(2), "LDL".to_owned()));
            assert_eq!(run(&[failed, failed], deleted), (failed, "LDL".to_owned()));
        }
        for e in [CoreAiError::Unavailable, CoreAiError::BadArgument] {
            assert_eq!(run(&[Err(e)], Ok(())), (Err(e), "L".to_owned()));
        }
    }

    /// 確かめの失敗のうち、中身の不正（`GoldenMismatch`・`WarmUp`）のときだけ 1 回消す。読み直しはしない
    #[test]
    fn only_a_bad_cache_result_clears_the_cache() {
        let run = |r: Result<(), LoadError>| {
            let deleted = Cell::new(0);
            let _ = clear_cache_on_bad_result(r, || {
                deleted.set(deleted.get() + 1);
                Err(CoreAiError::CacheFailed)
            });
            deleted.get()
        };
        assert_eq!(run(Ok(())), 0);
        let warm = LoadError::WarmUp {
            function: "m".into(),
            message: "x".into(),
        };
        assert_eq!(run(Err(warm)), 1);
        let golden = LoadError::GoldenMismatch {
            function: "m".into(),
        };
        assert_eq!(run(Err(golden)), 1);
        let slow = LoadError::TooSlow {
            function: "m".into(),
        };
        assert_eq!(run(Err(slow)), 0);
    }
}
