//! `inbox/` からのオフラインリソース導入・更新・復旧（ADR 0058）。
//!
//! - 起動時: 未完了の journal（`inbox/.journal.json`）を復旧し、利用できる辞書がどこにも無く
//!   `inbox/` に辞書の束があるときだけ、その場で取り込む（初めての導入）。
//! - 見回り（`ikari-janitor`）: `inbox/` の束が 2 秒以上変化しないことを確認してから、
//!   裏のスレッド（`ikari-inbox`、同時に 1 つ）で検証・試しの組み立てと変換・journal つき原子的入れ替えを行う。
//! - 結果は `inbox/status.json` に書き、失敗した束は `inbox/rejected/<束>-<日時>/` に移して `reason.txt` を置く。
//! - ログ（`engine.log`）には固定の語だけを書く（束の名前やパス・ユーザーの文字は書かない。NFR-19）。
//!
//! 判断の置き場所: Rust（エンジン）。

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{SystemTime, UNIX_EPOCH};

use ikari_core::user::{UserDir, format_utc};
use ikari_core::{CandidateOrigin, Context, EMOJI_TSV_FILE_NAME, POSTAL_TSV_FILE_NAME};
use ikari_resource::stage::MODEL_COMPONENT;
use ikari_resource::{
    BundleOutcome, BundleStatus, Component, ComponentKind, Created, Freshness, InboxStatus,
    Journal, JournalOp, JournalStage, KNOWN_MODELS, MANIFEST_FILE_NAME, MAX_STATUS_BUNDLES,
    Manifest, ModelList, REASON_FILE_NAME, REJECTED_DIR_NAME, ResourceError, SupportedFormats,
    UserModelEntry, VerifyOptions, check_free_space_with, free_space, is_candidate_bundle_name,
    required_space, sha256_file, verify_bundle,
};
use ikari_stack::{Reuse, Stack, StackOptions, StackPaths, build_stack_with, check_dictionary_set};

use crate::admin::utc_stamp;
use crate::data::{emoji_table_valid, load_emoji_reply, postal_table_valid};
use crate::data_location::{DataLocations, LocationKind};
use crate::model_import::INBOX_DIR_NAME;
use crate::{Inner, MODELS_DIR_NAME, model_select};

/// 入れ替えに使う一時ディレクトリ（`<data_dir>/dict.new`）
pub(crate) const DICT_NEW_DIR_NAME: &str = "dict.new";
/// 前の版の辞書（`<data_dir>/dict.prev`）
pub(crate) const DICT_PREV_DIR_NAME: &str = "dict.prev";
/// `dict/` に書く installed manifest（ADR 0058 §5.1）
pub(crate) const DICT_MANIFEST_FILE_NAME: &str = "MANIFEST.json";
/// プリセットモデルの installed manifest（`models/MANIFEST.json` は自由指定モデル専用のため分ける）
const PRESET_MODEL_MANIFEST_FILE_NAME: &str = ".preset_manifest.json";
const NEW_SUFFIX: &str = ".new";
const PREV_SUFFIX: &str = ".prev";
const MAX_REJECTED_KEPT: usize = 10;
const KIND_INBOX_IMPORT: &str = "inbox_import";
const KIND_INBOX_JOURNAL: &str = "inbox_journal";

const COMPONENT_DICT: &str = "dict";
const COMPONENT_POSTAL: &str = "postal";
const COMPONENT_EMOJI: &str = "emoji";

const TRIAL_READINGS: &[&str] = &["この", "へんかん", "なる"];

/// `open_in` が覚える Stack 組み立ての元（rebuild と `dict.new/` の試しの組み立ての両方で使う）
#[derive(Clone)]
pub(crate) struct StackTemplate {
    pub(crate) paths: StackPaths,
    pub(crate) opts: StackOptions,
    pub(crate) settings: crate::settings::Settings,
}

/// 起動時の取り込み結果（ログ記録用）
pub(crate) struct StartupImportRecord {
    pub(crate) outcome: BundleOutcome,
    pub(crate) components: Vec<String>,
    pub(crate) reason_word: Option<&'static str>,
}

/// `inbox/` を作る（無ければ。リンクなら作らない）
pub(crate) fn ensure_inbox_dir(data_dir: &Path) {
    let inbox = data_dir.join(INBOX_DIR_NAME);
    if fs::symlink_metadata(&inbox).is_ok() {
        return;
    }
    let _ = fs::create_dir_all(&inbox);
}

/// 起動時の未完了 journal 復旧（ADR 0058 §7.2）。
/// 壊れた journal は勝手に捨てず `Err` を返して `status.json` とログに記録できるようにする。
pub(crate) fn recover_journal(data_dir: &Path) -> Result<(), ResourceError> {
    let inbox = data_dir.join(INBOX_DIR_NAME);
    let Some(journal) = Journal::load(&inbox)? else {
        // journal が無ければ、中途半端な dict.new だけ片付ける
        let dict_new = data_dir.join(DICT_NEW_DIR_NAME);
        if fs::symlink_metadata(&dict_new).is_ok() {
            let _ = fs::remove_dir_all(&dict_new);
        }
        return Ok(());
    };
    recover_loaded_journal(data_dir, &inbox, &journal)?;
    Journal::clear(&inbox)?;
    Ok(())
}

fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_dir())
}

