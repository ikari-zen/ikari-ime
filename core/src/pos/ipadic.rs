//! IPA 品詞体系（Mozc の id.def）の品詞名の分類。
//!
//! 品詞名は (左 ID, 右 ID) の組ごとで、`split_pos_pair_name` で左右に分けて、左を `PosAttr::head`、右を `PosAttr::tail` にする。
//! 片側の名前は id.def の 1 行（`品詞1,品詞2,品詞3,品詞4,活用型,活用形,語彙`）。
//!
//! 基本は IPAdic の品詞の区分に従う。IPAdic と UniDic（Sudachi）で区分が違う語は、`PosAttr` の判定（文節の区切り、内容語など）が
//! Sudachi 版と同じになる側に寄せる。例: IPAdic の「する」は 動詞,自立 だが、「変換する」を 1 文節にするため非自立として扱う。

use ikari_dict_format::split_pos_pair_name;

use super::{ConjForm, PosAttr, PosClass, PosFlags, PosSide, ProperKind};

const FIELD_SEPARATOR: char = ',';
/// 値のない列
const EMPTY_FIELD: &str = "*";
/// 補助的な語の品詞2
const DEPENDENT_POS2: &str = "非自立";
/// 助動詞の語幹（よう、そう）の品詞3
const AUX_STEM_POS3: &str = "助動詞語幹";
/// 形容動詞の語幹。名詞の品詞2（静か）、または 接尾・非自立 の品詞3（的、みたい）
const ADJECTIVAL_STEM: &str = "形容動詞語幹";
const RA_ROW_GODAN: &str = "五段・ラ行";

/// 読みの中の数字に当てる品詞の名前（Mozc の辞書で算用数字の 0〜9 が持つ品詞）
pub(super) const NUMERAL_POS_NAME: Option<&str> = Some("名詞,数,アラビア数字,*,*,*,*");

/// 名詞,非自立 のうち、UniDic の 助詞,準体助詞 にあたる語（食べる「の」、食べる「ん」だ）
const NOMINALIZER_LEXEMES: [&str; 4] = ["の", "のん", "ん", "ン"];
/// 助数詞にもなる普通名詞（UniDic の 助数詞可能）。語彙つきの ID を持つものだけ
const COUNTER_NOUN_LEXEMES: [&str; 7] = ["件", "年", "月", "目", "間", "手", "時間"];
/// 動詞,自立・形容詞,自立 のうち、UniDic では 非自立可能 の語
const DEPENDENT_CAPABLE_LEXEMES: [&str; 12] = [
    "いる",
    "おける",
    "できる",
    "出来る",
    "行く",
    "ある",
    "なる",
    "来る",
    "ない",
    "無い",
    "よい",
    "良い",
];
/// 属する語が（ほぼ）すべて UniDic の 非自立可能 になる活用型:
/// する／くれる／うる／くださる・なさる・いらっしゃる・ござる（おっしゃる だけ違う）／あり／いい
const DEPENDENT_CAPABLE_CONJ_TYPES: [&str; 6] = [
    "サ変・スル",
    "一段・クレル",
    "一段・得ル",
    "五段・ラ行特殊",
    "ラ変",
    "形容詞・イイ",
];
/// 断定の助動詞（だ、です、じゃ、や）の活用型
const COPULA_CONJ_TYPES: [&str; 4] = ["特殊・ダ", "特殊・デス", "特殊・ジャ", "特殊・ヤ"];
/// 文語の活用型の頭。仮定形の列には已然形が入っている
const LITERARY_CONJ_TYPE_PREFIXES: [&str; 4] = ["文語", "ラ変", "四段・", "下二・"];

/// 品詞名（`左名` または `左名>右名`）の属性
pub(super) fn classify(pos_name: &str) -> PosAttr {
    let (left, right) = split_pos_pair_name(pos_name);
    PosAttr {
        head: classify_side(left),
        tail: classify_side(right),
    }
}

/// id.def の 1 行の品詞名の列。品詞4 は使わない
struct Fields<'a> {
    pos1: &'a str,
    pos2: &'a str,
    pos3: &'a str,
    conj_type: &'a str,
    conj_form: &'a str,
    lexeme: &'a str,
}

