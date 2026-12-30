//! 先行計算のキャッシュ、確定待ちの変換の表、先行計算の待ち行列（ADR 0004 §7.2）。

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use ikari_core::Context;
use ikari_proto::v1 as pb;

use ikari_stack::{CancelToken, LmTrace};

use crate::connection::{ConnectionId, SessionKey};
use crate::segments::SegEntry;

/// セッションごとに持つ件数の上限
pub const PER_SESSION_LIMIT: usize = 8;
/// 全体の件数の上限
pub const TOTAL_LIMIT: usize = 64;
/// 使われなかったら捨てるまでの時間
pub const IDLE_LIMIT: Duration = Duration::from_secs(60);

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // ロックを持ったまま panic しても、保持しているのは単純な値なのでそのまま使う
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// 変換1つ（読み全体の変換と、文節の区切り）。ページの生成で `&mut` が要るのでロックで包む。
pub type SharedConversion = Arc<Mutex<SegEntry>>;

/// できている先行計算: 変換、LM が効いたか、LM の計測
pub type ReadyPrefetch = (SharedConversion, bool, LmTrace);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CacheKey {
    pub session: SessionKey,
    pub reading: String,
    pub context_rev: u64,
}

/// キャッシュに当たらなかった理由（ログ用。同じセッションのキャッシュと見比べる）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MissReason {
    /// 文脈の番号は同じで、読みだけが違うものがある
    Reading,
    /// 読みは同じで、文脈の番号だけが違うものがある
    Context,
    /// 近いものがない
    None,
}

/// `Convert` がキャッシュをどう使ったか（ログ用）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheOutcome {
    /// 先行計算が Space の前に終わっていた
    Hit,
    /// 計算中で、待って間に合った
    WaitHit,
    /// 計算中で、待ったが間に合わなかった（または捨てられた）
    WaitMiss,
    Miss(MissReason),
}

impl CacheOutcome {
    /// ログの注記（`cache=hit lm_applied=1`、外れなら `cache=miss lm_applied=0 miss=reading`）。固定の語だけ（NFR-19）
    pub fn log_note(self, lm_applied: bool) -> String {
        let cache = match self {
            CacheOutcome::Hit => "hit",
            CacheOutcome::WaitHit => "wait_hit",
            CacheOutcome::WaitMiss => "wait_miss",
            CacheOutcome::Miss(_) => "miss",
        };
        let lm = u8::from(lm_applied);
        match self {
            CacheOutcome::Miss(reason) => {
                let reason = match reason {
                    MissReason::Reading => "reading",
                    MissReason::Context => "context",
                    MissReason::None => "none",
                };
                format!("cache={cache} lm_applied={lm} miss={reason}")
            }
            _ => format!("cache={cache} lm_applied={lm}"),
        }
    }
}

enum EntryState {
    Computing,
    Ready {
        conv: SharedConversion,
        lm_applied: bool,
        /// 先行計算のスレッドの LM 計測（ADR 0061）
        trace: LmTrace,
    },
    /// 計算のあとで、返した変換の区切りが変わった。打った読みの変換としてはもう使わない
    Edited {
        conv: SharedConversion,
    },
    /// 計算に失敗した、または捨てられた
    Abandoned,
}

/// 先行計算に使った周辺テキスト（補ったあとの left、right、available）と、補った字数。メモリだけに持つ。
/// ログには出さない（字数と一致の有無だけ。ADR 0038 §5、NFR-19）
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrefetchContext {
    /// 末尾 `MAX_CONTEXT_CHARS` 字
    pub left: String,
    /// 先頭 `MAX_CONTEXT_CHARS` 字
    pub right: String,
    pub available: bool,
    /// left に補った字数（0 なら補っていない）
    pub filled: usize,
}

