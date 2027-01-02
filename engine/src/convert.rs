//! 変換の要求（先行計算、変換、ページ、確定、取り消し、終了）。

use ikari_stack::lm_cage::ComputeUnits;
use ikari_stack::{CancelToken, LmDevice, LmTrace, lm_trace};

use super::*;
use crate::fallback::FallbackJob;
use crate::rss::Usage;

/// Space（Convert）で、計算中の先行計算の結果だけを待つ時間の既定（NFR-04。Space から数える。ADR 0021 L1、#808）。
/// `engine.convert_wait_ms` で変えられる
#[cfg(test)]
pub(crate) const DEFAULT_CONVERT_WAIT: Duration =
    Duration::from_millis(settings::DEFAULT_CONVERT_WAIT_MS as u64);

/// 変換したばかりの区切りの版（コアの `Converter::segment`）
const INITIAL_LAYOUT_REV: u32 = 0;

pub(crate) fn candidate_kind(origin: CandidateOrigin) -> pb::CandidateKind {
    match origin {
        CandidateOrigin::Hiragana => pb::CandidateKind::Hiragana,
        CandidateOrigin::Katakana => pb::CandidateKind::Katakana,
        CandidateOrigin::Rewriter { .. } => pb::CandidateKind::Rewriter,
        CandidateOrigin::Literal => pb::CandidateKind::Literal,
        _ => pb::CandidateKind::Dictionary,
    }
}

/// 「間に合った」の判定（ADR 0061 §5.1）。表の下から順に見る。`lm_applied` は今の求め方のまま（振る舞いに使う値）。
pub(crate) fn lm_verdict(
    lm_state: LmState,
    secure: bool,
    outcome: CacheOutcome,
    lm_applied: bool,
    calls: u32,
) -> pb::LmVerdict {
    if lm_state != LmState::LmReady {
        return pb::LmVerdict::LmUnavailable;
    }
    if secure {
        return pb::LmVerdict::LmSecure;
    }
    match outcome {
        CacheOutcome::Miss(_) => pb::LmVerdict::LmNoPrefetch,
        CacheOutcome::WaitMiss => pb::LmVerdict::LmPrefetchLate,
        CacheOutcome::Hit | CacheOutcome::WaitHit => {
            if lm_applied {
                pb::LmVerdict::LmApplied
            } else if calls == 0 {
                pb::LmVerdict::LmNotScored
            } else {
                pb::LmVerdict::LmTimedOut
            }
        }
    }
}

fn saturating_u32(v: u64) -> u32 {
    u32::try_from(v).unwrap_or(u32::MAX)
}

fn micros_of(d: Duration) -> u32 {
    saturating_u32(u64::try_from(d.as_micros()).unwrap_or(u64::MAX))
}

/// 要求した装置（設定 `engine.lm_compute`）を proto の装置に。None は未指定
pub(crate) fn proto_requested(requested: Option<ComputeUnits>) -> pb::LmDevice {
    match requested {
        Some(ComputeUnits::NeuralEngine) => pb::LmDevice::NeuralEngine,
        Some(ComputeUnits::Gpu) => pb::LmDevice::Gpu,
        Some(ComputeUnits::Cpu) => pb::LmDevice::Cpu,
        None => pb::LmDevice::Unspecified,
    }
}

pub(crate) fn proto_device(d: LmDevice) -> pb::LmDevice {
    match d {
        LmDevice::Cpu => pb::LmDevice::Cpu,
        LmDevice::Gpu => pb::LmDevice::Gpu,
        LmDevice::NeuralEngine => pb::LmDevice::NeuralEngine,
        LmDevice::Unknown => pb::LmDevice::Unspecified,
    }
}

/// ログの `lm_dev=` の語（固定。NFR-19）
pub(crate) fn device_word(d: LmDevice) -> &'static str {
    match d {
        LmDevice::Cpu => "cpu",
        LmDevice::Gpu => "gpu",
        LmDevice::NeuralEngine => "neural-engine",
        LmDevice::Unknown => "none",
    }
}

