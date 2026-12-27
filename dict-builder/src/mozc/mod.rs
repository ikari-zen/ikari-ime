//! Mozc の辞書（dictionary_oss）から grammar.bin / system.dict を作る（`DictSource::Mozc`）。
//!
//! 契約だけのスタブ。Sudachi 用の判断（ポリシー、異字同訓、連接表の補正など）はここからは呼ばない。

use crate::{BuildConfig, BuildError, BuildOptions, BuildReport};

/// Mozc の辞書の 1 行（`読み<TAB>左 ID<TAB>右 ID<TAB>コスト<TAB>表記`）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MozcRow {
    pub reading: String,
    pub left_id: u16,
    pub right_id: u16,
    pub cost: i16,
    pub surface: String,
}

/// Mozc の辞書を作る。まだ実装していないので、必ず設定のエラーを返す（何も書き出さない）。
pub(crate) fn build(_cfg: &BuildConfig, _opts: &BuildOptions) -> Result<BuildReport, BuildError> {
    Err(BuildError::Config(
        "building from the Mozc dictionary (--source mozc) is not implemented yet".into(),
    ))
}