fn recover_loaded_journal(
    data_dir: &Path,
    inbox: &Path,
    journal: &Journal,
) -> Result<(), ResourceError> {
    let dict_dir = UserDir::new(data_dir).dict_dir();
    let dict_new = data_dir.join(DICT_NEW_DIR_NAME);
    let dict_prev = data_dir.join(DICT_PREV_DIR_NAME);
    let bundle_dir = journal.bundle.as_deref().map(|b| inbox.join(b));

    match (journal.component.as_str(), journal.op) {
        (COMPONENT_DICT, JournalOp::Install) => match journal.stage {
            JournalStage::Swapping | JournalStage::PrevRemoved => {
                if !dict_dir.exists() && is_real_dir(&dict_new) {
                    fs::rename(&dict_new, &dict_dir).map_err(|e| io_err(&dict_dir, e))?;
                    finish_dict_manifest_from_bundle(&dict_dir, bundle_dir.as_deref());
                    cleanup_empty_or_installed_bundle(bundle_dir.as_deref());
                } else {
                    if let Some(bdir) = bundle_dir.as_deref().filter(|p| is_real_dir(p)) {
                        restore_bundle_files_from_dir(&dict_new, bdir);
                    }
                    let _ = remove_dir_if_exists(&dict_new);
                }
            }
            JournalStage::CurrentMovedToPrev => {
                if !dict_dir.exists() && is_real_dir(&dict_new) {
                    fs::rename(&dict_new, &dict_dir).map_err(|e| io_err(&dict_dir, e))?;
                }
                finish_dict_manifest_from_bundle(&dict_dir, bundle_dir.as_deref());
                cleanup_empty_or_installed_bundle(bundle_dir.as_deref());
            }
            JournalStage::NewInPlace => {
                finish_dict_manifest_from_bundle(&dict_dir, bundle_dir.as_deref());
                cleanup_empty_or_installed_bundle(bundle_dir.as_deref());
            }
            JournalStage::ManifestWritten => {
                cleanup_empty_or_installed_bundle(bundle_dir.as_deref());
            }
        },
        (COMPONENT_DICT, JournalOp::Rollback) => {
            if !dict_dir.exists() && is_real_dir(&dict_new) {
                fs::rename(&dict_new, &dict_dir).map_err(|e| io_err(&dict_dir, e))?;
            } else if is_real_dir(&dict_dir) && is_real_dir(&dict_new) && !dict_prev.exists() {
                fs::rename(&dict_new, &dict_prev).map_err(|e| io_err(&dict_prev, e))?;
            } else if dict_dir.exists() && dict_new.exists() {
                let _ = remove_dir_if_exists(&dict_new);
            }
        }
        (COMPONENT_POSTAL, JournalOp::Install) => {
            recover_single_dict_file(
                &dict_dir,
                POSTAL_TSV_FILE_NAME,
                COMPONENT_POSTAL,
                journal.stage,
                bundle_dir.as_deref(),
            )?;
        }
        (COMPONENT_EMOJI, JournalOp::Install) => {
            recover_single_dict_file(
                &dict_dir,
                EMOJI_TSV_FILE_NAME,
                COMPONENT_EMOJI,
                journal.stage,
                bundle_dir.as_deref(),
            )?;
        }
        (MODEL_COMPONENT, JournalOp::Install) => {
            let models_dir = data_dir.join(MODELS_DIR_NAME);
            if let Some(bdir) = bundle_dir.as_deref().filter(|p| is_real_dir(p))
                && let Ok(m) = Manifest::read(&bdir.join(MANIFEST_FILE_NAME))
                && let Some(comp) = m.components.get(MODEL_COMPONENT)
                && let Some(file) = comp.files.first()
            {
                let target_name = model_dest_name(comp, &file.name, &file.sha256);
                let target = models_dir.join(&target_name);
                let new_path = with_suffix(&target, NEW_SUFFIX);
                let mut completed = journal.stage >= JournalStage::NewInPlace;
                if !target.exists() && new_path.exists() {
                    fs::rename(&new_path, &target).map_err(|e| io_err(&target, e))?;
                    completed = true;
                } else if new_path.exists() {
                    if completed {
                        let _ = fs::remove_file(&new_path);
                    } else {
                        let _ = fs::rename(&new_path, bdir.join(&file.name));
                    }
                } else if target.exists() && !bdir.join(&file.name).exists() {
                    // new_path -> target の rename 直後に落ちた
                    completed = true;
                }
                if completed {
                    if journal.stage < JournalStage::ManifestWritten {
                        let formats = model_select::format_words();
                        if let Ok(entry) = UserModelEntry::from_component(comp, &formats) {
                            let mut list =
                                ModelList::read(&models_dir, &formats).unwrap_or_default();
                            list.upsert(entry);
                            let _ = list.write(&models_dir, m.created.clone());
                        } else {
                            let _ = write_preset_model_manifest(&models_dir, &m, comp);
                        }
                    }
                    cleanup_empty_or_installed_bundle(Some(bdir));
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn recover_single_dict_file(
    dict_dir: &Path,
    file_name: &str,
    component: &str,
    stage: JournalStage,
    bundle_dir: Option<&Path>,
) -> Result<(), ResourceError> {
    let target = dict_dir.join(file_name);
    let new_path = with_suffix(&target, NEW_SUFFIX);
    let mut completed = stage >= JournalStage::NewInPlace;
    if !target.exists() && new_path.exists() {
        fs::rename(&new_path, &target).map_err(|e| io_err(&target, e))?;
        completed = true;
    } else if new_path.exists() {
        if completed {
            let _ = fs::remove_file(&new_path);
        } else if let Some(bdir) = bundle_dir.filter(|p| is_real_dir(p)) {
            let _ = fs::rename(&new_path, bdir.join(file_name));
        } else {
            let _ = fs::remove_file(&new_path);
        }
    } else if target.exists()
        && let Some(bdir) = bundle_dir.filter(|p| is_real_dir(p))
        && !bdir.join(file_name).exists()
    {
        // new_path -> target の直後に落ちたため、manifest 更新と束の後片付けまで進める
        completed = true;
    }
    if completed {
        if let Some(bdir) = bundle_dir.filter(|p| is_real_dir(p))
            && let Ok(m) = Manifest::read(&bdir.join(MANIFEST_FILE_NAME))
            && let Some(comp) = m.components.get(component)
        {
            let _ = update_dict_manifest(dict_dir, &m, &[(component.to_owned(), comp.clone())]);
        }
        cleanup_empty_or_installed_bundle(bundle_dir);
    }
    Ok(())
}

fn finish_dict_manifest_from_bundle(dict_dir: &Path, bundle_dir: Option<&Path>) {
    let Some(bdir) = bundle_dir else {
        return;
    };
    let Ok(m) = Manifest::read(&bdir.join(MANIFEST_FILE_NAME)) else {
        return;
    };
    let updates: Vec<(String, Component)> = m
        .components
        .iter()
        .filter(|(k, _)| {
            matches!(
                k.as_str(),
                COMPONENT_DICT | COMPONENT_POSTAL | COMPONENT_EMOJI
            )
        })
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    if !updates.is_empty() {
        let _ = update_dict_manifest(dict_dir, &m, &updates);
    }
}

fn restore_bundle_files_from_dir(src_dir: &Path, bundle_dir: &Path) {
    let Ok(manifest) = Manifest::read(&bundle_dir.join(MANIFEST_FILE_NAME)) else {
        return;
    };
    for comp in manifest.components.values() {
        for f in &comp.files {
            let from = src_dir.join(&f.name);
            let to = bundle_dir.join(&f.name);
            if from.exists() && !to.exists() {
                let _ = fs::rename(&from, &to);
            }
        }
    }
}

fn cleanup_empty_or_installed_bundle(bundle_dir: Option<&Path>) {
    if let Some(bdir) = bundle_dir
        && bdir.is_dir()
    {
        let _ = fs::remove_dir_all(bdir);
    }
}

/// 起動時の同期取り込み（利用できる辞書がどこにも無く、inbox に束があるときだけ。ADR 0058 §8.1）。
pub(crate) fn import_inbox_at_startup(
    data_dir: &Path,
    template: &StackTemplate,
    locations: &DataLocations,
) -> Vec<StartupImportRecord> {
    let inbox = data_dir.join(INBOX_DIR_NAME);
    let bundles = list_candidate_bundles(&inbox);
    if bundles.is_empty() {
        return Vec::new();
    }
    let mut records = Vec::new();
    for bundle_name in bundles {
        let ctx = BundleExecContext {
            data_dir,
            inbox: &inbox,
            locations,
            template,
            reuse: Reuse::default(),
            free_space_fn: &free_space,
            runtime_inner: None,
        };
        let status_entry = process_single_bundle(&ctx, &bundle_name);
        let reason_word = status_entry
            .status
            .reason
            .as_deref()
            .map(|_| status_entry.reason_word);
        records.push(StartupImportRecord {
            outcome: status_entry.status.outcome,
            components: status_entry.status.components.clone(),
            reason_word,
        });
        record_status_finished(&inbox, status_entry.status);
    }
    records
}

/// `status.json` へ journal 異常などのエラーを記録する
pub(crate) fn record_journal_error(data_dir: &Path, err: &ResourceError) {
    let inbox = data_dir.join(INBOX_DIR_NAME);
    let mut status = InboxStatus::read(&inbox).unwrap_or_default();
    status.updated_at = Some(now_utc_created());
    status.error = Some(err.to_string());
    let _ = status.write(&inbox);
}

fn list_candidate_bundles(inbox: &Path) -> Vec<String> {
    let Ok(rd) = fs::read_dir(inbox) else {
        return Vec::new();
    };
    let mut names: Vec<String> = rd
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| is_candidate_bundle_name(name))
        .filter(|name| {
            let p = inbox.join(name);
            fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_dir())
        })
        .filter(|name| {
            // 空のフォルダは起動時も触らない（作成途中や無関係な空フォルダを拒まない）
            fs::read_dir(inbox.join(name))
                .ok()
                .is_some_and(|mut r| r.next().is_some())
        })
        .collect();
    names.sort();
    names
}

impl Inner {
    /// 見回りから呼ぶ: 安定時間（2 秒）を超えた束があれば、裏のスレッドを 1 つ起こして取り込む
    pub(crate) fn poll_inbox(&self) {
        if self.is_stopped() || self.stack_template.is_none() {
            return;
        }
        let Some(data_dir) = self.data_dir.as_deref() else {
            return;
        };
        if self.inbox_active.load(Ordering::Acquire) {
            return;
        }
        let inbox = data_dir.join(INBOX_DIR_NAME);
        let ready = {
            let mut tracker = crate::cache::lock(&self.inbox_tracker);
            tracker.poll(&inbox, std::time::Instant::now())
        };
        if ready.is_empty() {
            return;
        }
        let mut worker_slot = crate::cache::lock(&self.inbox_worker);
        if self.inbox_active.swap(true, Ordering::AcqRel) {
            return;
        }
        if let Some(h) = worker_slot.take() {
            let _ = h.join();
        }
        let Some(inner_arc) = self.self_weak.upgrade() else {
            self.inbox_active.store(false, Ordering::Release);
            return;
        };
        let spawned = std::thread::Builder::new()
            .name("ikari-inbox".to_owned())
            .spawn(move || {
                inner_arc.run_inbox_worker(ready);
            });
        match spawned {
            Ok(handle) => {
                *worker_slot = Some(handle);
            }
            Err(_) => {
                self.inbox_active.store(false, Ordering::Release);
            }
        }
    }

    fn run_inbox_worker(&self, initial_ready: Vec<String>) {
        struct ActiveGuard<'a>(&'a std::sync::atomic::AtomicBool);
        impl Drop for ActiveGuard<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let _guard = ActiveGuard(&self.inbox_active);

        let Some(data_dir) = self.data_dir.as_deref() else {
            return;
        };
        let Some(locations) = self.locations.as_ref() else {
            return;
        };
        let Some(template) = self.stack_template.as_ref() else {
            return;
        };
        let inbox = data_dir.join(INBOX_DIR_NAME);
        // 壊れた journal が残っていれば、入れ替えに進まず停止する
        if let Err(e) = Journal::load(&inbox).and_then(|j| {
            if j.is_some() {
                recover_journal(data_dir)
            } else {
                Ok(())
            }
        }) {
            record_journal_error(data_dir, &e);
            self.log.record_note(
                KIND_INBOX_JOURNAL,
                0,
                self.lm_state_name(),
                Some("journal_error"),
                None,
            );
            return;
        }

        let mut queue = initial_ready;
        loop {
            for bundle_name in queue {
                if self.is_stopped() {
                    return;
                }
                if !inbox.join(&bundle_name).exists() {
                    crate::cache::lock(&self.inbox_tracker).forget(&bundle_name);
                    continue;
                }
                set_status_active(&inbox, Some(&bundle_name));
                let reuse = Reuse::from_stack(&self.stack());
                let ctx = BundleExecContext {
                    data_dir,
                    inbox: &inbox,
                    locations,
                    template,
                    reuse,
                    free_space_fn: &free_space,
                    runtime_inner: Some(self),
                };
                let result = process_single_bundle(&ctx, &bundle_name);
                crate::cache::lock(&self.inbox_tracker).forget(&bundle_name);
                self.record_inbox_log(&result);
                record_status_finished(&inbox, result.status);
            }
            if self.is_stopped() {
                return;
            }
            let next =
                crate::cache::lock(&self.inbox_tracker).poll(&inbox, std::time::Instant::now());
            if next.is_empty() {
                break;
            }
            queue = next;
        }
    }

    pub(crate) fn record_startup_inbox_imports(&self, records: &[StartupImportRecord]) {
        for r in records {
            let outcome = outcome_word(r.outcome);
            let note = if let Some(rw) = r.reason_word {
                format!("outcome={outcome} reason={rw}")
            } else if r.components.is_empty() {
                format!("outcome={outcome}")
            } else {
                format!("outcome={outcome} components={}", r.components.join(","))
            };
            let err = (r.outcome == BundleOutcome::Rejected).then_some("rejected");
            self.log
                .record_note(KIND_INBOX_IMPORT, 0, self.lm_state_name(), err, Some(&note));
        }
    }

    fn record_inbox_log(&self, r: &ProcessedBundle) {
        let outcome = outcome_word(r.status.outcome);
        let note = if r.status.outcome == BundleOutcome::Rejected {
            format!("outcome={outcome} reason={}", r.reason_word)
        } else if r.status.components.is_empty() {
            format!("outcome={outcome}")
        } else {
            format!(
                "outcome={outcome} components={}",
                r.status.components.join(",")
            )
        };
        let err = (r.status.outcome == BundleOutcome::Rejected).then_some("rejected");
        self.log
            .record_note(KIND_INBOX_IMPORT, 0, self.lm_state_name(), err, Some(&note));
    }

    /// 前の版（`dict.prev/`）に戻す（ADR 0058 §7.4）。
    /// `dict.prev/` が試しの組み立て・変換に通らなければ `dict/` を触らず拒む。
    #[allow(dead_code)]
    pub(crate) fn rollback_dict(&self) -> Result<(), ResourceError> {
        let data_dir = self
            .data_dir
            .as_deref()
            .ok_or_else(|| ResourceError::InvalidComponent {
                component: COMPONENT_DICT.into(),
                reason: "no data_dir".into(),
            })?;
        let template =
            self.stack_template
                .as_ref()
                .ok_or_else(|| ResourceError::InvalidComponent {
                    component: COMPONENT_DICT.into(),
                    reason: "no stack template".into(),
                })?;
        let locations = self
            .locations
            .as_ref()
            .ok_or_else(|| ResourceError::InvalidComponent {
                component: COMPONENT_DICT.into(),
                reason: "no locations".into(),
            })?;
        let inbox = data_dir.join(INBOX_DIR_NAME);
        let dict_dir = UserDir::new(data_dir).dict_dir();
        let dict_prev = data_dir.join(DICT_PREV_DIR_NAME);
        let dict_new = data_dir.join(DICT_NEW_DIR_NAME);
        if !dict_prev.is_dir() {
            return Err(ResourceError::MissingFile {
                name: DICT_PREV_DIR_NAME.into(),
            });
        }
        if let Err(reason) = check_dictionary_set(&dict_prev) {
            return Err(ResourceError::TrialFailed {
                component: COMPONENT_DICT.into(),
                reason: format!("dict.prev check failed: {}", reason.as_word()),
            });
        }

        let swap_guard = crate::cache::lock(&self.stack_swap);
        self.inbox_swapping.store(true, Ordering::Release);
        struct SwappingReset<'a>(&'a std::sync::atomic::AtomicBool);
        impl Drop for SwappingReset<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let _reset = SwappingReset(&self.inbox_swapping);

        let _ = remove_dir_if_exists(&dict_new);
        let journal = Journal::new(COMPONENT_DICT, JournalOp::Rollback, None);
        journal.save(&inbox)?;

        fs::rename(&dict_prev, &dict_new).map_err(|e| {
            let _ = Journal::clear(&inbox);
            io_err(&dict_new, e)
        })?;

        let reuse = Reuse::from_stack(&self.stack());
        let trial_stack =
            match build_and_test_dict_stack(&dict_new, template, locations, &reuse, false) {
                Ok(stack) => stack,
                Err(e) => {
                    let _ = fs::rename(&dict_new, &dict_prev);
                    let _ = Journal::clear(&inbox);
                    return Err(e);
                }
            };

        if cfg!(windows) {
            drop(trial_stack);
            return Err(ResourceError::TrialFailed {
                component: COMPONENT_DICT.into(),
                reason: "windows requires restarting or versioned dirs to swap live dict".into(),
            });
        }

        if dict_dir.exists() {
            if let Err(e) = fs::rename(&dict_dir, &dict_prev) {
                drop(trial_stack);
                let _ = fs::rename(&dict_new, &dict_prev);
                let _ = Journal::clear(&inbox);
                return Err(io_err(&dict_prev, e));
            }
            let mut j = journal.clone();
            j.stage = JournalStage::CurrentMovedToPrev;
            j.save(&inbox)?;
        }

        fs::rename(&dict_new, &dict_dir).map_err(|e| io_err(&dict_dir, e))?;
        let mut j = journal;
        j.stage = JournalStage::NewInPlace;
        j.save(&inbox)?;

        self.install_swapped_stack(trial_stack, Some(LocationKind::User));
        drop(swap_guard);
        if let Some(watch) = &self.watch {
            let mut w = crate::cache::lock(watch);
            w.resync_dict_and_tables();
        }
        Journal::clear(&inbox)?;
        Ok(())
    }
}

struct BundleExecContext<'a> {
    data_dir: &'a Path,
    inbox: &'a Path,
    locations: &'a DataLocations,
    template: &'a StackTemplate,
    reuse: Reuse,
    free_space_fn: &'a dyn Fn(&Path) -> io::Result<u64>,
    runtime_inner: Option<&'a Inner>,
}

