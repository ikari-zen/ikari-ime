//! IPA 品詞体系（Mozc の id.def）の品詞名の分類。
//!
//! 契約だけのスタブ。品詞名は (左 ID, 右 ID) の組ごとで、`split_pos_pair_name` で左右に分けて、
//! 左を `PosAttr::head`、右を `PosAttr::tail` にする。片側の分類（`classify_side`）はまだ無く、すべて `Other` になる。

use ikari_dict_format::split_pos_pair_name;

use super::{PosAttr, PosSide};

/// 読みの中の数字に当てる品詞の名前（id.def の名前。まだ決めていない）
pub(super) const NUMERAL_POS_NAME: Option<&str> = None;

/// 品詞名（`左名` または `左名>右名`）の属性
pub(super) fn classify(pos_name: &str) -> PosAttr {
    let (left, right) = split_pos_pair_name(pos_name);
    PosAttr {
        head: classify_side(left),
        tail: classify_side(right),
    }
}

/// id.def の 1 行の品詞名（`名詞,一般,*,*,*,*,*`）の属性
fn classify_side(_name: &str) -> PosSide {
    PosSide::default()
}
