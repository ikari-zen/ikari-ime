//! `clause-ops` の結果の行（1 目標 1 行）と、ADR 0096 §6.1 の指標の集計。
//!
//! 集計は純粋な関数にして、`clause_ops`（エンジンを動かす側）から切り離す。
//! 前後の比較は、変更の前の行を `--rows-out` で保存し、後で `--baseline` に渡して行う（ADR 0096 §6.4 の 2）。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

/// 画面の規則（`clause_ops` の `UI_MODES` と同じ並び）
pub const UI_NOW: &str = "今";
pub const UI_NEW: &str = "新";
pub const UI_NEW_CLAUSE_ONLY: &str = "新(文節)";
pub const UIS: [&str; 3] = [UI_NOW, UI_NEW, UI_NEW_CLAUSE_ONLY];

/// 誤りの型（評価のときに、実際の 1 位に対して作る目標）
pub const GOAL_TYPES: [&str; 4] = ["1位のまま", "先頭だけ", "末尾だけ", "2か所"];
pub const GOAL_UNCHANGED: &str = GOAL_TYPES[0];

/// 読みの型（`te-aux.tsv` の kind と補助の語から決める）
pub const KIND_VERB: &str = "動詞";
pub const KIND_SAHEN: &str = "サ変";
pub const KIND_LONG: &str = "文";
/// 補助の形容詞（これ以外の動詞の補助は「補助動詞」）
const ADJECTIVE_AUX: [&str; 4] = ["ほしい", "よい", "いい", "ない"];

const COLUMNS: usize = 19;

/// 1 目標・1 つの画面の規則での結果
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub ui: String,
    pub id: String,
    pub kind: String,
    pub aux: String,
    pub goal_type: String,
    /// 実用の目標か（補助動詞と「ない」を漢字に変える目標ではない）
    pub practical: bool,
    pub goal: String,
    /// 区切り直しなしで届くか
    pub reach: bool,
    /// 1 ページ目（全体の一覧か各文節の一覧の 9 位まで）だけで届くか
    pub reach_page1: bool,
    /// 最短の打鍵数。区切り直しを使っても見つからなければ None
    pub keys: Option<usize>,
    /// 最短経路で新しく見えた行数と字数
    pub rows: usize,
    pub chars: usize,
    /// 直す文節の長さ − 変えたい部分の長さ（かなの字数）
    pub overhang: i64,
    /// 直す最後の文節の位置（→ の回数）
    pub moves: usize,
    /// 文節の区切り（`|` 区切りの読み）
    pub layout: String,
    pub clauses: usize,
    /// 実用の別表記がない文節の数
    pub useless: usize,
    pub top_is_expected: bool,
    pub path: String,
}

impl Row {
    pub const HEADER: &'static str = "ui\tid\tkind\taux\tgoal_type\tpractical\tgoal\treach\treach_page1\tkeys\trows\tchars\toverhang\tmoves\tlayout\tclauses\tuseless\ttop_is_expected\tpath";

    pub fn to_tsv(&self) -> String {
        let keys = self.keys.map_or("-".to_owned(), |k| k.to_string());
        let flag = |b: bool| u8::from(b);
        format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{keys}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            self.ui,
            self.id,
            self.kind,
            self.aux,
            self.goal_type,
            flag(self.practical),
            self.goal,
            flag(self.reach),
            flag(self.reach_page1),
            self.rows,
            self.chars,
            self.overhang,
            self.moves,
            self.layout,
            self.clauses,
            self.useless,
            flag(self.top_is_expected),
            self.path,
        )
    }

    fn from_tsv(line: &str) -> Result<Row, String> {
        let c: Vec<&str> = line.splitn(COLUMNS, '\t').collect();
        if c.len() < COLUMNS {
            return Err(format!("列が足りない（{} < {COLUMNS}）: {line}", c.len()));
        }
        let num = |i: usize| -> Result<usize, String> {
            c[i].parse::<usize>()
                .map_err(|e| format!("列 {i} が数でない（{}）: {e}", c[i]))
        };
        Ok(Row {
            ui: c[0].into(),
            id: c[1].into(),
            kind: c[2].into(),
            aux: c[3].into(),
            goal_type: c[4].into(),
            practical: c[5] == "1",
            goal: c[6].into(),
            reach: c[7] == "1",
            reach_page1: c[8] == "1",
            keys: if c[9] == "-" { None } else { Some(num(9)?) },
            rows: num(10)?,
            chars: num(11)?,
            overhang: c[12]
                .parse()
                .map_err(|e| format!("overhang（{}）: {e}", c[12]))?,
            moves: num(13)?,
            layout: c[14].into(),
            clauses: num(15)?,
            useless: num(16)?,
            top_is_expected: c[17] == "1",
            path: c[18].into(),
        })
    }

    /// 打鍵数を数えた（届いた）目標か
    fn reached(&self) -> bool {
        self.reach && self.keys.is_some()
    }
}

