//! ustar の書き手と読み手は `ikari_resource::ustar`（macOS の檻役と同じもの。ADR 0091 §5.2）。ここは xtask の誤りの型に
//! 合わせるだけ。

use std::fs::File;
use std::io::BufReader;
use std::path::Path;

pub use ikari_resource::ustar::{Expected, Writer};
use ikari_resource::ustar::{UstarError, extract as extract_from};

use crate::XtaskError;

impl From<UstarError> for XtaskError {
    fn from(e: UstarError) -> Self {
        XtaskError(e.to_string())
    }
}

/// tar のファイルを読み、`expected` と同じ名前・同じ順の項目だけを `out_dir` の下へ書く（誤りなら呼び出し側が捨てる）
pub fn extract(tar: &Path, expected: &[Expected<'_>], out_dir: &Path) -> Result<(), XtaskError> {
    let file =
        File::open(tar).map_err(|e| XtaskError(format!("{} を開けません: {e}", tar.display())))?;
    Ok(extract_from(&mut BufReader::new(file), expected, out_dir)?)
}