struct ProcessedBundle {
    status: BundleStatus,
    reason_word: &'static str,
}

fn outcome_word(outcome: BundleOutcome) -> &'static str {
    match outcome {
        BundleOutcome::Installed => "installed",
        BundleOutcome::Same => "same",
        BundleOutcome::Rejected => "rejected",
    }
}

fn process_single_bundle(ctx: &BundleExecContext<'_>, bundle_name: &str) -> ProcessedBundle {
    let bundle_dir = ctx.inbox.join(bundle_name);
    let mut components = Vec::new();
    match try_process_bundle(ctx, &bundle_dir, bundle_name, &mut components) {
        Ok(BundleOutcome::Installed) => ProcessedBundle {
            status: BundleStatus {
                bundle: bundle_name.to_owned(),
                outcome: BundleOutcome::Installed,
                components,
                reason: None,
                updated_at: now_utc_created(),
            },
            reason_word: "ok",
        },
        Ok(BundleOutcome::Same) => ProcessedBundle {
            status: BundleStatus {
                bundle: bundle_name.to_owned(),
                outcome: BundleOutcome::Same,
                components,
                reason: None,
                updated_at: now_utc_created(),
            },
            reason_word: "same",
        },
        Ok(BundleOutcome::Rejected) => unreachable!("rejections return Err"),
        Err(err) => {
            let reason_word = reject_reason_word(&err);
            let reason_text = err.to_string();
            let _ = move_to_rejected(ctx.inbox, &bundle_dir, bundle_name, &reason_text);
            ProcessedBundle {
                status: BundleStatus {
                    bundle: bundle_name.to_owned(),
                    outcome: BundleOutcome::Rejected,
                    components,
                    reason: Some(reason_text),
                    updated_at: now_utc_created(),
                },
                reason_word,
            }
        }
    }
}

