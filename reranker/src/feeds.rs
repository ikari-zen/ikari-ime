//! `Built` から Core ML の入力を作る（学習側の入力の作り方 `make_feeds` と同じ規則。マスク、pool、RoPE まで含む）。
//!
//! - 長さだけで決まる配列（RoPE の cos・sin。位置は 0..P+C の最大）は読み込みのときに `Tables` に作る。
//! - `Tables::write` は `MLMultiArray` の領域に直接書くための口。並びは C の順で詰めたもの（strides が
//!   詰まっていない配列に書くときの写しは `coreml` の側）。
//! - `make_feeds` は毎回すべてを作る基準。学習側と同じく、見える範囲の表（`allow`）を作ってから写す素直な書き方。
//!   `Tables::write` の結果と同じであることを試験で見る。
//!
//! 数値の作り方は学習側（PyTorch と NumPy）に合わせる:
//! - RoPE は torch の FP32 と同じ手順（`reference.rope`）で f32 で計算し、FP16 に丸める。
//!   `inv = 1 / base^(2i/hd)`、角度 = 位置 * inv、cos と sin。sin は前半の符号を反転（`model.signed`）。
//! - 小数から FP16 への丸めは、numpy の `astype(float16)` と同じ「最も近い値、同点は偶数」。
//!   pool の `1/len` は f64 から直接 FP16 にする（numpy は float64 の配列から直接丸める）。

use std::fmt;

use crate::build::Built;
use crate::spec::{self, Stage};

/// 見えない k の足し算のマスク（`model.NEG`）
pub const NEG: f64 = -1e4;

/// モデルの記述の JSON の config のうち、入力の形と RoPE に要るもの。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModelDims {
    pub hidden_size: usize,
    pub num_attention_heads: usize,
    pub global_rope_theta: f64,
    pub local_rope_theta: f64,
}

impl ModelDims {
    /// ヘッド 1 つの次元
    pub fn head_dim(&self) -> usize {
        self.hidden_size / self.num_attention_heads
    }
}

/// 関数の入力の形（入出力の記述の `io.<段>.form`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    /// 1 本の列（M）
    B,
    /// 共有部分と候補を分ける（L、XL）
    C,
}