impl PrefetchContext {
    /// 変換の文脈になる形（`build_context` の周辺テキストと同じ切り方）にそろえる。
    /// Prefetch と Convert を同じ形で比べるため、どちらもここを通す
    pub fn new(surrounding: Option<&pb::SurroundingText>, filled: usize) -> PrefetchContext {
        let (left, right, available) = match surrounding {
            Some(s) => (s.left.as_str(), s.right.as_str(), s.available),
            None => ("", "", false),
        };
        PrefetchContext {
            left: crate::tail_chars(left, crate::MAX_CONTEXT_CHARS).to_owned(),
            right: crate::head_chars(right, crate::MAX_CONTEXT_CHARS).to_owned(),
            available,
            filled,
        }
    }

    /// 中身（left、right、available）が同じか。補った字数は比べない。
    /// 周辺テキストが取れていないときは変換の文脈が確定履歴になり、中身では決まらないので、同じとは言わない
    pub fn same_content(&self, other: &PrefetchContext) -> bool {
        self.available && other.available && self.left == other.left && self.right == other.right
    }
}

/// 先行計算の1件。計算中は `Convert` が締め切りまで待てる。
pub struct CacheEntry {
    pub key: CacheKey,
    /// 先行計算に使った周辺テキスト。None はテストなどで作ったもの（中身では当てない）
    pub ctx: Option<PrefetchContext>,
    /// この計算の取り消しの印（ADR 0074）。待ち行列のジョブと同じもの
    cancel: CancelToken,
    state: Mutex<EntryState>,
    ready: Condvar,
}

impl CacheEntry {
    #[cfg(test)]
    pub fn new(key: CacheKey) -> Arc<CacheEntry> {
        Self::build(key, None)
    }

    pub fn with_context(key: CacheKey, ctx: PrefetchContext) -> Arc<CacheEntry> {
        Self::build(key, Some(ctx))
    }

    fn build(key: CacheKey, ctx: Option<PrefetchContext>) -> Arc<CacheEntry> {
        Arc::new(CacheEntry {
            key,
            ctx,
            cancel: CancelToken::new(),
            state: Mutex::new(EntryState::Computing),
            ready: Condvar::new(),
        })
    }

    pub fn set_ready(&self, conv: SharedConversion, lm_applied: bool, trace: LmTrace) {
        let mut state = lock(&self.state);
        if matches!(*state, EntryState::Computing) {
            *state = EntryState::Ready {
                conv,
                lm_applied,
                trace,
            };
        }
        self.ready.notify_all();
    }

    /// 失敗、または捨てる。待っている `Convert` を起こす。計算済みのものは変えない。
    pub fn abandon(&self) {
        let mut state = lock(&self.state);
        if matches!(*state, EntryState::Computing) {
            *state = EntryState::Abandoned;
        }
        self.ready.notify_all();
    }

    pub fn is_computing(&self) -> bool {
        matches!(*lock(&self.state), EntryState::Computing)
    }

    /// 待っても使える結果にならないか。捨てられたもの、区切りが変わったもののほか、計算中でも取り消しの印が
    /// 立っているもの（計算が止まると捨てられる）を含む
    pub fn is_lost(&self) -> bool {
        match *lock(&self.state) {
            EntryState::Computing => self.cancel.is_cancelled(),
            EntryState::Ready { .. } => false,
            EntryState::Edited { .. } | EntryState::Abandoned => true,
        }
    }

    /// 結果が `conv` なら、区切りが変わったことを記録する
    fn mark_edited(&self, conv: &SharedConversion) {
        let mut state = lock(&self.state);
        if matches!(&*state, EntryState::Ready { conv: c, .. } if Arc::ptr_eq(c, conv)) {
            *state = EntryState::Edited {
                conv: Arc::clone(conv),
            };
        }
    }

    fn is_edited(&self, conv: &SharedConversion) -> bool {
        matches!(&*lock(&self.state), EntryState::Edited { conv: c } if Arc::ptr_eq(c, conv))
    }

    /// `until` まで、計算が終わるのを待つ。間に合わない、または失敗なら None。
    pub fn wait_ready(&self, until: Instant) -> Option<ReadyPrefetch> {
        self.wait_ready_unless(until, || true)
    }

