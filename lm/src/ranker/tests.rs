use std::sync::atomic::AtomicUsize;
use std::time::Duration;

use ikari_core::{AnalyzedContext, Context, DenseGrammar, InMemoryDictionary, UnknownParams};

use super::*;
use crate::error::LmError;
use crate::profile::PromptFormat;

/// モックの挙動と観測
#[derive(Default)]
struct MockState {
    loads: AtomicUsize,
    drops: AtomicUsize,
    calls: AtomicUsize,
    prompts: Mutex<Vec<String>>,
    /// 1回の採点にかかる時間
    delay: Mutex<Duration>,
    /// `delay` を分ける区切りの数（decode に見立てる。区切りで取り消しの印を見る。0 は 1 と同じ）
    steps: AtomicUsize,
    /// 読み込みにかかる時間
    load_delay: Mutex<Duration>,
    fail_load: AtomicBool,
    /// 表記 -> NLL
    table: Mutex<HashMap<String, f32>>,
}

struct MockScorer {
    state: Arc<MockState>,
}

impl LmScorer for MockScorer {
    fn nll(
        &mut self,
        prompt: &str,
        candidates: &[String],
        cancel: &CancelToken,
    ) -> Result<Vec<f32>, LmError> {
        self.state.calls.fetch_add(1, Ordering::SeqCst);
        lock(&self.state.prompts).push(prompt.to_owned());
        let delay = *lock(&self.state.delay);
        let steps = self.state.steps.load(Ordering::SeqCst).max(1);
        for _ in 0..steps {
            if cancel.is_cancelled() {
                return Err(LmError::Cancelled);
            }
            thread::sleep(delay / steps as u32);
        }
        let table = lock(&self.state.table);
        Ok(candidates
            .iter()
            .map(|c| table.get(c).copied().unwrap_or(10.0))
            .collect())
    }
}

impl Drop for MockScorer {
    fn drop(&mut self) {
        self.state.drops.fetch_add(1, Ordering::SeqCst);
    }
}

fn loader(state: &Arc<MockState>) -> LmLoader {
    let state = Arc::clone(state);
    Arc::new(move || {
        thread::sleep(*lock(&state.load_delay));
        if state.fail_load.load(Ordering::SeqCst) {
            return Err(LmError::Load("mock failure".to_owned()));
        }
        state.loads.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(MockScorer {
            state: Arc::clone(&state),
        }))
    })
}

fn mock(nlls: &[(&str, f32)]) -> Arc<MockState> {
    let s = Arc::new(MockState::default());
    let mut t = lock(&s.table);
    for (k, v) in nlls {
        t.insert((*k).to_owned(), *v);
    }
    drop(t);
    s
}

/// 暖機のテストの予算（ms）。モックの遅れ（数十 ms）より桁で長い
const WARM_UP_TEST_BUDGET_MS: u64 = 10_000;

fn cfg(budget_ms: u64, idle_ms: u64) -> LmRankerConfig {
    LmRankerConfig {
        budget: ikari_testtime::ms(budget_ms),
        idle_unload: ikari_testtime::ms(idle_ms),
        load_retry: ikari_testtime::ms(50),
        ..LmRankerConfig::default()
    }
}

/// 上限 6000 を明示した設定（既定は上限なし。2026-12-29 ユーザー決定）
fn capped_cfg(budget_ms: u64, idle_ms: u64) -> LmRankerConfig {
    LmRankerConfig {
        max_total: MaxTotal::Capped(6000),
        ..cfg(budget_ms, idle_ms)
    }
}

fn cand(surface: &str, base: i32, origin: CandidateOrigin) -> Candidate {
    Candidate {
        marks: Default::default(),
        surface: surface.to_owned(),
        segments: Vec::new(),
        base_cost: base,
        score: base,
        origin,
    }
}

fn dict_cand(surface: &str, base: i32) -> Candidate {
    cand(surface, base, CandidateOrigin::Dictionary)
}

struct Fixture {
    grammar: DenseGrammar,
    dict: InMemoryDictionary,
    analysis: AnalyzedContext,
}