fn try_process_bundle(
    ctx: &BundleExecContext<'_>,
    bundle_dir: &Path,
    bundle_name: &str,
    components_out: &mut Vec<String>,
) -> Result<BundleOutcome, ResourceError> {
    let meta = fs::symlink_metadata(bundle_dir).map_err(|e| io_err(bundle_dir, e))?;
    if meta.file_type().is_symlink() {
        return Err(ResourceError::Symlink {
            name: bundle_name.to_owned(),
        });
    }
    if !meta.file_type().is_dir() {
        return Err(ResourceError::NotRegularFile {
            name: bundle_name.to_owned(),
        });
    }

    let dict_dir = UserDir::new(ctx.data_dir).dict_dir();
    let models_dir = ctx.data_dir.join(MODELS_DIR_NAME);
    let format_words = model_select::format_words();
    let opts = VerifyOptions {
        formats: SupportedFormats::current(),
        known_models: KNOWN_MODELS,
        user_model_formats: &format_words,
        installed: None,
    };

    // 先に manifest の部品構成を検証する（部品ごとの freshness は個別 manifest で比較する）
    let verified = verify_bundle(bundle_dir, &opts)?;
    validate_component_shapes(&verified.manifest)?;
    *components_out = verified.manifest.components.keys().cloned().collect();

    let freshness = check_component_freshness(&verified.manifest, &dict_dir, &models_dir)?;
    let newer_keys: Vec<String> = freshness
        .iter()
        .filter(|&(_, f)| *f == Freshness::Newer)
        .map(|(k, _)| k.clone())
        .collect();
    if newer_keys.is_empty() {
        fs::remove_dir_all(bundle_dir).map_err(|e| io_err(bundle_dir, e))?;
        return Ok(BundleOutcome::Same);
    }

    // 束の中の表（postal / emoji）の全行を先に検査する（移動する前に壊れた表を弾く）
    for key in &newer_keys {
        match key.as_str() {
            COMPONENT_POSTAL => {
                let p = bundle_dir.join(POSTAL_TSV_FILE_NAME);
                if !postal_table_valid(&p) {
                    return Err(ResourceError::InvalidComponent {
                        component: COMPONENT_POSTAL.into(),
                        reason: "postal.tsv の形式が不正です".into(),
                    });
                }
            }
            COMPONENT_EMOJI => {
                let p = bundle_dir.join(EMOJI_TSV_FILE_NAME);
                if !emoji_table_valid(&p) {
                    return Err(ResourceError::InvalidComponent {
                        component: COMPONENT_EMOJI.into(),
                        reason: "emoji.tsv の形式が不正です".into(),
                    });
                }
            }
            _ => {}
        }
    }

    // ディスクの空き容量の確認（ADR 0058 §6.1 の 5）
    let required_bytes: u64 = newer_keys
        .iter()
        .filter_map(|k| verified.manifest.components.get(k))
        .flat_map(|c| c.files.iter())
        .map(|f| f.size)
        .fold(0u64, u64::saturating_add);
    check_free_space_with(required_space(required_bytes), || {
        (ctx.free_space_fn)(ctx.data_dir)
    })?;

    let has_dict = newer_keys.iter().any(|k| k == COMPONENT_DICT);
    let has_postal = newer_keys.iter().any(|k| k == COMPONENT_POSTAL);
    let has_emoji = newer_keys.iter().any(|k| k == COMPONENT_EMOJI);
    let has_model = newer_keys.iter().any(|k| k == MODEL_COMPONENT);

    // モデルがあれば、辞書のスワップの前に `.new` まで検証つきで用意しておく
    let prepared_model = if has_model {
        let comp = &verified.manifest.components[MODEL_COMPONENT];
        Some(stage_model_to_new(
            bundle_dir,
            &models_dir,
            comp,
            &format_words,
        )?)
    } else {
        None
    };

    if has_dict {
        if let Err(err) = install_dict_bundle(
            ctx,
            bundle_dir,
            bundle_name,
            &verified.manifest,
            has_postal,
            has_emoji,
            prepared_model.as_ref(),
        ) {
            if let Some(pm) = prepared_model {
                restore_staged_model(&pm, bundle_dir);
            }
            return Err(err);
        }
        if has_model
            && let Some(inner) = ctx.runtime_inner
            && inner.lm_requested
            && inner.stack().lm.is_none()
        {
            let reuse = Reuse::from_stack(&inner.stack());
            let _ = inner.rebuild_current_stack(&reuse);
        }
    } else {
        // 辞書を含まない束（postal / emoji / model の単独または組み合わせ）
        let non_dict_res: Result<(), ResourceError> = (|| {
            if has_postal {
                let comp = &verified.manifest.components[COMPONENT_POSTAL];
                install_single_dict_table(
                    ctx,
                    bundle_dir,
                    bundle_name,
                    &verified.manifest,
                    COMPONENT_POSTAL,
                    POSTAL_TSV_FILE_NAME,
                    comp,
                    postal_table_valid,
                )?;
            }
            if has_emoji {
                let comp = &verified.manifest.components[COMPONENT_EMOJI];
                install_single_dict_table(
                    ctx,
                    bundle_dir,
                    bundle_name,
                    &verified.manifest,
                    COMPONENT_EMOJI,
                    EMOJI_TSV_FILE_NAME,
                    comp,
                    emoji_table_valid,
                )?;
            }
            if let Some(pm) = &prepared_model {
                commit_staged_model(
                    ctx,
                    pm,
                    bundle_name,
                    &verified.manifest,
                    &format_words,
                    true,
                )?;
            }
            Ok(())
        })();
        if let Err(err) = non_dict_res {
            if let Some(pm) = prepared_model {
                restore_staged_model(&pm, bundle_dir);
            }
            return Err(err);
        }
        // 表やモデルの差し替えをランタイムのエンジンに反映
        if let Some(inner) = ctx.runtime_inner {
            if has_postal {
                let mut reuse = Reuse::from_stack(&inner.stack());
                reuse.postal = None;
                let _ = inner.rebuild_current_stack(&reuse);
            } else if has_model && inner.lm_requested && inner.stack().lm.is_none() {
                let reuse = Reuse::from_stack(&inner.stack());
                let _ = inner.rebuild_current_stack(&reuse);
            }
            if has_emoji {
                let watched = crate::dispatch::emoji_tsv_path_in(ctx.data_dir);
                let reply = load_emoji_reply(Some(&inner.emoji_table_path(&watched)));
                *inner.emoji.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(reply);
            }
            if let Some(watch) = &inner.watch {
                crate::cache::lock(watch).resync_dict_and_tables();
            }
        }
    }

    let _ = fs::remove_dir_all(bundle_dir);
    Ok(BundleOutcome::Installed)
}

