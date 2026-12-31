//! ユーザーデータの更新の検出、Stack の組み立て直し、学習の保存。

use super::*;

use crate::dispatch::{emoji_tsv_path_in, postal_tsv_path_in};
use ikari_core::{EmojiTable, POSTAL_TSV_FILE_NAME, PostalError, PostalTable};
use ikari_stack::{FileStamp as Stamp, file_stamp as stamp};

pub(crate) struct SaveState {
    pub(crate) dirty: bool,
    pub(crate) last_save: Instant,
    /// メモリの学習が、ディスクの学習ファイルと食い違っている（インポートで差し替えたあとの読み直しに失敗した）。
    /// 立っている間、`save_now` は書かない（古い学習で取り込み済みのファイルを上書きしないため）。
    /// `refresh_data` がディスクから開き直せたら外す（#799）
    pub(crate) stale: bool,
}

/// 見回りと保存のスレッドへの合図（`Inner::janitor`）
#[derive(Default)]
pub(crate) struct JanitorSignal {
    /// `Engine` が落ちた。以後の要求は処理しない
    pub(crate) stopped: bool,
    /// 間隔を待たずに学習を保存する（`EndSession`）
    pub(crate) save_requested: bool,
    /// 見回りが、保存の間隔が過ぎたのを見つけた。保存のスレッドが、書く前にもう一度確かめる
    pub(crate) save_due: bool,
}

/// ユーザー辞書とプロファイルの更新の検出（mtime と大きさ）。
pub(crate) struct DataWatch {
    pub(crate) paths: [PathBuf; 2],
    pub(crate) known: [Stamp; 2],
    /// `emoji.tsv`。辞書の組み立て直しとは別に、表だけを読み直す
    pub(crate) emoji_path: PathBuf,
    pub(crate) emoji_known: Stamp,
    /// `postal.tsv`。変わったら Stack を組み立て直す（表は Rewriter が持つ）
    postal_path: PathBuf,
    postal_known: Stamp,
    /// 表の変化を見つけたが、組み立て直しに失敗して反映できていない。次の確認で、もう一度変わったものとして扱う
    pub(crate) postal_pending: bool,
    /// 直近の `postal_changed` が、表のファイルそのものの変化によるか（再試行ではなく）
    postal_fresh: bool,
    /// 読み直しの失敗が続いた回数（成功で 0 に戻る。再試行の間隔を延ばす。#801）
    pub(crate) reload_failures: u32,
    /// 最後に読み直しに失敗した時刻
    reload_failed_at: Instant,
    pub(crate) last_check: Instant,
}

impl DataWatch {
    pub(crate) fn new(data_dir: &Path) -> DataWatch {
        let user = UserDir::new(data_dir);
        let paths = [user.user_dict_tsv(), user.profile_tsv()];
        let known = [stamp(&paths[0]), stamp(&paths[1])];
        let emoji_path = emoji_tsv_path_in(data_dir);
        let postal_path = postal_tsv_path_in(data_dir);
        DataWatch {
            paths,
            known,
            emoji_known: stamp(&emoji_path),
            emoji_path,
            postal_known: stamp(&postal_path),
            postal_path,
            postal_pending: false,
            postal_fresh: false,
            reload_failures: 0,
            reload_failed_at: Instant::now(),
            last_check: Instant::now(),
        }
    }

    /// 今のファイルの状態を「確認済み」にする（管理の要求が自分で書いたとき、二重に組み立て直さない）。
    pub(crate) fn resync(&mut self) {
        self.known = [stamp(&self.paths[0]), stamp(&self.paths[1])];
        self.last_check = Instant::now();
    }

    /// 前回と違えば true（確認した値を覚える）。
    pub(crate) fn changed(&mut self) -> bool {
        let now = [stamp(&self.paths[0]), stamp(&self.paths[1])];
        let changed = now != self.known;
        self.known = now;
        changed
    }

    /// 郵便番号の表が前回と違えば true（確認した値を覚える）。
    pub(crate) fn postal_changed(&mut self) -> bool {
        let now = stamp(&self.postal_path);
        self.postal_fresh = now != self.postal_known;
        let changed = self.postal_fresh || self.postal_pending;
        self.postal_known = now;
        self.postal_pending = false;
        changed
    }

    /// 読み直しの結果を覚える。失敗が続くほど次の再試行までの間隔が延びる（#801）
    /// `fresh`（ファイルの新しい変化）での失敗は再試行ではないので、回数を足さず 1 から数え直す
    fn note_reload(&mut self, ok: bool, fresh: bool) {
        if ok {
            self.reload_failures = 0;
        } else {
            self.reload_failures = if fresh {
                1
            } else {
                self.reload_failures.saturating_add(1)
            };
            self.reload_failed_at = Instant::now();
        }
    }

