//! Mozc の行の lemma（辞書形）。Mozc の辞書には辞書形 ID が無い。
//!
//! (a) 活用する語で左右の ID が同じなら、id.def の語彙（7 列目）。
//! (b) 語彙が `*` の活用語は、同じ品詞・活用型の基本形の行から導いた語尾の規則（`conj.rs`）で辞書形を作る。作った（読み, 表記）が
//!     基本形の ID の行に無ければ採らない。
//! 五段は語尾の表、`サ変・スル` の語幹が空の形は固定の `する`（`conj.rs`）。活用型が `*` の活用語は対象外（`Lemmas::excluded_rows`）。
//! (c) 左右の ID が違う複合の行は、「活用語 + 付属語・非自立の語」（`聞こう`）だけ、左の活用語の辞書形にする（`compound.rs`）。
//! どれでもなければ表記のまま（ほかの複合の行では、片側の語彙は語全体の辞書形ではない）。

use std::collections::{BTreeMap, HashMap};

use super::MozcRow;
use super::compound;
use super::conj;
use super::id_def::IdTable;

const COLUMNS: usize = 7;
/// 品詞 1〜4 と活用型（先頭 5 列）で同じ活用の組を見分ける
const GROUP_COLUMNS: usize = 5;
const COL_FORM: usize = 5;
const COL_LEXEME: usize = 6;
const NO_VALUE: &str = "*";
const BASE_FORM: &str = "基本形";
/// 検証の外れの例を残す数（活用形ごと）
const MAX_MISS_EXAMPLES: usize = 3;
const GODAN_PREFIX: &str = "五段";
const SURU_TYPE: &str = "サ変・スル";
const SURU: &str = "する";
const KURU_PREFIX: &str = "カ変";
/// 実在する候補が複数あるとき、基本形の行のコストの差がこれ未満なら決めない
const MIN_COST_GAP: i32 = 1000;
/// 規則で作る候補は、最初に適用できる規則の票のこの分の 1 以上の規則のものだけ
const STRONG_RULE_DIVISOR: usize = 3;

/// 五段の活用型の、基本形の語尾。`五段動詞`（行を問わない型）は `None`
fn godan_nominal_ending(conj_type: &str) -> Option<char> {
    [
        ("カ行", 'く'),
        ("ガ行", 'ぐ'),
        ("サ行", 'す'),
        ("タ行", 'つ'),
        ("ナ行", 'ぬ'),
        ("バ行", 'ぶ'),
        ("マ行", 'む'),
        ("ラ行", 'る'),
        ("ワ行", 'う'),
    ]
    .into_iter()
    .find(|(row, _)| conj_type.contains(row))
    .map(|(_, ending)| ending)
}

/// 行の lemma の (a)。左右の ID が同じ活用語は id.def の語彙、それ以外は表記のまま
pub fn lemma_of<'a>(ids: &'a IdTable, row: &'a MozcRow) -> &'a str {
    if row.left_id != row.right_id {
        return &row.surface;
    }
    ids.inflected_lexeme(row.left_id).unwrap_or(&row.surface)
}

/// (b) と (c) で導いた lemma。行の添字ごと
#[derive(Debug, Default)]
pub struct Lemmas {
    derived: Vec<Option<String>>,
    /// 対象外の行の数: 活用型が `*` の活用語（形容詞の文語基本形、動詞の体言接続特殊２など）で、語彙も `*` のもの。
    /// 規則を導く手がかり（同じ活用型の基本形の行）が無いので、lemma=表記のまま。検証の分母にも入らない
    pub excluded_rows: usize,
}

impl Lemmas {
    /// 行 `index` の lemma。(b)、(c) で導けていればそれ、なければ (a)
    pub fn get<'a>(&'a self, ids: &'a IdTable, index: usize, row: &'a MozcRow) -> &'a str {
        self.derived
            .get(index)
            .and_then(|d| d.as_deref())
            .unwrap_or_else(|| lemma_of(ids, row))
    }
}

