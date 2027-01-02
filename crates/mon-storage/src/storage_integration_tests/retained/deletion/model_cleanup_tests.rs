use super::super::tests::Fixture;
use super::*;
use crate::analysis_worker::AnalysisController;
use crate::model_placement;
use mon_models::package as model_inspection;
#[cfg(all(test, any(unix, windows)))]
use std::path::Path;

fn setup() -> (Fixture, Journal) {
    setup_with_fixture(Fixture::new())
}

fn setup_with_fixture(f: Fixture) -> (Fixture, Journal) {
    let keeper = uuid::Uuid::new_v4().to_string();
    let report = model_inspection::inspect(&f.source, &|| false).unwrap();
    model_placement::place(
        &f.storage,
        &f.root,
        &f.source,
        &keeper,
        &report.review_hash,
        &|| false,
    )
    .unwrap();
    let source =
        super::super::capture_mode(&f.storage, &f.root, &f.package, &f.review, &|| false, false)
            .unwrap();
    let keeper = super::super::capture_mode(
        &f.storage,
        &f.root,
        &keeper,
        &report.review_hash,
        &|| false,
        false,
    )
    .unwrap();
    let journal = Journal {
        version: 1,
        models_root: f.root.to_str().unwrap().into(),
        source,
        keeper,
        next: 0,
        pending: None,
        job: None,
    };
    (f, journal)
}

fn folder_job(keeper: &str) -> Job {
    Job {
        id: uuid::Uuid::new_v4().to_string(),
        target: "合成モデル".into(),
        started_at_ms: 1,
        applied_package: Some(keeper.into()),
        retired: false,
    }
}

#[cfg(feature = "test-support")]
pub(in crate::storage) fn folder_cleanup_resumes_original_job_and_preserves_unowned_changes() {
    // 以前の版の記録は消す側もファイル単位で持つ。今の版はフォルダーだけを持つ。
    for (whole_folder, stage) in [false, true].into_iter().flat_map(|whole_folder| {
        [
            "armed", "renamed", "partial", "removed", "extra", "changed", "keeper",
        ]
        .map(|stage| (whole_folder, stage))
    }) {
        let (f, mut journal) = setup();
        let controller = AnalysisController::default();
        let lease = controller
            .begin_model_deletion(false, false, || false)
            .unwrap();
        if whole_folder {
            journal.source = super::super::capture_mode(
                &f.storage,
                &f.root,
                &f.package,
                &f.review,
                &|| false,
                true,
            )
            .unwrap();
        }
        let job = folder_job(&journal.keeper.record.package_id);
        journal.version = 2;
        journal.job = Some(job.clone());
        let before = journal.source.observations[0]
            .proof
            .as_ref()
            .unwrap()
            .directory_scope();
        journal.pending = Some(Pending {
            before: before.clone(),
            staged: None,
        });
        save(&f.storage, &journal, None, &lease, &|| false).unwrap();
        let reserved = format!(".mon-delete-cleanup-{}-folder", f.package);
        let staged = f.root.join(&reserved);
        if stage != "armed" {
            Directory::root(&f.root)
                .unwrap()
                .rename_exclusive(&f.package, &reserved)
                .unwrap();
        }
        if !matches!(stage, "armed" | "renamed") {
            let prior = journal.clone();
            journal.pending.as_mut().unwrap().staged = Some(before);
            save(&f.storage, &journal, Some(&prior), &lease, &|| false).unwrap();
        }
        match stage {
            "partial" => std::fs::remove_file(staged.join("cli")).unwrap(),
            "removed" => std::fs::remove_dir_all(&staged).unwrap(),
            "extra" => std::fs::write(staged.join("unregistered"), b"keep").unwrap(),
            "changed" => std::fs::write(staged.join("weights/model.bin"), b"keep").unwrap(),
            "keeper" => std::fs::write(
                f.root
                    .join(&journal.keeper.record.package_id)
                    .join("weights/model.bin"),
                b"changed",
            )
            .unwrap(),
            _ => {}
        }
        let f = f.cold();
        let targets = plan(&f.storage, None).unwrap();
        assert_eq!(targets.len(), 1, "{stage}");
        let target = targets.into_iter().next().unwrap();
        assert!(!target.retired(), "{stage}");
        assert_eq!(target.job(), Some(&job));
        let result = execute(&f.storage, &f.root, vec![target], &job, &lease);
        if stage == "keeper" {
            assert!(result.is_err(), "{whole_folder}");
            let kept = if staged.exists() {
                staged.clone()
            } else {
                f.root.join(&f.package)
            };
            assert!(kept.join("weights/model.bin").exists(), "{whole_folder}");
        } else if stage == "extra" || !whole_folder && stage == "changed" {
            assert!(result.is_err(), "{stage}");
            let changed = if stage == "extra" {
                "unregistered"
            } else {
                "weights/model.bin"
            };
            assert_eq!(std::fs::read(staged.join(changed)).unwrap(), b"keep");
            assert!(staged.join("cli").exists());
        } else {
            result.unwrap_or_else(|error| panic!("{whole_folder} {stage}: {error}"));
            assert!(
                !staged.exists() && !f.root.join(&f.package).exists(),
                "{whole_folder} {stage}"
            );
            assert!(plan(&f.storage, None).unwrap().is_empty());
        }
        assert!(f
            .root
            .join(&journal.keeper.record.package_id)
            .join("weights/model.bin")
            .exists());
    }
}

/// 導入の記録がある合成の重みと、それと同じ中身の残す側。
#[cfg(feature = "test-support")]
fn recorded_duplicate(weight: usize) -> (Fixture, String, Target) {
    let f = Fixture::with_recorded_weight(weight);
    let keeper = uuid::Uuid::new_v4().to_string();
    let report = model_inspection::inspect(&f.source, &|| false).unwrap();
    model_placement::place(
        &f.storage,
        &f.root,
        &f.source,
        &keeper,
        &report.review_hash,
        &|| false,
    )
    .unwrap();
    let entries = f.storage.list_model_placements().unwrap();
    let entry = |id: &str| {
        Box::new(
            entries
                .iter()
                .find(|item| item.package_id == id)
                .unwrap()
                .clone(),
        )
    };
    let target = Target {
        work: Work::Duplicate {
            source: entry(&f.package),
            keeper: entry(&keeper),
        },
    };
    (f, keeper, target)
}