/// `ConvertReply.lm_report` を作る（ADR 0061 §5.2）。当たらなかった変換の `trace` は既定値。
pub(crate) fn build_lm_report(
    verdict: pb::LmVerdict,
    trace: &LmTrace,
    device: LmDevice,
    requested: Option<ComputeUnits>,
    lm_state: LmState,
    lm_deadline: Duration,
    convert_wait: Duration,
) -> pb::LmReport {
    pb::LmReport {
        verdict: verdict as i32,
        wait_micros: saturating_u32(trace.wait_micros),
        infer_micros: saturating_u32(trace.infer_micros),
        lm_deadline_micros: micros_of(lm_deadline),
        convert_wait_micros: micros_of(convert_wait),
        device: proto_device(device) as i32,
        requested_device: proto_requested(requested) as i32,
        calls: trace.calls,
        timeouts: trace.timeouts,
        late_hits: trace.late_hits,
        lm_state: lm_state as i32,
        // 形は呼ぶ側が入れる
        ..pb::LmReport::default()
    }
}

/// ログの欄（`lm_us= lm_infer_us= lm_deadline_us= lm_dev= lm_calls= lm_to=`。固定の語と数だけ）
pub(crate) fn lm_log_fields(report: &pb::LmReport, device: LmDevice) -> String {
    format!(
        "lm_us={} lm_infer_us={} lm_deadline_us={} lm_dev={} lm_calls={} lm_to={}",
        report.wait_micros,
        report.infer_micros,
        report.lm_deadline_micros,
        device_word(device),
        report.calls,
        report.timeouts
    )
}

pub(crate) fn check_reading(reading: &str) -> Result<(), Fail> {
    if reading.is_empty() {
        return Err(Fail::bad("empty reading"));
    }
    if char_count_exceeds(reading, MAX_READING_CHARS) {
        return Err(Fail::bad("reading too long"));
    }
    Ok(())
}

/// `index` ページ目（1 ページ `page_size` 件）の候補と、次のページがあるか。
/// 変換の内部のページの大きさと独立に、生成済みの列を切り出す。
pub(crate) fn page_candidates(
    entry: &mut SegEntry,
    index: usize,
    page_size: usize,
    deadline: Option<Instant>,
) -> Result<(Vec<pb::Candidate>, bool), Fail> {
    let start = index
        .checked_mul(page_size)
        .ok_or(Fail::bad("page index out of range"))?;
    let end = start + page_size;
    let conv = entry.whole_mut();
    // 次のページがあるかを正確に返すため、end の次の 1 件まで生成する
    let mut chunk = 0;
    while conv.generated().len() <= end {
        if conv.page_until(chunk, deadline).is_none() {
            break;
        }
        chunk += 1;
    }
    let generated = conv.generated();
    if start >= generated.len() {
        return Err(Fail::bad("page out of range"));
    }
    let candidates = generated[start..end.min(generated.len())]
        .iter()
        .map(|c| pb::Candidate {
            surface: c.surface.clone(),
            annotation: String::new(),
            kind: candidate_kind(c.origin) as i32,
        })
        .collect();
    Ok((candidates, generated.len() > end))
}

/// 確信度の閾値: LM なしの変換で、1 位と 2 位の `Candidate.score` の差がこれ以上なら confident（#69）。
/// 暫定。評価セットの測定（保守的の案）で決めた値で、診断ログの `gap=` を見て見直す。
pub const CONFIDENT_GAP_WITHOUT_LM: i32 = 5000;
/// 確信度の閾値: LM ありの変換（返事の `lm_applied`）。LM で差の目盛りが大きくなるため別にする（#69）。暫定
pub const CONFIDENT_GAP_WITH_LM: i32 = 10000;

/// 1 位と 2 位のスコアの差が閾値以上か（#69）
pub fn is_confident(gap: i32, lm_applied: bool) -> bool {
    let threshold = if lm_applied {
        CONFIDENT_GAP_WITH_LM
    } else {
        CONFIDENT_GAP_WITHOUT_LM
    };
    gap >= threshold
}

/// 読み全体の候補の、1 位と 2 位のスコアの差（`page_candidates` のあとに、同じロックの中で呼ぶ）。
/// 候補が 1 件だけ（次もない）なら None（一覧を出す意味がないので confident）
fn top_gap(entry: &SegEntry, has_next: bool) -> Gap {
    match entry.whole().generated() {
        [first, second, ..] => Gap::Known(second.score.saturating_sub(first.score)),
        [_] if !has_next => Gap::Single,
        _ => Gap::Unknown,
    }
}

