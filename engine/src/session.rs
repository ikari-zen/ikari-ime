//! セッション（開始、終了、確定履歴、左文脈の組み立て）。

use ikari_core::{CarryParams, FieldLeft, LeftSources, compose_left};

use super::*;

pub(crate) struct Session {
    pub(crate) secure: bool,
    /// ログの `app=` に書く語（`diag::app_word` で確かめ済みの Bundle ID、`invalid`、`none`。メモリにだけ持つ。
    /// ADR 0034 §9-1 の 2026-10-30 の改め）。secure では None（NFR-18）
    pub(crate) app: Option<String>,
    pub(crate) history: Vec<ikari_core::Commit>,
    pub(crate) last_used: Instant,
    /// `EndSession` を受けた時刻。Some の間は休止中で、要求には答えず、同じ ID の `BeginSession` で再開する（D1）
    pub(crate) paused_at: Option<Instant>,
}

fn history_chars(history: &[ikari_core::Commit]) -> usize {
    history.iter().map(|c| c.surface.chars().count()).sum()
}

impl Inner {
    /// `HelloReply` の辞書の出どころと日付。`open` で開いていないエンジンは「分からない」（UNSPECIFIED、空）
    fn hello_dict_source(&self) -> (pb::DictSource, String) {
        let (Some(status), Some(locations)) = (self.data_status, self.locations.as_ref()) else {
            return (pb::DictSource::Unspecified, String::new());
        };
        let location = match status.dict {
            LocationKind::User => Some(locations.user()),
            LocationKind::Bundled => locations.bundled(),
        };
        let date = location
            .and_then(|l| crate::data_location::build_date_in(&l.dict_dir()))
            .unwrap_or_default();
        let source = match status.dict {
            LocationKind::User => pb::DictSource::User,
            LocationKind::Bundled => pb::DictSource::Bundled,
        };
        (source, date)
    }

    pub(crate) fn hello(&self) -> envelope::Body {
        self.ensure_warm();
        let (dict_source, dict_date) = self.hello_dict_source();
        envelope::Body::HelloReply(pb::HelloReply {
            engine_version: env!("CARGO_PKG_VERSION").to_owned(),
            dict_label: self.stack().meta.dict_label.clone(),
            lm: self.lm_state() as i32,
            learning_quarantined: self.learning_quarantined.swap(false, Ordering::AcqRel),
            lm_device: convert::proto_device(self.lm_device()) as i32,
            lm_cage: crate::lm_cage::hello_lm_cage(&self.lm_cage) as i32,
            dict_source: dict_source as i32,
            dict_date,
            // 設定値（`engine.lm_compute`）。子の報せではない（ADR 0089 §8.2 の 2）
            lm_requested_device: convert::proto_requested(self.lm_requested_compute()) as i32,
            lm_failure: self.lm_failure() as i32,
            lm_form: self.lm_form() as i32,
            lm_form_fallback: self.lm_form_fallback() as i32,
            // `lm.rs` の値（子の監督から）に、置く・消すの様子を重ねる
            core_ai: self.core_ai_overlay(self.core_ai_state()) as i32,
            lm_arch: self.lm_arch(),
            core_ai_failure: self.core_ai.failure() as i32,
            core_ai_cache_kept: self.lm_cage.notes().cache_kept(),
        })
    }

