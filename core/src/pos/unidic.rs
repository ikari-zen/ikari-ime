//! UniDic（Sudachi）の品詞名（`品詞1,品詞2,品詞3,品詞4,活用型,活用形`）の分類。

use super::{ConjForm, PosAttr, PosClass, PosFlags, PosSide, ProperKind};

const FIELD_SEPARATOR: char = ',';
/// 活用形の頭と詳細の区切り（`連用形-一般`）
const CONJ_DETAIL_SEPARATOR: char = '-';
/// 値のない列
const EMPTY_FIELD: &str = "*";

/// 読みの中の数字に当てる品詞の名前（ADR 0019 §12）
pub(super) const NUMERAL_POS_NAME: &str = "名詞,数詞,*,*,*,*";

const CLASSES: [PosClass; 16] = [
    PosClass::Noun,
    PosClass::Verb,
    PosClass::Adjective,
    PosClass::AdjectivalNoun,
    PosClass::Adverb,
    PosClass::Particle,
    PosClass::AuxVerb,
    PosClass::Prefix,
    PosClass::Suffix,
    PosClass::Adnominal,
    PosClass::Conjunction,
    PosClass::Interjection,
    PosClass::Pronoun,
    PosClass::Symbol,
    PosClass::Punctuation,
    PosClass::Whitespace,
];

/// 品詞名の属性。UniDic の品詞は語の左右で同じ
pub(super) fn classify(pos_name: &str) -> PosAttr {
    let mut fields = pos_name.split(FIELD_SEPARATOR);
    let mut next = || fields.next().unwrap_or(EMPTY_FIELD);
    let [pos1, pos2, pos3, _pos4, conj_type, conj_form] = [(); 6].map(|()| next());
    let class = class_of(pos1);
    PosAttr::uniform(PosSide {
        class,
        form: conj_form_of(conj_form),
        proper: proper_kind_of(class, pos2, pos3),
        flags: flags_of(class, pos2, pos3, conj_type),
    })
}

fn class_of(pos1: &str) -> PosClass {
    CLASSES
        .into_iter()
        .find(|class| class.label() == pos1)
        .unwrap_or(PosClass::Other)
}

fn conj_form_of(conj_form: &str) -> ConjForm {
    let head = conj_form
        .split(CONJ_DETAIL_SEPARATOR)
        .next()
        .unwrap_or(EMPTY_FIELD);
    match head {
        "終止形" | "連体形" => ConjForm::Terminal,
        "連用形" => ConjForm::Continuative,
        "未然形" => ConjForm::Irrealis,
        "仮定形" => ConjForm::Conditional,
        "已然形" => ConjForm::Realis,
        "命令形" => ConjForm::Imperative,
        "意志推量形" => ConjForm::Volitional,
        "語幹" => ConjForm::Stem,
        "ク語法" => ConjForm::KuForm,
        _ => ConjForm::None,
    }
}

fn proper_kind_of(class: PosClass, pos2: &str, pos3: &str) -> ProperKind {
    if class != PosClass::Noun || pos2 != "固有名詞" {
        return ProperKind::None;
    }
    match pos3 {
        "人名" => ProperKind::Person,
        "地名" => ProperKind::Place,
        "組織" => ProperKind::Organization,
        _ => ProperKind::General,
    }
}