    /// 管理の経路（インポート、設定、リセットの開き直し）で組み立て直しに成功した
    pub(crate) fn reload_succeeded(&mut self) {
        self.reload_failures = 0;
    }

    /// テストだけ: 最後の失敗を `ago` 前のことにする（起動直後の `Instant` は引けないことがある）
    #[cfg(test)]
    pub(crate) fn reload_failed_at_for_test(&mut self, ago: Duration) {
        let now = Instant::now();
        self.reload_failed_at = now.checked_sub(ago).unwrap_or(now);
    }

    /// 失敗の再試行（ファイルの新しい変化によらない）を、まだ待つべきか
    fn retry_is_backing_off(&self) -> bool {
        self.reload_failures > 0
            && self.reload_failed_at.elapsed() < reload_retry_interval(self.reload_failures)
    }

    /// 絵文字の表が前回と違えば true（確認した値を覚える）。
    pub(crate) fn emoji_changed(&mut self) -> bool {
        let now = stamp(&self.emoji_path);
        let changed = now != self.emoji_known;
        self.emoji_known = now;
        changed
    }
}

/// 読み直しの失敗が `failures` 回続いているときの、次の再試行までの間隔
/// （初めは `DATA_CHECK_INTERVAL`、失敗のたびに `RELOAD_RETRY_FACTOR` 倍、`RELOAD_RETRY_MAX` まで。暫定値）
pub(crate) fn reload_retry_interval(failures: u32) -> Duration {
    let mut interval = DATA_CHECK_INTERVAL;
    for _ in 1..failures {
        interval = interval.saturating_mul(RELOAD_RETRY_FACTOR);
        if interval >= RELOAD_RETRY_MAX {
            return RELOAD_RETRY_MAX;
        }
    }
    interval.min(RELOAD_RETRY_MAX)
}

/// 郵便番号の表の置き場所を選び（ADR 0080 §3.2）、検査で読んだ表をそのまま返す（重いので、組み立てで二度読まない）。
/// どの場所の表も通らなければ表は None（組み立てが `path` を読み、無ければ空の表、壊れていれば警告と空の表にする）
pub(crate) fn select_postal_table(
    locations: &DataLocations,
    load: impl Fn(&Path) -> Result<PostalTable, PostalError>,
) -> (TableChoice, Option<Arc<PostalTable>>) {
    let mut table = None;
    let choice = locations.select_table(POSTAL_TSV_FILE_NAME, |path| {
        table = load(path).ok().map(Arc::new);
        table.is_some()
    });
    (choice, table)
}

/// 組み立て直しに使う郵便番号の表を決め、`opts` と `reuse` に入れて返す。
/// 使い回す表があれば、置き場所の検査もしない（表のファイルが変わったときは、呼び出し側が印（`DataWatch`）を見て
/// `reuse.postal` を None にしている）
pub(crate) fn postal_for_rebuild(
    locations: &DataLocations,
    opts: &mut StackOptions,
    reuse: &Reuse,
    load: impl Fn(&Path) -> Result<PostalTable, PostalError>,
) -> Reuse {
    let mut reuse = reuse.clone();
    if reuse.postal.is_none() {
        let (choice, table) = select_postal_table(locations, load);
        opts.postal_tsv = Some(choice.path);
        reuse.postal = table;
    }
    reuse
}

/// 絵文字の表が読めて検査に通るか（表の置き場所を選ぶ検査。ADR 0080 §3.2）
pub(crate) fn emoji_table_valid(path: &Path) -> bool {
    ikari_textfile::read_to_string_limited(path, ikari_textfile::MAX_TABLE_FILE_BYTES)
        .ok()
        .is_some_and(|text| EmojiTable::from_tsv(&text).is_ok())
}

/// `emoji.tsv` を読んで返事にする。ファイルがない、壊れている、読めないときは空の表
/// （ショートコードが使えなくなるだけで、変換には影響しない）。
pub(crate) fn load_emoji_reply(path: Option<&Path>) -> pb::EmojiTableReply {
    let Some(path) = path else {
        return pb::EmojiTableReply::default();
    };
    let Ok(text) =
        ikari_textfile::read_to_string_limited(path, ikari_textfile::MAX_TABLE_FILE_BYTES)
    else {
        return pb::EmojiTableReply::default();
    };
    let Ok(table) = EmojiTable::from_tsv(&text) else {
        return pb::EmojiTableReply::default();
    };
    if table.shortcodes().is_empty() {
        return pb::EmojiTableReply::default();
    }
    pb::EmojiTableReply {
        entries: table
            .shortcodes()
            .iter()
            .map(|(name, emoji)| pb::EmojiEntry {
                name: name.clone(),
                emoji: emoji.clone(),
            })
            .collect(),
        data_label: emoji_data_label(&text),
        unchanged: false,
    }
}

