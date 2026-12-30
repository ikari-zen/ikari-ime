//! Core ML と Core AI の読み手が共に使う、OS に依らない部分: 裏で読む段の受け口と、1 回の採点の前後。

use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use crate::api::{CallReport, NotReady, ScoreError, Scored};
use crate::build::{BuildError, Built, Encoder, build};
use crate::feeds::FeedError;
use crate::packed::{self, Packed};
use crate::spec::{self, Stage};

/// 裏で読んでいる段の受け口。どの呼び出しも待たない（`wait` を除く）。Core ML なしで試験できるように型を分ける。
pub(crate) struct Pending<T> {
    rx: Option<Receiver<(&'static str, Result<T, String>)>>,
    /// まだ届いていない段（読む順）
    waiting: Vec<&'static str>,
    pub(crate) failed: Vec<(&'static str, String)>,
}

impl<T> Pending<T> {
    pub(crate) fn none() -> Self {
        Self {
            rx: None,
            waiting: Vec::new(),
            failed: Vec::new(),
        }
    }

    pub(crate) fn new(
        rx: Receiver<(&'static str, Result<T, String>)>,
        waiting: Vec<&'static str>,
    ) -> Self {
        Self {
            rx: Some(rx),
            waiting,
            failed: Vec::new(),
        }
    }

    /// 届いた分を `done` に渡す。`block` なら全部の段が届くまで待つ。
    pub(crate) fn receive(&mut self, block: bool, mut done: impl FnMut(T)) {
        while let Some(rx) = &self.rx {
            if self.waiting.is_empty() {
                self.rx = None;
                break;
            }
            let msg = if block {
                rx.recv().map_err(|_| TryRecvError::Disconnected)
            } else {
                rx.try_recv()
            };
            match msg {
                Ok((name, r)) => {
                    self.waiting.retain(|w| *w != name);
                    match r {
                        Ok(t) => done(t),
                        Err(m) => self.failed.push((name, m)),
                    }
                }
                Err(TryRecvError::Empty) => break,
                // 読み込みのスレッドが panic などで止まった
                Err(TryRecvError::Disconnected) => {
                    for name in self.waiting.drain(..) {
                        self.failed.push((name, "load thread stopped".to_string()));
                    }
                    self.rx = None;
                }
            }
        }
    }

    /// まだ使えない段の理由。
    pub(crate) fn not_ready(&self, name: &str) -> NotReady {
        if self.waiting.contains(&name) {
            NotReady::Loading
        } else if let Some((_, m)) = self.failed.iter().find(|(n, _)| *n == name) {
            NotReady::Failed(m.clone())
        } else {
            NotReady::NotRequested
        }
    }
}

/// 点に有限でない値があるか。
pub(crate) fn all_finite(s: &[f32]) -> bool {
    s.iter().all(|x| x.is_finite())
}

/// 候補の数と中身を見る。候補が無ければ `Ok(Some(空の結果))`
pub(crate) fn check_cands(cands: &[&str]) -> Result<Option<Scored>, ScoreError> {
    let n = cands.len();
    if n == 0 {
        return Ok(Some(Scored {
            scores: Vec::new(),
            report: CallReport {
                stage: "",
                n: 0,
                shared_tokens: 0,
                longest_cand_tokens: 0,
                truncated: 0,
                left_dropped: 0,
                phases: [Duration::ZERO; 4],
            },
        }));
    }
    if n > spec::K {
        return Err(ScoreError::Input(format!(
            "{n} candidates exceed {}",
            spec::K
        )));
    }
    if cands.iter().any(|c| c.is_empty()) {
        return Err(ScoreError::Input("empty candidate".into()));
    }
    Ok(None)
}

/// 入力を組み、使う段を決める
pub(crate) fn build_call<E: Encoder + ?Sized>(
    left: &str,
    reading: &str,
    cands: &[&str],
    enc: &E,
    stages: &[Stage],
) -> Result<(Built, Stage), ScoreError> {
    let b = build(left, reading, cands, enc, stages).map_err(|e| match e {
        BuildError::Encode(e) => ScoreError::Input(format!("encode: {e}")),
        BuildError::Input(m) => ScoreError::Input(m),
    })?;
    if let Some(r) = b.fallback {
        return Err(ScoreError::Fallback(r));
    }
    let st = b
        .stage
        .ok_or_else(|| ScoreError::Input("no stage from build".into()))?;
    Ok((b, st))
}

/// 組ごとに `predict`（組の番号と列を受け、トークンごとの点を返す）を呼び、候補の順に点を並べる。時間は全部の呼び出しの
/// 合計。どの呼び出しの前にも `cancelled` を見て、立っていれば残りを呼ばない（途中までの点は返さない）
pub(crate) fn run_packed(
    b: &Built,
    groups: &[packed::Group],
    cancelled: &dyn Fn() -> bool,
    mut predict: impl FnMut(usize, &Packed) -> Result<(Vec<f32>, [Duration; 3]), ScoreError>,
) -> Result<(Vec<f32>, [Duration; 3]), ScoreError> {
    let feed = |e: FeedError| ScoreError::Input(format!("packed: {e}"));
    let mut scores = Vec::with_capacity(b.cands.len());
    let mut times = [Duration::ZERO; 3];
    for (i, g) in groups.iter().enumerate() {
        if cancelled() {
            return Err(ScoreError::Cancelled);
        }
        let t = Instant::now();
        let row = Packed::new(b, g).map_err(feed)?;
        times[0] += t.elapsed();
        let (tokens, spent) = predict(i, &row)?;
        for (total, d) in times.iter_mut().zip(spent) {
            *total += d;
        }
        scores.extend(row.means(&tokens).map_err(feed)?);
    }
    Ok((scores, times))
}

/// 点が全部有限なら、記録を付けて返す
pub(crate) fn finish(
    b: &Built,
    stage: &'static str,
    scores: Vec<f32>,
    phases: [Duration; 4],
) -> Result<Scored, ScoreError> {
    if !all_finite(&scores) {
        return Err(ScoreError::NonFinite {
            function: stage.to_string(),
        });
    }
    Ok(Scored {
        report: CallReport {
            stage,
            n: scores.len(),
            shared_tokens: b.p(),
            longest_cand_tokens: b.cand_tokens.iter().copied().max().unwrap_or(0),
            truncated: b.truncated.iter().filter(|t| **t).count(),
            left_dropped: b.left_dropped,
            phases,
        },
        scores,
    })
}