/// 活用型 × 活用形（語彙が `*` の ID）ごとの検証の結果
#[derive(Debug, Clone, Default)]
#[cfg_attr(not(test), allow(dead_code))]
pub struct FormStat {
    pub id: u16,
    pub name: String,
    /// 左右の ID が同じ行の数
    pub rows: usize,
    /// 規則で辞書形を作れて、基本形の行に実在した行の数
    pub ok: usize,
    /// 最多票でない規則で作った辞書形が、基本形の行に実在した行の数
    pub rescued: usize,
    /// 規則で辞書形を作れたが、基本形の行に無かった行の数（lemma=表記に落とす）
    pub miss: usize,
    /// 規則が無い、または適用できなかった行の数（lemma=表記）
    pub no_rule: usize,
    /// 外れの例（読み, 表記, 作った表記）
    pub miss_examples: Vec<(String, String, String)>,
    /// 実在する候補が複数あった行の数（コストの差で選ぶ）
    pub multi: usize,
    /// 複数の候補のコストの差（最小と違う表記のうち最も安いもの - 最小）
    pub multi_gaps: Vec<i32>,
    /// 差が小さくて決められず、lemma=表記にした行の数
    pub ambiguous: usize,
    /// その例（読み, 表記, 候補）
    pub multi_examples: Vec<(String, String, String)>,
    /// 規則が適用できなかった行の例（読み, 表記）
    pub no_rule_examples: Vec<(String, String)>,
}

struct Pos<'a> {
    group: String,
    form: &'a str,
    lexeme: &'a str,
}

fn parse(name: &str) -> Option<Pos<'_>> {
    let cols: Vec<&str> = name.splitn(COLUMNS, ',').collect();
    if cols.len() != COLUMNS || cols[GROUP_COLUMNS - 1] == NO_VALUE || cols[COL_FORM] == NO_VALUE {
        return None;
    }
    Some(Pos {
        group: cols[..GROUP_COLUMNS].join(","),
        form: cols[COL_FORM],
        lexeme: cols[COL_LEXEME],
    })
}

