//! `Reranker`（読み込みと 1 回の採点。ADR 0089 §8.2）。
//!
//! 読み込み（[`Reranker::load`]）:
//! 1. 入出力の記述、モデルの記述、`tokenizer.model` を読み、`compiled/ikari-reranker-int8.mlmodelc` を探す。
//! 2. 形式、`inputs_spec`（[`spec::KNOWN`]。版は呼ぶ側の `inputs_version` と同じ）、`stages`、`functions`、`k`、
//!    `window`、`score_order`、`special`、tokenizer の sha256、`io` の形（式 [`feeds::input_descs`]）、モデルの記述の
//!    sha256、weight.bin の大きさを照らす。1 つでも違えば [`LoadError`]。
//! 3. 長さだけで決まる表（[`feeds::Tables`]）を作る。
//! 4. 最初の段（M）をその場で読んで温める。残り（L。`load_xl` なら XL も）は別のスレッドで順に読んで温め、できた段から
//!    チャネルで渡す。全部済んだら（または失敗したら）[`BackgroundDone`] を 1 回呼ぶ。
//!
//! 1 回の採点（[`Reranker::score`]）: 裏で読めた段を待たずに取り込み → トークン化 → `build`（段は入出力の記述の順）→
//! `MLMultiArray` に直接書く → predict 1 回 → `scores` の FP16 の先頭 n 個を f32 に。入力が要る段がまだ無ければ
//! [`ScoreError::NotReady`]。入力は全部の段で作るので、読んだ段の点は段の分け方で変わらない。
//!
//! 2 つの記述の `layout` が `packed` のモデル（詰めた並び。[`crate::packed`]）は、段の関数の代わりに `T` の枠の関数を
//! 読む。1 回の採点は、枠に入る組ごとに predict を呼び、トークンごとの点をここで候補ごとに平均する。`layout` が
//! 無ければ上の動きのまま。predict は途中で止まらないので、取り消し（[`Reranker::score_until`]）は組の呼び出しの前に見る。

use std::marker::PhantomData;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use objc2::rc::autoreleasepool;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::api::{
    BackgroundDone, LoadError, LoadOptions, LoadReport, NotReady, ScoreError, Scored, StageState,
    Units,
};
use crate::build::{Built, EncodeError, Encoder, build};
use crate::call::{Pending, all_finite, build_call, check_cands, finish};
use crate::coreml::{self, Function, PrepareError};
use crate::feeds::{self, DType, Dst, FeedError, Form, InputDesc, ModelDims, Tables};
use crate::packed::{self, Packed};
use crate::spec::{self, Frame, Layout, Shape, Stage};

impl Encoder for ikari_reranker_spm::Processor {
    fn encode(&self, text: &str) -> Result<Vec<u32>, EncodeError> {
        ikari_reranker_spm::Processor::encode(self, text).map_err(|e| EncodeError(e.0.to_owned()))
    }
}

/// 温めの入力。どの段にも入る短いもの。全部の段に同じ `Built` を流す
pub(crate) const WARM_UP_LEFT: &str = "";
pub(crate) const WARM_UP_READING: &str = "かな";
pub(crate) const WARM_UP_CANDS: &[&str] = &["かな", "仮名"];

/// 裏の読み込みのスレッドの名前
pub(crate) const LOAD_THREAD_NAME: &str = "ikari-reranker-load";

pub(crate) fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// 1 つの段か枠（関数）
struct Loaded {
    shape: Shape,
    inputs: Vec<InputDesc>,
    func: Function,
}

/// 読み込みのスレッドから採点の側へ、読んだ段を 1 回だけ渡すための包み
struct Handoff {
    func: Loaded,
}

// SAFETY: Apple の `MLModel` の文書の条件は「1 度に 1 つのスレッドか dispatch queue で使う」で、作ったスレッドに
// 限らない（`loadContentsOfURL:...completionHandler:` も任意のキューでモデルを渡す）。読み込みのスレッドは
// 読み込みと温めを終えてから所有権ごと送り、そのあと一切触らない。`Function` は `Sync` でないままで、受け取った
// `Reranker` は `!Send` なので、以後は受け取ったスレッドだけが使う。チャネルの送受信が前後の順序を保証する
unsafe impl Send for Handoff {}

/// 1 つの段を読む（温めは別）。
fn load_stage(
    compiled: &Path,
    shape: Shape,
    inputs: Vec<InputDesc>,
    units: Units,
) -> Result<(Loaded, Duration), LoadError> {
    let t = Instant::now();
    let func =
        coreml::load(compiled, shape.name(), units).map_err(|message| LoadError::CoreMl {
            function: shape.name().to_string(),
            message,
        })?;
    let d = t.elapsed();
    Ok((
        Loaded {
            shape,
            inputs,
            func,
        },
        d,
    ))
}

