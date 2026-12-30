//! IPA 品詞体系（Mozc の id.def）の品詞名の分類。
//!
//! 品詞名は (左 ID, 右 ID) の組ごとで、`split_pos_pair_name` で左右に分けて、左を `PosAttr::head`、右を `PosAttr::tail` にする。
//! 片側の名前は id.def の 1 行（`品詞1,品詞2,品詞3,品詞4,活用型,活用形,語彙`）。
//!
//! IPAdic の品詞の区分に従う。UniDic（Sudachi）と区分が違う語があっても、文節の区切りや内容語の判定を Sudachi 版に
//! 合わせることはしない（2026-12-27 ユーザー決定）。非自立にするのは、品詞2 が 非自立 の語、動詞の接尾、助動詞の語幹と、
//! 例外の「する」だけ（IPAdic では 動詞,自立 だが、「変換する」を 1 文節にする）。

use ikari_dict_format::split_pos_pair_name;

use super::{ConjForm, PosAttr, PosClass, PosFlags, PosSide, ProperKind};

const FIELD_SEPARATOR: char = ',';
/// 値のない列
const EMPTY_FIELD: &str = "*";
/// 補助的な語の品詞2
const DEPENDENT_POS2: &str = "非自立";
/// 助動詞の語幹（よう、そう）の品詞3。品詞2 は 非自立（よう）、接尾（食べ「そう」）、特殊（食べる「そう」）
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
/// 「する」の活用型。動詞,自立 のうち、これだけを非自立として扱う。ある・なる・いる などの補助の用法には別に 動詞,非自立 の
/// ID があるので、自立の側は内容語のままにする（表記で割れない。「有る」「在る」は 五段動詞 の ID しか持たない）
const SURU_CONJ_TYPE: &str = "サ変・スル";
/// 助詞に続けて補助的にも使う 動詞,自立 の (活用型, 語彙)。に「なる」、が「ある」は、連接のコストでいつも自立の側が選ばれる。
/// 五段・ラ行 の いる は「要る」「入る」なので入れない
const AUXILIARY_USE_VERBS: [(&str, &str); 3] = [
    (RA_ROW_GODAN, "ある"),
    (RA_ROW_GODAN, "なる"),
    ("一段", "いる"),
];
/// 断定の助動詞（だ、です、じゃ、や）の活用型。UniDic の `DA_AUX` は 助動詞-ダ だけで、です などを含まない。
/// 使うのは規則 V（`lattice`）の しよう の直後の辺だけで、IPAdic ではその辺を補正しない（直後は必ず助動詞の う）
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
        (ADJECTIVAL_STEM, _) => PosClass::AdjectivalNoun,
        _ if is_aux_stem(f) => PosClass::AdjectivalNoun,
        ("接尾", _) => PosClass::Suffix,
        (DEPENDENT_POS2, _) if NOMINALIZER_LEXEMES.contains(&f.lexeme) => PosClass::Particle,
        _ => PosClass::Noun,
    }
}