#[cfg(feature = "test-support")]
pub(in crate::storage) fn folder_cleanup_reads_only_a_changed_kept_weight() {
    use crate::operation_observation;
    use mon_native::file_verification::take_hashed_sizes;
    const WEIGHT: usize = 200_003;
    for case in [
        "unchanged",
        "no record",
        "same content replaced",
        "rewritten",
        "removed side differs",
        "added file",
        "added folder",
        "added link",
        "folder instead of file",
    ] {
        let (f, keeper, target) = recorded_duplicate(WEIGHT);
        let kept = f.root.join(&keeper).join("models/model.bin");
        let record = f
            .root
            .parent()
            .unwrap()
            .join("model-verification")
            .join(format!("{keeper}.json"));
        assert!(record.is_file(), "導入の照合の記録がない");
        match case {
            "no record" => std::fs::remove_file(&record).unwrap(),
            "same content replaced" => {
                let next = kept.with_extension("next");
                std::fs::write(&next, vec![b'm'; WEIGHT]).unwrap();
                std::fs::rename(next, &kept).unwrap();
            }
            "rewritten" => std::fs::write(&kept, vec![b'x'; WEIGHT]).unwrap(),
            // 登録した項目は、中身が違っても欠けていても消す。
            "removed side differs" => {
                std::fs::write(
                    f.root.join(&f.package).join("models/model.bin"),
                    b"different",
                )
                .unwrap();
                std::fs::remove_file(f.root.join(&f.package).join("cli")).unwrap();
            }
            "added file" => {
                std::fs::write(f.root.join(&f.package).join("models/added"), b"keep").unwrap()
            }
            "added folder" => std::fs::create_dir(f.root.join(&f.package).join("added")).unwrap(),
            "added link" => {
                if !mon_native::test_support::symlink(
                    kept.parent().unwrap(),
                    f.root.join(&f.package).join("added"),
                ) {
                    continue;
                }
            }
            "folder instead of file" => {
                let cli = f.root.join(&f.package).join("cli");
                std::fs::remove_file(&cli).unwrap();
                std::fs::create_dir(cli).unwrap();
            }
            _ => {}
        }
        let refused = case.starts_with("added") || case == "folder instead of file";
        let controller = AnalysisController::default();
        let lease = controller
            .begin_model_deletion(false, false, || false)
            .unwrap();
        let _measure = operation_observation::Scope::enter("model_cleanup_test", |_| {});
        take_hashed_sizes();
        let result = execute(
            &f.storage,
            &f.root,
            vec![target],
            &folder_job(&keeper),
            &lease,
        );
        let weights = take_hashed_sizes()
            .into_iter()
            .filter(|size| *size == WEIGHT as u64)
            .count();
        // 消す側は、中身を読まない。
        assert_eq!(operation_observation::measurements().0, 0, "{case}");
        let reads = match case {
            "no record" | "same content replaced" | "rewritten" => 1,
            _ => 0,
        };
        assert_eq!(weights, reads, "{case}");
        if refused {
            // 記録を作らず、フォルダーも動かさない。
            assert!(result.is_err(), "{case}");
            assert!(f.root.join(&f.package).join("models/model.bin").exists());
            let db = f.storage.connection.lock().unwrap();
            assert!(super::read(&db, &f.package).unwrap().is_none(), "{case}");
        } else if case == "rewritten" {
            assert!(result.is_err());
            assert!(f.root.join(&f.package).join("models/model.bin").exists());
        } else {
            result.unwrap_or_else(|error| panic!("{case}: {error}"));
            assert!(!f.root.join(&f.package).exists(), "{case}");
            assert!(kept.exists(), "{case}");
        }
    }
}

/// 消す側を予約名へ移した後に、残す側が変わったり、消す側に項目が足されたりしたら、消さない。
#[cfg(feature = "test-support")]
pub(in crate::storage) fn folder_cleanup_keeps_the_duplicate_when_a_side_changes_midway() {
    struct Hooked<'a> {
        lease: &'a dyn MaintenanceAdmission,
        hook: &'a dyn Fn(),
    }
    impl MaintenanceAdmission for Hooked<'_> {
        fn validate_active(&self) -> Result<(), String> {
            self.lease.validate_active()
        }
        fn validate_meeting(&self, meeting: &str) -> Result<(), String> {
            self.lease.validate_meeting(meeting)
        }
        fn validate_model_deletion(&self) -> Result<(), String> {
            self.lease.validate_model_deletion()
        }
        fn cancelled(&self) -> bool {
            (self.hook)();
            self.lease.cancelled()
        }
    }
    for side in ["keeper", "removed"] {
        let (f, keeper, target) = recorded_duplicate(200_003);
        let reserved = f
            .root
            .join(format!(".mon-delete-cleanup-{}-folder", f.package));
        let kept = f.root.join(&keeper).join("models/model.bin");
        let added = reserved.join("added");
        let changed = std::cell::Cell::new(false);
        let controller = AnalysisController::default();
        let lease = controller
            .begin_model_deletion(false, false, || false)
            .unwrap();
        let hook = || {
            if reserved.exists() && !changed.replace(true) {
                let target = if side == "keeper" { &kept } else { &added };
                std::fs::write(target, b"changed").unwrap();
            }
        };
        let result = execute(
            &f.storage,
            &f.root,
            vec![target],
            &folder_job(&keeper),
            &Hooked {
                lease: &lease,
                hook: &hook,
            },
        );
        assert!(changed.get() && result.is_err());
        assert!(reserved.join("models/model.bin").exists() && reserved.join("cli").exists());
    }
}