/// 決まった短い入力を 1 回流す。点が有限でなければ誤り。
fn warm_up_stage(f: &Loaded, tables: &Tables, b: &Built) -> Result<Duration, LoadError> {
    let wu = |message: String| LoadError::WarmUp {
        function: f.shape.name().to_string(),
        message,
    };
    let t = Instant::now();
    let (s, _) = autoreleasepool(|_| match f.shape {
        Shape::Stage(st) => run(f, &st, tables, b, b.cands.len()),
        Shape::Frame(fr) => {
            let g = packed::split(b, &[fr])
                .ok_or_else(|| ScoreError::Input("warm-up input does not fit".into()))?;
            run_packed(b, &g, &|| false, |_, row| call_packed(f, tables, row))
        }
    })
    .map_err(|e| wu(e.to_string()))?;
    if !all_finite(&s) {
        return Err(wu("non-finite score".into()));
    }
    Ok(t.elapsed())
}

/// 読み込んだモデル。`MLModel` は 1 度に 1 つのスレッドで使うので、受け取ったスレッドだけで使う（`!Send`）
pub struct Reranker {
    spm: ikari_reranker_spm::Processor,
    stages: &'static [Stage],
    layout: Layout,
    tables: Arc<Tables>,
    funcs: Vec<Loaded>,
    pending: Pending<Handoff>,
    _not_send: PhantomData<*const ()>,
}

#[derive(Deserialize, PartialEq, Eq, Debug)]
struct StageJson {
    name: String,
    #[serde(rename = "P")]
    p: usize,
    #[serde(rename = "C")]
    c: usize,
}

/// 照らし終えた入出力の記述とモデルの記述の中身
#[derive(Debug)]
pub(crate) struct Checked {
    pub inputs_spec: &'static str,
    pub stages: &'static [Stage],
    pub layout: Layout,
    pub dims: ModelDims,
    /// 関数の順（[`Layout::shapes`]）の `io[関数]`
    pub io: Vec<Value>,
    /// 入出力の記述の `packages.int8.weight_bin` の大きさ（バイト）
    pub weight_bin_bytes: u64,
}

pub(crate) fn spec_err(m: impl Into<String>) -> LoadError {
    LoadError::Spec(m.into())
}

pub(crate) fn field<'a>(v: &'a Value, key: &str, file: &str) -> Result<&'a Value, LoadError> {
    v.get(key)
        .ok_or_else(|| LoadError::Manifest(format!("{file}: no {key}")))
}

pub(crate) fn str_field<'a>(v: &'a Value, key: &str, file: &str) -> Result<&'a str, LoadError> {
    field(v, key, file)?
        .as_str()
        .ok_or_else(|| LoadError::Manifest(format!("{file}: {key} is not a string")))
}

/// `stages` の欄が、`want` と名前、P、C、順まで同じか
fn stages_equal(v: &Value, want: &[Stage]) -> bool {
    match Vec::<StageJson>::deserialize(v) {
        Ok(got) => {
            got.len() == want.len()
                && got
                    .iter()
                    .zip(want)
                    .all(|(g, w)| g.name == w.name && g.p == w.p && g.c == w.c)
        }
        Err(_) => false,
    }
}

/// 記述の `layout` と `T`。`layout` が無ければ従来の並び。`T` は枠の長さ（短い順の配列。1 つの数も読む）
pub(crate) fn layout_of(v: &Value, file: &str) -> Result<Layout, LoadError> {
    match v.get("layout") {
        None => return Ok(Layout::Stages),
        Some(l) if l.as_str() == Some(spec::LAYOUT_PACKED) => {}
        Some(_) => return Err(spec_err(format!("{file}: unknown layout"))),
    }
    let t = field(v, "T", file)?;
    let one = std::slice::from_ref(t);
    let frames: Option<Vec<Frame>> = t
        .as_array()
        .map_or(one, Vec::as_slice)
        .iter()
        .map(|t| {
            let t = t.as_u64()?;
            spec::FRAMES.iter().find(|f| f.t as u64 == t).copied()
        })
        .collect();
    match frames {
        Some(f) if !f.is_empty() && f.is_sorted_by(|a, b| a.t < b.t) => Ok(Layout::Packed(f)),
        _ => Err(spec_err(format!("{file}: unknown T"))),
    }
}