    /// `until` までは `wait_ready` と同じ。過ぎたあとも、代わりの結果ができる（`other_done`）までは待ち続ける。
    /// `other_done` を真にした側は `wake` を呼ぶ
    pub fn wait_ready_unless(
        &self,
        until: Instant,
        other_done: impl Fn() -> bool,
    ) -> Option<ReadyPrefetch> {
        let mut state = lock(&self.state);
        loop {
            match &*state {
                EntryState::Ready {
                    conv,
                    lm_applied,
                    trace,
                } => {
                    return Some((Arc::clone(conv), *lm_applied, *trace));
                }
                EntryState::Edited { .. } | EntryState::Abandoned => return None,
                EntryState::Computing => {}
            }
            let now = Instant::now();
            state = if now < until {
                self.ready
                    .wait_timeout(state, until - now)
                    .unwrap_or_else(|e| e.into_inner())
                    .0
            } else if other_done() {
                return None;
            } else {
                self.ready.wait(state).unwrap_or_else(|e| e.into_inner())
            };
        }
    }

    /// 待っている `wait_ready_unless` に、代わりの結果を見直させる
    pub fn wake(&self) {
        // 状態のロックを通す（待つ側が `other_done` を見てから眠るまでの間に、合図を落とさない）
        drop(lock(&self.state));
        self.ready.notify_all();
    }
}

struct CacheItem {
    entry: Arc<CacheEntry>,
    last_used: Instant,
}

/// 先行計算の結果。セッションごとに最新の 8 件、全体で 64 件まで。
#[derive(Default)]
pub struct PrefetchCache {
    items: Vec<CacheItem>,
}

impl PrefetchCache {
    pub fn find(&mut self, key: &CacheKey) -> Option<Arc<CacheEntry>> {
        let item = self.items.iter_mut().find(|i| i.entry.key == *key)?;
        item.last_used = Instant::now();
        Some(Arc::clone(&item.entry))
    }

    /// `find` と同じ。ただし、もう使える結果にならないもの（`CacheEntry::is_lost`）は外して None を返す
    /// （呼ぶ側が依頼し直す。取り消されたジョブの側では外さない。入れ直した新しいものを消さないため）
    pub fn find_or_discard_lost(&mut self, key: &CacheKey) -> Option<Arc<CacheEntry>> {
        let entry = self.find(key)?;
        if entry.is_lost() {
            self.remove(&entry);
            return None;
        }
        Some(entry)
    }

    /// 返した変換 `conv` の区切りが変わった。同じ変換を持つ項目を、次の `Convert` に使わない
    pub fn mark_edited(&self, conv: &SharedConversion) {
        for item in &self.items {
            item.entry.mark_edited(conv);
        }
    }

    /// 区切りが変わった変換 `conv` を持つ項目を外して返す
    pub fn take_edited(&mut self, conv: &SharedConversion) -> Option<Arc<CacheEntry>> {
        let index = self.items.iter().position(|i| i.entry.is_edited(conv))?;
        Some(self.items.remove(index).entry)
    }

    /// 同じ session・reading で、先行計算に使った周辺テキストの中身が `ctx` と同じ最新の 1 件（ADR 0038 §2 の 2）。
    /// 番号は見ない。「最新」は入れた順
    pub fn find_by_content(
        &mut self,
        session: SessionKey,
        reading: &str,
        ctx: &PrefetchContext,
    ) -> Option<Arc<CacheEntry>> {
        let item = self.items.iter_mut().rev().find(|i| {
            i.entry.key.session == session
                && i.entry.key.reading == reading
                && i.entry.ctx.as_ref().is_some_and(|c| c.same_content(ctx))
        })?;
        item.last_used = Instant::now();
        Some(Arc::clone(&item.entry))
    }