/// 1 位と 2 位の差の求まり方
enum Gap {
    Known(i32),
    /// 候補が 1 件だけ
    Single,
    /// 候補がない（または締め切りで 2 件目まで届かなかった）
    Unknown,
}

/// 補った先行計算に対する Convert の文脈の一致を、ログの注記にする（固定の語と数だけ。ADR 0038 §5）。
/// 補っていない先行計算なら None
fn fill_note_for(prefetched: &PrefetchContext, convert: &PrefetchContext) -> Option<String> {
    if prefetched.filled == 0 {
        return None;
    }
    let count = |s: &str| i64::try_from(s.chars().count()).unwrap_or(i64::MAX);
    // 補った文字列は、補ったあとの left の末尾
    let filled_text = crate::tail_chars(&prefetched.left, prefetched.filled);
    Some(format!(
        "fill={} fill_eq={} fill_tail={} fill_dleft={:+}",
        prefetched.filled,
        u8::from(prefetched.same_content(convert)),
        u8::from(convert.left.ends_with(filled_text)),
        count(&convert.left) - count(&prefetched.left),
    ))
}

impl Inner {
    /// 文脈の番号と周辺テキストを記録し、番号が進んでいたら `ctx_change` の行を書く。
    /// 返すのは要求の行に添える `ctx_rev=N`（固定の語と数だけ。NFR-19）。secure では呼ばない
    fn trace_context(
        &self,
        session: SessionKey,
        rev: u64,
        surrounding: Option<&pb::SurroundingText>,
        req: &str,
        reading: &str,
    ) -> String {
        let reading = reading.chars().count();
        let change = lock_mutex(&self.ctx_trace).observe(session, rev, surrounding, req, reading);
        if let Some(note) = change {
            self.log
                .record_note("ctx_change", 0, self.lm_state_name(), None, Some(&note));
        }
        // 周辺テキストが取れなかった要求だけ `ctx=0` を足す（回数の集計用。ADR 0034 §4.3）
        if surrounding.is_some_and(|s| s.available) {
            format!("ctx_rev={rev}")
        } else {
            format!("ctx_rev={rev} ctx=0")
        }
    }

    /// 返事と、ログの注記（`ctx_rev`。secure と空の読みでは None）
    pub(crate) fn prefetch(
        &self,
        conn: ConnectionId,
        p: pb::Prefetch,
    ) -> Result<(envelope::Body, Option<String>), Fail> {
        let session = SessionKey::new(conn, p.session_id);
        let ack = Ok((envelope::Body::Ack(pb::Ack {}), None));
        if char_count_exceeds(&p.reading, MAX_READING_CHARS) {
            return Err(Fail::bad("reading too long"));
        }
        let (secure, history) = self.session_info(session)?;
        // 読みが変わった。前の変換の文節の先読みは要らない
        self.lookahead.forget_session(session);
        // 秘密の入力は、計算も保存もしない（NFR-18）。読みが空になったら古い依頼を捨てる
        if secure || p.reading.is_empty() {
            if let Some(old) = self.queue.forget_session(session) {
                lock_mutex(&self.cache).remove(&old);
            }
            return ack;
        }
        let mut trace = self.trace_context(
            session,
            p.context_rev,
            p.context.as_ref(),
            "prefetch",
            &p.reading,
        );
        // 直前の確定をアプリがまだ反映していないなら、left に補って先行計算を作る（ADR 0038）。
        // 番号の記録（上）は殻が送った周辺テキストのまま
        let filled = lock_mutex(&self.ctx_trace).fill_left(session, p.context.as_ref());
        let filled_chars = filled.as_ref().map_or(0, |f| f.chars);
        if filled_chars > 0 {
            trace.push_str(&format!(" fill={filled_chars}"));
        }
        let ack = Ok((envelope::Body::Ack(pb::Ack {}), Some(trace)));
        // アイドル解放のあとの最初の Prefetch で、読み込みを別スレッドで始める（読み込み済みなら何もしない）
        self.ensure_warm();
        let key = CacheKey {
            session,
            reading: p.reading,
            context_rev: p.context_rev,
        };
        // 取り消された計算は作り直す（取り消しの途中のものも。待っても結果にならない）
        let cached = lock_mutex(&self.cache).find_or_discard_lost(&key);
        if let Some(cached) = cached {
            // 前の読みに戻った。上で止めた（または前に止めた）文節 0 の先読みを出し直す（#753）。
            // 計算中なら、先行計算が終わったときに依頼する。待たない
            if let Some((conv, ..)) = cached.wait_ready(Instant::now()) {
                self.lookahead.submit(LookJob::first_segment(
                    session,
                    conv,
                    MAX_PAGE_SIZE as usize,
                    INITIAL_LAYOUT_REV,
                    CancelToken::new(),
                ));
            }
            return ack;
        }
        let stack = self.stack();
        let surrounding = filled
            .as_ref()
            .map_or(p.context.as_ref(), |f| Some(&f.surrounding));
        let ctx = self.context_for(&stack, false, history, surrounding);
        self.submit_prefetch(key, PrefetchContext::new(surrounding, filled_chars), ctx);
        ack
    }