impl Fixture {
    fn new() -> Self {
        let g = DenseGrammar::new(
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
        let dict = InMemoryDictionary::new(0);
        Self {
            grammar: g,
            dict,
            analysis: AnalyzedContext::default(),
        }
    }

    /// 締め切りは「今 + ranker の budget」（budget が待ちの上限なので、従来の挙動と同じ）
    fn rank(&self, r: &LmRanker, ctx: &Context, reading: &str, cands: &mut [Candidate]) {
        let deadline = Some(Instant::now() + r.cfg.budget);
        self.rank_until(r, ctx, reading, cands, deadline);
    }

    fn rank_until(
        &self,
        r: &LmRanker,
        ctx: &Context,
        reading: &str,
        cands: &mut [Candidate],
        deadline: Option<Instant>,
    ) {
        let input = RankInput {
            reading,
            context: ctx,
            grammar: &self.grammar,
            analysis: &self.analysis,
            dict: &self.dict,
            deadline,
        };
        r.rank(&input, cands);
    }
}

fn scores(c: &[Candidate]) -> Vec<(String, i32)> {
    c.iter().map(|c| (c.surface.clone(), c.score)).collect()
}

fn wait_until(mut cond: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + ikari_testtime::scaled(Duration::from_secs(5));
    while Instant::now() < deadline {
        if cond() {
            return true;
        }
        thread::sleep(ikari_testtime::ms(5));
    }
    false
}

#[test]
fn rate_stays_within_one_when_the_request_cannot_be_sent() {
    // ローダーがパニックするとワーカーが終わり、以降の要求は送れない（`!sent` の経路）
    let loader: LmLoader = Arc::new(|| panic!("loader panics on purpose"));
    let r = LmRanker::new(loader, cfg(50, 60_000));
    let fx = Fixture::new();
    let ctx = Context::new().with_left_text("文脈");
    let mut cands = vec![dict_cand("品詞", 5000)];
    fx.rank(&r, &ctx, "ひんし", &mut cands); // 送れるが、返事が来ない
    assert!(wait_until(|| {
        lock(&r.worker).as_ref().is_some_and(|h| h.is_finished())
    }));
    for i in 0..3 {
        let reading = format!("ひんし{i}");
        fx.rank(&r, &ctx, &reading, &mut cands);
    }
    let s = r.stats();
    assert_eq!(s.calls, 4);
    assert_eq!(s.timeouts, 4, "every call timed out, once each");
    assert_eq!(s.requests, 1, "only the first request reached the queue");
    assert_eq!(s.timeout_rate(), 1.0);
    assert_eq!(scores(&cands), vec![("品詞".to_owned(), 5000)]);
}

#[test]
fn rate_stays_within_one_when_many_calls_overlap() {
    let state = mock(&[("品詞", 1.0)]);
    *lock(&state.delay) = ikari_testtime::ms(150);
    let r = LmRanker::new(loader(&state), cfg(10, 60_000));
    let fx = Fixture::new();
    let ctx = Context::new().with_left_text("文脈");
    const THREADS: usize = 8;
    const CALLS_PER_THREAD: usize = 5;
    thread::scope(|scope| {
        for t in 0..THREADS {
            let (r, fx, ctx) = (&r, &fx, &ctx);
            scope.spawn(move || {
                for i in 0..CALLS_PER_THREAD {
                    // 同じ要求と別の要求を混ぜて、処理中の要求に重ねる
                    let reading = if i % 2 == 0 {
                        "ひんし".to_owned()
                    } else {
                        format!("ひんし{t}")
                    };
                    let mut cands = vec![dict_cand("品詞", 5000)];
                    fx.rank(r, ctx, &reading, &mut cands);
                }
            });
        }
    });
    let s = r.stats();
    assert_eq!(s.calls, (THREADS * CALLS_PER_THREAD) as u64);
    assert!(s.timeouts <= s.calls, "{s:?}");
    assert!(s.timeout_rate() <= 1.0, "{s:?}");
    // 遅いスコアラーなので、ほとんどが時間切れになる
    assert!(s.timeout_rate() > 0.5, "{s:?}");
}

#[test]
fn edge_prompt_is_sent_with_the_context_tag_and_without_conditions() {
    let state = mock(&[("構成", 1.0)]);
    let r = LmRanker::new(
        loader(&state),
        LmRankerConfig {
            format: PromptFormat::KanakanjiEdge,
            ..cfg(2000, 60_000)
        },
    );
    let fx = Fixture::new();
    // 左文脈が空でも EE02 を置く。話題は付けない
    let mut cands = vec![dict_cand("構成", 5000)];
    fx.rank(&r, &Context::new(), "こうせい", &mut cands);
    let ctx = Context::new().with_left_text("システムの");
    let mut cands = vec![dict_cand("構成", 5000)];
    fx.rank(&r, &ctx, "こうせい", &mut cands);
    let prompts = lock(&state.prompts).clone();
    assert_eq!(
        prompts,
        vec![
            "\u{EE02}\u{EE00}コウセイ\u{EE01}".to_owned(),
            "\u{EE02}システムの\u{EE00}コウセイ\u{EE01}".to_owned(),
        ]
    );
}

#[test]
fn scores_are_added_relative_to_the_best_nll() {
    let state = mock(&[("品詞", 2.0), ("瀕死", 5.5), ("貧しい", 9.0)]);
    let r = LmRanker::new(loader(&state), capped_cfg(2000, 60_000));
    let fx = Fixture::new();
    let ctx = Context::new().with_left_text("ユーザー辞書に単語を登録するときは");
    let mut cands = vec![
        dict_cand("瀕死", 5000),
        dict_cand("品詞", 5100),
        dict_cand("貧しい", 5200),
    ];
    fx.rank(&r, &ctx, "ひんし", &mut cands);
    assert_eq!(
        scores(&cands),
        vec![
            ("瀕死".to_owned(), 5000 + 3500),
            ("品詞".to_owned(), 5100),
            ("貧しい".to_owned(), 5200 + 6000), // 7000 だが max_total で頭打ち
        ]
    );
    let s = r.stats();
    assert_eq!((s.requests, s.completed, s.timeouts), (1, 1, 0));
    assert!(s.loaded);
    assert_eq!(s.loads, 1);
    // プロンプトには左文脈と読み（カタカナ）が入る
    let prompts = lock(&state.prompts);
    assert!(prompts[0].contains("ユーザー辞書に単語を登録するときは"));
    assert!(prompts[0].contains("\u{EE00}ヒンシ\u{EE01}"));
}

#[test]
fn alpha_scales_the_delta() {
    let state = mock(&[("a", 1.0), ("b", 2.0)]);
    let mut c = cfg(2000, 60_000);
    c.alpha = 0.5;
    let r = LmRanker::new(loader(&state), c);
    let fx = Fixture::new();
    let mut cands = vec![dict_cand("a", 100), dict_cand("b", 100)];
    fx.rank(&r, &Context::new(), "x", &mut cands);
    assert_eq!(cands[0].score, 100);
    assert_eq!(cands[1].score, 600);
}

#[test]
fn rewriter_candidates_follow_the_best_dictionary_candidate() {
    let state = mock(&[("bad", 9.0), ("good", 1.0)]);
    let r = LmRanker::new(loader(&state), capped_cfg(2000, 60_000));
    let fx = Fixture::new();
    let rw = CandidateOrigin::Rewriter {
        name: "date",
        format: 1,
    };
    let mut cands = vec![
        dict_cand("good", 100),
        cand("2026/10/11", 101, rw),
        dict_cand("bad", 200),
    ];
    fx.rank(&r, &Context::new(), "きょう", &mut cands);
    // good が最小の NLL（加算 0）なので、Rewriter の候補も 0。bad だけが後ろへ下がる
    assert_eq!(cands[1].score, 101);
    assert_eq!(cands[2].score, 200 + 6000);
    // Rewriter の候補は採点の対象にならない
    let prompts = lock(&state.prompts);
    assert_eq!(prompts.len(), 1);
    drop(prompts);
    assert_eq!(state.calls.load(Ordering::SeqCst), 1);
}

#[test]
fn candidates_beyond_the_limit_get_the_worst_delta() {
    let state = mock(&[("a", 1.0), ("b", 3.0)]);
    let mut c = cfg(2000, 60_000);
    c.max_candidates = 2;
    let r = LmRanker::new(loader(&state), c);
    let fx = Fixture::new();
    let mut cands = vec![dict_cand("a", 0), dict_cand("b", 0), dict_cand("c", 0)];
    fx.rank(&r, &Context::new(), "x", &mut cands);
    assert_eq!(
        cands.iter().map(|c| c.score).collect::<Vec<_>>(),
        vec![0, 2000, 2000]
    );
}

/// ADR 0098 §2.4-6: 枠を超えたら、学習した候補 → かな → 残り の順に採点する
#[test]
fn learned_candidates_are_scored_even_beyond_the_limit() {
    let state = mock(&[("a", 1.0), ("b", 2.0), ("kana", 3.0), ("learned", 1.5)]);
    let mut c = capped_cfg(2000, 60_000);
    c.max_candidates = 3;
    let r = LmRanker::new(loader(&state), c);
    let fx = Fixture::new();
    let mut cands = vec![
        dict_cand("a", 0),
        dict_cand("b", 0),
        cand("kana", 0, CandidateOrigin::Hiragana),
        marked(dict_cand("learned", 0), CandidateMarks::LEARNED),
    ];
    fx.rank(&r, &Context::new(), "x", &mut cands);
    // 落ちるのは、印のない辞書の候補の一番後ろ（b）。採点した中で最悪（kana の 2000）が付く
    assert_eq!(scores_of(&cands), vec![0, 2000, 2000, 500]);
}

/// 印がなければ、枠を超えても今までと同じ先頭の候補を採点する（製品のプールは 辞書 → かな → 英字の置き換え の順）
#[test]
fn without_learned_marks_the_scored_set_is_the_head_of_the_pool() {
    let state = mock(&[("a", 1.0), ("b", 2.0), ("kana", 3.0), ("extra", 1.0)]);
    let mut c = capped_cfg(2000, 60_000);
    c.max_candidates = 3;
    let r = LmRanker::new(loader(&state), c);
    let fx = Fixture::new();
    let mut cands = vec![
        dict_cand("a", 0),
        dict_cand("b", 0),
        cand("kana", 0, CandidateOrigin::Hiragana),
        dict_cand("extra", 0),
    ];
    fx.rank(&r, &Context::new(), "x", &mut cands);
    assert_eq!(scores_of(&cands), vec![0, 1000, 2000, 2000]);
}

#[test]
fn non_finite_nll_is_penalized_not_fatal() {
    let state = mock(&[("a", 1.0), ("long", f32::INFINITY), ("nan", f32::NAN)]);
    let r = LmRanker::new(loader(&state), cfg(2000, 60_000));
    let fx = Fixture::new();
    let mut cands = vec![dict_cand("a", 0), dict_cand("long", 0), dict_cand("nan", 0)];
    fx.rank(&r, &Context::new(), "x", &mut cands);
    assert_eq!(
        cands.iter().map(|c| c.score).collect::<Vec<_>>(),
        vec![0, 6000, 6000]
    );
}

fn unlimited_cfg() -> LmRankerConfig {
    LmRankerConfig {
        max_total: MaxTotal::Unlimited,
        ..cfg(2000, 60_000)
    }
}

#[test]
fn unlimited_max_total_passes_deltas_over_6000() {
    // 差 7000 と 9000。6000 を明示した設定では両方 6000 で止まり、無制限ではそのまま足される
    let nlls = [("a", 1.0), ("b", 8.0), ("c", 10.0)];
    let mk = || vec![dict_cand("a", 0), dict_cand("b", 0), dict_cand("c", 0)];
    let fx = Fixture::new();
    let state = mock(&nlls);
    let r = LmRanker::new(loader(&state), capped_cfg(2000, 60_000));
    let mut capped = mk();
    fx.rank(&r, &Context::new(), "x", &mut capped);
    assert_eq!(
        capped.iter().map(|c| c.score).collect::<Vec<_>>(),
        vec![0, 6000, 6000]
    );
    let state = mock(&nlls);
    let r = LmRanker::new(loader(&state), unlimited_cfg());
    let mut free = mk();
    fx.rank(&r, &Context::new(), "x", &mut free);
    assert_eq!(
        free.iter().map(|c| c.score).collect::<Vec<_>>(),
        vec![0, 7000, 9000]
    );
}

fn marked(mut c: Candidate, marks: CandidateMarks) -> Candidate {
    c.marks = marks;
    c
}

fn scores_of(cands: &[Candidate]) -> Vec<i32> {
    cands.iter().map(|c| c.score).collect()
}

#[test]
fn marked_candidates_stop_at_the_marked_cap_when_unlimited_and_unmarked_do_not() {
    // 差 7000（学習）と 9000（印なし）と 8000（止めない印）。上限なしでも、LEARNED は 6000 で止まる
    let nlls = [("a", 1.0), ("l", 8.0), ("u", 10.0), ("t", 9.0)];
    let state = mock(&nlls);
    let r = LmRanker::new(loader(&state), unlimited_cfg());
    let fx = Fixture::new();
    let mut cands = vec![
        dict_cand("a", 0),
        marked(dict_cand("l", 0), CandidateMarks::LEARNED),
        dict_cand("u", 0),
        marked(dict_cand("t", 0), CandidateMarks::TOWN),
    ];
    fx.rank(&r, &Context::new(), "x", &mut cands);
    assert_eq!(scores_of(&cands), vec![0, 6000, 9000, 8000]);
}

#[test]
fn marked_cap_value_and_mark_list_come_from_the_config() {
    let nlls = [("a", 1.0), ("l", 8.0), ("c", 9.0)];
    let mk = || {
        vec![
            dict_cand("a", 0),
            marked(dict_cand("l", 0), CandidateMarks::LEARNED),
            marked(dict_cand("c", 0), CandidateMarks::LEFT_COMPOUND),
        ]
    };
    let fx = Fixture::new();
    let run = |cfg: LmRankerConfig| {
        let state = mock(&nlls);
        let r = LmRanker::new(loader(&state), cfg);
        let mut cands = mk();
        fx.rank(&r, &Context::new(), "x", &mut cands);
        scores_of(&cands)
    };
    let cfg = LmRankerConfig {
        marked_max_total: 3000,
        ..unlimited_cfg()
    };
    assert_eq!(run(cfg.clone()), vec![0, 3000, 3000]);
    // 止める印から LEARNED を外すと、学習の候補は止まらない
    let cfg = LmRankerConfig {
        marked_cap_marks: CandidateMarks::LEFT_COMPOUND,
        ..cfg
    };
    assert_eq!(run(cfg), vec![0, 7000, 3000]);
    // 止める印が空なら、印は何も変えない
    let cfg = LmRankerConfig {
        marked_cap_marks: CandidateMarks::EMPTY,
        ..unlimited_cfg()
    };
    assert_eq!(run(cfg), vec![0, 7000, 8000]);
}

#[test]
fn defaults_are_uncapped_and_marks_stop_at_6000() {
    // 既定は上限なし（2026-12-29 ユーザー決定）。印のない候補はそのまま、印のある候補は例外の上限 6000 で止まる
    let nlls = [("a", 1.0), ("l", 8.0), ("u", 10.0), ("long", f32::INFINITY)];
    let fx = Fixture::new();
    let run = |m: CandidateMarks| {
        let state = mock(&nlls);
        let r = LmRanker::new(loader(&state), cfg(2000, 60_000));
        let mut cands = vec![
            dict_cand("a", 0),
            marked(dict_cand("l", 0), m),
            marked(dict_cand("u", 0), m),
            marked(dict_cand("long", 0), m),
        ];
        fx.rank(&r, &Context::new(), "x", &mut cands);
        scores_of(&cands)
    };
    assert_eq!(run(CandidateMarks::EMPTY), vec![0, 7000, 9000, 9000]);
    assert_eq!(
        run(CandidateMarks::LEARNED | CandidateMarks::LEFT_COMPOUND),
        vec![0, 6000, 6000, 6000]
    );
}

#[test]
fn marked_non_finite_and_unscored_candidates_stop_at_the_marked_cap() {
    // 非有限の NLL は、上限なしなら有限の最大（9000）。印があれば 6000。採点の対象外も同じ（最悪 9000 → 6000）
    let state = mock(&[
        ("a", 1.0),
        ("big", 10.0),
        ("long", f32::INFINITY),
        ("nan", f32::NAN),
    ]);
    let mut c = unlimited_cfg();
    c.max_candidates = 3;
    let r = LmRanker::new(loader(&state), c);
    let fx = Fixture::new();
    let mut cands = vec![
        dict_cand("a", 0),
        dict_cand("big", 0),
        marked(dict_cand("long", 0), CandidateMarks::LEARNED),
        // max_candidates を超えた分は採点されない
        marked(dict_cand("nan", 0), CandidateMarks::LEFT_COMPOUND),
        dict_cand("unscored", 0),
    ];
    fx.rank(&r, &Context::new(), "x", &mut cands);
    assert_eq!(scores_of(&cands), vec![0, 9000, 6000, 6000, 9000]);
}

#[test]
fn rewriter_candidates_follow_the_anchor_delta_and_stop_when_learned() {
    let rw = || CandidateOrigin::Rewriter {
        name: "t",
        format: 1,
    };
    let state = mock(&[("a", 1.0), ("b", 10.0)]);
    let fx = Fixture::new();
    // 基準（base_cost が最小）は b（印なし、9000）。Rewriter は基準に足した d と同じ
    let mut cands = vec![
        dict_cand("a", 100),
        dict_cand("b", 0),
        cand("r1", 0, rw()),
        marked(cand("r2", 0, rw()), CandidateMarks::LEARNED),
        marked(cand("r3", 0, rw()), CandidateMarks::TOWN),
    ];
    let r = LmRanker::new(loader(&state), unlimited_cfg());
    fx.rank(&r, &Context::new(), "x", &mut cands);
    assert_eq!(scores_of(&cands), vec![100, 9000, 9000, 6000, 9000]);
}

#[test]
fn unlimited_non_finite_nll_gets_the_largest_finite_delta() {
    let state = mock(&[
        ("a", 1.0),
        ("big", 11.0),
        ("long", f32::INFINITY),
        ("nan", f32::NAN),
    ]);
    let r = LmRanker::new(loader(&state), unlimited_cfg());
    let fx = Fixture::new();
    let mut cands = vec![
        dict_cand("a", 0),
        dict_cand("big", 0),
        dict_cand("long", 0),
        dict_cand("nan", 0),
    ];
    fx.rank(&r, &Context::new(), "x", &mut cands);
    assert_eq!(
        cands.iter().map(|c| c.score).collect::<Vec<_>>(),
        vec![0, 10000, 10000, 10000]
    );
}

#[test]
fn unlimited_non_finite_nll_is_at_least_the_default_cap() {
    // 有限の最大の差が小さいときも、非有限は既定の上限（6000）未満にしない
    let state = mock(&[("a", 1.0), ("b", 2.0), ("long", f32::INFINITY)]);
    let r = LmRanker::new(loader(&state), unlimited_cfg());
    let fx = Fixture::new();
    let mut cands = vec![dict_cand("a", 0), dict_cand("b", 0), dict_cand("long", 0)];
    fx.rank(&r, &Context::new(), "x", &mut cands);
    assert_eq!(
        cands.iter().map(|c| c.score).collect::<Vec<_>>(),
        vec![0, 1000, 6000]
    );
}

#[test]
fn unlimited_non_finite_nll_with_a_single_finite_candidate() {
    let state = mock(&[("a", 1.0), ("long", f32::INFINITY)]);
    let r = LmRanker::new(loader(&state), unlimited_cfg());
    let fx = Fixture::new();
    let mut cands = vec![dict_cand("a", 0), dict_cand("long", 0)];
    fx.rank(&r, &Context::new(), "x", &mut cands);
    assert_eq!(
        cands.iter().map(|c| c.score).collect::<Vec<_>>(),
        vec![0, 6000]
    );
}

#[test]
fn timeout_leaves_scores_untouched_and_late_result_is_reused() {
    let state = mock(&[("品詞", 2.0), ("瀕死", 5.0)]);
    *lock(&state.delay) = ikari_testtime::ms(200);
    let r = LmRanker::new(loader(&state), cfg(30, 60_000));
    let fx = Fixture::new();
    let ctx = Context::new().with_left_text("ctx");
    let mk = || vec![dict_cand("瀕死", 5000), dict_cand("品詞", 5100)];

    let mut cands = mk();
    let t = Instant::now();
    fx.rank(&r, &ctx, "ひんし", &mut cands);
    let waited = t.elapsed();
    // NFR-04: 30ms 待って諦める（余裕を見て 150ms 未満）
    assert!(waited < ikari_testtime::ms(150), "{waited:?}");
    assert_eq!(scores(&cands), scores(&mk()));
    assert_eq!(r.stats().timeouts, 1);

    // 同じ変換がもう一度来て、まだ処理中なら、重ねて送らずに戻る
    let mut again = mk();
    fx.rank(&r, &ctx, "ひんし", &mut again);
    assert_eq!(scores(&again), scores(&mk()));
    assert_eq!(r.stats().requests, 1);
    assert_eq!(r.stats().timeouts, 2);
    // 重ねて送らずに戻った分も 1 回の呼び出しとして数えるので、率は 100% を超えない
    assert_eq!(r.stats().calls, 2);
    assert_eq!(r.stats().timeout_rate(), 1.0);

    // 遅れて届いた結果が保持される
    assert!(wait_until(|| r.stats().completed == 1));
    assert!(wait_until(|| lock(&r.shared.late).is_some()));
    let mut third = mk();
    fx.rank(&r, &ctx, "ひんし", &mut third);
    assert_eq!(third[0].score, 5000 + 3000);
    assert_eq!(third[1].score, 5100);
    let s = r.stats();
    assert_eq!(s.late_hits, 1);
    assert_eq!(s.requests, 1, "late hit must not send a new request");
    assert_eq!(s.calls, 3);
    assert!(s.timeouts <= s.calls && s.timeout_rate() < 1.0);
    assert_eq!(state.calls.load(Ordering::SeqCst), 1);
}

#[test]
fn waits_only_until_the_deadline_even_when_the_budget_is_longer() {
    let state = mock(&[("品詞", 2.0), ("瀕死", 5.0)]);
    *lock(&state.delay) = ikari_testtime::ms(400);
    let r = LmRanker::new(loader(&state), cfg(2000, 60_000));
    let fx = Fixture::new();
    let ctx = Context::new().with_left_text("ctx");
    let mut cands = vec![dict_cand("瀕死", 5000), dict_cand("品詞", 5100)];
    let t = Instant::now();
    let deadline = Some(Instant::now() + ikari_testtime::ms(40));
    fx.rank_until(&r, &ctx, "ひんし", &mut cands, deadline);
    let waited = t.elapsed();
    assert!(waited < ikari_testtime::ms(200), "{waited:?}");
    assert_eq!(
        scores(&cands),
        vec![("瀕死".to_owned(), 5000), ("品詞".to_owned(), 5100)]
    );
    assert_eq!(r.stats().timeouts, 1);
    assert_eq!(r.stats().expired, 0);
}

#[test]
fn budget_is_still_the_ceiling_when_the_deadline_is_far() {
    let state = mock(&[("a", 1.0), ("b", 2.0)]);
    *lock(&state.delay) = ikari_testtime::ms(400);
    let r = LmRanker::new(loader(&state), cfg(30, 60_000));
    let fx = Fixture::new();
    let mut cands = vec![dict_cand("a", 0), dict_cand("b", 0)];
    let t = Instant::now();
    let deadline = Some(Instant::now() + ikari_testtime::scaled(Duration::from_secs(10)));
    fx.rank_until(&r, &Context::new(), "x", &mut cands, deadline);
    assert!(t.elapsed() < ikari_testtime::ms(200), "{:?}", t.elapsed());
    assert_eq!(r.stats().timeouts, 1);
}

#[test]
fn an_expired_or_missing_deadline_sends_nothing() {
    let state = mock(&[("a", 1.0), ("b", 2.0)]);
    let r = LmRanker::new(loader(&state), cfg(2000, 60_000));
    let fx = Fixture::new();
    let ctx = Context::new().with_left_text("ctx");

    // 過ぎた締め切り: 送らない。時間切れとして数える（calls に含む）
    let mut c = vec![dict_cand("a", 0), dict_cand("b", 0)];
    let past = Instant::now().checked_sub(ikari_testtime::ms(1));
    fx.rank_until(&r, &ctx, "x", &mut c, past);
    assert_eq!(c.iter().map(|c| c.score).collect::<Vec<_>>(), vec![0, 0]);
    let s = r.stats();
    assert_eq!((s.calls, s.timeouts, s.expired, s.requests), (1, 1, 1, 0));
    assert!(s.timeout_rate() <= 1.0);

    // 締め切りなし: LM を使わない。calls にも数えない
    fx.rank_until(&r, &ctx, "x", &mut c, None);
    let s = r.stats();
    assert_eq!((s.calls, s.declined, s.requests), (1, 1, 0));
    // モデルは読み込まれてもいない
    assert_eq!(state.loads.load(Ordering::SeqCst), 0);
    assert!(!s.loaded);
}

#[test]
fn all_rank_calls_of_one_conversion_share_one_deadline() {
    // 1つ目の rank が締め切りまで待って時間切れになったら、2つ目は待たずに戻る
    let state = mock(&[("a", 1.0), ("b", 2.0)]);
    *lock(&state.delay) = ikari_testtime::ms(300);
    let r = LmRanker::new(loader(&state), cfg(2000, 60_000));
    let fx = Fixture::new();
    let ctx = Context::new().with_left_text("ctx");
    let deadline = Some(Instant::now() + ikari_testtime::ms(50));
    let t = Instant::now();
    let mut first = vec![dict_cand("a", 0), dict_cand("b", 0)];
    fx.rank_until(&r, &ctx, "x", &mut first, deadline);
    let after_first = t.elapsed();
    let mut second = vec![dict_cand("a", 0), dict_cand("c", 0)];
    fx.rank_until(&r, &ctx, "x", &mut second, deadline);
    assert!(t.elapsed() - after_first < ikari_testtime::ms(20));
    let s = r.stats();
    assert_eq!((s.calls, s.timeouts, s.expired, s.requests), (2, 2, 1, 1));
}

#[test]
fn a_finished_late_result_is_used_even_after_the_deadline() {
    // 先行計算（長い締め切り）が終わったあとの、締め切りが「今」の呼び出しは、待たずに結果だけ使う
    let state = mock(&[("品詞", 2.0), ("瀕死", 5.0)]);
    *lock(&state.delay) = ikari_testtime::ms(100);
    let r = LmRanker::new(loader(&state), cfg(2000, 60_000));
    let fx = Fixture::new();
    let ctx = Context::new().with_left_text("ctx");
    let mk = || vec![dict_cand("瀕死", 5000), dict_cand("品詞", 5100)];
    let mut early = mk();
    let soon = Some(Instant::now() + ikari_testtime::ms(10));
    fx.rank_until(&r, &ctx, "ひんし", &mut early, soon);
    assert_eq!(r.stats().timeouts, 1);
    assert!(wait_until(|| lock(&r.shared.late).is_some()));

    let mut later = mk();
    fx.rank_until(&r, &ctx, "ひんし", &mut later, Some(Instant::now()));
    assert_eq!(later[0].score, 5000 + 3000);
    assert_eq!(later[1].score, 5100);
    let s = r.stats();
    assert_eq!((s.late_hits, s.requests, s.expired), (1, 1, 0));
}

#[test]
fn warm_up_loads_the_model_and_scores_once_without_touching_the_rates() {
    let state = mock(&[]);
    *lock(&state.load_delay) = ikari_testtime::ms(50);
    *lock(&state.delay) = ikari_testtime::ms(20);
    // 予算は採点の遅れより十分長くする（負荷が高くても、後半の本番の呼び出しが時間切れにならない）。
    // 読み込みと採点の遅れは、warm_up がそれらを待ってから返すことの確認にだけ使う
    let r = LmRanker::new(loader(&state), cfg(WARM_UP_TEST_BUDGET_MS, 60_000));
    assert!(!r.stats().loaded);
    r.warm_up();
    let s = r.stats();
    assert!(s.loaded);
    assert_eq!((s.loads, s.warm_ups, s.calls, s.timeouts), (1, 1, 0, 0));
    assert_eq!(state.calls.load(Ordering::SeqCst), 1);
    // ダミーの採点は「きょう」の短い読み
    let prompts = lock(&state.prompts);
    assert!(
        prompts[0].contains("\u{EE00}キョウ\u{EE01}"),
        "{:?}",
        prompts[0]
    );
    drop(prompts);
    // 暖機のあとの本番の呼び出しは、読み込みを待たずに採点まで進む（採点の遅れは外す）
    *lock(&state.delay) = Duration::ZERO;
    let fx = Fixture::new();
    let mut c = vec![dict_cand("a", 0), dict_cand("b", 0)];
    *lock(&state.table) = [("a".to_owned(), 1.0), ("b".to_owned(), 2.0)].into();
    fx.rank(&r, &Context::new(), "x", &mut c);
    assert_eq!(c[1].score, 1000);
    assert_eq!(r.stats().loads, 1);
}

#[test]
fn warm_up_after_idle_unload_reloads_the_model() {
    let state = mock(&[("a", 1.0)]);
    let r = LmRanker::new(loader(&state), cfg(30, 60));
    r.warm_up();
    assert!(wait_until(|| r.stats().unloads == 1));
    r.warm_up();
    assert!(r.stats().loaded);
    assert_eq!(state.loads.load(Ordering::SeqCst), 2);
    assert_eq!(r.stats().warm_ups, 2);
}

/// `hold` はモデルを降ろし終えてから戻り、`resume` まで読み込まない（ADR 0091 §5.2）
#[test]
fn hold_unloads_and_blocks_loading_until_resumed() {
    let state = mock(&[("a", 1.0)]);
    let r = LmRanker::new(loader(&state), LmRankerConfig::default());
    let wait = ikari_testtime::ms(5_000);
    // 読み込む前でも、降ろす物がないだけ
    assert!(r.hold(wait));
    r.warm_up();
    assert_eq!(state.loads.load(Ordering::SeqCst), 0);
    r.resume();
    r.warm_up();
    assert!(r.stats().loaded);
    assert!(r.hold(wait));
    assert_eq!(state.drops.load(Ordering::SeqCst), 1);
    assert!(!r.stats().loaded);
    r.warm_up();
    assert_eq!(state.loads.load(Ordering::SeqCst), 1);
    r.resume();
    r.warm_up();
    assert_eq!(state.loads.load(Ordering::SeqCst), 2);
}

#[test]
fn warm_up_returns_when_loading_fails_or_the_worker_is_gone() {
    let state = mock(&[]);
    state.fail_load.store(true, Ordering::SeqCst);
    let r = LmRanker::new(loader(&state), cfg(30, 60_000));
    r.warm_up();
    let s = r.stats();
    assert_eq!((s.loaded, s.warm_ups, s.load_failures), (false, 0, 1));

    let broken: LmLoader = Arc::new(|| panic!("loader panics on purpose"));
    let r = LmRanker::new(broken, cfg(30, 60_000));
    r.warm_up(); // 1回目: 送れるが、ワーカーが落ちて返事が来ない
    assert!(wait_until(|| {
        lock(&r.worker).as_ref().is_some_and(|h| h.is_finished())
    }));
    r.warm_up(); // 2回目: 送れない
    assert_eq!(r.stats().warm_ups, 0);
}

#[test]
fn late_result_is_not_used_for_a_different_conversion() {
    let state = mock(&[("a", 1.0), ("b", 2.0)]);
    *lock(&state.delay) = ikari_testtime::ms(120);
    let r = LmRanker::new(loader(&state), cfg(20, 60_000));
    let fx = Fixture::new();
    let ctx = Context::new().with_left_text("ctx");
    let mut cands = vec![dict_cand("a", 0), dict_cand("b", 0)];
    fx.rank(&r, &ctx, "あ", &mut cands);
    assert!(wait_until(|| lock(&r.shared.late).is_some()));
    *lock(&state.delay) = Duration::ZERO;

    // 読みが違う、または文脈が違えば、遅れて届いた結果は使わない
    let mut other_reading = vec![dict_cand("a", 0), dict_cand("b", 0)];
    fx.rank(&r, &ctx, "い", &mut other_reading);
    assert_eq!(r.stats().late_hits, 0);
    assert_eq!(r.stats().requests, 2);
    let ctx2 = Context::new().with_left_text("別の文脈");
    let mut other_ctx = vec![dict_cand("a", 0), dict_cand("b", 0)];
    fx.rank(&r, &ctx2, "い", &mut other_ctx);
    assert_eq!(r.stats().late_hits, 0);
    assert_eq!(r.stats().requests, 3);
}

#[test]
fn model_is_unloaded_when_idle_and_reloaded_on_demand() {
    let state = mock(&[("a", 1.0), ("b", 2.0)]);
    let r = LmRanker::new(loader(&state), cfg(2000, 80));
    let fx = Fixture::new();
    let mut cands = vec![dict_cand("a", 0), dict_cand("b", 0)];
    fx.rank(&r, &Context::new(), "x", &mut cands);
    assert!(r.stats().loaded);
    assert_eq!(state.drops.load(Ordering::SeqCst), 0);

    // NFR-11: アイドルが続くと解放される
    assert!(wait_until(|| r.stats().unloads == 1));
    assert!(wait_until(|| state.drops.load(Ordering::SeqCst) == 1));
    assert!(!r.stats().loaded);

    // 次の要求で読み直す
    let mut again = vec![dict_cand("a", 0), dict_cand("b", 0)];
    fx.rank(&r, &Context::new(), "y", &mut again);
    assert_eq!(state.loads.load(Ordering::SeqCst), 2);
    assert_eq!(again[1].score, 1000);
    assert!(r.stats().loaded);
}

#[test]
fn requests_keep_the_model_alive() {
    let state = mock(&[("a", 1.0)]);
    let r = LmRanker::new(loader(&state), cfg(2000, 300));
    let fx = Fixture::new();
    for i in 0..4 {
        let mut cands = vec![dict_cand("a", 0)];
        fx.rank(&r, &Context::new(), &format!("k{i}"), &mut cands);
        thread::sleep(ikari_testtime::ms(100));
    }
    // 合計 400ms 以上経っているが、各間隔は idle_unload より短いので解放されない
    assert_eq!(r.stats().unloads, 0);
    assert_eq!(state.loads.load(Ordering::SeqCst), 1);
}

#[test]
fn reload_after_unload_counts_as_timeout_while_loading() {
    let state = mock(&[("a", 1.0), ("b", 2.0)]);
    let r = LmRanker::new(loader(&state), cfg(30, 60));
    let fx = Fixture::new();
    let mut c = vec![dict_cand("a", 0), dict_cand("b", 0)];
    fx.rank(&r, &Context::new(), "x", &mut c);
    assert!(wait_until(|| r.stats().unloads == 1));

    // 読み込みに 200ms かかる。その間は時間切れとして、順位を変えずに戻る
    *lock(&state.load_delay) = ikari_testtime::ms(200);
    let mut c = vec![dict_cand("a", 0), dict_cand("b", 0)];
    let t = Instant::now();
    fx.rank(&r, &Context::new(), "y", &mut c);
    assert!(t.elapsed() < ikari_testtime::ms(150));
    assert_eq!(c.iter().map(|c| c.score).collect::<Vec<_>>(), vec![0, 0]);
    assert_eq!(r.stats().timeouts, 1);
    // 読み込みと採点が終わったあとは、遅れて届いた結果を使える
    assert!(wait_until(|| r.stats().completed == 2));
    assert!(wait_until(|| lock(&r.shared.late).is_some()));
    let mut c = vec![dict_cand("a", 0), dict_cand("b", 0)];
    fx.rank(&r, &Context::new(), "y", &mut c);
    assert_eq!(c[1].score, 1000);
}

#[test]
fn load_failure_keeps_ranking_unchanged_and_retries_later() {
    let state = mock(&[("a", 1.0), ("b", 2.0)]);
    state.fail_load.store(true, Ordering::SeqCst);
    let r = LmRanker::new(loader(&state), cfg(500, 60_000));
    let fx = Fixture::new();
    let mut c = vec![dict_cand("a", 0), dict_cand("b", 0)];
    fx.rank(&r, &Context::new(), "x", &mut c);
    assert_eq!(c.iter().map(|c| c.score).collect::<Vec<_>>(), vec![0, 0]);
    let s = r.stats();
    assert_eq!(s.load_failures, 1);
    assert!(!s.loaded);

    // 失敗の直後は読み込みを試さない（キーごとに重い読み込みを繰り返さない）
    let mut c = vec![dict_cand("a", 0), dict_cand("b", 0)];
    fx.rank(&r, &Context::new(), "y", &mut c);
    assert_eq!(r.stats().load_failures, 1);

    // 待ち時間を過ぎて、読み込みが直っていれば成功する
    state.fail_load.store(false, Ordering::SeqCst);
    thread::sleep(ikari_testtime::ms(80));
    let mut c = vec![dict_cand("a", 0), dict_cand("b", 0)];
    fx.rank(&r, &Context::new(), "z", &mut c);
    assert_eq!(c[1].score, 1000);
    assert_eq!(r.stats().loads, 1);
}

#[test]
fn secure_context_never_reaches_the_model() {
    let state = mock(&[("a", 1.0)]);
    let r = LmRanker::new(loader(&state), cfg(500, 60_000));
    let fx = Fixture::new();
    let ctx = Context::new().with_secure(true);
    let mut c = vec![dict_cand("a", 5), dict_cand("b", 7)];
    fx.rank(&r, &ctx, "x", &mut c);
    assert_eq!(c.iter().map(|c| c.score).collect::<Vec<_>>(), vec![5, 7]);
    assert_eq!(r.stats().requests, 0);
    assert_eq!(state.loads.load(Ordering::SeqCst), 0);
}

#[test]
fn empty_and_rewriter_only_pools_do_nothing() {
    let state = mock(&[]);
    let r = LmRanker::new(loader(&state), cfg(500, 60_000));
    let fx = Fixture::new();
    fx.rank(&r, &Context::new(), "x", &mut []);
    let rw = CandidateOrigin::Rewriter {
        name: "n",
        format: 1,
    };
    let mut c = vec![cand("1", 3, rw)];
    fx.rank(&r, &Context::new(), "x", &mut c);
    assert_eq!(c[0].score, 3);
    assert_eq!(r.stats().requests, 0);
}

#[test]
fn newest_request_wins_when_the_worker_is_busy() {
    let state = mock(&[("a", 1.0)]);
    *lock(&state.load_delay) = ikari_testtime::ms(150);
    let r = Arc::new(LmRanker::new(loader(&state), cfg(10, 60_000)));
    let fx = Arc::new(Fixture::new());
    // 読み込み中に3つの要求が溜まる
    for reading in ["r1", "r2", "r3"] {
        let mut c = vec![dict_cand("a", 0)];
        fx.rank(&r, &Context::new(), reading, &mut c);
        thread::sleep(ikari_testtime::ms(5));
    }
    assert!(wait_until(|| r.stats().completed >= 2));
    thread::sleep(ikari_testtime::ms(50));
    let s = r.stats();
    // r1 は読み込み中に受け取って処理する。その間に届いた r2 は、r3 に置き換えられる
    assert_eq!(s.requests, 3);
    assert_eq!(s.completed, 2, "{s:?}");
    assert_eq!(s.superseded, 1, "{s:?}");
    let prompts = lock(&state.prompts);
    assert_eq!(prompts.len(), 2);
    assert!(prompts[0].contains("r1"), "{:?}", prompts[0]);
    assert!(prompts[1].contains("r3"), "{:?}", prompts[1]);
}

/// 採点 1 回の時間（ms）。#429 の再現用。打鍵の間隔より長い推論（遅い機械）に見立てる
const SLOW_INFER_MS: u64 = 300;
/// 古い要求を送ってから、新しい要求を送るまで（ms）。古い推論が走り出すのに足りる長さ
const SUPERSEDE_AFTER_MS: u64 = 30;
/// 採点 1 回を分ける区切り（decode に見立てる。ADR 0074 §4 の段階 1 は区切りの間で止める）
const SLOW_INFER_STEPS: u64 = 4;

/// #429（同じプロセスの経路）: 走り出した古い推論は、取り消しの印で次の区切りで止まり、新しい要求を待たせない。
/// 印を立てるのはエンジン（ADR 0074 §5）なので、ここでは新しい要求の前にテストが立てる
#[test]
fn a_running_stale_inference_does_not_delay_the_newest_request() {
    let state = mock(&[("a", 1.0)]);
    let r = LmRanker::new(loader(&state), cfg(WARM_UP_TEST_BUDGET_MS, 60_000));
    r.warm_up();
    *lock(&state.delay) = ikari_testtime::ms(SLOW_INFER_MS);
    state
        .steps
        .store(SLOW_INFER_STEPS as usize, Ordering::SeqCst);
    let fx = Fixture::new();
    let old = CancelToken::new();
    thread::scope(|scope| {
        // 古い要求（先行計算）。待ちは別のスレッドで、取り消しの印の範囲の中
        scope.spawn(|| {
            let _scope = cancel::scope(old.clone());
            let mut c = vec![dict_cand("a", 0)];
            fx.rank(&r, &Context::new(), "old", &mut c);
        });
        thread::sleep(ikari_testtime::ms(SUPERSEDE_AFTER_MS));
        let started = Instant::now();
        old.cancel();
        let mut c = vec![dict_cand("a", 0), dict_cand("b", 0)];
        fx.rank(&r, &Context::new(), "new", &mut c);
        let elapsed = started.elapsed();
        let s = r.stats();
        // 新しい要求は LM の結果を受け取った（時間切れではない）。古い要求は取り消しに数え、失敗に数えない
        assert_eq!(s.timeouts, 0, "{s:?}");
        assert_eq!(s.inference_errors, 0, "{s:?}");
        assert_eq!(s.cancelled, 1, "{s:?}");
        // 段階 1 の見込み: 自分の推論 1 回分 + 古い推論の区切り 1 つ分。余裕は推論の 1/4。
        // 止まらなければ、古い推論の残りを待って、ほぼ 2 回分になる
        let limit = ikari_testtime::ms(
            SLOW_INFER_MS + SLOW_INFER_MS / SLOW_INFER_STEPS + SLOW_INFER_MS / 4,
        );
        assert!(elapsed < limit, "{elapsed:?} >= {limit:?}");
    });
}

/// 範囲の印がもう立っていれば、`rank` は要求を出さずに戻る（ADR 0074 §6）。時間切れに数えない
#[test]
fn a_cancelled_scope_sends_no_request() {
    let state = mock(&[("a", 1.0)]);
    let r = LmRanker::new(loader(&state), cfg(500, 60_000));
    let fx = Fixture::new();
    let token = CancelToken::new();
    token.cancel();
    trace::begin();
    {
        let _scope = cancel::scope(token);
        let mut c = vec![dict_cand("a", 0)];
        fx.rank(&r, &Context::new(), "x", &mut c);
    }
    let t = trace::take();
    let s = r.stats();
    assert_eq!((s.requests, s.calls, s.timeouts, s.cancelled), (0, 0, 0, 1));
    assert_eq!((t.calls, t.timeouts, t.cancelled), (0, 0, 1));
    // 範囲の外（Convert）は止めない
    let mut c = vec![dict_cand("a", 0)];
    fx.rank(&r, &Context::new(), "x", &mut c);
    assert_eq!(r.stats().requests, 1);
}

#[test]
fn dropping_the_ranker_releases_the_model_and_joins_the_worker() {
    let state = mock(&[("a", 1.0)]);
    let r = LmRanker::new(loader(&state), cfg(500, 60_000));
    let fx = Fixture::new();
    let mut c = vec![dict_cand("a", 0)];
    fx.rank(&r, &Context::new(), "x", &mut c);
    assert_eq!(state.drops.load(Ordering::SeqCst), 0);
    drop(r);
    assert_eq!(state.drops.load(Ordering::SeqCst), 1);
}

#[test]
fn dropping_before_any_request_never_loads_the_model() {
    let state = mock(&[]);
    let r = LmRanker::new(loader(&state), cfg(500, 60_000));
    drop(r);
    assert_eq!(state.loads.load(Ordering::SeqCst), 0);
}

#[test]
fn profile_and_topic_enter_the_prompt() {
    use ikari_core::{Profile, ProfileDomain, ProfileWeight};
    let state = mock(&[("a", 1.0)]);
    let r = LmRanker::new(loader(&state), cfg(2000, 60_000));
    let mut fx = Fixture::new();
    let tok = |lemma: &str| ikari_core::ContextToken {
        surface: lemma.to_owned(),
        lemma: lemma.to_owned(),
        lemma_id: None,
        word: None,
        left_id: 0,
        right_id: 0,
        pos_id: 0,
        is_content: true,
        char_end: 0,
    };
    fx.analysis.tokens = vec![tok("辞書"), tok("登録"), tok("辞書")];
    let profile = Profile::new(vec![ProfileDomain {
        id: "it".to_owned(),
        name: "IT".to_owned(),
        weight: ProfileWeight::OFTEN,
        seeds: Vec::new(),
    }]);
    let ctx = Context::new()
        .with_left_text("あいうえお")
        .with_profile(Some(Arc::new(profile)));
    let mut c = vec![dict_cand("a", 0)];
    fx.rank(&r, &ctx, "ひんし", &mut c);
    let prompts = lock(&state.prompts);
    assert_eq!(
        prompts[0],
        "\u{EE03}IT\u{EE04}辞書、登録\u{EE02}あいうえお\u{EE00}ヒンシ\u{EE01}"
    );
}

#[test]
fn long_left_context_is_truncated_to_the_tail() {
    let state = mock(&[("a", 1.0)]);
    let r = LmRanker::new(loader(&state), cfg(2000, 60_000));
    let fx = Fixture::new();
    let long: String = (0..100)
        .map(|i| char::from_u32(0x3042 + (i % 40)).unwrap())
        .collect();
    let ctx = Context::new().with_left_text(long.clone());
    let mut c = vec![dict_cand("a", 0)];
    fx.rank(&r, &ctx, "x", &mut c);
    let prompts = lock(&state.prompts);
    let expected_tail = tail_chars(&long, 40);
    assert!(prompts[0].contains(expected_tail));
    assert!(!prompts[0].contains(&long));
}

// ---- 計測（ADR 0061 §4.1）----

#[test]
fn trace_records_wait_infer_and_device_for_an_on_time_call() {
    let state = mock(&[("品詞", 2.0), ("瀕死", 5.0)]);
    *lock(&state.delay) = ikari_testtime::ms(40);
    let r = LmRanker::new(loader(&state), cfg(5000, 60_000));
    let fx = Fixture::new();
    let ctx = Context::new().with_left_text("ctx");
    r.warm_up(); // 読み込みを済ませて、装置を確定させる
    trace::begin();
    let mut cands = vec![dict_cand("瀕死", 5000), dict_cand("品詞", 5100)];
    fx.rank(&r, &ctx, "ひんし", &mut cands);
    let t = trace::take();
    assert_eq!((t.calls, t.timeouts, t.late_hits), (1, 0, 0));
    assert_eq!(t.device, LmDevice::Cpu);
    let floor = ikari_testtime::ms(40).as_micros() as u64;
    assert!(t.infer_micros >= floor, "{t:?}");
    assert!(t.wait_micros >= t.infer_micros, "{t:?}");
    assert_eq!(r.stats().device, LmDevice::Cpu);
    assert_eq!(trace::take(), trace::LmTrace::default(), "take resets");
}

#[test]
fn trace_counts_timeout_and_late_hit_and_ignores_other_threads() {
    let state = mock(&[("品詞", 2.0), ("瀕死", 5.0)]);
    *lock(&state.delay) = ikari_testtime::ms(200);
    let r = LmRanker::new(loader(&state), cfg(30, 60_000));
    let fx = Fixture::new();
    let ctx = Context::new().with_left_text("ctx");
    let mk = || vec![dict_cand("瀕死", 5000), dict_cand("品詞", 5100)];

    trace::begin();
    fx.rank(&r, &ctx, "ひんし", &mut mk());
    let t = trace::take();
    assert_eq!(
        (t.calls, t.timeouts, t.late_hits, t.infer_micros),
        (1, 1, 0, 0)
    );
    assert!(t.wait_micros > 0, "{t:?}");

    assert!(wait_until(|| lock(&r.shared.late).is_some()));
    // 別のスレッドの rank は、このスレッドの記録に混ざらない
    thread::scope(|s| {
        s.spawn(|| fx.rank(&r, &ctx, "べつ", &mut mk()));
    });
    trace::begin();
    fx.rank(&r, &ctx, "ひんし", &mut mk());
    let t = trace::take();
    assert_eq!((t.calls, t.timeouts, t.late_hits), (1, 0, 1));
    let floor = ikari_testtime::ms(200).as_micros() as u64;
    assert!(t.infer_micros >= floor, "{t:?}");
}

#[test]
fn trace_counts_expired_and_skips_declined() {
    let state = mock(&[("a", 1.0)]);
    let r = LmRanker::new(loader(&state), cfg(1000, 60_000));
    let fx = Fixture::new();
    let ctx = Context::new();
    trace::begin();
    fx.rank_until(&r, &ctx, "x", &mut [dict_cand("a", 0)], None);
    assert_eq!(trace::take().calls, 0, "no deadline is not a call");
    let now = Some(Instant::now());
    fx.rank_until(&r, &ctx, "x", &mut [dict_cand("a", 0)], now);
    let t = trace::take();
    assert_eq!((t.calls, t.timeouts, t.wait_micros), (1, 1, 0));
    assert_eq!(t.device, LmDevice::Unknown, "model not loaded yet");
}

#[test]
fn idle_unload_is_longer_only_on_the_gpu_when_configured() {
    let mut c = LmRankerConfig::default();
    let cpu = c.idle_unload;
    // 設定がなければ、装置によらず同じ
    assert_eq!(idle_unload_for(&c, LmDevice::Gpu), cpu);
    let long = ikari_testtime::ms(1_800_000);
    c.idle_unload_gpu = Some(long);
    assert_eq!(idle_unload_for(&c, LmDevice::Gpu), long);
    assert_eq!(idle_unload_for(&c, LmDevice::Cpu), cpu);
    assert_eq!(idle_unload_for(&c, LmDevice::Unknown), cpu);
}

/// 生の入力の中継の試験（ADR 0088 §7 の 3。`dev-knobs` だけ）
#[cfg(feature = "dev-knobs")]
mod raw_input {
    use super::*;
    use crate::scorer::{LmInput, NormalizedRaw, RAW_UNSUPPORTED};