#[cfg(feature = "test-support")]
#[cfg(target_os = "macos")]
pub(in crate::storage) fn folder_cleanup_reads_only_the_kept_package_and_records_three_boundaries()
{
    use crate::operation_observation;
    use std::time::Instant;

    let controller = AnalysisController::default();
    let lease = controller
        .begin_model_deletion(false, false, || false)
        .unwrap();
    let (old, mut journal) = setup_with_fixture(Fixture::with_weight_size(32 * 1024 * 1024));
    let (new, candidate) = setup_with_fixture(Fixture::with_weight_size(32 * 1024 * 1024));
    let (old_read, old_checks, old_elapsed) = {
        let started = Instant::now();
        let _measure = operation_observation::Scope::enter("model_cleanup_test", |_| {});
        for item in [&mut journal.source, &mut journal.keeper] {
            *item = super::super::capture_mode(
                &old.storage,
                &old.root,
                &item.record.package_id,
                &item.record.review_hash,
                &|| false,
                false,
            )
            .unwrap();
        }
        save(&old.storage, &journal, None, &lease, &|| false).unwrap();
        run_legacy(&old.storage, &mut journal, &lease, &|| false).unwrap();
        let (bytes, checks) = operation_observation::measurements();
        (bytes, checks, started.elapsed())
    };
    let (new_read, new_hashed, new_elapsed) = {
        let entries = new.storage.list_model_placements().unwrap();
        let entry = |id: &str| {
            Box::new(
                entries
                    .iter()
                    .find(|item| item.package_id == id)
                    .unwrap()
                    .clone(),
            )
        };
        let target = Target {
            work: Work::Duplicate {
                source: entry(&new.package),
                keeper: entry(&candidate.keeper.record.package_id),
            },
        };
        let started = Instant::now();
        let _measure = operation_observation::Scope::enter("model_cleanup_test", |_| {});
        mon_native::file_verification::take_hashed_sizes();
        execute(
            &new.storage,
            &new.root,
            vec![target],
            &folder_job(&candidate.keeper.record.package_id),
            &lease,
        )
        .unwrap();
        let hashed = mon_native::file_verification::take_hashed_sizes();
        (
            operation_observation::measurements().0,
            hashed,
            started.elapsed(),
        )
    };
    eprintln!("legacy: {old_read} bytes, {old_checks} hashes, {old_elapsed:?}; folder: {new_hashed:?}, {new_elapsed:?}");
    // 消す側は読まず、記録のない合成の残す側だけを1回読む。
    let mut expected = candidate
        .keeper
        .observations
        .iter()
        .filter_map(|item| item.entry.bytes)
        .collect::<Vec<_>>();
    expected.sort_unstable();
    let mut hashed = new_hashed;
    hashed.sort_unstable();
    assert_eq!(new_read, 0);
    assert_eq!(hashed, expected);
    assert!(old_read > expected.iter().sum::<u64>() * 2);
    let db = new.storage.connection.lock().unwrap();
    let writes: i64 = db
        .query_row(
            "SELECT lock_version FROM app_settings WHERE key=?1",
            [format!("{PREFIX}{}", new.package)],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(writes, 3);
}
#[cfg(feature = "test-support")]
pub(in crate::storage) fn automatic_cleanup_removes_only_duplicate_body_keeps_history_and_does_not_fence_meetings(
) {
    let (f, mut j) = setup();
    let controller = AnalysisController::default();
    let lease = controller
        .begin_model_deletion(false, false, || false)
        .unwrap();
    save(&f.storage, &j, None, &lease, &|| false).unwrap();
    assert!(!f.storage.data_write_blocked());
    f.storage.create_meeting("整理中にも会議を保存").unwrap();
    assert!(
        f.storage
            .list_model_placements()
            .unwrap()
            .iter()
            .find(|e| e.package_id == f.package)
            .unwrap()
            .body_removed
    );
    run_legacy(&f.storage, &mut j, &lease, &|| false).unwrap();
    assert!(j.complete());
    assert!(!f.root.join(&f.package).exists());
    assert!(f
        .root
        .join(&j.keeper.record.package_id)
        .join("weights/model.bin")
        .exists());
    assert_eq!(f.storage.list_model_placements().unwrap().len(), 2);
    assert!(!f.storage.data_write_blocked());
    // Terminal readback does not perform another unlink or adopt a reappeared root.
    run_legacy(&f.storage, &mut j, &lease, &|| false).unwrap();
    std::fs::create_dir(f.root.join(&f.package)).unwrap();
    std::fs::write(f.root.join(&f.package).join("external"), b"keep").unwrap();
    assert!(run_legacy(&f.storage, &mut j, &lease, &|| false).is_err());
    assert!(f.root.join(&f.package).join("external").exists());
}
#[cfg(feature = "test-support")]
pub(in crate::storage) fn automatic_cleanup_resumes_after_journaled_rename_and_reopen() {
    for renamed in [false, true] {
        let (f, mut j) = setup();
        let controller = AnalysisController::default();
        let lease = controller
            .begin_model_deletion(false, false, || false)
            .unwrap();
        save(&f.storage, &j, None, &lease, &|| false).unwrap();
        let models = Directory::root(&f.root).unwrap();
        let o = j.source.observations.last().unwrap().clone();
        let held = parent(&models, &j, &o.entry.relative_path)
            .unwrap()
            .unwrap();
        let leaf = o.entry.relative_path.rsplit('/').next().unwrap();
        let mut next = j.clone();
        next.pending = Some(Pending {
            before: observed(&held, leaf, &o.entry, &|| false).unwrap(),
            staged: None,
        });
        save(&f.storage, &next, Some(&j), &lease, &|| false).unwrap();
        j = next;
        if renamed {
            held.rename_exclusive(leaf, &j.reserved(0)).unwrap();
        }
        drop(held);
        drop(models);
        drop(lease);
        let f = f.cold();
        assert!(!f.storage.data_write_blocked());
        let lease = controller
            .begin_model_deletion(false, false, || false)
            .unwrap();
        let mut saved = {
            let db = f.storage.connection.lock().unwrap();
            read(&db, &f.package).unwrap().unwrap()
        };
        run_legacy(&f.storage, &mut saved, &lease, &|| false).unwrap();
        assert!(saved.complete());
        assert!(!f.root.join(&f.package).exists());
    }
}
#[cfg(feature = "test-support")]
pub(in crate::storage) fn automatic_cleanup_rejects_changed_keeper_unknown_files_and_cancellation()
{
    for change in ["keeper", "unknown", "cancel"] {
        let (f, mut j) = setup();
        let controller = AnalysisController::default();
        let lease = controller
            .begin_model_deletion(false, false, || false)
            .unwrap();
        if change == "keeper" {
            std::fs::write(
                f.root
                    .join(&j.keeper.record.package_id)
                    .join("weights/model.bin"),
                b"changed",
            )
            .unwrap();
        }
        if change == "unknown" {
            std::fs::write(f.root.join(&f.package).join("external"), b"keep").unwrap();
        }
        let check = || change == "cancel";
        let result = save(&f.storage, &j, None, &lease, &check)
            .and_then(|_| run_legacy(&f.storage, &mut j, &lease, &check));
        assert!(result.is_err(), "{change}");
        assert!(f.root.join(&f.package).join("weights/model.bin").exists());
        assert!(!f.storage.data_write_blocked());
    }
}
#[cfg(feature = "test-support")]
pub(in crate::storage) fn automatic_cleanup_journal_never_accepts_other_models_or_corrupt_saved_state(
) {
    let (f, mut j) = setup();
    j.keeper.record.files[1].actual_hash = "f".repeat(64);
    assert!(j.validate().is_err());
    let (f2, j) = setup();
    let controller = AnalysisController::default();
    let lease = controller
        .begin_model_deletion(false, false, || false)
        .unwrap();
    save(&f2.storage, &j, None, &lease, &|| false).unwrap();
    let db = f2.storage.connection.lock().unwrap();
    db.execute(
        "UPDATE app_settings SET content_hash=?2 WHERE key=?1",
        params![format!("{PREFIX}{}", f2.package), "0".repeat(64)],
    )
    .unwrap();
    assert!(read(&db, &f2.package).is_err());
    assert!(f.root.join(&f.package).exists() && f2.root.join(&f2.package).exists());
}

#[test]
fn automatic_cleanup_protects_resumable_jobs_but_not_completed_history() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE app_settings(key,value_json,content_hash,lock_version); CREATE TABLE model_profiles(id); CREATE TABLE processing_jobs(state,profile_snapshot_json);").unwrap();
    for state in [
        "queued",
        "running",
        "pausing",
        "paused",
        "interrupted",
        "failed",
        "cancelled",
        "succeeded",
    ] {
        db.execute("DELETE FROM processing_jobs", []).unwrap();
        db.execute(
            "INSERT INTO processing_jobs VALUES(?1,?2)",
            params![
                state,
                r#"{"managedModel":{"package":{"packageId":"target"}}}"#
            ],
        )
        .unwrap();
        assert_eq!(
            protected(&db, "target").unwrap(),
            matches!(
                state,
                "queued" | "running" | "pausing" | "paused" | "interrupted"
            )
        );
        assert!(!protected(&db, "other").unwrap());
    }
}