fn validate_component_shapes(manifest: &Manifest) -> Result<(), ResourceError> {
    if manifest.components.is_empty() {
        return Err(ResourceError::InvalidComponent {
            component: "manifest".into(),
            reason: "部品が 1 つもありません".into(),
        });
    }
    for (name, comp) in &manifest.components {
        match (name.as_str(), comp.kind) {
            (COMPONENT_DICT, ComponentKind::Dict) => {}
            (COMPONENT_POSTAL, ComponentKind::Table) => {
                if comp.files.len() != 1 || comp.files[0].name != POSTAL_TSV_FILE_NAME {
                    return Err(ResourceError::InvalidComponent {
                        component: name.clone(),
                        reason: format!("{POSTAL_TSV_FILE_NAME} が 1 つ必要です"),
                    });
                }
            }
            (COMPONENT_EMOJI, ComponentKind::Table) => {
                if comp.files.len() != 1 || comp.files[0].name != EMOJI_TSV_FILE_NAME {
                    return Err(ResourceError::InvalidComponent {
                        component: name.clone(),
                        reason: format!("{EMOJI_TSV_FILE_NAME} が 1 つ必要です"),
                    });
                }
            }
            (MODEL_COMPONENT, ComponentKind::Model) => {
                if comp.files.len() != 1 {
                    return Err(ResourceError::InvalidComponent {
                        component: name.clone(),
                        reason: "モデルファイルは 1 つです".into(),
                    });
                }
            }
            _ => {
                return Err(ResourceError::InvalidComponent {
                    component: name.clone(),
                    reason: "未知の部品名または kind の不一致です".into(),
                });
            }
        }
    }
    Ok(())
}

fn check_component_freshness(
    manifest: &Manifest,
    dict_dir: &Path,
    models_dir: &Path,
) -> Result<BTreeMap<String, Freshness>, ResourceError> {
    let dict_m = Manifest::read(&dict_dir.join(DICT_MANIFEST_FILE_NAME)).ok();
    let model_m = Manifest::read(&models_dir.join(PRESET_MODEL_MANIFEST_FILE_NAME)).ok();
    let mut out = BTreeMap::new();
    for name in manifest.components.keys() {
        let installed = match name.as_str() {
            MODEL_COMPONENT => model_m.as_ref(),
            _ => dict_m.as_ref(),
        };
        let f = match installed {
            Some(inst) => manifest.freshness_of(name, inst),
            None => Freshness::Newer,
        };
        if f == Freshness::Older
            && let Some(inst) = installed
        {
            return Err(ResourceError::Stale {
                component: name.clone(),
                bundle_created: manifest.created.as_str().to_owned(),
                installed_created: inst.created.as_str().to_owned(),
            });
        }
        out.insert(name.clone(), f);
    }
    Ok(out)
}

