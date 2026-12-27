//! Mozc の品詞表。(左 ID, 右 ID) の組ごとに 1 つの品詞にする（名前は `pos_pair_name`）。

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

struct PosEntry {
    name: String,
    left_id: u16,
    right_id: u16,
    user_cost: i16,
    share_permille: u16,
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
    pub fn new(ids: &IdTable, rows: &[MozcRow]) -> Result<Self, BuildError> {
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
        for costs in costs.values_mut() {
            costs.sort_unstable();
        }
        // 行のない ID の user_cost。0 だと「最も安い語」になってしまうので、行のある品詞の中央値にする
        let mut tenths: Vec<i16> = costs
            .values()
            .filter(|c| !c.is_empty())
            .map(|c| percentile_10(c))
            .collect();
        tenths.sort_unstable();
        let fallback_user_cost = tenths.get(tenths.len() / 2).copied().unwrap_or(0);
        let mut entries: Vec<PosEntry> = costs
            .into_iter()
            .map(|((left_id, right_id), costs)| PosEntry {
                name: pos_pair_name(ids.name(left_id), ids.name(right_id)).into_owned(),
                left_id,
                right_id,
                user_cost: if costs.is_empty() {
                    fallback_user_cost
                } else {
                    percentile_10(&costs)
                },
                share_permille: if costs.is_empty() {
                    0
                } else {
                    FULL_SHARE_PERMILLE
                },
            })
            .collect();
        entries.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        let by_pair = entries
            .iter()
            .enumerate()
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

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: u16, cost: i16) -> MozcRow {
        MozcRow {
            reading: "あ".into(),
            left_id: id,
            right_id: id,
            cost,
            surface: "亜".into(),
        }
    }

    #[test]
    fn ids_without_rows_get_the_median_of_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("id.def");
        std::fs::write(
            &path,
            "0 BOS/EOS,*,*,*,*,*,*\n1 名詞,一般,*,*,*,*,*\n2 動詞,自立,*,*,一段,連用形,*\n\
             3 助詞,格助詞,*,*,*,*,*\n4 名詞,数,*,*,*,*,*\n",
        )
        .unwrap();
        let ids = IdTable::read(&path).unwrap();
        let table = PosTable::new(&ids, &[row(1, 100), row(2, 300), row(3, 200)]).unwrap();
        let records = table.records();
        let user_cost =
            |name: &str| records[usize::from(table.find(name).unwrap().pos_id)].user_cost;
        assert_eq!(user_cost("名詞,一般,*,*,*,*,*"), 100);
        assert_eq!(user_cost("動詞,自立,*,*,一段,連用形,*"), 300);
        // 行のない ID（BOS/EOS と 名詞,数）は 100・200・300 の中央値
        assert_eq!(user_cost("BOS/EOS,*,*,*,*,*,*"), 200);
        assert_eq!(user_cost("名詞,数,*,*,*,*,*"), 200);
    }
}