fn flags_of(class: PosClass, pos2: &str, pos3: &str, conj_type: &str) -> PosFlags {
    let is_noun = class == PosClass::Noun;
    let is_nominal_suffix = class == PosClass::Suffix && pos2 == "名詞的";
    let dependent = pos2 == "非自立可能";
    let numeral = pos2 == "数詞";
    let content_class = matches!(
        class,
        PosClass::Noun
            | PosClass::Verb
            | PosClass::Adjective
            | PosClass::AdjectivalNoun
            | PosClass::Adverb
    );
    let suru_verb = match class {
        PosClass::Verb => matches!(conj_type, "サ行変格" | "文語サ行変格"),
        PosClass::AuxVerb => conj_type == "文語下二段-サ行",
        _ => false,
    };
    PosFlags::EMPTY
        .with_if(PosFlags::DEPENDENT, dependent)
        .with_if(PosFlags::NUMERAL, numeral)
        .with_if(
            PosFlags::SAHEN_NOUN,
            is_noun && matches!(pos3, "サ変可能" | "サ変形状詞可能"),
        )
        .with_if(
            PosFlags::SAHEN_ADJECTIVAL,
            is_noun && pos3 == "サ変形状詞可能",
        )
        .with_if(PosFlags::SURU_VERB, suru_verb)
        .with_if(PosFlags::COUNTER_NOUN, is_noun && pos3 == "助数詞可能")
        .with_if(
            PosFlags::COUNTER_SUFFIX,
            is_nominal_suffix && pos3 == "助数詞",
        )
        .with_if(PosFlags::NOMINAL_SUFFIX, is_nominal_suffix)
        .with_if(
            PosFlags::CONNECTIVE_PARTICLE,
            class == PosClass::Particle && pos2 == "接続助詞",
        )
        .with_if(
            PosFlags::DA_AUX,
            class == PosClass::AuxVerb && conj_type == "助動詞-ダ",
        )
        .with_if(PosFlags::AUX_STEM, pos2 == "助動詞語幹")
        .with_if(PosFlags::CONTENT, content_class && !dependent && !numeral)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use ikari_dict_builder::{BuildConfig, build};
    use ikari_dict_format::GRAMMAR_FILE_NAME;

    use super::*;
    use crate::dict::{Grammar, GrammarFile};
    use crate::pos::{by_name, clause::ClauseWord};

    /// 実物の辞書にない形と、テストの部品が使う形
    const EDGE_NAMES: [&str; 12] = [
        "",
        "*",
        "名詞",
        "副詞",
        "謎の品詞,一般",
        "名詞のようなもの,一般",
        "名詞,非自立可能,*,*,*,*",
        "副詞,非自立可能",
        "名詞,固有名詞,組織,*,*,*",
        "名詞,固有名詞,一般,*,*,*",
        "動詞,一般,*,*,サ行変格,意志推量形",
        "助動詞,*,*,*,助動詞-ダ,連用形-融合",
    ];

    fn field(name: &str, index: usize) -> &str {
        name.split(',').nth(index).unwrap_or("")
    }

    /// 品詞名を直接見ている使う側（lattice、kana_style、left_context、guard/grammar、conversion）の判定と、
    /// 属性で書き直したときの式。置き換えるときは右の式を使う
    fn assert_call_sites_agree(name: &str) {
        let side = classify(name).head;
        let starts = |prefix: &str| name.starts_with(prefix);
        let form_starts = |prefix: &str| field(name, 5).starts_with(prefix);
        let noun = side.class == PosClass::Noun;
        let checks: [(&str, bool, bool); 14] = [
            (
                "lattice: suru_class_of の サ変でない名詞",
                field(name, 0) == "名詞"
                    && !matches!(field(name, 2), "サ変可能" | "サ変形状詞可能"),
                noun && !side.has(PosFlags::SAHEN_NOUN),
            ),
            (
                "lattice: suru_class_of の する・す",
                (field(name, 0) == "動詞" && matches!(field(name, 4), "サ行変格" | "文語サ行変格"))
                    || (field(name, 0) == "助動詞" && field(name, 4) == "文語下二段-サ行"),
                side.has(PosFlags::SURU_VERB),
            ),
            (
                "lattice: volitional_class_of の VOL_VERB",
                field(name, 0) == "動詞"
                    && field(name, 4) == "サ行変格"
                    && field(name, 5) == "意志推量形",
                side.class == PosClass::Verb
                    && side.has(PosFlags::SURU_VERB)
                    && side.form == ConjForm::Volitional,
            ),
            (
                "lattice: volitional_class_of の VOL_SAHEN",
                starts("名詞,普通名詞,サ変可能"),
                side.has(PosFlags::SAHEN_NOUN) && !side.has(PosFlags::SAHEN_ADJECTIVAL),
            ),
            (
                "lattice: volitional_class_of の 助動詞-ダ",
                field(name, 0) == "助動詞" && field(name, 4) == "助動詞-ダ",
                side.has(PosFlags::DA_AUX),
            ),
            (
                "lattice: counter_class_of の 数詞",
                starts("名詞,数詞"),
                noun && side.has(PosFlags::NUMERAL),
            ),
            (
                "lattice: counter_class_of の 助数詞可能",
                starts("名詞,普通名詞,助数詞可能"),
                side.has(PosFlags::COUNTER_NOUN),
            ),
            (
                "lattice: counter_class_of の 助数詞",
                starts("接尾辞,名詞的,助数詞"),
                side.has(PosFlags::COUNTER_SUFFIX),
            ),
            (
                "left_context: is_noun_like_suffix",
                starts("接尾辞,名詞的") && !field(name, 2).starts_with("助数詞"),
                side.has(PosFlags::NOMINAL_SUFFIX) && !side.has(PosFlags::COUNTER_SUFFIX),
            ),
            (
                "left_context: 複合語の左の形状詞",
                starts("形状詞,一般") || starts("形状詞,タリ"),
                side.class == PosClass::AdjectivalNoun && !side.has(PosFlags::AUX_STEM),
            ),
            (
                "left_context: COMPOUND_POS_PREFIXES",
                starts("名詞,普通名詞,") || starts("名詞,固有名詞,地名,"),
                // 品詞2 のない `名詞` だけは違う（実物の品詞表にはない）
                (side.is_common_noun() && name != "名詞") || side.proper == ProperKind::Place,
            ),
            (
                "left_context: 人名を除く固有名詞",
                starts("名詞,固有名詞,") && !starts("名詞,固有名詞,人名,"),
                !matches!(side.proper, ProperKind::None | ProperKind::Person),
            ),
            (
                "guard/grammar: is_continuing_form",
                ["連用形", "未然形", "語幹", "仮定形"]
                    .into_iter()
                    .any(form_starts),
                matches!(
                    side.form,
                    ConjForm::Continuative
                        | ConjForm::Irrealis
                        | ConjForm::Stem
                        | ConjForm::Conditional
                ),
            ),
            (
                "kana_style: 連体修飾になる活用形",
                form_starts("終止形") || form_starts("連体形"),
                side.form == ConjForm::Terminal,
            ),
        ];
        for (what, old, new) in checks {
            assert_eq!(old, new, "{what}: {name:?}");
        }
        assert_eq!(
            name.contains("非自立可能"),
            side.has(PosFlags::DEPENDENT),
            "{name:?}"
        );
    }

    /// 品詞名ごとの旧関数と、属性の結果が同じか
    fn assert_same_as_by_name(name: &str, attr: PosAttr) {
        assert_eq!(attr, classify(name), "{name:?}");
        if attr.head.class != PosClass::Other {
            assert_eq!(attr.label(), by_name::pos1(name), "{name:?}");
        }
        assert_eq!(
            attr.is_content(),
            by_name::is_content_word(name),
            "{name:?}"
        );
        assert_eq!(
            attr.clause_word(crate::pos::PosScheme::UniDic, "て"),
            ClauseWord {
                role: by_name::segment_role(name),
                joins_following_noun: by_name::joins_following_noun(name),
                closes_phrase: by_name::closes_phrase(name),
                // 「て」のあとの規則は UniDic では使わない（ADR 0096 §7）。読みが「て」でも偽
                te_conjunction: false,
                predicate: attr.is_predicate(),
            },
            "{name:?}"
        );
        assert_call_sites_agree(name);
        crate::lattice::assert_side_classes_agree(name, attr.head);
    }

    /// 品詞表の全件（`same_word_role` は全部の組）で、旧関数と属性を突き合わせる
    fn assert_grammar_agrees(grammar: &GrammarFile) {
        let names: Vec<&str> = (0..grammar.pos_count())
            .map(|id| grammar.pos_name(id as u16).unwrap())
            .collect();
        let attrs: Vec<PosAttr> = (0..names.len())
            .map(|id| grammar.pos_attr(id as u16))
            .collect();
        for (name, attr) in names.iter().zip(&attrs) {
            assert_ne!(attr.head.class, PosClass::Other, "{name}");
            assert_same_as_by_name(name, *attr);
        }
        for (a, attr_a) in names.iter().zip(&attrs) {
            for (b, attr_b) in names.iter().zip(&attrs) {
                assert_eq!(
                    attr_a.same_word_role(*attr_b),
                    by_name::same_word_role(a, b),
                    "{a} / {b}"
                );
            }
        }
    }

    #[test]
    fn attributes_agree_with_the_name_functions_on_the_fixture() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../testdata/sudachi-mini");
        let out = tempfile::tempdir().unwrap();
        build(&BuildConfig {
            lex: vec![fixture.join("lex.csv")],
            matrix: fixture.join("matrix.def"),
            out_dir: out.path().to_path_buf(),
            unk_pos: "名詞,普通名詞,一般,*,*,*".to_string(),
            unk_cost: 10000,
            label: "sudachi-mini".to_string(),
        })
        .unwrap();
        let grammar = GrammarFile::open(&out.path().join(GRAMMAR_FILE_NAME)).unwrap();
        assert!(grammar.pos_count() > 0);
        assert_grammar_agrees(&grammar);
        assert_eq!(
            grammar.pos_attr(grammar.pos_count() as u16),
            PosAttr::UNKNOWN
        );
    }

    #[test]
    fn attributes_agree_with_the_name_functions_on_edge_names() {
        for name in EDGE_NAMES {
            assert_same_as_by_name(name, classify(name));
        }
    }

    #[test]
    #[ignore = "needs IKARI_DICT_DIR (a real dictionary built by ikari-dict-builder)"]
    fn real_attributes_agree_with_the_name_functions() {
        let dir = std::env::var_os("IKARI_DICT_DIR")
            .expect("IKARI_DICT_DIR is required (a real dictionary built by ikari-dict-builder)");
        let grammar = GrammarFile::open(&Path::new(&dir).join(GRAMMAR_FILE_NAME)).unwrap();
        // UniDic（Sudachi。pos_scheme=0）専用。Mozc など pos_scheme が 0 以外の辞書ではスキップする
        if grammar.pos_scheme() != ikari_dict_format::PosScheme::UniDic {
            eprintln!("skip: not a Sudachi (pos_scheme=UniDic) dictionary");
            return;
        }
        eprintln!("pos count: {}", grammar.pos_count());
        assert_grammar_agrees(&grammar);
    }
}
