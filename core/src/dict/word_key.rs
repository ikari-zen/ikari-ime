//! 辞書の語を、番号ではなく値のキーで指す（開発用。feature `dev-knobs` のときだけ。ADR 0067 §6）。
//!
//! 強制アラインメントが返す語は `(dict, index)` で決まるが、index は辞書のビルドごとに変わりうる
//! （住所・外来語のように語の多い辞書では、ビルドをやり直すとずれる）。学習した総額を辞書の行へ書き戻すときは、
//! `WordKey { reading, surface, left_id, right_id, pos_id }` で行を探し直す。index は辞書が同じ
//! （`system_dict_id` が一致する）ときの近道にすぎない。
//!
//! `ikari-eval align` の JSONL の各語は reading / surface / left_id / right_id / pos_id を持つので、キーはそこから作れる
//! （`WordReport::key`。フィールドは足さない）。書き戻せるのはシステム辞書（slot 0）だけ。

use super::{Dictionary, IME_EXCLUDED, SYSTEM_SLOT, WordEntry, WordId};

/// 辞書の行を値で決めるキー。`reading` は辞書の読み（正規化済みのひらがな。ラティスのノードの読みと同じ）。
/// 正規化はしないので、`align` の出力の reading をそのまま使う（手書きのカタカナなどは `NotFound` になる）
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WordKey {
    pub reading: String,
    pub surface: String,
    pub left_id: u16,
    pub right_id: u16,
    pub pos_id: u16,
}

impl WordKey {
    fn matches_entry(&self, e: &WordEntry<'_>) -> bool {
        e.surface == self.surface
            && e.left_id == self.left_id
            && e.right_id == self.right_id
            && e.pos_id == self.pos_id
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyResolution {
    /// キーに当たる行がちょうど 1 つ
    Unique(WordId),
    NotFound,
    /// キーに当たる行が複数ある（黙って 1 つを選ばない）。`WordId` の昇順
    Ambiguous(Vec<WordId>),
}

/// 近道（index のヒント）をどう扱ったか
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HintOutcome {
    /// ヒントを渡していない
    NoHint,
    /// ヒントの行のキーが一致したので、そのまま使った
    Used,
    /// ヒントは使えなかった（辞書が違う、slot が違う、範囲外、キーが違う）ので、キーで引き直した
    Rejected,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyLookup {
    pub resolution: KeyResolution,
    /// `Unique` の行が除外済み（`IME_EXCLUDED`）か。解決はするが学習の対象外。それ以外の結果では false
    pub excluded: bool,
    pub hint: HintOutcome,
}

fn is_excluded(dict: &dyn Dictionary, id: WordId) -> bool {
    dict.entry(id).is_some_and(|e| e.penalty == IME_EXCLUDED)
}

fn unique(dict: &dyn Dictionary, id: WordId, hint: HintOutcome) -> KeyLookup {
    KeyLookup {
        resolution: KeyResolution::Unique(id),
        excluded: is_excluded(dict, id),
        hint,
    }
}

/// システム辞書（slot 0）の語をキーで引く
fn resolve_by_key(dict: &dyn Dictionary, key: &WordKey, hint: HintOutcome) -> KeyLookup {
    let mut found: Vec<WordId> = Vec::new();
    dict.lookup_exact(&key.reading, &mut |e| {
        if e.id.dict == SYSTEM_SLOT && key.matches_entry(&e) {
            found.push(e.id);
        }
    });
    found.sort_unstable();
    let resolution = match found.len() {
        0 => KeyResolution::NotFound,
        1 => return unique(dict, found[0], hint),
        _ => KeyResolution::Ambiguous(found),
    };
    KeyLookup {
        resolution,
        excluded: false,
        hint,
    }
}

/// キーだけで引く。近道は使わない
pub(crate) fn resolve_key(dict: &dyn Dictionary, key: &WordKey) -> KeyLookup {
    resolve_by_key(dict, key, HintOutcome::NoHint)
}

/// `hint`（`(dict, index)`）を近道に使って引く。近道が使えるのは、`system_dict_id_matches`（system_dict_id が一致）で、
/// `hint.0` がシステム辞書の slot で、その index の行のキーが一致し、かつキーに当たる行がその 1 つだけのときだけ。
/// そうでなければキーで引き直す（同じキーの行が複数あれば `Ambiguous`）
pub(crate) fn resolve_with_hint(
    dict: &dyn Dictionary,
    key: &WordKey,
    hint: Option<(u8, u32)>,
    system_dict_id_matches: bool,
) -> KeyLookup {
    let Some((hint_dict, hint_index)) = hint else {
        return resolve_by_key(dict, key, HintOutcome::NoHint);
    };
    if system_dict_id_matches && hint_dict == SYSTEM_SLOT {
        let id = WordId {
            dict: hint_dict,
            index: hint_index,
        };
        // 読みは entry から取れないので、同じ読みの行の中にあるかで確かめる。
        // 同じキーの行が 2 つ以上あるときは、ヒントが指していても Ambiguous にする（黙って Unique にしない）
        let mut same_reading = false;
        let mut matching = 0usize;
        dict.lookup_exact(&key.reading, &mut |e| {
            same_reading |= e.id == id;
            if e.id.dict == SYSTEM_SLOT && key.matches_entry(&e) {
                matching += 1;
            }
        });
        if same_reading && matching == 1 && dict.entry(id).is_some_and(|e| key.matches_entry(&e)) {
            return unique(dict, id, HintOutcome::Used);
        }
    }
    resolve_by_key(dict, key, HintOutcome::Rejected)
}