    const NOTE: &str = "calls=1";
    const NORMALIZED_PREFIX: &str = "norm:";

    #[derive(Default)]
    struct RawState {
        /// 呼ばれた口の順
        events: Mutex<Vec<&'static str>>,
        /// `normalize_raw` に渡された (左文脈, 読み)
        normalize_args: Mutex<Vec<(String, String)>>,
        /// `nll_raw` に渡された整えた入力
        nll_inputs: Mutex<Vec<NormalizedRaw>>,
        prompt_calls: AtomicUsize,
        normalize_delay: Mutex<Duration>,
        normalize_fails: AtomicBool,
        /// 整えるときに、子の `NotReady`（読み込み中）を返す
        not_ready: AtomicBool,
        /// 結果の長さを候補の数からずらす量（0 でずらさない）
        extra_results: AtomicUsize,
        table: Mutex<HashMap<String, f32>>,
    }

    struct RawScorer {
        state: Arc<RawState>,
    }

    impl LmScorer for RawScorer {
        fn nll(&mut self, _: &str, c: &[String], _: &CancelToken) -> Result<Vec<f32>, LmError> {
            self.state.prompt_calls.fetch_add(1, Ordering::SeqCst);
            Ok(vec![0.0; c.len()])
        }

        fn normalize_raw(&mut self, left: &str, reading: &str) -> Result<NormalizedRaw, LmError> {
            lock(&self.state.events).push("normalize_raw");
            lock(&self.state.normalize_args).push((left.to_owned(), reading.to_owned()));
            thread::sleep(*lock(&self.state.normalize_delay));
            if self.state.not_ready.load(Ordering::SeqCst) {
                return Err(LmError::NotReady);
            }
            if self.state.normalize_fails.load(Ordering::SeqCst) {
                return Err(LmError::Inference("normalize failed".to_owned()));
            }
            Ok(NormalizedRaw {
                left_context: format!("{NORMALIZED_PREFIX}{left}"),
                reading: format!("{NORMALIZED_PREFIX}{reading}"),
            })
        }

