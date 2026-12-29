//! 詰めた並び（`layout` が `packed` のモデル）の入力と、トークンごとの点から候補の点への平均。
//!
//! 列は `[共有部分 p | 候補 0 | 候補 1 | … | 余り]`（長さは枠の T）。約束:
//! - 位置: 共有部分は 0..p-1、どの候補も p から数え直す。余りは p。
//! - マスク: 共有部分の k は全員が見る。候補の k は自分の候補だけが見る。余りの k はどこからも見えない。
//!   局所の層は、さらに位置の差が [`spec::WINDOW`] 以下のときだけ見える。
//! - 出力はトークンごとの点 `[T]`。候補の点は、その候補のトークンの平均（[`Packed::means`]）。
//!
//! `p` は詰め物を含まない共有部分の長さ（[`Built::p`]）。トークン化と切り方は従来の並びと同じ [`crate::build()`]。
//! 入力の名前、型、マスクの並び（`[1, k, 1, q]`）は [`crate::feeds`] の 1 本の列の形（M）に合わせてあり、`pool` だけが無い。
//! 学習側の正式な表と同じ。実物のモデルと見本での確かめは `tests/packed_golden.rs`。

use std::ops::Range;

use crate::build::Built;
use crate::feeds::{DType, Dst, FeedError, InputDesc, ModelDims, NEG, Tables, f16_bits};
use crate::spec::{self, Frame};

/// 1 回の呼び出しに載せる候補の範囲と、使う枠
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub frame: Frame,
    /// `Built::cands` の中の範囲
    pub cands: Range<usize>,
}

/// 候補を順に詰め、いちばん大きい枠に入らない分は次の呼び出しに分ける（共有部分は毎回付ける）。
/// 呼び出しごとに、入るいちばん小さい枠を使う。`frames` は短い順。
/// 1 つだけでもどの枠にも入らない候補があれば `None`。
pub fn split(b: &Built, frames: &[Frame]) -> Option<Vec<Group>> {
    let cap = frames.last()?.t;
    let p = b.p();
    let group = |cands: Range<usize>, used: usize| {
        let frame = *frames.iter().find(|f| used <= f.t)?;
        Some(Group { frame, cands })
    };
    let mut out = Vec::new();
    let (mut start, mut used) = (0, p);
    for (j, cand) in b.cands.iter().enumerate() {
        if j > start && used + cand.len() > cap {
            out.push(group(start..j, used)?);
            (start, used) = (j, p);
        }
        used += cand.len();
    }
    if start < b.cands.len() {
        out.push(group(start..b.cands.len(), used)?);
    }
    Some(out)
}

/// 枠の入力の一覧
pub fn input_descs(frame: &Frame, dims: &ModelDims) -> Vec<InputDesc> {
    let (t, hd) = (frame.t, dims.head_dim());
    let desc = |name, shape: &[usize], dtype| InputDesc {
        name,
        shape: shape.to_vec(),
        dtype,
    };
    vec![
        desc("ids", &[1, t], DType::I32),
        desc("cos_g", &[1, hd, 1, t], DType::F16),
        desc("sin_g", &[1, hd, 1, t], DType::F16),
        desc("cos_l", &[1, hd, 1, t], DType::F16),
        desc("sin_l", &[1, hd, 1, t], DType::F16),
        desc("bias_g", &[1, t, 1, t], DType::F16),
        desc("bias_l", &[1, t, 1, t], DType::F16),
    ]
}

/// 列の 1 トークンの持ち主
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    Shared,
    Cand(usize),
    Pad,
}

impl Slot {
    /// `q` から `self`（k）が見えるか（窓は別に見る）
    fn visible_from(self, q: Slot) -> bool {
        match self {
            Slot::Shared => true,
            Slot::Cand(_) => self == q,
            Slot::Pad => false,
        }
    }
}

/// 1 回の呼び出しの列
#[derive(Debug, Clone)]
pub struct Packed {
    frame: Frame,
    ids: Vec<i32>,
    positions: Vec<usize>,
    slots: Vec<Slot>,
    /// 候補ごとの、列の中のトークンの範囲（`Group::cands` の順）
    spans: Vec<Range<usize>>,
}

