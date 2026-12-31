//! 変換の結果（`Conversion`、`Page`）と確定のイベント（`CommitEvent`）。

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

use ikari_input::hiragana_to_katakana;

use super::ConvertOptions;
use super::options::KANA_COST_BASIS_POOL;
use crate::analysis::AnalyzedContext;
use crate::candidate::{Candidate, CandidateOrigin, Segment};
use crate::context::Context;
use crate::dict::{Dictionary, Grammar, SYSTEM_SLOT, WordId};
use crate::lattice::{Lattice, Node};
use crate::nbest::{NBest, Path};
use crate::pos::PosClass;
use crate::ranker::english_first;
use crate::ranker::{RankInput, Ranker};
use crate::rewriter::{Clock, RewriteInput, RewritePosition, Rewriter};

/// 小書きの母音かな（ぁぃぅぇぉ。ひらがな）
const SMALL_VOWEL_KANA: [char; 5] = ['ぁ', 'ぃ', 'ぅ', 'ぇ', 'ぉ'];

/// カタカナ（ァ〜ヶ。全部）をひらがなにする。半角カタカナは対象外（読みは正規化済み、辞書の表記は全角）
fn to_hiragana(c: char) -> char {
    match c {
        'ァ'..='ヶ' => char::from_u32(c as u32 - 0x60).unwrap_or(c),
        _ => c,
    }
}

/// 語の予約枠の「合成」とみなす最小のセグメント数（ADR 0048 §3-1）
const MIN_COMPOSITE_SEGMENTS: usize = 2;
/// 合成の部品にしない品詞（名詞 + 助詞 の区間まで 1 語に置き換えると、LM の採点が増えすぎる。ADR 0048 §5）
const NON_COMPOSITE_CLASSES: [PosClass; 2] = [PosClass::Particle, PosClass::AuxVerb];

/// 候補の各セグメントが覆う読みの区間（文字位置 `[start, end)`）
fn segment_spans(cand: &Candidate) -> Vec<(u32, u32)> {
    let mut pos = 0u32;
    cand.segments
        .iter()
        .map(|s| {
            let start = pos;
            pos += s.reading.chars().count() as u32;
            (start, pos)
        })
        .collect()
}

/// システム辞書の語の表記が、読みにない小書き母音かなを足しているか（`adds_uninput_small_kana`）。
/// ユーザー辞書など、システム辞書以外の語はユーザーが登録した表記なので対象にしない（ユーザー決定 2026-12-26。
/// ユーザー辞書は一級市民。らんうえい → ランウェイ、みこ → ミィコ を登録すれば、そのとおり出る）。
pub(super) fn excludes_uninput_small_kana(
    word: Option<WordId>,
    surface: &str,
    reading: &str,
) -> bool {
    word.is_some_and(|w| w.dict == SYSTEM_SLOT)
        && (adds_uninput_small_kana(surface, reading)
            || adds_uninput_prolonged_mark(surface, reading))
}

/// 長音記号「ー」（U+30FC）
const PROLONGED_SOUND_MARK: char = 'ー';

/// 表記の「ー」の数が、読みの「ー」の数より多いか。「下さーい」（読み「ください」）、「だーい好き」（読み「だいすき」）。
/// 読みに「ー」を打ったとき（「らーめん」→「ラーメン」、「すごーい」）は同数なので影響を受けない。
/// 入力していない文字を足す候補は出さない。小書き母音かな（#795）と同じで例外はない（#932、ユーザー決定 2026-12-29）。
/// 半角の長音（ｰ）、ダッシュ、波線は対象外。
pub(super) fn adds_uninput_prolonged_mark(surface: &str, reading: &str) -> bool {
    let count = |t: &str| t.chars().filter(|&c| c == PROLONGED_SOUND_MARK).count();
    count(surface) > count(reading)
}

/// 表記が、読み（lattice の部分文字列。ひらがなに正規化済み）にない小書き母音かなを足しているか。
/// 「め」に対する「目ぇ」、「ね」「ねえ」に対する「ねェ」、「らんうえい」に対する「ランウェイ」。
/// 入力していない文字を足す候補は出さない。例外はない（外来語も、読みの大きい母音の置き換えも）。ADR 0027、#217、#795（ユーザー決定）。
/// 読みに同じ小書き仮名があるときだけ（「わりぃ」→「悪ぃ」、「らんうぇい」→「ランウェイ」）出す。
pub(super) fn adds_uninput_small_kana(surface: &str, reading: &str) -> bool {
    surface.chars().any(|c| {
        let small = to_hiragana(c);
        SMALL_VOWEL_KANA.contains(&small) && !reading.chars().any(|r| to_hiragana(r) == small)
    })
}

