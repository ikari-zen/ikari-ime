//! `cargo xtask model pack`（ADR 0089 §5.1）。自前の小さな ustar の書き手で、決まった並び・決まったヘッダの tar を作る
//! （並びはパスの昇順、mtime 0、uid・gid 0、名前は空、モード 0644、ディレクトリの項目なし、圧縮なし）。
//! 止めるもの: 並びが違う、manifest の一覧と実物が合わない、リンクや通常のファイル以外、内部名・ホームのパス・非公開の語。

use std::path::PathBuf;

use crate::XtaskError;

/// `pack` の入力
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackRequest {
    /// 学習側の書き出しのディレクトリ
    pub from: PathBuf,
    /// tar を書くディレクトリ
    pub out: PathBuf,
    /// 非公開の語の一覧のファイル（リポジトリの外）
    pub deny_words: Option<PathBuf>,
}

/// tar に入れたファイル 1 つ（表の `ModelFile` に貼る値）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackedFile {
    /// モデルのディレクトリからの相対（区切りは `/`）
    pub path: String,
    pub sha256: String,
    pub size: u64,
}

/// `pack` の出力（表の `ModelSource::Tar` と `files` に貼る値）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackOutput {
    /// 書いた tar
    pub tar: PathBuf,
    pub tar_sha256: String,
    pub tar_size: u64,
    /// パスの昇順
    pub files: Vec<PackedFile>,
}

/// tar を作る（契約の段では未実装）
pub fn pack(request: &PackRequest) -> Result<PackOutput, XtaskError> {
    let _ = request;
    Err(XtaskError(super::NOT_YET.to_owned()))
}