#[test]
fn automatic_cleanup_keeps_selection_otherwise_the_latest_checked_model() {
    let (f, _) = setup();
    let mut group = f.storage.list_model_placements().unwrap();
    for e in &mut group {
        e.compatibility = Some(mon_models::compatibility::CheckSummary {
            operation_id: uuid::Uuid::new_v4().to_string(),
            package_id: e.package_id.clone(),
            review_hash: e.review_hash.clone(),
            adapter_revision: 1,
            state: mon_models::compatibility::CheckState::Succeeded,
            error_message: None,
        });
    }
    assert_eq!(
        keeper(&group, &BTreeSet::new()).unwrap().package_id,
        group[0].package_id
    );
    assert_eq!(
        keeper(&group, &BTreeSet::from([group[1].package_id.clone()]))
            .unwrap()
            .package_id,
        group[1].package_id
    );
    group[0].compatibility = None;
    assert_eq!(
        keeper(&group, &BTreeSet::new()).unwrap().package_id,
        group[1].package_id
    );
    group[1].compatibility = None;
    assert!(keeper(&group, &BTreeSet::new()).is_none());
}

#[cfg(feature = "test-support")]
pub(in crate::storage) fn automatic_cleanup_sweep_retires_old_profile_body_after_success_without_changing_selection(
) {
    use crate::storage::model_profiles::ProfileName;
    use mon_models::compatibility::{artifact_names, Artifact, CheckState, ProbeReport};
    let (f, j) = setup();
    for record in [&j.source.record, &j.keeper.record] {
        let check = uuid::Uuid::new_v4().to_string();
        f.storage.begin_model_check(&check, record).unwrap();
        let report = ProbeReport {
            schema_version: 1,
            operation_id: check.clone(),
            package_id: record.package_id.clone(),
            review_hash: record.review_hash.clone(),
            engine: record.manifest.engine,
            declared_engine_version: record.manifest.engine_version.clone(),
            adapter_revision: 1,
            settings: mon_models::compatibility::settings(record.manifest.engine),
            elapsed_ms: 1,
            artifacts: artifact_names(record.manifest.engine)
                .iter()
                .map(|name| Artifact {
                    name: (*name).into(),
                    size: 1,
                    sha256: "a".repeat(64),
                })
                .collect(),
        };
        f.storage
            .finish_model_check(&check, record, Some(&report), CheckState::Succeeded, None)
            .unwrap();
        let directory = f.root.join(&record.package_id);
        let preview = f
            .storage
            .preview_model_profile_with_tuning(
                ProfileName::Standard,
                record,
                &directory,
                &check,
                None,
                None,
            )
            .unwrap();
        f.storage
            .apply_model_profile(
                &uuid::Uuid::new_v4().to_string(),
                &preview,
                record,
                &directory,
                &|| false,
            )
            .unwrap();
    }
    let before = serde_json::to_value(f.storage.model_profiles().unwrap()).unwrap();
    let controller = AnalysisController::default();
    let lease = controller
        .begin_model_deletion(false, false, || false)
        .unwrap();
    let job = Job {
        id: uuid::Uuid::new_v4().to_string(),
        target: "重複モデルの整理".into(),
        started_at_ms: 1,
        applied_package: None,
        retired: false,
    };
    let targets = plan(&f.storage, Some(&j.keeper.record.package_id)).unwrap();
    assert_eq!(targets.len(), 1);
    execute(&f.storage, &f.root, targets, &job, &lease).unwrap();
    assert!(!f.root.join(&f.package).exists());
    assert!(f.root.join(&j.keeper.record.package_id).exists());
    assert_eq!(
        serde_json::to_value(f.storage.model_profiles().unwrap()).unwrap(),
        before
    );
    assert!(plan(&f.storage, None).unwrap().is_empty());
    drop(lease);
    let f = f.cold();
    assert_eq!(
        serde_json::to_value(f.storage.model_profiles().unwrap()).unwrap(),
        before
    );
    assert!(!f.storage.data_write_blocked());
}

