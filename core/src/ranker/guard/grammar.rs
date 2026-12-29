//! GrammarGuard: 内容語の加点が文法を覆すことを禁じる（ADR 0003 §3.2、ADR 0004 §11.2 Q）。
//!
//! 背景: `TopicRanker` の既定値（`min_content` 1、`weight` 10000）は精度を大きく上げたが、
//! 話題の加点が文法で決まる箇所を覆す誤りを生む（例: 「サーバーを再起動」+ しよう で「使用」が1位）。
//! LM が使えないとき（読み込み中、時間切れ、GPU が混んでいる）にも同じ誤りが出てはいけない。
//!
//! 規則:
//! - 「文法候補」= `LeftContextRanker` が加点（負の差分）した候補。加えて、助詞 + 非自立の動詞の候補
//!   （[`is_particle_plus_auxiliary`]）と、Mozc の辞書だけ、左文脈が支持する動詞・助動詞の連なり
//!   （[`is_supported_verb_chain`]。しよ + う）。
//! - それ以外の候補が、**内容語に基づく加点**（DocumentCache、Profile、Topic の差分の合計）によって、
//!   最良の文法候補を追い越したら、その候補の score を「最良の文法候補の score + `margin`」まで戻す。
//! - 内容語の加点を除いても既に最良の文法候補より上にいた候補は、そのままにする。
//! - 学習と LM の差分は制限しない（学習はユーザーの明示的な選択、LM は文法を見ている）。
//!
//! この型は差分の合計を受け取って score を直すだけの部品で、差分を数えるのは
//! [`CompositeRanker`](super::CompositeRanker)（各 Ranker の前後の score を比べる）。

use crate::analysis::AnalyzedContext;
use crate::candidate::{Candidate, CandidateOrigin, Segment};
use crate::dict::Grammar;
use crate::pos::{ConjForm, PosAttr, PosClass, PosScheme};

const DEFAULT_MARGIN: i32 = 1;
/// 2026-12-29 ユーザー決定（#902）。0〜−1000 で評価の結果がほぼ同じ
const DEFAULT_VERB_CHAIN_MAX_DIFF: i32 = -500;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GrammarGuardConfig {
    /// false なら何もしない（比較実験用）
    pub enabled: bool,
    /// 戻した候補を、最良の文法候補よりこれだけ下に置く
    pub margin: i32,
    /// Mozc の辞書（IPAdic）だけ: 動詞・助動詞の連なりを文法候補にする、先頭の語の
    /// 「左文脈からの連接 − 文頭からの連接」の上限（[`is_supported_verb_chain`]）
    pub verb_chain_max_diff: i32,
}

impl Default for GrammarGuardConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            margin: DEFAULT_MARGIN,
            verb_chain_max_diff: DEFAULT_VERB_CHAIN_MAX_DIFF,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct GrammarGuard {
    cfg: GrammarGuardConfig,
}

impl GrammarGuard {
    pub(crate) fn new(cfg: GrammarGuardConfig) -> Self {
        Self { cfg }
    }

    pub(crate) fn config(&self) -> &GrammarGuardConfig {
        &self.cfg
    }