/// 表の版を表す文字列（内容の FNV-1a。殻は前回と違うときだけ表を取り直す）
fn emoji_data_label(text: &str) -> String {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
    let hash = text.bytes().fold(FNV_OFFSET, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(FNV_PRIME)
    });
    format!("emoji-{hash:016x}")
}

impl Inner {
    /// ユーザー辞書とプロファイルの更新を見る（1 秒に 1 回まで）。変わっていれば Stack を組み立て直す。
    /// 組み立て直しは時間がかかるので、変換の経路（Convert、Prefetch、Page）からは呼ばない。
    /// 見回りのスレッド（`tick`）だけが呼び、変換は古い Stack のまま進んで、差し替えは `Arc` の入れ替えだけで済む。
    pub(crate) fn refresh_data(&self) {
        let Some(watch) = &self.watch else {
            return;
        };
        // 別のスレッドが確認や組み立て直しの最中なら、そちらに任せて古い Stack で進む
        let Ok(mut watch) = watch.try_lock() else {
            return;
        };
        if watch.last_check.elapsed() < DATA_CHECK_INTERVAL {
            return;
        }
        watch.last_check = Instant::now();
        // 絵文字の表は辞書と別に読み直す（Stack は組み立て直さない）
        if watch.emoji_changed() {
            // 利用者のデータの場所に無ければ同梱の場所の表（ADR 0080 §3.2）
            let reply = load_emoji_reply(Some(&self.emoji_table_path(&watch.emoji_path)));
            *self.emoji.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(reply);
        }
        let Some(rebuild) = &self.rebuild else {
            return;
        };
        // 両方の確認を済ませてから判断する（短絡で片方の「確認済み」が遅れないように）
        let data_changed = watch.changed();
        let postal_changed = watch.postal_changed();
        let stale = lock_mutex(&self.save).stale;
        if !data_changed && !postal_changed && !stale {
            return;
        }
        // 失敗の再試行だけなら、間隔を延ばす（ユーザー辞書などの新しい変化は待たせない。#801）
        let fresh = data_changed || watch.postal_fresh;
        if !fresh && watch.retry_is_backing_off() {
            // 表の変化を見つけた印は、次の確認に持ち越す
            watch.postal_pending |= postal_changed;
            return;
        }
        if stale {
            let ok = self.reopen_stale_learning(rebuild, postal_changed);
            watch.note_reload(ok, fresh);
            if !ok && postal_changed {
                watch.postal_pending = true;
            }
            return;
        }
        let mut reuse = Reuse::from_stack(&self.stack());
        if postal_changed {
            // 表のファイルが変わったときだけ読み直す（読み込みは数十 ms かかるので、ほかの理由の組み立て直しでは使い回す）
            reuse.postal = None;
        }
        let ok = self.rebuild_stack(rebuild, &reuse);
        watch.note_reload(ok, fresh);
        if !ok && postal_changed {
            watch.postal_pending = true;
        }
    }

    /// 読み直しに失敗して食い違った学習（`SaveState::stale`）を、ディスクから開き直す。
    /// 古いストアを使い回すと食い違ったままなので `without_learning`。成功したら印を外し、古い分の dirty は捨てる。
    /// 錠の順は `save_io` → `save`（`watch` はその前）。`save_io` を持つので、`save_now` が古い Stack を握ったまま
    /// 印の解除のあとに書くことはない（#799）。
    /// 開き直しで捨てるのは、読み直し失敗から開き直しまでの確定分。バックアップにも残らない（インポートで古いメモリを捨てるのと厳密には同じではない）
    pub(crate) fn reopen_stale_learning(
        &self,
        rebuild: &StackBuilder,
        postal_changed: bool,
    ) -> bool {
        let _io = lock_mutex(&self.save_io);
        let mut reuse = Reuse::without_learning(&self.stack());
        if postal_changed {
            // 郵便番号の表のファイルが変わっていたら読み直す（確認済みにした分を、失敗しても落とさない）
            reuse.postal = None;
        }
        if self.rebuild_stack(rebuild, &reuse) {
            let mut state = lock_mutex(&self.save);
            state.stale = false;
            state.dirty = false;
            state.last_save = Instant::now();
            true
        } else {
            false
        }
    }