/// 入出力の記述とモデルの記述の両方にある欄
fn common_fields() -> [(&'static str, Value); 3] {
    [
        ("k", json!(spec::K)),
        ("window", json!(spec::WINDOW)),
        ("score_order", json!(spec::SCORE_ORDER)),
    ]
}

/// モデルの記述と tokenizer.model の sha256 を照らす（Core ML と Core AI で同じ）。返すのは形と、記述の重みの sha256
pub(crate) fn check_model<'a>(
    model: &'a Value,
    inputs_spec: &str,
    stages: &[Stage],
    tokenizer_sha256: &str,
) -> Result<(ModelDims, Option<&'a str>), LoadError> {
    let mo = spec::MODEL_FILE;
    if str_field(model, "format", mo)? != spec::MODEL_FORMAT {
        return Err(LoadError::Manifest(format!("{mo}: unknown format")));
    }
    if str_field(model, "inputs_spec", mo)? != inputs_spec {
        return Err(spec_err(format!("{mo}: inputs_spec differs")));
    }
    if !stages_equal(field(model, "stages", mo)?, stages) {
        return Err(spec_err(format!("{mo}: stages differ")));
    }
    for (key, want) in &common_fields() {
        if field(model, key, mo)? != want {
            return Err(spec_err(format!("{mo}: {key} is not {want}")));
        }
    }
    let special = json!({"unk": spec::UNK, "bos": spec::BOS, "eos": spec::EOS, "pad": spec::PAD, "sep": spec::SEP});
    if field(model, "special", mo)? != &special {
        return Err(spec_err(format!("{mo}: special differs")));
    }
    let tok = field(model, "tokenizer", mo)?;
    if tok.get("file").and_then(Value::as_str) != Some(spec::TOKENIZER_FILE)
        || tok.get("sha256").and_then(Value::as_str) != Some(spec::TOKENIZER_SHA256)
    {
        return Err(LoadError::Tokenizer(format!("{mo}: tokenizer differs")));
    }
    if tokenizer_sha256 != spec::TOKENIZER_SHA256 {
        return Err(LoadError::Tokenizer("tokenizer sha256 differs".to_owned()));
    }
    let cfg = field(model, "config", mo)?;
    let int = |k: &str| -> Result<usize, LoadError> {
        cfg.get(k)
            .and_then(Value::as_u64)
            .map(|x| x as usize)
            .ok_or_else(|| LoadError::Manifest(format!("{mo}: no config.{k}")))
    };
    let float = |k: &str| -> Result<f64, LoadError> {
        cfg.get(k)
            .and_then(Value::as_f64)
            .ok_or_else(|| LoadError::Manifest(format!("{mo}: no config.{k}")))
    };
    let dims = ModelDims {
        hidden_size: int("hidden_size")?,
        num_attention_heads: int("num_attention_heads")?,
        global_rope_theta: float("global_rope_theta")?,
        local_rope_theta: float("local_rope_theta")?,
    };
    if int("vocab_size")? != spec::VOCAB_SIZE {
        return Err(spec_err("config.vocab_size differs"));
    }
    if int("local_attention")? / 2 != spec::WINDOW {
        return Err(spec_err("half of config.local_attention is not the window"));
    }
    if dims.num_attention_heads == 0
        || !dims.hidden_size.is_multiple_of(dims.num_attention_heads)
        || !(dims.hidden_size / dims.num_attention_heads).is_multiple_of(2)
    {
        return Err(spec_err("bad head dimension"));
    }
    let weights = field(model, "weights", mo)?
        .get("sha256")
        .and_then(Value::as_str);
    Ok((dims, weights))
}

/// 入出力の記述、モデルの記述、tokenizer.model の sha256 を照らす（読み込みの 2）。`io` は段ごとに返す
/// （形の照合は [`check_io`]）
pub(crate) fn check_manifest(
    manifest: &[u8],
    model_json: &[u8],
    tokenizer_sha256: &str,
    inputs_version: u32,
) -> Result<Checked, LoadError> {
    let (mf, mo) = (spec::MANIFEST_FILE, spec::MODEL_FILE);
    let man: Value = serde_json::from_slice(manifest)
        .map_err(|e| LoadError::Manifest(format!("{mf}: not json: {e}")))?;
    let model: Value = serde_json::from_slice(model_json)
        .map_err(|e| LoadError::Manifest(format!("{mo}: not json: {e}")))?;

    // 入出力の記述
    if str_field(&man, "format", mf)? != spec::MANIFEST_FORMAT {
        return Err(LoadError::Manifest(format!("{mf}: unknown format")));
    }
    let raw_spec = str_field(&man, "inputs_spec", mf)?;
    let (inputs_spec, stages) = spec::KNOWN
        .iter()
        .find(|(s, _)| *s == raw_spec)
        .copied()
        .ok_or_else(|| spec_err(format!("{mf}: unknown inputs_spec")))?;
    if spec::inputs_version(inputs_spec) != Some(inputs_version) {
        return Err(spec_err(format!(
            "{mf}: inputs_spec version differs from {inputs_version}"
        )));
    }
    // 学習の規則（無ければ変換の規則と同じ）。違う規則で学習した重みは読まない
    if let Some(v) = man.get("model_inputs_spec")
        && v.as_str() != Some(inputs_spec)
    {
        return Err(spec_err(format!("{mf}: model_inputs_spec differs")));
    }
    let layout = layout_of(&man, mf)?;
    if layout_of(&model, mo)? != layout {
        return Err(spec_err(format!("{mf}: layout or T differs from {mo}")));
    }
    let shapes = layout.shapes(stages);
    let names: Vec<&str> = shapes.iter().map(Shape::name).collect();
    if !stages_equal(field(&man, "stages", mf)?, stages) {
        return Err(spec_err(format!("{mf}: stages differ")));
    }
    let functions: Option<Vec<&str>> = field(&man, "functions", mf)?
        .as_array()
        .and_then(|a| a.iter().map(|x| x.as_str()).collect());
    if functions.as_deref() != Some(&names[..]) {
        return Err(spec_err(format!("{mf}: functions differ from the layout")));
    }
    for (key, want) in &common_fields() {
        if field(&man, key, mf)? != want {
            return Err(spec_err(format!("{mf}: {key} is not {want}")));
        }
    }
    if str_field(&man, "model_json_sha256", mf)? != sha256_hex(model_json) {
        return Err(LoadError::Manifest(format!(
            "{mf}: model_json_sha256 differs from {mo}"
        )));
    }
    let pk = spec::PACKAGE_KEY;
    let Some(package) = field(&man, "packages", mf)?
        .get(pk)
        .filter(|p| p.is_object())
    else {
        return Err(LoadError::Manifest(format!("{mf}: no packages.{pk}")));
    };
    // weight.bin は 1 つにまとまっている前提。大きさを compiled/ の側と照らす（load）
    let weight_bin_bytes = match package.get("weight_bin").and_then(Value::as_object) {
        Some(w) if w.len() == 1 => w.values().next().and_then(Value::as_u64),
        _ => None,
    }
    .ok_or_else(|| {
        LoadError::Manifest(format!("{mf}: packages.{pk}.weight_bin is not one size"))
    })?;

    let (dims, wsha) = check_model(&model, inputs_spec, stages, tokenizer_sha256)?;
    if wsha.is_none() || wsha != man.get("weights_sha256").and_then(Value::as_str) {
        return Err(LoadError::Manifest(format!(
            "{mf}: weights_sha256 differs from {mo}"
        )));
    }

    let io = field(&man, "io", mf)?;
    let io = names
        .iter()
        .map(|name| {
            io.get(*name)
                .cloned()
                .ok_or_else(|| spec_err(format!("{mf}: no io.{name}")))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Checked {
        inputs_spec,
        stages,
        layout,
        dims,
        io,
        weight_bin_bytes,
    })
}

fn form_str(f: Form) -> &'static str {
    match f {
        Form::B => "b",
        Form::C => "c",
    }
}