    /// 同じ session・reading で、いちばん新しい 1 件（ログ用。使った印は付けない）
    pub fn latest(&self, session: SessionKey, reading: &str) -> Option<Arc<CacheEntry>> {
        self.items
            .iter()
            .rev()
            .find(|i| i.entry.key.session == session && i.entry.key.reading == reading)
            .map(|i| Arc::clone(&i.entry))
    }

    /// `key` に当たるものがなかった理由。同じセッションの中で、読みだけ／文脈の番号だけが違うものを探す
    pub fn miss_reason(&self, key: &CacheKey) -> MissReason {
        let same_session = || {
            self.items
                .iter()
                .filter(|i| i.entry.key.session == key.session)
        };
        if same_session().any(|i| i.entry.key.reading == key.reading) {
            MissReason::Context
        } else if same_session().any(|i| i.entry.key.context_rev == key.context_rev) {
            MissReason::Reading
        } else {
            MissReason::None
        }
    }

    /// 入れる。上限を超えた古いものは捨てる（計算中なら中止扱いにして待ちを解く）。
    pub fn insert(&mut self, entry: Arc<CacheEntry>) {
        self.items.push(CacheItem {
            entry: Arc::clone(&entry),
            last_used: Instant::now(),
        });
        let session = entry.key.session;
        while self
            .items
            .iter()
            .filter(|i| i.entry.key.session == session)
            .count()
            > PER_SESSION_LIMIT
        {
            self.evict_oldest(Some(session));
        }
        while self.items.len() > TOTAL_LIMIT {
            self.evict_oldest(None);
        }
    }

    fn evict_oldest(&mut self, session: Option<SessionKey>) {
        let oldest = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, i)| session.is_none_or(|s| i.entry.key.session == s))
            .min_by_key(|(_, i)| i.last_used)
            .map(|(idx, _)| idx);
        if let Some(idx) = oldest {
            self.items.remove(idx).entry.abandon();
        }
    }

    pub fn remove_session(&mut self, session: SessionKey) {
        self.items.retain(|i| {
            let keep = i.entry.key.session != session;
            if !keep {
                i.entry.abandon();
            }
            keep
        });
    }

    pub fn remove(&mut self, entry: &Arc<CacheEntry>) {
        self.items.retain(|i| {
            let keep = !Arc::ptr_eq(&i.entry, entry);
            if !keep {
                i.entry.abandon();
            }
            keep
        });
    }

    pub fn clear(&mut self) {
        for item in self.items.drain(..) {
            item.entry.abandon();
        }
    }

    pub fn expire(&mut self, now: Instant) {
        self.items.retain(|i| {
            let keep = now.duration_since(i.last_used) < IDLE_LIMIT;
            if !keep {
                i.entry.abandon();
            }
            keep
        });
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    #[cfg(test)]
    pub fn any_computing(&self) -> bool {
        self.items.iter().any(|i| i.entry.is_computing())
    }
}

/// 殻へ返した変換。`Commit` / `PageRequest` / `Cancel` が `conversion_id` で引く。
pub struct ConversionItem {
    pub id: u64,
    /// 変換を作ったセッション（接続つき）。ほかの接続からの要求には答えない（ADR 0064 D2）
    pub session: SessionKey,
    pub conv: SharedConversion,
    pub page_size: usize,
    last_used: Instant,
}

#[derive(Default)]
pub struct ConversionTable {
    items: Vec<ConversionItem>,
}

impl ConversionTable {
    pub fn insert(
        &mut self,
        id: u64,
        session: SessionKey,
        conv: SharedConversion,
        page_size: usize,
    ) {
        self.items.push(ConversionItem {
            id,
            session,
            conv,
            page_size,
            last_used: Instant::now(),
        });
        while self.items.iter().filter(|i| i.session == session).count() > PER_SESSION_LIMIT {
            self.evict_oldest(Some(session));
        }
        while self.items.len() > TOTAL_LIMIT {
            self.evict_oldest(None);
        }
    }

