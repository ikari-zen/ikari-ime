//! 入力の仕様の定数（学習側の入力の約束と同じ値）。
//!
//! 段は入出力の記述の `stages` から読み、[`KNOWN`] のどれかと名前・P・C・順まで同じでなければ使わない。
//! 形式の識別子（入出力の記述・モデルの記述の `format`、`inputs_spec`）の文字列は、この crate にだけ置く
//! （ADR 0089 §9 の 3。エンジンに reranker の形式の識別子が無いことを検査で見る）。

/// 1 つの段の形
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Stage {
    pub name: &'static str,
    /// 共有部分（`<s> 左 <sep> 読み <sep> </s>`）のトークンの上限
    pub p: usize,
    /// 候補 1 つ（表記 + `</s>`）のトークンの上限
    pub c: usize,
}

pub const M: Stage = Stage {
    name: "M",
    p: 64,
    c: 16,
};
pub const L: Stage = Stage {
    name: "L",
    p: 128,
    c: 32,
};
pub const XL: Stage = Stage {
    name: "XL",
    p: 128,
    c: 96,
};

/// 詰めた並び（[`crate::packed`]）の 1 つの枠。関数 1 つに当たる
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Frame {
    /// 関数の名前
    pub name: &'static str,
    /// 列の長さ（トークン）
    pub t: usize,
}

pub const T160: Frame = Frame {
    name: "T160",
    t: 160,
};
pub const T256: Frame = Frame {
    name: "T256",
    t: 256,
};
/// 既知の枠（短い順）
pub const FRAMES: &[Frame] = &[T160, T256];

/// 記述の `layout` の値と、`CallReport` の段の名前（詰めた並び）
pub const LAYOUT_PACKED: &str = "packed";

/// モデルの入力の並び
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Layout {
    /// 段ごとに席が決まった並び（記述に `layout` が無い）
    Stages,
    /// 詰めた並び。使う枠（短い順、1 つ以上）
    Packed(Vec<Frame>),
}

/// 関数 1 つの形
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Stage(Stage),
    Frame(Frame),
}

impl Shape {
    /// 関数の名前
    pub fn name(&self) -> &'static str {
        match self {
            Self::Stage(s) => s.name,
            Self::Frame(f) => f.name,
        }
    }
}

impl Layout {
    /// 並びが持つ関数の形（読む順）。`stages` は入力の仕様の段
    pub fn shapes(&self, stages: &[Stage]) -> Vec<Shape> {
        match self {
            Self::Stages => stages.iter().copied().map(Shape::Stage).collect(),
            Self::Packed(frames) => frames.iter().copied().map(Shape::Frame).collect(),
        }
    }
}

/// 入力の仕様の識別子の前置き（末尾が版の数。`ikari_resource::RerankerProfile::inputs_version` と照らす）
pub const INPUTS_SPEC_PREFIX: &str = "ikari-reranker-inputs/";

/// 既知の入力の仕様と、その段の組（短い順）
pub const KNOWN: &[(&str, &[Stage])] = &[("ikari-reranker-inputs/2", &[M, L, XL])];

/// 入出力の記述（`compiled/` を指す JSON）のファイル名と形式
pub const MANIFEST_FILE: &str = "ikari-reranker-coreml.json";
pub const MANIFEST_FORMAT: &str = "ikari-reranker-coreml/1";
/// モデルの記述のファイル名と形式
pub const MODEL_FILE: &str = "ikari-reranker-model.json";
pub const MODEL_FORMAT: &str = "ikari-reranker-model/1";
/// 読む compiled（int8 だけ。ADR 0089 §0 の 7）。モデルのディレクトリからの相対
pub const COMPILED_DIR: &str = "compiled/ikari-reranker-int8.mlmodelc";
/// 入出力の記述の `packages` の鍵（int8）
pub const PACKAGE_KEY: &str = "int8";

/// Core AI の組の中の関数の名前（段ごとに `.aimodelc` が別で、関数は 1 つ）
pub const CORE_AI_FUNCTION: &str = "main";
/// Core AI の組の中の、読み込みの確かめに使う小さな golden
pub const CORE_AI_GOLDEN_FILE: &str = "golden.json";

/// Core AI の組の中の、段の `.aimodelc`（組の置き場からの相対）
pub fn core_ai_bundle(stage: &Stage) -> String {
    format!("compiled/{}.aimodelc", stage.name)
}

/// Core AI の詰めた並びの組の、全部の枠の関数（名前は [`Frame::name`]）が入った `.aimodelc`（組の置き場からの相対）
pub const CORE_AI_PACKED_BUNDLE: &str = "compiled/packed.aimodelc";
/// Core AI の詰めた並びの組の記述のファイル名と形式
pub const CORE_AI_RECORD_FILE: &str = "ikari-reranker-coreai.json";
pub const CORE_AI_RECORD_FORMAT: &str = "ikari-reranker-coreai/1";

/// `inputs_spec` の段の組。知らない版なら `None`
pub fn known_stages(inputs_spec: &str) -> Option<&'static [Stage]> {
    KNOWN
        .iter()
        .find(|(spec, _)| *spec == inputs_spec)
        .map(|&(_, stages)| stages)
}

/// `inputs_spec` の版の数（`ikari-reranker-inputs/<N>`）。形が違えば `None`
pub fn inputs_version(inputs_spec: &str) -> Option<u32> {
    inputs_spec.strip_prefix(INPUTS_SPEC_PREFIX)?.parse().ok()
}

pub const TOKENIZER_FILE: &str = "tokenizer.model";
pub const TOKENIZER_SHA256: &str =
    "008293028e1a9d9a1038d9b63d989a2319797dfeaa03f171093a57b33a3a8277";
pub const VOCAB_SIZE: usize = 102_400;

pub const UNK: u32 = 0;
pub const BOS: u32 = 1;
pub const EOS: u32 = 2;
pub const PAD: u32 = 3;
pub const SEP: u32 = 4;

/// 点の出力の名前（Core ML と Core AI で同じ）
pub const OUTPUT: &str = "scores";
/// 1 回に採点する候補の数
pub const K: usize = 32;
/// 局所の注意の窓（トークンの論理位置の差の絶対値がこれ以下なら見える。左文脈の長さではない）
pub const WINDOW: usize = 64;
/// 点の向き
pub const SCORE_ORDER: &str = "lower_is_better";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_known_spec_has_three_stages_and_version_two() {
        let (name, stages) = KNOWN[0];
        assert_eq!(known_stages(name), Some(stages));
        assert_eq!(stages, &[M, L, XL]);
        assert_eq!(inputs_version(name), Some(2));
        assert_eq!(inputs_version("other-inputs/2"), None);
        assert_eq!(inputs_version("ikari-reranker-inputs/x"), None);
        assert_eq!(known_stages("ikari-reranker-inputs/1"), None);
    }
}