/// A saved Whisper package has no engine to run it: its body is removed on its
/// own, no other package is needed, and the record stays as history.
#[cfg(feature = "test-support")]
pub(in crate::storage) fn retired_whisper_body_is_removed_without_a_replacement_and_its_record_stays(
) {
    // Only Whisper is retired: a package of an engine that still runs is not a
    // target, and no record can be saved to remove one that way.
    let other = Fixture::new();
    assert!(plan(&other.storage, None).unwrap().is_empty());
    {
        let controller = AnalysisController::default();
        let lease = controller
            .begin_model_deletion(false, false, || false)
            .unwrap();
        let source = super::super::capture_mode(
            &other.storage,
            &other.root,
            &other.package,
            &other.review,
            &|| false,
            false,
        )
        .unwrap();
        let before = source.observations[0]
            .proof
            .as_ref()
            .unwrap()
            .directory_scope();
        let journal = Journal {
            version: 3,
            models_root: other.root.to_str().unwrap().into(),
            keeper: source.clone(),
            source,
            next: 0,
            pending: Some(Pending {
                before,
                staged: None,
            }),
            job: Some(Job {
                id: uuid::Uuid::new_v4().to_string(),
                target: "使わなくなったモデルの整理".into(),
                started_at_ms: 1,
                applied_package: None,
                retired: true,
            }),
        };
        assert!(save(&other.storage, &journal, None, &lease, &|| false).is_err());
        assert!(other.root.join(&other.package).exists());
    }
    drop(other);

    let f = Fixture::legacy_whisper();
    let controller = AnalysisController::default();
    let lease = controller
        .begin_model_deletion(false, false, || false)
        .unwrap();
    let job = Job {
        id: uuid::Uuid::new_v4().to_string(),
        target: "使わなくなったモデルの整理".into(),
        started_at_ms: 1,
        applied_package: None,
        retired: true,
    };
    // Cleaning up after a model was applied never retires another package.
    assert!(plan(&f.storage, Some(&f.package)).unwrap().is_empty());
    let targets = plan(&f.storage, None).unwrap();
    assert_eq!(targets.len(), 1);
    assert!(targets[0].retired());
    execute(&f.storage, &f.root, targets, &job, &lease).unwrap();
    assert!(!f.root.join(&f.package).exists());
    assert!(plan(&f.storage, None).unwrap().is_empty());
    drop(lease);
    let f = f.cold();
    let entry = f
        .storage
        .list_model_placements()
        .unwrap()
        .into_iter()
        .find(|entry| entry.package_id == f.package)
        .unwrap();
    assert!(entry.placement_recorded && entry.body_removed);
    assert!(plan(&f.storage, None).unwrap().is_empty());
    assert!(!f.storage.data_write_blocked());
}

/// The same record resumes after any interruption, and it never removes what
/// the cleanup did not place there.
#[cfg(feature = "test-support")]
pub(in crate::storage) fn retired_whisper_cleanup_resumes_and_preserves_unowned_changes() {
    for stage in ["armed", "renamed", "partial", "removed", "extra", "changed"] {
        let f = Fixture::legacy_whisper();
        let controller = AnalysisController::default();
        let lease = controller
            .begin_model_deletion(false, false, || false)
            .unwrap();
        let source = super::super::capture_mode(
            &f.storage,
            &f.root,
            &f.package,
            &f.review,
            &|| false,
            false,
        )
        .unwrap();
        let job = Job {
            id: uuid::Uuid::new_v4().to_string(),
            target: "使わなくなったモデルの整理".into(),
            started_at_ms: 1,
            applied_package: None,
            retired: true,
        };
        let before = source.observations[0]
            .proof
            .as_ref()
            .unwrap()
            .directory_scope();
        let mut journal = Journal {
            version: 3,
            models_root: f.root.to_str().unwrap().into(),
            keeper: source.clone(),
            source,
            next: 0,
            pending: Some(Pending {
                before: before.clone(),
                staged: None,
            }),
            job: Some(job.clone()),
        };
        save(&f.storage, &journal, None, &lease, &|| false).unwrap();
        let reserved = format!(".mon-delete-cleanup-{}-folder", f.package);
        let staged = f.root.join(&reserved);
        if stage != "armed" {
            Directory::root(&f.root)
                .unwrap()
                .rename_exclusive(&f.package, &reserved)
                .unwrap();
        }
        if !matches!(stage, "armed" | "renamed") {
            let prior = journal.clone();
            journal.pending.as_mut().unwrap().staged = Some(before);
            save(&f.storage, &journal, Some(&prior), &lease, &|| false).unwrap();
        }
        match stage {
            "partial" => std::fs::remove_file(staged.join("cli")).unwrap(),
            "removed" => std::fs::remove_dir_all(&staged).unwrap(),
            "extra" => std::fs::write(staged.join("unregistered"), b"keep").unwrap(),
            "changed" => std::fs::write(staged.join("weights/model.bin"), b"keep").unwrap(),
            _ => {}
        }
        let f = f.cold();
        let targets = plan(&f.storage, None).unwrap();
        assert_eq!(targets.len(), 1, "{stage}");
        let target = targets.into_iter().next().unwrap();
        assert!(target.retired(), "{stage}");
        assert_eq!(target.job(), Some(&job));
        let result = execute(&f.storage, &f.root, vec![target], &job, &lease);
        if matches!(stage, "extra" | "changed") {
            assert!(result.is_err(), "{stage}");
            let changed = if stage == "extra" {
                "unregistered"
            } else {
                "weights/model.bin"
            };
            assert_eq!(std::fs::read(staged.join(changed)).unwrap(), b"keep");
            assert!(staged.join("cli").exists());
        } else {
            result.unwrap();
            assert!(
                !staged.exists() && !f.root.join(&f.package).exists(),
                "{stage}"
            );
            assert!(plan(&f.storage, None).unwrap().is_empty());
        }
    }
}

// A tool or policy can grant access to application data after a model was placed.
#[cfg(all(test, windows))]
#[test]
fn model_deletion_accepts_inherited_reading_and_rejects_inherited_writing() {
    use mon_native::test_support::grant_everyone;
    let lease = crate::test_support::maintenance::DataMaintenanceLease;
    for (rights, accepted) in [("(OI)(CI)(RX)", true), ("(OI)(CI)(M)", false)] {
        let (f, journal) = setup();
        let keeper = journal.keeper.record.package_id.clone();
        grant_everyone(&f.root, rights);
        let reviewed = super::super::operations::Prepared::fresh_directory(
            &f.storage,
            &f.root,
            &f.package,
            &f.review,
            &lease,
            &|| false,
        );
        assert_eq!(reviewed.is_ok(), accepted, "{rights}");
        let entries = f.storage.list_model_placements().unwrap();
        let entry =
            |id: &str| Box::new(entries.iter().find(|e| e.package_id == id).unwrap().clone());
        let target = Target {
            work: Work::Duplicate {
                source: entry(&f.package),
                keeper: entry(&keeper),
            },
        };
        let result = execute(
            &f.storage,
            &f.root,
            vec![target],
            &folder_job(&keeper),
            &lease,
        );
        assert_eq!(result.is_ok(), accepted, "{rights}: {result:?}");
        assert_eq!(f.root.join(&f.package).exists(), !accepted);
        assert!(f.root.join(&keeper).exists());
    }
}

