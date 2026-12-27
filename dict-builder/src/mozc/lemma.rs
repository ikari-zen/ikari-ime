//! Mozc の行の lemma（辞書形）。Mozc の辞書には辞書形 ID が無いので、id.def の語彙から決める。

use super::MozcRow;
use super::id_def::IdTable;

/// 行の lemma。活用する語で、左右の ID が同じで、id.def に語彙があればその語彙。それ以外は表記のまま
/// （左右の ID が違う行は複合で、片側の語彙は語全体の辞書形ではない）。
pub fn lemma_of<'a>(ids: &'a IdTable, row: &'a MozcRow) -> &'a str {
    if row.left_id != row.right_id {
        return &row.surface;
    }
    ids.inflected_lexeme(row.left_id).unwrap_or(&row.surface)
}