impl<'a> Fields<'a> {
    /// 足りない列は `*` とみなす。語彙に `,` を含む行（`記号,読点,…,","`）は語彙が途中で切れるが、判定には使わない
    fn parse(name: &'a str) -> Self {
        let mut fields = name.split(FIELD_SEPARATOR);
        let mut next = || fields.next().unwrap_or(EMPTY_FIELD);
        let [pos1, pos2, pos3, _pos4, conj_type, conj_form, lexeme] = [(); 7].map(|()| next());
        Self {
            pos1,
            pos2,
            pos3,
            conj_type,
            conj_form,
            lexeme,
        }
    }
}

/// id.def の 1 行の品詞名（`名詞,一般,*,*,*,*,*`）の属性
fn classify_side(name: &str) -> PosSide {
    let fields = Fields::parse(name);
    let class = class_of(&fields);
    PosSide {
        class,
        form: conj_form_of(&fields),
        proper: proper_kind_of(class, &fields),
        flags: flags_of(class, &fields),
    }
}

fn class_of(f: &Fields<'_>) -> PosClass {
    match f.pos1 {
        "名詞" => noun_class_of(f),
        "動詞" if f.pos2 == "接尾" => verbal_suffix_class_of(f),
        "動詞" => PosClass::Verb,
        "形容詞" if f.pos2 == "接尾" => PosClass::Suffix,
        "形容詞" => PosClass::Adjective,
        "副詞" => PosClass::Adverb,
        "助詞" => PosClass::Particle,
        "助動詞" => PosClass::AuxVerb,
        "接頭詞" => PosClass::Prefix,
        "連体詞" => PosClass::Adnominal,
        "接続詞" => PosClass::Conjunction,
        // UniDic ではフィラーも感動詞
        "感動詞" | "フィラー" | "その他" => PosClass::Interjection,
        "記号" if f.pos2 == "アルファベット" => PosClass::Symbol,
        "記号" => PosClass::Punctuation,
        _ => PosClass::Other,
    }
}

fn noun_class_of(f: &Fields<'_>) -> PosClass {
    match (f.pos2, f.pos3) {
        ("代名詞", _) => PosClass::Pronoun,
        // 桁区切りと小数点（, . 、 ・）。数詞にすると読点のあとの区切りが変わる
        ("数", "区切り文字") => PosClass::Punctuation,
        (ADJECTIVAL_STEM, _)
        | (DEPENDENT_POS2, ADJECTIVAL_STEM)
        | ("接尾" | DEPENDENT_POS2, AUX_STEM_POS3) => PosClass::AdjectivalNoun,
        ("接尾", _) => PosClass::Suffix,
        (DEPENDENT_POS2, _) if NOMINALIZER_LEXEMES.contains(&f.lexeme) => PosClass::Particle,
        _ => PosClass::Noun,
    }
}

/// 動詞,接尾 の分類。UniDic では れる・られる・せる・させる・しめる・す が助動詞、がる・がかる が接尾辞
fn verbal_suffix_class_of(f: &Fields<'_>) -> PosClass {
    if f.lexeme == "付ける" {
        PosClass::Verb
    } else if f.conj_type == RA_ROW_GODAN {
        PosClass::Suffix
    } else {
        PosClass::AuxVerb
    }
}

fn conj_form_of(f: &Fields<'_>) -> ConjForm {
    let form = f.conj_form;
    // 意志形は「書こ」（未然ウ接続）＋「う」。語の右端は「う」なので、UniDic の「書こう」と同じ意志形にする
    if f.pos1 == "助動詞" && f.lexeme == "う" {
        return ConjForm::Volitional;
    }
    match form {
        // 「書こ」は UniDic でも意志推量形
        "未然ウ接続" => ConjForm::Volitional,
        // 「変わ（んない）」「有（んだ）」のように語尾が落ちた形。単独では語にならない
        "体言接続特殊２" => ConjForm::Stem,
        // 「高（がる）」
        "ガル接続" => ConjForm::Stem,
        _ if form.starts_with("未然") => ConjForm::Irrealis,
        _ if form.starts_with("連用") => ConjForm::Continuative,
        _ if form.starts_with("命令") => ConjForm::Imperative,
        _ if form.starts_with("体言接続") => ConjForm::Terminal,
        // 基本形、文語基本形、現代基本形、口語基本形、音便基本形、基本形-促音便
        _ if form.contains("基本形") => ConjForm::Terminal,
        _ if form.starts_with("仮定") => {
            let literary = LITERARY_CONJ_TYPE_PREFIXES
                .iter()
                .any(|prefix| f.conj_type.starts_with(prefix));
            if literary {
                ConjForm::Realis
            } else {
                ConjForm::Conditional
            }
        }
        _ => ConjForm::None,
    }
}

