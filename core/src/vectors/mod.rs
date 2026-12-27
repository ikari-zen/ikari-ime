//! 単語ベクトル（vectors.bin。ADR 0002 §3.4, §13.1）。

mod mmap;

pub use mmap::open_vectors;

pub trait WordVectors: Send + Sync {
    fn dims(&self) -> usize;
    /// lemma 番号の行ベクトル（L2 正規化して ×127 で丸めた i8）。語彙になければ None
    fn vector(&self, lemma_id: u32) -> Option<&[i8]>;
    fn nearest_cluster(&self, v: &[f32]) -> Option<u16>;
    /// 頻度順位（行番号）
    fn rank(&self, lemma_id: u32) -> Option<u32>;

    /// mmap したファイルのページを先に読み込む。塊ごとに `keep_going` を確かめ、false なら止める。
    /// 返すのは、最後まで読み込んだか。既定（mmap を持たないもの）は何もせず true。
    fn prefault(&self, keep_going: &dyn Fn() -> bool) -> bool {
        let _ = keep_going;
        true
    }
}
