//! 単語ベクトル（vectors.bin。ADR 0002 §3.4, §13.1）。

mod mmap;

use ikari_dict_format::Fnv1a64;

pub use mmap::open_vectors;

pub trait WordVectors: Send + Sync {
    fn dims(&self) -> usize;
    /// lemma 番号の行ベクトル（L2 正規化して ×127 で丸めた i8）。語彙になければ None
    fn vector(&self, lemma_id: u32) -> Option<&[i8]>;
    fn nearest_cluster(&self, v: &[f32]) -> Option<u16>;
    /// クラスタの指紋（[`centroid_fingerprint`]）。番号がなければ None。
    /// 番号は辞書を作り直すと付け直されるので、保存する値にはこちらを使う（ADR 0098 §4.3）
    fn cluster_fingerprint(&self, cluster: u16) -> Option<u64>;
    /// 頻度順位（行番号）
    fn rank(&self, lemma_id: u32) -> Option<u32>;

    /// mmap したファイルのページを先に読み込む。塊ごとに `keep_going` を確かめ、false なら止める。
    /// 返すのは、最後まで読み込んだか。既定（mmap を持たないもの）は何もせず true。
    fn prefault(&self, keep_going: &dyn Fn() -> bool) -> bool {
        let _ = keep_going;
        true
    }
}

/// 中心のベクトル（i8 の列）の FNV-1a 64。学習ファイルのハッシュの材料なので、計算の仕方を変えてはいけない。
pub(crate) fn centroid_fingerprint(centroid: &[i8]) -> u64 {
    let mut h = Fnv1a64::new();
    for &x in centroid {
        h.update(&x.to_le_bytes());
    }
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 保存済みの learning.tsv と照合される値なので、変わってはいけない（Python で独立に計算した値）。
    #[test]
    fn centroid_fingerprint_known_value() {
        assert_eq!(
            centroid_fingerprint(&[127, 0, -1, -128]),
            0x6c9d_b639_776b_1f5d
        );
    }
}