    /// 先行計算を 1 件、キャッシュに入れて依頼する。同じセッションの待っていた依頼は捨てる
    fn submit_prefetch(&self, key: CacheKey, used: PrefetchContext, ctx: Context) {
        let entry = CacheEntry::with_context(key, used);
        lock_mutex(&self.cache).insert(Arc::clone(&entry));
        if let Some(replaced) = self.queue.submit(entry, ctx) {
            lock_mutex(&self.cache).remove(&replaced);
        }
    }

    /// 返事と、ログの注記（キャッシュの使われ方と LM の有無。固定の語だけ）を返す
    pub(crate) fn convert(
        &self,
        conn: ConnectionId,
        c: pb::Convert,
    ) -> Result<(envelope::Body, Option<String>), Fail> {
        let session = SessionKey::new(conn, c.session_id);
        let started = Instant::now();
        let mut usage = Usage::now();
        // 変換の時点で終わっていない先行計算の数（数だけ。#159）
        let qlen = self.queue.pending();
        check_reading(&c.reading)?;
        if c.page_size > MAX_PAGE_SIZE {
            return Err(Fail::bad("page_size out of range"));
        }
        let page_size = if c.page_size == 0 {
            MAX_PAGE_SIZE
        } else {
            c.page_size
        } as usize;
        let (secure, history) = self.session_info(session)?;
        let stack = self.stack();
        let trace = (!secure).then(|| {
            self.trace_context(
                session,
                c.context_rev,
                c.context.as_ref(),
                "convert",
                &c.reading,
            )
        });

        let mut by_content = false;
        let mut fill_note = None;
        let fallback_job = || FallbackJob {
            stack: Arc::clone(&stack),
            seam: self.seam(&stack),
            reading: c.reading.clone(),
            context: self.context_for(&stack, secure, history.clone(), c.context.as_ref()),
        };
        // 使う先行計算（`Ok`）か、できているその場の変換（`Err(Some)`）。どちらもなければ `Err(None)`
        let (made, outcome) = if secure {
            (Err(None), CacheOutcome::Miss(MissReason::None))
        } else {
            let key = CacheKey {
                session,
                reading: c.reading.clone(),
                context_rev: c.context_rev,
            };
            let convert_ctx = PrefetchContext::new(c.context.as_ref(), 0);
            let (entry, reason) = {
                let mut cache = lock_mutex(&self.cache);
                fill_note = cache
                    .latest(session, &c.reading)
                    .and_then(|e| e.ctx.as_ref().and_then(|p| fill_note_for(p, &convert_ctx)));
                match cache.find(&key) {
                    Some(e) => (Some(e), MissReason::None),
                    // 番号が違っても、先行計算に使った文脈の中身が同じなら当てる（ADR 0038 §2 の 2）
                    None => match cache.find_by_content(session, &c.reading, &convert_ctx) {
                        Some(e) => {
                            by_content = true;
                            (Some(e), MissReason::None)
                        }
                        None => (None, cache.miss_reason(&key)),
                    },
                }
            };
            match entry {
                None => (Err(None), CacheOutcome::Miss(reason)),
                // 計算中なら、Space から `convert_wait` まで先行計算だけを待つ。過ぎたら、待つ間に進めて
                // おいた LM なしの変換と、先行計算の、先にできたほうを使う（#808）
                Some(e) if e.is_computing() => {
                    match fallback::race(&e, fallback_job(), Instant::now() + self.convert_wait) {
                        Ok(ready) => (Ok(ready), CacheOutcome::WaitHit),
                        Err(made) => (Err(Some(made)), CacheOutcome::WaitMiss),
                    }
                }
                Some(e) => match e.wait_ready(Instant::now()) {
                    Some(ready) => (Ok(ready), CacheOutcome::Hit),
                    // 計算に失敗した、または捨てられたもの
                    None => (Err(None), CacheOutcome::Miss(MissReason::None)),
                },
            }
        };
        let mut fallback_took = None;
        let (conv, lm_applied, lm_trace) = match made {
            Ok(ready) => ready,
            Err(made) => {
                // 先行計算がない、または間に合わなかった。LM を使わないその場の変換を使う
                let made = made.unwrap_or_else(|| fallback_job().run());
                fallback_took = Some(made.took);
                usage.add_cpu(made.helper_cpu_us.unwrap_or(0));
                (Arc::new(Mutex::new(made.entry)), false, LmTrace::default())
            }
        };
        let pages_started = Instant::now();

        // 前の変換の先読みと、先行計算が Ready にしたあとに文節 0 を作っている先読みを止める（#753。
        // 文節 0 はこの下で LM なしで作る。ADR 0006 §3.4）。このあとに来る文節 0 の依頼が割り込んで
        // LM を待たせないよう、ロックは文節 0 ができるまで放さない
        self.lookahead.forget_session(session);
        let (mut entry, _) = self.lock_conversion(session, &conv, None);
        let (candidates, has_next) =
            page_candidates(&mut entry, 0, page_size, Some(Instant::now()))?;
        let gap = top_gap(&entry, has_next);
        let (confident, gap_note) = match gap {
            Gap::Known(g) => (is_confident(g, lm_applied), g.to_string()),
            Gap::Single => (true, "na".to_string()),
            Gap::Unknown => (false, "na".to_string()),
        };
        let conversion_id = self.next_conversion.fetch_add(1, Ordering::Relaxed);
        let layout = {
            let layout = entry.layout().clone();
            // 1 文節なら、文節 0 の列は読み全体の列そのもの（ADR 0006 §2.3）
            let (page0, page0_next, page0_lm) = if layout.spans.len() == 1 {
                (candidates.clone(), has_next, lm_applied)
            } else {
                // 文節 0 の列は読み全体とは別に作るので、LM が効いたかも別に見る（先読みが作ったか、
                // 届いていた LM の結果でここで作ったか。#753）
                lm_trace::begin();
                let (page, next) =
                    entry.segment_page(0, 0, page_size, &[], Some(Instant::now()))?;
                let applied = entry.list_lm_applied(0) || lm_trace::take().applied();
                (page, next, applied)
            };
            layout_reply(
                conversion_id,
                &layout,
                0,
                Some(pb::SegmentPageReply {
                    segment: 0,
                    page_index: 0,
                    candidates: page0,
                    has_next: page0_next,
                    lm_applied: page0_lm,
                    engine_micros: micros_u32(started),
                }),
                micros_u32(started),
            )
        };
        drop(entry);
        // その場の変換だけの所要（先行計算を待った時間を除く。候補と文節 0 の 1 ページ目まで）
        let fallback_us = fallback_took
            .map(|took| micros_u64(pages_started).saturating_add(u64::from(micros_of(took))));
        // 2 文節以上なら、返事のあとに文節 1 以降の 1 ページ目を裏で作る（秘密の入力は先読みしない。
        // ADR 0006 §3.4、§5.3）
        if !secure && layout.segments.len() >= 2 {
            self.lookahead.submit(LookJob::new(
                session,
                Arc::clone(&conv),
                page_size,
                layout.layout_rev,
            ));
        }
        lock_mutex(&self.conversions).insert(conversion_id, session, conv, page_size);
        let lm_state = self.lm_state();
        let lm_device = match lm_trace.device {
            LmDevice::Unknown => self.lm_device(),
            d => d,
        };
        let lm_report = pb::LmReport {
            lm_form: self.lm_form() as i32,
            lm_form_fallback: self.lm_form_fallback() as i32,
            ..build_lm_report(
                lm_verdict(lm_state, secure, outcome, lm_applied, lm_trace.calls),
                &lm_trace,
                lm_device,
                self.lm_requested_compute(),
                lm_state,
                self.lm_budget.max,
                self.convert_wait,
            )
        };
        let lm_fields = if secure {
            None
        } else if matches!(outcome, CacheOutcome::Hit | CacheOutcome::WaitHit) {
            Some(lm_log_fields(&lm_report, lm_device))
        } else {
            Some(format!("lm_dev={}", device_word(lm_device)))
        };
        let reply = envelope::Body::ConvertReply(pb::ConvertReply {
            conversion_id,
            page_index: 0,
            candidates,
            has_next,
            lm_applied,
            confident,
            engine_micros: micros_u32(started),
            layout: Some(layout),
            lm_report: Some(lm_report),
        });
        let mut note = outcome.log_note(lm_applied);
        // 読みの中身から決まる数なので、secure では書かない（`rlen` と同じ守り）
        if !secure {
            note.push_str(&format!(
                " gap={gap_note} confident={}",
                u8::from(confident)
            ));
        }
        // 中身で当たったときだけ印を付ける（番号で当たったときは今どおり）
        if by_content && matches!(outcome, CacheOutcome::Hit | CacheOutcome::WaitHit) {
            note = note.replacen(
                &format!("lm_applied={}", u8::from(lm_applied)),
                &format!("lm_applied={} by=content", u8::from(lm_applied)),
                1,
            );
        }
        if let Some(fields) = lm_fields {
            note.push(' ');
            note.push_str(&fields);
        }
        if let Some(fill) = fill_note {
            note.push(' ');
            note.push_str(&fill);
        }
        // 読みの長さ（文字数）と先行計算の待ち行列の長さ。数だけで、読みは書かない（#159）。
        // secure は読みの長さも書かない（NFR-18）
        if !secure {
            note.push_str(&format!(" rlen={}", c.reading.chars().count()));
        }
        note.push_str(&format!(" qlen={qlen}"));
        // 遅い原因の切り分け用（#776）。所要は読みの長さと関わるので、secure では増やさない
        if !secure {
            note.push_str(&usage.log_fields());
            if let Some(us) = fallback_us {
                note.push_str(&format!(" fallback_us={us}"));
            }
        }
        // アプリ別の偏りを行単位で見られるように（ADR 0034 §9-1。2026-10-30）。secure は書かない
        if let Some(app) = self.app_note(session) {
            note.push(' ');
            note.push_str(&app);
        }
        Ok((
            reply,
            Some(match trace {
                Some(trace) => format!("{note} {trace}"),
                None => note,
            }),
        ))
    }