    /// `reuse` を使い回して Stack を組み立て直し、差し替える。成功したら古い Stack の先行計算を捨てる。
    /// 管理の要求（`admin.rs`）も使う。
    pub(crate) fn rebuild_stack(&self, rebuild: &StackBuilder, reuse: &Reuse) -> bool {
        #[cfg(test)]
        let injected = {
            self.rebuild_attempts.fetch_add(1, Ordering::SeqCst);
            self.fail_next_rebuild.swap(false, Ordering::SeqCst)
                | self.fail_all_rebuilds.load(Ordering::SeqCst)
        };
        #[cfg(not(test))]
        let injected = false;
        match if injected { None } else { Some(rebuild(reuse)) } {
            Some(Ok(next)) => {
                let old = self.stack();
                self.note_stack_swap(&old, &next);
                *self.stack.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(next);
                self.warm_dictionary();
                self.discard_prefetched();
                self.log.record("reload", 0, self.lm_state_name(), None);
                true
            }
            Some(Err(_)) | None => {
                self.log
                    .record("reload", 0, self.lm_state_name(), Some("reload_failed"));
                false
            }
        }
    }

    /// 先行計算を捨てる。古い Stack や、リセット前の学習で作ったものは使わない
    /// （返した変換は、それぞれの辞書を持っているので残す）。
    pub(crate) fn discard_prefetched(&self) {
        for entry in self.queue.clear() {
            entry.abandon();
        }
        lock_mutex(&self.cache).clear();
    }

    /// 学習の保存を保存のスレッドに頼み、待たずに戻る。書く前に止まっても、`Shutdown` と `Drop` が書く
    /// （`dirty` は書き始めるまで立ったまま）
    pub(crate) fn request_save(&self) {
        lock_mutex(&self.janitor.0).save_requested = true;
        self.janitor.1.notify_all();
    }

    /// 前の保存から `SAVE_INTERVAL` がたち、まだ書いていない学習があるか
    pub(crate) fn save_is_due(&self) -> bool {
        let state = lock_mutex(&self.save);
        state.dirty && state.last_save.elapsed() >= SAVE_INTERVAL
    }

    /// 書いていない学習があれば、呼んだスレッドで保存する。別のスレッドが保存中なら、終わりを待ってから見る
    /// （戻ったときには、呼ぶ前の学習はファイルにある。書けなかったときは `dirty` が残る）
    pub(crate) fn save_now(&self) {
        let started = Instant::now();
        // ファイルの書き込みは `save` を持たずにやる（Commit が dirty を立てるのを待たせない）。
        // 書き込み同士は `save_io` で 1 つずつにする
        let _io = lock_mutex(&self.save_io);
        // `save_io` を取ってから Stack を取る（待っている間に読み直し（インポート）で入れ替わった
        // 古い学習を握らない）。順は `save_io` → stack の読み取り。stack の書き込み（読み直し）は
        // 差し替えの一瞬で、その間に別の錠を取らない。`save_io` を持つ側が stack を取るだけなのでデッドロックしない（#783）
        let stack = self.stack();
        let Some(store) = &stack.learning else {
            return;
        };
        {
            let mut state = lock_mutex(&self.save);
            if !state.dirty || state.stale {
                return;
            }
            // 書いている間に増えた学習は、次の保存に回る
            state.dirty = false;
        }
        let writing = Instant::now();
        let result = store.save();
        let write_us = micros_u64(writing);
        #[cfg(test)]
        if let Some(hook) = lock_mutex(&self.after_save_write).take() {
            hook();
        }
        let mut state = lock_mutex(&self.save);
        let (error, note) = match result {
            Ok(stats) => {
                state.last_save = Instant::now();
                let note = format!(
                    "rows={} bytes={} pruned={} us={write_us}",
                    stats.rows, stats.bytes, stats.pruned
                );
                (None, Some(note))
            }
            Err(_) => {
                state.dirty = true;
                // 失敗が続いても、見回りが毎回すぐ再試行して重い書き込みを繰り返さないよう、
                // 成功時と同じ間隔（`SAVE_INTERVAL`）をあけて次を試す
                state.last_save = Instant::now();
                (Some("save_failed"), None)
            }
        };
        drop(state);
        // 所要は、前の書き込みの終わりを待った分を含む。`us=` は書き込みだけ
        self.log.record_note(
            "save",
            micros_u64(started),
            self.lm_state_name(),
            error,
            note.as_deref(),
        );
    }
}