/// Arc の複製を持つ所有型（'static かつ Send）。
pub struct Conversion {
    pub(super) dict: Arc<dyn Dictionary>,
    pub(super) grammar: Arc<dyn Grammar>,
    pub(super) ranker: Arc<dyn Ranker>,
    pub(super) rewriters: Vec<Arc<dyn Rewriter>>,
    pub(super) clock: Arc<dyn Clock>,
    pub(super) opts: ConvertOptions,
    /// Ranker に渡す文脈（secure なら空）
    pub(super) ctx: Context,
    /// 解析済みの左文脈（Ranker と CommitEvent に渡す）。secure なら空
    pub(super) analysis: Arc<AnalyzedContext>,
    pub(super) lattice: Lattice,
    pub(super) nbest: NBest,
    /// 確定済みの候補列。末尾への追加のみで、既存の要素は変えない
    pub(super) generated: Vec<Candidate>,
    /// 重複チェック用の表記集合（辞書由来とかな候補の両方）
    pub(super) seen: HashSet<String>,
    /// これ以上候補が増えない
    pub(super) exhausted: bool,
    /// A* の取り出し回数の上限（`max_astar_pops`）に達して、候補が欠けた（評価の統計用。挙動には使わない）
    pub(super) astar_truncated: bool,
    /// 現在の呼び出し（`convert_until` / `page_until`）の締め切り。`RankInput.deadline` に渡す
    pub(super) deadline: Option<Instant>,
}

impl Conversion {
    /// 正規化（ひらがな化）した後の読み
    pub fn reading(&self) -> &str {
        self.lattice.key()
    }