fn install_dict_bundle(
    ctx: &BundleExecContext<'_>,
    bundle_dir: &Path,
    bundle_name: &str,
    manifest: &Manifest,
    has_postal: bool,
    has_emoji: bool,
    prepared_model: Option<&PreparedModel>,
) -> Result<(), ResourceError> {
    let dict_dir = UserDir::new(ctx.data_dir).dict_dir();
    let dict_new = ctx.data_dir.join(DICT_NEW_DIR_NAME);
    let dict_prev = ctx.data_dir.join(DICT_PREV_DIR_NAME);

    let _ = remove_dir_if_exists(&dict_new);
    fs::create_dir_all(&dict_new).map_err(|e| io_err(&dict_new, e))?;

    let mut moved_from_bundle: Vec<(PathBuf, PathBuf)> = Vec::new();
    let move_file =
        |name: &str, moved: &mut Vec<(PathBuf, PathBuf)>| -> Result<(), ResourceError> {
            let src = bundle_dir.join(name);
            let dst = dict_new.join(name);
            fs::rename(&src, &dst).map_err(|e| io_err(&dst, e))?;
            moved.push((src, dst));
            Ok(())
        };

    // 1. 束の dict ファイル（+ 同梱の postal / emoji）を dict.new/ へ rename で移す
    let move_res: Result<(), ResourceError> = (|| {
        for f in &manifest.components[COMPONENT_DICT].files {
            move_file(&f.name, &mut moved_from_bundle)?;
        }
        if has_postal {
            move_file(POSTAL_TSV_FILE_NAME, &mut moved_from_bundle)?;
        } else {
            let existing = dict_dir.join(POSTAL_TSV_FILE_NAME);
            if existing.is_file() {
                hard_link_or_copy(&existing, &dict_new.join(POSTAL_TSV_FILE_NAME))
                    .map_err(|e| io_err(&dict_new, e))?;
            }
        }
        if has_emoji {
            move_file(EMOJI_TSV_FILE_NAME, &mut moved_from_bundle)?;
        } else {
            let existing = dict_dir.join(EMOJI_TSV_FILE_NAME);
            if existing.is_file() {
                hard_link_or_copy(&existing, &dict_new.join(EMOJI_TSV_FILE_NAME))
                    .map_err(|e| io_err(&dict_new, e))?;
            }
        }
        Ok(())
    })();
    if let Err(e) = move_res {
        rollback_moved_files(&moved_from_bundle);
        let _ = remove_dir_if_exists(&dict_new);
        return Err(e);
    }

    // ランタイム時は stack_swap ロックと inbox_swapping 印を取ってから最新の Reuse で試しの組み立てとスワップを行う
    let swap_guard = ctx
        .runtime_inner
        .map(|inner| crate::cache::lock(&inner.stack_swap));
    struct SwappingReset<'a>(Option<&'a std::sync::atomic::AtomicBool>);
    impl Drop for SwappingReset<'_> {
        fn drop(&mut self) {
            if let Some(flag) = self.0 {
                flag.store(false, Ordering::Release);
            }
        }
    }
    if let Some(inner) = ctx.runtime_inner {
        inner.inbox_swapping.store(true, Ordering::Release);
    }
    let _swapping_reset = SwappingReset(ctx.runtime_inner.map(|i| &i.inbox_swapping));

    // 2. 試しの Stack 組み立てと試しの変換（最新の Stack から Reuse を取る）
    let mut trial_reuse = match ctx.runtime_inner {
        Some(inner) => Reuse::from_stack(&inner.stack()),
        None => ctx.reuse.clone(),
    };
    if has_postal {
        trial_reuse.postal = None;
    }
    let mut trial_stack = match build_and_test_dict_stack(
        &dict_new,
        ctx.template,
        ctx.locations,
        &trial_reuse,
        has_postal,
    ) {
        Ok(stack) => Some(stack),
        Err(e) => {
            rollback_moved_files(&moved_from_bundle);
            let _ = remove_dir_if_exists(&dict_new);
            return Err(e);
        }
    };
    // 起動時（または Windows）は rename の前に mmap ハンドルを解放する
    if ctx.runtime_inner.is_none() || cfg!(windows) {
        trial_stack.take();
    }

    // 3. journal に「入れ替え中」を書く
    let mut journal = Journal::new(COMPONENT_DICT, JournalOp::Install, Some(bundle_name));
    if let Err(e) = journal.save(ctx.inbox) {
        drop(trial_stack);
        rollback_moved_files(&moved_from_bundle);
        let _ = remove_dir_if_exists(&dict_new);
        return Err(e);
    }

    // 4. dict.prev/ 削除 → dict -> dict.prev → dict.new -> dict
    if let Err(e) = remove_dir_if_exists(&dict_prev) {
        drop(trial_stack);
        rollback_moved_files(&moved_from_bundle);
        let _ = remove_dir_if_exists(&dict_new);
        let _ = Journal::clear(ctx.inbox);
        return Err(io_err(&dict_prev, e));
    }
    journal.stage = JournalStage::PrevRemoved;
    journal.save(ctx.inbox)?;

    if dict_dir.exists() {
        if let Err(e) = fs::rename(&dict_dir, &dict_prev) {
            drop(trial_stack);
            rollback_moved_files(&moved_from_bundle);
            let _ = remove_dir_if_exists(&dict_new);
            let _ = Journal::clear(ctx.inbox);
            return Err(io_err(&dict_prev, e));
        }
        journal.stage = JournalStage::CurrentMovedToPrev;
        journal.save(ctx.inbox)?;
    }

    fs::rename(&dict_new, &dict_dir).map_err(|e| io_err(&dict_dir, e))?;
    journal.stage = JournalStage::NewInPlace;
    journal.save(ctx.inbox)?;

    // 5. dict/MANIFEST.json を書く
    let mut manifest_updates = vec![(
        COMPONENT_DICT.to_owned(),
        manifest.components[COMPONENT_DICT].clone(),
    )];
    if has_postal {
        manifest_updates.push((
            COMPONENT_POSTAL.to_owned(),
            manifest.components[COMPONENT_POSTAL].clone(),
        ));
    }
    if has_emoji {
        manifest_updates.push((
            COMPONENT_EMOJI.to_owned(),
            manifest.components[COMPONENT_EMOJI].clone(),
        ));
    }
    update_dict_manifest(&dict_dir, manifest, &manifest_updates)?;
    // モデルも同じ束にあれば反映
    if let Some(pm) = prepared_model {
        let format_words = model_select::format_words();
        commit_staged_model(ctx, pm, bundle_name, manifest, &format_words, false)?;
    }
    journal.stage = JournalStage::ManifestWritten;
    journal.save(ctx.inbox)?;

    // 6. Stack を切り替え（watch ロックより先に stack_swap を解放する）、journal を消す
    if let Some(inner) = ctx.runtime_inner {
        if let Some(stack) = trial_stack.take() {
            inner.install_swapped_stack(stack, Some(LocationKind::User));
            if has_emoji {
                let watched = crate::dispatch::emoji_tsv_path_in(ctx.data_dir);
                let reply = load_emoji_reply(Some(&inner.emoji_table_path(&watched)));
                *inner.emoji.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(reply);
            }
            drop(swap_guard);
            if let Some(watch) = &inner.watch {
                crate::cache::lock(watch).resync_dict_and_tables();
            }
        } else {
            drop(swap_guard);
            let _ = inner.rebuild_current_stack(&trial_reuse);
            if has_emoji {
                let watched = crate::dispatch::emoji_tsv_path_in(ctx.data_dir);
                let reply = load_emoji_reply(Some(&inner.emoji_table_path(&watched)));
                *inner.emoji.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(reply);
            }
            if let Some(watch) = &inner.watch {
                crate::cache::lock(watch).resync_dict_and_tables();
            }
        }
    } else {
        drop(swap_guard);
    }

    Journal::clear(ctx.inbox)?;
    Ok(())
}

fn build_and_test_dict_stack(
    dict_dir: &Path,
    template: &StackTemplate,
    locations: &DataLocations,
    reuse: &Reuse,
    bundle_has_postal: bool,
) -> Result<Stack, ResourceError> {
    if let Err(reason) = check_dictionary_set(dict_dir) {
        return Err(ResourceError::TrialFailed {
            component: COMPONENT_DICT.into(),
            reason: format!("辞書セットの検証に失敗しました ({})", reason.as_word()),
        });
    }
    let mut paths = template.paths.clone();
    paths.dict_dir = dict_dir.to_path_buf();
    let mut opts = template.opts.clone();
    if bundle_has_postal {
        let p = dict_dir.join(POSTAL_TSV_FILE_NAME);
        if !postal_table_valid(&p) {
            return Err(ResourceError::InvalidComponent {
                component: COMPONENT_POSTAL.into(),
                reason: "postal.tsv の検証に失敗しました".into(),
            });
        }
        opts.postal_tsv = Some(p);
    } else {
        let dict_postal = dict_dir.join(POSTAL_TSV_FILE_NAME);
        if dict_postal.is_file() && postal_table_valid(&dict_postal) {
            opts.postal_tsv = Some(dict_postal);
        } else {
            opts.postal_tsv = Some(
                locations
                    .select_table(POSTAL_TSV_FILE_NAME, postal_table_valid)
                    .path,
            );
        }
    }
    // まだ LM が読み込まれていない状態でも、試しの組み立てが LM 子を起動しないようにする
    if reuse.lm.is_none() {
        paths.lm_model = None;
        opts.lm_isolation.model = None;
    }

    let stack = build_stack_with(&paths, &opts, reuse).map_err(|e| ResourceError::TrialFailed {
        component: COMPONENT_DICT.into(),
        reason: e.to_string(),
    })?;
    if let Err(reason) = trial_conversion(&stack) {
        drop(stack);
        return Err(ResourceError::TrialFailed {
            component: COMPONENT_DICT.into(),
            reason,
        });
    }
    Ok(stack)
}

