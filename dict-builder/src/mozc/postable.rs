//! Mozc の品詞表。(左 ID, 右 ID) の組ごとに 1 つの品詞にする（名前は `pos_pair_name`）。ほかに、利用者の語のための別名（`Alias`）を持つ。

use std::collections::BTreeMap;

use ikari_dict_format::{PosRecord, pos_pair_name};

use super::MozcRow;
use super::id_def::IdTable;
use crate::{BuildError, percentile_10};

/// 代表の左右 ID と一致する行の割合（‰）。組ごとの品詞なので、行があれば必ず全部
const FULL_SHARE_PERMILLE: u16 = 1000;

/// 品詞と、その左右 ID
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PairIds {
    pub left_id: u16,
    pub right_id: u16,
    pub pos_id: u16,
}

/// id.def に無い名前の品詞。左右 ID は `id` を借りる（利用者の語の活用に使う。`user_conj`）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alias {
    pub name: String,
    pub id: u16,
    /// 読みがこの語尾の行だけをコストの統計に数える（1 行も無ければ `id` の全部の行）
    pub ending: String,
}

struct PosEntry {
    name: String,
    left_id: u16,
    right_id: u16,
    user_cost: i16,
    share_permille: u16,
    /// 別名の品詞は、辞書の行の品詞にはしない
    is_alias: bool,
}

pub struct PosTable {
    /// 名前の昇順。添字が pos_id
    entries: Vec<PosEntry>,
    /// (左 ID, 右 ID) -> pos_id
    by_pair: BTreeMap<(u16, u16), u16>,
}

impl PosTable {
    /// id.def の全 ID（左右が同じ組）と、辞書の行に現れる組から作る。
    /// 行に現れない ID も入れる（読みの中の数字に当てる品詞のように、名前で引かれることがあるため）。
    /// `aliases` の名前は id.def に無いこと（同じ名前が 2 つあると、grammar.bin のエンコードがエラーにする）。
    pub fn new(ids: &IdTable, rows: &[MozcRow], aliases: &[Alias]) -> Result<Self, BuildError> {
        let too_many = || BuildError::Config("too many parts of speech".into());
        let mut costs: BTreeMap<(u16, u16), Vec<i16>> = BTreeMap::new();
        for id in 0..ids.len() {
            let id = u16::try_from(id).map_err(|_| too_many())?;
            costs.insert((id, id), Vec::new());
        }
        for row in rows {
            costs
                .entry((row.left_id, row.right_id))
                .or_default()
                .push(row.cost);
        }
        let mut entries: Vec<PosEntry> = costs
            .into_iter()
            .map(|((left_id, right_id), mut costs)| {
                costs.sort_unstable();
                PosEntry {
                    name: pos_pair_name(ids.name(left_id), ids.name(right_id)).into_owned(),
                    left_id,
                    right_id,
                    user_cost: percentile_10(&costs),
                    share_permille: if costs.is_empty() {
                        0
                    } else {
                        FULL_SHARE_PERMILLE
                    },
                    is_alias: false,
                }
            })
            .collect();
        entries.extend(aliases.iter().map(|alias| alias_entry(alias, rows)));
        entries.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        let by_pair = entries
            .iter()
            .enumerate()
            .filter(|(_, e)| !e.is_alias)
            .map(|(pos_id, e)| {
                let pos_id = u16::try_from(pos_id).map_err(|_| too_many())?;
                Ok(((e.left_id, e.right_id), pos_id))
            })
            .collect::<Result<_, BuildError>>()?;
        Ok(Self { entries, by_pair })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn pos_id(&self, left_id: u16, right_id: u16) -> Result<u16, BuildError> {
        self.by_pair
            .get(&(left_id, right_id))
            .copied()
            .ok_or_else(|| {
                BuildError::Config(format!("no part of speech for ids ({left_id}, {right_id})"))
            })
    }

    /// 品詞名から引く
    pub fn find(&self, name: &str) -> Option<PairIds> {
        let index = self
            .entries
            .binary_search_by(|e| e.name.as_str().cmp(name))
            .ok()?;
        let entry = &self.entries[index];
        Some(PairIds {
            left_id: entry.left_id,
            right_id: entry.right_id,
            pos_id: u16::try_from(index).ok()?,
        })
    }

    pub fn records(&self) -> Vec<PosRecord<'_>> {
        self.entries
            .iter()
            .map(|e| PosRecord {
                rep_left_id: e.left_id,
                rep_right_id: e.right_id,
                user_cost: e.user_cost,
                rep_share_permille: e.share_permille,
                name: &e.name,
            })
            .collect()
    }
}

fn alias_entry(alias: &Alias, rows: &[MozcRow]) -> PosEntry {
    let of_id = || {
        rows.iter()
            .filter(|row| row.left_id == alias.id && row.right_id == alias.id)
    };
    let mut costs: Vec<i16> = of_id()
        .filter(|row| row.reading.ends_with(&alias.ending))
        .map(|row| row.cost)
        .collect();
    if costs.is_empty() {
        costs = of_id().map(|row| row.cost).collect();
    }
    costs.sort_unstable();
    PosEntry {
        name: alias.name.clone(),
        left_id: alias.id,
        right_id: alias.id,
        user_cost: percentile_10(&costs),
        share_permille: if costs.is_empty() {
            0
        } else {
            FULL_SHARE_PERMILLE
        },
        is_alias: true,
    }
}