    /// index ページ目（0始まり）。必要な分だけ遅延生成する。範囲外なら None。
    /// 一度返したページの中身は二度と変わらない。
    ///
    /// `has_next` を正確に返すため、ページの次の1件まで（足りなければ `chunk_size` 件の塊で）生成する。
    pub fn page(&mut self, index: usize) -> Option<Page<'_>> {
        let deadline = Instant::now() + self.opts.lm_budget.for_reading(self.lattice.key());
        self.page_until(index, Some(deadline))
    }

    /// `page` の締め切り指定版（ADR 0004 §3.4）。1回の呼び出しの中の `rank` はすべて同じ `deadline` を使う。
    /// `None` は待たない（LM を使わない）。
    pub fn page_until(&mut self, index: usize, deadline: Option<Instant>) -> Option<Page<'_>> {
        self.deadline = deadline;
        let size = self.opts.page_size;
        let start = index.checked_mul(size)?;
        let end = start.checked_add(size)?;
        let need = end.saturating_add(1);
        while self.generated.len() < need && !self.exhausted {
            self.extend_chunk();
        }
        if start >= self.generated.len() {
            return None;
        }
        let has_next = self.generated.len() > end;
        let end = end.min(self.generated.len());
        Some(Page {
            index,
            candidates: &self.generated[start..end],
            has_next,
        })
    }

    /// A* の取り出し回数の上限に達し、探索が残ったまま候補の生成を打ち切ったか。
    /// 追加生成で打ち切ったとき、既に出した順位は変わらず、後ろの候補が欠けるだけ。計測用で、変換の結果には影響しない。
    pub fn astar_truncated(&self) -> bool {
        self.astar_truncated
    }

    pub fn generated(&self) -> &[Candidate] {
        &self.generated
    }

    /// `generated()[index]` を確定したことを表すイベント。範囲外か、secure なら None（学習しない。NFR-18）。
    pub fn commit(&self, index: usize) -> Option<CommitEvent> {
        if self.ctx.secure {
            return None;
        }
        let candidate = self.generated.get(index)?.clone();
        Some(CommitEvent {
            reading: self.lattice.key().to_owned(),
            candidate,
            analysis: Arc::clone(&self.analysis),
            explicit: index != 0,
            phrase_only: false,
        })
    }

    /// §4.6-7: 辞書の候補を pool_size 件、ひらがなとカタカナの候補を加えて rank し、並べ替えて確定する。
    pub(super) fn build_first_pool(&mut self) {
        let mut pool = self.take_dictionary_candidates(self.opts.pool_size);
        self.exhausted = self.nbest.is_exhausted();

        // かなの候補は A* の先頭 `KANA_COST_BASIS_POOL` 件だけを基準にする（Rewriter・予約枠の候補や
        // `pool_size` で動かさない。ADR 0048 §4）
        let kana_cost = pool
            .iter()
            .take(KANA_COST_BASIS_POOL)
            .map(|c| c.base_cost)
            .max()
            .unwrap_or(0)
            + 1;
        let best_cost = pool.iter().map(|c| c.base_cost).min().unwrap_or(0);
        // Rewriter のアンカーも A* の候補だけで作る
        let anchor_costs: Vec<i32> = pool.iter().map(|c| c.base_cost).collect();
        let reserved = self.reserve_word_candidates(&pool);
        pool.extend(reserved);
        self.add_rewriter_candidates(&mut pool, anchor_costs);
        let hiragana = self.lattice.key().to_owned();
        let katakana = hiragana_to_katakana(&hiragana);
        // カタカナ語らしい読みだけ、カタカナの候補のコストを下げる（#271。既定は無効）。
        // 辞書に同じ表記の 1 語の候補があるときは、その候補のコストを下げる
        // （ファイル + メイ のように複数の語に分かれる経路は動かさない）
        let like = &self.opts.katakana_like;
        // K1（ADR 0037）: 未知語のカタカナ（辞書に同じ表記の 1 語がないとき）は、読みの文字数で上限を掛けてから下げる
        let katakana_cost = like.lowered_cost(
            &hiragana,
            like.unknown_cost(&hiragana, kana_cost),
            best_cost,
        );
        for c in pool
            .iter_mut()
            .filter(|c| c.surface == katakana && c.segments.len() == 1)
        {
            c.base_cost = like.lowered_cost(&hiragana, c.base_cost, best_cost);
            c.score = c.base_cost;
        }
        for (surface, origin, cost) in [
            (hiragana, CandidateOrigin::Hiragana, kana_cost),
            (katakana, CandidateOrigin::Katakana, katakana_cost),
        ] {
            if self.seen.insert(surface.clone()) {
                pool.push(self.single_segment_candidate(surface, origin, cost));
            }
        }
        self.add_english_replacements(&mut pool);
        self.add_learned_candidates(&mut pool);
        self.rank_and_append(pool);
        self.rescue_generated_kana();
    }

    /// ADR 0052: 並べ終えた最初のプール（`generated`）に、読みそのままのかなの救済をかける
    pub(super) fn rescue_generated_kana(&mut self) {
        let hiragana = self.lattice.key().to_owned();
        let katakana = hiragana_to_katakana(&hiragana);
        rescue_reading_kana(
            &mut self.generated,
            &hiragana,
            &katakana,
            self.opts.kana_rescue_rank,
        );
    }

    /// ADR 0048 §3 の規則で予約枠の候補を作る。`pool` は A* から取った候補だけ。
    ///
    /// 上位の候補が 2 語以上の合成（助詞・助動詞を含まない）で覆う区間を、辞書の 1 語のノードが
    /// ちょうど覆えるとき、その語を通る最良の経路を `word_reserve` 件まで足す。
    /// 探索の予算は主の A* とは別に `max_astar_pops` 1 つ分を、全区間で分け合う。
    fn reserve_word_candidates(&mut self, pool: &[Candidate]) -> Vec<Candidate> {
        let mut out = Vec::new();
        if self.opts.word_reserve == 0 {
            return out;
        }
        let existing: HashSet<(u32, u32, WordId)> = pool
            .iter()
            .flat_map(|c| {
                segment_spans(c)
                    .into_iter()
                    .zip(&c.segments)
                    .filter_map(|((start, end), seg)| seg.word.map(|w| (start, end, w)))
            })
            .collect();
        let mut tried: HashSet<(u32, u32)> = HashSet::new();
        let mut pops = self.opts.max_astar_pops;
        for cand in pool {
            let spans = segment_spans(cand);
            let composable: Vec<bool> = cand
                .segments
                .iter()
                .map(|s| is_composable_segment(&*self.grammar, s))
                .collect();
            for len in MIN_COMPOSITE_SEGMENTS..=cand.segments.len() {
                for i in 0..=cand.segments.len() - len {
                    if !composable[i..i + len].iter().all(|&ok| ok) {
                        continue;
                    }
                    if out.len() >= self.opts.word_reserve || pops == 0 {
                        return out;
                    }
                    let (start, end) = (spans[i].0, spans[i + len - 1].1);
                    if !tried.insert((start, end)) {
                        continue;
                    }
                    let Some(node_id) = self.covering_word_node(start, end) else {
                        continue;
                    };
                    let word = self.lattice.node(node_id).word;
                    if word.is_some_and(|w| existing.contains(&(start, end, w))) {
                        continue;
                    }
                    if let Some(c) = self.best_candidate_through(node_id, &mut pops) {
                        out.push(c);
                    }
                }
            }
        }
        out
    }

    /// 区間 `[start, end)` をちょうど覆う辞書のノードのうち、ノードのコストが最小のもの（未知語は除く）
    fn covering_word_node(&self, start: u32, end: u32) -> Option<u32> {
        self.lattice
            .ending_at(end)
            .iter()
            .copied()
            .filter(|&id| {
                let n = self.lattice.node(id);
                n.start == start && n.word.is_some()
            })
            .min_by_key(|&id| self.lattice.node(id).cost)
    }

    /// ノードを必ず通る最良の経路を候補にする。表記が既に出ているときは足さない（`seen`）。
    /// 辞書から引けないパスは飛ばして次を取る。予算は `pops` から引く。
    fn best_candidate_through(&mut self, node_id: u32, pops: &mut usize) -> Option<Candidate> {
        let mut nbest = NBest::through(
            &self.lattice,
            &*self.grammar,
            self.nbest.end_left_id(),
            node_id,
        );
        let path = loop {
            let path = nbest.next(&self.lattice, &*self.grammar, pops)?;
            if let Some(cand) = self.path_to_candidate(&path) {
                break cand;
            }
        };
        self.seen.insert(path.surface.clone()).then_some(path)
    }

    /// この読みで前に選んだ表記がプールにないとき、辞書の経路を探して `learned_reserve` 件まで足す（ADR 0098 §2.4）。
    ///
    /// 経路のない表記（辞書から消えた語など）は足さない。コストは経路のコストのままで、ほかの候補と一緒に並べる。
    /// かな・Rewriter の候補のコストの基準を動かさないように、プールの最後に呼ぶ。
    /// 探索の予算は主の A* とは別に `max_astar_pops` 1 つ分を、全部の表記で分け合う。
    fn add_learned_candidates(&mut self, pool: &mut Vec<Candidate>) {
        if self.opts.learned_reserve == 0 {
            return;
        }
        let surfaces = self.ranker.learned_surfaces(&self.rank_input(), &self.seen);
        let mut pops = self.opts.max_astar_pops;
        let mut added = 0;
        for surface in surfaces {
            if added >= self.opts.learned_reserve || pops == 0 {
                return;
            }
            if let Some(cand) = self.best_candidate_spelled(&surface, &mut pops)
                && self.seen.insert(surface)
            {
                pool.push(cand);
                added += 1;
            }
        }
    }

    /// 表記が `surface` とちょうど同じになる最良の経路の候補。経路がなければ None。予算は `pops` から引く。
    fn best_candidate_spelled(&self, surface: &str, pops: &mut usize) -> Option<Candidate> {
        let mut nbest = NBest::spelling(
            &self.lattice,
            &*self.grammar,
            self.nbest.end_left_id(),
            surface,
            |node| self.node_surface(node),
        );
        let path = nbest.next(&self.lattice, &*self.grammar, pops)?;
        self.path_to_candidate(&path)
    }

    /// 英字の語を含む候補ごとに、その語を読みのカタカナなどに置き換えた候補を足す（ADR 0020 §3.4）。
    /// 表記が未出のものだけ。コストは元の候補と同じ（最後の段で1位にするのは `CompositeRanker`）。
    fn add_english_replacements(&mut self, pool: &mut Vec<Candidate>) {
        let replaced: Vec<Candidate> = pool
            .iter()
            .filter_map(|c| english_first::variant(c, &*self.dict))
            .collect();
        for cand in replaced {
            if self.seen.insert(cand.surface.clone()) {
                pool.push(cand);
            }
        }
    }

    /// Rewriter の候補をプールに足す（ADR 0002 §6.2-5）。表記が既に出ているものは捨てる。
    /// base_cost = 辞書の候補を base_cost の昇順に並べた `rewriter_anchor` 番目 + 1。
    /// 番号が候補数を超えれば最後の候補を基準にする。`rewriter_anchor = 0` は 1 として扱う。
    /// 日付（`AfterWords`）は同じ規則を `date_anchor` で行う。
    fn add_rewriter_candidates(&mut self, pool: &mut Vec<Candidate>, mut costs: Vec<i32>) {
        if self.rewriters.is_empty() {
            return;
        }
        costs.sort_unstable();
        let cost_after = |n: usize| {
            let n = n.max(1).min(costs.len().max(1));
            costs.get(n - 1).copied().unwrap_or(0).saturating_add(1)
        };
        let base_cost = cost_after(self.opts.rewriter_anchor);
        // `AfterWords` は `date_anchor` 番目の直後（日付用。#80）
        let after_words_cost = cost_after(self.opts.date_anchor);
        // `Front` は辞書の候補で一番低いコストより 1 低くする（ADR 0032 §8）。
        // 同じコスト同士は足した順のまま並ぶ（score の安定ソート）。
        let front_cost = costs.first().copied().unwrap_or(0).saturating_sub(1);

        let input = RewriteInput {
            reading: self.lattice.key(),
            context: &self.ctx,
            now: self.clock.now(),
        };
        let mut produced = Vec::new();
        for rewriter in &self.rewriters {
            let mut out = Vec::new();
            rewriter.rewrite(&input, &mut out);
            produced.extend(out.into_iter().map(|c| (rewriter.name(), c)));
        }
        for (name, cand) in produced {
            if cand.surface.is_empty() || !self.seen.insert(cand.surface.clone()) {
                continue;
            }
            let origin = CandidateOrigin::Rewriter {
                name,
                format: cand.format,
            };
            let cost = match cand.position {
                RewritePosition::Anchor => base_cost,
                RewritePosition::Front => front_cost,
                RewritePosition::AfterWords => after_words_cost,
            };
            pool.push(self.single_segment_candidate(cand.surface, origin, cost));
        }
    }

    /// §4.6-8: A* を再開して chunk_size 件を追加し、その塊だけを rank して末尾に足す。
    fn extend_chunk(&mut self) {
        let chunk = self.take_dictionary_candidates(self.opts.chunk_size);
        if chunk.is_empty() || self.nbest.is_exhausted() {
            // 候補が 1 件も取れないのに探索が残っている = 上限（`max_astar_pops`）で打ち切った
            self.astar_truncated = chunk.is_empty() && !self.nbest.is_exhausted();
            self.exhausted = true;
        }
        self.rank_and_append(chunk);
    }

    /// A* から、表記が未出のパスを最大 `want` 件取り出して候補にする。
    /// 1回の呼び出しで展開する数は `max_astar_pops` まで。
    fn take_dictionary_candidates(&mut self, want: usize) -> Vec<Candidate> {
        let mut out = Vec::with_capacity(want);
        let mut pops = self.opts.max_astar_pops;
        while out.len() < want {
            let Some(path) = self.nbest.next(&self.lattice, &*self.grammar, &mut pops) else {
                break;
            };
            let Some(cand) = self.path_to_candidate(&path) else {
                continue;
            };
            if self.seen.insert(cand.surface.clone()) {
                out.push(cand);
            }
        }
        out
    }

    /// ノードの表記。辞書側のエントリが引けないか、読みにない小書きのかな・長音を足す語なら None
    fn node_surface<'a>(&'a self, node: &Node) -> Option<&'a str> {
        let reading = self.lattice.slice(node);
        let surface = match node.word {
            Some(word) => self.dict.entry(word)?.surface,
            None => reading,
        };
        (!excludes_uninput_small_kana(node.word, surface, reading)).then_some(surface)
    }

    /// 辞書から表記を引いて候補にする。辞書側のエントリが引けなければ None（そのパスは捨てる）。
    fn path_to_candidate(&self, path: &Path) -> Option<Candidate> {
        let mut segments = Vec::with_capacity(path.nodes.len());
        let mut surface = String::new();
        for &id in &path.nodes {
            let node = self.lattice.node(id);
            let reading = self.lattice.slice(node);
            let seg_surface = self.node_surface(node)?;
            surface.push_str(seg_surface);
            segments.push(Segment {
                reading: reading.to_owned(),
                surface: seg_surface.to_owned(),
                word: node.word,
                left_id: node.left_id,
                right_id: node.right_id,
                pos_id: node.pos_id,
            });
        }
        Some(Candidate {
            marks: Default::default(),
            surface,
            segments,
            base_cost: path.cost,
            score: path.cost,
            origin: CandidateOrigin::Dictionary,
        })
    }

    /// 未知語の1セグメントだけを持つ候補（かな、Rewriter の候補）。
    fn single_segment_candidate(
        &self,
        surface: String,
        origin: CandidateOrigin,
        cost: i32,
    ) -> Candidate {
        let unk = self.grammar.unknown();
        Candidate {
            marks: Default::default(),
            segments: vec![Segment {
                reading: self.lattice.key().to_owned(),
                surface: surface.clone(),
                word: None,
                left_id: unk.left_id,
                right_id: unk.right_id,
                pos_id: unk.pos_id,
            }],
            surface,
            base_cost: cost,
            score: cost,
            origin,
        }
    }

    fn rank_input(&self) -> RankInput<'_> {
        RankInput {
            reading: self.lattice.key(),
            context: &self.ctx,
            grammar: &*self.grammar,
            analysis: &self.analysis,
            dict: &*self.dict,
            deadline: self.deadline,
        }
    }

    /// 塊を Ranker に渡し、score の安定ソートをして確定済みの列の末尾に足す。
    fn rank_and_append(&mut self, mut chunk: Vec<Candidate>) {
        if chunk.is_empty() {
            return;
        }
        self.ranker.rank(&self.rank_input(), &mut chunk);
        chunk.sort_by_key(|c| c.score);
        self.generated.append(&mut chunk);
    }
}

