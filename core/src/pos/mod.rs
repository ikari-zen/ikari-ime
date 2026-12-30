//! 品詞の属性。変換の判定は、品詞名の文字列ではなく、ここの `PosAttr`（`Grammar::pos_attr`）を見る。
//!
//! 品詞名を読むのは、体系ごとの分類（`unidic`、`ipadic`）だけにする。分類は文法を開くとき（または品詞を足すとき）に
//! 1 回だけ行い、変換のときは表を引くだけにする。

mod by_name;
mod clause;
mod ipadic;
mod unidic;

pub use by_name::{
    closes_phrase, is_content_word, joins_following_noun, pos1, same_word_role, segment_role,
};
pub use clause::{ClauseWord, SegmentRole, clause_starts};
pub use ikari_dict_format::PosScheme;

/// 品詞の大分類
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PosClass {
    Noun,
    Verb,
    Adjective,
    /// 形状詞（形容動詞の語幹）
    AdjectivalNoun,
    Adverb,
    Particle,
    AuxVerb,
    Prefix,
    Suffix,
    /// 連体詞
    Adnominal,
    Conjunction,
    Interjection,
    Pronoun,
    /// 記号（文字など。句読点や括弧は `Punctuation`）
    Symbol,
    /// 補助記号
    Punctuation,
    Whitespace,
    /// 表にない品詞、品詞名が分からない語
    #[default]
    Other,
}

impl PosClass {
    /// 分類の名前。UniDic の品詞1 と同じ文字列。学習の特徴量のハッシュに入るので変えない
    /// （`Other` は対応する品詞1 がない。実物の辞書には現れない）。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Noun => "名詞",
            Self::Verb => "動詞",
            Self::Adjective => "形容詞",
            Self::AdjectivalNoun => "形状詞",
            Self::Adverb => "副詞",
            Self::Particle => "助詞",
            Self::AuxVerb => "助動詞",
            Self::Prefix => "接頭辞",
            Self::Suffix => "接尾辞",
            Self::Adnominal => "連体詞",
            Self::Conjunction => "接続詞",
            Self::Interjection => "感動詞",
            Self::Pronoun => "代名詞",
            Self::Symbol => "記号",
            Self::Punctuation => "補助記号",
            Self::Whitespace => "空白",
            Self::Other => "他",
        }
    }
}

/// 活用形（詳細は見ない）
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ConjForm {
    /// 終止形と連体形（区別しない）
    Terminal,
    /// 連用形
    Continuative,
    /// 未然形
    Irrealis,
    /// 仮定形
    Conditional,
    /// 已然形（文語）。仮定形と違い「続く形」に数えないので分ける
    Realis,
    /// 命令形
    Imperative,
    /// 意志推量形
    Volitional,
    /// 語幹
    Stem,
    /// ク語法（文語）
    KuForm,
    /// 活用しない
    #[default]
    None,
}

/// 固有名詞の種類
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ProperKind {
    Person,
    Place,
    Organization,
    /// 上のどれでもない固有名詞
    General,
    /// 固有名詞ではない
    #[default]
    None,
}

/// 品詞の細かい性質の集合。種類が少なく演算も「足す」と「含む」だけなので、bitflags は使わない
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct PosFlags(u16);