    pub(crate) fn begin_session(
        &self,
        conn: ConnectionId,
        b: pb::BeginSession,
    ) -> Result<envelope::Body, Fail> {
        let key = SessionKey::new(conn, b.session_id);
        // client_bundle_id そのものは保存しない（アプリごとのプロファイルは将来の候補）。ログの `app=` に
        // 書く語（文字の種類と長さを確かめたもの。secure では None）だけを、メモリ上のセッションに持つ。
        // 書く行は `begin_session` と `convert`（ADR 0034 §7・§9-1。2026-10-25、2026-10-30 の改め）
        let mut sessions = lock_mutex(&self.sessions);
        if !sessions.contains_key(&key) && sessions.len() >= SESSION_LIMIT {
            let oldest = sessions
                .iter()
                .min_by_key(|(_, s)| s.last_used)
                .map(|(id, _)| *id);
            if let Some(id) = oldest {
                sessions.remove(&id);
                drop(sessions);
                self.drop_session_state(id);
                sessions = lock_mutex(&self.sessions);
            }
        }
        let now = Instant::now();
        let app = diag::session_app(&b);
        let secure_changed = sessions.get(&key).is_some_and(|s| s.secure != b.secure);
        match sessions.get_mut(&key) {
            // 同じ ID で secure が同じなら、履歴を残して再開する（D1）
            Some(s) if s.secure == b.secure => {
                s.app = app;
                s.paused_at = None;
                s.last_used = now;
            }
            // secure が変わったら履歴をつながない（パスワード欄の前後）
            _ => {
                sessions.insert(
                    key,
                    Session {
                        secure: b.secure,
                        app,
                        history: Vec::new(),
                        last_used: now,
                        paused_at: None,
                    },
                );
            }
        }
        drop(sessions);
        // 変換の表と先行計算もつながない（`sessions` を持ったまま表の錠を取らない。`dispatch` と順が逆になる）
        if secure_changed {
            self.drop_session_state(key);
        }
        Ok(envelope::Body::Ack(pb::Ack {}))
    }

    pub(crate) fn end_session(&self, conn: ConnectionId, e: pb::EndSession) -> envelope::Body {
        let key = SessionKey::new(conn, e.session_id);
        // セッションは消さず休止にする。履歴は `paused_session_ttl` のあいだ残る（D1）
        if let Some(s) = lock_mutex(&self.sessions).get_mut(&key) {
            let now = Instant::now();
            s.paused_at = Some(now);
            s.last_used = now;
        }
        self.drop_session_state(key);
        // 書くのは見回りのスレッド（同じ接続の次の要求を、ファイルの書き込みで待たせない）
        self.request_save();
        envelope::Body::Ack(pb::Ack {})
    }

    /// 接続が切れた。その接続のセッション（休止中も）と状態をすべて捨てる（休止にしない。ADR 0064 D2）。
    /// 保存はしない（`Engine` が先に落ちていても呼ばれる。`connection.rs` の順序の注記）。
    /// 動いている間だけ、`disconnect conn=N` を 1 行書く（止まったあとはログも閉じている）
    pub(crate) fn drop_connection(&self, conn: ConnectionId) {
        if !self.is_stopped() {
            self.note_connection("disconnect", conn);
        }
        let keys: Vec<SessionKey> = {
            let mut sessions = lock_mutex(&self.sessions);
            let keys: Vec<SessionKey> = sessions
                .keys()
                .filter(|k| k.conn == conn)
                .copied()
                .collect();
            for key in &keys {
                sessions.remove(key);
            }
            keys
        };
        for key in keys {
            self.drop_session_state(key);
        }
    }

    pub(crate) fn drop_session_state(&self, session: SessionKey) {
        self.drop_prefetch(session);
        self.lookahead.forget_session(session);
        lock_mutex(&self.ctx_trace).remove_session(session);
        lock_mutex(&self.conversions).remove_session(session);
    }

    /// `convert` の行に足す `app=<語>`。secure、セッションがなければ None
    pub(crate) fn app_note(&self, id: SessionKey) -> Option<String> {
        lock_mutex(&self.sessions)
            .get(&id)
            .and_then(|s| s.app.as_ref().map(|a| format!("app={a}")))
    }

    /// そのセッションが secure か（知らないセッションは false）
    pub(crate) fn session_is_secure(&self, conn: ConnectionId, session_id: u64) -> bool {
        lock_mutex(&self.sessions)
            .get(&SessionKey::new(conn, session_id))
            .is_some_and(|s| s.secure)
    }

    /// 休止していない secure のセッションがあるか（あれば、要求と関係のない行も書かないため。NFR-18）
    pub(crate) fn has_active_secure_session(&self) -> bool {
        lock_mutex(&self.sessions)
            .values()
            .any(|s| s.secure && s.paused_at.is_none())
    }

