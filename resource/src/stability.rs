//! 束がコピーを終えて揃ったかの見極め（ADR 0058 §4.3）。
//!
//! Finder や USB からのコピーは、ファイルの順番やサイズ確保（`ditto --nocache` で先にサイズを確保する等）が
//! 保証されないため、2 回の見回り（2 秒以上あけて）で直下の全エントリの大きさと mtime が変わらないことを確かめてから
//! 検証と取り込みに進む。

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use crate::manifest::check_file_name;
use crate::stage::PARTIAL_SUFFIX;
use crate::status::{REJECTED_DIR_NAME, STATUS_FILE_NAME};

/// 束の中身が変わっていないと見なすまでの待ち時間（ADR 0058 §4.3: 2 秒以上）
pub const STABILITY_WINDOW: Duration = Duration::from_secs(2);

/// ディレクトリ直下の 1 エントリの状態（リンクは辿らない）
#[derive(Debug, Clone, PartialEq, Eq)]
struct EntryStamp {
    name: OsString,
    len: u64,
    modified: Option<SystemTime>,
    is_file: bool,
    is_symlink: bool,
}

/// 束 1 つの状態のスナップショット
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleSnapshot {
    entries: Vec<EntryStamp>,
}

impl BundleSnapshot {
    /// `dir` の直下を `symlink_metadata` で記録する。空なら `is_empty()` が真。
    pub fn capture(dir: &Path) -> Option<Self> {
        let rd = fs::read_dir(dir).ok()?;
        let mut entries = Vec::new();
        for item in rd {
            let item = item.ok()?;
            let meta = fs::symlink_metadata(item.path()).ok()?;
            let ft = meta.file_type();
            entries.push(EntryStamp {
                name: item.file_name(),
                len: meta.len(),
                modified: meta.modified().ok(),
                is_file: ft.is_file(),
                is_symlink: ft.is_symlink(),
            });
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Some(Self { entries })
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// `inbox/` の名前が取り込み対象の束の候補か（`.partial`、`.` 始まり、`rejected`、`status.json`、
/// 安全でない名前を弾く）
pub fn is_candidate_bundle_name(name: &str) -> bool {
    !name.starts_with('.')
        && !name.ends_with(PARTIAL_SUFFIX)
        && name != REJECTED_DIR_NAME
        && name != STATUS_FILE_NAME
        && check_file_name(name).is_ok()
}

/// 見回りごとのスナップショットを覚え、`stability_window` 以上変化のない束を返す。
#[derive(Debug)]
pub struct StabilityTracker {
    window: Duration,
    seen: HashMap<String, (BundleSnapshot, Instant)>,
}

impl Default for StabilityTracker {
    fn default() -> Self {
        Self::new(STABILITY_WINDOW)
    }
}

impl StabilityTracker {
    pub fn new(window: Duration) -> Self {
        Self {
            window,
            seen: HashMap::new(),
        }
    }

    /// `inbox` を走査し、`window` 以上サイズと mtime が変わっていない非空の束のディレクトリ名を返す。
    /// まだ出現したばかりの束・空のフォルダ・変化した束は記録を更新して今回は返さない。
    pub fn poll(&mut self, inbox: &Path, now: Instant) -> Vec<String> {
        let Ok(rd) = fs::read_dir(inbox) else {
            self.seen.clear();
            return Vec::new();
        };
        let mut present = HashSet::new();
        let mut candidates = Vec::new();
        for entry in rd.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if !is_candidate_bundle_name(&name) {
                continue;
            }
            let path = entry.path();
            // リンクは辿らない（リンクなら候補から外すのではなく、即座に検証側へ渡すか無害に拒む）
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if !meta.file_type().is_dir() {
                continue;
            }
            present.insert(name.clone());
            candidates.push((name, path));
        }
        self.seen.retain(|name, _| present.contains(name));
        candidates.sort_by(|a, b| a.0.cmp(&b.0));

        let mut ready = Vec::new();
        for (name, path) in candidates {
            let Some(snap) = BundleSnapshot::capture(&path) else {
                self.seen.remove(&name);
                continue;
            };
            if snap.is_empty() {
                // 空のフォルダはまだファイルを置いている途中かもしれないので覚えない
                self.seen.remove(&name);
                continue;
            }
            match self.seen.get(&name) {
                Some((prev, since)) if *prev == snap => {
                    if now.saturating_duration_since(*since) >= self.window {
                        ready.push(name);
                    }
                }
                _ => {
                    self.seen.insert(name, (snap, now));
                }
            }
        }
        ready
    }

    /// 処理が終わった・取り除いた束の記憶を消す
    pub fn forget(&mut self, name: &str) {
        self.seen.remove(name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracker_waits_for_stability_window_and_resets_on_change() {
        let dir = tempfile::tempdir().unwrap();
        let inbox = dir.path();
        let bundle = inbox.join("b1");
        fs::create_dir_all(&bundle).unwrap();
        fs::create_dir_all(inbox.join("b2.partial")).unwrap();
        fs::create_dir_all(inbox.join(REJECTED_DIR_NAME)).unwrap();
        fs::create_dir_all(inbox.join("empty")).unwrap();

        let mut tracker = StabilityTracker::new(Duration::from_secs(2));
        let t0 = Instant::now();
        // 空のままでは待たない
        assert!(tracker.poll(inbox, t0).is_empty());

        // ファイルを置いた直後は準備未完了
        fs::write(bundle.join("a.bin"), b"hello").unwrap();
        assert!(tracker.poll(inbox, t0).is_empty());

        // 1 秒後はまだ早い
        assert!(tracker.poll(inbox, t0 + Duration::from_secs(1)).is_empty());

        // 中身が変わったらタイマーがリセットされる
        fs::write(bundle.join("a.bin"), b"hello world").unwrap();
        assert!(tracker.poll(inbox, t0 + Duration::from_secs(2)).is_empty());

        // さらに 1 秒ではまだ 1 秒しか経っていない
        assert!(tracker.poll(inbox, t0 + Duration::from_secs(3)).is_empty());

        // 2 秒以上変わらなければ ready
        assert_eq!(
            tracker.poll(inbox, t0 + Duration::from_secs(4)),
            vec!["b1".to_owned()]
        );

        tracker.forget("b1");
        fs::remove_dir_all(&bundle).unwrap();
        assert!(tracker.poll(inbox, t0 + Duration::from_secs(5)).is_empty());
    }

    #[test]
    fn ignores_partials_hidden_rejected_and_status() {
        assert!(!is_candidate_bundle_name(".DS_Store"));
        assert!(!is_candidate_bundle_name(".journal.json"));
        assert!(!is_candidate_bundle_name("foo.partial"));
        assert!(!is_candidate_bundle_name("rejected"));
        assert!(!is_candidate_bundle_name("status.json"));
        assert!(!is_candidate_bundle_name("CON"));
        assert!(is_candidate_bundle_name("ikari-resources-20261129"));
    }
}