    /// `grammar[i]` は候補 i への文法の差分（負が加点）、`content[i]` は内容語の差分の合計（負が加点）。
    /// どちらも `cands` と同じ長さ。違えば何もしない。
    pub(crate) fn apply(&self, cands: &mut [Candidate], grammar: &[i32], content: &[i32]) {
        if !self.cfg.enabled || grammar.len() != cands.len() || content.len() != cands.len() {
            return;
        }
        // 最良の文法候補（score が最小。同点なら先のもの）
        let Some(best) = (0..cands.len())
            .filter(|&i| grammar[i] < 0)
            .min_by_key(|&i| cands[i].score)
        else {
            return;
        };
        let best_score = cands[best].score;
        let best_without_content = i64::from(best_score) - i64::from(content[best]);
        let limit = best_score.saturating_add(self.cfg.margin);

        // 内容語の加点で追い越した候補（内容語の加点を除くと、最良の文法候補より下にいた）
        let mut overtakers: Vec<usize> = (0..cands.len())
            .filter(|&i| {
                grammar[i] >= 0
                    && content[i] < 0
                    && cands[i].score <= best_score
                    && i64::from(cands[i].score) - i64::from(content[i]) >= best_without_content
            })
            .collect();
        let Some(lowest) = overtakers.iter().map(|&i| cands[i].score).min() else {
            return;
        };
        // 全員を同じ値にすると、内容語どうしの順位が失われる。順序を保ったまま、
        // 先頭が `limit` に来るように平行移動する
        let shift = i64::from(limit) - i64::from(lowest);
        overtakers.sort_unstable();
        for i in overtakers {
            let moved =
                (i64::from(cands[i].score) + shift).clamp(i64::from(i32::MIN), i64::from(i32::MAX));
            cands[i].score = moved as i32;
        }
    }
}

/// 左文脈の差分がなくても文法候補にする候補に付ける印（`GrammarGuard` は負の値を文法候補とみなす）
pub(in crate::ranker) const GRAMMAR_MARK: i32 = -1;

/// 「助詞 + 非自立の動詞や助動詞」（に + する、と + なる など）の候補か。辞書の語だけでできていて、
/// どの語も内容語でない。機能語の連なりのうち、これに限る（い + し のような助詞の羅列の分割は含めない）。
/// IPAdic の ある・なる・いる は自立の側が選ばれて内容語になるので、助詞のあとに続くときは補助的な動詞とみなす
/// （`PosAttr::is_auxiliary_use`。UniDic では常に偽）。
pub(in crate::ranker) fn is_particle_plus_auxiliary(
    grammar: &dyn Grammar,
    cand: &Candidate,
) -> bool {
    if cand.origin != CandidateOrigin::Dictionary || cand.segments.len() < 2 {
        return false;
    }
    let pos_of = |seg: &Segment| {
        seg.word
            .map(|_| grammar.pos_attr(seg.pos_id))
            .filter(|attr| !attr.is_content() || attr.is_auxiliary_use())
    };
    let attrs: Option<Vec<PosAttr>> = cand.segments.iter().map(pos_of).collect();
    let Some(attrs) = attrs else {
        return false;
    };
    attrs[0].head.class == PosClass::Particle
        && attrs[1..]
            .iter()
            .all(|a| matches!(a.head.class, PosClass::Verb | PosClass::AuxVerb))
}

/// Mozc の辞書（IPAdic）で、動詞・助動詞だけの 2 語以上の候補（しよ + う）の先頭の語を、左文脈が支持するか（#902）。
/// UniDic の「しよう」は 1 語で、`LeftContextRanker` が負の差分を付けるので要らない（常に偽）。
///
/// Mozc の連接は 0 以上で、よく使う語は語のコストの分も連接に入っているので、候補どうしの連接は比べられない。
/// 同じ語の文頭からの連接と比べて `max_diff` 以下（左文脈のほうがそれだけつながりやすい）なら支持とみなす。
/// 内容語の動詞（書い + た）は、話題の比較の対象なので含めない。
pub(in crate::ranker) fn is_supported_verb_chain(
    grammar: &dyn Grammar,
    analysis: &AnalyzedContext,
    cand: &Candidate,
    max_diff: i32,
) -> bool {
    if grammar.pos_scheme() != PosScheme::IpaDic
        || cand.origin != CandidateOrigin::Dictionary
        || cand.segments.len() < 2
    {
        return false;
    }
    let is_verb = |class| matches!(class, PosClass::Verb | PosClass::AuxVerb);
    let is_function_verb = |seg: &Segment| {
        let attr = grammar.pos_attr(seg.pos_id);
        seg.word.is_some()
            && !attr.is_content()
            && is_verb(attr.head.class)
            && is_verb(attr.tail.class)
    };
    if !cand.segments.iter().all(is_function_verb) {
        return false;
    }
    let first = cand.segments[0].left_id;
    let from_start = i32::from(grammar.connection_cost(grammar.bos_eos_id(), first));
    // i16::MAX は接続禁止。文頭に来られないことは、左文脈の支持を意味しない
    from_start < i32::from(i16::MAX)
        && analysis
            .connection_to(grammar, first)
            .saturating_sub(from_start)
            <= max_diff
}