impl PosFlags {
    pub const EMPTY: Self = Self(0);
    /// 非自立（補助的に使われうる語。UniDic の 非自立可能 は普通の「行く」「ある」も含む。IPAdic では自立と別の品詞）
    pub const DEPENDENT: Self = Self(1 << 0);
    /// 数詞
    pub const NUMERAL: Self = Self(1 << 1);
    /// サ変の名詞（する が付く）。`SAHEN_ADJECTIVAL` の語も含む
    pub const SAHEN_NOUN: Self = Self(1 << 2);
    /// `SAHEN_NOUN` のうち、形状詞にもなる語（UniDic の サ変形状詞可能）
    pub const SAHEN_ADJECTIVAL: Self = Self(1 << 3);
    /// する・す（サ変の動詞と、文語の使役の助動詞 す）
    pub const SURU_VERB: Self = Self(1 << 4);
    /// 助数詞にもなる名詞
    pub const COUNTER_NOUN: Self = Self(1 << 5);
    /// 助数詞の接尾辞
    pub const COUNTER_SUFFIX: Self = Self(1 << 6);
    /// 付いた全体が名詞になる接尾辞（助数詞を含む）
    pub const NOMINAL_SUFFIX: Self = Self(1 << 7);
    /// 接続助詞
    pub const CONNECTIVE_PARTICLE: Self = Self(1 << 8);
    /// 助動詞 だ
    pub const DA_AUX: Self = Self(1 << 9);
    /// 助動詞の語幹にあたる名詞・形状詞（そう、よう、みたい）
    pub const AUX_STEM: Self = Self(1 << 10);
    /// 内容語（学習や文脈の対象）
    pub const CONTENT: Self = Self(1 << 11);
    /// 助詞に続けて補助的にも使う、内容語の動詞（IPAdic の 動詞,自立 の ある・なる・いる）。UniDic では、これらは
    /// `DEPENDENT` で内容語ではないので付けない
    pub const AUXILIARY_USE: Self = Self(1 << 12);

    /// `other` の性質をすべて持つか
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// 両方の性質を合わせたもの
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// `condition` が真のときだけ `other` を足したもの
    const fn with_if(self, other: Self, condition: bool) -> Self {
        if condition { self.union(other) } else { self }
    }
}

/// 品詞の片側（左 ID または右 ID）の属性
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct PosSide {
    pub class: PosClass,
    pub form: ConjForm,
    pub proper: ProperKind,
    pub flags: PosFlags,
}

impl PosSide {
    pub const fn has(self, flag: PosFlags) -> bool {
        self.flags.contains(flag)
    }

    /// 複合語の右端として語全体を名詞（または形状詞）にするなら、その大分類。活用しない接尾辞（高「さ」、書き「方」、
    /// 科学「的」）は、付いた全体を名詞とみなす。助動詞の語幹（食べ「そう」）は名詞にしない
    fn nominal_class(self) -> Option<PosClass> {
        match self.class {
            PosClass::Noun => Some(PosClass::Noun),
            PosClass::AdjectivalNoun if !self.has(PosFlags::AUX_STEM) => {
                Some(PosClass::AdjectivalNoun)
            }
            PosClass::Suffix if self.form == ConjForm::None => Some(PosClass::Noun),
            _ => None,
        }
    }

    /// 数量を表す語の右端か（第「一」、何「度」）
    fn is_quantity(self) -> bool {
        self.has(PosFlags::NUMERAL) || self.has(PosFlags::COUNTER_SUFFIX)
    }

    /// 普通名詞か（固有名詞、数詞、非自立、助動詞の語幹を除く名詞）
    pub fn is_common_noun(self) -> bool {
        self.class == PosClass::Noun
            && self.proper == ProperKind::None
            && !self.has(PosFlags::NUMERAL)
            && !self.has(PosFlags::DEPENDENT)
            && !self.has(PosFlags::AUX_STEM)
    }
}

/// 「て」のあとの規則（ADR 0096 §3.5）を使う品詞の体系。Sudachi 版（UniDic）の区切りは、まだ変えない（同 §7）
const TE_RULE_SCHEME: PosScheme = PosScheme::IpaDic;
/// 接続助詞の「て」（音便の「で」を含む）の読み。「ば」「ながら」「ので」などは対象にしない
const TE_READINGS: [&str; 2] = ["て", "で"];