#[cfg(all(test, any(unix, windows)))]
fn folder_identity(path: &Path) -> crate::storage::deletion::fs::Identity {
    Directory::root(&path.canonicalize().unwrap())
        .unwrap()
        .identity
        .clone()
}

/// Change only the permission of these folders. On Windows the entry is not
/// inherited, so the files keep theirs.
#[cfg(all(test, any(unix, windows)))]
fn open_folders(folders: &[&Path], writable: bool) {
    for folder in folders {
        let before = folder_identity(folder).mode;
        #[cfg(windows)]
        mon_native::test_support::grant_everyone(folder, if writable { "(W)" } else { "(RX)" });
        #[cfg(unix)]
        mon_native::test_support::set_private(folder, if writable { 0o770 } else { 0o750 });
        assert_ne!(before, folder_identity(folder).mode, "{folder:?}");
    }
}

/// Stops a whole-folder model deletion before it starts, or just before
/// (`armed`) or after (`staged`) the rename. Returns the operation and the
/// model folder as it is named on disk now.
#[cfg(all(test, any(unix, windows)))]
fn interrupted_model_deletion(f: &Fixture, phase: &str) -> (String, std::path::PathBuf) {
    use super::super::{intent::removal, operations::Prepared};
    let lease = crate::test_support::maintenance::DataMaintenanceLease;
    let mut p =
        Prepared::fresh_directory(&f.storage, &f.root, &f.package, &f.review, &lease, &|| {
            false
        })
        .unwrap();
    let operation = p.preview().operation_id;
    let boundary = matches!(phase, "armed" | "staged");
    let stop_at = if boundary {
        "deleting_model_files"
    } else {
        phase
    };
    let stop = std::cell::Cell::new(false);
    assert!(p
        .execute(
            &f.storage,
            &lease,
            &p.preview().confirmation_id,
            false,
            &|| stop.get(),
            &|at| if at == stop_at {
                stop.set(true)
            }
        )
        .is_err());
    if boundary {
        let stop = std::cell::Cell::new(false);
        assert!(
            removal::run_observed(&f.storage, &operation, &lease, &|| stop.get(), &|at| {
                if at == phase {
                    stop.set(true)
                }
            })
            .is_err()
        );
    }
    let folder = if phase == "staged" {
        std::fs::read_dir(&f.root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(".mon-delete-"))
            })
            .unwrap()
    } else {
        f.root.join(&f.package)
    };
    assert!(folder.is_dir(), "{phase}");
    (operation, folder)
}

#[cfg(all(test, any(unix, windows)))]
#[test]
fn model_deletion_resumes_after_only_the_folder_permission_changed() {
    use super::super::operations::Prepared;
    let lease = crate::test_support::maintenance::DataMaintenanceLease;
    for phase in ["model_delete_scope_fixed", "armed", "staged"] {
        let f = Fixture::new();
        let (operation, folder) = interrupted_model_deletion(&f, phase);
        let before = [folder_identity(&f.root), folder_identity(&folder)];
        // Windows: the folder inherits what is added to its parent.
        #[cfg(windows)]
        mon_native::test_support::grant_everyone(&f.root, "(OI)(CI)(RX)");
        #[cfg(unix)]
        for path in [&f.root, &folder] {
            mon_native::test_support::set_private(path, 0o750);
        }
        for (before, path) in before.iter().zip([&f.root, &folder]) {
            assert_ne!(before.mode, folder_identity(path).mode, "{phase}");
        }
        let f = f.cold();
        let mut p = Prepared::pending(&f.storage, &f.root, &operation, &lease, &|| false).unwrap();
        assert_eq!(p.preview().resume_reason, None, "{phase}");
        p.execute(
            &f.storage,
            &lease,
            &p.preview().confirmation_id,
            false,
            &|| false,
            &|_| {},
        )
        .unwrap();
        assert!(!folder.exists(), "{phase}");
        assert!(!f.root.join(&f.package).exists(), "{phase}");
    }
}

// Windows refuses to rename the held database that the test substitutes.
#[cfg(all(test, unix))]
#[test]
fn model_deletion_stops_before_moving_or_removing_the_folder_when_the_database_is_replaced() {
    use super::super::{intent::removal, operations::Prepared};
    let lease = crate::test_support::maintenance::DataMaintenanceLease;
    for phase in ["armed", "staged"] {
        let f = Fixture::new();
        let (operation, folder) = interrupted_model_deletion(&f, "deleting_model_files");
        let database = f.storage.root().join("meetings.sqlite3");
        let kept = f.root.with_file_name("kept.sqlite3");
        let changed = std::cell::Cell::new(false);
        assert!(
            removal::run_observed(&f.storage, &operation, &lease, &|| false, &|at| {
                if at == phase && !changed.replace(true) {
                    std::fs::rename(&database, &kept).unwrap();
                    std::fs::write(&database, b"KEEP REPLACEMENT DB").unwrap();
                }
            })
            .is_err(),
            "{phase}"
        );
        assert!(changed.get(), "{phase}");
        assert_eq!(std::fs::read(&database).unwrap(), b"KEEP REPLACEMENT DB");
        let moved = std::fs::read_dir(&f.root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(".mon-delete-"))
            });
        assert_eq!(folder.exists(), phase == "armed");
        assert_eq!(moved.is_some(), phase == "staged");
        // Nothing in the folder was removed: it still holds every entry.
        let present = moved.unwrap_or_else(|| folder.clone());
        assert!(std::fs::read_dir(&present).unwrap().next().is_some());
        // With the original database back, the recorded position is resumed.
        std::fs::remove_file(&database).unwrap();
        std::fs::rename(&kept, &database).unwrap();
        let f = f.cold();
        let mut p = Prepared::pending(&f.storage, &f.root, &operation, &lease, &|| false).unwrap();
        p.execute(
            &f.storage,
            &lease,
            &p.preview().confirmation_id,
            false,
            &|| false,
            &|_| {},
        )
        .unwrap();
        assert!(!folder.exists() && !present.exists(), "{phase}");
    }
}

