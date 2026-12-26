//! Core AI の薄い口（ADR 0091 §4、§10.2。契約）。C の口（`coreai/ikari_coreai.h`）の 5 つを、安全な形で出す。
//!
//! **今はスタブ**: どれも [`CoreAiError::Unavailable`] を返す。中身（Swift の静的ライブラリと、その呼び出し）は
//! レーン L1 が、feature `coreai` の macOS のビルドだけに足す。型と関数は、どのビルドにもある（呼ぶ側が `cfg` で
//! 分けなくてよい。使えないビルドでは `Unavailable`）。
//!
//! 判断は置かない: 入力の組み立て、表引き、ID の検査、どの形を読むか、失敗のあとどうするかは、呼ぶ側（この crate の
//! ほかのモジュールと `ikari-lm`）。誤りは固定の種類だけで、Core AI の文（パスを含みうる）を持たない（NFR-19）。

use std::convert::Infallible;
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

/// 機種の語（`AIModel.deviceArchitectureName` の文字列そのまま。検査は受けた側がする）
pub fn device_arch() -> Result<String, CoreAiError> {
    Err(CoreAiError::Unavailable)
}

/// `path` の `.aimodelc` の、端末のキャッシュの項目を消す（読み込みに失敗したあとの読み直しの前。ADR 0091 §7）
pub fn delete_cache_entries(_path: &Path) -> Result<(), CoreAiError> {
    Err(CoreAiError::Unavailable)
}

/// 読んだ関数 1 つ。落とすと捨てる（C の口の `ikari_coreai_free`）
#[derive(Debug)]
pub struct CoreAiModel {
    /// スタブは値を作れない（レーン L1 が C の口の持ち手に替える）
    never: Infallible,
}

impl CoreAiModel {
    /// `path` の `.aimodelc` から、`function` の名前の関数を読む
    pub fn load(_path: &Path, _function: &str) -> Result<CoreAiModel, CoreAiError> {
        Err(CoreAiError::Unavailable)
    }

    /// 1 回採点する。終わるまで呼んだスレッドで待つ（途中で止まらない）
    pub fn score(
        &self,
        _inputs: &[CoreAiInput<'_>],
        _outputs: &mut [CoreAiOutput<'_>],
    ) -> Result<(), CoreAiError> {
        match self.never {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stub_is_unavailable() {
        let path = Path::new("/nonexistent.aimodelc");
        assert_eq!(device_arch(), Err(CoreAiError::Unavailable));
        assert_eq!(delete_cache_entries(path), Err(CoreAiError::Unavailable));
        assert_eq!(
            CoreAiModel::load(path, "M").err(),
            Some(CoreAiError::Unavailable)
        );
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
