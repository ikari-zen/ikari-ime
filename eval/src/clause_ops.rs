//! 「〜て＋補助の語」の区切りの測定（ADR 0096 §6、`ikari-eval clause-ops`）。
//!
//! 読みごとに、実際の 1 位に対する誤りの型（1 位のまま、先頭だけ、末尾だけ、2 か所）の目標を作り、
//! 今の Space と ADR 0096 の Space（全体の一覧あり、文節だけ）で、目標に届くまでの打鍵・見える候補・
//! 直す範囲のはみ出しを数える。集計は `clause_report`。
//!
//! 画面のモデル: 窓は最初 3 行、その先へ進むと 9 件のページに広がる（ADR 0014）。新しい Space では 0 番の行を抜く。
//! 数字キーは見えている行だけに効く。「見る量」は、キーを押して新しく見えた行だけを足す。
//! 最短経路は (打鍵数, 行数, 文字数) の辞書順で最小のもの。
//!
//! 区切りの規則は変えない。測るのは、そのビルドの区切り。前後の比較は、変更の前と後のコミットで流す。

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ops::Range;

use ikari_core::{Context, Converter};

use crate::clause_report::{GOAL_TYPES, GOAL_UNCHANGED, Row, UI_NEW, UI_NEW_CLAUSE_ONLY, UI_NOW};
use crate::ops::{OpsCase, OpsConfig, Simulator, decompose};
use crate::segment_engine::{CoreSegmentEngine, SegmentEngine};

const FIRST_ROWS: usize = 3;
const PAGE: usize = 9;
const MAX_RANK: usize = 50;
const MAX_KEYS: usize = 60;
const MAX_KEYS_RESIZE: usize = 16;
const MAX_STATES: usize = 400_000;
/// エンジンの `CONFIDENT_GAP_WITHOUT_LM`
const CONFIDENT_GAP: i32 = 5000;
/// 評価セットの列の数（id kind aux context reading expected units alts）
const SET_COLUMNS: usize = 8;
/// 単位と、単位ごとの表記の区切り
const UNIT_SEP: char = '|';
const ALT_SEP: char = ',';
/// 測定者の線引き: これらの補助の語を変える目標は実用（ほしい→欲しい、よい→良い、ください→下さい）。
/// ほかの補助の語（いる→居る、おく→置く、ない→無い など）を漢字に変える目標は実用としない
const PRACTICAL_AUX: [&str; 5] = ["ほしい", "よい", "いい", "ください", "くださる"];
/// 補助の語は、「て」で終わる単位のあとの単位
const TE: char = 'て';

/// (画面の規則の名前, 0 番の行を載せない, 全体の一覧（↓）を使わない)
const UI_MODES: [(&str, bool, bool); 3] = [
    (UI_NOW, false, false),
    (UI_NEW, true, false),
    (UI_NEW_CLAUSE_ONLY, true, true),
];

struct Case {
    id: String,
    kind: String,
    aux: String,
    context: String,
    reading: String,
    expected: String,
    units: Vec<String>,
    alts: Vec<Vec<String>>,
}

impl Case {
    /// 単位 `i` は補助の語か（直前の単位が「て」で終わる）
    fn is_aux_unit(&self, i: usize) -> bool {
        i > 0 && self.units[i - 1].ends_with(TE)
    }

    /// 単位 `i` を別の表記にすることに、実用の意味があるか
    fn is_practical_unit(&self, i: usize) -> bool {
        self.alts[i].len() > 1
            && (PRACTICAL_AUX.contains(&self.units[i].as_str()) || !self.is_aux_unit(i))
    }

    /// 単位の終わりの文字位置（最後の単位を除く）。切れ方の一貫性に使う
    fn unit_ends(&self) -> Vec<usize> {
        let mut p = 0;
        let mut out: Vec<usize> = self
            .units
            .iter()
            .map(|u| {
                p += u.chars().count();
                p
            })
            .collect();
        out.pop();
        out
    }