/// 品詞（pos_id）の属性。
///
/// Mozc の辞書には左右の ID の品詞が違う語（複合語）があるので、両側を分けて持つ。左側とのつながり（文節の先頭か、
/// 内容語か、大分類）は `head`、右側とのつながり（活用形、後ろに名詞が付くか）は `tail` を見る。UniDic では同じ値。
///
/// 例外は、語の中心が右側にある複合語（再＋起動、同じ＋場所、いい＋勝負、書き＋方、二次＋創作）。左端だけを見ると、語全体が
/// 接頭詞や用言や数詞に見えてしまう。大分類（`label`、`same_word_role`）と内容語か（`is_content`）は右側も見て決める。
/// 用言の自立・非自立では分けない（Mozc では「いい」が自立、「イイ」が非自立で、表記だけで割れてしまう）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct PosAttr {
    /// 左 ID 由来
    pub head: PosSide,
    /// 右 ID 由来
    pub tail: PosSide,
}

impl PosAttr {
    /// 品詞名が分からない（pos_id が範囲外など）ときの値
    pub const UNKNOWN: Self = Self::uniform(PosSide {
        class: PosClass::Other,
        form: ConjForm::None,
        proper: ProperKind::None,
        flags: PosFlags::EMPTY,
    });

    /// 左右が同じ品詞
    pub const fn uniform(side: PosSide) -> Self {
        Self {
            head: side,
            tail: side,
        }
    }

    /// 品詞名を分類する。文法の実装が表を作るときに使う（変換の途中では `Grammar::pos_attr` を引く）。
    pub fn classify(scheme: PosScheme, pos_name: &str) -> Self {
        match scheme {
            PosScheme::UniDic => unidic::classify(pos_name),
            PosScheme::IpaDic => ipadic::classify(pos_name),
        }
    }

    /// 語全体の大分類。
    ///
    /// - 左端が接頭詞・連体詞・用言で、右端が名詞・接尾辞なら名詞（再起動、同じ場所、いい勝負、こげ茶、書き方）
    /// - 左端が接頭詞・連体詞・形容詞で、右端がほかの内容語や動詞なら右端（お問い合わせ、イイ感じ）。動詞は、右端が補助の用言の
    ///   ことが多い（読みやすい、食べている）ので、左端のまま
    /// - 接頭詞のあとに助詞・助動詞などが来る語は、接頭詞が付いた語が間にある（お読み＋に、不健康＋そう）ので名詞
    fn word_class(self) -> PosClass {
        let head = self.head.class;
        let modifies = matches!(
            head,
            PosClass::Prefix | PosClass::Adnominal | PosClass::Adjective
        );
        if !modifies && head != PosClass::Verb {
            return head;
        }
        if let Some(class) = self.tail.nominal_class() {
            return class;
        }
        if modifies && (self.tail.has(PosFlags::CONTENT) || self.tail.class == PosClass::Verb) {
            return self.tail.class;
        }
        if self.is_prefixed_word() {
            return PosClass::Noun;
        }
        head
    }

    /// 接頭詞で始まる複合語か（接頭詞だけの語ではない）
    fn is_prefixed_word(self) -> bool {
        self.head.class == PosClass::Prefix && self.tail.class != PosClass::Prefix
    }