        fn nll_raw(
            &mut self,
            input: &NormalizedRaw,
            c: &[String],
            _: &CancelToken,
        ) -> Result<Vec<f32>, LmError> {
            lock(&self.state.events).push("nll_raw");
            lock(&self.state.nll_inputs).push(input.clone());
            let table = lock(&self.state.table);
            let mut v: Vec<f32> = c
                .iter()
                .map(|s| table.get(s).copied().unwrap_or(10.0))
                .collect();
            v.extend(std::iter::repeat_n(
                0.0,
                self.state.extra_results.load(Ordering::SeqCst),
            ));
            Ok(v)
        }

        fn call_note(&self) -> Option<String> {
            lock(&self.state.events).push("call_note");
            Some(NOTE.to_owned())
        }
    }

    fn raw_loader(state: &Arc<RawState>) -> LmLoader {
        let state = Arc::clone(state);
        Arc::new(move || {
            Ok(Box::new(RawScorer {
                state: Arc::clone(&state),
            }))
        })
    }

    fn raw_state(nlls: &[(&str, f32)]) -> Arc<RawState> {
        let s = Arc::new(RawState::default());
        let mut t = lock(&s.table);
        for (k, v) in nlls {
            t.insert((*k).to_owned(), *v);
        }
        drop(t);
        s
    }

