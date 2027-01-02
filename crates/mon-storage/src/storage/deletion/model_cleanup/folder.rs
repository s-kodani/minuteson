use super::*;
use crate::storage::deletion::fs::NativeProof as _;
use mon_core::operation::MaintenanceAdmission;

fn directory_proof(journal: &Journal) -> &Proof {
    journal.source.observations[0].proof.as_ref().unwrap()
}

fn tree(
    directory: &Directory,
    path: &str,
    expected: &BTreeMap<&str, &Observation>,
    remove: bool,
    check: &impl Fn() -> bool,
) -> Result<usize, String> {
    super::super::cancel(check)?;
    let mut seen = 1;
    for name in directory.names(super::super::MAX_ENTRIES)? {
        super::super::cancel(check)?;
        let relative = if path.is_empty() {
            name.clone()
        } else {
            format!("{path}/{name}")
        };
        let observation = expected
            .get(relative.as_str())
            .ok_or("整理対象に未登録の項目があります")?;
        let proof = observation
            .proof
            .as_ref()
            .ok_or("整理対象の実体がありません")?;
        if observation.entry.directory {
            let child = directory
                .child(&name)?
                .ok_or("整理対象のフォルダーが消失しました")?;
            super::super::verify_model_folder(&child, &proof.identity)?;
            seen += tree(&child, &relative, expected, remove, check)?;
            if remove {
                let empty = child.proof()?;
                drop(child);
                super::super::cancel(check)?;
                directory.unlink_checked_child(&name, true, &empty)?;
            }
        } else {
            let file = directory.regular(&name)?;
            let current = Proof::read(
                &crate::native_fs::metadata(&file).map_err(|error| error.to_string())?,
            )?;
            if !super::super::matches_model_object(directory, &name, proof, &current)? {
                return Err("整理対象のファイルが変更されています".into());
            }
            if remove {
                super::super::cancel(check)?;
                directory.unlink_checked_child(&name, false, &current)?;
            }
            seen += 1;
        }
    }
    directory.verify()?;
    Ok(seen)
}

fn transition(
    storage: &Storage,
    journal: &mut Journal,
    lease: &dyn MaintenanceAdmission,
    check: &impl Fn() -> bool,
    update: impl FnOnce(&mut Journal),
) -> Result<(), String> {
    let mut next = journal.clone();
    update(&mut next);
    save(storage, &next, Some(journal), lease, check)?;
    *journal = next;
    Ok(())
}

pub(super) fn run(
    storage: &Storage,
    journal: &mut Journal,
    lease: &dyn MaintenanceAdmission,
    check: &impl Fn() -> bool,
) -> Result<(), String> {
    use crate::storage::deletion::directory_scope;

    active(storage, lease, check)?;
    {
        let db = storage.connection.observed_lock()?;
        scope(storage, &db, journal, check)?;
    }
    let root = Path::new(&journal.models_root);
    let expected_root = directory_proof(journal).clone();
    let models = Directory::root(root)?;
    super::super::verify_model_folder(&models, &journal.source.models_root)?;
    let original = journal.source.record.package_id.clone();
    let reserved = format!(".mon-delete-cleanup-{original}-folder");
    let pending = journal
        .pending
        .as_ref()
        .map(|value| (&value.before, value.staged.as_ref()));
    directory_scope::verify(
        &models,
        &original,
        &reserved,
        Some(&expected_root),
        pending,
        journal.complete(),
    )?;
    if journal.complete() {
        return Ok(());
    }

    // Windows may pin files during hashing. Release those handles before
    // moving the parent directory, then validate the same objects by identity.
    super::super::super::verification::release_pins();
    if journal.source.directory_scope {
        let pending = journal
            .pending
            .as_ref()
            .map(|value| (value.before.clone(), value.staged.clone()));
        let record = journal.source.record.clone();
        let only_registered = || super::super::only_registered(&models, &reserved, &record, check);
        // A resumed removal that already saved the move passes no boundary.
        if pending.as_ref().is_some_and(|(_, staged)| staged.is_some()) {
            only_registered()?;
        }
        directory_scope::remove(
            &models,
            &original,
            &reserved,
            &expected_root.directory_scope(),
            pending,
            check,
            &|| storage.managed_anchor.verify(),
            |boundary| match boundary {
                // Saving also confirms the keeper, and then the names in the
                // moved folder, just before the removal.
                directory_scope::Boundary::Staged(staged) => {
                    transition(storage, journal, lease, check, |next| {
                        next.pending.as_mut().unwrap().staged = Some(staged);
                    })?;
                    only_registered()
                }
                directory_scope::Boundary::Armed(_) => {
                    Err("モデル整理のフォルダー記録が不正です".into())
                }
            },
        )?;
        return transition(storage, journal, lease, check, |next| {
            next.next = 1;
            next.pending = None;
        });
    }
    let before = expected_root.directory_scope();
    let staged = journal
        .pending
        .as_ref()
        .is_some_and(|pending| pending.staged.is_some());
    if let Some(directory) = models.child(&original)? {
        let expected = journal
            .source
            .observations
            .iter()
            .map(|item| (item.entry.relative_path.as_str(), item))
            .collect();
        super::super::verify_metadata_tree(&directory, "", &expected, check)?;
        drop(directory);
        active(storage, lease, check)?;
        models.rename_exclusive(&original, &reserved)?;
    }
    if let Some(directory) = models.child(&reserved)? {
        super::super::verify_model_folder(&directory, &before.identity)?;
        {
            let expected = journal
                .source
                .observations
                .iter()
                .map(|item| (item.entry.relative_path.as_str(), item))
                .collect();
            let found = tree(&directory, "", &expected, false, check)?;
            if !staged && found != expected.len() {
                return Err("整理対象に欠落した項目があります".into());
            }
        }
        if !staged {
            transition(storage, journal, lease, check, |next| {
                next.pending.as_mut().unwrap().staged = Some(before.clone());
            })?;
        } else {
            let db = storage.connection.observed_lock()?;
            scope(storage, &db, journal, check)?;
        }
        let expected = journal
            .source
            .observations
            .iter()
            .map(|item| (item.entry.relative_path.as_str(), item))
            .collect();
        tree(&directory, "", &expected, true, check)?;
        let empty = directory.proof()?;
        drop(directory);
        active(storage, lease, check)?;
        models.unlink_checked_child(&reserved, true, &empty)?;
    } else if !staged {
        return Err("予約済みのモデルフォルダーが消失しました".into());
    }
    models.sync()?;
    directory_scope::verify(&models, &original, &reserved, None, None, true)?;
    transition(storage, journal, lease, check, |next| {
        next.next = 1;
        next.pending = None;
    })
}
