use super::*;
use mon_admission::data_maintenance::DataMaintenanceLease;
use std::panic::{catch_unwind, AssertUnwindSafe};

#[cfg(any(unix, windows))]
pub enum AudioTarget {
    Fresh(String),
    Pending(String),
}

#[cfg(any(unix, windows))]
#[derive(Clone)]
pub enum ModelTarget {
    Fresh { package: String, review: String },
    Pending(String),
}

pub enum Work {
    Select(Kind, Result<Option<PathBuf>, String>, Option<Selection>),
    Request(Selection, Request),
    #[cfg(any(unix, windows))]
    Deletion(String, bool, Option<Selection>),
    #[cfg(any(unix, windows))]
    AudioDeletion(AudioTarget, Option<Selection>),
    #[cfg(any(unix, windows))]
    ModelDeletion(ModelTarget, PathBuf, Option<Selection>),
}

#[derive(Default)]
pub struct Completion {
    pub selection: Option<Selection>,
    pub backup: Option<BackupReceipt>,
    pub restore: Option<RestoreReceipt>,
    #[cfg(any(unix, windows))]
    pub deletion: Option<deletion::Receipt>,
    #[cfg(any(unix, windows))]
    pub audio_deletion: Option<audio_deletion::Receipt>,
    #[cfg(any(unix, windows))]
    pub model_deletion: Option<model_deletion::Receipt>,
    pub restart_required: bool,
    pub error: Option<String>,
    pub attention: bool,
    pub cancelled: bool,
}

impl Completion {
    pub fn failed(error: String) -> Self {
        Self {
            error: Some(error),
            ..Self::default()
        }
    }
}