    pub(crate) fn page(
        &self,
        conn: ConnectionId,
        p: pb::PageRequest,
    ) -> Result<envelope::Body, Fail> {
        let started = Instant::now();
        let index = usize::try_from(p.index).unwrap_or(usize::MAX);
        if index > MAX_PAGE_INDEX {
            return Err(Fail::bad("page index out of range"));
        }
        let (conv, page_size, session) = lock_mutex(&self.conversions)
            .get(conn, p.conversion_id)
            .ok_or(UNKNOWN_CONVERSION)?;
        // 文節の先読みがロックを持っていれば止める（#751）
        let goes_on = AfterRequest::GoesOn;
        let (layout, lm_applied, (candidates, has_next)) =
            self.with_conversion(session, &conv, page_size, None, goes_on, |entry| {
                let budget = self.lm_budget.for_reading(entry.whole().reading());
                lm_trace::begin();
                // 次のページの生成には、そのときまでに届いた LM の結果を使ってよい
                let deadline = Some(Instant::now() + budget);
                let page = page_candidates(entry, index, page_size, deadline)?;
                Ok((entry.layout().clone(), lm_trace::take().applied(), page))
            })?;
        Ok(envelope::Body::PageReply(pb::ConvertReply {
            conversion_id: p.conversion_id,
            page_index: p.index,
            candidates,
            has_next,
            lm_applied,
            confident: false,
            engine_micros: micros_u32(started),
            lm_report: None, // Page の返事には入れない（ADR 0061 D7）
            // 区切りだけを添える（文節ごとのページは SegmentPage で引く）
            layout: Some(layout_reply(
                p.conversion_id,
                &layout,
                0,
                None,
                micros_u32(started),
            )),
        }))
    }

