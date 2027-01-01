//! Optional source cleanup is authorized only by the active local cutover.
//! A portable result contains no capability to remove files on this machine.
use super::*;
use crate::storage::deletion::salvage_source::{managed_audio, Target};
use mon_contracts::{SalvageSourceCleanup, SalvageSourceCleanupState as CleanupState};
use mon_native::identity::Proof;
use std::collections::BTreeSet;
use std::sync::atomic::Ordering;

const MANIFEST: &str = ".salvage-source-cleanup.json";
const PROGRESS: &str = ".salvage-source-cleanup-progress.json";
const PROGRESS_LIMIT: u64 = 4096;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u8,
    operation: String,
    source: OwnedDirectory,
    destination: Root,
    folder: OwnedDirectory,
    database_files: usize,
    targets: Vec<Target>,
}

impl Manifest {
    fn validate(&self, operation: &str, root: &Root) -> Result<(), String> {
        absolute(&self.source.path)?;
        if self.version != 1
            || self.operation != operation
            || self.destination != *root
            || self.destination.path.parent() != Some(self.folder.path.as_path())
            || overlaps(&self.source.path, &root.path)
            || self.source.identity == root.directory
            || !(1..=CONTROL.len()).contains(&self.database_files)
            || self.database_files > self.targets.len()
            || self
                .targets
                .first()
                .is_none_or(|t| t.relative != CONTROL[0])
        {
            return Err("元データの削除対象と復元先が一致しません".into());
        }
        let mut paths = BTreeSet::new();
        for (index, target) in self.targets.iter().enumerate() {
            target.validate(self.source.identity.device)?;
            if !paths.insert(target.relative.as_str())
                || if index < self.database_files {
                    !CONTROL.contains(&target.relative.as_str())
                } else {
                    !managed_audio(&target.relative)
                }
            {
                return Err("元の保存先で削除できるファイルを確認できませんでした".into());
            }
        }
        self.folder.verify()
    }

    fn view(&self, cursor: Option<&Cursor>) -> Result<SalvageSourceCleanup, String> {
        Ok(SalvageSourceCleanup {
            source_root: self
                .source
                .path
                .to_str()
                .ok_or("復元元を表示できません")?
                .into(),
            database_files: self.database_files.try_into().map_err(err)?,
            audio_files: (self.targets.len() - self.database_files)
                .try_into()
                .map_err(err)?,
            retained_audio_files: cursor
                .map(|cursor| cursor.retained_audio_files)
                .filter(|count| *count > 0),
            state: match cursor {
                None => CleanupState::Available,
                Some(c) if c.next == self.targets.len() => CleanupState::Completed,
                Some(_) => CleanupState::Interrupted,
            },
        })
    }

    fn preflight(&self, cancelled: &impl Fn() -> bool) -> Result<(), String> {
        self.verify_controls(0, false)?;
        for (index, target) in self.targets[..self.database_files].iter().enumerate() {
            check_cleanup_cancel(cancelled)?;
            let (parent, leaf) = target.parent(&self.source.path)?;
            if parent.observe(leaf)?.as_ref() != Some(&target.proof)
                || parent.observe(&self.reserved(index))?.is_some()
            {
                return Err(
                    "元の会議データが確認したときと異なるため、削除を始められませんでした".into(),
                );
            }
        }
        Ok(())
    }

    fn verify_controls(&self, next: usize, active: bool) -> Result<(), String> {
        for name in CONTROL {
            let position = self.targets[..self.database_files]
                .iter()
                .position(|target| target.relative == name);
            if active && position == Some(next) {
                continue;
            }
            let expected = position
                .filter(|index| *index >= next)
                .map(|index| &self.targets[index]);
            if Target::capture(&self.source.path, name)?.as_ref() != expected {
                return Err("元の会議データが確認したときと異なるため、削除を止めました".into());
            }
        }
        Ok(())
    }

    fn verify_model_boundary(&self, binding: &ModelBinding) -> Result<(), String> {
        let models = binding.models_root();
        if overlaps(&self.source.path, models) {
            return Err(
                "元の保存先と現在のモデルの保存先が重なっているため、削除できません".into(),
            );
        }
        self.folder.verify()?;
        match native_fs::symlink_metadata(models) {
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    && models.parent() == Some(self.folder.path.as_path()) =>
            {
                // A missing sibling of the current meeting store cannot hold
                // model files. Keep the parent bound while checking absence.
                self.folder.verify()
            }
            _ => binding.verify_models(),
        }
    }

    fn reserved(&self, index: usize) -> String {
        format!(".mon-delete-salvage-{}-{index}", self.operation)
    }
}

fn overlaps(left: &Path, right: &Path) -> bool {
    left.starts_with(right) || right.starts_with(left)
}

fn check_cleanup_cancel(cancelled: &impl Fn() -> bool) -> Result<(), String> {
    if cancelled() {
        return Err("元データの削除を中断しました。復元結果から削除状態を確認してください".into());
    }
    Ok(())
}