fn dtype_str(d: DType) -> &'static str {
    match d {
        DType::I32 => "int32",
        DType::F16 => "float16",
    }
}

/// 関数の入力の一覧
fn descs_of(shape: &Shape, dims: &ModelDims) -> Vec<InputDesc> {
    match shape {
        Shape::Stage(st) => feeds::input_descs(st, dims),
        Shape::Frame(f) => packed::input_descs(f, dims),
    }
}

/// 入出力の記述の `io[関数]` が、式から出る形（`descs`）、形（`form`）、出力 `scores`（FP16。段は候補ごとの [K]、
/// 枠はトークンごとの [T]）と同じか。
pub(crate) fn check_io(io: &Value, shape: &Shape, descs: &[InputDesc]) -> Result<(), LoadError> {
    let name = shape.name();
    let (form, outputs) = match shape {
        Shape::Stage(st) => (form_str(feeds::form_of(st)), spec::K),
        Shape::Frame(f) => (spec::LAYOUT_PACKED, f.t),
    };
    if io.get("form").and_then(Value::as_str) != Some(form) {
        return Err(spec_err(format!("io.{name}.form が {form} でない")));
    }
    let got = io
        .get("inputs")
        .and_then(Value::as_object)
        .ok_or_else(|| spec_err(format!("io.{name}.inputs が無い")))?;
    if got.len() != descs.len() {
        return Err(spec_err(format!(
            "io.{name}.inputs の数が {} でない（{}）",
            descs.len(),
            got.len()
        )));
    }
    for d in descs {
        let want = json!([d.shape, dtype_str(d.dtype)]);
        if got.get(d.name) != Some(&want) {
            return Err(spec_err(format!(
                "io.{name}.inputs.{} が {want} でない",
                d.name
            )));
        }
    }
    let want_out = json!({coreml::OUTPUT: [[outputs], "float16"]});
    if io.get("outputs") != Some(&want_out) {
        return Err(spec_err(format!("io.{name}.outputs が {want_out} でない")));
    }
    Ok(())
}

/// `compiled/…mlmodelc/weights/weight.bin` の大きさが入出力の記述の `packages.int8.weight_bin` と同じか。
/// mlmodelc と入出力の記述を結びつける軽い確かめ（中身の sha256 は檻役が照らす。ADR 0089 §7.2）。
pub(crate) fn check_weight_bin(compiled: &Path, want: u64) -> Result<(), LoadError> {
    let path = compiled.join("weights").join("weight.bin");
    let got = std::fs::metadata(&path)
        .map_err(|e| LoadError::Manifest(format!("cannot read weight.bin: {}", e.kind())))?
        .len();
    if got != want {
        return Err(LoadError::Manifest(format!(
            "weight.bin size {got} differs from the manifest ({want})"
        )));
    }
    Ok(())
}