/// だ が付いて助動詞（ようだ、そうだ、みたいだ、ふうだ）になる語幹か。みたい・ふう の品詞3 は 形容動詞語幹
fn is_aux_stem(f: &Fields<'_>) -> bool {
    f.pos3 == AUX_STEM_POS3 || (f.pos2 == DEPENDENT_POS2 && f.pos3 == ADJECTIVAL_STEM)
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
    // 意志形は「書こ」（未然ウ接続）＋「う」。語の右端は「う」なので、UniDic の「書こう」と同じ意志形にする。
    // 「がんばろー」の「ー」「～」も 助動詞 だが、「おいしー」のような意志形でない語にも付くので、基本形（終止形）のままにする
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

/// 補助的に使われうる語か。左の語が言い切っていなければ、同じ文節に付ける（`SegmentRole::Dependent`）。
///
/// 助動詞の語幹は、品詞2 によらずすべて含める。ようだ・そうだ・みたいだ は助動詞なので、「食べること」と同じく
/// 「食べるよう」「食べるみたい」「食べそう」も 1 文節にする
fn is_dependent(class: PosClass, f: &Fields<'_>) -> bool {
    f.pos2 == DEPENDENT_POS2
        || is_aux_stem(f)
        || (class == PosClass::Verb && (f.pos2 == "接尾" || f.conj_type == SURU_CONJ_TYPE))
}

fn flags_of(class: PosClass, f: &Fields<'_>) -> PosFlags {
    let is_noun = class == PosClass::Noun;
    let is_suffix = class == PosClass::Suffix;
    let dependent = is_dependent(class, f);
    let numeral = is_noun && f.pos2 == "数";
    let content = match class {
        // 形式名詞（こと、とき、ため）だけは、非自立でも内容語。文節では前の語に付くが、「事／こと」「時／とき」の
        // 書き分けは書き手の好みなので、学習の対象に残す。ほかの非自立（補助の用言、助動詞の語幹）は助動詞と同じ働きなので外す
        PosClass::Noun => !numeral,
        PosClass::Verb | PosClass::Adjective | PosClass::AdjectivalNoun => !dependent,
        PosClass::Adverb => true,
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
        .with_if(PosFlags::AUX_STEM, is_aux_stem(f))
        .with_if(PosFlags::CONTENT, content)
        .with_if(
            PosFlags::AUXILIARY_USE,
            class == PosClass::Verb
                && f.pos2 == "自立"
                && AUXILIARY_USE_VERBS.contains(&(f.conj_type, f.lexeme)),
        )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;

    use super::*;
    use crate::pos::{PosScheme, SegmentRole, clause_starts};

    const NONE: PosFlags = PosFlags::EMPTY;
    const CONTENT: PosFlags = PosFlags::CONTENT;
    const DEPENDENT: PosFlags = PosFlags::DEPENDENT;
    const AUXILIARY_USE: PosFlags = PosFlags::AUXILIARY_USE.union(PosFlags::CONTENT);
    const NOMINAL: PosFlags = PosFlags::NOMINAL_SUFFIX;
    const AUX_STEM: PosFlags = PosFlags::AUX_STEM.union(PosFlags::DEPENDENT);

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
            row(KOTO, C::Noun, F::None, DEPENDENT.union(CONTENT)),
            row(NO_NOMINALIZER, C::Particle, F::None, DEPENDENT),
            row(
                "名詞,非自立,助動詞語幹,*,*,*,よう",
                C::AdjectivalNoun,
                F::None,
                AUX_STEM,
            ),
            row(
                "名詞,接尾,助動詞語幹,*,*,*,そう",
                C::AdjectivalNoun,
                F::None,
                AUX_STEM,
            ),
            row(
                "名詞,特殊,助動詞語幹,*,*,*,*",
                C::AdjectivalNoun,
                F::None,
                AUX_STEM,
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
            // する だけが、自立でも非自立の扱い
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
                AUXILIARY_USE,
            ),
            row(
                "動詞,自立,*,*,五段・ラ行,基本形,いる",
                C::Verb,
                F::Terminal,
                CONTENT,
            ),
            row(
                "動詞,自立,*,*,カ変・来ル,基本形,来る",
                C::Verb,
                F::Terminal,
                CONTENT,
            ),
            row(
                "動詞,自立,*,*,カ変・クル,基本形,来る",
                C::Verb,
                F::Terminal,
                CONTENT,
            ),
            row(
                "動詞,自立,*,*,五段・カ行促音便,基本形,行く",
                C::Verb,
                F::Terminal,
                CONTENT,
            ),
            row(
                "動詞,自立,*,*,五段・カ行促音便ユク,基本形,*",
                C::Verb,
                F::Terminal,
                CONTENT,
            ),
            row(
                "動詞,自立,*,*,五段・ラ行,基本形,ある",
                C::Verb,
                F::Terminal,
                AUXILIARY_USE,
            ),
            row(
                "動詞,自立,*,*,五段・ラ行,基本形,なる",
                C::Verb,
                F::Terminal,
                AUXILIARY_USE,
            ),
            row(
                "動詞,自立,*,*,五段動詞,基本形,*",
                C::Verb,
                F::Terminal,
                CONTENT,
            ),
            row(
                "動詞,自立,*,*,一段,基本形,できる",
                C::Verb,
                F::Terminal,
                CONTENT,
            ),
            row(
                "動詞,自立,*,*,一段・クレル,基本形,*",
                C::Verb,
                F::Terminal,
                CONTENT,
            ),
            row(
                "動詞,自立,*,*,五段・ラ行特殊,基本形,*",
                C::Verb,
                F::Terminal,
                CONTENT,
            ),
            row(
                "動詞,自立,*,*,ラ変,体言接続,*",
                C::Verb,
                F::Terminal,
                CONTENT,
            ),
            row(
                "形容詞,自立,*,*,形容詞・アウオ段,基本形,よい",
                C::Adjective,
                F::Terminal,
                CONTENT,
            ),
            row(
                "形容詞,自立,*,*,形容詞・イイ,基本形,いい",
                C::Adjective,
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
                CONTENT,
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
        let words: Vec<_> = names
            .iter()
            .map(|n| classify(n).clause_word(PosScheme::IpaDic, ""))
            .collect();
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

    /// (品詞名, 読み) の並びの、文節ごとの語数
    fn clauses_r(words: &[(&str, &str)]) -> Vec<usize> {
        let words: Vec<_> = words
            .iter()
            .map(|(n, r)| classify(n).clause_word(PosScheme::IpaDic, r))
            .collect();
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

    /// ADR 0096 §3.5。接続助詞（`助詞,接続助詞`）の「て」「で」のあとの補助の用言（`動詞,非自立`、`形容詞,非自立`）は新しい文節
    #[test]
    fn auxiliary_predicate_after_te_starts_a_clause() {
        let hoshii = "形容詞,非自立,*,*,形容詞・アウオ段,基本形,ほしい";
        let kudasaru = "動詞,非自立,*,*,五段・ラ行特殊,命令ｉ,くださる";
        // かいて | いる、へんこうして | ほしい、おしえて | ください
        assert_eq!(
            clauses_r(&[(VERB_CONTINUATIVE, "かい"), (TE, "て"), (IRU, "いる")]),
            [2, 1]
        );
        assert_eq!(
            clauses_r(&[(SURU, "し"), (TE, "て"), (hoshii, "ほしい")]),
            [2, 1]
        );
        assert_eq!(
            clauses_r(&[
                (VERB_CONTINUATIVE, "おしえ"),
                (TE, "て"),
                (kudasaru, "ください")
            ]),
            [2, 1]
        );
        // ほうこくして | おいて | ください
        assert_eq!(
            clauses_r(&[
                (SURU, "し"),
                (TE, "て"),
                (IRU, "おい"),
                (TE, "て"),
                (kudasaru, "ください"),
            ]),
            [2, 2, 1]
        );
        // 「する」（サ変・スル）は 動詞,自立 でも補助的に使われうる語（`is_dependent`）なので、分かれる
        assert_eq!(
            clauses_r(&[(VERB_CONTINUATIVE, "み"), (TE, "て"), (SURU, "する")]),
            [2, 1]
        );
        // 「で」（音便）
        assert_eq!(
            clauses_r(&[(VERB_CONTINUATIVE, "よん"), (TE, "で"), (IRU, "いる")]),
            [2, 1]
        );
    }

    #[test]
    fn te_rule_does_not_touch_other_words() {
        // ば、ながら、ので などの接続助詞は今まで通り（付ける）
        for reading in ["ば", "ながら", "ので", "たり"] {
            assert_eq!(
                clauses_r(&[(VERB_CONTINUATIVE, "よめ"), (TE, reading), (IRU, "いる")]),
                [3],
                "{reading}"
            );
        }
        // 名詞（こと）、助動詞（ない）は付けたまま
        assert_eq!(
            clauses_r(&[(VERB_CONTINUATIVE, "たべ"), (TE, "て"), (KOTO, "こと")]),
            [3]
        );
        assert_eq!(
            clauses_r(&[(VERB_CONTINUATIVE, "かえ"), (TE, "て"), (DA, "ない")]),
            [3]
        );
        // 先頭の「て」から始まる読み（てほしい）は、「て」だけの文節にしない
        let hoshii = "形容詞,非自立,*,*,形容詞・アウオ段,基本形,ほしい";
        assert_eq!(clauses_r(&[(TE, "て"), (hoshii, "ほしい")]), [2]);
    }

    #[test]
    fn words_are_grouped_into_clauses() {
        let suffix = "名詞,接尾,一般,*,*,*,者";
        let adjectival_suffix = "名詞,接尾,形容動詞語幹,*,*,*,的";
        let prefix = "接頭詞,名詞接続,*,*,*,*,*";
        // 変換する
        assert_eq!(clauses(&[SAHEN, SURU]), [2]);
        // 変換を | する
        assert_eq!(clauses(&[SAHEN, WO, SURU]), [2, 1]);
        // 食べている。読みなしの `clauses` では「て」と判定されないので 1 文節（「て」のあとの規則は別のテスト）
        assert_eq!(clauses(&[VERB_CONTINUATIVE, TE, IRU]), [3]);
        // 食べるのだ
        assert_eq!(clauses(&[VERB, NO_NOMINALIZER, DA]), [3]);
        // 食べること
        assert_eq!(clauses(&[VERB, KOTO]), [2]);
        // 助動詞の語幹も、形式名詞と同じく前の用言に付く: 食べるよう / 食べるみたい / 食べそう / 食べるそう
        for stem in [
            "名詞,非自立,助動詞語幹,*,*,*,よう",
            "名詞,非自立,形容動詞語幹,*,*,*,みたい",
            "名詞,特殊,助動詞語幹,*,*,*,*",
        ] {
            assert_eq!(clauses(&[VERB, stem, DA]), [3], "{stem}");
        }
        let appearance = "名詞,接尾,助動詞語幹,*,*,*,そう";
        assert_eq!(clauses(&[VERB_CONTINUATIVE, appearance, DA]), [3]);
        // 自立の用言は前の語に付かない: 変換 | できる
        let dekiru = "動詞,自立,*,*,一段,基本形,できる";
        assert_eq!(clauses(&[SAHEN, dekiru]), [1, 1]);
        // 食べる | 人
        assert_eq!(clauses(&[VERB, NOUN]), [1, 1]);
        // 開発者名簿 / 科学的 | 方法 / 新方式
        assert_eq!(clauses(&[NOUN, suffix, NOUN]), [3]);
        assert_eq!(clauses(&[NOUN, adjectival_suffix, NOUN]), [2, 1]);
        assert_eq!(clauses(&[prefix, NOUN]), [2]);
        // 何度 | 見る / 最優先 | 考える。接頭詞で始まる複合語は、次の語を取り込まない
        let how_many = "接頭詞,数接続,*,*,*,*,何>名詞,接尾,助数詞,*,*,*,*";
        let top_priority = "接頭詞,名詞接続,*,*,*,*,最>名詞,サ変接続,*,*,*,*,*";
        assert_eq!(clauses(&[how_many, VERB]), [1, 1]);
        assert_eq!(clauses(&[top_priority, VERB]), [1, 1]);
        // 最優先する
        assert_eq!(clauses(&[top_priority, SURU]), [2]);
        // 昨日 | 同じ場所
        let same_place = "連体詞,*,*,*,*,*,同じ>名詞,一般,*,*,*,*,*";
        assert_eq!(clauses(&[NOUN, same_place]), [1, 1]);
    }

    /// (品詞1, 品詞2, 品詞3) ごとの期待。ここにない組が id.def にあれば失敗する。同じ組の中で違う語は `EXCEPTIONS`
    const CATEGORIES: &[(&str, PosClass, PosFlags)] = {
        use PosClass as C;
        const COUNTER: PosFlags = NOMINAL.union(PosFlags::COUNTER_SUFFIX);
        const FORMAL_NOUN: PosFlags = DEPENDENT.union(CONTENT);
        &[
            ("BOS/EOS,*,*", C::Other, NONE),
            ("その他,間投,*", C::Interjection, NONE),
            ("フィラー,*,*", C::Interjection, NONE),
            ("感動詞,*,*", C::Interjection, NONE),
            ("接続詞,*,*", C::Conjunction, NONE),
            ("連体詞,*,*", C::Adnominal, NONE),
            ("助動詞,*,*", C::AuxVerb, NONE),
            (
                "助詞,接続助詞,*",
                C::Particle,
                PosFlags::CONNECTIVE_PARTICLE,
            ),
            (
                "助詞,接続助詞,一般",
                C::Particle,
                PosFlags::CONNECTIVE_PARTICLE,
            ),
            ("副詞,一般,*", C::Adverb, CONTENT),
            ("副詞,助詞類接続,*", C::Adverb, CONTENT),
            ("接頭詞,動詞接続,*", C::Prefix, NONE),
            ("接頭詞,名詞接続,*", C::Prefix, NONE),
            ("接頭詞,形容詞接続,*", C::Prefix, NONE),
            ("接頭詞,数接続,*", C::Prefix, NONE),
            ("記号,アルファベット,*", C::Symbol, NONE),
            ("記号,一般,*", C::Punctuation, NONE),
            ("記号,句点,*", C::Punctuation, NONE),
            ("記号,読点,*", C::Punctuation, NONE),
            ("記号,括弧開,*", C::Punctuation, NONE),
            ("記号,括弧閉,*", C::Punctuation, NONE),
            ("動詞,自立,*", C::Verb, CONTENT),
            ("動詞,非自立,*", C::Verb, DEPENDENT),
            ("動詞,接尾,*", C::AuxVerb, NONE),
            ("形容詞,自立,*", C::Adjective, CONTENT),
            ("形容詞,非自立,*", C::Adjective, DEPENDENT),
            ("形容詞,接尾,*", C::Suffix, NONE),
            ("名詞,一般,*", C::Noun, CONTENT),
            ("名詞,副詞可能,*", C::Noun, CONTENT),
            (
                "名詞,サ変接続,*",
                C::Noun,
                CONTENT.union(PosFlags::SAHEN_NOUN),
            ),
            ("名詞,形容動詞語幹,*", C::AdjectivalNoun, CONTENT),
            ("名詞,ナイ形容詞語幹,*", C::Noun, CONTENT),
            ("名詞,動詞非自立的,*", C::Noun, CONTENT),
            ("名詞,接続詞的,*", C::Noun, CONTENT),
            ("名詞,引用文字列,*", C::Noun, CONTENT),
            ("名詞,接尾可能,人名", C::Noun, CONTENT),
            ("名詞,固有名詞,一般", C::Noun, CONTENT),
            ("名詞,固有名詞,人名", C::Noun, CONTENT),
            ("名詞,固有名詞,地域", C::Noun, CONTENT),
            ("名詞,固有名詞,組織", C::Noun, CONTENT),
            ("名詞,代名詞,一般", C::Pronoun, NONE),
            ("名詞,代名詞,副詞可能", C::Pronoun, NONE),
            ("名詞,代名詞,場所", C::Pronoun, NONE),
            ("名詞,代名詞,対象", C::Pronoun, NONE),
            ("名詞,代名詞,対象・場所", C::Pronoun, NONE),
            ("名詞,代名詞,縮約", C::Pronoun, NONE),
            ("名詞,数,*", C::Noun, PosFlags::NUMERAL),
            ("名詞,数,アラビア数字", C::Noun, PosFlags::NUMERAL),
            ("名詞,数,漢数字", C::Noun, PosFlags::NUMERAL),
            ("名詞,数,区切り文字", C::Punctuation, NONE),
            ("名詞,非自立,一般", C::Noun, FORMAL_NOUN),
            ("名詞,非自立,副詞可能", C::Noun, FORMAL_NOUN),
            ("名詞,非自立,助動詞語幹", C::AdjectivalNoun, AUX_STEM),
            ("名詞,非自立,形容動詞語幹", C::AdjectivalNoun, AUX_STEM),
            ("名詞,接尾,助動詞語幹", C::AdjectivalNoun, AUX_STEM),
            ("名詞,特殊,助動詞語幹", C::AdjectivalNoun, AUX_STEM),
            ("名詞,接尾,形容動詞語幹", C::Suffix, NONE),
            ("名詞,接尾,一般", C::Suffix, NOMINAL),
            ("名詞,接尾,サ変接続", C::Suffix, NOMINAL),
            ("名詞,接尾,人名", C::Suffix, NOMINAL),
            ("名詞,接尾,副詞可能", C::Suffix, NOMINAL),
            ("名詞,接尾,地域", C::Suffix, NOMINAL),
            ("名詞,接尾,特殊", C::Suffix, NOMINAL),
            ("名詞,接尾,助数詞", C::Suffix, COUNTER),
        ]
    };

    /// 活用型の列と語彙の列の位置
    const CONJ_TYPE: usize = 4;
    const LEXEME: usize = 6;

    /// 同じ (品詞1, 品詞2, 品詞3) の中で期待が違う語: (組, 列, 値, 大分類, フラグ)。分類の側の定数は使わず、書き下す
    const EXCEPTIONS: &[(&str, usize, &[&str], PosClass, PosFlags)] = {
        use PosClass as C;
        const COUNTER_NOUN: PosFlags = CONTENT.union(PosFlags::COUNTER_NOUN);
        &[
            (
                "名詞,一般,*",
                LEXEME,
                &["件", "年", "月", "目", "間", "手"],
                C::Noun,
                COUNTER_NOUN,
            ),
            ("名詞,副詞可能,*", LEXEME, &["時間"], C::Noun, COUNTER_NOUN),
            (
                "名詞,非自立,一般",
                LEXEME,
                &["の", "のん", "ん", "ン"],
                C::Particle,
                DEPENDENT,
            ),
            (
                "助動詞,*,*",
                CONJ_TYPE,
                &["特殊・ダ", "特殊・デス", "特殊・ジャ", "特殊・ヤ"],
                C::AuxVerb,
                PosFlags::DA_AUX,
            ),
            (
                "動詞,自立,*",
                CONJ_TYPE,
                &["サ変・スル"],
                C::Verb,
                DEPENDENT.union(PosFlags::SURU_VERB),
            ),
            (
                "動詞,自立,*",
                CONJ_TYPE,
                &["サ変"],
                C::Verb,
                CONTENT.union(PosFlags::SURU_VERB),
            ),
            (
                "動詞,自立,*",
                LEXEME,
                &["ある", "なる"],
                C::Verb,
                AUXILIARY_USE,
            ),
            ("動詞,接尾,*", CONJ_TYPE, &["五段・ラ行"], C::Suffix, NONE),
            ("動詞,接尾,*", LEXEME, &["付ける"], C::Verb, DEPENDENT),
        ]
    };

    /// id.def の行の期待。助詞は品詞2・品詞3 の種類が多く、接続助詞のほかは同じなので、品詞1 だけで決める
    fn expected_class_and_flags(name: &str) -> Option<(PosClass, PosFlags)> {
        let columns: Vec<&str> = name.split(FIELD_SEPARATOR).collect();
        let category = columns[..3].join(",");
        // 「いる」は 2 語ある。五段・ラ行（要る、入る）は普通の動詞、一段（居る）は補助にも使う
        if category == "動詞,自立,*" && columns[CONJ_TYPE] == "一段" && columns[LEXEME] == "いる"
        {
            return Some((PosClass::Verb, AUXILIARY_USE));
        }
        EXCEPTIONS
            .iter()
            .find(|(c, column, values, ..)| *c == category && values.contains(&columns[*column]))
            .map(|&(.., class, flags)| (class, flags))
            .or_else(|| {
                CATEGORIES
                    .iter()
                    .find(|(c, ..)| *c == category)
                    .map(|&(_, class, flags)| (class, flags))
            })
            .or_else(|| (columns[0] == "助詞").then_some((PosClass::Particle, NONE)))
    }

    #[test]
    fn representative_rows_match_the_category_table() {
        for (name, class, _, _, flags) in expected_sides() {
            assert_eq!(
                expected_class_and_flags(name),
                Some((class, flags)),
                "{name}"
            );
        }
    }

    /// Mozc の実物のディレクトリのファイル
    fn read_mozc_file(file_name: &str) -> String {
        let dir = std::env::var_os("IKARI_MOZC_RAW")
            .expect("IKARI_MOZC_RAW is required (a directory with Mozc's raw dictionary)");
        std::fs::read_to_string(Path::new(&dir).join(file_name)).unwrap()
    }

    /// id.def の品詞名（添字が ID）
    fn id_def_names(text: &str) -> Vec<&str> {
        text.lines()
            .filter(|line| !line.is_empty())
            .enumerate()
            .map(|(i, line)| {
                let (id, name) = line.split_once(' ').expect("`ID name`");
                assert_eq!(id.parse(), Ok(i));
                name
            })
            .collect()
    }

    const ALL_FLAGS: [(&str, PosFlags); 12] = [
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
        ("AUXILIARY_USE", PosFlags::AUXILIARY_USE),
    ];

    /// 実物の id.def の全行の大分類とフラグが、期待の表と同じか。分布を表示する
    #[test]
    #[ignore = "needs IKARI_MOZC_RAW (a directory with Mozc's id.def)"]
    fn real_id_def_matches_the_category_table() {
        let text = read_mozc_file("id.def");
        let names = id_def_names(&text);
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut mismatches = Vec::new();
        for name in &names {
            let attr = classify(name);
            assert_eq!(attr.head, attr.tail, "{name}");
            let side = attr.head;
            if expected_class_and_flags(name) != Some((side.class, side.flags)) {
                mismatches.push(format!("{name}: {:?} {:?}", side.class, side.flags));
            }
            // 活用形の列がある行は、必ずどれかの活用形になる
            let conj_form = Fields::parse(name).conj_form;
            assert_eq!(
                conj_form == EMPTY_FIELD,
                side.form == ConjForm::None,
                "{name}"
            );
            *counts.entry(format!("class {:?}", side.class)).or_default() += 1;
            *counts.entry(format!("form {:?}", side.form)).or_default() += 1;
            for (flag_name, flag) in ALL_FLAGS {
                if side.has(flag) {
                    *counts.entry(format!("flag {flag_name}")).or_default() += 1;
                }
            }
        }
        eprintln!("rows: {}\n{counts:#?}", names.len());
        assert!(
            mismatches.is_empty(),
            "{} rows:\n{}",
            mismatches.len(),
            mismatches.join("\n")
        );
        // 代表の行が、実物の id.def にそのままある
        assert!(names.contains(&NUMERAL_POS_NAME.unwrap()));
        for (name, ..) in expected_sides() {
            assert!(names.contains(&name), "{name}");
        }
    }

    /// 分類が名指しする語彙・活用型と、期待の表の組が、実物の id.def にある（綴りの誤りや、Mozc の側の変更に気づくため）
    #[test]
    #[ignore = "needs IKARI_MOZC_RAW (a directory with Mozc's id.def)"]
    fn real_id_def_has_every_named_value() {
        let text = read_mozc_file("id.def");
        let names = id_def_names(&text);
        let rows: Vec<Fields<'_>> = names.iter().map(|name| Fields::parse(name)).collect();
        let assert_some = |what: &str, found: &dyn Fn(&Fields<'_>) -> bool| {
            assert!(rows.iter().any(found), "not in id.def: {what}");
        };
        for lexeme in NOMINALIZER_LEXEMES {
            assert_some(lexeme, &|f| {
                f.pos1 == "名詞" && f.pos2 == DEPENDENT_POS2 && f.lexeme == lexeme
            });
        }
        for lexeme in COUNTER_NOUN_LEXEMES {
            assert_some(lexeme, &|f| {
                f.pos1 == "名詞" && matches!(f.pos2, "一般" | "副詞可能") && f.lexeme == lexeme
            });
        }
        for conj_type in COPULA_CONJ_TYPES {
            assert_some(conj_type, &|f| {
                f.pos1 == "助動詞" && f.conj_type == conj_type
            });
        }
        for prefix in LITERARY_CONJ_TYPE_PREFIXES {
            assert_some(prefix, &|f| {
                f.conj_type.starts_with(prefix) && f.conj_form.starts_with("仮定")
            });
        }
        assert_some(SURU_CONJ_TYPE, &|f| {
            f.pos1 == "動詞" && f.pos2 == "自立" && f.conj_type == SURU_CONJ_TYPE
        });
        for (conj_type, lexeme) in AUXILIARY_USE_VERBS {
            assert_some(lexeme, &|f| {
                f.pos1 == "動詞"
                    && f.pos2 == "自立"
                    && f.conj_type == conj_type
                    && f.lexeme == lexeme
            });
        }
        assert_some("動詞,接尾 の 五段・ラ行", &|f| {
            f.pos1 == "動詞" && f.pos2 == "接尾" && f.conj_type == RA_ROW_GODAN
        });
        assert_some("付ける", &|f| f.pos2 == "接尾" && f.lexeme == "付ける");
        assert_some("う", &|f| f.pos1 == "助動詞" && f.lexeme == "う");

        let has_row = |category: &str, column: usize, value: Option<&str>| {
            names.iter().any(|name| {
                let columns: Vec<&str> = name.split(FIELD_SEPARATOR).collect();
                columns[..3].join(",") == category && value.is_none_or(|v| columns[column] == v)
            })
        };
        for (category, ..) in CATEGORIES {
            assert!(has_row(category, 0, None), "not in id.def: {category}");
        }
        for (category, column, values, ..) in EXCEPTIONS {
            for value in *values {
                assert!(
                    has_row(category, *column, Some(value)),
                    "not in id.def: {category} {value}"
                );
            }
        }
    }

    /// 実物の辞書の語の期待: (読み, 表記, 大分類の名前, 文節での役割, 内容語か)。同じ読みと表記の行は、最安の行で比べる
    const REAL_WORDS: &[(&str, &str, &str, SegmentRole, bool)] = {
        use SegmentRole as R;
        &[
            // 自立の「いい」と非自立の「イイ」で割れない
            ("いいしょうぶ", "いい勝負", "名詞", R::Start, true),
            ("いいしょうぶ", "イイ勝負", "名詞", R::Start, true),
            ("いいひと", "いい人", "名詞", R::Start, true),
            // 動詞で始まる名詞と、1 つの品詞の名詞で割れない
            ("こげちゃ", "こげ茶", "名詞", R::Start, true),
            ("こげちゃ", "焦げ茶", "名詞", R::Compound, true),
            ("しきりいた", "仕切り板", "名詞", R::Start, true),
            ("しきりいた", "仕切板", "名詞", R::Compound, true),
            // 接頭詞で始まる語
            ("ふひつよう", "不必要", "形状詞", R::Start, true),
            ("ひかがくてき", "非科学的", "名詞", R::Compound, true),
            ("かがくてき", "科学的", "名詞", R::Compound, true),
            ("およみに", "お読みに", "名詞", R::Start, true),
            ("おききに", "お聞きに", "名詞", R::Start, true),
            // 数で始まる語
            ("にじそうさく", "二次創作", "名詞", R::Compound, true),
            ("にそくほこう", "二足歩行", "名詞", R::Compound, true),
            ("さんねんご", "三年後", "名詞", R::Compound, false),
        ]
    };

    /// 読みが「いい」で始まり、表記の「いい」と「イイ」だけが違う語のうち、役割が割れてよい割合の上限（%）
    const MAX_SPLIT_PERCENT: usize = 5;

    /// 実物の辞書の代表の語が、期待の表と同じか。語の数で見た分布を表示する
    #[test]
    #[ignore = "needs IKARI_MOZC_RAW (a directory with Mozc's id.def and dictionary00-09.txt)"]
    fn real_dictionary_words_match_the_expected_roles() {
        const DICTIONARY_FILES: usize = 10;
        let id_def = read_mozc_file("id.def");
        let sides: Vec<PosSide> = id_def_names(&id_def)
            .into_iter()
            .map(classify_side)
            .collect();
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        // (読み, 表記) ごとの最安の行
        let mut cheapest: BTreeMap<(String, String), (i32, PosAttr)> = BTreeMap::new();
        for i in 0..DICTIONARY_FILES {
            for line in read_mozc_file(&format!("dictionary{i:02}.txt")).lines() {
                let columns: Vec<&str> = line.split('\t').collect();
                let id = |column: usize| columns[column].parse::<usize>().unwrap();
                let (left, right) = (id(1), id(2));
                let attr = PosAttr {
                    head: sides[left],
                    tail: sides[right],
                };
                let kind = if left == right { "same" } else { "pair" };
                for value in [
                    format!("role {:?}", attr.segment_role()),
                    format!("content {}", attr.is_content()),
                    format!("label {}", attr.label()),
                ] {
                    *counts.entry(format!("{kind} {value}")).or_default() += 1;
                }
                if !attr.is_content() && attr.tail.has(PosFlags::CONTENT) {
                    *counts
                        .entry(format!("content only at the tail: {:?}", attr.head.class))
                        .or_default() += 1;
                }
                let (reading, surface) = (columns[0], columns[4]);
                let wanted = reading.starts_with("いい")
                    || REAL_WORDS.iter().any(|w| (w.0, w.1) == (reading, surface));
                if wanted {
                    let cost = columns[3].parse().unwrap();
                    let best = cheapest
                        .entry((reading.to_owned(), surface.to_owned()))
                        .or_insert((cost, attr));
                    if cost < best.0 {
                        *best = (cost, attr);
                    }
                }
            }
        }
        eprintln!("{counts:#?}");
        for &(reading, surface, label, role, content) in REAL_WORDS {
            let (_, attr) = cheapest
                .get(&(reading.to_owned(), surface.to_owned()))
                .unwrap_or_else(|| panic!("not in the dictionary: {surface}"));
            assert_eq!(
                (attr.label(), attr.segment_role(), attr.is_content()),
                (label, role, content),
                "{surface}"
            );
        }
        let mut pairs = 0;
        let mut split = Vec::new();
        for ((reading, surface), (_, katakana)) in &cheapest {
            let Some(rest) = surface.strip_prefix("イイ") else {
                continue;
            };
            if let Some((_, hiragana)) = cheapest.get(&(reading.clone(), format!("いい{rest}"))) {
                pairs += 1;
                if !hiragana.same_word_role(*katakana) {
                    split.push(format!(
                        "{surface}: いい {} / イイ {}",
                        hiragana.label(),
                        katakana.label()
                    ));
                }
            }
        }
        eprintln!("いい / イイ: {pairs} pairs, split: {split:#?}");
        assert!(pairs > 0);
        assert!(split.len() * 100 <= pairs * MAX_SPLIT_PERCENT, "{split:#?}");
    }
}
