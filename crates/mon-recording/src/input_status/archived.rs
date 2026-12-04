//! Closed-recording delivery has no current-input projection. Only DB-owned
//! terminal sessions may migrate the live ledger; actual capture is never read,
//! restarted or rebound here. Companion fsync holds neither SQLite nor recorder.
use super::{
    journal,
    queue::{Action, ArchiveQueue, ArchivedBatch},
    Receipt,
};
use mon_storage::storage::Storage;
use serde::{Deserialize, Serialize};
use std::marker::PhantomData;
use std::time::Instant;
use std::{
    collections::BTreeMap,
    fs::File,
    sync::{Arc, Mutex},
};

const CACHE_LIMIT: usize = 128;
pub const PAUSED: &str = "notification_history_paused";

pub trait NoticeLease {
    fn validate_active(&self) -> Result<(), String>;
}

pub trait NoticeAdmission {
    type Lease: NoticeLease;
    fn try_begin_scoped_notice_storage(
        &self,
        meeting: Option<&str>,
    ) -> Result<Option<Self::Lease>, String>;
}

struct InactiveAdmission<L>(PhantomData<fn() -> L>);

impl<L: NoticeLease> NoticeAdmission for InactiveAdmission<L> {
    type Lease = L;
    fn try_begin_scoped_notice_storage(
        &self,
        _meeting: Option<&str>,
    ) -> Result<Option<Self::Lease>, String> {
        Err("通知履歴の所有がありません".into())
    }
}