    /// 返事と、ログの注記（確定した候補が Rewriter のものなら `rw=<名前>`。secure では None）
    pub(crate) fn commit(
        &self,
        conn: ConnectionId,
        c: pb::Commit,
    ) -> Result<(envelope::Body, Option<String>), Fail> {
        let (conv, page_size, session) = lock_mutex(&self.conversions)
            .get(conn, c.conversion_id)
            .ok_or(UNKNOWN_CONVERSION)?;
        let index = usize::try_from(c.candidate_index).unwrap_or(usize::MAX);
        // 文節の先読みがロックを持っていれば止める（#751。確定は LM を使わない）
        let ends = AfterRequest::Ends;
        let (event, reading, surface) =
            self.with_conversion(session, &conv, page_size, None, ends, |entry| {
                let conv = entry.whole();
                let candidate = conv
                    .generated()
                    .get(index)
                    .ok_or(Fail::bad("candidate index out of range"))?;
                Ok((
                    conv.commit(index),
                    conv.reading().to_owned(),
                    candidate.surface.clone(),
                ))
            })?;
        lock_mutex(&self.conversions).remove(conn, c.conversion_id);
        // secure の確定は `commit` が None を返す（学習も履歴もしない。NFR-18）
        let mut note = None;
        if let Some(event) = event {
            note = diag::rewriter_note(std::iter::once(&event.candidate.origin));
            let stack = self.stack();
            if let Some(store) = &stack.learning {
                // 保存される内容が変わったときだけ dirty にする（変わらない確定で 5 秒ごとに全書きしない）
                if store.record(&event, stack.vectors.as_deref(), today_unix_day()) {
                    lock_mutex(&self.save).dirty = true;
                }
            }
            lock_mutex(&self.ctx_trace).note_commit(session, &surface);
            self.push_history(session, reading, surface);
        }
        Ok((envelope::Body::Ack(pb::Ack {}), note))
    }