pub fn rows_to_tsv(rows: &[Row]) -> String {
    let mut out = format!("{}\n", Row::HEADER);
    for r in rows {
        out.push_str(&r.to_tsv());
        out.push('\n');
    }
    out
}

pub fn rows_from_tsv(text: &str) -> Result<Vec<Row>, String> {
    text.lines()
        .skip(1)
        .filter(|l| !l.trim().is_empty())
        .map(Row::from_tsv)
        .collect()
}

fn mean(xs: &[f64]) -> f64 {
    if xs.is_empty() {
        f64::NAN
    } else {
        xs.iter().sum::<f64>() / xs.len() as f64
    }
}

fn median(xs: &[usize]) -> f64 {
    if xs.is_empty() {
        return f64::NAN;
    }
    let mut v = xs.to_vec();
    v.sort_unstable();
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2] as f64
    } else {
        (v[n / 2 - 1] + v[n / 2]) as f64 / 2.0
    }
}

fn of_ui<'a>(rows: &'a [Row], ui: &str) -> Vec<&'a Row> {
    rows.iter().filter(|r| r.ui == ui).collect()
}

/// 読みの型のグループ名（型別の表）
fn group_of(r: &Row) -> &'static str {
    match r.kind.as_str() {
        KIND_VERB if ADJECTIVE_AUX.contains(&r.aux.as_str()) => "動詞＋形容詞の補助",
        KIND_VERB => "動詞＋補助動詞",
        KIND_SAHEN => "サ変＋して＋補助",
        _ => "長い読み",
    }
}
const GROUPS: [&str; 4] = [
    "動詞＋形容詞の補助",
    "動詞＋補助動詞",
    "サ変＋して＋補助",
    "長い読み",
];

fn render_effect_table(out: &mut String, title: &str, rows: &[Row], filter: impl Fn(&Row) -> bool) {
    let _ = writeln!(out, "\n### {title}");
    out.push_str("| Space | 1.届く | 1.1ページ目 | 2.行/字 | 3.はみ出し | 4.→の平均 | 副.打鍵 中央/平均/最大 |\n|---|---|---|---|---|---|---|\n");
    for ui in UIS {
        let g: Vec<&Row> = of_ui(rows, ui)
            .into_iter()
            .filter(|r| r.goal_type != GOAL_UNCHANGED && filter(r))
            .collect();
        let ok: Vec<&&Row> = g.iter().filter(|r| r.reached()).collect();
        let keys: Vec<usize> = ok.iter().filter_map(|r| r.keys).collect();
        let f = |xs: Vec<f64>| mean(&xs);
        let _ = writeln!(
            out,
            "| {ui} | {}/{} | {}/{} | {:.1} / {:.1} | {:.2} | {:.2} | {} / {:.2} / {} |",
            g.iter().filter(|r| r.reach).count(),
            g.len(),
            g.iter().filter(|r| r.reach_page1).count(),
            g.len(),
            f(ok.iter().map(|r| r.rows as f64).collect()),
            f(ok.iter().map(|r| r.chars as f64).collect()),
            f(g.iter().map(|r| r.overhang as f64).collect()),
            f(g.iter().map(|r| r.moves as f64).collect()),
            median(&keys),
            f(keys.iter().map(|&k| k as f64).collect()),
            keys.iter().max().copied().unwrap_or(0),
        );
    }
}

/// 切れ方の組（単位の境目ごとに切れたか）の、いちばん多い組の数 / 全体（kind ごと）。
/// `unit_ends` は読みごとの、単位の終わりの文字位置（最後を除く）
fn render_clause_table(out: &mut String, rows: &[Row], unit_ends: &BTreeMap<String, Vec<usize>>) {
    let _ = writeln!(
        out,
        "\n### 文節の数、実用の別表記がない文節、切れ方の一貫性（新、1 位のまま）"
    );
    out.push_str("| 文節の数/読み | 実用の別表記がない文節 | 一貫性（動詞） | 一貫性（サ変） |\n|---|---|---|---|\n");
    let one: Vec<&Row> = of_ui(rows, UI_NEW)
        .into_iter()
        .filter(|r| r.goal_type == GOAL_UNCHANGED)
        .collect();
    let total: usize = one.iter().map(|r| r.clauses).sum();
    let useless: usize = one.iter().map(|r| r.useless).sum();
    let consistency = |kind: &str| -> String {
        let mut count: BTreeMap<Vec<bool>, usize> = BTreeMap::new();
        for r in one.iter().filter(|r| r.kind == kind) {
            let Some(ends) = unit_ends.get(&r.id) else {
                continue;
            };
            let mut cuts = BTreeSet::new();
            let mut p = 0;
            for c in r.layout.split('|') {
                p += c.chars().count();
                cuts.insert(p);
            }
            *count
                .entry(ends.iter().map(|e| cuts.contains(e)).collect())
                .or_default() += 1;
        }
        let all: usize = count.values().sum();
        format!("{}/{all}", count.values().max().copied().unwrap_or(0))
    };
    let _ = writeln!(
        out,
        "| {:.2} | {useless}/{total} ({:.0}%) | {} | {} |",
        total as f64 / one.len().max(1) as f64,
        100.0 * useless as f64 / total.max(1) as f64,
        consistency(KIND_VERB),
        consistency(KIND_SAHEN),
    );
}