    /// (secure, 確定履歴)。セッションがなければ `UNKNOWN_SESSION`。
    pub(crate) fn session_info(
        &self,
        id: SessionKey,
    ) -> Result<(bool, Vec<ikari_core::Commit>), Fail> {
        let mut sessions = lock_mutex(&self.sessions);
        let session = sessions
            .get_mut(&id)
            .filter(|s| s.paused_at.is_none())
            .ok_or(UNKNOWN_SESSION)?;
        session.last_used = Instant::now();
        Ok((session.secure, session.history.clone()))
    }

    pub(crate) fn push_history(&self, session: SessionKey, reading: String, surface: String) {
        let limits = self.limits();
        let mut sessions = lock_mutex(&self.sessions);
        let Some(s) = sessions
            .get_mut(&session)
            .filter(|s| !s.secure && s.paused_at.is_none())
        else {
            return;
        };
        s.history.push(ikari_core::Commit { reading, surface });
        // 表記の合計が上限を超えたら古い方から捨てる（最後の 1 件は残す。D4）
        let mut total = history_chars(&s.history);
        let mut drop_count = 0;
        while total > limits.history_max_chars && drop_count + 1 < s.history.len() {
            total -= s.history[drop_count].surface.chars().count();
            drop_count += 1;
        }
        s.history.drain(..drop_count);
        drop(sessions);
        self.drop_prefetch(session);
    }

    /// 先行計算とキューを捨てる。左文脈が確定履歴に依るので、確定の前に作った計算を確定のあとに
    /// 使わない（ADR 0049 K6、§5）。文節の先読みは触らない
    fn drop_prefetch(&self, session: SessionKey) {
        if let Some(entry) = self.queue.forget_session(session) {
            entry.abandon();
        }
        lock_mutex(&self.cache).remove_session(session);
    }

    /// 休止から `paused_session_ttl` たったセッションを捨てる（見回りから）
    pub(crate) fn expire_context(&self, now: Instant) {
        let limits = self.limits();
        let expired: Vec<SessionKey> = {
            let mut sessions = lock_mutex(&self.sessions);
            let ids: Vec<SessionKey> = sessions
                .iter()
                .filter(|(_, s)| {
                    s.paused_at.is_some_and(|at| {
                        now.saturating_duration_since(at) >= limits.paused_session_ttl
                    })
                })
                .map(|(id, _)| *id)
                .collect();
            for id in &ids {
                sessions.remove(id);
            }
            ids
        };
        for id in expired {
            self.drop_session_state(id);
        }
    }

    /// 変換の文脈を作る（`build_context` に、今効いている `carry` の値を渡す）
    pub(crate) fn context_for(
        &self,
        stack: &Stack,
        secure: bool,
        history: Vec<ikari_core::Commit>,
        surrounding: Option<&pb::SurroundingText>,
    ) -> Context {
        Self::build_context(stack, secure, history, surrounding, &self.limits().carry)
    }

    /// 変換の文脈を作る。secure は何も入れない。左文脈は `compose_left`（ADR 0046）で、周辺テキストと
    /// 同じセッションの確定履歴から組み立てる。ほかのアプリ（ほかのセッション）の確定は入れない
    pub(crate) fn build_context(
        stack: &Stack,
        secure: bool,
        history: Vec<ikari_core::Commit>,
        surrounding: Option<&pb::SurroundingText>,
        carry: &CarryParams,
    ) -> Context {
        if secure {
            return Context::new().with_secure(true);
        }
        let mut ctx = Context::new().with_profile(stack.profile.clone());
        let joined: String = history.iter().map(|c| c.surface.as_str()).collect();
        let field = match surrounding.filter(|s| s.available) {
            Some(s) => {
                ctx.right_text = head_chars(&s.right, MAX_CONTEXT_CHARS).to_owned();
                FieldLeft::Available(tail_chars(&s.left, MAX_CONTEXT_CHARS))
            }
            None => FieldLeft::Unavailable,
        };
        let src = LeftSources {
            field,
            history: &joined,
        };
        let composed = compose_left(&src, carry, MAX_CONTEXT_CHARS);
        ctx.left_text = composed.text;
        ctx.with_left_carried_chars(composed.carried_chars)
            .with_history(history)
    }
}