/// 段の名前から形を決める。M は b、それ以外（L、XL）は c。段は `spec::KNOWN` のものだけを使う。
pub fn form_of(stage: &Stage) -> Form {
    if stage.name == spec::M.name {
        Form::B
    } else {
        Form::C
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DType {
    I32,
    /// FP16（ビットを u16 で持つ）
    F16,
}

/// 1 つの入力の名前、形、型。入出力の記述の `io` と照らす。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputDesc {
    pub name: &'static str,
    pub shape: Vec<usize>,
    pub dtype: DType,
}

impl InputDesc {
    /// 要素の数
    pub fn len(&self) -> usize {
        self.shape.iter().product()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn desc(name: &'static str, shape: &[usize], dtype: DType) -> InputDesc {
    InputDesc {
        name,
        shape: shape.to_vec(),
        dtype,
    }
}

/// 段の入力の一覧（`feeds.INPUT_NAMES` の順）。形は式から出す。
pub fn input_descs(stage: &Stage, dims: &ModelDims) -> Vec<InputDesc> {
    use DType::{F16, I32};
    let (p, c, k, hd) = (stage.p, stage.c, spec::K, dims.head_dim());
    match form_of(stage) {
        Form::B => {
            let t = p + k * c;
            vec![
                desc("ids", &[1, t], I32),
                desc("cos_g", &[1, hd, 1, t], F16),
                desc("sin_g", &[1, hd, 1, t], F16),
                desc("cos_l", &[1, hd, 1, t], F16),
                desc("sin_l", &[1, hd, 1, t], F16),
                desc("bias_g", &[1, t, 1, t], F16),
                desc("bias_l", &[1, t, 1, t], F16),
                desc("pool", &[k, c], F16),
            ]
        }
        Form::C => vec![
            desc("pids", &[1, p], I32),
            desc("cids", &[k, c], I32),
            desc("cos_g", &[1, hd, 1, c], F16),
            desc("sin_g", &[1, hd, 1, c], F16),
            desc("cos_l", &[1, hd, 1, c], F16),
            desc("sin_l", &[1, hd, 1, c], F16),
            desc("pbias_g", &[1, p, 1, p], F16),
            desc("pbias_l", &[1, p, 1, p], F16),
            desc("cbias_g", &[k, p + c, 1, c], F16),
            desc("cbias_l", &[k, p + c, 1, c], F16),
            desc("pool", &[k, c], F16),
        ],
    }
}

/// 書き込み先。C の順で詰めた、形の要素数と同じ長さ。
pub enum Dst<'a> {
    I32(&'a mut [i32]),
    F16(&'a mut [u16]),
}

/// 持ち物の入力（`make_feeds` の結果）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeedData {
    I32(Vec<i32>),
    F16(Vec<u16>),
}

impl FeedData {
    /// 要素を C の順に並べたリトルエンディアンのバイト列（NumPy の `ndarray.tobytes()` と同じ）。
    pub fn to_le_bytes(&self) -> Vec<u8> {
        match self {
            Self::I32(v) => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
            Self::F16(v) => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        }
    }
}

/// 段に入らない、形や型が合わないなど。本文は入れない。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedError(pub String);

impl fmt::Display for FeedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for FeedError {}

/// f64 を FP16 のビットにする。最も近い値、同点は偶数（numpy の `astype(float16)` と同じ）。
pub fn f16_bits(x: f64) -> u16 {
    let sign: u16 = if x.is_sign_negative() { 0x8000 } else { 0 };
    let a = x.abs();
    if a.is_nan() {
        return 0x7e00;
    }
    // 2^-14 より小さいものは非正規化数（間隔 2^-24）。q == 1024 なら最小の正規化数のビットにそのままなる。
    if a < f64::from_bits((1023 - 14) << 52) {
        let q = (a * f64::from_bits((1023 + 24) << 52)).round_ties_even();
        return sign | q as u16;
    }
    if a.is_infinite() {
        return sign | 0x7c00;
    }
    let mut e = ((a.to_bits() >> 52) & 0x7ff) as i32 - 1023;
    if e > 15 {
        return sign | 0x7c00;
    }
    // 間隔 2^(e-10) で割る（2 のべきなので誤差なし）
    let mut q = (a * f64::from_bits(((1023 + 10 - e) as u64) << 52)).round_ties_even() as u32;
    if q == 2048 {
        e += 1;
        q = 1024;
    }
    if e > 15 {
        return sign | 0x7c00;
    }
    sign | (((e + 15) as u16) << 10) | (q - 1024) as u16
}

/// FP16 のビットを f64 にする（試験と照合のため）。
pub fn f16_to_f64(h: u16) -> f64 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let e = ((h >> 10) & 0x1f) as i32;
    let m = (h & 0x3ff) as f64;
    let v = match e {
        0 => m * 2f64.powi(-24),
        31 if m == 0.0 => f64::INFINITY,
        31 => f64::NAN,
        _ => (1.0 + m / 1024.0) * 2f64.powi(e - 15),
    };
    sign * v
}

/// RoPE の行（cos と、符号を入れた sin）を FP16 のビットで。学習側の RoPE の行と照らす（試験の `ROPE_SHA256`）。
/// 並びは `[1, hd, 1, positions.len()]`。
pub fn rope_rows(positions: &[usize], head_dim: usize, base: f64) -> (Vec<u16>, Vec<u16>) {
    let s = positions.len();
    let half = head_dim / 2;
    let base = base as f32;
    // reference.rope: 1.0 / (base ** (arange(0, hd, 2).float() / hd))。どれも f32。
    let inv: Vec<f32> = (0..half)
        .map(|i| 1.0f32 / base.powf((2 * i) as f32 / head_dim as f32))
        .collect();
    let mut cos = vec![0u16; head_dim * s];
    let mut sin = vec![0u16; head_dim * s];
    for d in 0..head_dim {
        let f = inv[d % half];
        for (t, &pos) in positions.iter().enumerate() {
            let a = pos as f32 * f;
            let sv = a.sin();
            // model.signed: 前半の符号を反転
            let sv = if d < half { -sv } else { sv };
            cos[d * s + t] = f16_bits(a.cos() as f64);
            sin[d * s + t] = f16_bits(sv as f64);
        }
    }
    (cos, sin)
}

fn check_fits(b: &Built, stage: &Stage) -> Result<(), FeedError> {
    if b.fallback.is_some() {
        return Err(FeedError("fallback の入力は Core ML に渡さない".into()));
    }
    let n = b.cands.len();
    if !(1..=spec::K).contains(&n) {
        return Err(FeedError(format!("候補の数が 1..{} の外: {n}", spec::K)));
    }
    let longest = b.cands.iter().map(Vec::len).max().unwrap_or(0);
    if b.p() > stage.p || longest > stage.c || b.cands.iter().any(Vec::is_empty) {
        return Err(FeedError(format!("段 {} に入らない", stage.name)));
    }
    Ok(())
}

fn pool_f16(b: &Built, c: usize) -> Vec<u16> {
    let mut pool = vec![0u16; spec::K * c];
    for (j, cand) in b.cands.iter().enumerate() {
        let v = f16_bits(1.0 / cand.len() as f64);
        pool[j * c..j * c + cand.len()].fill(v);
    }
    pool
}

fn ids_i32(ids: &[u32]) -> impl Iterator<Item = i32> + '_ {
    ids.iter().map(|&x| x as i32)
}

/// 読み込みのときに作る、長さだけで決まる表。
pub struct Tables {
    dims: ModelDims,
    /// 表の位置の数（0..positions）
    positions: usize,
    /// [全体, 局所] の (cos, 符号を入れた sin)。並びは [hd][位置]
    rope: [(Vec<u16>, Vec<u16>); 2],
    neg: u16,
}

impl Tables {
    /// `stages` の全部に足りる長さで作る。
    pub fn new(dims: &ModelDims, stages: &[Stage]) -> Self {
        let positions = stages.iter().map(|s| s.p + s.c).max().unwrap_or(0);
        let pos: Vec<usize> = (0..positions).collect();
        let hd = dims.head_dim();
        Self {
            dims: *dims,
            positions,
            rope: [
                rope_rows(&pos, hd, dims.global_rope_theta),
                rope_rows(&pos, hd, dims.local_rope_theta),
            ],
            neg: f16_bits(NEG),
        }
    }

    pub(crate) fn dims(&self) -> &ModelDims {
        &self.dims
    }

    /// 表の位置の数
    pub fn positions(&self) -> usize {
        self.positions
    }

    /// 位置 0..positions の RoPE の表（cos と符号を入れた sin。並びは `[1, hd, 1, positions]`）。試験のため。
    pub fn rope_table(&self, global: bool) -> (&[u16], &[u16]) {
        let (c, s) = &self.rope[if global { 0 } else { 1 }];
        (c, s)
    }

    /// `input` を `dst` に書く。`b` は `stage` に入っていなければならない（小さい段の入力を大きい段に流すのはよい）。
    pub fn write(
        &self,
        b: &Built,
        stage: &Stage,
        input: &InputDesc,
        dst: Dst<'_>,
    ) -> Result<(), FeedError> {
        check_fits(b, stage)?;
        if stage.p + stage.c > self.positions {
            return Err(FeedError(format!("段 {} は表より長い", stage.name)));
        }
        let want = input_descs(stage, &self.dims)
            .into_iter()
            .find(|d| d.name == input.name)
            .ok_or_else(|| FeedError(format!("段 {} に入力 {} は無い", stage.name, input.name)))?;
        if &want != input {
            return Err(FeedError(format!("入力 {} の形か型が違う", input.name)));
        }
        let len = want.len();
        match (want.dtype, dst) {
            (DType::I32, Dst::I32(out)) if out.len() == len => {
                self.write_ids(b, stage, want.name, out);
                Ok(())
            }
            (DType::F16, Dst::F16(out)) if out.len() == len => {
                self.write_f16(b, stage, want.name, out);
                Ok(())
            }
            _ => Err(FeedError(format!(
                "入力 {} の書き込み先の型か長さが違う",
                want.name
            ))),
        }
    }

    fn write_ids(&self, b: &Built, st: &Stage, name: &str, out: &mut [i32]) {
        let (p, c) = (st.p, st.c);
        out.fill(spec::PAD as i32);
        match name {
            "ids" => {
                for (o, v) in out.iter_mut().zip(ids_i32(&b.shared)) {
                    *o = v;
                }
                for (j, cand) in b.cands.iter().enumerate() {
                    for (o, v) in out[p + j * c..].iter_mut().zip(ids_i32(cand)) {
                        *o = v;
                    }
                }
            }
            "pids" => {
                for (o, v) in out.iter_mut().zip(ids_i32(&b.shared)) {
                    *o = v;
                }
            }
            "cids" => {
                for (j, cand) in b.cands.iter().enumerate() {
                    for (o, v) in out[j * c..].iter_mut().zip(ids_i32(cand)) {
                        *o = v;
                    }
                }
            }
            _ => unreachable!("input_descs にある I32 の名前だけ"),
        }
    }

    fn write_f16(&self, b: &Built, st: &Stage, name: &str, out: &mut [u16]) {
        let (bp, bc, k) = (st.p, st.c, spec::K);
        let p = b.p();
        let win = spec::WINDOW;
        let neg = self.neg;
        if let Some(kind) = name
            .strip_prefix("cos_")
            .or_else(|| name.strip_prefix("sin_"))
        {
            let (cos, sin) = &self.rope[if kind == "g" { 0 } else { 1 }];
            let table = if name.starts_with("cos") { cos } else { sin };
            let n = self.positions;
            match form_of(st) {
                Form::B => {
                    // 位置: 共有部分 0..P-1、どの候補も p..p+C-1
                    let t = bp + k * bc;
                    for (d, row) in out.chunks_exact_mut(t).enumerate() {
                        let src = &table[d * n..(d + 1) * n];
                        row[..bp].copy_from_slice(&src[..bp]);
                        for blk in row[bp..].chunks_exact_mut(bc) {
                            blk.copy_from_slice(&src[p..p + bc]);
                        }
                    }
                }
                Form::C => {
                    for (d, row) in out.chunks_exact_mut(bc).enumerate() {
                        row.copy_from_slice(&table[d * n + p..d * n + p + bc]);
                    }
                }
            }
            return;
        }
        match name {
            "pool" => out.copy_from_slice(&pool_f16(b, bc)),
            "bias_g" | "bias_l" => {
                let local = name == "bias_l";
                let t = bp + k * bc;
                // 位置、候補の枠（共有部分は None）、実トークンか
                let slot = |i: usize| -> (usize, Option<usize>, bool) {
                    if i < bp {
                        (i, None, i < p)
                    } else {
                        let (j, r) = ((i - bp) / bc, (i - bp) % bc);
                        (p + r, Some(j), b.cands.get(j).is_some_and(|c| r < c.len()))
                    }
                };
                // 割り算を含む `slot` は、行ごとに引き直さず 1 度だけ全位置分を作る（出力は同じ）
                let slots: Vec<_> = (0..t).map(slot).collect();
                // 並びは [k, q]
                for (kk, row) in out.chunks_exact_mut(t).enumerate() {
                    if kk < p && !local {
                        row.fill(0);
                        continue;
                    }
                    let (kpos, kblk, kreal) = slots[kk];
                    for (o, &(qpos, qblk, _)) in row.iter_mut().zip(&slots) {
                        let allow = kk < p || (kreal && qblk.is_some() && qblk == kblk);
                        let allow = allow && (!local || qpos.abs_diff(kpos) <= win);
                        *o = if allow { 0 } else { neg };
                    }
                }
            }
            "pbias_g" | "pbias_l" => {
                let local = name == "pbias_l";
                // [k, q]。k が共有部分の実トークンなら見える
                for (kk, row) in out.chunks_exact_mut(bp).enumerate() {
                    for (q, o) in row.iter_mut().enumerate() {
                        let allow = kk < p && (!local || q.abs_diff(kk) <= win);
                        *o = if allow { 0 } else { neg };
                    }
                }
            }
            "cbias_g" | "cbias_l" => {
                let local = name == "cbias_l";
                // [候補, k, q]。k は [共有 P | 自分の C]
                for (j, blk) in out.chunks_exact_mut((bp + bc) * bc).enumerate() {
                    let len = b.cands.get(j).map_or(0, Vec::len);
                    for (kk, row) in blk.chunks_exact_mut(bc).enumerate() {
                        let (kpos, seen) = if kk < bp {
                            (kk, kk < p)
                        } else {
                            (p + kk - bp, kk - bp < len)
                        };
                        for (q, o) in row.iter_mut().enumerate() {
                            let allow = seen && (!local || (p + q).abs_diff(kpos) <= win);
                            *o = if allow { 0 } else { neg };
                        }
                    }
                }
            }
            _ => unreachable!("input_descs にある F16 の名前だけ"),
        }
    }
}

/// 見える範囲 [q, k] の表を [k, q] に並べ替えて、FP16 の足し算のマスクにする（`_bias(allow.T)`）。
fn bias_t(allow: &[Vec<bool>], nk: usize) -> Vec<u16> {
    let mut out = Vec::with_capacity(allow.len() * nk);
    for kk in 0..nk {
        for row in allow {
            out.push(f16_bits(if row[kk] { 0.0 } else { NEG }));
        }
    }
    out
}

/// 毎回すべてを作る基準（試験と照合のため）。学習側の `make_feeds` の書き方をそのまま移す。
pub fn make_feeds(
    b: &Built,
    stage: &Stage,
    dims: &ModelDims,
) -> Result<Vec<(InputDesc, FeedData)>, FeedError> {
    check_fits(b, stage)?;
    let (bp, bc, k) = (stage.p, stage.c, spec::K);
    let hd = dims.head_dim();
    let win = spec::WINDOW;
    let p = b.p();
    let lens: Vec<usize> = (0..k).map(|j| b.cands.get(j).map_or(0, Vec::len)).collect();
    let thetas = [dims.global_rope_theta, dims.local_rope_theta];
    let mut out: Vec<FeedData> = Vec::new();

    match form_of(stage) {
        Form::B => {
            let t = bp + k * bc;
            let mut ids = vec![spec::PAD as i32; t];
            let mut pos: Vec<usize> = (0..t).map(|i| i.min(bp)).collect();
            let mut real = vec![false; t];
            let mut block = vec![-1i64; t];
            for (i, &v) in b.shared.iter().enumerate() {
                ids[i] = v as i32;
                real[i] = true;
            }
            for j in 0..k {
                let s = bp + j * bc;
                for r in 0..bc {
                    pos[s + r] = p + r;
                    block[s + r] = j as i64;
                }
                if let Some(cand) = b.cands.get(j) {
                    for (r, &v) in cand.iter().enumerate() {
                        ids[s + r] = v as i32;
                        real[s + r] = true;
                    }
                }
            }
            let allow: Vec<Vec<bool>> = (0..t)
                .map(|q| {
                    (0..t)
                        .map(|kk| kk < p || (block[q] == block[kk] && block[q] >= 0 && real[kk]))
                        .collect()
                })
                .collect();
            let allow_l: Vec<Vec<bool>> = (0..t)
                .map(|q| {
                    (0..t)
                        .map(|kk| allow[q][kk] && pos[q].abs_diff(pos[kk]) <= win)
                        .collect()
                })
                .collect();
            out.push(FeedData::I32(ids));
            for base in thetas {
                let (c, s) = rope_rows(&pos, hd, base);
                out.push(FeedData::F16(c));
                out.push(FeedData::F16(s));
            }
            out.push(FeedData::F16(bias_t(&allow, t)));
            out.push(FeedData::F16(bias_t(&allow_l, t)));
        }
        Form::C => {
            let mut pids = vec![spec::PAD as i32; bp];
            for (i, &v) in b.shared.iter().enumerate() {
                pids[i] = v as i32;
            }
            let mut cids = vec![spec::PAD as i32; k * bc];
            for (j, cand) in b.cands.iter().enumerate() {
                for (r, &v) in cand.iter().enumerate() {
                    cids[j * bc + r] = v as i32;
                }
            }
            let ppos: Vec<usize> = (0..bp).collect();
            let cpos: Vec<usize> = (0..bc).map(|r| p + r).collect();
            out.push(FeedData::I32(pids));
            out.push(FeedData::I32(cids));
            for base in thetas {
                let (c, s) = rope_rows(&cpos, hd, base);
                out.push(FeedData::F16(c));
                out.push(FeedData::F16(s));
            }
            // pallow [q, k]: 共有部分の詰め物の k は見せない
            let pallow: Vec<Vec<bool>> = (0..bp)
                .map(|_| (0..bp).map(|kk| kk < p).collect())
                .collect();
            let pallow_l: Vec<Vec<bool>> = (0..bp)
                .map(|q| {
                    (0..bp)
                        .map(|kk| pallow[q][kk] && ppos[q].abs_diff(ppos[kk]) <= win)
                        .collect()
                })
                .collect();
            out.push(FeedData::F16(bias_t(&pallow, bp)));
            out.push(FeedData::F16(bias_t(&pallow_l, bp)));
            // callow [候補, q, k]。k は [共有 P | 自分の C]
            let kpos: Vec<usize> = ppos.iter().chain(cpos.iter()).copied().collect();
            for local in [false, true] {
                let mut v = Vec::with_capacity(k * (bp + bc) * bc);
                for &len in &lens {
                    let a: Vec<Vec<bool>> = (0..bc)
                        .map(|q| {
                            (0..bp + bc)
                                .map(|kk| {
                                    let seen = kk < p || (kk >= bp && kk < bp + len);
                                    seen && (!local || cpos[q].abs_diff(kpos[kk]) <= win)
                                })
                                .collect()
                        })
                        .collect();
                    v.extend(bias_t(&a, bp + bc));
                }
                out.push(FeedData::F16(v));
            }
        }
    }
    out.push(FeedData::F16(pool_f16(b, bc)));
    Ok(input_descs(stage, dims).into_iter().zip(out).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f16_round_trip_all() {
        for h in 0..=u16::MAX {
            let x = f16_to_f64(h);
            if x.is_nan() {
                continue;
            }
            assert_eq!(f16_bits(x), h, "{h:#06x}");
        }
    }

    #[test]
    fn f16_ties_to_even_and_edges() {
        assert_eq!(f16_bits(NEG), 0xf0e2);
        assert_eq!(f16_bits(0.0), 0);
        assert_eq!(f16_bits(-0.0), 0x8000);
        assert_eq!(f16_bits(1.0 / 3.0), 0x3555);
        // 1 と次の値（1 + 2^-10）の中点は偶数の 1 へ、その次の中点は 1 + 2^-9 へ
        assert_eq!(f16_bits(1.0 + 2f64.powi(-11)), 0x3c00);
        assert_eq!(f16_bits(1.0 + 3.0 * 2f64.powi(-11)), 0x3c02);
        assert_eq!(f16_bits(65504.0), 0x7bff);
        assert_eq!(f16_bits(65519.99), 0x7bff);
        assert_eq!(f16_bits(65520.0), 0x7c00);
        assert_eq!(f16_bits(1e9), 0x7c00);
        // 非正規化数の中点と、最小の正規化数への繰り上がり
        assert_eq!(f16_bits(2f64.powi(-25)), 0);
        assert_eq!(f16_bits(3.0 * 2f64.powi(-25)), 2);
        assert_eq!(f16_bits(2f64.powi(-14) - 2f64.powi(-26)), 0x0400);
    }
}