fn render_by_goal_type(out: &mut String, rows: &[Row]) {
    let _ = writeln!(
        out,
        "\n### 誤りの型ごとの打鍵 中央/最大（実用の目標、届くものだけ）"
    );
    out.push_str("| Space | 1位のまま | 先頭だけ | 末尾だけ | 2か所 |\n|---|---|---|---|---|\n");
    for ui in UIS {
        let cells: Vec<String> = GOAL_TYPES
            .iter()
            .map(|t| {
                let k: Vec<usize> = of_ui(rows, ui)
                    .into_iter()
                    .filter(|r| r.goal_type == *t && r.practical && r.reached())
                    .filter_map(|r| r.keys)
                    .collect();
                format!("{} / {}", median(&k), k.iter().max().copied().unwrap_or(0))
            })
            .collect();
        let _ = writeln!(out, "| {ui} | {} |", cells.join(" | "));
    }
}

fn render_by_group(out: &mut String, rows: &[Row]) {
    let _ = writeln!(
        out,
        "\n### 型別（新、実用の目標）: 打鍵の平均 / 字 / はみ出し"
    );
    out.push_str("| 型 | 目標数 | 打鍵の平均 / 字 / はみ出し |\n|---|---|---|\n");
    for name in GROUPS {
        let g: Vec<&Row> = of_ui(rows, UI_NEW)
            .into_iter()
            .filter(|r| r.goal_type != GOAL_UNCHANGED && r.practical && group_of(r) == name)
            .collect();
        let ok: Vec<&&Row> = g.iter().filter(|r| r.reached()).collect();
        let _ = writeln!(
            out,
            "| {name} | {} | {:.2} / {:.1} / {:.2} |",
            g.len(),
            mean(
                &ok.iter()
                    .filter_map(|r| r.keys.map(|k| k as f64))
                    .collect::<Vec<_>>()
            ),
            mean(&ok.iter().map(|r| r.chars as f64).collect::<Vec<_>>()),
            mean(&g.iter().map(|r| r.overhang as f64).collect::<Vec<_>>()),
        );
    }
}

/// 前の行（`--baseline`）との打鍵数の比較。同じ（画面の規則、読み、誤りの型）で、前後とも届いた実用の目標だけ
fn render_baseline(out: &mut String, rows: &[Row], base: &[Row]) {
    let _ = writeln!(
        out,
        "\n### 前（--baseline）との打鍵数の比較（実用の目標、前後とも届くものだけ）"
    );
    out.push_str(
        "| Space | 誤りの型 | 目標数 | 減る | 増える | 最大の増加 |\n|---|---|---|---|---|---|\n",
    );
    let key = |r: &Row| (r.ui.clone(), r.id.clone(), r.goal_type.clone());
    let before: BTreeMap<_, _> = base.iter().map(|r| (key(r), r)).collect();
    for ui in [UI_NEW, UI_NEW_CLAUSE_ONLY, UI_NOW] {
        for t in &GOAL_TYPES[1..] {
            let diffs: Vec<i64> = of_ui(rows, ui)
                .into_iter()
                .filter(|r| r.goal_type == *t && r.practical && r.reached())
                .filter_map(|r| {
                    let b = before.get(&key(r))?;
                    b.reached()
                        .then(|| r.keys.unwrap_or(0) as i64 - b.keys.unwrap_or(0) as i64)
                })
                .collect();
            let _ = writeln!(
                out,
                "| {ui} | {t} | {} | {} | {} | {} |",
                diffs.len(),
                diffs.iter().filter(|d| **d < 0).count(),
                diffs.iter().filter(|d| **d > 0).count(),
                diffs.iter().max().copied().unwrap_or(0).max(0),
            );
        }
    }
}