    /// 単位ごとの開始位置
    fn unit_starts(&self) -> Vec<usize> {
        let mut p = 0;
        self.units
            .iter()
            .map(|u| {
                let s = p;
                p += u.chars().count();
                s
            })
            .collect()
    }
}

fn load(tsv: &str) -> Result<Vec<Case>, String> {
    let mut out = Vec::new();
    let lines = tsv
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty());
    for line in lines.skip(1) {
        let c: Vec<&str> = line.split('\t').collect();
        if c.len() != SET_COLUMNS {
            return Err(format!("列が {SET_COLUMNS} 個ではない: {line}"));
        }
        let units: Vec<String> = c[6].split(UNIT_SEP).map(str::to_owned).collect();
        let alts: Vec<Vec<String>> = c[7]
            .split(UNIT_SEP)
            .map(|a| a.split(ALT_SEP).map(str::to_owned).collect())
            .collect();
        if units.len() != alts.len() {
            return Err(format!("units と alts の数が違う: {line}"));
        }
        if units.concat() != c[4] {
            return Err(format!("units をつなぐと reading にならない: {line}"));
        }
        out.push(Case {
            id: c[0].into(),
            kind: c[1].into(),
            aux: c[2].into(),
            context: c[3].into(),
            reading: c[4].into(),
            expected: c[5].into(),
            units,
            alts,
        });
    }
    Ok(out)
}

