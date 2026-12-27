//! 利用者の語（ユーザー辞書）の活用規則。基本形の末尾から各活用形を作る（`ConjRecord`）。
//!
//! Mozc の id.def は、五段のガ・サ・タ・ナ・バ・マ・ラ行を 1 つの活用型「五段動詞」にまとめている。活用規則は
//! (基本形の品詞, 活用形の品詞) ごとに 1 つなので、このままでは行ごとの語尾を書けない。そこで IPA 品詞体系の活用型の名前
//! （五段・サ行 など）を、左右 ID が五段動詞と同じ「別名」の品詞として品詞表に足し、規則はその間に付ける。
//! 別名は利用者の語だけが使う（辞書の行の品詞は変わらない）。サ変のスル／ズルと、文語の活用型も同じ。
//!
//! 基本形の品詞名は `core/assets/user_pos_ipadic.tsv` と対になる。

use ikari_dict_format::ConjRecord;

use super::id_def::IdTable;
use super::postable::{Alias, PosTable};
use crate::BuildError;

const VERB: &str = "動詞,自立";
const ADJECTIVE: &str = "形容詞,自立";
const BASE_FORM: &str = "基本形";
const LITERARY_BASE_FORM: &str = "文語基本形";
/// Mozc が行をまとめた五段の活用型
const GODAN: &str = "五段動詞";
const ICHIDAN: &str = "一段";
const SAHEN: &str = "サ変";
const LITERARY: &str = "文語";
/// 活用型の列が `*` の品詞（形容詞の文語基本形）
const NO_TYPE: &str = "*";

/// 1 つの活用形
struct Form {
    /// 品詞名の (活用型, 活用形)
    conj_type: &'static str,
    form: &'static str,
    /// 語幹に足す語尾（読みと表記で同じ）
    ending: String,
    /// 左右 ID を借りる id.def の (活用型, 活用形)。`conj_type`・`form` と同じなら別名ではない
    ids: (&'static str, &'static str),
}

/// 1 つの活用型。`forms` の先頭は基本形
struct Paradigm {
    pos: &'static str,
    forms: Vec<Form>,
}