    fn raw_ranker(state: &Arc<RawState>) -> LmRanker {
        LmRanker::with_input(raw_loader(state), cfg(5_000, 60_000), LmInput::Raw)
    }

    const LEFT: &str = "左の文脈です";
    const READING: &str = "きかん";

    fn two_cands() -> Vec<Candidate> {
        vec![dict_cand("期間", 5000), dict_cand("機関", 5100)]
    }

    #[test]
    fn raw_input_skips_the_prompt_and_calls_the_three_ports_in_order() {
        let state = raw_state(&[("期間", 5.0), ("機関", 1.0)]);
        let r = raw_ranker(&state);
        let fx = Fixture::new();
        let ctx = Context::new().with_left_text(LEFT);
        let mut cands = two_cands();
        fx.rank(&r, &ctx, READING, &mut cands);

        assert_eq!(state.prompt_calls.load(Ordering::SeqCst), 0, "no prompt");
        assert_eq!(
            *lock(&state.events),
            vec!["normalize_raw", "nll_raw", "call_note"]
        );
        // 左文脈と読みは、そのまま scorer へ渡る
        assert_eq!(
            *lock(&state.normalize_args),
            vec![(LEFT.to_owned(), READING.to_owned())]
        );
        // 整えた値が、採点の口へ渡る
        assert_eq!(
            *lock(&state.nll_inputs),
            vec![NormalizedRaw {
                left_context: format!("{NORMALIZED_PREFIX}{LEFT}"),
                reading: format!("{NORMALIZED_PREFIX}{READING}"),
            }]
        );
        // NLL の低い「機関」が上がる（並べ替えにだけ使う）
        let s = scores(&cands);
        assert_eq!(s[0].0, "期間");
        assert!(s[0].1 > 5000, "the worse candidate gets a penalty: {s:?}");
        assert_eq!(s[1].1, 5100, "the best candidate is not changed: {s:?}");
    }