    fn evict_oldest(&mut self, session: Option<SessionKey>) {
        let oldest = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, i)| session.is_none_or(|s| i.session == s))
            .min_by_key(|(_, i)| i.last_used)
            .map(|(idx, _)| idx);
        if let Some(idx) = oldest {
            self.items.remove(idx);
        }
    }

    /// 引いて、使った時刻を更新する。`conn` 以外の接続が作った変換は、ないものとして扱う（ADR 0064 D2）
    pub fn get(
        &mut self,
        conn: ConnectionId,
        id: u64,
    ) -> Option<(SharedConversion, usize, SessionKey)> {
        let item = self
            .items
            .iter_mut()
            .find(|i| i.id == id && i.session.conn == conn)?;
        item.last_used = Instant::now();
        Some((Arc::clone(&item.conv), item.page_size, item.session))
    }

    /// `conn` が作った変換だけを消す（ほかの接続の変換には触らない。ADR 0064 D2）
    pub fn remove(&mut self, conn: ConnectionId, id: u64) -> bool {
        let before = self.items.len();
        self.items
            .retain(|i| !(i.id == id && i.session.conn == conn));
        self.items.len() != before
    }

    pub fn remove_session(&mut self, session: SessionKey) {
        self.items.retain(|i| i.session != session);
    }

    pub fn expire(&mut self, now: Instant) {
        self.items
            .retain(|i| now.duration_since(i.last_used) < IDLE_LIMIT);
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.items.len()
    }
}

/// 先行計算の依頼。
pub struct Job {
    pub entry: Arc<CacheEntry>,
    pub context: Context,
    /// 取り消しの印（ADR 0074）。このジョブが出す LM の要求すべてが持つ。もう要らなくなったら待ち行列が立てる
    pub cancel: CancelToken,
    /// 依頼を置いた時刻（ログの `queued_us=`）
    pub submitted: Instant,
    seq: u64,
}

#[derive(Default)]
struct QueueState {
    /// セッションごとに最新の 1 件だけ
    jobs: HashMap<SessionKey, Job>,
    seq: u64,
    closed: bool,
    /// ワーカーが処理中の依頼の数（`next` で取り出してから `finish` まで）
    running: usize,
    /// 処理中の依頼の鍵と取り消しの印（ワーカーは 1 本なので 1 件。ADR 0074 §5）
    running_job: Option<(CacheKey, CancelToken)>,
}

impl QueueState {
    /// 処理中の依頼の印を立てる（`keep` と同じ鍵なら立てない。同じ結果を捨てないため）
    fn cancel_running(&self, keep: Option<&CacheKey>, only_session: Option<SessionKey>) {
        let Some((key, token)) = self.running_job.as_ref() else {
            return;
        };
        if keep == Some(key) || only_session.is_some_and(|s| s != key.session) {
            return;
        }
        token.cancel();
    }
}

/// 先行計算の待ち行列。古い依頼は捨て、ワーカーは最後に出された依頼から処理する。
/// 新しい依頼が来たら、処理中の依頼（別の鍵）の取り消しの印を立てる。セッションをまたいでも立てる（ADR 0074 §5 Q1）。
#[derive(Default)]
pub struct PrefetchQueue {
    state: Mutex<QueueState>,
    wake: Condvar,
}

impl PrefetchQueue {
    /// 依頼を置く。同じセッションの古い依頼は捨てる（その `entry` は中止扱いになる）。
    /// 処理中の依頼が別の鍵なら、その取り消しの印を立てる。
    pub fn submit(&self, entry: Arc<CacheEntry>, context: Context) -> Option<Arc<CacheEntry>> {
        let mut state = lock(&self.state);
        state.cancel_running(Some(&entry.key), None);
        state.seq += 1;
        let job = Job {
            entry: Arc::clone(&entry),
            context,
            cancel: entry.cancel.clone(),
            submitted: Instant::now(),
            seq: state.seq,
        };
        let replaced = state.jobs.insert(entry.key.session, job);
        self.wake.notify_one();
        replaced.map(|j| j.entry)
    }