/// 段の関数を 1 回呼ぶ。返すのは先頭の `n` 個の点。
fn run(
    f: &Loaded,
    stage: &Stage,
    tables: &Tables,
    b: &Built,
    n: usize,
) -> Result<(Vec<f32>, [Duration; 3]), ScoreError> {
    call(f, n, |inp, dst| tables.write(b, stage, inp, dst))
}

/// 枠の関数を 1 回呼ぶ。返すのは列のトークンごとの点（余りを除く）。
fn call_packed(
    f: &Loaded,
    tables: &Tables,
    row: &Packed,
) -> Result<(Vec<f32>, [Duration; 3]), ScoreError> {
    call(f, row.used(), |inp, dst| row.write(tables, inp, dst))
}

/// 組ごとに `predict`（組の番号と列を受け、トークンごとの点を返す）を呼び、候補の順に点を並べる。時間は全部の呼び出しの
/// 合計。どの呼び出しの前にも `cancelled` を見て、立っていれば残りを呼ばない（途中までの点は返さない）
fn run_packed(
    b: &Built,
    groups: &[packed::Group],
    cancelled: &dyn Fn() -> bool,
    mut predict: impl FnMut(usize, &Packed) -> Result<(Vec<f32>, [Duration; 3]), ScoreError>,
) -> Result<(Vec<f32>, [Duration; 3]), ScoreError> {
    let feed = |e: FeedError| ScoreError::Input(format!("packed: {e}"));
    let mut scores = Vec::with_capacity(b.cands.len());
    let mut times = [Duration::ZERO; 3];
    for (i, g) in groups.iter().enumerate() {
        if cancelled() {
            return Err(ScoreError::Cancelled);
        }
        let t = Instant::now();
        let row = Packed::new(b, g).map_err(feed)?;
        times[0] += t.elapsed();
        let (tokens, spent) = predict(i, &row)?;
        for (total, d) in times.iter_mut().zip(spent) {
            *total += d;
        }
        scores.extend(row.means(&tokens).map_err(feed)?);
    }
    Ok((scores, times))
}