impl Packed {
    pub fn new(b: &Built, group: &Group) -> Result<Self, FeedError> {
        let (frame, p) = (group.frame, b.p());
        let cands = b
            .cands
            .get(group.cands.clone())
            .filter(|c| !c.is_empty() && c.iter().all(|x| !x.is_empty()))
            .ok_or_else(|| FeedError("候補が無いか空".into()))?;
        if p == 0 || p + cands.iter().map(Vec::len).sum::<usize>() > frame.t {
            return Err(FeedError(format!("枠 {} に入らない", frame.name)));
        }
        let mut me = Packed {
            frame,
            ids: b.shared.iter().map(|&x| x as i32).collect(),
            positions: (0..p).collect(),
            slots: vec![Slot::Shared; p],
            spans: Vec::with_capacity(cands.len()),
        };
        for (j, cand) in cands.iter().enumerate() {
            let start = me.ids.len();
            me.ids.extend(cand.iter().map(|&x| x as i32));
            me.positions.extend(p..p + cand.len());
            me.slots.resize(me.ids.len(), Slot::Cand(j));
            me.spans.push(start..me.ids.len());
        }
        me.ids.resize(frame.t, spec::PAD as i32);
        me.positions.resize(frame.t, p);
        me.slots.resize(frame.t, Slot::Pad);
        Ok(me)
    }

    /// 余りを除いた列の長さ（出力のうち読む数）
    pub fn used(&self) -> usize {
        self.spans.last().map_or(0, |s| s.end)
    }

    /// `input` を `dst` に書く（`dst` は形の要素数と同じ長さ。全部を書く）
    pub fn write(&self, tables: &Tables, input: &InputDesc, dst: Dst<'_>) -> Result<(), FeedError> {
        if !input_descs(&self.frame, tables.dims()).contains(input) {
            return Err(FeedError(format!(
                "枠 {} の入力 {} の名前、形、型のどれかが違う",
                self.frame.name, input.name
            )));
        }
        match dst {
            Dst::I32(out) if input.dtype == DType::I32 && out.len() == input.len() => {
                out.copy_from_slice(&self.ids);
                Ok(())
            }
            Dst::F16(out) if input.dtype == DType::F16 && out.len() == input.len() => {
                self.write_f16(tables, input.name, out)
            }
            _ => Err(FeedError(format!(
                "入力 {} の書き込み先の型か長さが違う",
                input.name
            ))),
        }
    }

    fn write_f16(&self, tables: &Tables, name: &str, out: &mut [u16]) -> Result<(), FeedError> {
        let t = self.frame.t;
        let global = name.ends_with("_g");
        if name.starts_with("bias") {
            let neg = f16_bits(NEG);
            // 並びは [k, q]
            for (k, row) in out.chunks_exact_mut(t).enumerate() {
                let (kslot, kpos) = (self.slots[k], self.positions[k]);
                for (q, o) in row.iter_mut().enumerate() {
                    let near = global || self.positions[q].abs_diff(kpos) <= spec::WINDOW;
                    let allow = near && kslot.visible_from(self.slots[q]);
                    *o = if allow { 0 } else { neg };
                }
            }
            return Ok(());
        }
        let n = tables.positions();
        if self.positions.iter().any(|&pos| pos >= n) {
            return Err(FeedError(format!("枠 {} は表より長い", self.frame.name)));
        }
        let (cos, sin) = tables.rope_table(global);
        let table = if name.starts_with("cos") { cos } else { sin };
        for (row, src) in out.chunks_exact_mut(t).zip(table.chunks_exact(n)) {
            for (o, &pos) in row.iter_mut().zip(&self.positions) {
                *o = src[pos];
            }
        }
        Ok(())
    }

    /// トークンごとの点（列の先頭から [`Self::used`] 個以上）を、候補ごとに平均する
    pub fn means(&self, tokens: &[f32]) -> Result<Vec<f32>, FeedError> {
        self.spans
            .iter()
            .map(|s| {
                let v = tokens
                    .get(s.clone())
                    .ok_or_else(|| FeedError("トークンごとの点が足りない".into()))?;
                let sum: f64 = v.iter().map(|&x| f64::from(x)).sum();
                Ok((sum / v.len() as f64) as f32)
            })
            .collect()
    }
}