    /// 鍵と送る左文脈は、末尾の `context_chars` だけ。それより前だけが違う要求は同じ鍵になる（ADR 0089 §8.2）
    #[test]
    fn raw_key_and_sent_left_context_use_only_the_tail() {
        let state = raw_state(&[("期間", 5.0), ("機関", 1.0)]);
        let c = LmRankerConfig {
            context_chars: 3,
            ..cfg(5_000, 60_000)
        };
        let r = LmRanker::with_input(raw_loader(&state), c, LmInput::Raw);
        let fx = Fixture::new();
        let key_of = |left: &str| {
            let ctx = Context::new().with_left_text(left);
            let input = RankInput {
                reading: READING,
                context: &ctx,
                grammar: &fx.grammar,
                analysis: &fx.analysis,
                dict: &fx.dict,
                deadline: None,
            };
            r.build_request_parts(&input).0
        };
        assert_eq!(key_of("前の違いAきょうは"), key_of("別の前置きBきょうは"));
        assert_ne!(key_of("前の違いAきょうは"), key_of("前の違いAきょうが"));
        // 子へ送る左文脈も、末尾だけ
        let ctx = Context::new().with_left_text("前の違いAきょうは");
        let mut cands = two_cands();
        fx.rank(&r, &ctx, READING, &mut cands);
        assert_eq!(
            *lock(&state.normalize_args),
            vec![("ょうは".to_owned(), READING.to_owned())]
        );
    }