    /// 語全体の大分類の名前。UniDic では品詞1 と同じ（`pos1`）
    pub fn label(self) -> &'static str {
        self.word_class().label()
    }

    /// 内容語か（`is_content_word`）。左端が内容語でなくても、後ろに内容語を含む複合語は内容語にする。
    /// 数量だけの語（第一、何度、三年後、二十県）は「3回」と同じ扱いで、内容語にしない
    pub fn is_content(self) -> bool {
        if self.head.has(PosFlags::CONTENT) {
            return true;
        }
        match self.head.class {
            PosClass::Prefix => self.is_prefixed_word() && !self.tail.is_quantity(),
            // 右端が接尾辞なら、それより前に内容語を含む
            PosClass::Adnominal | PosClass::Adjective => {
                self.tail.has(PosFlags::CONTENT)
                    || self.tail.class == PosClass::Verb
                    || (self.tail.class == PosClass::Suffix && !self.tail.is_quantity())
            }
            // 二次創作、二足歩行
            PosClass::Noun if self.head.has(PosFlags::NUMERAL) => self.tail.has(PosFlags::CONTENT),
            _ => false,
        }
    }

    /// 助詞に続けて補助的に使う、内容語の動詞か（に「なる」、が「あった」）。後ろに別の内容語を含む語
    /// （あるカード、なりがち、いなくなる）は除く
    pub fn is_auxiliary_use(self) -> bool {
        self.head.has(PosFlags::AUXILIARY_USE)
            && self.word_class() == PosClass::Verb
            && (self.tail.has(PosFlags::AUXILIARY_USE) || !self.tail.has(PosFlags::CONTENT))
    }

    /// 学習の word の加点で「同じ役割の語」とみなすか（`same_word_role`。ADR 0044 §4）。語全体の大分類と右端の活用形で比べる
    pub fn same_word_role(self, other: Self) -> bool {
        self.word_class() == other.word_class() && self.tail.form == other.tail.form
    }

    /// 文節の中での役割（`segment_role`。ADR 0006 §2.2）。未知語は呼ぶ側が `Compound` として扱う
    pub fn segment_role(self) -> SegmentRole {
        match self.head.class {
            PosClass::Particle
            | PosClass::AuxVerb
            | PosClass::Suffix
            | PosClass::Punctuation
            | PosClass::Whitespace => SegmentRole::Attach,
            PosClass::Prefix => self.prefixed_role(),
            // 「イイ感じ」は補助の形容詞ではなく、形容詞が名詞を修飾する句。前の語に付けない
            PosClass::Adjective if self.head.has(PosFlags::DEPENDENT) && self.is_content() => {
                SegmentRole::Start
            }
            PosClass::Noun | PosClass::Verb | PosClass::Adjective | PosClass::AdjectivalNoun
                if self.head.has(PosFlags::DEPENDENT) =>
            {
                SegmentRole::Dependent
            }
            PosClass::Noun => SegmentRole::Compound,
            // 連体詞で始まる複合語（同じ場所）も、連体詞が文節の先頭になるのでここ
            _ => SegmentRole::Start,
        }
    }

    /// 左端が接頭詞の語の役割。`Prefix` は次の語を同じ文節に取り込むので、接頭詞だけの語に限る。複合語は、
    /// 同じ語が 1 つの品詞で載っている場合（名詞の「再起動」）と同じ役割にする。右端が助詞や補助の動詞でも
    /// （お読みに、お預かりする）、前の語には付けない
    fn prefixed_role(self) -> SegmentRole {
        match self.tail.class {
            PosClass::Prefix => SegmentRole::Prefix,
            PosClass::Noun | PosClass::Suffix => SegmentRole::Compound,
            _ => SegmentRole::Start,
        }
    }

    /// 右に名詞が来たとき、同じ文節の複合名詞として付けられるか（`joins_following_noun`）。未知語は呼ぶ側が true として扱う
    pub fn joins_following_noun(self) -> bool {
        matches!(self.tail.class, PosClass::Noun | PosClass::Prefix)
            || self.tail.has(PosFlags::NOMINAL_SUFFIX)
    }

    /// 右に `SegmentRole::Dependent` の語が来たとき、その語を新しい文節にするか（`closes_phrase`）。未知語は呼ぶ側が false として扱う
    pub fn closes_phrase(self) -> bool {
        match self.tail.class {
            PosClass::Particle => !self.tail.has(PosFlags::CONNECTIVE_PARTICLE),
            PosClass::Adverb | PosClass::Adnominal | PosClass::Conjunction => true,
            _ => false,
        }
    }

    /// 接続助詞の「て」「で」そのものか（ADR 0096 §3.5）。Mozc の `助詞,接続助詞` 行は「て」のほか「ば」「ながら」「ので」
    /// なども含むので、品詞だけでは決められず、語の読みも見る。複合語（左右の品詞が違う語）は対象にしない
    pub fn is_te_conjunction(self, reading: &str) -> bool {
        self.head == self.tail
            && self.head.class == PosClass::Particle
            && self.head.has(PosFlags::CONNECTIVE_PARTICLE)
            && TE_READINGS.contains(&reading)
    }

    /// 用言（動詞・形容詞）か（ADR 0096 §3.5）。語の左端の品詞で見る
    pub fn is_predicate(self) -> bool {
        matches!(self.head.class, PosClass::Verb | PosClass::Adjective)
    }

    /// 文節の区切りの規則（`clause_starts`）に渡す情報。`scheme` は品詞の体系、`reading` は語の読み
    pub fn clause_word(self, scheme: PosScheme, reading: &str) -> ClauseWord {
        ClauseWord {
            role: self.segment_role(),
            joins_following_noun: self.joins_following_noun(),
            closes_phrase: self.closes_phrase(),
            te_conjunction: scheme == TE_RULE_SCHEME && self.is_te_conjunction(reading),
            predicate: self.is_predicate(),
        }
    }
}