fn trial_conversion(stack: &Stack) -> Result<(), String> {
    let ctx = Context::new();
    let mut saw_dict_candidate = false;
    for &reading in TRIAL_READINGS {
        let mut conv = stack.converter.convert_until(reading, &ctx, None);
        let Some(page) = conv.page_until(0, None) else {
            return Err(format!("変換結果のページが空です ({reading})"));
        };
        if page.candidates.is_empty() {
            return Err(format!("候補が空です ({reading})"));
        }
        if page.candidates.iter().any(|c| {
            c.origin == CandidateOrigin::Dictionary && c.segments.iter().any(|s| s.word.is_some())
        }) {
            saw_dict_candidate = true;
        }
    }
    if !saw_dict_candidate {
        return Err("辞書由来の候補が 1 件も生成されませんでした".into());
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn install_single_dict_table(
    ctx: &BundleExecContext<'_>,
    bundle_dir: &Path,
    bundle_name: &str,
    manifest: &Manifest,
    component: &str,
    file_name: &str,
    comp: &Component,
    validator: fn(&Path) -> bool,
) -> Result<(), ResourceError> {
    let dict_dir = UserDir::new(ctx.data_dir).dict_dir();
    fs::create_dir_all(&dict_dir).map_err(|e| io_err(&dict_dir, e))?;
    let src = bundle_dir.join(file_name);
    let target = dict_dir.join(file_name);
    let new_path = with_suffix(&target, NEW_SUFFIX);
    let prev_path = with_suffix(&target, PREV_SUFFIX);

    let _ = fs::remove_file(&new_path);
    fs::rename(&src, &new_path).map_err(|e| io_err(&new_path, e))?;
    if !validator(&new_path) {
        let _ = fs::rename(&new_path, &src);
        return Err(ResourceError::InvalidComponent {
            component: component.to_owned(),
            reason: format!("{file_name} の検証に失敗しました"),
        });
    }

    struct SwappingReset<'a>(Option<&'a std::sync::atomic::AtomicBool>);
    impl Drop for SwappingReset<'_> {
        fn drop(&mut self) {
            if let Some(flag) = self.0 {
                flag.store(false, Ordering::Release);
            }
        }
    }
    if let Some(inner) = ctx.runtime_inner {
        inner.inbox_swapping.store(true, Ordering::Release);
    }
    let _reset = SwappingReset(ctx.runtime_inner.map(|i| &i.inbox_swapping));

    let mut journal = Journal::new(component, JournalOp::Install, Some(bundle_name));
    if let Err(e) = journal.save(ctx.inbox) {
        let _ = fs::rename(&new_path, &src);
        return Err(e);
    }

    if target.exists() {
        let _ = fs::remove_file(&prev_path);
        if let Err(e) = fs::rename(&target, &prev_path) {
            let _ = fs::rename(&new_path, &src);
            let _ = Journal::clear(ctx.inbox);
            return Err(io_err(&prev_path, e));
        }
    }

    fs::rename(&new_path, &target).map_err(|e| io_err(&target, e))?;
    journal.stage = JournalStage::NewInPlace;
    journal.save(ctx.inbox)?;

    update_dict_manifest(&dict_dir, manifest, &[(component.to_owned(), comp.clone())])?;
    journal.stage = JournalStage::ManifestWritten;
    journal.save(ctx.inbox)?;

    Journal::clear(ctx.inbox)?;
    Ok(())
}

struct PreparedModel {
    dest_name: String,
    new_path: PathBuf,
    dest_path: PathBuf,
    src_file_name: String,
    is_preset: bool,
    user_entry: Option<UserModelEntry>,
}

fn model_dest_name(comp: &Component, file_name: &str, sha256: &str) -> String {
    if let Some(known) = KNOWN_MODELS
        .iter()
        .find(|k| k.file_name == file_name && k.sha256 == sha256)
    {
        return known.file_name.to_owned();
    }
    let formats = model_select::format_words();
    if let Ok(entry) = UserModelEntry::from_component(comp, &formats) {
        return entry.file_name();
    }
    file_name.to_owned()
}

fn stage_model_to_new(
    bundle_dir: &Path,
    models_dir: &Path,
    comp: &Component,
    formats: &[&str],
) -> Result<PreparedModel, ResourceError> {
    let file = &comp.files[0];
    let known = KNOWN_MODELS
        .iter()
        .find(|k| k.file_name == file.name && k.sha256 == file.sha256 && k.size == file.size);
    let user_entry = match known {
        Some(_) => None,
        None => Some(UserModelEntry::from_component(comp, formats)?),
    };
    let dest_name = match (known, &user_entry) {
        (Some(k), _) => k.file_name.to_owned(),
        (None, Some(entry)) => entry.file_name(),
        (None, None) => {
            return Err(ResourceError::UnknownModel {
                name: file.name.clone(),
                sha256: file.sha256.clone(),
            });
        }
    };
    fs::create_dir_all(models_dir).map_err(|e| io_err(models_dir, e))?;
    let src = bundle_dir.join(&file.name);
    let dest_path = models_dir.join(&dest_name);
    let new_path = with_suffix(&dest_path, NEW_SUFFIX);
    let _ = fs::remove_file(&new_path);
    fs::rename(&src, &new_path).map_err(|e| io_err(&new_path, e))?;

    // TOCTOU 対策: 移した先のファイルで通常のファイルであることも確かめ、sha256 とサイズを確かめ直す
    let new_meta = fs::symlink_metadata(&new_path).map_err(|e| io_err(&new_path, e))?;
    if new_meta.file_type().is_symlink() || !new_meta.is_file() {
        let _ = fs::rename(&new_path, &src);
        return Err(ResourceError::Symlink {
            name: file.name.clone(),
        });
    }
    let actual_size = new_meta.len();
    if actual_size != file.size {
        let _ = fs::rename(&new_path, &src);
        return Err(ResourceError::SizeMismatch {
            name: file.name.clone(),
            expected: file.size,
            actual: actual_size,
        });
    }
    let actual_sha = match sha256_file(&new_path) {
        Ok(s) => s,
        Err(e) => {
            let _ = fs::rename(&new_path, &src);
            return Err(io_err(&new_path, e));
        }
    };
    if actual_sha != file.sha256 {
        let _ = fs::rename(&new_path, &src);
        return Err(ResourceError::Sha256Mismatch {
            name: file.name.clone(),
            expected: file.sha256.clone(),
            actual: actual_sha,
        });
    }

    Ok(PreparedModel {
        dest_name,
        new_path,
        dest_path,
        src_file_name: file.name.clone(),
        is_preset: known.is_some(),
        user_entry,
    })
}

fn restore_staged_model(pm: &PreparedModel, bundle_dir: &Path) {
    let _ = fs::rename(&pm.new_path, bundle_dir.join(&pm.src_file_name));
}

fn write_preset_model_manifest(
    models_dir: &Path,
    manifest: &Manifest,
    comp: &Component,
) -> Result<(), ResourceError> {
    let mut components = BTreeMap::new();
    components.insert(MODEL_COMPONENT.to_owned(), comp.clone());
    let preset_manifest = Manifest {
        schema: manifest.schema,
        created: manifest.created.clone(),
        origin: manifest.origin,
        release: manifest.release.clone(),
        components,
        signature: None,
    };
    preset_manifest.write(&models_dir.join(PRESET_MODEL_MANIFEST_FILE_NAME))
}

fn commit_staged_model(
    ctx: &BundleExecContext<'_>,
    pm: &PreparedModel,
    bundle_name: &str,
    manifest: &Manifest,
    formats: &[&str],
    use_journal: bool,
) -> Result<(), ResourceError> {
    let models_dir = ctx.data_dir.join(MODELS_DIR_NAME);
    let prev_path = with_suffix(&pm.dest_path, PREV_SUFFIX);
    let mut journal = if use_journal {
        let j = Journal::new(MODEL_COMPONENT, JournalOp::Install, Some(bundle_name));
        j.save(ctx.inbox)?;
        Some(j)
    } else {
        None
    };

    if pm.dest_path.exists() {
        let _ = fs::remove_file(&prev_path);
        fs::rename(&pm.dest_path, &prev_path).map_err(|e| io_err(&prev_path, e))?;
    }
    fs::rename(&pm.new_path, &pm.dest_path).map_err(|e| io_err(&pm.dest_path, e))?;
    if let Some(j) = journal.as_mut() {
        j.stage = JournalStage::NewInPlace;
        j.save(ctx.inbox)?;
    }

    if let Some(entry) = &pm.user_entry {
        let mut list = ModelList::read(&models_dir, formats).unwrap_or_default();
        list.upsert(entry.clone());
        list.write(&models_dir, manifest.created.clone())?;
    } else if pm.is_preset {
        write_preset_model_manifest(&models_dir, manifest, &manifest.components[MODEL_COMPONENT])?;
    }
    if let Some(j) = journal.as_mut() {
        j.stage = JournalStage::ManifestWritten;
        j.save(ctx.inbox)?;
        Journal::clear(ctx.inbox)?;
    }
    let _ = &pm.dest_name;
    Ok(())
}