/// 指標の表を作る。`unit_ends` は読みごとの単位の終わりの位置（一貫性の計算に使う）
pub fn render(
    rows: &[Row],
    unit_ends: &BTreeMap<String, Vec<usize>>,
    baseline: Option<&[Row]>,
) -> String {
    let mut out = String::new();
    let now = of_ui(rows, UI_NOW);
    let ids: BTreeSet<&str> = now.iter().map(|r| r.id.as_str()).collect();
    let unchanged: Vec<&&Row> = now
        .iter()
        .filter(|r| r.goal_type == GOAL_UNCHANGED)
        .collect();
    let _ = writeln!(
        out,
        "読み {}、目標 {}、1 位が期待どおり {}/{}",
        ids.len(),
        now.len(),
        unchanged.iter().filter(|r| r.top_is_expected).count(),
        unchanged.len()
    );
    render_effect_table(&mut out, "実用の目標", rows, |r| r.practical);
    render_effect_table(&mut out, "全目標", rows, |_| true);
    render_clause_table(&mut out, rows, unit_ends);
    render_by_goal_type(&mut out, rows);
    render_by_group(&mut out, rows);
    if let Some(base) = baseline {
        render_baseline(&mut out, rows, base);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(ui: &str, id: &str, goal_type: &str, keys: Option<usize>, overhang: i64) -> Row {
        Row {
            ui: ui.into(),
            id: id.into(),
            kind: KIND_VERB.into(),
            aux: "ほしい".into(),
            goal_type: goal_type.into(),
            practical: true,
            goal: "目標".into(),
            reach: keys.is_some(),
            reach_page1: keys.is_some(),
            keys,
            rows: 2,
            chars: 10,
            overhang,
            moves: 1,
            layout: "かいて|ほしい".into(),
            clauses: 2,
            useless: 1,
            top_is_expected: true,
            path: "Space Enter".into(),
        }
    }

    #[test]
    fn tsv_round_trip_keeps_rows() {
        let rows = vec![
            row(UI_NEW, "te-01", "先頭だけ", Some(3), 2),
            row(UI_NOW, "te-02", "末尾だけ", None, -1),
        ];
        assert_eq!(rows_from_tsv(&rows_to_tsv(&rows)).unwrap(), rows);
    }

    #[test]
    fn tsv_rejects_short_lines() {
        let text = format!("{}\nだめ\tな\t行\n", Row::HEADER);
        assert!(rows_from_tsv(&text).is_err());
    }

    #[test]
    fn median_of_even_and_odd() {
        assert_eq!(median(&[3, 1, 2]), 2.0);
        assert_eq!(median(&[1, 2, 3, 10]), 2.5);
        assert!(median(&[]).is_nan());
    }

    #[test]
    fn effect_table_counts_reach_and_means() {
        let rows = vec![
            row(UI_NEW, "a", "先頭だけ", Some(2), 2),
            row(UI_NEW, "b", "先頭だけ", Some(4), 0),
            row(UI_NEW, "c", "先頭だけ", None, 4),
            row(UI_NEW, "d", GOAL_UNCHANGED, Some(2), 0),
        ];
        let mut out = String::new();
        render_effect_table(&mut out, "t", &rows, |_| true);
        // 1 位のまま（d）は含めない。届く 2/3、はみ出しは全目標の平均 2.00、打鍵は 2/3/4
        assert!(
            out.contains("| 新 | 2/3 | 2/3 | 2.0 / 10.0 | 2.00 | 1.00 | 3 / 3.00 / 4 |"),
            "{out}"
        );
    }

    #[test]
    fn consistency_counts_the_most_common_cut_pattern() {
        let mut a = row(UI_NEW, "a", GOAL_UNCHANGED, Some(2), 0);
        a.layout = "かいて|ほしい".into();
        let mut b = row(UI_NEW, "b", GOAL_UNCHANGED, Some(2), 0);
        b.layout = "なおしてほしい".into();
        let mut c = row(UI_NEW, "c", GOAL_UNCHANGED, Some(2), 0);
        c.layout = "みて|よい".into();
        let ends: BTreeMap<String, Vec<usize>> = [("a", 3), ("b", 4), ("c", 2)]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), vec![v]))
            .collect();
        let mut out = String::new();
        render_clause_table(&mut out, &[a, b, c], &ends);
        assert!(out.contains("| 2/3 |"), "{out}");
    }

    #[test]
    fn baseline_reports_the_largest_increase_per_type() {
        let before = vec![
            row(UI_NEW, "a", "末尾だけ", Some(2), 0),
            row(UI_NEW, "b", "末尾だけ", Some(5), 0),
        ];
        let after = vec![
            row(UI_NEW, "a", "末尾だけ", Some(5), 0),
            row(UI_NEW, "b", "末尾だけ", Some(4), 0),
        ];
        let mut out = String::new();
        render_baseline(&mut out, &after, &before);
        assert!(out.contains("| 新 | 末尾だけ | 2 | 1 | 1 | 3 |"), "{out}");
    }
}
