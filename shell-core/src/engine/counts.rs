//! エンジンとの通信の事象の数（ADR 0034 §4.2 の `sh_engine`。移行の前の Swift の `DiagEngineCounts`）。
//! メモリ上の整数だけ。キーは engine の許可リスト（`engine/src/diag_schema.rs`）に合わせる。

use std::time::Duration;

use crate::types::EngineError;
use ikari_proto::v1;

/// `DiagEvent.kind`
pub const KIND: &str = "sh_engine";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EngineCounts {
    /// 返事が時間内に来なかった
    pub timeout: i64,
    /// 相手のプロセスが落ちた（接続は有効なまま）
    pub interrupted: i64,
    /// 接続が無効になった
    pub invalidated: i64,
    /// 変換が失敗して、殻がエンジンなしの候補で補った
    pub fallback_convs: i64,
    /// 連続して落ちて、エンジンを呼ばずに休み始めた
    pub breaker_open: i64,
    /// 接続を作り直した
    pub reconnect: i64,
    /// 落ちたあとに、`Hello` とセッションを送り直した
    pub resync: i64,
    /// `fallback_convs` の理由の内訳（#808）。`timeout` は殻が待ちの上限であきらめた
    pub fallback_timeout: i64,
    /// 連続して落ちた・固まったので休んでいる間で、エンジンを呼ばずにあきらめた
    pub fallback_suspended: i64,
    /// 休止ではなく、つながらなかった（落ちた、再起動中、接続できない）
    pub fallback_unavailable: i64,
    /// 返事が壊れている、または候補の数や長さが範囲外
    pub fallback_invalid: i64,
    /// エンジンが誤りを返した
    pub fallback_error: i64,
    /// 前回から今回までの、あきらめた変換のうち最大の待ちの上限（ms。`convert_timeout` の値）
    pub fallback_wait_ms: i64,
}

/// 休止（`breaker`）の出入りの種類。`sh_suspend` の `phase` の語
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuspendPhase {
    Enter,
    Exit,
}

impl SuspendPhase {
    fn word(self) -> &'static str {
        match self {
            Self::Enter => "enter",
            Self::Exit => "exit",
        }
    }
}

/// 休止に入った・出た事象（#808）。時計の値で持ち、送るときに「何 ms 前か」にする
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SuspendEvent {
    pub phase: SuspendPhase,
    pub at: Duration,
}

/// `DiagEvent.kind`（休止の出入り）
pub const SUSPEND_KIND: &str = "sh_suspend";
/// 持っておく休止の事象の数の上限（送れないまま溜めない）
pub const SUSPEND_EVENTS_MAX: usize = 8;

impl SuspendEvent {
    /// `ago_ms` は、この行の時刻（エンジンが書く時刻）から引くと事象の時刻になる
    pub fn event(&self, session_id: u64, now: Duration) -> v1::DiagEvent {
        let ago_ms = i64::try_from(now.saturating_sub(self.at).as_millis()).unwrap_or(i64::MAX);
        v1::DiagEvent {
            session_id,
            kind: SUSPEND_KIND.to_owned(),
            nums: vec![v1::DiagNum {
                key: "ago_ms".to_owned(),
                value: ago_ms,
            }],
            tags: vec![v1::DiagTag {
                key: "phase".to_owned(),
                value: self.phase.word().to_owned(),
            }],
        }
    }
}

impl EngineCounts {
    /// あきらめた変換 1 回を、理由ごとに数える。`休止中だったか` は呼び出しの前に決める
    /// （呼び出しの途中で休止に入っても、その変換は休止のせいではない）。`wait` は殻が待つはずだった上限
    pub fn note_fallback(&mut self, error: EngineError, was_suspended: bool, wait: Duration) {
        self.fallback_convs += 1;
        match error {
            EngineError::Timeout => self.fallback_timeout += 1,
            EngineError::Unavailable if was_suspended => self.fallback_suspended += 1,
            EngineError::Unavailable => self.fallback_unavailable += 1,
            EngineError::InvalidReply => self.fallback_invalid += 1,
            EngineError::Engine(_) => self.fallback_error += 1,
        }
        let wait_ms = i64::try_from(wait.as_millis()).unwrap_or(i64::MAX);
        self.fallback_wait_ms = self.fallback_wait_ms.max(wait_ms);
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// 送った分を引く（送っている間に増えた分は残す）
    pub fn subtract(&mut self, sent: &Self) {
        self.timeout -= sent.timeout;
        self.interrupted -= sent.interrupted;
        self.invalidated -= sent.invalidated;
        self.fallback_convs -= sent.fallback_convs;
        self.breaker_open -= sent.breaker_open;
        self.reconnect -= sent.reconnect;
        self.resync -= sent.resync;
        self.fallback_timeout -= sent.fallback_timeout;
        self.fallback_suspended -= sent.fallback_suspended;
        self.fallback_unavailable -= sent.fallback_unavailable;
        self.fallback_invalid -= sent.fallback_invalid;
        self.fallback_error -= sent.fallback_error;
        // 最大は引けない。送った値以下なら送り済み、送っている間に増えた大きい値だけ残す
        if self.fallback_wait_ms <= sent.fallback_wait_ms {
            self.fallback_wait_ms = 0;
        }
    }

    /// 0 でないキーだけを、キーの昇順で数として持つ
    pub fn event(&self, session_id: u64) -> v1::DiagEvent {
        let all = [
            ("breaker_open", self.breaker_open),
            ("fallback_convs", self.fallback_convs),
            ("interrupted", self.interrupted),
            ("invalidated", self.invalidated),
            ("reconnect", self.reconnect),
            ("resync", self.resync),
            ("timeout", self.timeout),
        ];
        // #808 で足した列。既存の並びは変えず、末尾に置く（読む側の列の位置を変えない）
        let added = [
            ("fallback_timeout", self.fallback_timeout),
            ("fallback_suspended", self.fallback_suspended),
            ("fallback_unavailable", self.fallback_unavailable),
            ("fallback_invalid", self.fallback_invalid),
            ("fallback_error", self.fallback_error),
            ("fallback_wait_ms", self.fallback_wait_ms),
        ];
        v1::DiagEvent {
            session_id,
            kind: KIND.to_owned(),
            nums: all
                .into_iter()
                .chain(added)
                .filter(|(_, value)| *value != 0)
                .map(|(key, value)| v1::DiagNum {
                    key: key.to_owned(),
                    value,
                })
                .collect(),
            tags: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_non_zero_keys_are_sent_in_key_order() {
        let counts = EngineCounts {
            timeout: 1,
            fallback_convs: 2,
            ..Default::default()
        };
        let event = counts.event(3);
        assert_eq!(event.kind, KIND);
        assert_eq!(event.session_id, 3);
        let keys: Vec<_> = event
            .nums
            .iter()
            .map(|n| (n.key.as_str(), n.value))
            .collect();
        assert_eq!(keys, vec![("fallback_convs", 2), ("timeout", 1)]);
        assert!(event.tags.is_empty());
    }

    #[test]
    fn subtract_keeps_what_was_added_while_sending() {
        let sent = EngineCounts {
            timeout: 1,
            ..Default::default()
        };
        let mut now = EngineCounts {
            timeout: 2,
            resync: 1,
            ..Default::default()
        };
        now.subtract(&sent);
        assert_eq!(
            now,
            EngineCounts {
                timeout: 1,
                resync: 1,
                ..Default::default()
            }
        );
        assert!(!now.is_empty());
    }
}