fn update_dict_manifest(
    dict_dir: &Path,
    bundle_manifest: &Manifest,
    updates: &[(String, Component)],
) -> Result<(), ResourceError> {
    let path = dict_dir.join(DICT_MANIFEST_FILE_NAME);
    let mut current = Manifest::read(&path).unwrap_or_else(|_| {
        Manifest::new(
            bundle_manifest.created.clone(),
            bundle_manifest.origin,
            BTreeMap::new(),
        )
    });
    current.created = bundle_manifest.created.clone();
    current.origin = bundle_manifest.origin;
    current.release = bundle_manifest.release.clone();
    for (name, comp) in updates {
        current.components.insert(name.clone(), comp.clone());
    }
    current.write(&path)
}

fn hard_link_or_copy(src: &Path, dst: &Path) -> io::Result<()> {
    if fs::hard_link(src, dst).is_ok() {
        return Ok(());
    }
    fs::copy(src, dst)?;
    Ok(())
}

fn rollback_moved_files(moved: &[(PathBuf, PathBuf)]) {
    for (orig, tmp) in moved.iter().rev() {
        if tmp.exists() && !orig.exists() {
            let _ = fs::rename(tmp, orig);
        }
    }
}

fn remove_dir_if_exists(dir: &Path) -> io::Result<()> {
    match fs::symlink_metadata(dir) {
        Ok(m) if m.file_type().is_dir() => fs::remove_dir_all(dir),
        Ok(_) => fs::remove_file(dir),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

fn io_err(path: &Path, source: io::Error) -> ResourceError {
    ResourceError::Io {
        path: path.to_path_buf(),
        source,
    }
}

fn move_to_rejected(
    inbox: &Path,
    bundle_dir: &Path,
    bundle_name: &str,
    reason: &str,
) -> io::Result<()> {
    let rejected_root = inbox.join(REJECTED_DIR_NAME);
    fs::create_dir_all(&rejected_root)?;
    let stamp = utc_stamp();
    let dest = unique_rejected_dir(&rejected_root, bundle_name, &stamp);
    let meta = fs::symlink_metadata(bundle_dir)?;
    if meta.file_type().is_symlink() {
        fs::create_dir_all(&dest)?;
        let _ = fs::remove_file(bundle_dir);
    } else {
        fs::rename(bundle_dir, &dest)?;
    }
    fs::write(dest.join(REASON_FILE_NAME), format!("{reason}\n"))?;
    prune_rejected(&rejected_root);
    Ok(())
}

fn unique_rejected_dir(rejected_root: &Path, bundle_name: &str, stamp: &str) -> PathBuf {
    let base = format!("{bundle_name}-{stamp}");
    let first = rejected_root.join(&base);
    if fs::symlink_metadata(&first).is_err() {
        return first;
    }
    for i in 2..1000u32 {
        let candidate = rejected_root.join(format!("{base}-{i}"));
        if fs::symlink_metadata(&candidate).is_err() {
            return candidate;
        }
    }
    rejected_root.join(format!("{base}-overflow"))
}

fn prune_rejected(rejected_root: &Path) {
    let Ok(rd) = fs::read_dir(rejected_root) else {
        return;
    };
    let mut dirs: Vec<(SystemTime, String, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let meta = fs::symlink_metadata(e.path()).ok()?;
            if !meta.file_type().is_dir() {
                return None;
            }
            let modified = meta.modified().unwrap_or(UNIX_EPOCH);
            let name = e.file_name().to_string_lossy().into_owned();
            Some((modified, name, e.path()))
        })
        .collect();
    if dirs.len() <= MAX_REJECTED_KEPT {
        return;
    }
    dirs.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let excess = dirs.len() - MAX_REJECTED_KEPT;
    for (_, _, path) in dirs.into_iter().take(excess) {
        let _ = fs::remove_dir_all(path);
    }
}

fn set_status_active(inbox: &Path, active: Option<&str>) {
    let mut status = InboxStatus::read(inbox).unwrap_or_default();
    status.active = active.map(str::to_owned);
    status.updated_at = Some(now_utc_created());
    let _ = status.write(inbox);
}

fn record_status_finished(inbox: &Path, entry: BundleStatus) {
    let mut status = InboxStatus::read(inbox).unwrap_or_default();
    status.active = None;
    status.error = None;
    status.record(entry, MAX_STATUS_BUNDLES);
    let _ = status.write(inbox);
}

fn now_utc_created() -> Created {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let utc = format_utc(secs).replace(' ', "T") + "Z";
    Created::parse(&utc).unwrap_or_else(|_| Created::parse("1970-01-01T00:00:00Z").unwrap())
}

fn reject_reason_word(err: &ResourceError) -> &'static str {
    match err {
        ResourceError::Io { .. } => "io",
        ResourceError::ManifestMissing => "manifest_missing",
        ResourceError::ManifestMalformed(_) => "manifest_malformed",
        ResourceError::UnknownSchema { .. } => "unknown_schema",
        ResourceError::UnknownKind { .. } => "unknown_kind",
        ResourceError::UnsafePath { .. } => "unsafe_path",
        ResourceError::Symlink { .. } => "symlink",
        ResourceError::NotRegularFile { .. } => "not_regular_file",
        ResourceError::MissingFile { .. } => "missing_file",
        ResourceError::Truncated { .. } => "truncated",
        ResourceError::SizeMismatch { .. } => "size_mismatch",
        ResourceError::Sha256Mismatch { .. } => "sha256_mismatch",
        ResourceError::UnlistedFile { .. } => "unlisted_file",
        ResourceError::FormatMismatch { .. } => "format_mismatch",
        ResourceError::IncompleteDict { .. } => "incomplete_dict",
        ResourceError::UnknownModel { .. } => "unknown_model",
        ResourceError::Stale { .. } => "stale",
        ResourceError::InsufficientSpace { .. } => "insufficient_space",
        ResourceError::InvalidComponent { .. } => "invalid_component",
        ResourceError::TrialFailed { .. } => "trial_failed",
    }
}

#[cfg(test)]
impl Inner {
    pub(crate) fn set_inbox_stability_window_for_test(&self, window: std::time::Duration) {
        *crate::cache::lock(&self.inbox_tracker) = ikari_resource::StabilityTracker::new(window);
    }
}

#[cfg(test)]
#[allow(dead_code)]
pub(crate) fn test_process_bundle_with_space(
    data_dir: &Path,
    template: &StackTemplate,
    locations: &DataLocations,
    bundle_name: &str,
    free_space_fn: &dyn Fn(&Path) -> io::Result<u64>,
) -> BundleStatus {
    let inbox = data_dir.join(INBOX_DIR_NAME);
    let ctx = BundleExecContext {
        data_dir,
        inbox: &inbox,
        locations,
        template,
        reuse: Reuse::default(),
        free_space_fn,
        runtime_inner: None,
    };
    let res = process_single_bundle(&ctx, bundle_name);
    record_status_finished(&inbox, res.status.clone());
    res.status
}
