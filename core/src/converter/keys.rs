//! 辞書の語をキー（`WordKey`）で引く口（開発用。feature `dev-knobs` のときだけ）。

use super::Converter;
use crate::dict::{self, KeyLookup, WordKey};

impl Converter {
    /// システム辞書（slot 0）の語を `WordKey` で引く。同じキーの行が複数あれば `Ambiguous`。
    /// 除外済み（`IME_EXCLUDED`）の行も解決し、`excluded` で報告する
    pub fn resolve_key(&self, key: &WordKey) -> KeyLookup {
        dict::resolve_key(&*self.dict, key)
    }

    /// `hint`（`WordReport` の `(dict, index)`）を近道に使って引く。近道が使えるのは `system_dict_id_matches` が真で、
    /// その行のキーが一致するときだけ。使えなければキーで引き直す（`KeyLookup::hint` で分かる）
    pub fn resolve_with_hint(
        &self,
        key: &WordKey,
        hint: Option<(u8, u32)>,
        system_dict_id_matches: bool,
    ) -> KeyLookup {
        dict::resolve_with_hint(&*self.dict, key, hint, system_dict_id_matches)
    }
}