/// 合成の部品になる（辞書の語で、助詞・助動詞でない）セグメントか
pub(super) fn is_composable_segment(grammar: &dyn Grammar, seg: &Segment) -> bool {
    seg.word.is_some()
        && grammar
            .known_pos_attr(seg.pos_id)
            .is_some_and(|a| !NON_COMPOSITE_CLASSES.contains(&a.head.class))
}

/// ADR 0052 §3.1: 読みそのままの平仮名・片仮名が `limit` 位（1 始まり）より後ろにあるときだけ、
/// `limit - k + 1`〜`limit` 位（k = 後ろにあった件数）へ相対順のまま差し込む。
/// `limit` 位以内のかなは動かさない。押し出された候補は消えず後ろへずれる。score は書き換えない。冪等。
/// `limit` = 0 なら何もしない
pub(super) fn rescue_reading_kana(
    cands: &mut Vec<Candidate>,
    hiragana: &str,
    katakana: &str,
    limit: usize,
) {
    if limit == 0 {
        return;
    }
    let is_target = |c: &Candidate| c.surface == hiragana || c.surface == katakana;
    let mut behind = Vec::new();
    let mut i = limit;
    while i < cands.len() {
        if is_target(&cands[i]) {
            behind.push(cands.remove(i));
        } else {
            i += 1;
        }
    }
    if behind.is_empty() {
        return;
    }
    // 範囲内の最後の位置に対象がいるとき（k = 1）は、その対象を `limit` 位に残したまま、
    // 後ろにあった方を `limit - 1` 位に入れる（範囲内の対象を押し出さない）
    let window_start = limit.saturating_sub(behind.len()).min(cands.len());
    let mut kept = Vec::new();
    let mut i = window_start;
    while i < cands.len().min(limit) {
        if is_target(&cands[i]) {
            kept.push(cands.remove(i));
        } else {
            i += 1;
        }
    }
    let at = limit
        .saturating_sub(behind.len() + kept.len())
        .min(cands.len());
    for (offset, c) in behind.into_iter().chain(kept).enumerate() {
        cands.insert(at + offset, c);
    }
}

/// 確定のイベント。特徴量は学習側（`LearningStore::record`）で作る。
#[derive(Clone, Debug)]
pub struct CommitEvent {
    pub reading: String,
    pub candidate: Candidate,
    pub analysis: Arc<AnalyzedContext>,
    /// 人間が 1 位（0 番）以外を選んだ確定か（ADR 0057）。1 位のまま確定したものは意図が弱い
    /// （慌てて確定したかもしれない）ので、学習の重みを弱める。選んだ候補が 1 位だったときは false
    pub explicit: bool,
    /// 読み全体の `phrase` の行だけを作り、語（`word`）の行は作らない（ADR 0098 §3.2 AC-11）。
    /// 文節のモードの「読み全体」の事象。語は、選び直した文節の事象だけが覚える
    pub phrase_only: bool,
}

pub struct Page<'a> {
    pub index: usize,
    pub candidates: &'a [Candidate],
    pub has_next: bool,
}