    /// `lm.alpha`・`lm.max_total` は、生の入力（reranker の経路）にも同じに効く（ADR 0089 §10。キーの前置きは `lm.`）
    #[test]
    fn lm_max_total_and_alpha_apply_to_the_raw_input_path() {
        let state = raw_state(&[("期間", 5.0), ("機関", 1.0)]);
        let kv: std::collections::BTreeMap<String, String> = [
            ("lm.alpha", "2.0"),
            ("lm.max_total", "1500"),
            ("lm.budget_ms", "5000"),
        ]
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
        let c = LmRankerConfig::from_kv(&kv).unwrap();
        let r = LmRanker::with_input(raw_loader(&state), c, LmInput::Raw);
        let fx = Fixture::new();
        let ctx = Context::new().with_left_text(LEFT);
        let mut cands = two_cands();
        fx.rank(&r, &ctx, READING, &mut cands);
        let s = scores(&cands);
        // 差 4 nat × alpha 2.0 × 1000 = 8000 だが、`lm.max_total` で 1500 に頭打ち
        assert_eq!(s[0], ("期間".to_owned(), 5000 + 1500), "{s:?}");
        assert_eq!(s[1].1, 5100, "{s:?}");
    }

    #[test]
    fn normalizing_is_outside_the_inference_clock() {
        let state = raw_state(&[("期間", 1.0), ("機関", 2.0)]);
        let normalize_delay = ikari_testtime::ms(300);
        *lock(&state.normalize_delay) = normalize_delay;
        let r = raw_ranker(&state);
        let fx = Fixture::new();
        let ctx = Context::new().with_left_text(LEFT);
        let mut cands = two_cands();
        fx.rank(&r, &ctx, READING, &mut cands);

        let t = r.timings();
        assert_eq!(t.inference.len(), 1);
        assert!(
            t.inference[0] < normalize_delay,
            "normalize time must not be counted: {:?}",
            t.inference
        );
    }

    #[test]
    fn a_result_of_the_wrong_length_is_discarded() {
        let state = raw_state(&[("期間", 5.0), ("機関", 1.0)]);
        state.extra_results.store(1, Ordering::SeqCst);
        let r = raw_ranker(&state);
        let fx = Fixture::new();
        let ctx = Context::new().with_left_text(LEFT);
        let mut cands = two_cands();
        fx.rank(&r, &ctx, READING, &mut cands);

        assert_eq!(
            scores(&cands),
            vec![("期間".to_owned(), 5000), ("機関".to_owned(), 5100)]
        );
        let s = r.stats();
        assert_eq!(s.inference_errors, 1);
        assert_eq!(s.completed, 0);
    }

    #[test]
    fn a_normalize_error_keeps_the_dictionary_order() {
        let state = raw_state(&[("期間", 5.0), ("機関", 1.0)]);
        state.normalize_fails.store(true, Ordering::SeqCst);
        let r = raw_ranker(&state);
        let fx = Fixture::new();
        let ctx = Context::new().with_left_text(LEFT);
        let mut cands = two_cands();
        fx.rank(&r, &ctx, READING, &mut cands);

        assert_eq!(
            scores(&cands),
            vec![("期間".to_owned(), 5000), ("機関".to_owned(), 5100)]
        );
        assert_eq!(r.stats().inference_errors, 1);
        assert_eq!(*lock(&state.events), vec!["normalize_raw"]);
        assert!(lock(&state.nll_inputs).is_empty());
    }

    /// 子が読み込み中（`NotReady`）のときは、辞書の順で返し、失敗にも時間切れにも数えない（E7）
    #[test]
    fn not_ready_is_neither_a_failure_nor_a_timeout() {
        let state = raw_state(&[("期間", 5.0), ("機関", 1.0)]);
        state.not_ready.store(true, Ordering::SeqCst);
        let r = raw_ranker(&state);
        let fx = Fixture::new();
        let ctx = Context::new().with_left_text(LEFT);
        let mut cands = two_cands();
        fx.rank(&r, &ctx, READING, &mut cands);
        assert_eq!(
            scores(&cands),
            vec![("期間".to_owned(), 5000), ("機関".to_owned(), 5100)]
        );
        let st = r.stats();
        assert_eq!((st.inference_errors, st.timeouts), (0, 0));
        // 「採点なし」として数え、LM が使われたとも warm_up が済んだとも数えない（E15）
        assert_eq!(st.not_scored, 1);
        r.warm_up();
        assert_eq!(r.stats().warm_ups, 0);
    }

    /// 読み込み中は、表のモデル（`no_wait_while_loading`）は待たずに辞書の順で戻る（E12）
    #[test]
    fn rank_does_not_wait_while_the_model_is_loading() {
        let state = mock(&[("期間", 5.0), ("機関", 1.0)]);
        *lock(&state.load_delay) = Duration::from_millis(1_500);
        let c = LmRankerConfig {
            no_wait_while_loading: true,
            ..cfg(5_000, 60_000)
        };
        let r = LmRanker::with_input(loader(&state), c, LmInput::Raw);
        let fx = Fixture::new();
        let ctx = Context::new().with_left_text(LEFT);
        let mut cands = two_cands();
        let began = Instant::now();
        fx.rank(&r, &ctx, READING, &mut cands);
        assert!(
            began.elapsed() < Duration::from_millis(500),
            "{:?}",
            began.elapsed()
        );
        assert_eq!(
            scores(&cands),
            vec![("期間".to_owned(), 5000), ("機関".to_owned(), 5100)]
        );
        let st = r.stats();
        assert_eq!((st.timeouts, st.not_scored, st.requests), (0, 1, 1));
        // 同じ要求がまだ処理中でも、待たず、時間切れにも数えない
        fx.rank(&r, &ctx, READING, &mut cands);
        assert_eq!(r.stats().timeouts, 0);
        assert!(wait_until(|| r.stats().loaded));
    }