    pub(crate) fn commit_text(
        &self,
        conn: ConnectionId,
        c: pb::CommitText,
    ) -> Result<envelope::Body, Fail> {
        if char_count_exceeds(&c.reading, MAX_READING_CHARS)
            || char_count_exceeds(&c.surface, MAX_SURFACE_CHARS)
        {
            return Err(Fail::bad("text too long"));
        }
        let session = SessionKey::new(conn, c.session_id);
        let (secure, _) = self.session_info(session)?;
        if !secure && !c.surface.is_empty() {
            lock_mutex(&self.ctx_trace).note_commit(session, &c.surface);
            self.push_history(session, c.reading, c.surface);
        }
        Ok(envelope::Body::Ack(pb::Ack {}))
    }

    pub(crate) fn cancel(&self, conn: ConnectionId, c: pb::Cancel) -> envelope::Body {
        let found = {
            let mut conversions = lock_mutex(&self.conversions);
            let found = conversions.get(conn, c.conversion_id);
            conversions.remove(conn, c.conversion_id);
            found
        };
        if let Some((conv, _, session)) = found {
            self.prefetch_again_if_edited(session, &conv);
        }
        envelope::Body::Ack(pb::Ack {})
    }

    /// 区切りを変えたまま取り消した変換を、同じ読みと文脈で先行計算し直す。殻は、読みに戻っただけでは
    /// `Prefetch` を送らない（読みが変わっていない）ので、ここで作らないと次の Space が LM なしになる
    fn prefetch_again_if_edited(&self, session: SessionKey, conv: &SharedConversion) {
        let Some(edited) = lock_mutex(&self.cache).take_edited(conv) else {
            return;
        };
        // ほかの先行計算があれば、止めない（もう別の読みに進んでいる）
        if self.queue.pending() > 0 {
            return;
        }
        let (Some(used), Ok((false, history))) = (&edited.ctx, self.session_info(session)) else {
            return;
        };
        let surrounding = pb::SurroundingText {
            left: used.left.clone(),
            right: used.right.clone(),
            available: used.available,
        };
        self.ensure_warm();
        let ctx = self.context_for(&self.stack(), false, history, Some(&surrounding));
        self.submit_prefetch(edited.key.clone(), used.clone(), ctx);
    }

    /// 保存して Ack を返す。プロセスを終わらせるのは XPC サービスの役目（返事を送ってから exit する）。
    pub(crate) fn shutdown(&self) -> envelope::Body {
        self.save_now();
        envelope::Body::Ack(pb::Ack {})
    }
}