/// 語彙が `*` の活用語の行と、「活用語 + 付属語」の複合の行について、辞書形を導く。`rows` は読みで整列済みでなくてもよい
pub fn derive(ids: &IdTable, rows: &[MozcRow]) -> (Lemmas, Vec<FormStat>) {
    let id_count = ids.len();
    let mut by_id: Vec<Vec<usize>> = vec![Vec::new(); id_count];
    for (i, row) in rows.iter().enumerate() {
        if row.left_id == row.right_id {
            by_id[usize::from(row.left_id)].push(i);
        }
    }

    // 活用の組 -> 基本形の ID（語彙を問わない）
    let mut base_ids: BTreeMap<String, Vec<u16>> = BTreeMap::new();
    let mut targets: Vec<(u16, String)> = Vec::new();
    for id in 0..id_count {
        let id = id as u16;
        let Some(pos) = parse(ids.name(id)) else {
            continue;
        };
        if pos.form == BASE_FORM {
            base_ids.entry(pos.group.clone()).or_default().push(id);
        }
        if pos.lexeme == NO_VALUE && pos.form != BASE_FORM {
            targets.push((id, pos.group));
        }
    }

    let mut lemmas = Lemmas {
        derived: vec![None; rows.len()],
        excluded_rows: 0,
    };
    for (id, members) in by_id.iter().enumerate() {
        let cols: Vec<&str> = ids.name(id as u16).splitn(COLUMNS, ',').collect();
        if cols.len() == COLUMNS
            && cols[GROUP_COLUMNS - 1] == NO_VALUE
            && cols[COL_FORM] != NO_VALUE
            && cols[COL_LEXEME] == NO_VALUE
        {
            lemmas.excluded_rows += members.len();
        }
    }
    let mut stats = Vec::new();
    // 基本形の行は、そのまま辞書形（語彙が `*` のとき）。lemma_of の (a) が表記を返すので、ここでは何もしない
    let mut base_cache: BTreeMap<&str, conj::BaseIndex<'_>> = BTreeMap::new();
    for (id, group) in &targets {
        let Some(bases) = base_ids.get(group) else {
            continue;
        };
        let base = base_cache.entry(group.as_str()).or_insert_with(|| {
            let mut words: HashMap<(&str, &str), i16> = HashMap::new();
            for &i in bases.iter().flat_map(|b| &by_id[usize::from(*b)]) {
                let cost = words
                    .entry((rows[i].reading.as_str(), rows[i].surface.as_str()))
                    .or_insert(rows[i].cost);
                *cost = (*cost).min(rows[i].cost);
            }
            conj::BaseIndex::with_costs(words)
        });
        let members = &by_id[usize::from(*id)];
        let forms: Vec<(&str, &str)> = members
            .iter()
            .map(|&i| (rows[i].reading.as_str(), rows[i].surface.as_str()))
            .collect();
        let conj_type = group.rsplit(',').next().unwrap_or_default();
        let pos = parse(ids.name(*id));
        let form = pos.as_ref().map_or("", |p| p.form);
        let godan = conj_type.starts_with(GODAN_PREFIX)
            && conj::godan_candidates(form, None, "", "").is_some();
        // 五段は語尾の表で作る。それ以外は投票で規則を導く
        let rules = if godan {
            conj::RuleSet::default()
        } else {
            conj::learn(base, &forms)
        };
        let nominal = godan_nominal_ending(conj_type);

        let mut stat = FormStat {
            id: *id,
            name: ids.name(*id).to_owned(),
            rows: members.len(),
            ..FormStat::default()
        };
        for &i in members {
            let row = &rows[i];
            let (candidates, strong): (Vec<(String, String)>, usize) = if godan {
                let all = conj::godan_candidates(form, nominal, &row.reading, &row.surface)
                    .unwrap_or_default();
                let n = all.len();
                (all, n)
            } else if conj_type == SURU_TYPE && conj::suru_dictionary_form(&row.surface).is_some() {
                (vec![(SURU.to_owned(), SURU.to_owned())], 1)
            } else if let Some((r, s)) = conj_type
                .starts_with(KURU_PREFIX)
                .then(|| conj::kuru_dictionary_form(&row.surface))
                .flatten()
            {
                (vec![(r.to_owned(), s.to_owned())], 1)
            } else if conj_type == SURU_TYPE {
                // 語幹が空になる形以外は、行が 1〜2 行しかなく規則を導けない
                (Vec::new(), 0)
            } else {
                rules.candidates_with_strength(&row.reading, &row.surface, STRONG_RULE_DIVISOR)
            };
            let Some(first) = candidates.first().cloned() else {
                stat.no_rule += 1;
                if stat.no_rule_examples.len() < MAX_MISS_EXAMPLES {
                    stat.no_rule_examples
                        .push((row.reading.clone(), row.surface.clone()));
                }
                continue;
            };
            // 実在する候補を残す。先頭（最多票の規則、五段は型の語尾）で実在すれば ok、ほかの候補で実在すれば rescued
            // （`五段動詞` のように語尾が一意に決まらない型）
            let mut existing: Vec<(usize, (String, String))> = candidates
                .into_iter()
                .enumerate()
                .filter(|(_, (r, s))| base.contains(r, s))
                .collect();
            // 複数の候補をコストで選ぶのは強い候補だけ。強い候補で実在するものが無ければ、弱い候補の先頭（rescued）
            if existing.iter().any(|(rank, _)| *rank < strong) {
                existing.retain(|(rank, _)| *rank < strong);
            } else {
                existing.truncate(1);
            }
            // 型の語尾が決まっている五段で、その語尾の候補が実在するなら、ほかの候補は見ない
            let typed = nominal.is_some() && existing.first().is_some_and(|(rank, _)| *rank == 0);
            let distinct = |existing: &[(usize, (String, String))]| {
                let mut surfaces: Vec<&str> =
                    existing.iter().map(|(_, (_, s))| s.as_str()).collect();
                surfaces.sort_unstable();
                surfaces.dedup();
                surfaces.len()
            };
            // 外す語尾が最短の候補どうしだけを比べる（`白っぺえ` は `白っぽい`。`白い` は外す語尾が長い）
            if !typed && distinct(&existing) > 1 {
                let removed =
                    |c: &(String, String)| conj::removed_chars(&row.reading, &row.surface, c);
                let shortest = existing.iter().map(|(_, c)| removed(c)).min().unwrap_or(0);
                existing.retain(|(_, c)| removed(c) == shortest);
            }
            if !typed && distinct(&existing) > 1 {
                // 実在する候補が複数ある（`分かっ` -> `分かる` と `分かつ`）。基本形の行のコストが最小のものを採る。
                // 差が小さいときは決められないので表記のまま
                stat.multi += 1;
                existing.sort_by_key(|(rank, (r, s))| (base.cost(r, s), *rank));
                let cost =
                    |(r, s): &(String, String)| i32::from(base.cost(r, s).unwrap_or(i16::MAX));
                // 差は、表記が違う最初の候補と比べる。同じ表記が続くとき、2 番目との差では別の表記との近さが分からない
                let best = &existing[0].1;
                if let Some((_, rival)) = existing.iter().find(|(_, (_, s))| *s != best.1) {
                    let gap = cost(rival) - cost(best);
                    stat.multi_gaps.push(gap);
                    if stat.multi_examples.len() < MAX_MISS_EXAMPLES {
                        stat.multi_examples.push((
                            row.reading.clone(),
                            row.surface.clone(),
                            format!("{} / {} gap={gap}", best.1, rival.1),
                        ));
                    }
                    if gap < MIN_COST_GAP {
                        stat.ambiguous += 1;
                        continue;
                    }
                }
            }
            match existing.into_iter().next() {
                Some((rank, (_, surface))) => {
                    if rank == 0 {
                        stat.ok += 1;
                    } else {
                        stat.rescued += 1;
                    }
                    lemmas.derived[i] = Some(surface);
                }
                None => {
                    stat.miss += 1;
                    if stat.miss_examples.len() < MAX_MISS_EXAMPLES {
                        stat.miss_examples.push((
                            row.reading.clone(),
                            row.surface.clone(),
                            first.1,
                        ));
                    }
                }
            }
        }
        stats.push(stat);
    }
    let compounds = compound::derive(ids, rows, |i| lemmas.get(ids, i, &rows[i]));
    for (i, lemma) in compounds {
        lemmas.derived[i] = Some(lemma);
    }
    (lemmas, stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(names: &[&str]) -> IdTable {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("id.def");
        let mut text = String::from("0 BOS/EOS,*,*,*,*,*,*\n");
        for (i, n) in names.iter().enumerate() {
            text.push_str(&format!("{} {n}\n", i + 1));
        }
        std::fs::write(&path, text).unwrap();
        IdTable::read(&path).unwrap()
    }

    fn row(reading: &str, id: u16, surface: &str) -> MozcRow {
        MozcRow {
            reading: reading.into(),
            left_id: id,
            right_id: id,
            cost: 0,
            surface: surface.into(),
        }
    }

    #[test]
    fn derives_dictionary_forms_and_keeps_misses_as_surface() {
        let table = ids(&[
            "動詞,自立,*,*,五段・カ行イ音便,基本形,*",
            "動詞,自立,*,*,五段・カ行イ音便,連用形,*",
            "動詞,自立,*,*,五段・カ行イ音便,連用形,行く",
        ]);
        let rows = vec![
            row("かく", 1, "書く"),
            row("きく", 1, "聞く"),
            row("あるく", 1, "歩く"),
            row("かき", 2, "書き"),
            row("きき", 2, "聞き"),
            row("あるき", 2, "歩き"),
            // 基本形の行に無い語は、規則で作れても採らない
            row("はしき", 2, "走き"),
            row("いき", 3, "行き"),
        ];
        let (lemmas, stats) = derive(&table, &rows);
        let lemma = |i: usize| lemmas.get(&table, i, &rows[i]);
        assert_eq!(lemma(3), "書く");
        assert_eq!(lemma(5), "歩く");
        assert_eq!(lemma(6), "走き");
        assert_eq!(lemma(4), "聞く");
        // 語彙のある ID は (a)
        assert_eq!(lemma(7), "行く");
        // 基本形の行は表記のまま
        assert_eq!(lemma(0), "書く");
        let renyou = stats.iter().find(|s| s.id == 2).unwrap();
        assert_eq!((renyou.rows, renyou.ok, renyou.miss), (4, 3, 1));
        assert_eq!(renyou.miss_examples[0].2, "走く");
    }

    #[test]
    fn compound_rows_with_different_ids_keep_the_surface() {
        let table = ids(&[
            "動詞,自立,*,*,一段,基本形,*",
            "動詞,自立,*,*,一段,連用形,*",
            "名詞,一般,*,*,*,*,*",
        ]);
        let mut compound = row("たべ", 2, "食べ");
        compound.right_id = 3;
        let rows = vec![row("たべる", 1, "食べる"), compound];
        let (lemmas, _) = derive(&table, &rows);
        assert_eq!(lemmas.get(&table, 1, &rows[1]), "食べ");
    }

    #[test]
    fn godan_suru_and_the_mixed_godan_type() {
        let table = ids(&[
            "動詞,自立,*,*,五段動詞,基本形,*",
            "動詞,自立,*,*,五段動詞,仮定形,*",
            "動詞,自立,*,*,五段動詞,連用タ接続,*",
            "動詞,自立,*,*,サ変・スル,基本形,*",
            "動詞,自立,*,*,サ変・スル,連用形,*",
        ]);
        let rows = vec![
            row("しぬ", 1, "死ぬ"),
            row("いいはなつ", 1, "言い放つ"),
            row("かく", 1, "書く"),
            row("する", 4, "する"),
            row("しね", 2, "死ね"),
            row("かけ", 2, "書け"),
            row("いいはなっ", 3, "言い放っ"),
            row("し", 5, "し"),
            row("しな", 2, "死な"),
        ];
        let (lemmas, stats) = derive(&table, &rows);
        let lemma = |i: usize| lemmas.get(&table, i, &rows[i]);
        assert_eq!(lemma(4), "死ぬ");
        assert_eq!(lemma(5), "書く");
        assert_eq!(lemma(6), "言い放つ");
        assert_eq!(lemma(7), "する");
        // 型の違う語尾の候補（死なす など）には落ちない
        assert_eq!(lemma(8), "死な");
        assert_eq!(stats.iter().find(|s| s.id == 3).unwrap().ok, 1);
    }

    #[test]
    fn several_existing_candidates_are_chosen_by_base_form_cost() {
        let table = ids(&[
            "動詞,自立,*,*,五段動詞,基本形,*",
            "動詞,自立,*,*,五段動詞,連用タ接続,*",
        ]);
        let mut cheap = row("わかる", 1, "分かる");
        cheap.cost = 2398;
        let mut dear = row("わかつ", 1, "分かつ");
        dear.cost = 5035;
        let rows = vec![cheap, dear, row("わかっ", 2, "分かっ")];
        let (lemmas, stats) = derive(&table, &rows);
        assert_eq!(lemmas.get(&table, 2, &rows[2]), "分かる");
        let stat = stats.iter().find(|s| s.id == 2).unwrap();
        assert_eq!((stat.multi, stat.multi_gaps.clone()), (1, vec![2637]));
    }

    /// 同じ表記の候補（読みの切り方が違うだけ）が先頭に 2 つ並んでも、3 つ目の別の表記との差で決める
    #[test]
    fn the_cost_gap_is_measured_against_a_different_surface() {
        let table = ids(&[
            "形容詞,自立,*,*,形容詞・アウオ段,基本形,*",
            "形容詞,自立,*,*,形容詞・アウオ段,連用テ接続,*",
        ]);
        let priced = |reading: &str, surface: &str, cost: i16| {
            let mut row = row(reading, 1, surface);
            row.cost = cost;
            row
        };
        // 語尾「く」を外して「い」「しい」「ぃい」のどれかを足す規則が、同じ票になる
        let lemma_with_rival_cost = |rival: i16| {
            let mut rows = Vec::new();
            for stem in ["あ", "か", "さ", "た"] {
                rows.push(priced(&format!("{stem}い"), &format!("{stem}イ"), 100));
                rows.push(priced(&format!("{stem}ぃ"), &format!("{stem}イ"), 200));
                rows.push(priced(&format!("{stem}う"), &format!("{stem}ウ"), rival));
                rows.push(row(&format!("{stem}く"), 2, &format!("{stem}ク")));
            }
            let (lemmas, _) = derive(&table, &rows);
            lemmas.get(&table, 3, &rows[3]).to_owned()
        };
        assert_eq!(lemma_with_rival_cost(500), "あク");
        assert_eq!(lemma_with_rival_cost(5000), "あイ");
    }

    #[test]
    fn ra_row_ta_form_is_not_i_and_cost_compares_only_the_shortest_removal() {
        let table = ids(&[
            "動詞,自立,*,*,五段動詞,基本形,*",
            "動詞,自立,*,*,五段動詞,連用タ接続,*",
            "形容詞,自立,*,*,形容詞・アウオ段,基本形,*",
            "形容詞,自立,*,*,形容詞・アウオ段,口語基本形,*",
        ]);
        let mut cheap_short = row("しろっぽい", 3, "白っぽい");
        cheap_short.cost = 6000;
        let mut cheap_long = row("しろい", 3, "白い");
        cheap_long.cost = 1000;
        let rows = vec![
            row("あおぐ", 1, "煽ぐ"),
            row("あおる", 1, "煽る"),
            row("あおい", 2, "煽い"),
            cheap_short,
            cheap_long,
            row("しろっぺえ", 4, "白っぺえ"),
        ];
        let (lemmas, _) = derive(&table, &rows);
        assert_eq!(lemmas.get(&table, 2, &rows[2]), "煽ぐ");
        // 白い のほうが安くても、外す語尾が長いので比べない
        assert_eq!(lemmas.get(&table, 5, &rows[5]), "白っぽい");
    }

    #[test]
    fn counts_rows_of_untyped_inflecting_ids_as_excluded() {
        let table = ids(&["形容詞,自立,*,*,*,文語基本形,*"]);
        let rows = vec![row("よろし", 1, "宜し")];
        let (lemmas, stats) = derive(&table, &rows);
        assert_eq!(lemmas.excluded_rows, 1);
        assert!(stats.is_empty());
        assert_eq!(lemmas.get(&table, 0, &rows[0]), "宜し");
    }

    /// 実物の検証。`IKARI_MOZC_RAW=<raw dir> cargo test -p ikari-dict-builder real_lemma -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn real_lemma_derivation_agrees_with_the_base_form_rows() {
        let Ok(raw) = std::env::var("IKARI_MOZC_RAW") else {
            panic!("set IKARI_MOZC_RAW");
        };
        let raw = std::path::Path::new(&raw);
        let table = IdTable::read(&raw.join("id.def")).unwrap();
        let classes: Vec<crate::mozc::lex::IdClass> = (0..table.len())
            .map(|id| crate::mozc::lex::IdClass::of(table.name(id as u16)))
            .collect();
        let lexicon = crate::mozc::lex::read_dictionaries(raw, &classes).unwrap();
        let started = std::time::Instant::now();
        let (lemmas, stats) = derive(&table, &lexicon.rows);
        println!("derive took {:?}", started.elapsed());
        let mut gaps: Vec<i32> = Vec::new();
        let (mut multi, mut ambiguous) = (0, 0);
        let (mut rows, mut ok) = (0, 0);
        for s in &stats {
            if s.rows == 0 {
                continue;
            }
            rows += s.rows;
            ok += s.ok + s.rescued + s.ambiguous;
            multi += s.multi;
            ambiguous += s.ambiguous;
            gaps.extend(&s.multi_gaps);
            if s.multi > 0 {
                println!("multi examples {} {:?}", s.name, s.multi_examples);
            }
            let note = format!("{:?} {:?}", s.miss_examples.first(), s.no_rule_examples);
            println!(
                "{:.2}% ok={} rescued={} ambiguous={} multi={} miss={} norule={} rows={} {} {}",
                100.0 * (s.ok + s.rescued + s.ambiguous) as f64 / s.rows as f64,
                s.ok,
                s.rescued,
                s.ambiguous,
                s.multi,
                s.miss,
                s.no_rule,
                s.rows,
                s.name,
                note
            );
        }
        // 偶然の一致で誤って辞書形にしていた行（1 票の規則、語幹が短い規則）は表記のまま
        for (i, row) in lexicon.rows.iter().enumerate() {
            if ["すんすん", "やぼう", "やぼぅ"].contains(&row.surface.as_str())
                && row.left_id == row.right_id
            {
                let lemma = lemmas.get(&table, i, row);
                assert!(
                    lemma == row.surface
                        || lemma == table.inflected_lexeme(row.left_id).unwrap_or(""),
                    "{} -> {lemma}",
                    row.surface
                );
            }
        }
        gaps.sort_unstable();
        let below = |limit: i32| gaps.iter().filter(|g| **g < limit).count();
        println!(
            "multi={multi} ambiguous={ambiguous} gaps<1={} <100={} <300={} <500={} <1000={} <2000={} all={}",
            below(1),
            below(100),
            below(300),
            below(500),
            below(1000),
            below(2000),
            gaps.len()
        );
        println!("excluded (conj type *) rows={}", lemmas.excluded_rows);
        let compounds: Vec<(&str, &str)> = lexicon
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.left_id != row.right_id)
            .map(|(i, row)| (row.surface.as_str(), lemmas.get(&table, i, row)))
            .filter(|(surface, lemma)| surface != lemma)
            .collect();
        println!("compound rows with a derived lemma={}", compounds.len());
        assert!(compounds.contains(&("聞こう", "聞く")));
        println!(
            "TOTAL ok={ok} rows={rows} {:.2}%",
            100.0 * ok as f64 / rows as f64
        );
        // 率は「作った辞書形が基本形の行に実在する割合」で、正解率ではない（実在しても別の語の形のことがある）
        assert!(ok * 100 >= rows * 99, "agreement fell below 99%");
    }
}