/// 1語でできた候補が、連用形などの「続く形」か。
pub(in crate::ranker) fn is_continuing_form(grammar: &dyn Grammar, cand: &Candidate) -> bool {
    let [seg] = cand.segments.as_slice() else {
        return false;
    };
    matches!(
        grammar.pos_attr(seg.pos_id).tail.form,
        ConjForm::Continuative | ConjForm::Irrealis | ConjForm::Stem | ConjForm::Conditional
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::candidate::CandidateOrigin;
    use crate::dict::{DenseGrammar, UnknownParams, WordId};

    fn cand(surface: &str, score: i32) -> Candidate {
        Candidate {
            marks: Default::default(),
            surface: surface.to_owned(),
            segments: Vec::new(),
            base_cost: score,
            score,
            origin: CandidateOrigin::Dictionary,
        }
    }

    fn scores(c: &[Candidate]) -> Vec<i32> {
        c.iter().map(|c| c.score).collect()
    }

    #[test]
    fn content_bonus_cannot_overtake_the_best_grammar_candidate() {
        // しよう（文法 -3000、現在 5000）と 使用（内容語 -4000 で 4000 まで上がった）
        let mut c = vec![cand("しよう", 5000), cand("使用", 4000)];
        GrammarGuard::default().apply(&mut c, &[-3000, 0], &[0, -4000]);
        assert_eq!(scores(&c), vec![5000, 5001]);
    }

    #[test]
    fn a_candidate_already_above_without_the_content_bonus_is_left_alone() {
        // 使用は内容語の加点を除いても 3500 で、しよう（5000）より上
        let mut c = vec![cand("しよう", 5000), cand("使用", 3500)];
        GrammarGuard::default().apply(&mut c, &[-3000, 0], &[0, -500]);
        assert_eq!(scores(&c), vec![5000, 3500]);
    }

    #[test]
    fn the_grammar_candidate_own_content_bonus_counts_in_its_score() {
        // 文法候補自身が内容語で 1000 加点されている（score 4000）。使用は 3000 + 内容語 -2500 = 5500 を除くと
        // 5500 で、しよう（内容語を除くと 5000）より下だった
        let mut c = vec![cand("しよう", 4000), cand("使用", 3000)];
        GrammarGuard::default().apply(&mut c, &[-3000, 0], &[-1000, -2500]);
        assert_eq!(scores(&c), vec![4000, 4001]);
    }

    #[test]
    fn relative_order_of_the_clamped_candidates_is_kept() {
        let mut c = vec![cand("しよう", 5000), cand("使用", 3000), cand("仕様", 4000)];
        GrammarGuard::default().apply(&mut c, &[-3000, 0, 0], &[0, -4000, -4000]);
        assert_eq!(scores(&c), vec![5000, 5001, 6001]);
    }

    #[test]
    fn candidates_below_the_grammar_candidate_are_untouched() {
        let mut c = vec![cand("しよう", 5000), cand("使用", 6000), cand("仕様", 7000)];
        GrammarGuard::default().apply(&mut c, &[-3000, 0, 0], &[0, -100, 0]);
        assert_eq!(scores(&c), vec![5000, 6000, 7000]);
    }

    #[test]
    fn without_a_grammar_candidate_nothing_changes() {
        let mut c = vec![cand("使用", 3000), cand("仕様", 4000)];
        GrammarGuard::default().apply(&mut c, &[0, 0], &[-4000, -4000]);
        assert_eq!(scores(&c), vec![3000, 4000]);
    }

    #[test]
    fn disabled_guard_and_bad_lengths_do_nothing() {
        let mut c = vec![cand("しよう", 5000), cand("使用", 4000)];
        let off = GrammarGuard::new(GrammarGuardConfig {
            enabled: false,
            ..GrammarGuardConfig::default()
        });
        off.apply(&mut c, &[-3000, 0], &[0, -4000]);
        assert_eq!(scores(&c), vec![5000, 4000]);
        GrammarGuard::default().apply(&mut c, &[-3000], &[0, -4000]);
        assert_eq!(scores(&c), vec![5000, 4000]);
    }

    #[test]
    fn margin_and_overflow() {
        let mut c = vec![cand("しよう", i32::MAX - 1), cand("使用", 0)];
        GrammarGuard::new(GrammarGuardConfig {
            margin: 10,
            ..GrammarGuardConfig::default()
        })
        .apply(&mut c, &[-1, 0], &[0, -i32::MAX]);
        assert_eq!(scores(&c), vec![i32::MAX - 1, i32::MAX]);
    }

    const NI: &str = "助詞,格助詞,一般,*,*,*,に";
    const NARU: &str = "動詞,自立,*,*,五段・ラ行,基本形,なる";
    const NARI: &str = "動詞,自立,*,*,五段・ラ行,連用タ接続,なる";
    const ARU: &str = "動詞,自立,*,*,五段・ラ行,基本形,ある";
    const TA: &str = "助動詞,*,*,*,特殊・タ,基本形,た";

    /// 品詞名の並びの候補が「助詞 + 補助的な動詞」か
    fn is_marked(scheme: PosScheme, pos_names: &[&str]) -> bool {
        let mut grammar = DenseGrammar::new(
            1,
            1,
            0,
            UnknownParams {
                left_id: 0,
                right_id: 0,
                pos_id: 0,
                cost_per_char: 1,
            },
        );
        grammar.set_pos_scheme(scheme);
        let mut c = cand("", 0);
        for name in pos_names {
            let pos_id = grammar.add_pos(name);
            c.segments.push(Segment {
                reading: String::new(),
                surface: String::new(),
                word: Some(WordId { dict: 0, index: 0 }),
                left_id: 0,
                right_id: 0,
                pos_id,
            });
        }
        is_particle_plus_auxiliary(&grammar, &c)
    }

    #[test]
    fn ipadic_independent_aru_naru_iru_after_a_particle_are_auxiliary() {
        let marked = |names: &[&str]| is_marked(PosScheme::IpaDic, names);
        let iru = "動詞,自立,*,*,一段,基本形,いる";
        for verb in [NARU, ARU, iru] {
            assert!(marked(&[NI, verb]), "{verb}");
            // 助詞がなければ対象外
            assert!(!marked(&[verb, TA]), "{verb}");
        }
        // に + なっ + た
        assert!(marked(&[NI, NARI, TA]));
        // 1 語の「なるまい」
        let narumai = format!("{NARU}>助動詞,*,*,*,不変化型,基本形,まい");
        assert!(marked(&[NI, &narumai]));
        // する と、非自立の側は前から対象
        assert!(marked(&[NI, "動詞,自立,*,*,サ変・スル,基本形,*"]));
        assert!(marked(&[NI, "動詞,非自立,*,*,五段・ラ行,基本形,なる"]));
    }

    #[test]
    fn ipadic_other_content_verbs_after_a_particle_are_not_auxiliary() {
        let marked = |names: &[&str]| is_marked(PosScheme::IpaDic, names);
        // に + 鳴る、に + 要る
        assert!(!marked(&[NI, "動詞,自立,*,*,五段動詞,基本形,*"]));
        assert!(!marked(&[NI, "動詞,自立,*,*,五段・ラ行,基本形,いる"]));
        // 別の内容語を含む 1 語（あるカード、なりがち、ならなくなる）
        for tail in [
            "名詞,一般,*,*,*,*,*",
            "名詞,接尾,形容動詞語幹,*,*,*,がち",
            "動詞,自立,*,*,五段動詞,基本形,*",
        ] {
            assert!(!marked(&[NI, &format!("{ARU}>{tail}")]), "{tail}");
        }
    }

    const SHIYO: &str = "動詞,自立,*,*,サ変・スル,未然ウ接続,する";
    const U: &str = "助動詞,*,*,*,不変化型,基本形,う";
    /// 先頭の語の左 ID と、左文脈の最後の語の右 ID
    const FIRST: u16 = 1;
    const LEFT: u16 = 1;
    const FROM_START: i16 = 4293;

    /// 先頭の語の連接が、文頭から `from_start`、左文脈から `from_left` のとき、`pos_names` の並びの候補が支持されるか
    fn is_supported(
        scheme: PosScheme,
        pos_names: &[&str],
        from_start: i16,
        from_left: i16,
    ) -> bool {
        let unknown = UnknownParams {
            left_id: 0,
            right_id: 0,
            pos_id: 0,
            cost_per_char: 1,
        };
        let mut grammar = DenseGrammar::new(2, 2, 0, unknown);
        grammar.set_pos_scheme(scheme);
        grammar.set(0, FIRST, from_start);
        grammar.set(LEFT, FIRST, from_left);
        let mut c = cand("", 0);
        for name in pos_names {
            c.segments.push(Segment {
                reading: String::new(),
                surface: String::new(),
                word: Some(WordId { dict: 0, index: 0 }),
                left_id: FIRST,
                right_id: 0,
                pos_id: grammar.add_pos(name),
            });
        }
        let analysis = AnalyzedContext {
            bos_right_id: LEFT,
            ..AnalyzedContext::default()
        };
        let max_diff = GrammarGuardConfig::default().verb_chain_max_diff;
        is_supported_verb_chain(&grammar, &analysis, &c, max_diff)
    }

    #[test]
    fn verb_chain_is_supported_only_when_the_left_context_lowers_the_connection() {
        let shiyou =
            |from_left| is_supported(PosScheme::IpaDic, &[SHIYO, U], FROM_START, from_left);
        // サーバーを再起動 + しよう（差 −1031）
        assert!(shiyou(3262));
        // ちょうど −500 は含む
        assert!(shiyou(FROM_START - 500));
        assert!(!shiyou(FROM_START - 499));
        // このソフトの + しよう
        assert!(!shiyou(6891));
        // 左文脈から接続できない、文頭から接続できない
        assert!(!shiyou(i16::MAX));
        assert!(!is_supported(
            PosScheme::IpaDic,
            &[SHIYO, U],
            i16::MAX,
            3262
        ));
    }

    #[test]
    fn verb_chain_needs_two_or_more_function_verbs_in_the_ipadic_scheme() {
        let chain = |names: &[&str]| is_supported(PosScheme::IpaDic, names, FROM_START, 3262);
        assert!(!chain(&[SHIYO]));
        // 内容語の動詞、助詞、名詞を含む並び、右側が名詞の 1 語
        assert!(!chain(&["動詞,自立,*,*,五段・カ行イ音便,連用タ接続,*", TA]));
        assert!(!chain(&[SHIYO, NI]));
        assert!(!chain(&["名詞,一般,*,*,*,*,*", TA]));
        assert!(!chain(&[SHIYO, &format!("{TA}>名詞,一般,*,*,*,*,*")]));
        // Sudachi（UniDic）では働かない
        let unidic = [
            "動詞,非自立可能,*,*,サ行変格,連用形-一般",
            "助動詞,*,*,*,助動詞-タ,終止形-一般",
        ];
        assert!(!is_supported(PosScheme::UniDic, &unidic, FROM_START, 3262));
    }

    #[test]
    fn unidic_judgement_is_by_dependent_verbs_only() {
        let marked = |names: &[&str]| is_marked(PosScheme::UniDic, names);
        let ni = "助詞,格助詞,*,*,*,*";
        assert!(marked(&[ni, "動詞,非自立可能,*,*,五段-ラ行,終止形-一般"]));
        assert!(!marked(&[ni, "動詞,一般,*,*,五段-ラ行,終止形-一般"]));
    }
}