    /// 口の付け直し（`retry_load_now`）のあとは、前の失敗の塞ぎを待たずに読み込みを試す（E14）
    #[test]
    fn retry_load_now_lifts_the_block_after_a_load_failure() {
        let state = mock(&[("期間", 5.0), ("機関", 1.0)]);
        state.fail_load.store(true, Ordering::SeqCst);
        let r = LmRanker::new(loader(&state), cfg(5_000, 60_000));
        let fx = Fixture::new();
        let ctx = Context::new().with_left_text(LEFT);
        let mut cands = two_cands();
        fx.rank(&r, &ctx, READING, &mut cands);
        assert!(wait_until(|| r.stats().load_failures == 1));
        state.fail_load.store(false, Ordering::SeqCst);
        // 塞ぎの間は、別の要求でも読み込まない
        let ctx2 = Context::new().with_left_text("別の文脈です");
        fx.rank(&r, &ctx2, READING, &mut cands);
        assert_eq!(r.stats().loads, 0);
        r.retry_load_now();
        let ctx3 = Context::new().with_left_text("さらに別の文脈");
        fx.rank(&r, &ctx3, READING, &mut cands);
        assert!(wait_until(|| r.stats().loaded));
    }

    /// 表のモデル（生の入力）の warm_up の待ちは、写し + Ready の締め切りの合計。zenz は変えない（E8）
    #[test]
    fn warm_up_waits_for_the_copy_plus_ready_for_the_preset_model() {
        let state = mock(&[("期間", 5.0)]);
        let raw = LmRanker::with_input(loader(&state), cfg(5_000, 60_000), LmInput::Raw);
        assert_eq!(
            raw.warm_up_timeout(),
            raw.cfg.host.ready_deadline + crate::host::cage::PRESET_LAUNCH_REPLY_DEADLINE
        );
        let zenz = LmRanker::with_input(loader(&state), cfg(5_000, 60_000), LmInput::Prompt);
        assert_eq!(zenz.warm_up_timeout(), WARM_UP_TIMEOUT);
    }

    #[test]
    fn a_scorer_without_raw_input_falls_back_to_the_dictionary_order() {
        let state = mock(&[("期間", 5.0), ("機関", 1.0)]);
        let r = LmRanker::with_input(loader(&state), cfg(5_000, 60_000), LmInput::Raw);
        let fx = Fixture::new();
        let ctx = Context::new().with_left_text(LEFT);
        let mut cands = two_cands();
        fx.rank(&r, &ctx, READING, &mut cands);

        assert_eq!(
            scores(&cands),
            vec![("期間".to_owned(), 5000), ("機関".to_owned(), 5100)]
        );
        assert_eq!(r.stats().inference_errors, 1);
        assert_eq!(state.calls.load(Ordering::SeqCst), 0, "prompt is not used");
        // 誤りの文は、印の文と同じ
        let mut s = MockScorer { state };
        assert!(
            s.normalize_raw("", "")
                .unwrap_err()
                .to_string()
                .contains(RAW_UNSUPPORTED)
        );
    }

    #[test]
    fn the_ranker_records_only_the_note_the_scorer_returned() {
        let state = raw_state(&[("期間", 5.0), ("機関", 1.0)]);
        let r = raw_ranker(&state);
        assert_eq!(r.last_call_note(), None);
        let fx = Fixture::new();
        let ctx = Context::new().with_left_text(LEFT);
        let mut cands = two_cands();
        fx.rank(&r, &ctx, READING, &mut cands);

        let note = r.last_call_note().expect("note recorded");
        assert_eq!(note, NOTE);
        assert!(!note.contains(LEFT) && !note.contains(READING));
    }

    #[test]
    fn the_default_input_keeps_using_the_prompt() {
        let state = mock(&[("期間", 5.0), ("機関", 1.0)]);
        let r = LmRanker::with_input(loader(&state), cfg(5_000, 60_000), LmInput::Prompt);
        let fx = Fixture::new();
        let ctx = Context::new().with_left_text(LEFT);
        let mut cands = two_cands();
        fx.rank(&r, &ctx, READING, &mut cands);

        assert_eq!(state.calls.load(Ordering::SeqCst), 1);
        assert_eq!(r.last_call_note(), None);
    }

    #[test]
    fn warm_up_in_raw_mode_uses_the_raw_ports() {
        let state = raw_state(&[]);
        let r = raw_ranker(&state);
        r.warm_up();
        assert_eq!(r.stats().warm_ups, 1);
        assert_eq!(state.prompt_calls.load(Ordering::SeqCst), 0);
        assert_eq!(lock(&state.events).first(), Some(&"normalize_raw"));
    }
}

/// `lm.mismatch_baseline`（読みに合わない部品つなぎを、加算の基準から外す。#917）
mod mismatch_baseline {
    use ikari_core::Segment;

    use super::*;

    const READING: &str = "さいこう";
    const NOUN: &str = "名詞,普通名詞,一般,*,*,*";

    /// 最後 は「さいご」だけ、最高 と 再考 は「さいこう」で辞書にある
    fn fixture() -> Fixture {
        let mut fx = Fixture::new();
        let pos = fx.grammar.add_pos(NOUN);
        for (reading, surface) in [
            ("さいご", "最後"),
            ("さいこう", "最高"),
            ("さいこう", "再考"),
        ] {
            fx.dict.insert(reading, surface, 0, 0, 1000, pos);
        }
        fx
    }

    fn with_parts(fx: &mut Fixture, mut c: Candidate, parts: &[(&str, &str)]) -> Candidate {
        let pos_id = fx.grammar.add_pos(NOUN);
        c.segments = parts
            .iter()
            .map(|&(reading, surface)| Segment {
                reading: reading.to_owned(),
                surface: surface.to_owned(),
                word: Some(fx.dict.insert(reading, surface, 0, 0, 1000, pos_id)),
                left_id: 0,
                right_id: 0,
                pos_id,
            })
            .collect();
        c
    }

    /// さい|こう → 最|後
    fn mismatched(fx: &mut Fixture, base: i32) -> Candidate {
        with_parts(
            fx,
            dict_cand("最後", base),
            &[("さい", "最"), ("こう", "後")],
        )
    }

    fn run(fx: &Fixture, on: bool, nlls: &[(&str, f32)], cands: &[Candidate]) -> Vec<i32> {
        let c = LmRankerConfig {
            mismatch_baseline: on,
            ..unlimited_cfg()
        };
        let r = LmRanker::new(loader(&mock(nlls)), c);
        let mut cands = cands.to_vec();
        fx.rank(&r, &Context::new(), READING, &mut cands);
        scores_of(&cands)
    }

    #[test]
    fn the_best_nll_of_a_mismatched_candidate_is_not_the_baseline() {
        let mut fx = fixture();
        let cands = [
            dict_cand("最高", 0),
            mismatched(&mut fx, 1500),
            dict_cand("再考", 3000),
        ];
        let nlls = [("最高", 5.0), ("最後", 1.0), ("再考", 6.0)];
        assert_eq!(run(&fx, false, &nlls, &cands), [4000, 1500, 8000]);
        // 基準は 最高 の 5.0。最後 は基準より良くても 0 で止まる
        assert_eq!(run(&fx, true, &nlls, &cands), [0, 1500, 4000]);
    }

    /// 保証ではない: LM の最良の相手（再考）の辞書の点が悪いと、部品つなぎが 1 位に残る
    #[test]
    fn a_mismatched_candidate_can_still_win_when_the_best_rival_is_expensive() {
        let mut fx = fixture();
        let cands = [
            dict_cand("最高", 0),
            mismatched(&mut fx, 1500),
            dict_cand("再考", 9000),
        ];
        let nlls = [("最高", 8.0), ("最後", 1.0), ("再考", 5.0)];
        assert_eq!(run(&fx, true, &nlls, &cands), [3000, 1500, 9000]);
    }

    #[test]
    fn nothing_changes_unless_a_mismatched_candidate_is_the_best() {
        let mut fx = fixture();
        let parts = mismatched(&mut fx, 1500);
        let cands = [dict_cand("最高", 0), parts.clone()];
        let nlls = [("最高", 1.0), ("最後", 3.0)];
        assert_eq!(run(&fx, false, &nlls, &cands), [0, 3500]);
        assert_eq!(run(&fx, true, &nlls, &cands), [0, 3500]);
        // 全部が部品つなぎなら、比べる相手がないので全体の最小のまま
        assert_eq!(run(&fx, true, &nlls, &[parts]), [1500]);
    }

    /// 学習で加点された候補には印が付かない（ユーザーが選んだものは止めない）
    #[test]
    fn a_learned_candidate_stays_the_baseline() {
        let mut fx = fixture();
        let learned = marked(mismatched(&mut fx, 1500), CandidateMarks::LEARNED);
        let cands = [dict_cand("最高", 0), learned];
        let nlls = [("最高", 5.0), ("最後", 1.0)];
        assert_eq!(run(&fx, true, &nlls, &cands), [4000, 1500]);
    }
}