impl Work {
    #[cfg(test)]
    pub(super) fn run(
        self,
        storage: &Storage,
        cancelled: &dyn Fn() -> bool,
        progress: &dyn Fn(&str),
    ) -> Completion {
        self.run_admitted(storage, cancelled, progress, None)
    }
    pub fn run_admitted(
        self,
        storage: &Storage,
        cancelled: &dyn Fn() -> bool,
        progress: &dyn Fn(&str),
        admission: Option<&DataMaintenanceLease>,
    ) -> Completion {
        // One concrete callback type for the storage operations below. A generic
        // callback here would copy their whole call tree once per closure type.
        let (cancelled, progress) = (&cancelled, &progress);
        match self {
            #[cfg(any(unix, windows))]
            Self::ModelDeletion(target, root, previous) => {
                let result = catch_unwind(AssertUnwindSafe(|| {
                    drop(previous);
                    progress("verifying_model_delete_scope");
                    let lease =
                        admission.ok_or("モデル削除確認に必要な共有実行排他がありません")?;
                    let p = match target {
                        ModelTarget::Fresh { package, review } => {
                            model_deletion::Prepared::fresh_directory(
                                storage, &root, &package, &review, lease, cancelled,
                            )?
                        }
                        ModelTarget::Pending(id) => model_deletion::Prepared::pending(
                            storage, &root, &id, lease, cancelled,
                        )?,
                    };
                    Ok::<_, String>(Selection::ModelDeletion(p))
                }))
                .unwrap_or_else(|_| {
                    Err("モデル削除対象の検査が停止しました。対象を保持します".into())
                });
                match result {
                    Ok(selection) => Completion {
                        selection: Some(selection),
                        restart_required: storage.restart_required(),
                        ..Completion::default()
                    },
                    Err(error) => Completion {
                        error: Some(error),
                        attention: storage.data_write_blocked(),
                        restart_required: storage.restart_required(),
                        cancelled: cancelled(),
                        ..Completion::default()
                    },
                }
            }
            #[cfg(any(unix, windows))]
            Self::AudioDeletion(target, previous) => {
                let result = catch_unwind(AssertUnwindSafe(|| {
                    drop(previous);
                    progress("verifying_audio_delete_scope");
                    let lease = admission.ok_or("音声削除確認に必要な共有実行排他がありません")?;
                    let p = match target {
                        AudioTarget::Fresh(meeting) => {
                            audio_deletion::Prepared::fresh(storage, &meeting, lease, cancelled)?
                        }
                        AudioTarget::Pending(id) => {
                            audio_deletion::Prepared::pending(storage, &id, lease, cancelled)?
                        }
                    };
                    Ok::<_, String>(Selection::AudioDeletion(p))
                }))
                .unwrap_or_else(|_| {
                    Err("音声削除対象の検査が停止しました。対象を保持します".into())
                });
                match result {
                    Ok(selection) => Completion {
                        selection: Some(selection),
                        restart_required: storage.restart_required(),
                        ..Completion::default()
                    },
                    Err(error) => Completion {
                        error: Some(error),
                        attention: storage.data_write_blocked(),
                        restart_required: storage.restart_required(),
                        cancelled: cancelled(),
                        ..Completion::default()
                    },
                }
            }
            #[cfg(any(unix, windows))]
            Self::Deletion(id, pending, previous) => {
                let result = catch_unwind(AssertUnwindSafe(|| {
                    drop(previous);
                    progress("verifying_delete_scope");
                    let p = if pending {
                        deletion::Prepared::pending(storage, &id, cancelled)?
                    } else {
                        deletion::Prepared::fresh_directory(storage, &id, cancelled)?
                    };
                    Ok::<_, String>(Selection::Deletion(p))
                }))
                .unwrap_or_else(|_| Err("削除対象の検査が停止しました。データを保持します".into()));
                match result {
                    Ok(selection) => Completion {
                        selection: Some(selection),
                        restart_required: storage.restart_required(),
                        ..Completion::default()
                    },
                    Err(error) => Completion {
                        error: Some(error),
                        attention: storage.data_write_blocked(),
                        cancelled: cancelled(),
                        restart_required: storage.restart_required(),
                        ..Completion::default()
                    },
                }
            }
            Self::Select(kind, path, previous) => {
                let result = catch_unwind(AssertUnwindSafe(|| {
                    drop(previous);
                    if cancelled() {
                        return Err("データの確認を取り消しました".into());
                    }
                    let Some(path) = path? else {
                        return Ok(None);
                    };
                    progress("verifying");
                    let selection = match kind {
                        Kind::Backup => {
                            Selection::Backup(storage.prepare_backup_destination(&path, cancelled)?)
                        }
                        Kind::Restore => Selection::Restore(
                            storage.prepare_additive_restore(&path, cancelled, progress)?,
                        ),
                        Kind::Deletion => {
                            return Err("会議または未完了削除の一覧から確認してください".into())
                        }
                        Kind::ModelDeletion => {
                            return Err("導入済みモデル一覧から確認してください".into())
                        }
                        Kind::AudioDeletion => {
                            return Err(
                                "会議または音声削除の確認待ち一覧から選択してください".into()
                            )
                        }
                    };
                    if cancelled() {
                        return Err("データの確認を取り消しました".into());
                    }
                    Ok(Some(selection))
                }))
                .unwrap_or_else(|_| {
                    Err("バックアップの確認が予期せず停止しました。選び直してください".into())
                });
                match result {
                    Ok(selection) => Completion {
                        selection,
                        ..Completion::default()
                    },
                    Err(error) => Completion {
                        error: Some(error),
                        cancelled: cancelled(),
                        ..Completion::default()
                    },
                }
            }
            Self::Request(mut selection, request) => {
                #[cfg(any(unix, windows))]
                if let Selection::ModelDeletion(prepared) = &mut selection {
                    let mut completion = Completion::default();
                    let result = catch_unwind(AssertUnwindSafe(|| -> Result<(), String> {
                        let lease =
                            admission.ok_or("モデル削除操作に必要な共有実行排他がありません")?;
                        match request.action {
                            Action::Refresh => {
                                progress("verifying_model_delete_scope");
                                prepared.refresh(storage, lease, cancelled)?;
                            }
                            Action::ReviewRemaining => {
                                progress("verifying_model_delete_scope");
                                prepared.review_remaining(
                                    storage,
                                    lease,
                                    &request.confirmation_id,
                                    cancelled,
                                )?;
                            }
                            Action::Publish | Action::DeleteIncludingUnregistered => {
                                completion.model_deletion = Some(prepared.execute(
                                    storage,
                                    lease,
                                    &request.confirmation_id,
                                    request.action == Action::DeleteIncludingUnregistered,
                                    cancelled,
                                    progress,
                                )?);
                            }
                            Action::Keep => {
                                completion.model_deletion = Some(prepared.keep(
                                    storage,
                                    lease,
                                    &request.confirmation_id,
                                    cancelled,
                                )?)
                            }
                        }
                        Ok(())
                    }));
                    match result {
                        Ok(Ok(())) => {}, Ok(Err(error)) => completion.error = Some(error),
                        Err(_) => completion.error = Some("モデル削除が予期せず停止しました。既に消したモデルは復元せず、保存済み進捗を確認してください".into()),
                    }
                    completion.restart_required = storage.restart_required();
                    completion.attention = completion.error.is_some()
                        && (storage.data_write_blocked() || prepared.preview().pending);
                    completion.cancelled =
                        completion.model_deletion.is_none() && !completion.attention && cancelled();
                    completion.selection = Some(selection);
                    return completion;
                }
                #[cfg(any(unix, windows))]
                if let Selection::AudioDeletion(prepared) = &mut selection {
                    let mut completion = Completion::default();
                    let result = catch_unwind(AssertUnwindSafe(|| -> Result<(), String> {
                        let lease =
                            admission.ok_or("音声削除操作に必要な共有実行排他がありません")?;
                        match request.action {
                            Action::Refresh => {
                                progress("verifying_audio_delete_scope");
                                prepared.refresh(storage, lease, cancelled)?;
                            }
                            Action::ReviewRemaining => {
                                progress("verifying_audio_delete_scope");
                                prepared.review_remaining(
                                    storage,
                                    lease,
                                    &request.confirmation_id,
                                    cancelled,
                                )?;
                            }
                            Action::Publish | Action::DeleteIncludingUnregistered => {
                                completion.audio_deletion = Some(prepared.execute(
                                    storage,
                                    lease,
                                    &request.confirmation_id,
                                    request.action == Action::DeleteIncludingUnregistered,
                                    cancelled,
                                    progress,
                                )?);
                            }
                            Action::Keep => {
                                completion.audio_deletion = Some(prepared.keep(
                                    storage,
                                    lease,
                                    &request.confirmation_id,
                                    cancelled,
                                )?)
                            }
                        }
                        Ok(())
                    }));
                    match result {
                        Ok(Ok(())) => {}, Ok(Err(error)) => completion.error = Some(error),
                        Err(_) => completion.error = Some("音声削除が予期せず停止しました。既に消した音声は復元せず、保存済み進捗を確認してください".into()),
                    }
                    completion.restart_required = storage.restart_required();
                    completion.attention = completion.error.is_some()
                        && (storage.data_write_blocked() || prepared.preview().pending);
                    completion.cancelled =
                        completion.audio_deletion.is_none() && !completion.attention && cancelled();
                    completion.selection = Some(selection);
                    return completion;
                }
                #[cfg(any(unix, windows))]
                if let Selection::Deletion(prepared) = &mut selection {
                    let mut completion = Completion::default();
                    let result = catch_unwind(AssertUnwindSafe(|| -> Result<(), String> {
                        match request.action {
                            Action::Refresh => prepared.refresh(storage, cancelled)?,
                            Action::ReviewRemaining => {
                                progress("verifying_delete_scope");
                                prepared.review_remaining(
                                    storage,
                                    admission.ok_or("再確認に必要な共有実行排他がありません")?,
                                    &request.confirmation_id,
                                    cancelled,
                                )?;
                            }
                            Action::Publish | Action::DeleteIncludingUnregistered => {
                                completion.deletion = Some(prepared.execute(
                                    storage,
                                    admission.ok_or("削除に必要な共有実行排他がありません")?,
                                    &request.confirmation_id,
                                    request.action == Action::DeleteIncludingUnregistered,
                                    cancelled,
                                    progress,
                                )?)
                            }
                            Action::Keep => {
                                completion.deletion = Some(
                                    prepared.keep(
                                        storage,
                                        admission
                                            .ok_or("保持・中止に必要な共有実行排他がありません")?,
                                        &request.confirmation_id,
                                        cancelled,
                                    )?,
                                )
                            }
                        }
                        Ok(())
                    }));
                    match result { Ok(Ok(()))=>{},Ok(Err(error))=>completion.error=Some(error),Err(_)=>completion.error=Some("削除処理が予期せず停止しました。既に消したデータは復元せず、保存済み進捗を確認してください".into()) }
                    completion.restart_required = storage.restart_required();
                    completion.attention = completion.error.is_some()
                        && (storage.data_write_blocked() || prepared.preview().pending);
                    completion.cancelled =
                        completion.deletion.is_none() && !completion.attention && cancelled();
                    completion.selection = Some(selection);
                    return completion;
                }
                let mut completion = Completion::default();
                let result = catch_unwind(AssertUnwindSafe(|| -> Result<(), String> {
                    match (&mut selection, request.action) {
                        (Selection::Backup(prepared), Action::Publish) => {
                            match prepared.publish(storage, &request.confirmation_id, cancelled) {
                                Ok(receipt) => completion.backup = Some(receipt),
                                Err(error) => {
                                    // Renamed but not fully acknowledged is terminal: never
                                    // retry an overwrite from this same operation.
                                    completion.attention = error.published;
                                    return Err(error.message);
                                }
                            }
                        }
                        (Selection::Restore(prepared), Action::Refresh) => {
                            prepared.refresh(storage, cancelled, progress)?;
                        }
                        (Selection::Restore(prepared), Action::Publish) => {
                            completion.restore = Some(prepared.publish(
                                storage,
                                &request.confirmation_id,
                                cancelled,
                                progress,
                            )?);
                        }
                        _ => return Err("このデータ操作は再確認できません".into()),
                    }
                    Ok(())
                }));
                match result {
                    Ok(Err(error)) => {
                        completion.error = Some(error);
                        completion.cancelled = cancelled();
                    }
                    Err(_) => {
                        completion.error = Some("データ処理が予期せず停止しました。公開済みの可能性があります。結果を確認してください".into());
                        // Restore can query its durable batch on retry. Backup
                        // panic may have crossed rename before caching an outcome.
                        completion.attention = matches!(selection, Selection::Backup(_));
                    }
                    Ok(Ok(())) => {
                        completion.cancelled = completion.backup.is_none()
                            && completion.restore.is_none()
                            && cancelled();
                    }
                }
                completion.selection = Some(selection);
                completion
            }
        }
    }
}
