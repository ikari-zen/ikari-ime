//! `MLModel` の薄い口（読み込み、`MLMultiArray`、predict、`scores` の取り出し）。
//!
//! - 読み込み、入力の用意、predict、取り出しは、それぞれ `autoreleasepool` で囲む（ワーカーのスレッドは main
//!   ではない）。`Reranker::score` は 1 回の採点の全体もさらに囲む。
//! - `Function` は作ったスレッドだけで使う（`!Send`）。
//! - 入力の中身は知らない。形と型（`InputDesc`）と、書く関数（`Dst` に C の順で詰めて書く）を受け取る。
//!   `MLMultiArray` の領域が C の順で詰まっていれば、そこへ直接書かせる。詰まっていなければ、一度詰めて書かせてから
//!   strides に従って写す。

use std::cell::RefCell;
use std::ffi::c_void;
use std::marker::PhantomData;
use std::path::Path;
use std::ptr::NonNull;

use block2::StackBlock;
use objc2::AnyThread;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2_core_ml::{
    MLComputeUnits, MLDictionaryFeatureProvider, MLFeatureProvider, MLFeatureValue, MLModel,
    MLModelConfiguration, MLMultiArray, MLMultiArrayDataType,
};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSInteger, NSNumber, NSString, NSURL};

use crate::api::Units;
use crate::feeds::{DType, Dst, InputDesc};

/// 出力の名前（入出力の記述の `io.<段>.outputs`）。
pub const OUTPUT: &str = crate::spec::OUTPUT;

fn ns_error(e: &NSError) -> String {
    e.localizedDescription().to_string()
}

fn compute_units(u: Units) -> MLComputeUnits {
    match u {
        Units::CpuAndNe => MLComputeUnits::CPUAndNeuralEngine,
        Units::CpuAndGpu => MLComputeUnits::CPUAndGPU,
        Units::CpuOnly => MLComputeUnits::CPUOnly,
    }
}

/// mlmodelc の 1 つの関数を読んだもの。
pub struct Function {
    name: String,
    model: Retained<MLModel>,
    _not_send: PhantomData<*const ()>,
}

/// predict に渡す入力（`MLDictionaryFeatureProvider`）。
pub struct Prepared {
    provider: Retained<MLDictionaryFeatureProvider>,
    /// strides が C の順で詰まっていなかった入力の数（写しを通した数）
    pub strided: usize,
}

/// predict の出力。
pub struct Output {
    out: Retained<ProtocolObject<dyn MLFeatureProvider>>,
}

/// `compiled`（`.mlmodelc`）の関数 `function` を読む。誤りは Core ML の文言。
pub fn load(compiled: &Path, function: &str, units: Units) -> Result<Function, String> {
    if !compiled.is_dir() {
        return Err(format!("{} が無い", compiled.display()));
    }
    let url = NSURL::from_directory_path(compiled)
        .ok_or_else(|| format!("{} を URL にできない", compiled.display()))?;
    let model = autoreleasepool(|_| unsafe {
        let cfg = MLModelConfiguration::new();
        cfg.setComputeUnits(compute_units(units));
        cfg.setFunctionName(Some(&NSString::from_str(function)));
        MLModel::modelWithContentsOfURL_configuration_error(&url, &cfg).map_err(|e| ns_error(&e))
    })?;
    Ok(Function {
        name: function.to_string(),
        model,
        _not_send: PhantomData,
    })
}

fn ml_dtype(d: DType) -> (MLMultiArrayDataType, usize) {
    match d {
        DType::I32 => (MLMultiArrayDataType::Int32, 4),
        DType::F16 => (MLMultiArrayDataType::Float16, 2),
    }
}

/// C の順で詰めたときの strides（要素の数で）。
pub fn contiguous_strides(dims: &[usize]) -> Vec<isize> {
    let mut s = vec![1isize; dims.len()];
    for k in (0..dims.len().saturating_sub(1)).rev() {
        s[k] = s[k + 1] * dims[k + 1] as isize;
    }
    s
}