/// 変換が名指しで使う品詞（`Grammar::special_pos`）
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SpecialPos {
    /// 読みの中の数字に当てる数詞
    Numeral,
    /// 未知語
    Unknown,
}

/// 語に当てる左右 ID と品詞
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PosIds {
    pub left_id: u16,
    pub right_id: u16,
    pub pos_id: u16,
}

/// 数詞の代表の品詞名。体系が持たなければ `None`
pub(crate) fn numeral_pos_name(scheme: PosScheme) -> Option<&'static str> {
    match scheme {
        PosScheme::UniDic => Some(unidic::NUMERAL_POS_NAME),
        PosScheme::IpaDic => ipadic::NUMERAL_POS_NAME,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn head_and_tail_are_used_for_their_own_side() {
        let noun = PosAttr::classify(PosScheme::UniDic, "名詞,普通名詞,一般,*,*,*").head;
        let particle = PosAttr::classify(PosScheme::UniDic, "助詞,格助詞,*,*,*,*").head;
        // 名詞で始まり助詞で終わる語（Mozc の左右 ID が違う行）
        let pair = PosAttr {
            head: noun,
            tail: particle,
        };
        assert_eq!(pair.segment_role(), SegmentRole::Compound);
        assert!(pair.is_content());
        assert_eq!(pair.label(), "名詞");
        assert!(!pair.joins_following_noun());
        assert!(pair.closes_phrase());
    }

    #[test]
    fn prepositive_head_takes_the_word_from_the_tail() {
        use SegmentRole::{Compound, Dependent, Prefix, Start};
        const PREFIX: &str = "接頭詞,名詞接続,*,*,*,*,*";
        const SAHEN: &str = "名詞,サ変接続,*,*,*,*,*";
        const NOUN: &str = "名詞,一般,*,*,*,*,*";
        const ADNOMINAL: &str = "連体詞,*,*,*,*,*,同じ";
        const DEPENDENT_ADJECTIVE: &str = "形容詞,非自立,*,*,不変化型,基本形,イイ";
        const VERB: &str = "動詞,自立,*,*,五段動詞,連用形,*";
        const NUMERAL: &str = "名詞,数,漢数字,*,*,*,*";
        for (word, left, right, role, content) in [
            ("再", PREFIX, PREFIX, Prefix, false),
            ("再起動", PREFIX, SAHEN, Compound, true),
            ("未就学児", PREFIX, "名詞,接尾,一般,*,*,*,*", Compound, true),
            ("何度", PREFIX, "名詞,接尾,助数詞,*,*,*,*", Compound, false),
            ("第一", PREFIX, "名詞,数,漢数字,*,*,*,*", Compound, false),
            ("お問い合わせ", PREFIX, VERB, Start, true),
            (
                "お預かりする",
                PREFIX,
                "動詞,自立,*,*,サ変・スル,基本形,*",
                Start,
                true,
            ),
            // 間の「読み」は品詞が分からないが、内容語
            ("お読みに", PREFIX, "助詞,格助詞,一般,*,*,*,に", Start, true),
            (
                "お元気そう",
                PREFIX,
                "名詞,接尾,助動詞語幹,*,*,*,そう",
                Start,
                true,
            ),
            // 「科学的」（名詞>的）と同じ
            (
                "非科学的",
                PREFIX,
                "名詞,接尾,形容動詞語幹,*,*,*,的",
                Compound,
                true,
            ),
            ("同じ", ADNOMINAL, ADNOMINAL, Start, false),
            ("同じ場所", ADNOMINAL, NOUN, Start, true),
            (
                "同じよう",
                ADNOMINAL,
                "名詞,非自立,助動詞語幹,*,*,*,よう",
                Start,
                false,
            ),
            (
                "イイ",
                DEPENDENT_ADJECTIVE,
                DEPENDENT_ADJECTIVE,
                Dependent,
                false,
            ),
            ("イイ感じ", DEPENDENT_ADJECTIVE, NOUN, Start, true),
            (
                "よかった",
                DEPENDENT_ADJECTIVE,
                "助動詞,*,*,*,特殊・タ,基本形,た",
                Dependent,
                false,
            ),
            ("二次創作", NUMERAL, SAHEN, Compound, true),
            ("二十", NUMERAL, NUMERAL, Compound, false),
            (
                "三年後",
                NUMERAL,
                "名詞,接尾,副詞可能,*,*,*,後",
                Compound,
                false,
            ),
        ] {
            let attr = PosAttr {
                head: PosAttr::classify(PosScheme::IpaDic, left).head,
                tail: PosAttr::classify(PosScheme::IpaDic, right).tail,
            };
            assert_eq!(attr.segment_role(), role, "{word}");
            assert_eq!(attr.is_content(), content, "{word}");
        }
    }

    #[test]
    fn compound_takes_the_label_from_its_center() {
        let classify = |name: &str| PosAttr::classify(PosScheme::IpaDic, name);
        const PREFIX: &str = "接頭詞,名詞接続,*,*,*,*,*";
        const SAHEN: &str = "名詞,サ変接続,*,*,*,*,*";
        const VERB: &str = "動詞,自立,*,*,五段動詞,連用形,*";
        const ADNOMINAL: &str = "連体詞,*,*,*,*,*,同じ";
        const DEPENDENT_ADJECTIVE: &str = "形容詞,非自立,*,*,不変化型,基本形,イイ";
        const ADJECTIVE: &str = "形容詞,自立,*,*,形容詞・イイ,基本形,いい";
        const ADJECTIVAL_SUFFIX: &str = "名詞,接尾,形容動詞語幹,*,*,*,的";
        const APPEARANCE: &str = "名詞,接尾,助動詞語幹,*,*,*,そう";
        for (word, left, right, label) in [
            ("再", PREFIX, PREFIX, "接頭辞"),
            ("再起動", PREFIX, SAHEN, "名詞"),
            ("未就学児", PREFIX, "名詞,接尾,一般,*,*,*,*", "名詞"),
            ("何度", PREFIX, "名詞,接尾,助数詞,*,*,*,*", "名詞"),
            ("第一", PREFIX, "名詞,数,漢数字,*,*,*,*", "名詞"),
            ("不必要", PREFIX, "名詞,形容動詞語幹,*,*,*,*,*", "形状詞"),
            ("お問い合わせ", PREFIX, VERB, "動詞"),
            (
                "お預かりする",
                PREFIX,
                "動詞,自立,*,*,サ変・スル,基本形,*",
                "動詞",
            ),
            ("お読みに", PREFIX, "助詞,格助詞,一般,*,*,*,に", "名詞"),
            ("非科学的", PREFIX, ADJECTIVAL_SUFFIX, "名詞"),
            ("科学的", SAHEN, ADJECTIVAL_SUFFIX, "名詞"),
            ("同じ", ADNOMINAL, ADNOMINAL, "連体詞"),
            ("同じ場所", ADNOMINAL, SAHEN, "名詞"),
            ("イイ", DEPENDENT_ADJECTIVE, DEPENDENT_ADJECTIVE, "形容詞"),
            ("イイ話", DEPENDENT_ADJECTIVE, SAHEN, "名詞"),
            ("いい話", ADJECTIVE, SAHEN, "名詞"),
            ("イイ感じ", DEPENDENT_ADJECTIVE, VERB, "動詞"),
            ("いい感じ", ADJECTIVE, VERB, "動詞"),
            ("高さ", ADJECTIVE, "名詞,接尾,特殊,*,*,*,さ", "名詞"),
            ("美味しそう", ADJECTIVE, APPEARANCE, "形容詞"),
            ("よさそう", DEPENDENT_ADJECTIVE, APPEARANCE, "形容詞"),
            ("こげ茶", VERB, "名詞,一般,*,*,*,*,*", "名詞"),
            // 前は左端のまま動詞だった。「焦げ茶」（名詞）と「こげ茶」（動詞>名詞）のように、同じ語が表記で名詞と動詞に
            // 割れるので、動詞で始まる名詞も右端で決める
            ("書き方", VERB, "名詞,接尾,特殊,*,*,*,方", "名詞"),
            // 右端が名詞でなければ、動詞のまま
            ("読みそう", VERB, APPEARANCE, "動詞"),
            (
                "読みやすい",
                VERB,
                "形容詞,非自立,*,*,形容詞・イ段,基本形,やすい",
                "動詞",
            ),
        ] {
            assert_eq!(
                classify(&format!("{left}>{right}")).label(),
                label,
                "{word}"
            );
        }
        // 「再起動」は名詞と同じ役割、接頭詞だけの語とは違う役割
        let reboot = classify(&format!("{PREFIX}>{SAHEN}"));
        assert!(reboot.same_word_role(classify(SAHEN)));
        assert!(!reboot.same_word_role(classify(PREFIX)));
        // 自立（いい勝負）と非自立（イイ勝負）、動詞で始まる名詞（こげ茶）と 1 つの品詞の名詞（焦げ茶）で割れない
        for left in [ADJECTIVE, DEPENDENT_ADJECTIVE, VERB] {
            assert!(classify(&format!("{left}>{SAHEN}")).same_word_role(classify(SAHEN)));
        }
        // 右端の活用形も比べる
        let inquiry = classify(&format!("{PREFIX}>{VERB}"));
        assert!(inquiry.same_word_role(classify(VERB)));
        assert!(!inquiry.same_word_role(classify("動詞,自立,*,*,五段動詞,基本形,*")));
    }

    #[test]
    fn unknown_is_the_default_and_starts_a_clause() {
        assert_eq!(PosAttr::UNKNOWN, PosAttr::default());
        assert_eq!(PosAttr::UNKNOWN.segment_role(), SegmentRole::Start);
        assert!(!PosAttr::UNKNOWN.is_content());
    }

    #[test]
    fn flags_contain_only_what_was_added() {
        let flags = PosFlags::NUMERAL.union(PosFlags::CONTENT);
        assert!(flags.contains(PosFlags::NUMERAL));
        assert!(flags.contains(PosFlags::CONTENT));
        assert!(!flags.contains(PosFlags::DEPENDENT));
        assert!(!flags.contains(PosFlags::NUMERAL.union(PosFlags::DEPENDENT)));
        assert_eq!(flags.with_if(PosFlags::DEPENDENT, false), flags);
    }
}