fn proper_kind_of(class: PosClass, f: &Fields<'_>) -> ProperKind {
    if class != PosClass::Noun || f.pos2 != "固有名詞" {
        return ProperKind::None;
    }
    match f.pos3 {
        "人名" => ProperKind::Person,
        "地域" => ProperKind::Place,
        "組織" => ProperKind::Organization,
        _ => ProperKind::General,
    }
}

/// 補助的に使われうる語か。非自立のほか、UniDic が 非自立可能 とする自立の用言も含む。
/// 形式名詞（名詞,非自立 の こと、とき）は UniDic では普通名詞なので含めない（「食べる｜こと」と文節を分ける）
fn is_dependent(class: PosClass, f: &Fields<'_>) -> bool {
    if class == PosClass::Noun {
        return false;
    }
    if f.pos2 == DEPENDENT_POS2 {
        return true;
    }
    if !matches!(class, PosClass::Verb | PosClass::Adjective) {
        return false;
    }
    // 五段の いる は 要る・入る で、補助動詞にならない
    let godan_iru = f.lexeme == "いる" && f.conj_type == RA_ROW_GODAN;
    f.pos2 == "接尾"
        || DEPENDENT_CAPABLE_CONJ_TYPES.contains(&f.conj_type)
        || (DEPENDENT_CAPABLE_LEXEMES.contains(&f.lexeme) && !godan_iru)
}

