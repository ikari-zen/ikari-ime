//! Core AI の薄い口（ADR 0091 §4、§10.2。契約）。C の口（`coreai/ikari_coreai.h`）の 5 つを、安全な形で出す。
//!
//! 中身は薄い Swift（`coreai/IkariCoreAI.swift`。Core AI の公開の口が Swift にしか無い）で、feature `coreai` の macOS の
//! ビルドだけに入る。型と関数は、どのビルドにもある（呼ぶ側が `cfg` で分けなくてよい）。使えないビルドと macOS 26 以前では、
//! どれも [`CoreAiError::Unavailable`] を返す。
//!
//! 判断は置かない: 入力の組み立て、表引き、ID の検査、どの形を読むか、失敗のあとどうするかは、呼ぶ側（この crate の
//! ほかのモジュールと `ikari-lm`）。誤りは固定の種類だけで、Core AI の文（パスを含みうる）を持たない（NFR-19）。

use std::fmt;
use std::path::Path;

use crate::feeds::InputDesc;

/// 誤りの種類（C の口の返り値と 1 対 1）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CoreAiError {
    /// この OS（macOS 26 以前）・このビルド（`coreai` なし）では使えない
    Unavailable,
    /// 引数の形が違う
    BadArgument,
    /// 読み込めない（その名前の関数が無いときも）
    LoadFailed,
    /// 推論に失敗した
    ScoreFailed,
    /// キャッシュの項目を消せない
    CacheFailed,
}

impl CoreAiError {
    pub const ALL: [CoreAiError; 5] = [
        CoreAiError::Unavailable,
        CoreAiError::BadArgument,
        CoreAiError::LoadFailed,
        CoreAiError::ScoreFailed,
        CoreAiError::CacheFailed,
    ];

    /// C の口の返り値（`IKARI_COREAI_*`。0 は成功）
    pub const fn code(self) -> i32 {
        match self {
            CoreAiError::Unavailable => 1,
            CoreAiError::BadArgument => 2,
            CoreAiError::LoadFailed => 3,
            CoreAiError::ScoreFailed => 4,
            CoreAiError::CacheFailed => 5,
        }
    }

    /// 固定の語
    pub const fn word(self) -> &'static str {
        match self {
            CoreAiError::Unavailable => "unavailable",
            CoreAiError::BadArgument => "bad-argument",
            CoreAiError::LoadFailed => "load-failed",
            CoreAiError::ScoreFailed => "score-failed",
            CoreAiError::CacheFailed => "cache-failed",
        }
    }
}

impl fmt::Display for CoreAiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "core ai: {}", self.word())
    }
}

impl std::error::Error for CoreAiError {}

/// 入力 1 つ（`data` は C の順で詰めた、リトルエンディアンの要素。長さは形の要素数 × 要素の大きさ）
#[derive(Debug, Clone, Copy)]
pub struct CoreAiInput<'a> {
    pub desc: &'a InputDesc,
    pub data: &'a [u8],
}

/// 出力 1 つ（同じ並びで書く）
#[derive(Debug)]
pub struct CoreAiOutput<'a> {
    pub desc: &'a InputDesc,
    pub data: &'a mut [u8],
}

/// 機種の語の長さの上限（バイト）
const ARCH_WORD_MAX: usize = 32;