#[derive(Default)]
pub struct ArchivedInputs(Mutex<BTreeMap<String, CachedEntry>>);
struct CachedEntry {
    meeting: String,
    touched: Instant,
    value: Arc<Mutex<Entry>>,
}
struct Entry {
    meeting: String,
    directory: File,
    reader: journal::Reader,
    queue: Option<ArchiveQueue>,
    #[allow(dead_code)]
    touched: Instant,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    schema_version: u8,
    recordings: Vec<Row>,
    next_cursor: Option<String>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    meeting_id: String,
    session_id: String,
    title: String,
    batch: Option<ArchivedBatch>,
    issue: Option<String>,
    history_save_issue: Option<String>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Target {
    pub meeting_id: String,
    pub session_id: String,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectedRows {
    schema_version: u8,
    recordings: Vec<Row>,
    missing_session_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Acknowledge {
    pub meeting_id: String,
    session_id: String,
    notice_id: String,
    recipient_id: String,
    generation: u64,
    action: AckAction,
    receive_id: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum AckAction {
    Receive,
    Render,
    Close,
}

fn same_directory(a: &File, b: &File) -> Result<(), String> {
    #[cfg(windows)]
    {
        if a.metadata().map_err(|e| e.to_string())?.is_dir()
            && b.metadata().map_err(|e| e.to_string())?.is_dir()
            && mon_native::windows_files::Identity::file(a)?
                == mon_native::windows_files::Identity::file(b)?
        {
            return Ok(());
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let a = a.metadata().map_err(|e| e.to_string())?;
        let b = b.metadata().map_err(|e| e.to_string())?;
        if a.is_dir()
            && b.is_dir()
            && a.dev() == b.dev()
            && a.ino() == b.ino()
            && a.uid() == b.uid()
        {
            return Ok(());
        }
    }
    #[cfg(not(any(unix, windows)))]
    let _ = (a, b);
    Err("保存後通知の管理先が変更されたか、このOSでは未対応です".into())
}
impl Entry {
    fn source(&mut self, owner: &str) -> (Option<journal::Record>, Option<&'static str>) {
        match mon_media::input_levels::open_capture_file_at_optional(
            &self.directory,
            "input-events.json",
        ) {
            Ok(None) => {
                crate::input_diagnostics::read_result(
                    "archived-source/input-events.json",
                    Some(owner),
                    Some(&self.meeting),
                    Some("file not found"),
                );
                (None, Some("missing"))
            }
            Err(error) => {
                crate::input_diagnostics::read_result(
                    "archived-source/input-events.json",
                    Some(owner),
                    Some(&self.meeting),
                    Some(&error),
                );
                (None, Some("invalid"))
            }
            Ok(Some(_)) => match self.reader.read_record(owner) {
                Ok(record) => {
                    crate::input_diagnostics::read_result(
                        "archived-source/input-events.json",
                        Some(owner),
                        Some(&self.meeting),
                        None,
                    );
                    (Some(record), None)
                }
                Err(error) => {
                    crate::input_diagnostics::read_result(
                        "archived-source/input-events.json",
                        Some(owner),
                        Some(&self.meeting),
                        Some(&error),
                    );
                    (None, Some("invalid"))
                }
            },
        }
    }
    fn refresh<L: NoticeLease>(
        &mut self,
        owner: &str,
        lease: &L,
    ) -> Result<(Option<journal::Record>, Option<&'static str>), String> {
        let (source, issue) = self.source(owner);
        lease.validate_active()?;
        if self.queue.is_none() {
            self.queue = ArchiveQueue::open(&self.directory, owner, source.clone(), issue)?;
        }
        Ok((source, issue))
    }
}
impl ArchivedInputs {
    fn entry<L: NoticeLease>(
        &self,
        storage: &Storage,
        lease: &L,
        meeting: &str,
        owner: &str,
    ) -> Result<Arc<Mutex<Entry>>, String> {
        lease.validate_active()?;
        let directory = storage.closed_input_directory(meeting, owner)?;
        let mut entries = self
            .0
            .lock()
            .map_err(|_| "保存後通知の所有を取得できません")?;
        let value = if let Some(cached) = entries.get_mut(owner) {
            if cached.meeting != meeting {
                return Err("保存後通知の会議が変更されています".into());
            }
            cached.touched = Instant::now();
            cached.value.clone()
        } else {
            if entries.len() >= CACHE_LIMIT {
                let old = entries
                    .iter()
                    .filter(|(_, e)| Arc::strong_count(&e.value) == 1)
                    .min_by_key(|(_, e)| e.touched)
                    .map(|(key, _)| key.clone());
                if let Some(old) = old {
                    entries.remove(&old);
                } else {
                    return Err("通知履歴の処理数が上限に達しました".into());
                }
            }
            let reader = journal::Reader::pin_at(&directory)?;
            let value = Arc::new(Mutex::new(Entry {
                meeting: meeting.into(),
                directory: directory.try_clone().map_err(|e| e.to_string())?,
                reader,
                queue: None,
                touched: Instant::now(),
            }));
            entries.insert(
                owner.into(),
                CachedEntry {
                    meeting: meeting.into(),
                    touched: Instant::now(),
                    value: value.clone(),
                },
            );
            value
        };
        drop(entries);
        same_directory(
            &value
                .lock()
                .map_err(|_| "保存後通知の入力を確認できません")?
                .directory,
            &directory,
        )?;
        lease.validate_active()?;
        Ok(value)
    }
    fn verify<L: NoticeLease>(
        storage: &Storage,
        lease: &L,
        entry: &Entry,
        owner: &str,
    ) -> Result<(), String> {
        lease.validate_active()?;
        same_directory(
            &entry.directory,
            &storage.closed_input_directory(&entry.meeting, owner)?,
        )
    }

    pub fn evict(&self, meeting: Option<&str>) -> Result<(), String> {
        let mut entries = self
            .0
            .lock()
            .map_err(|_| "通知履歴のキャッシュを解放できません")?;
        entries.retain(|_, entry| meeting.is_some_and(|id| entry.meeting != id));
        Ok(())
    }

    pub fn page_scoped<A: NoticeAdmission>(
        &self,
        storage: &Storage,
        analysis: &A,
        after: Option<&str>,
        visible: &impl Fn() -> bool,
    ) -> Result<Page, String> {
        self.page_inner::<A::Lease, A>(storage, None, Some(analysis), after, visible)
    }

    pub fn page<L: NoticeLease>(
        &self,
        storage: &Storage,
        lease: &L,
        after: Option<&str>,
        visible: &impl Fn() -> bool,
    ) -> Result<Page, String> {
        self.page_inner::<L, InactiveAdmission<L>>(storage, Some(lease), None, after, visible)
    }

    fn page_inner<L: NoticeLease, A: NoticeAdmission<Lease = L>>(
        &self,
        storage: &Storage,
        fallback: Option<&L>,
        analysis: Option<&A>,
        after: Option<&str>,
        visible: &impl Fn() -> bool,
    ) -> Result<Page, String> {
        if let Some(lease) = fallback {
            lease.validate_active()?;
        }
        let discovery = match analysis {
            Some(a) => Some(a.try_begin_scoped_notice_storage(None)?.ok_or(PAUSED)?),
            None => None,
        };
        let (rows, next_cursor) = storage.closed_input_recordings(after)?;
        drop(discovery);
        let recordings = self.read_rows(storage, fallback, analysis, rows, visible)?;
        Ok(Page {
            schema_version: 3,
            recordings,
            next_cursor,
        })
    }
    pub fn selected<A: NoticeAdmission>(
        &self,
        storage: &Storage,
        analysis: &A,
        targets: Vec<Target>,
        visible: &impl Fn() -> bool,
    ) -> Result<SelectedRows, String> {
        let mut ids = std::collections::BTreeSet::new();
        if targets.is_empty()
            || targets.len() > 32
            || targets.iter().any(|t| {
                !mon_media::input_levels::valid_owner(&t.meeting_id)
                    || !mon_media::input_levels::valid_owner(&t.session_id)
                    || !ids.insert(t.session_id.clone())
            })
        {
            return Err("保存後通知の対象指定が不正です".into());
        }
        let discovery = analysis
            .try_begin_scoped_notice_storage(None)?
            .ok_or(PAUSED)?;
        let mut rows = Vec::new();
        let mut missing_session_ids = Vec::new();
        for target in targets {
            match storage.closed_input_recording(&target.meeting_id, &target.session_id)? {
                Some(row) => rows.push(row),
                None => missing_session_ids.push(target.session_id),
            }
        }
        discovery.validate_active()?;
        drop(discovery);
        let recordings =
            self.read_rows::<A::Lease, A>(storage, None, Some(analysis), rows, visible)?;
        Ok(SelectedRows {
            schema_version: 1,
            recordings,
            missing_session_ids,
        })
    }
    fn read_rows<L: NoticeLease, A: NoticeAdmission<Lease = L>>(
        &self,
        storage: &Storage,
        fallback: Option<&L>,
        analysis: Option<&A>,
        rows: Vec<mon_storage::storage::recordings::ClosedInputRecording>,
        visible: &impl Fn() -> bool,
    ) -> Result<Vec<Row>, String> {
        let mut recordings = Vec::with_capacity(rows.len());
        let mut batch_times = Vec::with_capacity(rows.len());
        for row in rows {
            let owned =
                match analysis.map(|a| a.try_begin_scoped_notice_storage(Some(&row.meeting_id))) {
                    Some(Ok(Some(lease))) => Some(lease),
                    Some(Ok(None)) => {
                        recordings.push(Row {
                            meeting_id: row.meeting_id,
                            session_id: row.session_id,
                            title: row.title,
                            batch: None,
                            issue: Some("paused".into()),
                            history_save_issue: None,
                        });
                        batch_times.push(Instant::now());
                        continue;
                    }
                    Some(Err(error)) => return Err(error),
                    None => None,
                };
            let lease = owned
                .as_ref()
                .or(fallback)
                .ok_or("通知履歴の所有がありません")?;
            // Final producer durability remains independent of delivery errors.
            let mut history_save_issue = Some("unavailable".into());
            let result = (|| {
                let handle = self.entry(storage, lease, &row.meeting_id, &row.session_id)?;
                let mut entry = handle
                    .lock()
                    .map_err(|_| "保存後通知の入力を確認できません")?;
                let history = super::persistence::archived_issue(&entry.directory, &row.session_id)
                    .map(str::to_owned);
                Self::verify(storage, lease, &entry, &row.session_id)?;
                history_save_issue = history;
                let (source, issue) = entry.refresh(&row.session_id, lease)?;
                Self::verify(storage, lease, &entry, &row.session_id)?;
                let mut batch = entry
                    .queue
                    .as_mut()
                    .map(|q| q.poll(source, issue, visible()))
                    .transpose()?;
                let observed_at = Instant::now();
                Self::verify(storage, lease, &entry, &row.session_id)?;
                if !visible() {
                    if let Some(b) = &mut batch {
                        b.hide_notices();
                    }
                }
                Ok::<_, String>((batch, observed_at))
            })();
            crate::input_diagnostics::read_result(
                "archived-notices/input-notices.json",
                Some(&row.session_id),
                Some(&row.meeting_id),
                result.as_ref().err().map(String::as_str),
            );
            let (batch, issue, at) = match result {
                Ok((batch, at)) => (batch, None, at),
                Err(_) => (None, Some("unavailable".into()), Instant::now()),
            };
            batch_times.push(at);
            recordings.push(Row {
                meeting_id: row.meeting_id,
                session_id: row.session_id,
                title: row.title,
                batch,
                issue,
                history_save_issue,
            });
            lease.validate_active()?;
        }
        let _final_check = match analysis {
            Some(a) => Some(a.try_begin_scoped_notice_storage(None)?.ok_or(PAUSED)?),
            None => None,
        };
        storage.verify_closed_input_storage()?;
        if let Some(lease) = fallback {
            lease.validate_active()?;
        }
        let still_visible = visible();
        for (row, at) in recordings.iter_mut().zip(batch_times) {
            if let Some(batch) = &mut row.batch {
                batch.account_wait(at.elapsed());
                if !still_visible {
                    batch.hide_notices();
                }
            }
        }
        Ok(recordings)
    }
    pub fn acknowledge<L: NoticeLease>(
        &self,
        storage: &Storage,
        lease: &L,
        request: Acknowledge,
        visible: &impl Fn() -> bool,
    ) -> Result<Receipt, String> {
        if !visible() {
            return Err("保存後通知のメイン画面が表示されていません".into());
        }
        if !mon_media::input_levels::valid_owner(&request.recipient_id)
            || request.notice_id.len() > 128
            || !(1..=super::SAFE).contains(&request.generation)
            || (matches!(request.action, AckAction::Receive)
                && !request
                    .receive_id
                    .as_deref()
                    .is_some_and(mon_media::input_levels::valid_owner))
            || (!matches!(request.action, AckAction::Receive) && request.receive_id.is_some())
        {
            return Err("保存後通知の受付引数が不正です".into());
        }
        let action = match request.action {
            AckAction::Receive => Action::Receive,
            AckAction::Render => Action::Render,
            AckAction::Close => Action::Close,
        };
        let handle = self.entry(storage, lease, &request.meeting_id, &request.session_id)?;
        let mut entry = handle
            .lock()
            .map_err(|_| "保存後通知の入力を確認できません")?;
        let (source, issue) = entry.refresh(&request.session_id, lease)?;
        Self::verify(storage, lease, &entry, &request.session_id)?;
        let queue = entry
            .queue
            .as_mut()
            .ok_or("この録音には保存後通知がありません")?;
        queue.poll(source, issue, visible())?;
        let mut receipt = queue.act(
            &request.notice_id,
            &request.recipient_id,
            request.generation,
            action,
            request.receive_id.as_deref(),
            visible(),
        )?;
        let committed_at = Instant::now();
        Self::verify(storage, lease, &entry, &request.session_id)?;
        if !visible() {
            return Err("保存後通知の応答前にメイン画面が非表示になりました".into());
        }
        if let Some(delivery) = &mut receipt.delivery {
            delivery.account_persistence_time(committed_at.elapsed());
        }
        Ok(receipt)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn saturate_oldest_cache_for_test(
        &self,
        owner: &str,
        meeting: &str,
        directory: &File,
    ) -> Result<(), String> {
        let mut entries = self
            .0
            .lock()
            .map_err(|_| "通知履歴のキャッシュを解放できません")?;
        let mut active = entries
            .remove(owner)
            .ok_or("保存後通知の所有がありません")?;
        active.touched = Instant::now() - std::time::Duration::from_secs(60);
        entries.insert("zzzz-oldest".into(), active);
        for n in 1..CACHE_LIMIT {
            entries.insert(
                format!("zz-{n}"),
                CachedEntry {
                    meeting: meeting.into(),
                    touched: Instant::now(),
                    value: Arc::new(Mutex::new(Entry {
                        meeting: meeting.into(),
                        directory: directory.try_clone().map_err(|e| e.to_string())?,
                        reader: journal::Reader::pin_at(directory)?,
                        queue: None,
                        touched: Instant::now(),
                    })),
                },
            );
        }
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn cache_len_for_test(&self) -> Result<usize, String> {
        Ok(self
            .0
            .lock()
            .map_err(|_| "通知履歴のキャッシュを解放できません")?
            .len())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn cache_limit_for_test() -> usize {
        CACHE_LIMIT
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn with_cached_entry_held_for_test<T>(
        &self,
        owner: &str,
        body: impl FnOnce(&Self) -> T,
    ) -> Result<T, String> {
        let handle = self
            .0
            .lock()
            .map_err(|_| "通知履歴のキャッシュを解放できません")?
            .get(owner)
            .ok_or("保存後通知の所有がありません")?
            .value
            .clone();
        let held = handle
            .lock()
            .map_err(|_| "保存後通知の入力を確認できません")?;
        let result = body(self);
        drop(held);
        Ok(result)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn cached_meeting_for_test(&self, owner: &str) -> Result<String, String> {
        Ok(self
            .0
            .lock()
            .map_err(|_| "通知履歴のキャッシュを解放できません")?
            .get(owner)
            .ok_or("保存後通知の所有がありません")?
            .meeting
            .clone())
    }
}