    /// セッションの待ち依頼を捨てる。処理中の依頼がそのセッションのものなら、取り消しの印を立てる。
    pub fn forget_session(&self, session: SessionKey) -> Option<Arc<CacheEntry>> {
        let mut state = lock(&self.state);
        state.cancel_running(None, Some(session));
        state.jobs.remove(&session).map(|j| j.entry)
    }

    /// まだ終わっていない依頼の数（待っているもの + 処理中のもの）。診断ログの `qlen=` 用。
    pub fn pending(&self) -> usize {
        let state = lock(&self.state);
        state.jobs.len() + state.running
    }

    /// `next` で取り出した依頼の処理が終わったことを知らせる。
    pub fn finish(&self) {
        let mut state = lock(&self.state);
        state.running = state.running.saturating_sub(1);
        state.running_job = None;
    }

    /// 待ち依頼をすべて捨て、処理中の依頼の取り消しの印を立てる。
    pub fn clear(&self) -> Vec<Arc<CacheEntry>> {
        let mut state = lock(&self.state);
        state.cancel_running(None, None);
        state.jobs.drain().map(|(_, j)| j.entry).collect()
    }

    /// 次の依頼を待つ。閉じられたら None。
    pub fn next(&self) -> Option<Job> {
        let mut state = lock(&self.state);
        loop {
            if state.closed {
                return None;
            }
            let newest = state
                .jobs
                .iter()
                .max_by_key(|(_, j)| j.seq)
                .map(|(session, _)| *session);
            if let Some(job) = newest.and_then(|session| state.jobs.remove(&session)) {
                state.running += 1;
                state.running_job = Some((job.entry.key.clone(), job.cancel.clone()));
                return Some(job);
            }
            state = self.wake.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }

    pub fn close(&self) {
        let mut state = lock(&self.state);
        state.closed = true;
        state.cancel_running(None, None);
        for (_, job) in state.jobs.drain() {
            job.entry.abandon();
        }
        self.wake.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::segments::SegmentSeam;

    fn sk(session: u64) -> SessionKey {
        SessionKey::new(ConnectionId::DEFAULT, session)
    }

    fn key(session: u64, reading: &str, rev: u64) -> CacheKey {
        CacheKey {
            session: sk(session),
            reading: reading.to_owned(),
            context_rev: rev,
        }
    }

    #[test]
    fn cache_keeps_the_latest_eight_per_session() {
        let mut cache = PrefetchCache::default();
        let mut entries = Vec::new();
        for i in 0..(PER_SESSION_LIMIT as u64 + 3) {
            let e = CacheEntry::new(key(1, "あ", i));
            cache.insert(Arc::clone(&e));
            entries.push(e);
        }
        assert_eq!(cache.len(), PER_SESSION_LIMIT);
        assert!(cache.find(&key(1, "あ", 0)).is_none());
        assert!(
            !entries[0].is_computing(),
            "evicted entries release waiters"
        );
        assert!(
            cache
                .find(&key(1, "あ", PER_SESSION_LIMIT as u64 + 2))
                .is_some()
        );
    }

    #[test]
    fn cache_total_is_capped() {
        let mut cache = PrefetchCache::default();
        for session in 0..(TOTAL_LIMIT as u64 + 10) {
            cache.insert(CacheEntry::new(key(session, "あ", 0)));
        }
        assert_eq!(cache.len(), TOTAL_LIMIT);
    }

    #[test]
    fn removing_a_session_and_expiring_drop_entries() {
        let mut cache = PrefetchCache::default();
        let a = CacheEntry::new(key(1, "あ", 0));
        cache.insert(Arc::clone(&a));
        cache.insert(CacheEntry::new(key(2, "い", 0)));
        cache.remove_session(sk(1));
        assert_eq!(cache.len(), 1);
        assert!(!a.is_computing());
        cache.expire(Instant::now() + IDLE_LIMIT + Duration::from_secs(1));
        assert_eq!(cache.len(), 0);
    }

    #[test]
    fn waiting_for_an_entry_times_out_or_wakes() {
        let entry = CacheEntry::new(key(1, "あ", 0));
        let start = Instant::now();
        assert!(
            entry
                .wait_ready(start + Duration::from_millis(20))
                .is_none()
        );
        assert!(start.elapsed() >= Duration::from_millis(20));

        let waiter = {
            let entry = Arc::clone(&entry);
            std::thread::spawn(move || entry.wait_ready(Instant::now() + Duration::from_secs(5)))
        };
        std::thread::sleep(Duration::from_millis(10));
        entry.abandon();
        assert!(waiter.join().unwrap().is_none());
        assert!(!entry.is_computing());
    }

    #[test]
    fn miss_reason_tells_reading_from_context() {
        let mut cache = PrefetchCache::default();
        cache.insert(CacheEntry::new(key(1, "あい", 5)));
        assert_eq!(cache.miss_reason(&key(1, "あ", 5)), MissReason::Reading);
        assert_eq!(cache.miss_reason(&key(1, "あい", 6)), MissReason::Context);
        assert_eq!(cache.miss_reason(&key(1, "あ", 6)), MissReason::None);
        // ほかのセッションのものは見ない
        assert_eq!(cache.miss_reason(&key(2, "あい", 5)), MissReason::None);
    }

    #[test]
    fn outcome_notes_are_fixed_words() {
        assert_eq!(CacheOutcome::Hit.log_note(true), "cache=hit lm_applied=1");
        assert_eq!(
            CacheOutcome::WaitHit.log_note(true),
            "cache=wait_hit lm_applied=1"
        );
        assert_eq!(
            CacheOutcome::WaitMiss.log_note(false),
            "cache=wait_miss lm_applied=0"
        );
        assert_eq!(
            CacheOutcome::Miss(MissReason::Context).log_note(false),
            "cache=miss lm_applied=0 miss=context"
        );
    }

    #[test]
    fn queue_keeps_only_the_latest_job_per_session() {
        let queue = PrefetchQueue::default();
        let first = CacheEntry::new(key(1, "あ", 1));
        let second = CacheEntry::new(key(1, "あい", 2));
        assert!(queue.submit(Arc::clone(&first), Context::new()).is_none());
        let replaced = queue.submit(Arc::clone(&second), Context::new()).unwrap();
        assert!(Arc::ptr_eq(&replaced, &first));
        let job = queue.next().unwrap();
        assert!(Arc::ptr_eq(&job.entry, &second));
    }

    #[test]
    fn queue_pending_counts_waiting_and_running_jobs() {
        let queue = PrefetchQueue::default();
        assert_eq!(queue.pending(), 0);
        queue.submit(CacheEntry::new(key(1, "あ", 1)), Context::new());
        queue.submit(CacheEntry::new(key(2, "い", 1)), Context::new());
        assert_eq!(queue.pending(), 2);
        let _job = queue.next().unwrap();
        assert_eq!(queue.pending(), 2, "処理中も数える");
        queue.finish();
        assert_eq!(queue.pending(), 1);
    }

    #[test]
    fn queue_serves_the_newest_job_first_and_closes() {
        let queue = Arc::new(PrefetchQueue::default());
        let a = CacheEntry::new(key(1, "あ", 1));
        let b = CacheEntry::new(key(2, "い", 1));
        queue.submit(Arc::clone(&a), Context::new());
        queue.submit(Arc::clone(&b), Context::new());
        assert!(Arc::ptr_eq(&queue.next().unwrap().entry, &b));
        assert!(Arc::ptr_eq(&queue.next().unwrap().entry, &a));
        let waiter = {
            let queue = Arc::clone(&queue);
            std::thread::spawn(move || queue.next().is_none())
        };
        std::thread::sleep(Duration::from_millis(10));
        queue.close();
        assert!(waiter.join().unwrap());
    }

    /// ADR 0074 §5: 新しい依頼は、処理中の別の鍵の依頼の印を立てる（セッションをまたいでも）。同じ鍵なら立てない
    #[test]
    fn submitting_cancels_the_running_job_unless_it_is_the_same_key() {
        let queue = PrefetchQueue::default();
        queue.submit(CacheEntry::new(key(1, "あ", 1)), Context::new());
        let running = queue.next().unwrap();
        queue.submit(CacheEntry::new(key(1, "あ", 1)), Context::new());
        assert!(!running.cancel.is_cancelled(), "same key keeps the result");
        queue.submit(CacheEntry::new(key(2, "い", 1)), Context::new());
        assert!(running.cancel.is_cancelled(), "another session cancels");
        queue.finish();

        // 取り出した次の依頼は、立っていない印を持つ
        let next = queue.next().unwrap();
        assert!(!next.cancel.is_cancelled());
        queue.submit(CacheEntry::new(key(1, "あい", 2)), Context::new());
        assert!(next.cancel.is_cancelled(), "same session, newer reading");
        queue.finish();
        // 終わった依頼には触れない
        let last = queue.next().unwrap();
        queue.finish();
        queue.submit(CacheEntry::new(key(3, "う", 1)), Context::new());
        assert!(!last.cancel.is_cancelled());
    }

    #[test]
    fn forgetting_clearing_and_closing_cancel_the_running_job() {
        let queue = PrefetchQueue::default();
        queue.submit(CacheEntry::new(key(1, "あ", 1)), Context::new());
        let running = queue.next().unwrap();
        queue.forget_session(sk(2));
        assert!(!running.cancel.is_cancelled(), "another session");
        queue.forget_session(sk(1));
        assert!(running.cancel.is_cancelled());
        queue.finish();
        for stop in [
            PrefetchQueue::clear as fn(&PrefetchQueue) -> _,
            |q: &PrefetchQueue| {
                q.close();
                Vec::new()
            },
        ] {
            let queue = PrefetchQueue::default();
            queue.submit(CacheEntry::new(key(1, "あ", 1)), Context::new());
            let running = queue.next().unwrap();
            let _ = stop(&queue);
            assert!(running.cancel.is_cancelled());
        }
    }

    #[test]
    fn conversion_table_limits_and_removes() {
        let mut table = ConversionTable::default();
        let conv = |_: u64| -> SharedConversion {
            // 中身は使わない。ダミーの変換を作る
            Arc::new(Mutex::new(dummy_entry()))
        };
        for id in 1..=(PER_SESSION_LIMIT as u64 + 2) {
            table.insert(id, sk(7), conv(id), 9);
        }
        assert_eq!(table.len(), PER_SESSION_LIMIT);
        assert!(table.get(ConnectionId::DEFAULT, 1).is_none());
        assert!(
            table
                .get(ConnectionId::DEFAULT, PER_SESSION_LIMIT as u64 + 2)
                .is_some()
        );
        assert!(table.remove(ConnectionId::DEFAULT, PER_SESSION_LIMIT as u64 + 2));
        assert!(!table.remove(ConnectionId::DEFAULT, PER_SESSION_LIMIT as u64 + 2));
        table.remove_session(sk(7));
        assert_eq!(table.len(), 0);
    }

    fn dummy_entry() -> SegEntry {
        use ikari_core::{
            Converter, DenseGrammar, Dictionary, Grammar, InMemoryDictionary, UnknownParams,
        };
        let g = DenseGrammar::new(
            2,
            2,
            0,
            UnknownParams {
                left_id: 1,
                right_id: 1,
                pos_id: 0,
                cost_per_char: 5000,
            },
        );
        let d = InMemoryDictionary::new(g.grammar_id());
        let (d, g): (Arc<dyn Dictionary>, Arc<dyn Grammar>) = (Arc::new(d), Arc::new(g));
        let converter = Arc::new(Converter::builder(d, g).build().unwrap());
        let conv = converter.convert("あ", &Context::new());
        SegEntry::new(crate::mock_seam::MockSeam::new(converter).segment(conv))
    }
}