/// 機種の語として受けてよい形か（英数字と `-` `_` だけ、長さ 1〜32）
pub fn is_arch_word(word: &str) -> bool {
    (1..=ARCH_WORD_MAX).contains(&word.len())
        && word
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// 機種の語（`AIModel.deviceArchitectureName` の文字列そのまま）。[`is_arch_word`] に合わない語は
/// [`CoreAiError::Unavailable`]（表のどの機種とも合わないので、Core AI を使えないのと同じ）
pub fn device_arch() -> Result<String, CoreAiError> {
    imp::device_arch().and_then(|word| {
        if is_arch_word(&word) {
            Ok(word)
        } else {
            Err(CoreAiError::Unavailable)
        }
    })
}

/// `path` の `.aimodelc` の、端末のキャッシュの項目を消す（ADR 0091 §7）。
///
/// 消えるのは、公開の口（`AIModelCache.deleteEntries`）が消すものだけ。コンテナの外の aned 側の項目が残ることがあり、
/// そのとき次の読み込みは、ファイルの中身を確かめたことにならない（`coreai/README.md`）
pub fn delete_cache_entries(path: &Path) -> Result<(), CoreAiError> {
    imp::delete_cache_entries(path)
}

/// 読んだ関数 1 つ。落とすと捨てる（C の口の `ikari_coreai_free`）
#[derive(Debug)]
pub struct CoreAiModel(imp::Model);

impl CoreAiModel {
    /// `path` の `.aimodelc` から、`function` の名前の関数を読む
    pub fn load(path: &Path, function: &str) -> Result<CoreAiModel, CoreAiError> {
        imp::Model::load(path, function).map(CoreAiModel)
    }

    /// 1 回採点する。終わるまで呼んだスレッドで待つ（途中で止まらない）
    pub fn score(
        &self,
        inputs: &[CoreAiInput<'_>],
        outputs: &mut [CoreAiOutput<'_>],
    ) -> Result<(), CoreAiError> {
        self.0.score(inputs, outputs)
    }
}

/// Core AI の無いビルド
#[cfg(not(all(feature = "coreai", target_os = "macos")))]
mod imp {
    use std::convert::Infallible;
    use std::path::Path;

    use super::{CoreAiError, CoreAiInput, CoreAiOutput};

    pub fn device_arch() -> Result<String, CoreAiError> {
        Err(CoreAiError::Unavailable)
    }

    pub fn delete_cache_entries(_path: &Path) -> Result<(), CoreAiError> {
        Err(CoreAiError::Unavailable)
    }

    /// 値を作れない
    #[derive(Debug)]
    pub struct Model(Infallible);

    impl Model {
        pub fn load(_path: &Path, _function: &str) -> Result<Model, CoreAiError> {
            Err(CoreAiError::Unavailable)
        }

        pub fn score(
            &self,
            _inputs: &[CoreAiInput<'_>],
            _outputs: &mut [CoreAiOutput<'_>],
        ) -> Result<(), CoreAiError> {
            match self.0 {}
        }
    }
}

/// C の口（`coreai/ikari_coreai.h`）の呼び出し
#[cfg(all(feature = "coreai", target_os = "macos"))]
mod imp {
    use std::ffi::{c_char, c_void};
    use std::path::Path;
    use std::ptr::{self, NonNull};

    use super::{CoreAiError, CoreAiInput, CoreAiOutput};
    use crate::feeds::{DType, InputDesc};

    /// 機種の語を受ける領域。入らない長さの語は、どのみち受けない
    const ARCH_CAP: usize = 256;

    #[repr(C)]
    struct RawModel {
        _private: [u8; 0],
    }

    /// `IkariCoreAiTensor`
    #[repr(C)]
    pub(super) struct Tensor {
        name: *const c_char,
        name_len: usize,
        dtype: i32,
        shape: *const usize,
        rank: usize,
        data: *mut c_void,
        byte_len: usize,
    }

    unsafe extern "C" {
        fn ikari_coreai_device_arch(out: *mut c_char, cap: usize, out_len: *mut usize) -> i32;
        fn ikari_coreai_load(
            path: *const c_char,
            path_len: usize,
            function: *const c_char,
            function_len: usize,
            out: *mut *mut RawModel,
        ) -> i32;
        fn ikari_coreai_score(
            model: *mut RawModel,
            inputs: *const Tensor,
            input_count: usize,
            outputs: *const Tensor,
            output_count: usize,
        ) -> i32;
        fn ikari_coreai_delete_cache_entries(path: *const c_char, path_len: usize) -> i32;
        fn ikari_coreai_free(model: *mut RawModel);
    }

    /// 返り値を直す。知らない番号は `unknown`（その口の失敗）にする
    fn check(code: i32, unknown: CoreAiError) -> Result<(), CoreAiError> {
        if code == 0 {
            return Ok(());
        }
        Err(CoreAiError::ALL
            .into_iter()
            .find(|e| e.code() == code)
            .unwrap_or(unknown))
    }

    fn utf8(path: &Path) -> Result<&str, CoreAiError> {
        path.to_str().ok_or(CoreAiError::BadArgument)
    }

    /// 長さが形と合うことを確かめて、C の形にする。`desc` と `data` が生きている間だけ使える
    pub(super) fn tensor(
        desc: &InputDesc,
        data: *mut u8,
        byte_len: usize,
    ) -> Result<Tensor, CoreAiError> {
        let (dtype, size) = match desc.dtype {
            DType::I32 => (1, 4),
            DType::F16 => (2, 2),
        };
        let want = desc
            .shape
            .iter()
            .try_fold(size, |n: usize, d| n.checked_mul(*d));
        if want != Some(byte_len) || byte_len == 0 {
            return Err(CoreAiError::BadArgument);
        }
        Ok(Tensor {
            name: desc.name.as_ptr().cast(),
            name_len: desc.name.len(),
            dtype,
            shape: desc.shape.as_ptr(),
            rank: desc.shape.len(),
            data: data.cast(),
            byte_len,
        })
    }

    pub fn device_arch() -> Result<String, CoreAiError> {
        let mut buf = [0u8; ARCH_CAP];
        let mut len = 0usize;
        // SAFETY: `buf` は `ARCH_CAP` バイト書ける。`len` は書ける
        let code =
            unsafe { ikari_coreai_device_arch(buf.as_mut_ptr().cast(), buf.len(), &mut len) };
        check(code, CoreAiError::Unavailable)?;
        buf.get(..len)
            .and_then(|b| std::str::from_utf8(b).ok())
            .map(str::to_owned)
            .ok_or(CoreAiError::Unavailable)
    }

    pub fn delete_cache_entries(path: &Path) -> Result<(), CoreAiError> {
        let path = utf8(path)?;
        // SAFETY: `path` は `len` バイト読める
        let code = unsafe { ikari_coreai_delete_cache_entries(path.as_ptr().cast(), path.len()) };
        check(code, CoreAiError::CacheFailed)
    }

    #[derive(Debug)]
    pub struct Model(NonNull<RawModel>);

    // SAFETY: 中身は Swift の `Sendable` のクラスで、書き換わる状態を持たない。採点ごとの配列は呼び出しの中で作る
    unsafe impl Send for Model {}
    // SAFETY: 同上
    unsafe impl Sync for Model {}

    impl Model {
        pub fn load(path: &Path, function: &str) -> Result<Model, CoreAiError> {
            let path = utf8(path)?;
            let mut raw: *mut RawModel = ptr::null_mut();
            // SAFETY: 2 つの文字列はそれぞれの長さだけ読め、`raw` は書ける
            let code = unsafe {
                ikari_coreai_load(
                    path.as_ptr().cast(),
                    path.len(),
                    function.as_ptr().cast(),
                    function.len(),
                    &mut raw,
                )
            };
            check(code, CoreAiError::LoadFailed)?;
            NonNull::new(raw).map(Model).ok_or(CoreAiError::LoadFailed)
        }

        pub fn score(
            &self,
            inputs: &[CoreAiInput<'_>],
            outputs: &mut [CoreAiOutput<'_>],
        ) -> Result<(), CoreAiError> {
            let inputs = inputs
                .iter()
                // 入力の `data` は読まれるだけ（C の口の約束）
                .map(|t| tensor(t.desc, t.data.as_ptr().cast_mut(), t.data.len()))
                .collect::<Result<Vec<_>, _>>()?;
            let outputs = outputs
                .iter_mut()
                .map(|t| tensor(t.desc, t.data.as_mut_ptr(), t.data.len()))
                .collect::<Result<Vec<_>, _>>()?;
            // SAFETY: `self.0` は `load` が返した、まだ捨てていない値。配列の指す先は呼び出しの間生きていて、長さは `tensor` が
            // 確かめた。出力どうしと、入力と出力は重ならない（`&mut`）
            let code = unsafe {
                ikari_coreai_score(
                    self.0.as_ptr(),
                    inputs.as_ptr(),
                    inputs.len(),
                    outputs.as_ptr(),
                    outputs.len(),
                )
            };
            check(code, CoreAiError::ScoreFailed)
        }
    }

    impl Drop for Model {
        fn drop(&mut self) {
            // SAFETY: `load` が返した値を、ここで 1 回だけ捨てる
            unsafe { ikari_coreai_free(self.0.as_ptr()) }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// モデルが無くても、null は引数の誤りで返る（落ちない）
        #[test]
        fn null_arguments_are_rejected() {
            let bad = if super::super::device_arch() == Err(CoreAiError::Unavailable) {
                CoreAiError::Unavailable.code()
            } else {
                CoreAiError::BadArgument.code()
            };
            // SAFETY: null は約束で許している
            unsafe {
                assert_eq!(
                    ikari_coreai_device_arch(ptr::null_mut(), 0, ptr::null_mut()),
                    bad
                );
                assert_eq!(
                    ikari_coreai_load(ptr::null(), 0, ptr::null(), 0, ptr::null_mut()),
                    bad
                );
                assert_eq!(
                    ikari_coreai_score(ptr::null_mut(), ptr::null(), 0, ptr::null(), 0),
                    bad
                );
                assert_eq!(ikari_coreai_delete_cache_entries(ptr::null(), 0), bad);
                ikari_coreai_free(ptr::null_mut());
            }
        }

        /// 領域に入らない語は書かない
        #[test]
        fn a_short_buffer_is_left_untouched() {
            let mut buf = [0xAAu8; 1];
            let mut len = 7usize;
            // SAFETY: cap は 0 なので `buf` には書かれない。`len` は書ける
            let code = unsafe { ikari_coreai_device_arch(buf.as_mut_ptr().cast(), 0, &mut len) };
            assert_ne!(code, 0);
            assert_eq!((buf, len), ([0xAA], 7));
        }

        #[test]
        fn the_length_must_match_the_shape() {
            let desc = |shape: &[usize], dtype| InputDesc {
                name: "emb",
                shape: shape.to_vec(),
                dtype,
            };
            let len_ok =
                |d: &InputDesc, n: usize| tensor(d, NonNull::dangling().as_ptr(), n).is_ok();
            let emb = desc(&[1, 576, 512], DType::F16);
            assert!(len_ok(&emb, 576 * 512 * 2));
            assert!(!len_ok(&emb, 576 * 512 * 4));
            assert!(len_ok(&desc(&[32, 32], DType::I32), 32 * 32 * 4));
            assert!(!len_ok(&desc(&[0], DType::I32), 0));
            assert!(!len_ok(&desc(&[usize::MAX, 2], DType::F16), 0));
        }

        /// 要素の型の番号は、C のヘッダの定数と同じ
        #[test]
        fn dtype_codes_match_the_c_header() {
            let header = include_str!("../coreai/ikari_coreai.h");
            for (dtype, name, size) in [(DType::I32, "I32", 4), (DType::F16, "F16", 2)] {
                let desc = InputDesc {
                    name: "x",
                    shape: vec![1],
                    dtype,
                };
                let t = tensor(&desc, NonNull::dangling().as_ptr(), size).unwrap();
                let want = format!("#define IKARI_COREAI_DTYPE_{name} {}\n", t.dtype);
                assert!(header.contains(&want), "{want}");
            }
        }

        /// Core AI が弱リンクで、macOS 26 に無いライブラリを強くリンクしていない（この試験の実行ファイルで見る）
        #[test]
        fn core_ai_is_weakly_linked() {
            let out = std::process::Command::new("sh")
                .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/coreai/check-link.sh"))
                .arg(std::env::current_exe().unwrap())
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(all(feature = "coreai", target_os = "macos")))]
    #[test]
    fn it_is_unavailable_without_the_feature() {
        let path = Path::new("/nonexistent.aimodelc");
        assert_eq!(device_arch(), Err(CoreAiError::Unavailable));
        assert_eq!(delete_cache_entries(path), Err(CoreAiError::Unavailable));
        assert_eq!(
            CoreAiModel::load(path, "main").err(),
            Some(CoreAiError::Unavailable)
        );
    }

    /// macOS 27 以降では語が取れて、無いパスは読み込みの失敗。26 以前では、どれも「使えない」
    #[cfg(all(feature = "coreai", target_os = "macos"))]
    #[test]
    fn it_answers_without_a_model() {
        let load = CoreAiModel::load(Path::new("/nonexistent.aimodelc"), "main").err();
        match device_arch() {
            Ok(word) => {
                assert!(is_arch_word(&word), "{word}");
                assert_eq!(load, Some(CoreAiError::LoadFailed));
            }
            Err(e) => {
                assert_eq!(e, CoreAiError::Unavailable);
                assert_eq!(load, Some(CoreAiError::Unavailable));
            }
        }
    }

    /// 子は、裏で読んだモデルを別のスレッドで使う
    #[test]
    fn the_model_can_move_between_threads() {
        fn check<T: Send + Sync>() {}
        check::<CoreAiModel>();
    }

    /// 実物の `.aimodelc` を読んで見本を採点する（手順と期待する結果は `coreai/README.md`）。Neural Engine を使うので、
    /// 名指しで流したときだけ動く
    #[cfg(all(feature = "coreai", target_os = "macos"))]
    #[test]
    #[ignore = "実物のモデルと Neural Engine が要る"]
    fn real_model_scores_the_golden_feeds() {
        use crate::feeds::{DType, InputDesc};
        use std::time::Instant;

        let env = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} が要る"));
        let model_path = env("IKARI_COREAI_MODEL");
        let model_path = Path::new(&model_path);
        let feeds = env("IKARI_COREAI_FEEDS");
        let feeds = Path::new(&feeds);
        println!("arch={}", device_arch().unwrap());
        if std::env::var_os("IKARI_COREAI_DELETE").is_some() {
            println!("delete={:?}", delete_cache_entries(model_path));
        }
        let start = Instant::now();
        let model = CoreAiModel::load(model_path, "main").unwrap();
        println!("load={:?}", start.elapsed());
        assert_eq!(
            CoreAiModel::load(model_path, "no-such-function").err(),
            Some(CoreAiError::LoadFailed)
        );

        let scores_desc = InputDesc {
            name: "scores",
            shape: vec![crate::spec::K],
            dtype: DType::F16,
        };
        let index = std::fs::read(feeds.join("index.json")).unwrap();
        let cases: Vec<serde_json::Value> = serde_json::from_slice(&index).unwrap();
        let best = |v: &[f64]| (0..v.len()).min_by(|a, b| v[*a].total_cmp(&v[*b]));
        let (mut top1, mut max_diff, mut times) = (0, 0f64, Vec::new());
        for case in &cases {
            let dir = feeds.join(case["id"].as_str().unwrap());
            let loaded: Vec<(InputDesc, Vec<u8>)> = case["inputs"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(name, spec)| {
                    let shape: Vec<usize> = serde_json::from_value(spec[0].clone()).unwrap();
                    let dtype = match spec[1].as_str().unwrap() {
                        "int32" => DType::I32,
                        "float16" => DType::F16,
                        other => panic!("知らない型 {other}"),
                    };
                    let data = std::fs::read(dir.join(format!("{name}.bin"))).unwrap();
                    let name: &'static str = Box::leak(name.clone().into_boxed_str());
                    (InputDesc { name, shape, dtype }, data)
                })
                .collect();
            let inputs: Vec<CoreAiInput<'_>> = loaded
                .iter()
                .map(|(desc, data)| CoreAiInput { desc, data })
                .collect();
            let mut out = vec![0u8; crate::spec::K * 2];
            let mut score = |inputs: &[CoreAiInput<'_>]| {
                model.score(
                    inputs,
                    &mut [CoreAiOutput {
                        desc: &scores_desc,
                        data: &mut out,
                    }],
                )
            };
            // 足りない入力は、推論の前に断る
            assert_eq!(score(&inputs[1..]), Err(CoreAiError::BadArgument));
            let start = Instant::now();
            score(&inputs).unwrap();
            times.push(start.elapsed());

            let want: Vec<f64> = serde_json::from_value(case["torch_fp32"].clone()).unwrap();
            let got: Vec<f64> = out
                .as_chunks::<2>()
                .0
                .iter()
                .take(want.len())
                .map(|b| f16_value(u16::from_le_bytes(*b)))
                .collect();
            assert!(got.iter().all(|v| v.is_finite()), "有限でない点");
            top1 += usize::from(best(&got) == best(&want));
            for (g, w) in got.iter().zip(&want) {
                max_diff = max_diff.max((g - w).abs());
            }
        }
        let first = times[0];
        times.sort();
        println!(
            "top1={top1}/{} max_diff={max_diff:.4} first={first:?} median={:?}",
            cases.len(),
            times[times.len() / 2]
        );
    }

    #[cfg(all(feature = "coreai", target_os = "macos"))]
    fn f16_value(bits: u16) -> f64 {
        let sign = if bits >> 15 == 1 { -1.0 } else { 1.0 };
        let exp = i32::from((bits >> 10) & 0x1f);
        let frac = f64::from(bits & 0x3ff);
        sign * match exp {
            0 => frac * 2f64.powi(-24),
            0x1f => f64::NAN,
            _ => (1.0 + frac / 1024.0) * 2f64.powi(exp - 15),
        }
    }

    #[cfg(all(feature = "coreai", target_os = "macos"))]
    #[test]
    fn f16_values_are_decoded() {
        for (bits, want) in [(0x3c00, 1.0), (0xc000, -2.0), (1, 2f64.powi(-24))] {
            assert_eq!(f16_value(bits), want);
        }
        assert!(f16_value(0x7c00).is_nan());
    }

    #[test]
    fn arch_words_are_restricted() {
        for ok in ["h16g", "H16-g_2", &"a".repeat(32)] {
            assert!(is_arch_word(ok), "{ok}");
        }
        for bad in ["", "h16g ", "../x", "h16.g", "機種", &"a".repeat(33)] {
            assert!(!is_arch_word(bad), "{bad}");
        }
    }

    /// 誤りの番号は、C のヘッダの定数と同じ
    #[test]
    fn error_codes_match_the_c_header() {
        let header = include_str!("../coreai/ikari_coreai.h");
        for e in CoreAiError::ALL {
            let name = e.word().replace('-', "_").to_uppercase();
            let want = format!("#define IKARI_COREAI_{name} {} ", e.code());
            assert!(header.contains(&want), "{want}");
        }
    }
}