/// 1 回の predict（入力の用意、predict、取り出し）。返す時間は [feeds, predict, 取り出し]。
fn call(
    f: &Loaded,
    n: usize,
    write: impl Fn(&InputDesc, Dst<'_>) -> Result<(), FeedError>,
) -> Result<(Vec<f32>, [Duration; 3]), ScoreError> {
    let core = |message: String| ScoreError::CoreMl {
        function: f.shape.name().to_string(),
        message,
    };
    let t0 = Instant::now();
    let prepared = f
        .func
        .prepare(&f.inputs, |inp, dst| {
            write(inp, dst).map_err(|e| e.to_string())
        })
        .map_err(|e| match e {
            PrepareError::Write(m) => {
                ScoreError::Input(format!("feeds（{}）: {m}", f.shape.name()))
            }
            PrepareError::CoreMl(m) => core(m),
        })?;
    let t1 = Instant::now();
    let out = f.func.predict(&prepared).map_err(core)?;
    let t2 = Instant::now();
    let scores = out.scores(n).map_err(core)?;
    let t3 = Instant::now();
    Ok((scores, [t1 - t0, t2 - t1, t3 - t2]))
}

impl Reranker {
    /// `dir` は入出力の記述、モデルの記述、`tokenizer.model`、`compiled/` を持つ場所。最初の段（M）だけを読んで返し、
    /// 残りは別のスレッドで読む（モジュールの説明の 4）。裏の段が全部済んだら（失敗したら）`done` を 1 回呼ぶ
    /// （裏で読む段が無ければ、戻る前に `Ok` で呼ぶ）。照合と最初の段の失敗は `LoadError`（`done` は呼ばない）
    pub fn load(
        dir: &Path,
        o: &LoadOptions,
        done: BackgroundDone,
    ) -> Result<(Self, LoadReport), LoadError> {
        let read = |name: &str| {
            std::fs::read(dir.join(name))
                .map_err(|e| LoadError::Manifest(format!("cannot read {name}: {}", e.kind())))
        };
        let manifest = read(spec::MANIFEST_FILE)?;
        let model_json = read(spec::MODEL_FILE)?;
        let tok_path = dir.join(spec::TOKENIZER_FILE);
        let tokenizer = std::fs::read(&tok_path)
            .map_err(|e| LoadError::Tokenizer(format!("cannot read tokenizer: {}", e.kind())))?;
        let compiled = dir.join(spec::COMPILED_DIR);
        if !compiled.is_dir() {
            return Err(LoadError::Manifest(format!("no {}", spec::COMPILED_DIR)));
        }
        let c = check_manifest(
            &manifest,
            &model_json,
            &sha256_hex(&tokenizer),
            o.inputs_version,
        )?;
        check_weight_bin(&compiled, c.weight_bin_bytes)?;
        let shapes = c.layout.shapes(c.stages);
        let mut descs = Vec::with_capacity(shapes.len());
        for (shape, io) in shapes.iter().zip(&c.io) {
            let d = descs_of(shape, &c.dims);
            check_io(io, shape, &d)?;
            descs.push(d);
        }
        let spm = ikari_reranker_spm::Processor::open(&tok_path)
            .map_err(|e| LoadError::Tokenizer(e.to_string()))?;
        let tables = Arc::new(Tables::new(&c.dims, c.stages));

        // その場で読む段（最初の 1 つ）と、裏で読む段に分ける
        let mut now = Vec::with_capacity(1);
        let mut later = Vec::new();
        let count = shapes.len();
        for (i, (shape, inputs)) in shapes.into_iter().zip(descs).enumerate() {
            if i == 0 {
                now.push((shape, inputs));
            } else if shape != Shape::Stage(spec::XL) || o.load_xl {
                later.push((shape, inputs));
            }
        }
        let mut funcs = Vec::with_capacity(count);
        let mut load_t = Vec::with_capacity(now.len());
        for (shape, inputs) in now {
            let (f, d) = load_stage(&compiled, shape, inputs, o.units)?;
            load_t.push((shape.name(), d));
            funcs.push(f);
        }
        let mut me = Self {
            spm,
            stages: c.stages,
            layout: c.layout,
            tables,
            funcs,
            pending: Pending::none(),
            _not_send: PhantomData,
        };
        let mut warm = Vec::new();
        if o.warm_up {
            let b = me.warm_up_input()?;
            for f in &me.funcs {
                warm.push((f.shape.name(), warm_up_stage(f, &me.tables, &b)?));
            }
        }
        if later.is_empty() {
            done(Ok(()));
        } else {
            me.pending = me.spawn_loader(compiled, later, o, done)?;
        }
        Ok((
            me,
            LoadReport {
                inputs_spec: c.inputs_spec,
                stages: c.stages,
                load: load_t,
                warm_up: warm,
            },
        ))
    }

    /// 温めの入力（どの段の関数にも同じものを流す）
    fn warm_up_input(&self) -> Result<Built, LoadError> {
        build(
            WARM_UP_LEFT,
            WARM_UP_READING,
            WARM_UP_CANDS,
            &self.spm,
            self.stages,
        )
        .map_err(|e| LoadError::WarmUp {
            function: String::new(),
            message: format!("build: {e}"),
        })
    }

    /// `later` の段を順に読むスレッドを起こす。1 つの段が失敗しても次の段は読む。全部が済んだら `done` を呼ぶ
    /// （失敗があれば最初の失敗で）
    fn spawn_loader(
        &self,
        compiled: std::path::PathBuf,
        later: Vec<(Shape, Vec<InputDesc>)>,
        o: &LoadOptions,
        done: BackgroundDone,
    ) -> Result<Pending<Handoff>, LoadError> {
        let names: Vec<&'static str> = later.iter().map(|(shape, _)| shape.name()).collect();
        let warm = if o.warm_up {
            Some(self.warm_up_input()?)
        } else {
            None
        };
        let tables = Arc::clone(&self.tables);
        let units: Units = o.units;
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name(LOAD_THREAD_NAME.into())
            .spawn(move || {
                let mut first_failure = None;
                for (shape, inputs) in later {
                    let r = autoreleasepool(|_| {
                        let (func, _) = load_stage(&compiled, shape, inputs, units)?;
                        if let Some(b) = &warm {
                            warm_up_stage(&func, &tables, b)?;
                        }
                        Ok(Handoff { func })
                    });
                    let r = r.map_err(|e: LoadError| {
                        let m = e.to_string();
                        first_failure.get_or_insert(e);
                        m
                    });
                    // 受け手（Reranker）が捨てられていたら、残りは読まない
                    if tx.send((shape.name(), r)).is_err() {
                        return;
                    }
                }
                done(first_failure.map_or(Ok(()), Err));
            })
            .map_err(|e| LoadError::CoreMl {
                function: names.join(","),
                message: format!("cannot start the load thread: {}", e.kind()),
            })?;
        Ok(Pending::new(rx, names))
    }

    /// 裏で読み終わった段を取り込む。`block` でなければ待たない
    fn receive(&mut self, block: bool) {
        let funcs = &mut self.funcs;
        self.pending.receive(block, |h| funcs.push(h.func));
    }

    /// 段の今の状態（待たない）。manifest に無い名前は `None`。
    pub fn stage_state(&mut self, name: &str) -> Option<StageState> {
        self.receive(false);
        let shapes = self.layout.shapes(self.stages);
        let shape = shapes.iter().find(|s| s.name() == name)?;
        Some(if self.funcs.iter().any(|f| f.shape == *shape) {
            StageState::Ready
        } else {
            StageState::NotReady(self.pending.not_ready(name))
        })
    }

    /// 裏の読み込みが全部終わるまで待つ（試験と、同じプロセスで読む評価・CLI 向け。製品の子は待たない）。
    /// 失敗した段の名前を返す
    pub fn wait_background(&mut self) -> Vec<&'static str> {
        self.receive(true);
        self.pending.failed.iter().map(|(n, _)| *n).collect()
    }

    /// `left` と `reading` は整えたあとの値。返す点は候補と同じ数で、小さいほど上。
    pub fn score(
        &mut self,
        left: &str,
        reading: &str,
        cands: &[&str],
    ) -> Result<Scored, ScoreError> {
        self.score_until(left, reading, cands, &|| false)
    }

    /// [`Self::score`] と同じ。詰めた並びでは、呼び出しごとの前に `cancelled` を見て、立っていれば
    /// [`ScoreError::Cancelled`] で戻る。`layout` が無いモデルは呼び出しが 1 回なので見ない（始める前は呼ぶ側が見る）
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
        self.receive(false);
        autoreleasepool(|_| self.score_in_pool(left, reading, cands, cancelled))
    }

    fn score_in_pool(
        &self,
        left: &str,
        reading: &str,
        cands: &[&str],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Scored, ScoreError> {
        let n = cands.len();
        let t0 = Instant::now();
        let (b, st) = build_call(left, reading, cands, &self.spm, self.stages)?;
        if b.cands.len() != n {
            return Err(ScoreError::Input("candidate count differs".into()));
        }
        let (name, t_build, (scores, [t_feeds, t_pred, t_read])) = match &self.layout {
            Layout::Stages => {
                let f = self.func(Shape::Stage(st))?;
                let t_build = t0.elapsed();
                (st.name, t_build, run(f, &st, &self.tables, &b, n)?)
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
                (
                    name,
                    t_build,
                    run_packed(&b, &groups, cancelled, |i, row| {
                        call_packed(funcs[i], &self.tables, row)
                    })?,
                )
            }
        };
        finish(&b, name, scores, [t_build, t_feeds, t_pred, t_read])
    }

    /// 読めている関数。まだなら、使えない理由を返す
    fn func(&self, shape: Shape) -> Result<&Loaded, ScoreError> {
        self.funcs
            .iter()
            .find(|f| f.shape == shape)
            .ok_or_else(|| ScoreError::NotReady {
                stage: shape.name(),
                reason: self.pending.not_ready(shape.name()),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::{T160, T256};

    const SPEC: &str = "ikari-reranker-inputs/2";

    fn dims() -> ModelDims {
        ModelDims {
            hidden_size: 512,
            num_attention_heads: 8,
            global_rope_theta: 160000.0,
            local_rope_theta: 10000.0,
        }
    }

    /// `layout` と `T` を足す（`None` なら足さない）
    fn with_layout(mut v: Value, layout: Option<(&str, Value)>) -> Value {
        if let Some((layout, t)) = layout {
            v["layout"] = json!(layout);
            v["T"] = t;
        }
        v
    }

    fn stages_json() -> Value {
        json!([
            {"name": "M", "P": 64, "C": 16},
            {"name": "L", "P": 128, "C": 32},
            {"name": "XL", "P": 128, "C": 96},
        ])
    }

    fn model(layout: Option<(&str, Value)>) -> Value {
        let v = json!({
            "format": spec::MODEL_FORMAT,
            "inputs_spec": SPEC,
            "stages": stages_json(),
            "k": spec::K,
            "window": spec::WINDOW,
            "score_order": spec::SCORE_ORDER,
            "special": {"unk": 0, "bos": 1, "eos": 2, "pad": 3, "sep": 4},
            "tokenizer": {"file": spec::TOKENIZER_FILE, "sha256": spec::TOKENIZER_SHA256},
            "config": {
                "hidden_size": 512,
                "num_attention_heads": 8,
                "global_rope_theta": 160000.0,
                "local_rope_theta": 10000.0,
                "vocab_size": spec::VOCAB_SIZE,
                "local_attention": spec::WINDOW * 2,
            },
            "weights": {"sha256": "w"},
        });
        with_layout(v, layout)
    }

    fn io_of(shape: &Shape) -> Value {
        let inputs: serde_json::Map<String, Value> = descs_of(shape, &dims())
            .into_iter()
            .map(|d| (d.name.to_owned(), json!([d.shape, dtype_str(d.dtype)])))
            .collect();
        let (form, n) = match shape {
            Shape::Stage(st) => (form_str(feeds::form_of(st)), spec::K),
            Shape::Frame(f) => ("packed", f.t),
        };
        json!({"form": form, "inputs": inputs, "outputs": {"scores": [[n], "float16"]}})
    }

    fn manifest(model: &Value, shapes: &[Shape], layout: Option<(&str, Value)>) -> Value {
        let io: serde_json::Map<String, Value> = shapes
            .iter()
            .map(|s| (s.name().to_owned(), io_of(s)))
            .collect();
        let v = json!({
            "format": spec::MANIFEST_FORMAT,
            "inputs_spec": SPEC,
            "stages": stages_json(),
            "functions": shapes.iter().map(Shape::name).collect::<Vec<_>>(),
            "k": spec::K,
            "window": spec::WINDOW,
            "score_order": spec::SCORE_ORDER,
            "model_json_sha256": sha256_hex(model.to_string().as_bytes()),
            "packages": {"int8": {"weight_bin": {"weight.bin": 10}}},
            "weights_sha256": "w",
            "io": io,
        });
        with_layout(v, layout)
    }

    fn check(man: &Value, model: &Value) -> Result<Checked, LoadError> {
        let bytes = |v: &Value| v.to_string().into_bytes();
        check_manifest(&bytes(man), &bytes(model), spec::TOKENIZER_SHA256, 2)
    }

    fn check_all_io(c: &Checked) -> Result<(), LoadError> {
        let shapes = c.layout.shapes(c.stages);
        assert_eq!(shapes.len(), c.io.len());
        shapes
            .iter()
            .zip(&c.io)
            .try_for_each(|(s, io)| check_io(io, s, &descs_of(s, &c.dims)))
    }

    #[test]
    fn records_without_a_layout_are_read_as_before() {
        let shapes = [spec::M, spec::L, spec::XL].map(Shape::Stage);
        let mo = model(None);
        let c = check(&manifest(&mo, &shapes, None), &mo).unwrap();
        assert_eq!(c.layout, Layout::Stages);
        assert_eq!(c.layout.shapes(c.stages), shapes);
        check_all_io(&c).unwrap();
    }

    #[test]
    fn a_packed_record_reads_the_frames_of_t() {
        for (t, frames) in [
            (json!(160), vec![T160]),
            (json!(256), vec![T256]),
            (json!([160, 256]), vec![T160, T256]),
        ] {
            let layout = Some(("packed", t));
            let shapes: Vec<Shape> = frames.iter().copied().map(Shape::Frame).collect();
            let mo = model(layout.clone());
            let c = check(&manifest(&mo, &shapes, layout), &mo).unwrap();
            assert_eq!(c.layout, Layout::Packed(frames));
            check_all_io(&c).unwrap();
        }
    }

    #[test]
    fn a_wrong_layout_or_t_is_refused() {
        for v in [
            json!({"layout": "other", "T": 160}),
            json!({"layout": null, "T": 160}),
            json!({"layout": "packed"}),
            json!({"layout": "packed", "T": 128}),
            json!({"layout": "packed", "T": "160"}),
            json!({"layout": "packed", "T": []}),
            json!({"layout": "packed", "T": [256, 160]}),
            json!({"layout": "packed", "T": [160, 160]}),
        ] {
            assert!(layout_of(&v, "f").is_err(), "{v}");
        }
    }

    #[test]
    fn the_two_records_must_agree_on_the_layout() {
        let packed = |t: usize| Some(("packed", json!(t)));
        let frame = [Shape::Frame(T160)];
        for (of_manifest, of_model) in [
            (packed(160), None),
            (None, packed(160)),
            (packed(160), packed(256)),
        ] {
            let mo = model(of_model);
            let got = check(&manifest(&mo, &frame, of_manifest), &mo);
            assert!(matches!(got, Err(LoadError::Spec(_))), "{got:?}");
        }
        // 詰めた並びの記述に、段の関数が書いてある
        let mo = model(packed(160));
        let stages = [spec::M, spec::L, spec::XL].map(Shape::Stage);
        assert!(check(&manifest(&mo, &stages, packed(160)), &mo).is_err());
    }

    /// 分けた呼び出しの間で取り消しを見る。取り消したら残りを呼ばず、途中までの点も返さない
    #[test]
    fn cancelling_stops_before_the_next_packed_call() {
        let b = Built {
            shared: vec![7; 10],
            cands: vec![vec![8; 90]; 5],
            stage: None,
            fallback: None,
            left_tokens: 0,
            cand_tokens: vec![90; 5],
            truncated: vec![false; 5],
            left_dropped: 0,
        };
        let groups = packed::split(&b, &[T160, T256]).unwrap();
        assert_eq!(groups.len(), 3);
        let run = |stop_after: usize| {
            let calls = std::cell::Cell::new(0);
            let r = run_packed(&b, &groups, &|| calls.get() >= stop_after, |i, row| {
                assert_eq!(i, calls.get());
                calls.set(i + 1);
                Ok((vec![i as f32; row.used()], [Duration::ZERO; 3]))
            });
            (r.map(|(s, _)| s), calls.get())
        };
        assert_eq!(run(usize::MAX), (Ok(vec![0.0, 0.0, 1.0, 1.0, 2.0]), 3));
        assert_eq!(run(1), (Err(ScoreError::Cancelled), 1));
        assert_eq!(run(0), (Err(ScoreError::Cancelled), 0));
    }

    /// 枠の出力は `[T]`。候補ごとの `[K]` や、別の枠の形は読まない
    #[test]
    fn the_output_of_a_frame_is_one_score_per_token() {
        let shape = Shape::Frame(T160);
        let descs = descs_of(&shape, &dims());
        let mut io = io_of(&shape);
        check_io(&io, &shape, &descs).unwrap();
        io["outputs"] = json!({"scores": [[spec::K], "float16"]});
        assert!(check_io(&io, &shape, &descs).is_err());
        assert!(check_io(&io_of(&Shape::Frame(T256)), &shape, &descs).is_err());
    }
}