fn same_observation(proof: &Proof, observed: &Observed) -> bool {
    proof.identity.registered().is_ok_and(|identity| {
        identity
            == (
                observed.identity.device,
                observed.identity.inode,
                observed.identity.birth_ns,
            )
    }) && proof.size == observed.len
        && (proof.modified_seconds, proof.modified_nanos) == observed.modified
}

pub(super) fn prepare(
    operation_id: &str,
    snapshot: Option<&[Option<Observed>]>,
    source: &OwnedDirectory,
    folder: &OwnedDirectory,
    destination: &Root,
    plan: &Plan,
    cancelled: &impl Fn() -> bool,
) -> Result<Option<String>, String> {
    let Some(snapshot) = snapshot else {
        return Ok(None);
    };
    let mut targets = Vec::new();
    for (name, observed) in CONTROL.iter().zip(snapshot) {
        let Ok(target) = Target::capture(&source.path, name) else {
            // A copy can be rescued even when the original has different
            // ownership. Do not offer cleanup in that case.
            return Ok(None);
        };
        match (target, observed) {
            (Some(target), Some(observed)) if same_observation(&target.proof, observed) => {
                targets.push(target);
            }
            (None, None) => {}
            _ => return Ok(None),
        }
    }
    let database_files = targets.len();
    let mut seen = BTreeSet::new();
    for target in plan.copied_source_audio() {
        check_cancel(cancelled)?;
        if seen.insert(target.relative.as_str())
            && Target::capture(&source.path, &target.relative)
                .is_ok_and(|now| now.as_ref() == Some(target))
        {
            let mut target = target.clone();
            // The saved plan may come from an earlier version.
            target.proof.drop_retired();
            targets.push(target);
        }
    }
    let manifest = Manifest {
        version: 1,
        operation: operation_id.into(),
        source: source.clone(),
        destination: destination.clone(),
        folder: folder.clone(),
        database_files,
        targets,
    };
    manifest.validate(operation_id, destination)?;
    let bytes = serde_json::to_vec(&manifest).map_err(err)?;
    if bytes.len() as u64 > PLAN_LIMIT {
        return Ok(None);
    }
    replace_owned_file(folder, MANIFEST, &bytes)?;
    Ok(Some(hash(&bytes)))
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
enum Boundary {
    Armed,
    Staged(Proof),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    manifest: String,
    next: usize,
    boundary: Option<Boundary>,
    #[serde(default)]
    retained_audio_files: u32,
}

impl Cursor {
    fn read(manifest: &Manifest, digest: &str) -> Result<Option<Self>, String> {
        manifest.folder.verify()?;
        let path = manifest.folder.path.join(PROGRESS);
        if !exists(&path)? {
            return Ok(None);
        }
        let value: Self =
            serde_json::from_slice(&reset::read_private(&path, PROGRESS_LIMIT)?).map_err(err)?;
        if value.manifest != digest
            || value.next > manifest.targets.len()
            || (value.next == manifest.targets.len() && value.boundary.is_some())
            || value.retained_audio_files as usize
                > value.next.saturating_sub(manifest.database_files)
        {
            return Err("元データの削除進捗が対象と一致しません".into());
        }
        if let Some(Boundary::Staged(ref proof)) = value.boundary {
            proof.validate(false)?;
            if !proof.matches_after_rename(&manifest.targets[value.next].proof) {
                return Err(
                    "削除途中のファイルが確認したときと異なるため、削除を続けられません".into(),
                );
            }
        }
        Ok(Some(value))
    }

    fn save(&self, manifest: &Manifest, previous: Option<&Self>) -> Result<(), String> {
        let folder = &manifest.folder;
        folder.verify()?;
        #[cfg(test)]
        RECORDS.set(RECORDS.get() + 1);
        let temporary = folder
            .path
            .join(format!(".salvage-cleanup-{}.tmp", Uuid::new_v4()));
        reset::write_new(&temporary, &serde_json::to_vec(self).map_err(err)?)?;
        let result = (|| {
            folder.verify()?;
            if Self::read(manifest, &self.manifest)?.as_ref() != previous {
                return Err("元データの削除進捗が変更されています".into());
            }
            reset::rename(&temporary, &folder.path.join(PROGRESS), previous.is_some())
        })();
        if result.is_err() {
            let expected = serde_json::to_vec(self).map_err(err)?;
            remove_matching_file(&temporary, |actual| actual == expected)?;
        }
        result
    }

    fn transition(
        &mut self,
        manifest: &Manifest,
        update: impl FnOnce(&mut Self),
    ) -> Result<(), String> {
        let mut next = self.clone();
        update(&mut next);
        next.save(manifest, Some(self))?;
        *self = next;
        Ok(())
    }

    /// 今の1件を終える。次が音声なら、この記録が次の1件の Armed を兼ねる
    /// （音声の記録は1件につき1回）。DBの制御ファイルは段階ごとに記録する。
    fn finish_target(&mut self, manifest: &Manifest, retained: bool) -> Result<(), String> {
        self.transition(manifest, |next| {
            next.next += 1;
            next.boundary = (manifest.database_files..manifest.targets.len())
                .contains(&next.next)
                .then_some(Boundary::Armed);
            // The manifest's audio count already fits in the public u32 view.
            next.retained_audio_files += u32::from(retained);
        })?;
        match self.boundary {
            Some(_) => cleanup_checkpoint("armed"),
            None => Ok(()),
        }
    }
}

impl Bootstrap {
    fn source_cleanup_manifest(
        &self,
        state: &State,
        operation_id: &str,
    ) -> Result<Option<(Manifest, String)>, String> {
        let Some(record) = state.loaded.as_ref().map(|loaded| &loaded.record) else {
            return Ok(None);
        };
        let Some(selection) = &record.salvage else {
            return Ok(None);
        };
        let Some(digest) = &selection.source_cleanup_sha256 else {
            return Ok(None);
        };
        if selection.operation_id != operation_id
            || record.origin != Origin::Salvaged
            || record.pending_move.is_some()
            || self.restart_required.load(Ordering::Acquire)
            || self.selected != record.current.path
            || self.models_root != selection.models
        {
            return Ok(None);
        }
        self.guard(state)?;
        record.current.verify()?;
        let parent = record
            .current
            .path
            .parent()
            .ok_or("復元先の親がありません")?;
        let bytes = reset::read_private(&parent.join(MANIFEST), PLAN_LIMIT)?;
        if hash(&bytes) != *digest {
            return Err("元データの削除対象が変更されています".into());
        }
        let manifest: Manifest = serde_json::from_slice(&bytes).map_err(err)?;
        manifest.validate(operation_id, &record.current)?;
        let binding = self
            .restored_models
            .as_ref()
            .ok_or("現在のモデル保存先を確認できません")?;
        manifest.verify_model_boundary(binding)?;
        Ok(Some((manifest, digest.clone())))
    }

    pub fn salvage_source_cleanup(
        &self,
        operation_id: &str,
    ) -> Result<Option<SalvageSourceCleanup>, String> {
        let state = self.state.lock().map_err(err)?;
        let Some((manifest, digest)) = self.source_cleanup_manifest(&state, operation_id)? else {
            return Ok(None);
        };
        let cursor = Cursor::read(&manifest, &digest)?;
        Ok(Some(manifest.view(cursor.as_ref())?))
    }

    pub fn delete_salvage_source(
        &self,
        operation_id: &str,
        cancelled: &impl Fn() -> bool,
    ) -> Result<SalvageSourceCleanup, String> {
        let state = self.state.lock().map_err(err)?;
        let (manifest, digest) = self
            .source_cleanup_manifest(&state, operation_id)?
            .ok_or("現在の復元先に対応する元データの削除記録がありません")?;
        let existing = Cursor::read(&manifest, &digest)?;
        // 開始の時点で記録が Armed だった音声の1件は、削除の後に次の記録を書く前に
        // 止まった可能性がある。この実行で書いた Armed には当てはめない。
        let resumed = existing
            .as_ref()
            .filter(|cursor| {
                cursor.next >= manifest.database_files && cursor.boundary == Some(Boundary::Armed)
            })
            .map(|cursor| cursor.next);
        if existing
            .as_ref()
            .is_some_and(|cursor| cursor.next == manifest.targets.len())
        {
            return manifest.view(existing.as_ref());
        }
        check_cleanup_cancel(cancelled)?;
        manifest.source.verify()?;
        let lease = reset::RootLease::acquire_for_salvage(&manifest.source.path)?;
        let binding = self
            .restored_models
            .as_ref()
            .ok_or("現在のモデル保存先を確認できません")?;
        let guard = || {
            self.guard(&state)?;
            manifest.destination.verify()?;
            manifest.folder.verify()?;
            manifest.source.verify()?;
            manifest.verify_model_boundary(binding)?;
            lease.verify(&manifest.source.path)
        };
        let mut cursor = if let Some(existing) = existing {
            existing
        } else {
            crate::operation_observation::stage(
                "checking_salvage_source",
                Some(manifest.database_files as u64),
                "files",
            );
            manifest.preflight(cancelled)?;
            check_cleanup_cancel(cancelled)?;
            guard()?;
            let consent = Cursor {
                manifest: digest,
                next: 0,
                boundary: None,
                retained_audio_files: 0,
            };
            consent.save(&manifest, None)?;
            consent
        };
        crate::operation_observation::report(
            "deleting_salvage_source",
            cursor.next as u64,
            manifest.targets.len() as u64,
            "files",
        );
        while let Some(target) = manifest.targets.get(cursor.next) {
            check_cleanup_cancel(cancelled)?;
            guard()?;
            manifest.verify_controls(cursor.next, cursor.boundary.is_some())?;
            let resumed = resumed == Some(cursor.next);
            if cursor.next >= manifest.database_files
                && !can_remove_audio(&manifest, &cursor, target, resumed)
            {
                cursor.finish_target(&manifest, true)?;
            } else {
                remove_target(&manifest, &mut cursor, target, resumed)?;
            }
            crate::operation_observation::advance(1);
        }
        manifest.view(Some(&cursor))
    }
}

fn can_remove_audio(manifest: &Manifest, cursor: &Cursor, target: &Target, resumed: bool) -> bool {
    let observe = || {
        let (parent, leaf) = target.parent(&manifest.source.path)?;
        Ok::<_, String>((
            parent.observe(leaf)?,
            parent.observe(&manifest.reserved(cursor.next))?,
        ))
    };
    let Ok((original, reserved)) = observe() else {
        return false;
    };
    match (&cursor.boundary, original, reserved) {
        (None | Some(Boundary::Armed), Some(original), None) => original == target.proof,
        (Some(Boundary::Armed), None, Some(staged)) => staged.matches_after_rename(&target.proof),
        (Some(Boundary::Armed), None, None) => resumed,
        (Some(Boundary::Staged(expected)), None, Some(staged)) => expected == &staged,
        (Some(Boundary::Staged(_)), None, None) => true,
        _ => false,
    }
}

/// `resumed` は、開始の時点で記録が Armed だった音声の1件。
fn remove_target(
    manifest: &Manifest,
    cursor: &mut Cursor,
    target: &Target,
    resumed: bool,
) -> Result<(), String> {
    let (parent, leaf) = target.parent(&manifest.source.path)?;
    let reserved = manifest.reserved(cursor.next);
    if cursor.boundary.is_none() {
        if parent.observe(leaf)?.as_ref() != Some(&target.proof)
            || parent.observe(&reserved)?.is_some()
        {
            return Err("元のファイルが確認したときと異なるため、削除を止めました".into());
        }
        cursor.transition(manifest, |next| next.boundary = Some(Boundary::Armed))?;
        cleanup_checkpoint("armed")?;
    }
    let staged = match &cursor.boundary {
        Some(Boundary::Staged(staged)) => staged.clone(),
        _ => {
            let renamed = match (parent.observe(leaf)?, parent.observe(&reserved)?) {
                (Some(original), None) if original == target.proof => {
                    parent.reserve(leaf, &reserved)?;
                    cleanup_checkpoint("reserved")?;
                    true
                }
                (None, Some(staged)) if staged.matches_after_rename(&target.proof) => {
                    parent.sync()?;
                    false
                }
                // 削除の後、次の記録を書く前に止まった。
                (None, None) if resumed => {
                    parent.sync()?;
                    return cursor.finish_target(manifest, false);
                }
                _ => return Err("削除途中のファイルを確認できないため、削除を止めました".into()),
            };
            let staged = match parent.observe(&reserved) {
                Ok(Some(staged)) if staged.matches_after_rename(&target.proof) => staged,
                other => {
                    if renamed {
                        // A raced replacement is never unlinked. Move it back only
                        // when the original name is still vacant.
                        let _ = parent.reserve(&reserved, leaf);
                    }
                    return Err(other.err().unwrap_or_else(|| {
                        "削除途中のファイルが変わったため、削除を止めました".into()
                    }));
                }
            };
            // 音声は予約名への変更を記録しない。中断後は Armed の記録と2つの名前から再開する。
            if cursor.next < manifest.database_files {
                cursor.transition(manifest, |next| {
                    next.boundary = Some(Boundary::Staged(staged.clone()))
                })?;
                cleanup_checkpoint("staged")?;
            }
            staged
        }
    };
    if parent.observe(leaf)?.is_some() {
        return Err("元の名前に別のファイルが作成されています。削除を停止しました".into());
    }
    match parent.observe(&reserved)? {
        Some(actual) if actual == staged => {
            parent.remove(&reserved, &staged)?;
            // 削除をディスクへ反映してから次を記録する。macOS の remove は同期まで行う。
            #[cfg(windows)]
            parent.sync()?;
        }
        None => parent.sync()?,
        Some(_) => return Err("削除途中のファイルが変わったため、削除を続けられません".into()),
    }
    cleanup_checkpoint("removed")?;
    cursor.finish_target(manifest, false)
}

#[cfg(not(test))]
fn cleanup_checkpoint(_: &str) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
thread_local! {
    static INTERRUPT_AT: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
    /// 中断する点を、何回通り過ぎてから止めるか。
    static INTERRUPT_SKIP: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static RECORDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn cleanup_checkpoint(phase: &str) -> Result<(), String> {
    if INTERRUPT_AT.get() != Some(phase) {
        return Ok(());
    }
    match INTERRUPT_SKIP.get().checked_sub(1) {
        Some(left) => {
            INTERRUPT_SKIP.set(left);
            Ok(())
        }
        None => Err("simulated source cleanup interruption".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn committed(base: &Path) -> (PathBuf, PathBuf, PathBuf, String) {
        let (config, app_data, source) = super::super::tests::source(base);
        std::fs::write(source.join("unrelated.wav"), b"user file").unwrap();
        std::fs::create_dir_all(app_data.join("models")).unwrap();
        std::fs::write(app_data.join("models/unrelated"), b"old models").unwrap();
        let id = rescue(base, &config, &app_data, &source);
        (config, app_data, source, id)
    }

    fn rescue(base: &Path, config: &Path, app_data: &Path, source: &Path) -> String {
        let destination = base.join("destination");
        reset::create_directory(&destination).unwrap();
        let mut session = Session::open(config, app_data).unwrap();
        assert!(session
            .b
            .salvage_source_cleanup(&session.journal.operation_id)
            .unwrap()
            .is_none());
        session.select(destination, false).unwrap();
        let id = session
            .inspect(&|| false)
            .unwrap()
            .preview
            .unwrap()
            .operation_id;
        session.commit(&id, &|| false).unwrap();
        assert!(source.join(CONTROL[0]).is_file());
        session.leave().unwrap();
        assert!(source.join(CONTROL[0]).is_file());
        id
    }

    /// 音声 `audio` 件を持つ保存先を復元し、元データの削除を待つ状態にする。
    fn committed_with_audio(base: &Path, audio: usize) -> (PathBuf, PathBuf, PathBuf, String) {
        let config = base.join("config");
        let app_data = base.join("application");
        let b = Bootstrap::open(&config, &app_data).unwrap();
        let storage = b.open_storage().unwrap();
        let source = storage.root().to_owned();
        for index in 0..audio {
            salvage::seed_cleanup_audio_fixture(&storage, &format!("cleanup-audio-{index}"));
        }
        storage.keep_sqlite_controls_on_close(true).unwrap();
        b.request_salvage().unwrap();
        drop(storage);
        drop(b);
        let id = rescue(base, &config, &app_data, &source);
        (config, app_data, source, id)
    }

    fn planned(b: &Bootstrap, id: &str) -> (Manifest, String) {
        b.source_cleanup_manifest(&b.state.lock().unwrap(), id)
            .unwrap()
            .unwrap()
    }

    /// `checkpoint` を `skip` 回通り過ぎた所で止める。点の番号は対象の番号と同じ。
    fn interrupt(b: &Bootstrap, id: &str, checkpoint: &'static str, skip: usize) {
        INTERRUPT_AT.set(Some(checkpoint));
        INTERRUPT_SKIP.set(skip);
        let interrupted = b.delete_salvage_source(id, &|| false);
        INTERRUPT_AT.set(None);
        assert!(
            interrupted
                .as_ref()
                .is_err_and(|error| error.contains("simulated")),
            "{checkpoint} {skip}: {interrupted:?}"
        );
    }

    #[test]
    fn source_cleanup_writes_one_record_for_each_audio_file() {
        let temp = tempfile::tempdir().unwrap();
        let (config, app_data, _, id) =
            committed_with_audio(&temp.path().canonicalize().unwrap(), 3);
        let b = Bootstrap::open(&config, &app_data).unwrap();
        let (manifest, _) = planned(&b, &id);
        let database = manifest.database_files;
        assert_eq!(manifest.targets.len() - database, 3);
        RECORDS.set(0);
        b.delete_salvage_source(&id, &|| false).unwrap();
        // 同意の1回、DBの制御ファイルは3回ずつ、音声は1回ずつ。
        assert_eq!(RECORDS.get(), 1 + 3 * database + 3);
    }

    #[test]
    fn source_cleanup_resumes_database_and_audio_boundaries() {
        let mut points = Vec::new();
        {
            let temp = tempfile::tempdir().unwrap();
            let (config, app_data, _, id) =
                committed_with_audio(&temp.path().canonicalize().unwrap(), 2);
            let b = Bootstrap::open(&config, &app_data).unwrap();
            let database = planned(&b, &id).0.database_files;
            // DBの最初と最後（完了の記録が最初の音声の Armed を兼ねる）、音声の2件。
            for index in [0, database - 1] {
                points.extend(["armed", "reserved", "staged", "removed"].map(|p| (p, index)));
            }
            for index in [database, database + 1] {
                points.extend(["armed", "reserved", "removed"].map(|p| (p, index)));
            }
        }
        for (checkpoint, index) in points {
            let temp = tempfile::tempdir().unwrap();
            let (config, app_data, source, id) =
                committed_with_audio(&temp.path().canonicalize().unwrap(), 2);
            let b = Bootstrap::open(&config, &app_data).unwrap();
            let (manifest, _) = planned(&b, &id);
            interrupt(&b, &id, checkpoint, index);
            drop(b);

            let b = Bootstrap::open(&config, &app_data).unwrap();
            let finished = b.delete_salvage_source(&id, &|| false).unwrap();
            assert_eq!(finished.state, CleanupState::Completed);
            assert_eq!(finished.retained_audio_files, None, "{checkpoint} {index}");
            for target in &manifest.targets {
                assert!(
                    !source.join(&target.relative).exists(),
                    "{checkpoint} {index}"
                );
            }
        }
    }

    /// 中断している間に消えたファイル。再開の時点で Armed の音声の1件だけを削除済みに数える。
    #[test]
    fn source_cleanup_counts_only_the_resumed_audio_file_as_removed() {
        for interrupted in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let (config, app_data, source, id) =
                committed_with_audio(&temp.path().canonicalize().unwrap(), 2);
            let b = Bootstrap::open(&config, &app_data).unwrap();
            let (manifest, _) = planned(&b, &id);
            let database = manifest.database_files;
            if interrupted {
                interrupt(&b, &id, "armed", database);
            }
            for target in &manifest.targets[database..] {
                std::fs::remove_file(source.join(&target.relative)).unwrap();
            }
            let finished = b.delete_salvage_source(&id, &|| false).unwrap();
            assert_eq!(finished.state, CleanupState::Completed);
            // 2件目の Armed はこの実行で書くので、残した音声に数える。
            assert_eq!(
                finished.retained_audio_files,
                Some(if interrupted { 1 } else { 2 })
            );
        }

        // DBの制御ファイルは、Armed の再開で両方の名前に無ければ止める。
        let temp = tempfile::tempdir().unwrap();
        let (config, app_data, source, id) =
            committed_with_audio(&temp.path().canonicalize().unwrap(), 1);
        let b = Bootstrap::open(&config, &app_data).unwrap();
        interrupt(&b, &id, "armed", 0);
        std::fs::remove_file(source.join(CONTROL[0])).unwrap();
        assert!(b.delete_salvage_source(&id, &|| false).is_err());
        assert!(source
            .join(&planned(&b, &id).0.targets.last().unwrap().relative)
            .is_file());
    }

    #[test]
    fn source_cleanup_counts_a_retained_audio_file_once_after_interruption() {
        let temp = tempfile::tempdir().unwrap();
        let (config, app_data, source, id) =
            committed_with_audio(&temp.path().canonicalize().unwrap(), 2);
        let b = Bootstrap::open(&config, &app_data).unwrap();
        let (manifest, _) = planned(&b, &id);
        let database = manifest.database_files;
        let changed = source.join(&manifest.targets[database].relative);
        std::fs::write(&changed, b"changed since restoration").unwrap();
        // 1件目を残した記録（2件目の Armed）を書いた直後に止める。
        interrupt(&b, &id, "armed", database + 1);
        assert_eq!(
            b.salvage_source_cleanup(&id)
                .unwrap()
                .unwrap()
                .retained_audio_files,
            Some(1)
        );
        drop(b);

        let b = Bootstrap::open(&config, &app_data).unwrap();
        let finished = b.delete_salvage_source(&id, &|| false).unwrap();
        assert_eq!(finished.state, CleanupState::Completed);
        assert_eq!(finished.retained_audio_files, Some(1));
        assert_eq!(
            std::fs::read(changed).unwrap(),
            b"changed since restoration"
        );
        assert!(!source
            .join(&manifest.targets[database + 1].relative)
            .exists());
    }

    /// 以前の版は、音声も段階なし→Armed→Staged→次の段階なし、と記録した。
    #[test]
    fn source_cleanup_continues_audio_records_of_an_earlier_version() {
        for (record, removed, retained) in [
            ("none", false, None),
            ("none", true, Some(1)),
            ("armed", false, None),
            ("staged", false, None),
            ("staged", true, None),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let writing = mon_native::identity::earlier_format::writing();
            let (config, app_data, source, id) =
                committed_with_audio(&temp.path().canonicalize().unwrap(), 1);
            let b = Bootstrap::open(&config, &app_data).unwrap();
            let (manifest, digest) = planned(&b, &id);
            let index = manifest.database_files;
            // DBの完了まで進め、以前の版が残した記録に置き換える。
            interrupt(&b, &id, "armed", index);
            let current = Cursor::read(&manifest, &digest).unwrap().unwrap();
            let target = &manifest.targets[index];
            let (parent, leaf) = target.parent(&source).unwrap();
            let reserved = manifest.reserved(index);
            let boundary = match record {
                "none" => {
                    if removed {
                        std::fs::remove_file(source.join(&target.relative)).unwrap();
                    }
                    None
                }
                "armed" => {
                    parent.reserve(leaf, &reserved).unwrap();
                    Some(Boundary::Armed)
                }
                _ => {
                    parent.reserve(leaf, &reserved).unwrap();
                    let staged = parent.observe(&reserved).unwrap().unwrap();
                    if removed {
                        parent.remove(&reserved, &staged).unwrap();
                    }
                    Some(Boundary::Staged(staged))
                }
            };
            Cursor {
                boundary,
                ..current.clone()
            }
            .save(&manifest, Some(&current))
            .unwrap();
            drop(writing);
            if record == "staged" {
                let saved = std::fs::read_to_string(manifest.folder.path.join(PROGRESS)).unwrap();
                assert!(saved.contains("\"changeSeconds\""), "{saved}");
            }
            drop(b);

            let b = Bootstrap::open(&config, &app_data).unwrap();
            let finished = b.delete_salvage_source(&id, &|| false).unwrap();
            assert_eq!(
                finished.state,
                CleanupState::Completed,
                "{record} {removed}"
            );
            assert_eq!(
                finished.retained_audio_files, retained,
                "{record} {removed}"
            );
            assert!(!source.join(&target.relative).exists());
            assert!(parent.observe(&reserved).unwrap().is_none());
        }
    }

    #[test]
    fn source_cleanup_is_explicit_local_and_resumes_every_removal_boundary() {
        for checkpoint in ["armed", "reserved", "staged", "removed"] {
            let temp = tempfile::tempdir().unwrap();
            let (config, app_data, source, id) = committed(&temp.path().canonicalize().unwrap());
            let b = Bootstrap::open(&config, &app_data).unwrap();
            let ready = b.salvage_source_cleanup(&id).unwrap().unwrap();
            assert_eq!(ready.state, CleanupState::Available);
            assert!(ready.database_files >= 1);
            assert_eq!(ready.audio_files, 0);
            assert!(b
                .salvage_source_cleanup(&Uuid::new_v4().to_string())
                .unwrap()
                .is_none());
            INTERRUPT_AT.set(Some(checkpoint));
            let interrupted = b.delete_salvage_source(&id, &|| false);
            INTERRUPT_AT.set(None);
            assert!(interrupted
                .err()
                .is_some_and(|error| error.contains("simulated")));
            drop(b);

            let b = Bootstrap::open(&config, &app_data).unwrap();
            assert_eq!(
                b.salvage_source_cleanup(&id).unwrap().unwrap().state,
                CleanupState::Interrupted
            );
            let storage = b.open_storage().unwrap();
            assert!(storage.has_current_salvage_result(&id).unwrap());
            let finished = b.delete_salvage_source(&id, &|| false).unwrap();
            assert_eq!(finished.state, CleanupState::Completed);
            assert_eq!(b.delete_salvage_source(&id, &|| false).unwrap(), finished);
            assert!(CONTROL.iter().all(|name| !source.join(name).exists()));
            assert!(source.join(".mon-startup-reset.lock").exists());
            assert_eq!(
                std::fs::read(source.join("unrelated.wav")).unwrap(),
                b"user file"
            );
            assert_eq!(
                std::fs::read(app_data.join("models/unrelated")).unwrap(),
                b"old models"
            );
            assert_eq!(storage.list_meetings().unwrap().len(), 1);
        }
    }

    /// A rescue and an interrupted cleanup left by the version that still wrote
    /// the change time.
    #[test]
    fn source_cleanup_continues_records_of_an_earlier_version() {
        for checkpoint in ["armed", "reserved", "staged", "removed"] {
            let temp = tempfile::tempdir().unwrap();
            let writing = mon_native::identity::earlier_format::writing();
            let (config, app_data, source, id) = committed(&temp.path().canonicalize().unwrap());
            let b = Bootstrap::open(&config, &app_data).unwrap();
            INTERRUPT_AT.set(Some(checkpoint));
            let interrupted = b.delete_salvage_source(&id, &|| false);
            INTERRUPT_AT.set(None);
            assert!(interrupted
                .err()
                .is_some_and(|error| error.contains("simulated")));
            drop(b);
            drop(writing);
            let manifest = std::fs::read_to_string(
                temp.path()
                    .canonicalize()
                    .unwrap()
                    .join("destination")
                    .join(format!("MinutesOn-salvage-{id}"))
                    .join("output")
                    .join(MANIFEST),
            )
            .unwrap();
            assert!(manifest.contains("\"changeSeconds\""), "{manifest}");

            let b = Bootstrap::open(&config, &app_data).unwrap();
            assert_eq!(
                b.delete_salvage_source(&id, &|| false).unwrap().state,
                CleanupState::Completed,
                "{checkpoint}"
            );
            assert!(CONTROL.iter().all(|name| !source.join(name).exists()));
        }
    }

    /// The plan was checked before the update and committed after it.
    #[test]
    fn source_cleanup_prepared_from_an_earlier_plan_does_not_carry_the_change_time() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let config = base.join("config");
        let app_data = base.join("application");
        let b = Bootstrap::open(&config, &app_data).unwrap();
        let storage = b.open_storage().unwrap();
        let source = storage.root().to_owned();
        let relative = salvage::seed_cleanup_audio_fixture(&storage, "earlier-plan-audio");
        let original = source.join(relative);
        storage.keep_sqlite_controls_on_close(true).unwrap();
        b.request_salvage().unwrap();
        drop(storage);
        drop(b);
        let destination = base.join("destination");
        reset::create_directory(&destination).unwrap();
        let mut session = Session::open(&config, &app_data).unwrap();
        session.select(destination.clone(), false).unwrap();
        let writing = mon_native::identity::earlier_format::writing();
        let id = session
            .inspect(&|| false)
            .unwrap()
            .preview
            .unwrap()
            .operation_id;
        drop(writing);
        session.commit(&id, &|| false).unwrap();
        session.leave().unwrap();
        drop(session);
        let manifest = std::fs::read_to_string(
            destination
                .join(format!("MinutesOn-salvage-{id}"))
                .join("output")
                .join(MANIFEST),
        )
        .unwrap();
        assert!(!manifest.contains("\"changeSeconds\""), "{manifest}");
        let b = Bootstrap::open(&config, &app_data).unwrap();
        let status = b.salvage_source_cleanup(&id).unwrap().unwrap();
        assert_eq!(status.audio_files, 1);
        assert_eq!(
            b.delete_salvage_source(&id, &|| false).unwrap().state,
            CleanupState::Completed,
        );
        assert!(!original.exists());
    }

    #[test]
    fn source_cleanup_removes_copied_managed_audio_and_keeps_unregistered_audio() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let config = base.join("config");
        let app_data = base.join("application");
        let b = Bootstrap::open(&config, &app_data).unwrap();
        let storage = b.open_storage().unwrap();
        let source = storage.root().to_owned();
        let relative = salvage::seed_cleanup_audio_fixture(&storage, "source-cleanup-audio");
        assert!(managed_audio(&relative), "{relative}");
        let original = source.join(relative);
        let retained = original.with_file_name(format!("{}.wav", Uuid::new_v4()));
        std::fs::copy(&original, &retained).unwrap();
        storage.keep_sqlite_controls_on_close(true).unwrap();
        b.request_salvage().unwrap();
        drop(storage);
        drop(b);

        let id = rescue(&base, &config, &app_data, &source);
        assert!(original.is_file());
        let b = Bootstrap::open(&config, &app_data).unwrap();
        let storage = b.open_storage().unwrap();
        let status = b.salvage_source_cleanup(&id).unwrap().unwrap();
        assert_eq!(status.audio_files, 1);
        assert_eq!(
            b.delete_salvage_source(&id, &|| false).unwrap().state,
            CleanupState::Completed,
        );
        assert!(!original.exists());
        assert!(retained.is_file());
        let meetings = storage.list_meetings().unwrap();
        assert_eq!(meetings.len(), 1);
        assert!(storage.canonical_audio_plan(&meetings[0].id).is_ok());
    }

    #[test]
    fn source_cleanup_preserves_changed_audio_and_continues_after_interruption() {
        for interrupted in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let base = temp.path().canonicalize().unwrap();
            let config = base.join("config");
            let app_data = base.join("application");
            let b = Bootstrap::open(&config, &app_data).unwrap();
            let storage = b.open_storage().unwrap();
            let source = storage.root().to_owned();
            for operation in ["source-cleanup-first", "source-cleanup-next"] {
                salvage::seed_cleanup_audio_fixture(&storage, operation);
            }
            storage.keep_sqlite_controls_on_close(true).unwrap();
            b.request_salvage().unwrap();
            drop(storage);
            drop(b);

            let id = rescue(&base, &config, &app_data, &source);
            let b = Bootstrap::open(&config, &app_data).unwrap();
            let (manifest, _) = b
                .source_cleanup_manifest(&b.state.lock().unwrap(), &id)
                .unwrap()
                .unwrap();
            let expected = &manifest.targets[manifest.database_files..];
            assert_eq!(expected.len(), 2);
            let changed = source.join(&expected[0].relative);
            let unchanged = source.join(&expected[1].relative);
            if interrupted {
                let cancelled = || CONTROL.iter().all(|name| !source.join(name).exists());
                assert!(b.delete_salvage_source(&id, &cancelled).is_err());
                let status = b.salvage_source_cleanup(&id).unwrap().unwrap();
                assert_eq!(status.state, CleanupState::Interrupted);
                assert_eq!(status.retained_audio_files, None);
            }
            std::fs::write(&changed, b"changed since restoration").unwrap();
            drop(b);

            let b = Bootstrap::open(&config, &app_data).unwrap();
            let status = b.delete_salvage_source(&id, &|| false).unwrap();
            assert_eq!(status.state, CleanupState::Completed);
            assert_eq!(status.retained_audio_files, Some(1));
            assert_eq!(
                std::fs::read(changed).unwrap(),
                b"changed since restoration"
            );
            assert!(!unchanged.exists());
            assert!(CONTROL.iter().all(|name| !source.join(name).exists()));
            assert_eq!(b.delete_salvage_source(&id, &|| false).unwrap(), status);
        }
    }

    #[test]
    fn source_cleanup_allows_missing_model_sibling_but_rejects_replacement() {
        let temp = tempfile::tempdir().unwrap();
        let (config, app_data, source, id) = committed(&temp.path().canonicalize().unwrap());
        let b = Bootstrap::open(&config, &app_data).unwrap();
        let models = b.models_root.clone();
        let moved = models.with_file_name("moved-models");
        std::fs::rename(&models, &moved).unwrap();
        reset::create_directory(&models).unwrap();
        assert!(b.delete_salvage_source(&id, &|| false).is_err());
        assert!(source.join(CONTROL[0]).exists());
        std::fs::remove_dir(&models).unwrap();
        let status = b.delete_salvage_source(&id, &|| false).unwrap();
        assert_eq!(status.state, CleanupState::Completed);
        assert!(!source.join(CONTROL[0]).exists());
        assert!(moved.is_dir());
    }

    #[test]
    fn source_cleanup_keeps_all_originals_if_preflight_finds_a_changed_database() {
        let temp = tempfile::tempdir().unwrap();
        let (config, app_data, source, id) = committed(&temp.path().canonicalize().unwrap());
        let original = source.join(CONTROL[0]);
        let retained = source.join("manual-backup.sqlite3");
        std::fs::rename(&original, &retained).unwrap();
        std::fs::write(&original, b"replacement").unwrap();
        let b = Bootstrap::open(&config, &app_data).unwrap();
        assert!(b.delete_salvage_source(&id, &|| false).is_err());
        assert_eq!(
            b.salvage_source_cleanup(&id).unwrap().unwrap().state,
            CleanupState::Available
        );
        assert_eq!(std::fs::read(original).unwrap(), b"replacement");
        assert!(retained.is_file());
    }
}
