//! 左右の ID が違う行（語をまとめた複合の行）のうち、「活用語 + 付属語・非自立の語」の lemma を導く。
//!
//! `聞こう`（未然ウ接続 + `う`）や `できない`（未然形 + `ない`）は、意味を持つのは左の活用語なので、その辞書形を lemma にする。
//! 切れ目は、左の部分が左 ID だけの行、右の部分が右 ID だけの行としてどちらも**実在する**所だけ。切り方が無い、左の行の辞書形が
//! 導けていない、切り方によって辞書形が違う、のどれかなら決めない（表記のまま）。同じ（読み, 表記）が単独の語の行としてもあるとき
//! （名詞の `嫌がらせ`、副詞の `相変わらず`、人名の `おりん`）も、独立した語とみなして決めない。
//!
//! 右が名詞の行（`いい場所`、`着ぐるみ`）や自立の動詞の行（`乞いに行く`）は、全体で別の語なので対象にしない。終助詞・格助詞も、
//! 偶然の一致（人名の `りょうすけ` が 未然形 + `け`）が多いので対象にしない。

use std::collections::{HashMap, HashSet};

use super::MozcRow;
use super::id_def::IdTable;

const COLUMNS: usize = 7;
const COL_CLASS: usize = 0;
const COL_SUBCLASS: usize = 1;
const COL_FORM: usize = 5;
const NO_VALUE: &str = "*";
const BASE_FORM: &str = "基本形";
const VERB: &str = "動詞";
const ADJECTIVE: &str = "形容詞";
const AUX_VERB: &str = "助動詞";
const PARTICLE: &str = "助詞";
const CONJUNCTIVE: &str = "接続助詞";
/// 動詞・形容詞のうち、前の語に付いて使うもの
const DEPENDENT_SUBCLASSES: [&str; 2] = ["非自立", "接尾"];

/// ID の役割
#[derive(Debug, Clone, Copy, Default)]
struct Role {
    /// 活用する動詞・形容詞（左の部分になる）
    predicate: bool,
    /// 左の部分が基本形（表記がそのまま辞書形）
    base_form: bool,
    /// 付属語・非自立の語（右の部分になる）
    dependent: bool,
}

impl Role {
    fn of(name: &str) -> Self {
        let cols: Vec<&str> = name.splitn(COLUMNS, ',').collect();
        if cols.len() != COLUMNS {
            return Self::default();
        }
        let inflecting = [VERB, ADJECTIVE].contains(&cols[COL_CLASS]);
        Self {
            predicate: inflecting && cols[COL_FORM] != NO_VALUE,
            base_form: cols[COL_FORM] == BASE_FORM,
            dependent: cols[COL_CLASS] == AUX_VERB
                || (cols[COL_CLASS] == PARTICLE && cols[COL_SUBCLASS] == CONJUNCTIVE)
                || (inflecting && DEPENDENT_SUBCLASSES.contains(&cols[COL_SUBCLASS])),
        }
    }
}

/// 複合の行の lemma（行の添字, 辞書形）。`lemma_of_row` は、左右の ID が同じ行の lemma を返す
pub fn derive<'a>(
    ids: &IdTable,
    rows: &'a [MozcRow],
    lemma_of_row: impl Fn(usize) -> &'a str,
) -> Vec<(usize, String)> {
    let roles: Vec<Role> = (0..ids.len())
        .map(|id| u16::try_from(id).map_or_else(|_| Role::default(), |id| Role::of(ids.name(id))))
        .collect();
    let role = |id: u16| roles.get(usize::from(id)).copied().unwrap_or_default();
    let targets: Vec<usize> = (0..rows.len())
        .filter(|&i| {
            let (left, right) = (rows[i].left_id, rows[i].right_id);
            left != right && role(left).predicate && role(right).dependent
        })
        .collect();

    // 部分の照合に使う行（左右の ID が同じもの）
    let mut heads: HashMap<(u16, &str, &str), usize> = HashMap::new();
    let mut tails: HashSet<(u16, &str, &str)> = HashSet::new();
    let mut words: HashSet<(&str, &str)> = HashSet::new();
    for (i, row) in rows.iter().enumerate() {
        if row.left_id != row.right_id {
            continue;
        }
        let key = (row.left_id, row.reading.as_str(), row.surface.as_str());
        words.insert((key.1, key.2));
        if role(row.left_id).predicate {
            heads.insert(key, i);
        }
        if role(row.left_id).dependent {
            tails.insert(key);
        }
    }

    let mut out = Vec::new();
    for i in targets {
        let row = &rows[i];
        if words.contains(&(row.reading.as_str(), row.surface.as_str())) {
            continue;
        }
        let mut found: Option<&str> = None;
        let mut conflicting = false;
        for (head_reading, tail_reading) in inner_cuts(&row.reading) {
            for (head_surface, tail_surface) in inner_cuts(&row.surface) {
                if !tails.contains(&(row.right_id, tail_reading, tail_surface)) {
                    continue;
                }
                let Some(&head) = heads.get(&(row.left_id, head_reading, head_surface)) else {
                    continue;
                };
                let lemma = lemma_of_row(head);
                // 基本形でないのに表記のままなら、辞書形を導けなかった行
                if lemma == head_surface && !role(row.left_id).base_form {
                    continue;
                }
                conflicting |= found.is_some_and(|f| f != lemma);
                found = Some(lemma);
            }
        }
        if let Some(lemma) = found.filter(|_| !conflicting) {
            out.push((i, lemma.to_owned()));
        }
    }
    out
}