#[cfg(all(test, any(unix, windows)))]
#[test]
fn model_deletion_accepts_a_permission_change_during_review() {
    use super::super::operations::Prepared;
    let lease = crate::test_support::maintenance::DataMaintenanceLease;
    let f = Fixture::new();
    let mut p =
        Prepared::fresh_directory(&f.storage, &f.root, &f.package, &f.review, &lease, &|| {
            false
        })
        .unwrap();
    let folder = f.root.join(&f.package);
    open_folders(&[&f.root, &folder], false);
    p.execute(
        &f.storage,
        &lease,
        &p.preview().confirmation_id,
        false,
        &|| false,
        &|_| {},
    )
    .unwrap();
    assert!(!folder.exists());
}

#[cfg(all(test, any(unix, windows)))]
#[test]
fn model_deletion_never_resumes_on_a_substituted_or_writable_folder() {
    use super::super::{intent::removal, operations::Prepared};
    let lease = crate::test_support::maintenance::DataMaintenanceLease;
    for change in ["substituted", "writable"] {
        for phase in ["model_delete_scope_fixed", "armed", "staged"] {
            let f = Fixture::new();
            let (operation, folder) = interrupted_model_deletion(&f, phase);
            if change == "substituted" {
                std::fs::rename(&folder, f.root.with_file_name("retained-original")).unwrap();
                std::fs::create_dir(&folder).unwrap();
                std::fs::write(folder.join("replacement"), b"keep").unwrap();
            } else {
                open_folders(&[&folder], true);
            }
            let f = f.cold();
            let mut p =
                Prepared::pending(&f.storage, &f.root, &operation, &lease, &|| false).unwrap();
            assert!(!p.preview().execute_allowed, "{change} {phase}");
            assert!(
                p.execute(
                    &f.storage,
                    &lease,
                    &p.preview().confirmation_id,
                    false,
                    &|| false,
                    &|_| {},
                )
                .is_err(),
                "{change} {phase}"
            );
            // The unattended resume reaches removal without the review.
            if phase != "model_delete_scope_fixed" {
                assert!(
                    removal::run(&f.storage, &operation, &lease, &|| false).is_err(),
                    "{change} {phase}"
                );
            }
            assert!(folder.is_dir(), "{change} {phase}");
            if change == "substituted" {
                assert_eq!(std::fs::read(folder.join("replacement")).unwrap(), b"keep");
            }
        }
    }
}

#[cfg(all(test, any(unix, windows)))]
#[test]
fn folder_cleanup_compares_folder_identity_but_still_rejects_writable_folders() {
    let lease = crate::test_support::maintenance::DataMaintenanceLease;
    for stage in ["armed", "renamed", "staged"] {
        for writable in [None, Some(""), Some("weights")] {
            let (f, mut journal) = setup();
            let job = folder_job(&journal.keeper.record.package_id);
            journal.version = 2;
            journal.job = Some(job.clone());
            let before = journal.source.observations[0]
                .proof
                .as_ref()
                .unwrap()
                .directory_scope();
            journal.pending = Some(Pending {
                before: before.clone(),
                staged: None,
            });
            save(&f.storage, &journal, None, &lease, &|| false).unwrap();
            let reserved = format!(".mon-delete-cleanup-{}-folder", f.package);
            let source = if stage == "armed" {
                f.root.join(&f.package)
            } else {
                Directory::root(&f.root)
                    .unwrap()
                    .rename_exclusive(&f.package, &reserved)
                    .unwrap();
                f.root.join(&reserved)
            };
            if stage == "staged" {
                let prior = journal.clone();
                journal.pending.as_mut().unwrap().staged = Some(before);
                save(&f.storage, &journal, Some(&prior), &lease, &|| false).unwrap();
            }
            match writable {
                None => {
                    let keeper = f.root.join(&journal.keeper.record.package_id);
                    open_folders(
                        &[
                            &f.root,
                            &source,
                            &source.join("weights"),
                            &keeper,
                            &keeper.join("weights"),
                        ],
                        false,
                    );
                }
                Some("") => open_folders(&[&source], true),
                Some(name) => open_folders(&[&source.join(name)], true),
            }
            let f = f.cold();
            let target = plan(&f.storage, None).unwrap().remove(0);
            let result = execute(&f.storage, &f.root, vec![target], &job, &lease);
            if writable.is_none() {
                result.unwrap();
                assert!(!source.exists(), "{stage}");
            } else {
                assert!(result.is_err(), "{stage} {writable:?}");
                assert!(source.join("weights/model.bin").exists(), "{stage}");
            }
        }
    }
}

/// Saves a cleanup record of `version` and carries it out up to `stage`. Returns
/// the removed side's weight file as it is named on disk now.
#[cfg(all(test, any(unix, windows)))]
fn interrupted_cleanup(version: u32, stage: &str) -> (Fixture, Job, String, std::path::PathBuf) {
    let lease = crate::test_support::maintenance::DataMaintenanceLease;
    let (f, mut journal) = setup();
    let keeper = journal.keeper.record.package_id.clone();
    let job = folder_job(&keeper);
    let package = f.root.join(&f.package);
    let target = if version == 2 {
        journal.version = 2;
        journal.job = Some(job.clone());
        let before = journal.source.observations[0]
            .proof
            .as_ref()
            .unwrap()
            .directory_scope();
        journal.pending = Some(Pending {
            before: before.clone(),
            staged: None,
        });
        save(&f.storage, &journal, None, &lease, &|| false).unwrap();
        let reserved = format!(".mon-delete-cleanup-{}-folder", f.package);
        let source = if stage == "confirmed" {
            package
        } else {
            Directory::root(&f.root)
                .unwrap()
                .rename_exclusive(&f.package, &reserved)
                .unwrap();
            f.root.join(&reserved)
        };
        if stage == "staged" {
            let prior = journal.clone();
            journal.pending.as_mut().unwrap().staged = Some(before);
            save(&f.storage, &journal, Some(&prior), &lease, &|| false).unwrap();
        }
        source.join("weights/model.bin")
    } else {
        save(&f.storage, &journal, None, &lease, &|| false).unwrap();
        let object = journal.source.observations.last().unwrap().clone();
        assert_eq!(object.entry.relative_path, "weights/model.bin");
        if stage == "confirmed" {
            package.join("weights/model.bin")
        } else {
            let models = Directory::root(&f.root).unwrap();
            let held = parent(&models, &journal, &object.entry.relative_path)
                .unwrap()
                .unwrap();
            let prior = journal.clone();
            journal.pending = Some(Pending {
                before: observed(&held, "model.bin", &object.entry, &|| false).unwrap(),
                staged: None,
            });
            save(&f.storage, &journal, Some(&prior), &lease, &|| false).unwrap();
            let reserved = journal.reserved(0);
            held.rename_exclusive("model.bin", &reserved).unwrap();
            if stage == "staged" {
                let prior = journal.clone();
                journal.pending.as_mut().unwrap().staged =
                    Some(observed(&held, &reserved, &object.entry, &|| false).unwrap());
                save(&f.storage, &journal, Some(&prior), &lease, &|| false).unwrap();
            }
            package.join("weights").join(reserved)
        }
    };
    assert!(target.is_file(), "{version} {stage}");
    (f, job, keeper, target)
}