/// 別名を含まない活用型（id.def の活用型そのまま）
fn plain(
    pos: &'static str,
    conj_type: &'static str,
    base: &str,
    forms: &[(&'static str, &str)],
) -> Paradigm {
    aliased(pos, conj_type, conj_type, base, forms)
}

/// 左右 ID を活用型 `ids_type` の同じ活用形から借りる活用型
fn aliased(
    pos: &'static str,
    conj_type: &'static str,
    ids_type: &'static str,
    base: &str,
    forms: &[(&'static str, &str)],
) -> Paradigm {
    let forms = std::iter::once(&(BASE_FORM, base))
        .chain(forms)
        .map(|&(form, ending)| Form {
            conj_type,
            form,
            ending: ending.to_owned(),
            ids: (ids_type, form),
        })
        .collect();
    Paradigm { pos, forms }
}

impl Paradigm {
    /// ID を別の活用形から借りる活用形を足す
    fn with(mut self, form: &'static str, ending: &str, ids: (&'static str, &'static str)) -> Self {
        let conj_type = self.forms[0].conj_type;
        self.forms.push(Form {
            conj_type,
            form,
            ending: ending.to_owned(),
            ids,
        });
        self
    }
}

/// 五段の 1 行。`dan` は ア・イ・ウ・エ・オ段の語尾
fn godan(
    conj_type: &'static str,
    ids_type: &'static str,
    dan: [&str; 5],
    onbin: Option<&str>,
) -> Paradigm {
    let [a, i, u, e, o] = dan;
    let contracted = format!("{i}ゃ");
    let mut forms = vec![
        ("仮定形", e),
        ("命令ｅ", e),
        ("未然ウ接続", o),
        ("未然形", a),
        ("連用形", i),
    ];
    // サ行は連用形に「た」が付く（話した）
    forms.extend(onbin.map(|ending| ("連用タ接続", ending)));
    // 「書きゃ」。ワ行（言や）は、Mozc の辞書にも無い
    if u != "う" {
        forms.push(("仮定縮約１", &contracted));
    }
    // 「分かんない」「分かんの」
    if u == "る" {
        forms.extend([("未然特殊", "ん"), ("体言接続特殊", "ん")]);
    }
    aliased(VERB, conj_type, ids_type, u, &forms)
}

/// 形容詞。語幹の最後の音で活用型が分かれるが、語尾は同じ。
/// 連用ゴザイ接続（高う）と口語基本形（高え）は語幹の音も変わるので作らない。
///
/// `literary` は文語基本形（高し）の語尾。文語基本形は id.def では活用型の列が `*`。イ段は、語尾が付かない形になるのは
/// 「しい」の語（美し）だけで、同じ活用型の 大きい・かわいい に当てると、実在しない 大き・かわい ができる。規則は語幹を見て
/// 分けられないので、イ段では作らない（`None`）。
fn adjective(conj_type: &'static str, literary: Option<&str>) -> Paradigm {
    let mut paradigm = plain(
        ADJECTIVE,
        conj_type,
        "い",
        &[
            ("ガル接続", ""),
            ("仮定形", "けれ"),
            ("仮定縮約１", "けりゃ"),
            ("仮定縮約２", "きゃ"),
            ("体言接続", "き"),
            ("命令ｅ", "かれ"),
            ("未然ウ接続", "かろ"),
            ("未然ヌ接続", "から"),
            ("連用タ接続", "かっ"),
            ("連用テ接続", "く"),
        ],
    );
    paradigm.forms.extend(literary.map(|ending| Form {
        conj_type: NO_TYPE,
        form: LITERARY_BASE_FORM,
        ending: ending.to_owned(),
        ids: (NO_TYPE, LITERARY_BASE_FORM),
    }));
    paradigm
}

fn paradigms() -> Vec<Paradigm> {
    vec![
        godan(
            "五段・カ行イ音便",
            "五段・カ行イ音便",
            ["か", "き", "く", "け", "こ"],
            Some("い"),
        ),
        // 〜いく・〜ゆく（ググっていった）。id.def の促音便は「行く」専用か、連用タ接続が無いので、ID はイ音便から借りる
        godan(
            "五段・カ行促音便",
            "五段・カ行イ音便",
            ["か", "き", "く", "け", "こ"],
            Some("っ"),
        ),
        godan(
            "五段・ガ行",
            GODAN,
            ["が", "ぎ", "ぐ", "げ", "ご"],
            Some("い"),
        ),
        godan("五段・サ行", GODAN, ["さ", "し", "す", "せ", "そ"], None),
        godan(
            "五段・タ行",
            GODAN,
            ["た", "ち", "つ", "て", "と"],
            Some("っ"),
        ),
        godan(
            "五段・ナ行",
            GODAN,
            ["な", "に", "ぬ", "ね", "の"],
            Some("ん"),
        ),
        godan(
            "五段・バ行",
            GODAN,
            ["ば", "び", "ぶ", "べ", "ぼ"],
            Some("ん"),
        ),
        godan(
            "五段・マ行",
            GODAN,
            ["ま", "み", "む", "め", "も"],
            Some("ん"),
        ),
        godan(
            "五段・ラ行",
            GODAN,
            ["ら", "り", "る", "れ", "ろ"],
            Some("っ"),
        ),
        godan(
            "五段・ワ行促音便",
            "五段・ワ行促音便",
            ["わ", "い", "う", "え", "お"],
            Some("っ"),
        ),
        plain(
            VERB,
            ICHIDAN,
            "る",
            &[
                ("仮定形", "れ"),
                ("仮定縮約１", "りゃ"),
                ("体言接続特殊", "ん"),
                ("命令ｒｏ", "ろ"),
                ("命令ｙｏ", "よ"),
                ("未然ウ接続", "よ"),
                ("未然形", ""),
                ("連用形", ""),
            ],
        ),
        plain(
            VERB,
            "カ変・クル",
            "くる",
            &[
                ("仮定形", "くれ"),
                ("仮定縮約１", "くりゃ"),
                ("体言接続特殊", "くん"),
                ("命令ｉ", "こい"),
                ("命令ｙｏ", "こよ"),
                ("未然ウ接続", "こよ"),
                ("未然形", "こ"),
                ("連用形", "き"),
            ],
        ),
        // Mozc のサ変には連用形の行がほとんど無く、「愛し」の連用形は五段動詞、「案じ」の連用形は一段に入っている。
        // 「愛さ（れる）」も五段動詞。同じ ID を借りる。
        aliased(
            VERB,
            "サ変・−スル",
            SAHEN,
            "する",
            &[
                ("仮定形", "すれ"),
                ("仮定縮約１", "すりゃ"),
                ("命令ｒｏ", "しろ"),
                ("命令ｙｏ", "せよ"),
                (LITERARY_BASE_FORM, "す"),
                ("未然ウ接続", "しよ"),
                ("未然形", "し"),
            ],
        )
        .with("未然ヌ接続", "せ", (SAHEN, "未然レル接続"))
        .with("未然レル接続", "さ", (GODAN, "未然形"))
        .with("連用形", "し", (GODAN, "連用形")),
        aliased(
            VERB,
            "サ変・−ズル",
            SAHEN,
            "ずる",
            &[
                ("仮定形", "ずれ"),
                ("仮定縮約１", "ずりゃ"),
                ("命令ｙｏ", "ぜよ"),
                (LITERARY_BASE_FORM, "ず"),
                ("未然ウ接続", "ぜよ"),
            ],
        )
        .with("未然ヌ接続", "ぜ", (SAHEN, "未然形"))
        .with("未然形", "じ", (ICHIDAN, "未然形"))
        .with("連用形", "じ", (ICHIDAN, "連用形")),
        aliased(
            VERB,
            "四段・ハ行",
            LITERARY,
            "ふ",
            &[
                ("仮定形", "へ"),
                ("命令ｅ", "へ"),
                ("未然形", "は"),
                ("連用形", "ひ"),
            ],
        ),
        plain(
            VERB,
            "ラ変",
            "り",
            &[
                ("仮定形", "れ"),
                ("体言接続", "る"),
                ("命令ｅ", "れ"),
                ("未然形", "ら"),
                ("連用形", "り"),
            ],
        ),
        adjective("形容詞・アウオ段", Some("し")),
        adjective("形容詞・イ段", None),
    ]
}

fn pos_name(pos: &str, (conj_type, form): (&str, &str)) -> String {
    format!("{pos},*,*,{conj_type},{form},*")
}

/// 品詞表に足す別名。ID を借りる品詞が id.def に無いものは作らない。
pub fn aliases(ids: &IdTable) -> Vec<Alias> {
    let mut out = Vec::new();
    for paradigm in paradigms() {
        for form in &paradigm.forms {
            let name = pos_name(paradigm.pos, (form.conj_type, form.form));
            if ids.find(&name).is_some() {
                continue;
            }
            if let Some(id) = ids.find(&pos_name(paradigm.pos, form.ids)) {
                out.push(Alias {
                    name,
                    id,
                    ending: form.ending.clone(),
                });
            }
        }
    }
    out
}

/// 活用規則 1 件（`ConjRecord` の持ち主）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    base_pos: u16,
    target_pos: u16,
    strip_chars: u8,
    ending: String,
}

impl Rule {
    pub fn record(&self) -> ConjRecord<'_> {
        ConjRecord {
            base_pos: self.base_pos,
            target_pos: self.target_pos,
            strip_chars: self.strip_chars,
            add_surface: &self.ending,
            add_reading: &self.ending,
        }
    }
}

/// 活用規則。(基本形, 活用形) の昇順。品詞表に無い品詞の規則は作らない。
pub fn rules(pos_table: &PosTable) -> Result<Vec<Rule>, BuildError> {
    let mut out = Vec::new();
    for paradigm in paradigms() {
        let find = |form: &Form| {
            pos_table
                .find(&pos_name(paradigm.pos, (form.conj_type, form.form)))
                .map(|ids| ids.pos_id)
        };
        let Some((base, forms)) = paradigm.forms.split_first() else {
            continue;
        };
        let Some(base_pos) = find(base) else {
            continue;
        };
        let strip_chars = u8::try_from(base.ending.chars().count())
            .map_err(|_| BuildError::Config(format!("ending `{}` is too long", base.ending)))?;
        out.extend(forms.iter().filter_map(|form| {
            Some(Rule {
                base_pos,
                target_pos: find(form)?,
                strip_chars,
                ending: form.ending.clone(),
            })
        }));
    }
    out.sort_unstable_by_key(|r| (r.base_pos, r.target_pos));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashSet};

    use super::super::MozcRow;
    use super::*;

    /// 全部の活用型が ID を借りる品詞を持つ id.def
    fn full_ids() -> IdTable {
        let mut names = vec!["BOS/EOS,*,*,*,*,*,*".to_owned()];
        for paradigm in paradigms() {
            for form in &paradigm.forms {
                let name = pos_name(paradigm.pos, form.ids);
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        IdTable::from_names(names)
    }

    fn table(ids: &IdTable, rows: &[MozcRow]) -> PosTable {
        PosTable::new(ids, rows, &aliases(ids)).unwrap()
    }

    /// 全部の活用型の、基本形の語尾と「活用形=語尾」の一覧（`paradigms` を使わずに手で書いた）
    const EXPECTED: [(&str, &str, &str); 18] = [
        (
            "五段・カ行イ音便",
            "く",
            "仮定形=け 命令ｅ=け 未然ウ接続=こ 未然形=か 連用形=き 連用タ接続=い 仮定縮約１=きゃ",
        ),
        (
            "五段・カ行促音便",
            "く",
            "仮定形=け 命令ｅ=け 未然ウ接続=こ 未然形=か 連用形=き 連用タ接続=っ 仮定縮約１=きゃ",
        ),
        (
            "五段・ガ行",
            "ぐ",
            "仮定形=げ 命令ｅ=げ 未然ウ接続=ご 未然形=が 連用形=ぎ 連用タ接続=い 仮定縮約１=ぎゃ",
        ),
        (
            "五段・サ行",
            "す",
            "仮定形=せ 命令ｅ=せ 未然ウ接続=そ 未然形=さ 連用形=し 仮定縮約１=しゃ",
        ),
        (
            "五段・タ行",
            "つ",
            "仮定形=て 命令ｅ=て 未然ウ接続=と 未然形=た 連用形=ち 連用タ接続=っ 仮定縮約１=ちゃ",
        ),
        (
            "五段・ナ行",
            "ぬ",
            "仮定形=ね 命令ｅ=ね 未然ウ接続=の 未然形=な 連用形=に 連用タ接続=ん 仮定縮約１=にゃ",
        ),
        (
            "五段・バ行",
            "ぶ",
            "仮定形=べ 命令ｅ=べ 未然ウ接続=ぼ 未然形=ば 連用形=び 連用タ接続=ん 仮定縮約１=びゃ",
        ),
        (
            "五段・マ行",
            "む",
            "仮定形=め 命令ｅ=め 未然ウ接続=も 未然形=ま 連用形=み 連用タ接続=ん 仮定縮約１=みゃ",
        ),
        (
            "五段・ラ行",
            "る",
            "仮定形=れ 命令ｅ=れ 未然ウ接続=ろ 未然形=ら 連用形=り 連用タ接続=っ 仮定縮約１=りゃ \
             未然特殊=ん 体言接続特殊=ん",
        ),
        (
            "五段・ワ行促音便",
            "う",
            "仮定形=え 命令ｅ=え 未然ウ接続=お 未然形=わ 連用形=い 連用タ接続=っ",
        ),
        (
            "一段",
            "る",
            "仮定形=れ 仮定縮約１=りゃ 体言接続特殊=ん 命令ｒｏ=ろ 命令ｙｏ=よ 未然ウ接続=よ \
             未然形= 連用形=",
        ),
        (
            "カ変・クル",
            "くる",
            "仮定形=くれ 仮定縮約１=くりゃ 体言接続特殊=くん 命令ｉ=こい 命令ｙｏ=こよ 未然ウ接続=こよ \
             未然形=こ 連用形=き",
        ),
        (
            "サ変・−スル",
            "する",
            "仮定形=すれ 仮定縮約１=すりゃ 命令ｒｏ=しろ 命令ｙｏ=せよ 文語基本形=す 未然ウ接続=しよ \
             未然形=し 未然ヌ接続=せ 未然レル接続=さ 連用形=し",
        ),
        (
            "サ変・−ズル",
            "ずる",
            "仮定形=ずれ 仮定縮約１=ずりゃ 命令ｙｏ=ぜよ 文語基本形=ず 未然ウ接続=ぜよ 未然形=じ \
             未然ヌ接続=ぜ 連用形=じ",
        ),
        (
            "四段・ハ行",
            "ふ",
            "仮定形=へ 命令ｅ=へ 未然形=は 連用形=ひ",
        ),
        (
            "ラ変",
            "り",
            "仮定形=れ 体言接続=る 命令ｅ=れ 未然形=ら 連用形=り",
        ),
        (
            "形容詞・アウオ段",
            "い",
            "ガル接続= 仮定形=けれ 仮定縮約１=けりゃ 仮定縮約２=きゃ 体言接続=き 命令ｅ=かれ \
             未然ウ接続=かろ 未然ヌ接続=から 連用タ接続=かっ 連用テ接続=く 文語基本形=し",
        ),
        (
            "形容詞・イ段",
            "い",
            "ガル接続= 仮定形=けれ 仮定縮約１=けりゃ 仮定縮約２=きゃ 体言接続=き 命令ｅ=かれ \
             未然ウ接続=かろ 未然ヌ接続=から 連用タ接続=かっ 連用テ接続=く",
        ),
    ];

    /// 活用形 -> (削る文字数, 語尾)
    fn endings(conj_type: &str) -> BTreeMap<String, (u8, String)> {
        let ids = full_ids();
        let table = table(&ids, &[]);
        let records = table.records();
        let base = [VERB, ADJECTIVE]
            .iter()
            .find_map(|pos| table.find(&pos_name(pos, (conj_type, BASE_FORM))))
            .unwrap()
            .pos_id;
        rules(&table)
            .unwrap()
            .into_iter()
            .filter(|r| r.base_pos == base)
            .map(|r| {
                let name = records[usize::from(r.target_pos)].name;
                let form = name.split(',').nth(5).unwrap().to_owned();
                (form, (r.strip_chars, r.ending))
            })
            .collect()
    }

    #[test]
    fn every_type_has_the_endings_written_by_hand() {
        for (conj_type, base, forms) in EXPECTED {
            let strip = u8::try_from(base.chars().count()).unwrap();
            let expected: BTreeMap<String, (u8, String)> = forms
                .split_whitespace()
                .map(|pair| {
                    let (form, ending) = pair.split_once('=').unwrap();
                    (form.to_owned(), (strip, ending.to_owned()))
                })
                .collect();
            assert_eq!(endings(conj_type), expected, "{conj_type}");
        }
        assert_eq!(EXPECTED.len(), paradigms().len());
    }

    #[test]
    fn rules_are_unique_and_sorted_and_complete() {
        let ids = full_ids();
        let rules = rules(&table(&ids, &[])).unwrap();
        let expected: usize = paradigms().iter().map(|p| p.forms.len() - 1).sum();
        assert_eq!(rules.len(), expected);
        assert!(
            rules
                .windows(2)
                .all(|w| (w[0].base_pos, w[0].target_pos) < (w[1].base_pos, w[1].target_pos))
        );
    }

    #[test]
    fn aliases_borrow_ids_and_take_costs_of_matching_rows() {
        let ids = full_ids();
        let borrowed = ids.find(&pos_name(VERB, (GODAN, "連用形"))).unwrap();
        let row = |reading: &str, cost| MozcRow {
            reading: reading.into(),
            left_id: borrowed,
            right_id: borrowed,
            cost,
            surface: reading.into(),
        };
        let table = table(&ids, &[row("はなし", 3000), row("はしり", 5000)]);
        let records = table.records();
        let info = |conj_type| {
            let found = table.find(&pos_name(VERB, (conj_type, "連用形"))).unwrap();
            assert_eq!((found.left_id, found.right_id), (borrowed, borrowed));
            records[usize::from(found.pos_id)].user_cost
        };
        assert_eq!(info("五段・サ行"), 3000);
        assert_eq!(info("五段・ラ行"), 5000);
        // 語尾の合う行が無ければ、ID を借りた品詞の全部の行から
        assert_eq!(info("五段・マ行"), 3000);
        // 辞書の行の品詞は、別名ではなく id.def の名前
        let real = table.pos_id(borrowed, borrowed).unwrap();
        assert_eq!(
            records[usize::from(real)].name,
            pos_name(VERB, (GODAN, "連用形"))
        );
    }

    #[test]
    fn nothing_is_added_when_the_id_table_has_no_verbs() {
        let ids = IdTable::from_names(vec!["BOS/EOS,*,*,*,*,*,*".into()]);
        assert!(aliases(&ids).is_empty());
        assert!(rules(&table(&ids, &[])).unwrap().is_empty());
        let names: HashSet<String> = aliases(&full_ids()).into_iter().map(|a| a.name).collect();
        assert_eq!(names.len(), aliases(&full_ids()).len());
    }
}
