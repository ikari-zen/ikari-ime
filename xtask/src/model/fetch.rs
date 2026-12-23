//! ikari-reranker の取得（`cargo xtask data fetch --only reranker` が呼ぶ。ADR 0089 §5.2）。
//! 表の URL（GitHub Release だけ）から tar を取り、先に tar の sha256 と大きさを照らし、ustar を読んで表のパスと完全に
//! 一致するファイルだけを一時の場所に書き、ファイルごとの sha256 と大きさを照らしてから `<data>/raw/models/<ID>/` へ
//! rename する（途中まで書いた物を残さない）。curl には `--proto =https --proto-redir =https --max-filesize` を足す。

use std::path::{Path, PathBuf};

use ikari_resource::ModelSpec;

use crate::XtaskError;

/// 表の 1 行のモデルを取り、置いたディレクトリ（`<data>/raw/models/<ID>/`）を返す（契約の段では未実装）
pub fn fetch(model: &'static ModelSpec, data: &Path) -> Result<PathBuf, XtaskError> {
    let _ = (model, data);
    Err(XtaskError(super::NOT_YET.to_owned()))
}