#[cfg(all(test, any(unix, windows)))]
fn permission_of(path: &Path) -> u32 {
    use crate::storage::deletion::fs::{Identity, NativeProof as _};
    Identity::read(&crate::native_fs::symlink_metadata(path).unwrap())
        .unwrap()
        .mode
}

/// Let others read every model folder and file, and nothing more.
#[cfg(all(test, any(unix, windows)))]
fn add_reading(models: &Path) {
    #[cfg(windows)]
    mon_native::test_support::grant_everyone(models, "(OI)(CI)(RX)");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata = std::fs::symlink_metadata(models).unwrap();
        let read = if metadata.is_dir() { 0o055 } else { 0o044 };
        std::fs::set_permissions(
            models,
            std::fs::Permissions::from_mode(metadata.permissions().mode() | read),
        )
        .unwrap();
        if metadata.is_dir() {
            for entry in std::fs::read_dir(models).unwrap() {
                add_reading(&entry.unwrap().path());
            }
        }
    }
}

#[cfg(all(test, any(unix, windows)))]
#[test]
fn model_cleanup_resumes_after_only_file_permissions_changed() {
    let lease = crate::test_support::maintenance::DataMaintenanceLease;
    for version in [1, 2] {
        for stage in ["confirmed", "renamed", "staged"] {
            let (f, job, keeper, target) = interrupted_cleanup(version, stage);
            let weights = f.root.join(&keeper).join("weights/model.bin");
            let before = [permission_of(&target), permission_of(&weights)];
            add_reading(&f.root);
            assert_ne!(before[0], permission_of(&target), "{version} {stage}");
            assert_ne!(before[1], permission_of(&weights), "{version} {stage}");
            let f = f.cold();
            let work = plan(&f.storage, None).unwrap().remove(0);
            execute(&f.storage, &f.root, vec![work], &job, &lease)
                .unwrap_or_else(|error| panic!("{version} {stage}: {error}"));
            assert!(!target.exists(), "{version} {stage}");
            assert!(!f.root.join(&f.package).exists(), "{version} {stage}");
            assert!(weights.is_file(), "{version} {stage}");
        }
    }
}

#[cfg(all(test, any(unix, windows)))]
#[test]
fn model_cleanup_continues_a_record_of_an_earlier_version() {
    let lease = crate::test_support::maintenance::DataMaintenanceLease;
    let record = |f: &Fixture| -> String {
        f.storage
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT value_json FROM app_settings WHERE key=?1",
                [format!("{PREFIX}{}", f.package)],
                |row| row.get(0),
            )
            .unwrap()
    };
    for version in [1, 2] {
        for stage in ["confirmed", "renamed", "staged"] {
            let writing = mon_native::identity::earlier_format::writing();
            let (f, job, keeper, target) = interrupted_cleanup(version, stage);
            drop(writing);
            assert!(
                record(&f).contains("\"changeSeconds\""),
                "{version} {stage}"
            );
            let f = f.cold();
            let work = plan(&f.storage, None).unwrap().remove(0);
            execute(&f.storage, &f.root, vec![work], &job, &lease)
                .unwrap_or_else(|error| panic!("{version} {stage}: {error}"));
            assert!(!target.exists(), "{version} {stage}");
            assert!(!f.root.join(&f.package).exists(), "{version} {stage}");
            assert!(f.root.join(&keeper).join("weights/model.bin").is_file());
            // The rewritten record does not carry the change time over.
            assert!(
                !record(&f).contains("\"changeSeconds\""),
                "{version} {stage}"
            );
        }
    }
}

#[cfg(all(test, any(unix, windows)))]
#[test]
fn model_cleanup_keeps_writable_or_replaced_files() {
    let lease = crate::test_support::maintenance::DataMaintenanceLease;
    for version in [1, 2] {
        for stage in ["confirmed", "renamed", "staged"] {
            for change in ["writable", "writable keeper", "replaced"] {
                let (f, job, keeper, target) = interrupted_cleanup(version, stage);
                let weights = f.root.join(&keeper).join("weights/model.bin");
                let changed = if change == "writable keeper" {
                    &weights
                } else {
                    &target
                };
                if change == "replaced" {
                    // The same bytes in another file are not the confirmed file.
                    let bytes = std::fs::read(changed).unwrap();
                    std::fs::rename(changed, f.root.with_file_name("retained-original")).unwrap();
                    std::fs::write(changed, bytes).unwrap();
                } else {
                    let before = permission_of(changed);
                    #[cfg(windows)]
                    mon_native::test_support::grant_everyone(changed, "(W)");
                    #[cfg(unix)]
                    mon_native::test_support::set_private(changed, 0o620);
                    assert_ne!(before, permission_of(changed));
                }
                let f = f.cold();
                let work = plan(&f.storage, None).unwrap().remove(0);
                assert!(
                    execute(&f.storage, &f.root, vec![work], &job, &lease).is_err(),
                    "{version} {stage} {change}"
                );
                assert!(target.is_file(), "{version} {stage} {change}");
                assert!(weights.is_file(), "{version} {stage} {change}");
            }
        }
    }
}