fn flags_of(class: PosClass, f: &Fields<'_>) -> PosFlags {
    let is_noun = class == PosClass::Noun;
    let is_suffix = class == PosClass::Suffix;
    let dependent = is_dependent(class, f);
    let numeral = is_noun && f.pos2 == "数";
    let content = match class {
        // 形式名詞（こと、とき）は UniDic では普通名詞なので内容語
        PosClass::Noun => !numeral,
        PosClass::Verb | PosClass::Adjective => !dependent,
        PosClass::AdjectivalNoun | PosClass::Adverb => true,
        _ => false,
    };
    PosFlags::EMPTY
        .with_if(PosFlags::DEPENDENT, dependent)
        .with_if(PosFlags::NUMERAL, numeral)
        .with_if(PosFlags::SAHEN_NOUN, is_noun && f.pos2 == "サ変接続")
        .with_if(
            PosFlags::SURU_VERB,
            class == PosClass::Verb && f.conj_type.starts_with("サ変"),
        )
        .with_if(
            PosFlags::COUNTER_NOUN,
            is_noun
                && matches!(f.pos2, "一般" | "副詞可能")
                && COUNTER_NOUN_LEXEMES.contains(&f.lexeme),
        )
        .with_if(PosFlags::COUNTER_SUFFIX, is_suffix && f.pos3 == "助数詞")
        // 的・がち（接尾,形容動詞語幹）は付いた全体が形状詞になるので除く
        .with_if(
            PosFlags::NOMINAL_SUFFIX,
            is_suffix && f.pos1 == "名詞" && f.pos3 != ADJECTIVAL_STEM,
        )
        .with_if(
            PosFlags::CONNECTIVE_PARTICLE,
            class == PosClass::Particle && f.pos2 == "接続助詞",
        )
        .with_if(
            PosFlags::DA_AUX,
            class == PosClass::AuxVerb && COPULA_CONJ_TYPES.contains(&f.conj_type),
        )
        .with_if(
            PosFlags::AUX_STEM,
            f.pos3 == AUX_STEM_POS3 || (f.pos2 == DEPENDENT_POS2 && f.pos3 == ADJECTIVAL_STEM),
        )
        .with_if(PosFlags::CONTENT, content)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;

    use super::*;
    use crate::pos::{SegmentRole, clause_starts};

    const NONE: PosFlags = PosFlags::EMPTY;
    const CONTENT: PosFlags = PosFlags::CONTENT;
    const DEPENDENT: PosFlags = PosFlags::DEPENDENT;
    const NOMINAL: PosFlags = PosFlags::NOMINAL_SUFFIX;

    const NOUN: &str = "名詞,一般,*,*,*,*,*";
    const SAHEN: &str = "名詞,サ変接続,*,*,*,*,*";
    const KOTO: &str = "名詞,非自立,一般,*,*,*,こと";
    const NO_NOMINALIZER: &str = "名詞,非自立,一般,*,*,*,の";
    const VERB: &str = "動詞,自立,*,*,一段,基本形,*";
    const VERB_CONTINUATIVE: &str = "動詞,自立,*,*,一段,連用形,*";
    const SURU: &str = "動詞,自立,*,*,サ変・スル,基本形,*";
    const IRU: &str = "動詞,非自立,*,*,一段,基本形,いる";
    const TE: &str = "助詞,接続助詞,*,*,*,*,て";
    const WO: &str = "助詞,格助詞,一般,*,*,*,を";
    const DA: &str = "助動詞,*,*,*,特殊・ダ,基本形,だ";
    const VOLITIONAL_PAIR: &str = "動詞,自立,*,*,一段,未然ウ接続,*>助動詞,*,*,*,不変化型,基本形,う";

    /// (id.def の品詞名, 大分類, 活用形, 固有名詞の種類, フラグ)
    type Expected = (&'static str, PosClass, ConjForm, ProperKind, PosFlags);

    fn expected_sides() -> Vec<Expected> {
        use ConjForm as F;
        use PosClass as C;
        use ProperKind as P;
        let row = |name, class, form, flags| (name, class, form, P::None, flags);
        let proper = |name, kind| (name, C::Noun, F::None, kind, CONTENT);
        vec![
            row("BOS/EOS,*,*,*,*,*,*", C::Other, F::None, NONE),
            row("その他,間投,*,*,*,*,*", C::Interjection, F::None, NONE),
            row("フィラー,*,*,*,*,*,えーと", C::Interjection, F::None, NONE),
            row("副詞,助詞類接続,*,*,*,*,*", C::Adverb, F::None, CONTENT),
            // 名詞
            row(NOUN, C::Noun, F::None, CONTENT),
            row(SAHEN, C::Noun, F::None, CONTENT.union(PosFlags::SAHEN_NOUN)),
            row(
                "名詞,一般,*,*,*,*,年",
                C::Noun,
                F::None,
                CONTENT.union(PosFlags::COUNTER_NOUN),
            ),
            row("名詞,代名詞,一般,*,*,*,私", C::Pronoun, F::None, NONE),
            row(
                "名詞,形容動詞語幹,*,*,*,*,*",
                C::AdjectivalNoun,
                F::None,
                CONTENT,
            ),
            proper("名詞,固有名詞,人名,姓,*,*,*", P::Person),
            proper("名詞,固有名詞,地域,一般,*,*,県名", P::Place),
            proper("名詞,固有名詞,組織,*,*,*,*", P::Organization),
            proper("名詞,固有名詞,一般,*,*,*,*", P::General),
            row("名詞,数,*,*,*,*,*", C::Noun, F::None, PosFlags::NUMERAL),
            row(
                "名詞,数,アラビア数字,*,*,*,*",
                C::Noun,
                F::None,
                PosFlags::NUMERAL,
            ),
            row(
                "名詞,数,漢数字,*,*,*,万",
                C::Noun,
                F::None,
                PosFlags::NUMERAL,
            ),
            row("名詞,数,区切り文字,*,*,*,*", C::Punctuation, F::None, NONE),
            // 非自立の名詞
            row(KOTO, C::Noun, F::None, CONTENT),
            row(NO_NOMINALIZER, C::Particle, F::None, DEPENDENT),
            row(
                "名詞,非自立,助動詞語幹,*,*,*,よう",
                C::AdjectivalNoun,
                F::None,
                DEPENDENT.union(CONTENT).union(PosFlags::AUX_STEM),
            ),
            row(
                "名詞,接尾,助動詞語幹,*,*,*,そう",
                C::AdjectivalNoun,
                F::None,
                CONTENT.union(PosFlags::AUX_STEM),
            ),
            row(
                "名詞,特殊,助動詞語幹,*,*,*,*",
                C::Noun,
                F::None,
                CONTENT.union(PosFlags::AUX_STEM),
            ),
            // 接尾
            row("名詞,接尾,一般,*,*,*,者", C::Suffix, F::None, NOMINAL),
            row("名詞,接尾,サ変接続,*,*,*,化", C::Suffix, F::None, NOMINAL),
            row(
                "名詞,接尾,助数詞,*,*,*,回",
                C::Suffix,
                F::None,
                NOMINAL.union(PosFlags::COUNTER_SUFFIX),
            ),
            row("名詞,接尾,形容動詞語幹,*,*,*,的", C::Suffix, F::None, NONE),
            row(
                "動詞,接尾,*,*,一段,未然形,られる",
                C::AuxVerb,
                F::Irrealis,
                NONE,
            ),
            row(
                "動詞,接尾,*,*,五段・ラ行,連用形,がる",
                C::Suffix,
                F::Continuative,
                NONE,
            ),
            row(
                "形容詞,接尾,*,*,形容詞・アウオ段,基本形,っぽい",
                C::Suffix,
                F::Terminal,
                NONE,
            ),
            // 動詞の活用形
            row(VERB, C::Verb, F::Terminal, CONTENT),
            row(VERB_CONTINUATIVE, C::Verb, F::Continuative, CONTENT),
            row(
                "動詞,自立,*,*,五段動詞,連用タ接続,*",
                C::Verb,
                F::Continuative,
                CONTENT,
            ),
            row(
                "動詞,自立,*,*,五段動詞,未然形,*",
                C::Verb,
                F::Irrealis,
                CONTENT,
            ),
            row(
                "動詞,自立,*,*,五段動詞,未然特殊,*",
                C::Verb,
                F::Irrealis,
                CONTENT,
            ),
            row(
                "動詞,自立,*,*,五段動詞,未然ウ接続,*",
                C::Verb,
                F::Volitional,
                CONTENT,
            ),
            row(
                "動詞,自立,*,*,五段動詞,仮定形,*",
                C::Verb,
                F::Conditional,
                CONTENT,
            ),
            row(
                "動詞,自立,*,*,五段動詞,仮定縮約１,*",
                C::Verb,
                F::Conditional,
                CONTENT,
            ),
            row(
                "動詞,自立,*,*,五段動詞,命令ｅ,*",
                C::Verb,
                F::Imperative,
                CONTENT,
            ),
            row(
                "動詞,自立,*,*,五段動詞,体言接続特殊,*",
                C::Verb,
                F::Terminal,
                CONTENT,
            ),
            row(
                "動詞,自立,*,*,*,体言接続特殊２,*",
                C::Verb,
                F::Stem,
                CONTENT,
            ),
            row("動詞,自立,*,*,文語,仮定形,*", C::Verb, F::Realis, CONTENT),
            // 補助にもなる用言
            row(
                SURU,
                C::Verb,
                F::Terminal,
                DEPENDENT.union(PosFlags::SURU_VERB),
            ),
            row(
                "動詞,自立,*,*,サ変,基本形,*",
                C::Verb,
                F::Terminal,
                CONTENT.union(PosFlags::SURU_VERB),
            ),
            row(IRU, C::Verb, F::Terminal, DEPENDENT),
            row(
                "動詞,自立,*,*,一段,基本形,いる",
                C::Verb,
                F::Terminal,
                DEPENDENT,
            ),
            row(
                "動詞,自立,*,*,五段・ラ行,基本形,いる",
                C::Verb,
                F::Terminal,
                CONTENT,
            ),
            // 形容詞
            row(
                "形容詞,自立,*,*,形容詞・アウオ段,ガル接続,*",
                C::Adjective,
                F::Stem,
                CONTENT,
            ),
            row(
                "形容詞,自立,*,*,形容詞・アウオ段,口語基本形-促音便,*",
                C::Adjective,
                F::Terminal,
                CONTENT,
            ),
            row(
                "形容詞,自立,*,*,形容詞・アウオ段,基本形,ない",
                C::Adjective,
                F::Terminal,
                DEPENDENT,
            ),
            row(
                "形容詞,非自立,*,*,形容詞・イ段,連用テ接続,ほしい",
                C::Adjective,
                F::Continuative,
                DEPENDENT,
            ),
            // 助動詞と助詞
            row(DA, C::AuxVerb, F::Terminal, PosFlags::DA_AUX),
            row(
                "助動詞,*,*,*,特殊・デス,連用形,です",
                C::AuxVerb,
                F::Continuative,
                PosFlags::DA_AUX,
            ),
            row(
                "助動詞,*,*,*,特殊・タ,基本形,た",
                C::AuxVerb,
                F::Terminal,
                NONE,
            ),
            row(
                "助動詞,*,*,*,特殊・ヌ,仮定形,ぬ",
                C::AuxVerb,
                F::Conditional,
                NONE,
            ),
            row(
                "助動詞,*,*,*,文語・ベシ,仮定形,べし",
                C::AuxVerb,
                F::Realis,
                NONE,
            ),
            row(
                "助動詞,*,*,*,不変化型,基本形,う",
                C::AuxVerb,
                F::Volitional,
                NONE,
            ),
            row(TE, C::Particle, F::None, PosFlags::CONNECTIVE_PARTICLE),
            row(WO, C::Particle, F::None, NONE),
            // そのほか
            row("接頭詞,数接続,*,*,*,*,*", C::Prefix, F::None, NONE),
            row("連体詞,*,*,*,*,*,この", C::Adnominal, F::None, NONE),
            row("接続詞,*,*,*,*,*,が", C::Conjunction, F::None, NONE),
            row("感動詞,*,*,*,*,*,*", C::Interjection, F::None, NONE),
            row("記号,アルファベット,*,*,*,*,*", C::Symbol, F::None, NONE),
            row("記号,一般,*,*,*,*,*", C::Punctuation, F::None, NONE),
            row("記号,句点,*,*,*,*,。", C::Punctuation, F::None, NONE),
            row("記号,括弧開,*,*,*,*,*", C::Punctuation, F::None, NONE),
            // 語彙に区切りの文字を含み、列が 1 つ多い行
            row("記号,読点,*,*,*,*,\",\"", C::Punctuation, F::None, NONE),
        ]
    }

    #[test]
    fn representative_rows_are_classified() {
        for (name, class, form, proper, flags) in expected_sides() {
            let expected = PosSide {
                class,
                form,
                proper,
                flags,
            };
            assert_eq!(classify(name), PosAttr::uniform(expected), "{name}");
        }
    }

    #[test]
    fn malformed_names_do_not_panic() {
        for name in ["", "*", ",", ">", "謎の品詞,一般"] {
            assert_eq!(classify(name), PosAttr::UNKNOWN, "{name:?}");
        }
        // 足りない列は値なしとみなす
        assert_eq!(classify("名詞"), classify(NOUN));
        assert_eq!(classify("動詞").head.form, ConjForm::None);
    }

    #[test]
    fn numeral_pos_name_is_a_numeral() {
        let numeral = classify(NUMERAL_POS_NAME.unwrap());
        assert!(numeral.head.has(PosFlags::NUMERAL));
        assert_eq!(numeral.head, numeral.tail);
    }

    #[test]
    fn pair_names_use_each_side() {
        // 食べよう（食べよ＋う）: 動詞で始まり、右端は意志形
        let volitional = classify(VOLITIONAL_PAIR);
        assert_eq!(volitional.head.class, PosClass::Verb);
        assert_eq!(volitional.tail.class, PosClass::AuxVerb);
        assert_eq!(volitional.tail.form, ConjForm::Volitional);
        assert!(volitional.is_content());
        assert_eq!(volitional.segment_role(), SegmentRole::Start);
        // 終止形の「食べる」とは役割が違う（UniDic の 意志推量形 と 終止形 と同じ）
        assert!(!volitional.same_word_role(classify(VERB)));
    }

    #[test]
    fn same_word_role_ignores_conjugation_details() {
        let attributive = "動詞,自立,*,*,五段動詞,体言接続特殊,*";
        assert!(classify(VERB).same_word_role(classify(attributive)));
        assert!(!classify(VERB).same_word_role(classify(VERB_CONTINUATIVE)));
        assert!(classify(NOUN).same_word_role(classify(SAHEN)));
        assert!(!classify(NOUN).same_word_role(classify(VERB_CONTINUATIVE)));
    }

    /// 文節ごとの語数
    fn clauses(names: &[&str]) -> Vec<usize> {
        let words: Vec<_> = names.iter().map(|n| classify(n).clause_word()).collect();
        let mut sizes: Vec<usize> = Vec::new();
        for starts in clause_starts(&words) {
            if starts {
                sizes.push(1);
            } else {
                *sizes.last_mut().unwrap() += 1;
            }
        }
        sizes
    }

    #[test]
    fn clauses_follow_the_same_rules_as_unidic() {
        let suffix = "名詞,接尾,一般,*,*,*,者";
        let adjectival_suffix = "名詞,接尾,形容動詞語幹,*,*,*,的";
        let prefix = "接頭詞,名詞接続,*,*,*,*,*";
        // 変換する
        assert_eq!(clauses(&[SAHEN, SURU]), [2]);
        // 変換を | する
        assert_eq!(clauses(&[SAHEN, WO, SURU]), [2, 1]);
        // 食べている
        assert_eq!(clauses(&[VERB_CONTINUATIVE, TE, IRU]), [3]);
        // 食べるのだ
        assert_eq!(clauses(&[VERB, NO_NOMINALIZER, DA]), [3]);
        // 食べる | こと
        assert_eq!(clauses(&[VERB, KOTO]), [1, 1]);
        // 食べる | 人
        assert_eq!(clauses(&[VERB, NOUN]), [1, 1]);
        // 開発者名簿 / 科学的 | 方法 / 新方式
        assert_eq!(clauses(&[NOUN, suffix, NOUN]), [3]);
        assert_eq!(clauses(&[NOUN, adjectival_suffix, NOUN]), [2, 1]);
        assert_eq!(clauses(&[prefix, NOUN]), [2]);
    }

    /// Mozc の実物の id.def の全行が分類でき、`Other` は BOS/EOS だけか。分布を表示する
    #[test]
    #[ignore = "needs IKARI_MOZC_RAW (a directory with Mozc's id.def)"]
    fn real_id_def_is_fully_classified() {
        const BOS_EOS_ID: &str = "0";
        let dir = std::env::var_os("IKARI_MOZC_RAW")
            .expect("IKARI_MOZC_RAW is required (a directory with Mozc's id.def)");
        let text = std::fs::read_to_string(Path::new(&dir).join("id.def")).unwrap();
        let rows: Vec<(&str, &str)> = text
            .lines()
            .filter(|line| !line.is_empty())
            .map(|line| line.split_once(' ').expect("`ID name`"))
            .collect();

        let mut classes: BTreeMap<String, usize> = BTreeMap::new();
        let mut forms: BTreeMap<String, usize> = BTreeMap::new();
        let mut others = Vec::new();
        for (id, name) in &rows {
            let attr = classify(name);
            assert_eq!(attr.head, attr.tail, "{id} {name}");
            let side = attr.head;
            *classes.entry(format!("{:?}", side.class)).or_default() += 1;
            *forms.entry(format!("{:?}", side.form)).or_default() += 1;
            if side.class == PosClass::Other {
                others.push(*id);
            }
            // 活用形の列がある行は、必ずどれかの活用形になる
            let conj_form = Fields::parse(name).conj_form;
            assert_eq!(
                conj_form == EMPTY_FIELD,
                side.form == ConjForm::None,
                "{id} {name}"
            );
        }
        eprintln!(
            "rows: {}\nclasses: {classes:?}\nforms: {forms:?}",
            rows.len()
        );
        for (what, flag) in [
            ("DEPENDENT", PosFlags::DEPENDENT),
            ("NUMERAL", PosFlags::NUMERAL),
            ("SAHEN_NOUN", PosFlags::SAHEN_NOUN),
            ("SURU_VERB", PosFlags::SURU_VERB),
            ("COUNTER_NOUN", PosFlags::COUNTER_NOUN),
            ("COUNTER_SUFFIX", PosFlags::COUNTER_SUFFIX),
            ("NOMINAL_SUFFIX", PosFlags::NOMINAL_SUFFIX),
            ("CONNECTIVE_PARTICLE", PosFlags::CONNECTIVE_PARTICLE),
            ("DA_AUX", PosFlags::DA_AUX),
            ("AUX_STEM", PosFlags::AUX_STEM),
            ("CONTENT", PosFlags::CONTENT),
        ] {
            let count = rows
                .iter()
                .filter(|(_, n)| classify(n).head.has(flag))
                .count();
            eprintln!("{what}: {count}");
        }
        assert_eq!(others, [BOS_EOS_ID]);
        // 代表の行が、実物の id.def にそのままある
        let names: Vec<&str> = rows.iter().map(|(_, name)| *name).collect();
        assert!(names.contains(&NUMERAL_POS_NAME.unwrap()));
        for (name, ..) in expected_sides() {
            assert!(names.contains(&name), "{name}");
        }
    }
}
