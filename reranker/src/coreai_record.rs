//! Core AI の組の記述（[`spec::CORE_AI_RECORD_FILE`]）の照合。詰めた並び（`layout` が `packed`）の組だけが対象。
//!
//! 関数は `T` の枠ごとに 1 つで、全部が 1 つの `.aimodelc` に入っている。`stages` は関数の一覧ではなく、入力を切る上限の
//! 表（[`crate::build()`] が使う）。入出力の形は、ikari が組み立てる形（[`core_ai_packed_inputs`]）と同じでなければ読まない。
//! ファイルの中身の sha256 は檻役が照らすので、ここでは見ない。

use serde_json::{Map, Value, json};

use crate::api::LoadError;
use crate::emb::{CoreAiSource, core_ai_packed_inputs};
use crate::feeds::ModelDims;
use crate::reranker::{common_fields, dtype_str, field, layout_of, sha256_hex, spec_err};
use crate::spec::{self, Layout, Stage};

/// 記述の `table.dtype`
const TABLE_DTYPE: &str = "float16";

/// 呼ぶ側が決めた埋め込みの表（組の置き場からの相対と、行数、列数）
pub(crate) struct TableShape<'a> {
    pub path: &'a str,
    pub rows: usize,
    pub dim: usize,
}

/// 記述を、モデルの記述（`model_json` と、それを読んだ `model`）と、ikari が組み立てる形に照らす。`layout` はモデルの
/// 記述の並び。詰めた並びでなければ、見る物が無い
pub(crate) fn check_packed_record(
    record: &[u8],
    model_json: &[u8],
    model: &Value,
    layout: &Layout,
    stages: &[Stage],
    dims: &ModelDims,
    table: &TableShape<'_>,
) -> Result<(), LoadError> {
    let file = spec::CORE_AI_RECORD_FILE;
    let Layout::Packed(frames) = layout else {
        return Ok(());
    };
    let rec: Value = serde_json::from_slice(record)
        .map_err(|_| LoadError::Manifest(format!("{file}: not json")))?;
    if layout_of(&rec, file)? != *layout {
        return Err(spec_err(format!(
            "{file}: layout or T differs from {}",
            spec::MODEL_FILE
        )));
    }
    let (mut inputs, mut outputs) = (Map::new(), Map::new());
    for f in frames {
        let descs: Vec<Value> = core_ai_packed_inputs(f, dims)
            .iter()
            .map(CoreAiSource::desc)
            .map(|d| json!([d.name, d.shape, dtype_str(d.dtype)]))
            .collect();
        inputs.insert(f.name.to_owned(), json!(descs));
        outputs.insert(f.name.to_owned(), json!([[spec::OUTPUT, [f.t], "float16"]]));
    }
    let names: Vec<&str> = frames.iter().map(|f| f.name).collect();
    let limits: Vec<Value> = stages
        .iter()
        .map(|s| json!({"name": s.name, "P": s.p, "C": s.c}))
        .collect();
    let weights = model.pointer("/weights/sha256").cloned();
    let same = [
        ("format", json!(spec::CORE_AI_RECORD_FORMAT)),
        (
            "inputs_spec",
            field(model, "inputs_spec", spec::MODEL_FILE)?.clone(),
        ),
        ("model_json_sha256", json!(sha256_hex(model_json))),
        ("weights_sha256", weights.unwrap_or_default()),
        ("functions", json!(names)),
        ("stages", json!(limits)),
        ("output", json!(spec::OUTPUT)),
        ("inputs", Value::Object(inputs)),
        ("outputs", Value::Object(outputs)),
    ];
    for (key, want) in same.iter().chain(&common_fields()) {
        if want.is_null() || field(&rec, key, file)? != want {
            return Err(spec_err(format!("{file}: {key} differs")));
        }
    }
    let nested = [
        ("/table/file", json!(table.path)),
        ("/table/shape", json!([table.rows, table.dim])),
        ("/table/dtype", json!(TABLE_DTYPE)),
        ("/compiled/packed/dir", json!(spec::CORE_AI_PACKED_BUNDLE)),
    ];
    for (at, want) in &nested {
        if rec.pointer(at) != Some(want) {
            return Err(spec_err(format!("{file}: {at} differs")));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::{KNOWN, T160, T256};

    const DIMS: ModelDims = ModelDims {
        hidden_size: 512,
        num_attention_heads: 8,
        global_rope_theta: 160000.0,
        local_rope_theta: 10000.0,
    };
    const TABLE: TableShape<'_> = TableShape {
        path: "embedding.fp16.bin",
        rows: spec::VOCAB_SIZE,
        dim: 512,
    };

    fn model() -> Value {
        json!({"inputs_spec": KNOWN[0].0, "weights": {"sha256": "w"}})
    }

    /// 学習側の 2026-12-30 の組の記述と同じ形（照らす欄だけ）
    fn record() -> Value {
        let io = |t: usize| {
            json!([
                ["emb", [1, t, 512], "float16"],
                ["cos_g", [1, 64, 1, t], "float16"],
                ["sin_g", [1, 64, 1, t], "float16"],
                ["cos_l", [1, 64, 1, t], "float16"],
                ["sin_l", [1, 64, 1, t], "float16"],
                ["bias_g", [1, t, 1, t], "float16"],
                ["bias_l", [1, t, 1, t], "float16"],
            ])
        };
        json!({
            "format": "ikari-reranker-coreai/1",
            "inputs_spec": "ikari-reranker-inputs/2",
            "model_json_sha256": sha256_hex(model().to_string().as_bytes()),
            "weights_sha256": "w",
            "layout": "packed",
            "T": [160, 256],
            "functions": ["T160", "T256"],
            "default_function": "T160",
            "k": 32,
            "window": 64,
            "score_order": "lower_is_better",
            "stages": [
                {"name": "M", "P": 64, "C": 16},
                {"name": "L", "P": 128, "C": 32},
                {"name": "XL", "P": 128, "C": 96},
            ],
            "output": "scores",
            "inputs": {"T160": io(160), "T256": io(256)},
            "outputs": {
                "T160": [["scores", [160], "float16"]],
                "T256": [["scores", [256], "float16"]],
            },
            "table": {"file": "embedding.fp16.bin", "shape": [102400, 512], "dtype": "float16"},
            "compiled": {"packed": {"dir": "compiled/packed.aimodelc", "files": {}}},
        })
    }

    fn check(rec: &Value) -> Result<(), LoadError> {
        let model = model();
        check_packed_record(
            rec.to_string().as_bytes(),
            model.to_string().as_bytes(),
            &model,
            &Layout::Packed(vec![T160, T256]),
            KNOWN[0].1,
            &DIMS,
            &TABLE,
        )
    }

    #[test]
    fn the_delivered_shape_is_accepted() {
        assert_eq!(check(&record()), Ok(()));
    }

    #[test]
    fn any_difference_is_refused() {
        for (at, bad) in [
            ("/format", json!("other/1")),
            ("/inputs_spec", json!("ikari-reranker-inputs/1")),
            ("/model_json_sha256", json!("0")),
            ("/weights_sha256", json!("other")),
            ("/layout", json!("other")),
            ("/T", json!([160])),
            ("/functions", json!(["main"])),
            ("/k", json!(16)),
            ("/window", json!(128)),
            ("/score_order", json!("higher_is_better")),
            ("/stages/2/C", json!(64)),
            ("/output", json!("logits")),
            ("/inputs/T256/0", json!(["ids", [1, 256], "int32"])),
            ("/outputs/T160/0/1", json!([32])),
            ("/table/file", json!("other.bin")),
            ("/table/shape", json!([102400, 768])),
            ("/table/dtype", json!("float32")),
            ("/compiled/packed/dir", json!("compiled/M.aimodelc")),
        ] {
            let mut rec = record();
            *rec.pointer_mut(at).unwrap() = bad;
            let got = check(&rec);
            assert!(matches!(got, Err(LoadError::Spec(_))), "{at}: {got:?}");
        }
    }
}
