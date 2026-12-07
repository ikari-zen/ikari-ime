//! `inbox/status.json` と `inbox/rejected/` の型・読み書き（ADR 0058 §8.3）。
//!
//! エンジンが結果（取り込んだ・同じ版・拒んだ、その理由、日時）を書き、
//! 設定アプリ（`#256`）はそれを読んで表示する。

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::ResourceError;
use crate::journal::write_atomic;
use crate::manifest::Created;

pub const STATUS_FILE_NAME: &str = "status.json";
pub const REJECTED_DIR_NAME: &str = "rejected";
pub const REASON_FILE_NAME: &str = "reason.txt";
pub const STATUS_SCHEMA: u32 = 1;
/// `status.json` に残す束の履歴の上限
pub const MAX_STATUS_BUNDLES: usize = 20;

/// 束 1 つの取り込み結果
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BundleOutcome {
    /// 検証に通って入れ替えた
    Installed,
    /// 今入っている版と sha256 がすべて同じ（何もしないで束を片付けた）
    Same,
    /// 検証や試しの変換に落ちて拒んだ（`rejected/` へ移動）
    Rejected,
}

/// 束 1 つ分の記録
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleStatus {
    pub bundle: String,
    pub outcome: BundleOutcome,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub components: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub updated_at: Created,
}

/// `inbox/status.json` の全体
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxStatus {
    pub schema: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<Created>,
    /// 現在処理中の束の名前（あれば）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<String>,
    /// 古い journal が壊れて復旧できなかった等、見回り全体のエラー（あれば）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// 新しい順の履歴
    #[serde(default)]
    pub bundles: Vec<BundleStatus>,
}

impl Default for InboxStatus {
    fn default() -> Self {
        Self {
            schema: STATUS_SCHEMA,
            updated_at: None,
            active: None,
            error: None,
            bundles: Vec::new(),
        }
    }
}

impl InboxStatus {
    pub fn path_in(inbox: &Path) -> std::path::PathBuf {
        inbox.join(STATUS_FILE_NAME)
    }

    /// `inbox/status.json` を読む。無ければ空の `InboxStatus`。壊れている・知らない版ならエラー
    pub fn read(inbox: &Path) -> Result<Self, ResourceError> {
        let path = Self::path_in(inbox);
        let text = match crate::manifest::read_limited(&path) {
            Ok(t) => t,
            Err(ResourceError::ManifestMissing) => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        let value: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| ResourceError::ManifestMalformed(format!("status: {e}")))?;
        let schema = value
            .get("schema")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| {
                ResourceError::ManifestMalformed("status: schema がありません".into())
            })?;
        if schema != u64::from(STATUS_SCHEMA) {
            return Err(ResourceError::UnknownSchema {
                found: schema,
                supported: STATUS_SCHEMA,
            });
        }
        serde_json::from_value(value)
            .map_err(|e| ResourceError::ManifestMalformed(format!("status: {e}")))
    }

    /// 一時ファイル経由で原子的に書く
    pub fn write(&self, inbox: &Path) -> Result<(), ResourceError> {
        let json = serde_json::to_vec_pretty(self)
            .map_err(|e| ResourceError::ManifestMalformed(format!("status: {e}")))?;
        write_atomic(&Self::path_in(inbox), &json)
    }

    /// 先頭に結果を追加し、件数上限を超えた古い項目を削る
    pub fn record(&mut self, entry: BundleStatus, max_entries: usize) {
        self.updated_at = Some(entry.updated_at.clone());
        self.bundles.insert(0, entry);
        if self.bundles.len() > max_entries {
            self.bundles.truncate(max_entries);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(s: &str) -> Created {
        Created::parse(s).unwrap()
    }

    #[test]
    fn missing_status_returns_default_and_roundtrips() {
        let dir = tempfile::tempdir().unwrap();
        let mut status = InboxStatus::read(dir.path()).unwrap();
        assert_eq!(status, InboxStatus::default());

        status.active = Some("bundle-1".into());
        status.write(dir.path()).unwrap();
        assert_eq!(InboxStatus::read(dir.path()).unwrap(), status);

        status.active = None;
        status.record(
            BundleStatus {
                bundle: "bundle-1".into(),
                outcome: BundleOutcome::Installed,
                components: vec!["dict".into(), "postal".into()],
                reason: None,
                updated_at: ts("2026-11-29T00:00:00Z"),
            },
            MAX_STATUS_BUNDLES,
        );
        status.write(dir.path()).unwrap();
        let loaded = InboxStatus::read(dir.path()).unwrap();
        assert_eq!(loaded, status);
        assert_eq!(loaded.bundles.len(), 1);
        assert_eq!(loaded.bundles[0].outcome, BundleOutcome::Installed);
    }

    #[test]
    fn record_truncates_to_max_entries_keeping_newest_first() {
        let mut status = InboxStatus::default();
        for i in 0..5 {
            status.record(
                BundleStatus {
                    bundle: format!("b-{i}"),
                    outcome: BundleOutcome::Same,
                    components: vec![],
                    reason: None,
                    updated_at: ts(&format!("2026-11-29T00:00:0{i}Z")),
                },
                3,
            );
        }
        let names: Vec<_> = status.bundles.iter().map(|b| b.bundle.as_str()).collect();
        assert_eq!(names, ["b-4", "b-3", "b-2"]);
    }

    #[test]
    fn corrupt_or_unknown_schema_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(InboxStatus::path_in(dir.path()), "{").unwrap();
        assert!(matches!(
            InboxStatus::read(dir.path()),
            Err(ResourceError::ManifestMalformed(_))
        ));
        std::fs::write(
            InboxStatus::path_in(dir.path()),
            r#"{"schema":99,"bundles":[]}"#,
        )
        .unwrap();
        assert!(matches!(
            InboxStatus::read(dir.path()),
            Err(ResourceError::UnknownSchema { found: 99, .. })
        ));
    }
}