/// 読みごとの、単位の終わりの位置（集計の一貫性に使う）
pub fn unit_ends(tsv: &str) -> Result<BTreeMap<String, Vec<usize>>, String> {
    Ok(load(tsv)?
        .into_iter()
        .map(|c| (c.id.clone(), c.unit_ends()))
        .collect())
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Mode {
    /// 1 回目の Space のあと、窓なし
    First,
    /// 読み全体の一覧
    Whole,
    /// 文節のモード
    Seg,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct State {
    layout: Vec<usize>,
    mode: Mode,
    focus: usize,
    sel: Vec<usize>,
    wsel: usize,
    expanded: bool,
}

type Cost = (usize, usize, usize);

struct Found {
    cost: Cost,
    path: String,
}

struct Search<'s, 'a, E: SegmentEngine> {
    sim: &'s mut Simulator<'a, E>,
    whole: Vec<String>,
    goal: String,
    /// 0 番の行を載せない（ADR 0096）
    skip_first: bool,
    resize: bool,
    /// 全体の一覧（↓）を使わない。「新(文節)」の列
    no_whole: bool,
}

impl<E: SegmentEngine> Search<'_, '_, E> {
    fn window(&self, len: usize, sel: usize, expanded: bool) -> Range<usize> {
        let mut start = sel / PAGE * PAGE;
        let mut end = (start + PAGE).min(len);
        if start == 0 {
            start = usize::from(self.skip_first).min(len);
            if !expanded && sel < start + FIRST_ROWS {
                end = end.min(start + FIRST_ROWS);
            }
        }
        start..end
    }

    fn list(&mut self, st: &State) -> Vec<String> {
        match st.mode {
            Mode::Seg => self.sim.list(&st.layout, st.focus).to_vec(),
            _ => self.whole.clone(),
        }
    }

    /// 選ぶ意味がある表記か（目標の一部になる）
    fn useful(&self, surface: &str) -> bool {
        self.goal.contains(surface)
    }

    fn cur(&self, st: &State) -> usize {
        if st.mode == Mode::Seg {
            st.sel[st.focus]
        } else {
            st.wsel
        }
    }

    fn visible(&mut self, st: &State) -> Range<usize> {
        if st.mode == Mode::First {
            return 0..0;
        }
        let len = self.list(st).len();
        self.window(len, self.cur(st), st.expanded)
    }

    fn surface(&mut self, st: &State) -> Option<String> {
        if st.mode != Mode::Seg {
            return self.whole.get(st.wsel).cloned();
        }
        let mut out = String::new();
        for (seg, &s) in st.sel.iter().enumerate() {
            out.push_str(self.sim.list(&st.layout, seg).get(s)?);
        }
        Some(out)
    }

    /// `to` で新しく見えた行の数と文字数
    fn seen(&mut self, from: Option<&State>, to: &State) -> (usize, usize) {
        let new = self.visible(to);
        let old = match from {
            Some(f) if f.mode == to.mode && f.focus == to.focus && f.layout == to.layout => {
                self.visible(f)
            }
            _ => 0..0,
        };
        let list = self.list(to);
        new.filter(|i| !old.contains(i))
            .fold((0, 0), |(r, c), i| (r + 1, c + list[i].chars().count()))
    }

    fn run(&mut self, start: Vec<usize>, hidden: bool, limit: usize) -> Option<Found> {
        let n = start.len() + 1;
        let first = State {
            sel: vec![0; n],
            layout: start,
            mode: if hidden { Mode::First } else { Mode::Whole },
            focus: 0,
            wsel: 0,
            expanded: false,
        };
        let (r, c) = self.seen(None, &first);
        let mut frontier: BTreeMap<Cost, Vec<(State, String)>> = BTreeMap::new();
        frontier.insert((1, r, c), vec![(first, "Space".into())]);
        let mut done: HashSet<State> = HashSet::new();
        let mut best: Option<Found> = None;
        while let Some((cost, bucket)) = frontier.pop_first() {
            if cost.0 >= limit || best.as_ref().is_some_and(|b| cost.0 + 1 > b.cost.0) {
                break;
            }
            for (st, path) in bucket {
                if !done.insert(st.clone()) {
                    continue;
                }
                if done.len() > MAX_STATES {
                    return best;
                }
                let mut finish = |key: &str| {
                    let found = (cost.0 + 1, cost.1, cost.2);
                    if best.as_ref().is_none_or(|b| found < b.cost) {
                        best = Some(Found {
                            cost: found,
                            path: format!("{path} {key}"),
                        });
                    }
                };
                if self.surface(&st).as_ref() == Some(&self.goal) {
                    finish("Enter");
                }
                for (key, next, commit) in self.next(&st) {
                    if commit {
                        if self.surface(&next).as_ref() == Some(&self.goal) {
                            finish(&key);
                        }
                        continue;
                    }
                    let (r, c) = self.seen(Some(&st), &next);
                    frontier
                        .entry((cost.0 + 1, cost.1 + r, cost.2 + c))
                        .or_default()
                        .push((next, format!("{path} {key}")));
                }
            }
        }
        best
    }

    /// (キー, 次の状態, そのキーで確定するか)
    fn next(&mut self, st: &State) -> Vec<(String, State, bool)> {
        let mut out = Vec::new();
        let n = st.sel.len();
        let mut add = |k: &str, s: State, c: bool| out.push((k.to_owned(), s, c));
        // Space と ↓
        let list = self.list(st);
        let cur = self.cur(st);
        if st.mode == Mode::First {
            let mut s = st.clone();
            if n > 1 && self.skip_first {
                s.mode = Mode::Seg;
                s.sel[0] = usize::from(self.sim.list(&st.layout, 0).len() > 1);
            } else {
                s.mode = Mode::Whole;
                s.wsel = usize::from(list.len() > 1);
            }
            add("Space", s, false);
            if !(self.no_whole && n > 1) {
                add(
                    "↓",
                    State {
                        mode: Mode::Whole,
                        ..st.clone()
                    },
                    false,
                );
            }
        } else {
            let win = self.window(list.len(), cur, st.expanded);
            if list.iter().skip(cur + 1).any(|s| self.useful(s)) {
                let mut s = st.clone();
                if s.mode == Mode::Seg {
                    s.sel[s.focus] += 1;
                } else {
                    s.wsel += 1;
                }
                s.expanded |= cur + 1 >= win.end;
                add("Space", s, false);
            }
            for (d, idx) in win.enumerate() {
                if !self.useful(&list[idx]) {
                    continue;
                }
                let mut s = st.clone();
                if s.mode == Mode::Seg {
                    s.sel[s.focus] = idx;
                    if n > 1 && s.focus + 1 < n {
                        s.focus += 1;
                        s.expanded = false;
                    }
                } else {
                    s.wsel = idx;
                }
                add(&(d + 1).to_string(), s, st.mode == Mode::Whole || n == 1);
            }
        }
        // ←/→（全体の候補からは、文節の最初のページの組み合わせで作れるときだけ入る）
        if n > 1 {
            if st.mode == Mode::Seg {
                for (key, focus) in [("←", st.focus.wrapping_sub(1)), ("→", st.focus + 1)] {
                    if focus < n {
                        add(
                            key,
                            State {
                                focus,
                                expanded: false,
                                ..st.clone()
                            },
                            false,
                        );
                    }
                }
            } else {
                let pages: Vec<Vec<String>> = (0..n)
                    .map(|i| {
                        self.sim
                            .list(&st.layout, i)
                            .iter()
                            .take(PAGE)
                            .cloned()
                            .collect()
                    })
                    .collect();
                if let Some(sel) = decompose(&pages, &self.whole[st.wsel]) {
                    for (key, focus) in [("←", 0), ("→", 1)] {
                        let s = State {
                            mode: Mode::Seg,
                            focus,
                            sel: sel.clone(),
                            wsel: 0,
                            expanded: false,
                            layout: st.layout.clone(),
                        };
                        add(key, s, false);
                    }
                }
            }
        }
        if self.resize {
            for (key, delta) in [("Shift+←", -1), ("Shift+→", 1)] {
                let focus = if st.mode == Mode::Seg { st.focus } else { 0 };
                if let Some(layout) = self.sim.resized(&st.layout, focus, delta) {
                    let m = layout.len() + 1;
                    let mut sel = st.sel[..focus].to_vec();
                    sel.resize(m, 0);
                    add(
                        key,
                        State {
                            layout,
                            mode: Mode::Seg,
                            focus,
                            sel,
                            wsel: 0,
                            expanded: false,
                        },
                        false,
                    );
                }
            }
        }
        out
    }
}

/// 実際の 1 位の語を、評価セットの単位に割る。境目が合わなければ None
fn split_top(case: &Case, words: &[(String, String)]) -> Option<Vec<String>> {
    let mut it = words.iter();
    let mut tops = Vec::new();
    for unit in &case.units {
        let (mut reading, mut surface) = (String::new(), String::new());
        while reading.chars().count() < unit.chars().count() {
            let (r, s) = it.next()?;
            reading.push_str(r);
            surface.push_str(s);
        }
        if &reading != unit {
            return None;
        }
        tops.push(surface);
    }
    Some(tops)
}

/// 全読み・全目標・全画面の規則の結果の行を返す
pub fn measure(converter: &Converter, tsv: &str) -> Result<Vec<Row>, String> {
    let engine = CoreSegmentEngine::new(converter, None);
    let cfg = OpsConfig {
        max_rank: MAX_RANK,
        ..OpsConfig::default()
    };
    let mut rows = Vec::new();
    for case in load(tsv)? {
        let ctx = Context::new().with_left_text(&case.context);
        let mut conv = converter.convert(&case.reading, &ctx);
        let _ = conv.page(0);
        let generated = conv.generated();
        let Some(top) = generated.first() else {
            eprintln!("{}: SKIP 候補がない", case.id);
            continue;
        };
        let confident = generated
            .get(1)
            .is_none_or(|s| s.score.saturating_sub(top.score) >= CONFIDENT_GAP);
        let words: Vec<(String, String)> = top
            .segments
            .iter()
            .map(|s| (s.reading.clone(), s.surface.clone()))
            .collect();
        let Some(tops) = split_top(&case, &words) else {
            eprintln!("{}: SKIP 1 位の語の境目が単位と合わない", case.id);
            continue;
        };
        let editable: Vec<usize> = (0..case.units.len())
            .filter(|&i| case.alts[i].len() > 1)
            .collect();
        let (Some(&h), Some(&t)) = (editable.first(), editable.last()) else {
            eprintln!("{}: SKIP 別の表記を持つ単位がない", case.id);
            continue;
        };
        let mut goals: Vec<(&str, Vec<usize>)> =
            vec![(GOAL_TYPES[0], vec![]), (GOAL_TYPES[1], vec![h])];
        if h != t {
            goals.push((GOAL_TYPES[2], vec![t]));
            goals.push((GOAL_TYPES[3], vec![h, t]));
        }
        let unit_start = case.unit_starts();
        for (goal_type, changed) in &goals {
            let mut parts = tops.clone();
            for &i in changed {
                let Some(other) = case.alts[i].iter().find(|a| **a != tops[i]) else {
                    return Err(format!("{}: 単位 {i} に 1 位と違う表記がない", case.id));
                };
                parts[i] = other.clone();
            }
            let goal = parts.concat();
            let ops_case = OpsCase {
                id: case.id.clone(),
                kind: case.kind.clone(),
                split: None,
                context: case.context.clone(),
                reading: case.reading.clone(),
                goals: vec![goal.clone()],
            };
            let Some((mut sim, start)) = Simulator::new(&engine, &ops_case, &cfg) else {
                return Err(format!("{}: セッションを開けない", case.id));
            };
            let n = start.len() + 1;
            let whole = engine.whole_surfaces(
                &mut sim.nodes.get_mut(&start).ok_or("start layout")?.session,
                MAX_RANK,
            );
            let lists: Vec<Vec<String>> = (0..n).map(|i| sim.list(&start, i).to_vec()).collect();
            let page1: Vec<Vec<String>> = lists
                .iter()
                .map(|l| l.iter().take(PAGE).cloned().collect())
                .collect();
            let rank = whole.iter().position(|s| *s == goal);
            let reach = rank.is_some() || decompose(&lists, &goal).is_some();
            let reach_page1 = rank.is_some_and(|r| r < PAGE) || decompose(&page1, &goal).is_some();
            // 文節の範囲（読みの文字位置）
            let len = case.reading.chars().count();
            let mut cuts = vec![0];
            cuts.extend(&start);
            cuts.push(len);
            let clause_of = |pos: usize| (0..n).find(|&c| cuts[c + 1] > pos).unwrap_or(n - 1);
            let touched: BTreeSet<usize> = changed
                .iter()
                .flat_map(|&u| {
                    let a = unit_start[u];
                    let b = a + case.units[u].chars().count() - 1;
                    clause_of(a)..=clause_of(b)
                })
                .collect();
            let focus_len: usize = touched.iter().map(|&c| cuts[c + 1] - cuts[c]).sum();
            let part_len: usize = changed.iter().map(|&u| case.units[u].chars().count()).sum();
            // 実用の別表記を持つ単位が 1 つも始まらない文節の数
            let useful_clauses: BTreeSet<usize> = (0..case.units.len())
                .filter(|&i| case.is_practical_unit(i))
                .map(|i| clause_of(unit_start[i]))
                .collect();
            let layout: Vec<String> = (0..n)
                .map(|c| {
                    case.reading
                        .chars()
                        .skip(cuts[c])
                        .take(cuts[c + 1] - cuts[c])
                        .collect()
                })
                .collect();
            let practical = changed.iter().all(|&i| case.is_practical_unit(i));
            for (ui, skip_first, no_whole) in UI_MODES {
                let hidden = skip_first || (n == 1 && confident);
                let mut s = Search {
                    sim: &mut sim,
                    whole: whole.clone(),
                    goal: goal.clone(),
                    skip_first,
                    resize: !reach,
                    no_whole,
                };
                let found = s.run(
                    start.clone(),
                    hidden,
                    if reach { MAX_KEYS } else { MAX_KEYS_RESIZE },
                );
                let (keys, r, c, path) = match found {
                    Some(f) => (Some(f.cost.0), f.cost.1, f.cost.2, f.path),
                    None => (None, 0, 0, "-".to_owned()),
                };
                rows.push(Row {
                    ui: ui.into(),
                    id: case.id.clone(),
                    kind: case.kind.clone(),
                    aux: case.aux.clone(),
                    goal_type: (*goal_type).into(),
                    practical: *goal_type == GOAL_UNCHANGED || practical,
                    goal: goal.clone(),
                    reach,
                    reach_page1,
                    keys,
                    rows: r,
                    chars: c,
                    overhang: focus_len as i64 - part_len as i64,
                    moves: touched.last().copied().unwrap_or(0),
                    layout: layout.join("|"),
                    clauses: n,
                    useless: n - useful_clauses.len(),
                    top_is_expected: top.surface == case.expected,
                    path,
                });
            }
        }
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SET: &str = "# c\nid\tkind\taux\tcontext\treading\texpected\tunits\talts\n\
te-05\t動詞\tいる\t\tかいている\t書いている\tかいて|いる\t書いて,描いて|いる,居る\n\
te-34\t文\t文\t\tほうこくしておいてください\t報告しておいてください\tほうこく|して|おいて|ください\t報告|して|おいて,置いて|ください,下さい\n";

    #[test]
    fn load_reads_units_and_alts() {
        let cases = load(SET).unwrap();
        assert_eq!(cases.len(), 2);
        assert_eq!(cases[0].units, ["かいて", "いる"]);
        assert_eq!(cases[0].alts[1], ["いる", "居る"]);
    }

    #[test]
    fn load_rejects_a_set_whose_units_do_not_make_the_reading() {
        let bad = SET.replace("かいて|いる\t", "かいで|いる\t");
        assert!(load(&bad).is_err());
    }

    #[test]
    fn load_rejects_a_wrong_column_count() {
        assert!(load("id\tkind\nte\t動詞\n# x\n").is_err());
    }

    #[test]
    fn aux_verbs_are_not_practical_but_adjective_aux_are() {
        let cases = load(SET).unwrap();
        // かいて（先頭）は実用、いる（補助動詞）は実用でない
        assert!(cases[0].is_practical_unit(0));
        assert!(!cases[0].is_practical_unit(1));
        // おいて（補助動詞）は実用でない、ください（USE）は実用
        assert!(!cases[1].is_practical_unit(2));
        assert!(cases[1].is_practical_unit(3));
        // 別表記が 1 つしかない単位は実用の対象でない
        assert!(!cases[1].is_practical_unit(0));
    }

    #[test]
    fn unit_ends_exclude_the_last_unit() {
        let cases = load(SET).unwrap();
        assert_eq!(cases[1].unit_ends(), [4, 6, 9]);
        assert_eq!(cases[1].unit_starts(), [0, 4, 6, 9]);
    }

    #[test]
    fn split_top_matches_words_to_units() {
        let cases = load(SET).unwrap();
        let words = [
            ("かい".to_owned(), "書".to_owned()),
            ("て".into(), "て".into()),
            ("いる".into(), "いる".into()),
        ];
        assert_eq!(split_top(&cases[0], &words).unwrap(), ["書て", "いる"]);
        // 語が単位をまたぐときは割れない
        let bad = [
            ("かいてい".to_owned(), "x".to_owned()),
            ("る".into(), "る".into()),
        ];
        assert!(split_top(&cases[0], &bad).is_none());
    }
}