/// 詰めた C の順の `data`（バイト）を、strides に従って `dst` に写す。
///
/// # Safety
/// `dst` から strides で届く範囲が書ける領域であること（呼ぶ側で大きさを確かめる）。
unsafe fn copy_strided(dst: *mut u8, data: &[u8], dims: &[usize], strides: &[isize], elem: usize) {
    let total: usize = dims.iter().product();
    let mut idx = vec![0usize; dims.len()];
    for flat in 0..total {
        let off: isize = idx.iter().zip(strides).map(|(i, s)| *i as isize * s).sum();
        unsafe {
            std::ptr::copy_nonoverlapping(
                data.as_ptr().add(flat * elem),
                dst.offset(off * elem as isize),
                elem,
            )
        };
        for k in (0..dims.len()).rev() {
            idx[k] += 1;
            if idx[k] < dims[k] {
                break;
            }
            idx[k] = 0;
        }
    }
}

/// `write` の誤りか、Core ML の誤りか。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrepareError {
    /// 書く関数が返した誤り
    Write(String),
    CoreMl(String),
}

impl Function {
    pub fn name(&self) -> &str {
        &self.name
    }

    /// `inputs` の順に `MLMultiArray` を作り、`write(入力, 書き込み先)` で中身を書かせる。
    /// 書き込み先は C の順で詰めた、形の要素数と同じ長さ（中身は不定。全部を書くこと）。
    pub fn prepare<W>(&self, inputs: &[InputDesc], write: W) -> Result<Prepared, PrepareError>
    where
        W: FnMut(&InputDesc, Dst<'_>) -> Result<(), String>,
    {
        autoreleasepool(|_| prepare_in_pool(inputs, write))
    }

    /// 1 回の predict。
    pub fn predict(&self, p: &Prepared) -> Result<Output, String> {
        autoreleasepool(|_| {
            let prov = ProtocolObject::from_ref(&*p.provider);
            unsafe { self.model.predictionFromFeatures_error(prov) }
                .map(|out| Output { out })
                .map_err(|e| ns_error(&e))
        })
    }
}

fn prepare_in_pool<W>(inputs: &[InputDesc], write: W) -> Result<Prepared, PrepareError>
where
    W: FnMut(&InputDesc, Dst<'_>) -> Result<(), String>,
{
    let write = RefCell::new(write);
    let mut keys: Vec<Retained<NSString>> = Vec::with_capacity(inputs.len());
    let mut vals: Vec<Retained<AnyObject>> = Vec::with_capacity(inputs.len());
    let mut strided = 0usize;
    for inp in inputs {
        let (dt, elem) = ml_dtype(inp.dtype);
        let count: usize = inp.shape.iter().product();
        let shape: Vec<Retained<NSNumber>> = inp
            .shape
            .iter()
            .map(|d| NSNumber::new_isize(*d as isize))
            .collect();
        let shape = NSArray::from_retained_slice(&shape);
        let arr = unsafe {
            MLMultiArray::initWithShape_dataType_error(MLMultiArray::alloc(), &shape, dt)
        }
        .map_err(|e| {
            PrepareError::CoreMl(format!("MLMultiArray {}: {}", inp.name, ns_error(&e)))
        })?;
        if unsafe { arr.dataType() } != dt {
            return Err(PrepareError::CoreMl(format!(
                "MLMultiArray {}: 型が違う",
                inp.name
            )));
        }
        let res: RefCell<Result<bool, PrepareError>> = RefCell::new(Err(PrepareError::CoreMl(
            format!("{}: 領域が渡されない", inp.name),
        )));
        let blk = StackBlock::new(
            |ptr: NonNull<c_void>, size: NSInteger, strides: NonNull<NSArray<NSNumber>>| {
                let st: Vec<isize> = unsafe { strides.as_ref() }
                    .iter()
                    .map(|n| n.integerValue())
                    .collect();
                let mut w = write.borrow_mut();
                *res.borrow_mut() = fill(
                    ptr.as_ptr() as *mut u8,
                    size,
                    &st,
                    inp,
                    count,
                    elem,
                    &mut *w,
                );
            },
        );
        unsafe { arr.getMutableBytesWithHandler(&blk) };
        if res.into_inner()? {
            strided += 1;
        }
        let fv = unsafe { MLFeatureValue::featureValueWithMultiArray(&arr) };
        keys.push(NSString::from_str(inp.name));
        vals.push(Retained::into_super(Retained::into_super(fv)));
    }
    let kr: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
    let vr: Vec<&AnyObject> = vals.iter().map(|v| &**v).collect();
    let dict = NSDictionary::<NSString, AnyObject>::from_slices(&kr, &vr);
    let provider = unsafe {
        MLDictionaryFeatureProvider::initWithDictionary_error(
            MLDictionaryFeatureProvider::alloc(),
            &dict,
        )
    }
    .map_err(|e| PrepareError::CoreMl(format!("入力の束: {}", ns_error(&e))))?;
    Ok(Prepared { provider, strided })
}

/// `MLMultiArray` の領域（`ptr`、`size` バイト、`st` 要素の strides）に `write` で書く。
/// 返す値は、写しを通したか（strides が詰まっていなかったか）。
fn fill<W>(
    ptr: *mut u8,
    size: NSInteger,
    st: &[isize],
    inp: &InputDesc,
    count: usize,
    elem: usize,
    write: &mut W,
) -> Result<bool, PrepareError>
where
    W: FnMut(&InputDesc, Dst<'_>) -> Result<(), String>,
{
    let size = usize::try_from(size).unwrap_or(0);
    if st.len() != inp.shape.len() || st.iter().any(|s| *s < 0) {
        return Err(PrepareError::CoreMl(format!(
            "{}: strides が形と合わない",
            inp.name
        )));
    }
    let need = if count == 0 {
        0
    } else {
        inp.shape
            .iter()
            .zip(st)
            .map(|(d, s)| (*d as isize - 1) * s)
            .sum::<isize>() as usize
            + 1
    };
    if need * elem > size {
        return Err(PrepareError::CoreMl(format!(
            "{}: 領域が足りない",
            inp.name
        )));
    }
    let packed = st == contiguous_strides(&inp.shape).as_slice();
    let aligned = (ptr as usize).is_multiple_of(elem);
    if packed && aligned {
        let r = match inp.dtype {
            DType::I32 => write(
                inp,
                Dst::I32(unsafe { std::slice::from_raw_parts_mut(ptr as *mut i32, count) }),
            ),
            DType::F16 => write(
                inp,
                Dst::F16(unsafe { std::slice::from_raw_parts_mut(ptr as *mut u16, count) }),
            ),
        };
        r.map_err(PrepareError::Write)?;
        return Ok(false);
    }
    // 詰まっていない（または揃っていない）領域: 一度詰めて書かせてから写す
    let bytes: Vec<u8> = match inp.dtype {
        DType::I32 => {
            let mut v = vec![0i32; count];
            write(inp, Dst::I32(&mut v)).map_err(PrepareError::Write)?;
            v.iter().flat_map(|x| x.to_ne_bytes()).collect()
        }
        DType::F16 => {
            let mut v = vec![0u16; count];
            write(inp, Dst::F16(&mut v)).map_err(PrepareError::Write)?;
            v.iter().flat_map(|x| x.to_ne_bytes()).collect()
        }
    };
    unsafe { copy_strided(ptr, &bytes, &inp.shape, st, elem) };
    Ok(true)
}

/// FP16 のビットを f32 に（正確に。NaN と無限大も保つ）。
pub fn f16_to_f32(h: u16) -> f32 {
    let s = ((h >> 15) as u32) << 31;
    let e = ((h >> 10) & 0x1f) as u32;
    let m = (h & 0x3ff) as u32;
    let bits = if e == 0 {
        if m == 0 {
            s
        } else {
            // 非正規化数: m * 2^-24（f32 では正確に表せる）
            let v = m as f32 * f32::from_bits(0x3380_0000);
            return if s != 0 { -v } else { v };
        }
    } else if e == 31 {
        s | 0x7f80_0000 | (m << 13)
    } else {
        s | ((e + 127 - 15) << 23) | (m << 13)
    };
    f32::from_bits(bits)
}

impl Output {
    /// 出力 `scores` の先頭 `n` 個を f32 にする（FP16 はそのまま広げる。値は変わらない）。
    pub fn scores(&self, n: usize) -> Result<Vec<f32>, String> {
        autoreleasepool(|_| self.scores_in_pool(n))
    }

    fn scores_in_pool(&self, n: usize) -> Result<Vec<f32>, String> {
        let v = unsafe { self.out.featureValueForName(&NSString::from_str(OUTPUT)) }
            .ok_or_else(|| format!("出力 {OUTPUT} が無い"))?;
        let arr =
            unsafe { v.multiArrayValue() }.ok_or_else(|| format!("出力 {OUTPUT} が配列でない"))?;
        let count = unsafe { arr.count() } as usize;
        if count < n {
            return Err(format!("出力 {OUTPUT} が {count} 個で、{n} 個に足りない"));
        }
        let st: Vec<isize> = unsafe { arr.strides() }
            .iter()
            .map(|x| x.integerValue())
            .collect();
        if st.len() != 1 || st[0] < 1 {
            return Err(format!("出力 {OUTPUT} が 1 次元でない"));
        }
        let stride = st[0] as usize;
        let dt = unsafe { arr.dataType() };
        let elem = if dt == MLMultiArrayDataType::Float16 {
            2
        } else if dt == MLMultiArrayDataType::Float32 {
            4
        } else {
            return Err(format!("出力 {OUTPUT} の型が FP16 でも FP32 でもない"));
        };
        let res: RefCell<Result<Vec<f32>, String>> =
            RefCell::new(Err(format!("出力 {OUTPUT} の領域が渡されない")));
        let blk = StackBlock::new(|ptr: NonNull<c_void>, size: NSInteger| {
            let size = usize::try_from(size).unwrap_or(0);
            if n > 0 && ((n - 1) * stride + 1) * elem > size {
                *res.borrow_mut() = Err(format!("出力 {OUTPUT} の領域が足りない"));
                return;
            }
            let p = ptr.as_ptr() as *const u8;
            let mut out = Vec::with_capacity(n);
            for k in 0..n {
                let at = unsafe { p.add(k * stride * elem) };
                let x = if elem == 2 {
                    f16_to_f32(unsafe { (at as *const u16).read_unaligned() })
                } else {
                    unsafe { (at as *const f32).read_unaligned() }
                };
                out.push(x);
            }
            *res.borrow_mut() = Ok(out);
        });
        unsafe { arr.getBytesWithHandler(&blk) };
        res.into_inner()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f16_exact() {
        assert_eq!(f16_to_f32(0x3c00), 1.0);
        assert_eq!(f16_to_f32(0xc000), -2.0);
        assert_eq!(f16_to_f32(0x7bff), 65504.0);
        assert_eq!(f16_to_f32(0x0001), 2f32.powi(-24));
        assert_eq!(f16_to_f32(0x8001), -(2f32.powi(-24)));
        assert_eq!(f16_to_f32(0x03ff), 1023.0 * 2f32.powi(-24));
        assert_eq!(f16_to_f32(0x0000).to_bits(), 0);
        assert_eq!(f16_to_f32(0x8000).to_bits(), 0x8000_0000);
        assert_eq!(f16_to_f32(0x7c00), f32::INFINITY);
        assert_eq!(f16_to_f32(0xfc00), f32::NEG_INFINITY);
        assert!(f16_to_f32(0x7e00).is_nan());
    }

    #[test]
    fn strides_contiguous() {
        assert_eq!(
            contiguous_strides(&[1, 64, 1, 576]),
            vec![36864, 576, 576, 1]
        );
        assert_eq!(contiguous_strides(&[32]), vec![1]);
        assert!(contiguous_strides(&[]).is_empty());
    }

    #[test]
    fn copy_strided_pads() {
        // [2, 3] を行の stride 4 に写す
        let data: Vec<u8> = (1u8..=6).collect();
        let mut dst = vec![0u8; 8];
        unsafe { copy_strided(dst.as_mut_ptr(), &data, &[2, 3], &[4, 1], 1) };
        assert_eq!(dst, vec![1, 2, 3, 0, 4, 5, 6, 0]);
    }
}
