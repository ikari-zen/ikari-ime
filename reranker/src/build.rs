//! 1 回の採点の入力を組む（学習側の入力の組み立てと同じ規則）。
//!
//! 共有部分 = `<s> 左文脈 <sep> 読み <sep> </s>`、候補 = `表記 </s>`。各部分を別々に符号化し、特殊記号はここで足す。
//! 切り方:
//! - 候補が長い段の C（`</s>` を含む）を超えたら、先頭の C-1 トークンを残して切り、`</s>` を付ける。
//! - 共有部分が長い段の P を超えたら、左文脈のトークンを先頭（古い方）から削る。
//! - 左文脈を全部削っても入らなければ fallback。
//! - 段は、共有部分と全部の候補が入る、いちばん短い段。
//!
//! C++ が無くても固定の id で試験できるように、`Encoder` の上に作る。

use std::fmt;

use crate::api::FallbackReason;
use crate::spec::{BOS, EOS, K, SEP, Stage};

/// 文字列を id の列にする（特殊記号を付けない）。
pub trait Encoder {
    fn encode(&self, text: &str) -> Result<Vec<u32>, EncodeError>;
}

/// encode の誤り。本文（入力の文字列）は入れない。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodeError(pub String);

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for EncodeError {}

/// `build` の誤り。学習側の組み立てが止まる所（読みが空、候補の数、表記が空）は `Input`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuildError {
    Encode(EncodeError),
    Input(String),
}

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Encode(e) => write!(f, "encode: {e}"),
            Self::Input(m) => write!(f, "入力: {m}"),
        }
    }
}

impl std::error::Error for BuildError {}

impl From<EncodeError> for BuildError {
    fn from(e: EncodeError) -> Self {
        Self::Encode(e)
    }
}

/// 組み立てた入力（学習側の組み立ての結果と同じ中身）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Built {
    /// fallback のときは空
    pub shared: Vec<u32>,
    /// 候補ごと（表記 + `</s>`）。fallback のときは空
    pub cands: Vec<Vec<u32>>,
    /// fallback のときは `None`
    pub stage: Option<Stage>,
    /// 左文脈の、削る前のトークンの数
    pub left_tokens: usize,
    /// 削った左文脈のトークンの数
    pub left_dropped: usize,
    /// 候補ごとに、切ったか
    pub truncated: Vec<bool>,
    /// 候補ごとの、切る前のトークンの数（表記だけ。`</s>` を含まない）。`CallReport` のため
    pub cand_tokens: Vec<usize>,
    pub fallback: Option<FallbackReason>,
}

impl Built {
    /// 共有部分の長さ。候補の論理位置はここから始まる。
    pub fn p(&self) -> usize {
        self.shared.len()
    }
}

/// `left` と `reading` は整えたあとの値。`stages` は短い順（manifest か見本の順）。
pub fn build<E: Encoder + ?Sized>(
    left: &str,
    reading: &str,
    surfaces: &[&str],
    enc: &E,
    stages: &[Stage],
) -> Result<Built, BuildError> {
    if reading.is_empty() {
        return Err(BuildError::Input("読みが空".to_owned()));
    }
    if !(1..=K).contains(&surfaces.len()) {
        return Err(BuildError::Input(format!(
            "候補の数が 1..{K} の外: {}",
            surfaces.len()
        )));
    }
    let Some(&long) = stages.last() else {
        return Err(BuildError::Input("段が空".to_owned()));
    };

    let mut cands = Vec::with_capacity(surfaces.len());
    let mut truncated = Vec::with_capacity(surfaces.len());
    let mut cand_tokens = Vec::with_capacity(surfaces.len());
    for surface in surfaces {
        let mut ids = enc.encode(surface)?;
        if ids.is_empty() {
            return Err(BuildError::Input("候補の表記が空".to_owned()));
        }
        cand_tokens.push(ids.len());
        let cut = ids.len() + 1 > long.c;
        if cut {
            ids.truncate(long.c.saturating_sub(1));
        }
        ids.push(EOS);
        cands.push(ids);
        truncated.push(cut);
    }

    let left_ids = if left.is_empty() {
        Vec::new()
    } else {
        enc.encode(left)?
    };
    let read_ids = enc.encode(reading)?;
    let left_tokens = left_ids.len();
    let fixed = 4 + read_ids.len(); // <s> <sep> 読み <sep> </s>
    if fixed > long.p {
        return Ok(Built {
            shared: Vec::new(),
            cands: Vec::new(),
            stage: None,
            left_tokens,
            left_dropped: left_tokens,
            truncated,
            cand_tokens,
            fallback: Some(FallbackReason::ReadingTooLong),
        });
    }
    let left_dropped = left_tokens.saturating_sub(long.p - fixed);
    let mut shared = Vec::with_capacity(fixed + left_tokens - left_dropped);
    shared.push(BOS);
    shared.extend_from_slice(&left_ids[left_dropped..]);
    shared.push(SEP);
    shared.extend_from_slice(&read_ids);
    shared.extend_from_slice(&[SEP, EOS]);

    let longest = cands.iter().map(Vec::len).max().unwrap_or(0);
    let Some(&stage) = stages
        .iter()
        .find(|st| shared.len() <= st.p && longest <= st.c)
    else {
        // 段が短い順に並んでいれば起きない
        return Err(BuildError::Input("入る段が無い".to_owned()));
    };
    Ok(Built {
        shared,
        cands,
        stage: Some(stage),
        left_tokens,
        left_dropped,
        truncated,
        cand_tokens,
        fallback: None,
    })
}