/// 文字の境目で 2 つに分ける全部の方法（どちらも空にしない）
fn inner_cuts(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.char_indices().skip(1).map(|(at, _)| text.split_at(at))
}

#[cfg(test)]
mod tests {
    use super::*;

    const VERB_BASE: &str = "動詞,自立,*,*,五段・カ行イ音便,基本形,*";
    const VERB_VOLITIONAL: &str = "動詞,自立,*,*,五段・カ行イ音便,未然ウ接続,*";
    const AUX_U: &str = "助動詞,*,*,*,不変化型,基本形,う";
    const NOUN: &str = "名詞,一般,*,*,*,*,*";
    const EASY: &str = "形容詞,非自立,*,*,形容詞・アウオ段,基本形,やすい";
    const VERB_CONT: &str = "動詞,自立,*,*,五段・カ行イ音便,連用形,*";
    const AUX_MAI: &str = "助動詞,*,*,*,不変化型,基本形,まい";
    const FINAL_PARTICLE: &str = "助詞,終助詞,*,*,*,*,け";

    fn row(reading: &str, left: u16, right: u16, surface: &str) -> MozcRow {
        MozcRow {
            reading: reading.into(),
            left_id: left,
            right_id: right,
            cost: 0,
            surface: surface.into(),
        }
    }

    fn ids(names: &[&str]) -> IdTable {
        IdTable::from_names(
            std::iter::once("BOS/EOS,*,*,*,*,*,*")
                .chain(names.iter().copied())
                .map(str::to_owned)
                .collect(),
        )
    }

    /// `lemma::derive` を通した、最後の行の lemma
    fn last_lemma(table: &IdTable, rows: &[MozcRow]) -> String {
        let (lemmas, _) = super::super::lemma::derive(table, rows);
        let last = rows.len() - 1;
        lemmas.get(table, last, &rows[last]).to_owned()
    }

    #[test]
    fn predicate_with_a_dependent_word_takes_the_dictionary_form_of_the_predicate() {
        let table = ids(&[VERB_BASE, VERB_VOLITIONAL, AUX_U, EASY, VERB_CONT, AUX_MAI]);
        let base = [
            row("きく", 1, 1, "聞く"),
            row("きこ", 2, 2, "聞こ"),
            row("う", 3, 3, "う"),
            row("やすい", 4, 4, "やすい"),
            row("きき", 5, 5, "聞き"),
            row("まい", 6, 6, "まい"),
        ];
        for compound in [
            row("きこう", 2, 3, "聞こう"),
            row("ききやすい", 5, 4, "聞きやすい"),
            // 左が基本形
            row("きくまい", 1, 6, "聞くまい"),
        ] {
            let rows: Vec<MozcRow> = base.iter().cloned().chain([compound]).collect();
            assert_eq!(last_lemma(&table, &rows), "聞く");
        }
    }

    #[test]
    fn keeps_the_surface_when_the_split_is_not_supported_by_rows() {
        let table = ids(&[VERB_BASE, VERB_VOLITIONAL, AUX_U]);
        // 左の部分の行が無い
        let rows = [
            row("きく", 1, 1, "聞く"),
            row("う", 3, 3, "う"),
            row("きこう", 2, 3, "聞こう"),
        ];
        assert_eq!(last_lemma(&table, &rows), "聞こう");
        // 左の部分の辞書形が導けない（基本形の行が無い）
        let rows = [
            row("きこ", 2, 2, "聞こ"),
            row("う", 3, 3, "う"),
            row("きこう", 2, 3, "聞こう"),
        ];
        assert_eq!(last_lemma(&table, &rows), "聞こう");
    }

    #[test]
    fn nouns_and_final_particles_on_the_right_are_different_words() {
        let table = ids(&[VERB_BASE, VERB_CONT, NOUN, FINAL_PARTICLE]);
        let base = [
            row("きく", 1, 1, "聞く"),
            row("きき", 2, 2, "聞き"),
            row("て", 3, 3, "手"),
            row("け", 4, 4, "け"),
        ];
        for compound in [row("ききて", 2, 3, "聞き手"), row("ききけ", 2, 4, "聞きけ")] {
            let surface = compound.surface.clone();
            let rows: Vec<MozcRow> = base.iter().cloned().chain([compound]).collect();
            assert_eq!(last_lemma(&table, &rows), surface);
        }
    }

    #[test]
    fn a_spelling_that_is_also_a_word_of_its_own_keeps_the_surface() {
        let table = ids(&[VERB_BASE, VERB_VOLITIONAL, AUX_U, NOUN]);
        let rows = [
            row("きく", 1, 1, "聞く"),
            row("きこ", 2, 2, "聞こ"),
            row("う", 3, 3, "う"),
            row("きこう", 4, 4, "聞こう"),
            row("きこう", 2, 3, "聞こう"),
        ];
        assert_eq!(last_lemma(&table, &rows), "聞こう");
    }

    #[test]
    fn splits_that_disagree_are_left_undecided() {
        let table = ids(&[VERB_BASE, AUX_U]);
        let rows = [
            row("あ", 1, 1, "あ"),
            row("ああ", 1, 1, "ああ"),
            row("ああ", 2, 2, "ああ"),
            row("あ", 2, 2, "あ"),
            row("あああ", 1, 2, "あああ"),
        ];
        assert_eq!(last_lemma(&table, &rows), "あああ");
    }
}
