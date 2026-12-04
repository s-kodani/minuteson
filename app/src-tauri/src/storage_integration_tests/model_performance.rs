//! Private synthetic packages; no downloaded engine is executed or removed.
use crate::analysis_worker::AnalysisController;
use crate::storage::{deletion::models::operations, Storage};
use mon_storage::test_support::model_deletion::*;
use std::cell::Cell;
#[cfg(windows)]
use std::path::PathBuf;

#[test]
fn model_delete_and_resume_keep_notification_owners_active() {
    let f = Fixture::new();
    let c = AnalysisController::default();
    let history = c.begin_notice_storage().unwrap();
    let owner = c.begin_model_deletion(false, false, &|| false).unwrap();
    let mut p =
        operations::Prepared::fresh(&f.storage, &f.root, &f.package, &f.review, &owner, &|| {
            false
        })
        .unwrap();
    let preview = p.preview();
    let stop = Cell::new(false);
    assert!(p
        .execute(
            &f.storage,
            &owner,
            &preview.confirmation_id,
            false,
            &|| stop.get(),
            &|phase| if phase == "model_delete_scope_fixed" {
                stop.set(true);
            },
        )
        .is_err());
    history.validate_active().unwrap();
    assert!(f.path("cli").exists());
    drop(owner);
    let owner = c
        .begin_model_deletion_maintenance(&f.storage, &preview.operation_id, false, false, &|| {
            false
        })
        .unwrap();
    let next_history = c.begin_notice_storage().unwrap();
    let mut p =
        operations::Prepared::pending(&f.storage, &f.root, &preview.operation_id, &owner, &|| {
            false
        })
        .unwrap();
    let receipt = p
        .execute(
            &f.storage,
            &owner,
            &p.preview().confirmation_id,
            false,
            &|| false,
            &|_| {},
        )
        .unwrap();
    assert!(receipt.body_deleted && receipt.history_retained);
    assert!(!f.path("cli").exists());
    assert_eq!(f.storage.list_meetings().unwrap().len(), 1);
    history.validate_active().unwrap();
    next_history.validate_active().unwrap();
    drop(owner);
    assert!(c.begin_model_deletion(false, false, &|| false).is_ok());
}

#[test]
fn global_maintenance_cannot_authorize_model_body_removal() {
    let f = Fixture::new();
    let c = AnalysisController::default();
    let global = c.begin_data_maintenance(false, false, &|| false).unwrap();
    assert!(operations::Prepared::fresh(
        &f.storage,
        &f.root,
        &f.package,
        &f.review,
        &global,
        &|| false,
    )
    .is_err());
    assert!(f.path("cli").exists());
    assert_eq!(f.operation_count(), 0);
}

#[test]
fn model_review_hashes_outside_database_lock_and_retains_exact_consent() {
    let f = Fixture::new();
    let owner = AnalysisController::default()
        .begin_model_deletion(false, false, &|| false)
        .unwrap();
    let _measure = crate::operation_observation::Scope::enter("test", |_| {});
    let observed = Cell::new(false);
    let mut prepared =
        operations::Prepared::fresh(&f.storage, &f.root, &f.package, &f.review, &owner, &|| {
            if crate::operation_observation::measurements().1 > 0 {
                if let Some(count) = try_meeting_count(&f.storage) {
                    assert_eq!(count, 1);
                    observed.set(true);
                }
            }
            false
        })
        .unwrap();
    assert!(observed.get(), "file hashing monopolized the database");
    let preview = prepared.preview();
    std::fs::write(f.path("weights/model.bin"), b"changed after preview").unwrap();
    assert!(prepared
        .execute(
            &f.storage,
            &owner,
            &preview.confirmation_id,
            false,
            &|| false,
            &|_| {}
        )
        .is_err());
    assert!(f.path("weights/model.bin").is_file());
    assert!(f.storage.list_meetings().is_ok());
}

#[test]
fn model_removal_releases_database_and_write_bypass_at_every_boundary() {
    for inject_unknown in [false, true] {
        let f = Fixture::new();
        let _cache = crate::storage::deletion::verification::Scope::enter();
        let owner = AnalysisController::default()
            .begin_model_deletion(false, false, &|| false)
            .unwrap();
        let p = operations::Prepared::fresh(
            &f.storage,
            &f.root,
            &f.package,
            &f.review,
            &owner,
            &|| false,
        )
        .unwrap()
        .preview();
        prepare_removal(&f, &p.operation_id, &owner, &|| false).unwrap();
        start_removal(&f.storage, &p.operation_id, &owner, &|| false).unwrap();
        let boundaries = Cell::new(0usize);
        let result = run_removal(&f.storage, &p.operation_id, &owner, &|| false, &|event| {
            let ordinary_write =
                try_ordinary_write(&f.storage).expect("I/O retained the shared DB lock");
            if event != "completed" {
                assert!(ordinary_write.is_err(), "write bypass survived at {event}");
            }
            boundaries.set(boundaries.get() + 1);
            if inject_unknown && event == "beforeUnlink" {
                std::fs::write(f.path("unknown"), b"retain unknown").unwrap();
            }
        });
        assert!(boundaries.get() > 0);
        if inject_unknown {
            assert!(result.is_err());
            assert_eq!(std::fs::read(f.path("unknown")).unwrap(), b"retain unknown");
            assert!(f.storage.data_write_blocked());
        } else {
            assert!(result.unwrap().completed());
            assert!(!f.path("").exists());
        }
        assert_eq!(f.storage.list_meetings().unwrap()[0].title, "KEEP");
    }
}

#[test]
#[ignore = "explicit synthetic benchmark; writes and removes only private temporary packages"]
fn benchmark_model_review_and_removal() {
    use std::io::Write;
    let bytes: usize = std::env::var("MON_OPERATION_BENCH_BYTES")
        .unwrap_or("268435456".into())
        .parse()
        .unwrap();
    assert!(matches!(bytes, 268435456 | 2147483648));
    for run in 0..3 {
        let f = Fixture::new();
        let mut file = std::fs::File::create(f.path("weights/model.bin")).unwrap();
        let block = vec![b'm'; 1024 * 1024];
        for _ in 0..bytes / block.len() {
            file.write_all(&block).unwrap();
        }
        file.sync_all().unwrap();
        drop(file);
        let owner = AnalysisController::default()
            .begin_model_deletion(false, false, &|| false)
            .unwrap();
        let _cache = (std::env::var("MON_OPERATION_BENCH_UNCACHED").as_deref() != Ok("1"))
            .then(crate::storage::deletion::verification::Scope::enter);
        let _measure = crate::operation_observation::Scope::enter("benchmark", |_| {});
        let started = std::time::Instant::now();
        let mut p = operations::Prepared::fresh(
            &f.storage,
            &f.root,
            &f.package,
            &f.review,
            &owner,
            &|| false,
        )
        .unwrap();
        let review_ms = started.elapsed().as_millis();
        let review_reads = crate::operation_observation::measurements();
        // Preview and execution are distinct native workers. Never reuse pins
        // across the human confirmation boundary in the measured path.
        drop(_cache);
        let _cache = (std::env::var("MON_OPERATION_BENCH_UNCACHED").as_deref() != Ok("1"))
            .then(crate::storage::deletion::verification::Scope::enter);
        let started = std::time::Instant::now();
        let result = p
            .execute(
                &f.storage,
                &owner,
                &p.preview().confirmation_id,
                false,
                &|| false,
                &|_| {},
            )
            .unwrap();
        assert!(result.body_deleted && !f.path("").exists());
        println!(
            "{}",
            serde_json::json!({"bytes":bytes,"run":run,"reviewMs":review_ms,"removalMs":started.elapsed().as_millis(),
            "reviewReadBytes":review_reads.0,"reviewChecks":review_reads.1,"totalReadBytes":crate::operation_observation::measurements().0,
            "totalChecks":crate::operation_observation::measurements().1})
        );
    }
}

#[cfg(windows)]
#[test]
fn windows_native_appdata_spelling_reviews_and_deletes_only_the_confirmed_model() {
    let f = Fixture::new();
    let plain = PathBuf::from(f.root.to_str().unwrap().strip_prefix(r"\\?\").unwrap());
    assert_ne!(plain, plain.canonicalize().unwrap());
    let opened = open_model_root(&plain).unwrap();
    let canonical = open_model_root(&f.root).unwrap();
    assert_eq!(opened.proof().unwrap(), canonical.proof().unwrap());
    assert!(open_model_root(&plain.join("..").join("models")).is_err());
    // Parent pins intentionally protect this model root until the assertion ends.
    drop(opened);
    drop(canonical);
    let owner = AnalysisController::default()
        .begin_model_deletion(false, false, &|| false)
        .unwrap();
    let mut p =
        operations::Prepared::fresh(&f.storage, &plain, &f.package, &f.review, &owner, &|| false)
            .unwrap();
    let receipt = p
        .execute(
            &f.storage,
            &owner,
            &p.preview().confirmation_id,
            false,
            &|| false,
            &|_| {},
        )
        .unwrap();
    assert!(receipt.body_deleted && !f.path("").exists());
    assert_eq!(f.storage.list_meetings().unwrap()[0].title, "KEEP");
}

#[test]
fn directory_model_request_deletes_the_copy_without_reading_model_contents() {
    let f = Fixture::new();
    let controller = crate::analysis_worker::AnalysisController::default();
    let lease = controller
        .begin_model_deletion(false, false, &|| false)
        .unwrap();
    let _measurement = crate::operation_observation::Scope::enter("test", |_| {});
    let mut p = operations::Prepared::fresh_directory(
        &f.storage,
        &f.root,
        &f.package,
        &f.review,
        &lease,
        &|| false,
    )
    .unwrap();
    assert_eq!(p.preview().scope_mode, "directory");
    assert_eq!(p.preview().target_directory, f.root.join(&f.package));
    std::fs::write(
        f.root.join(&f.package).join("weights/model.bin"),
        b"modified model",
    )
    .unwrap();
    std::fs::write(f.root.join(&f.package).join("unknown.tmp"), b"unknown").unwrap();
    let outside = f.root.join("keep.txt");
    std::fs::write(&outside, b"keep").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, f.root.join(&f.package).join("link")).unwrap();
    let receipt = p
        .execute(
            &f.storage,
            &lease,
            &p.preview().confirmation_id,
            false,
            &|| false,
            &|_| {},
        )
        .unwrap();
    assert!(receipt.body_deleted && receipt.history_retained);
    assert!(!f.root.join(&f.package).exists());
    assert_eq!(std::fs::read(&outside).unwrap(), b"keep");
    assert_eq!(f.storage.list_meetings().unwrap().len(), 1);
    assert_eq!(crate::operation_observation::measurements(), (0, 0));
    assert!(has_placement_history(&f.storage, &f.package).unwrap());
}

#[test]
fn directory_model_request_resumes_after_cold_reopen_without_rechecking_contents() {
    let mut f = Fixture::new();
    let controller = crate::analysis_worker::AnalysisController::default();
    let lease = controller
        .begin_model_deletion(false, false, &|| false)
        .unwrap();
    let mut p = operations::Prepared::fresh_directory(
        &f.storage,
        &f.root,
        &f.package,
        &f.review,
        &lease,
        &|| false,
    )
    .unwrap();
    let stop = Cell::new(false);
    let operation = p.preview().operation_id;
    assert!(p
        .execute(
            &f.storage,
            &lease,
            &p.preview().confirmation_id,
            false,
            &|| stop.get(),
            &|phase| if phase == "model_delete_scope_fixed" {
                stop.set(true);
            }
        )
        .is_err());
    drop(lease);
    let root = f.storage.root().to_path_buf();
    let placeholder = tempfile::tempdir().unwrap();
    drop(std::mem::replace(
        &mut f.storage,
        Storage::open(placeholder.path().into()).unwrap(),
    ));
    f.storage = Storage::open_with_models(root, f.root.clone()).unwrap();
    let lease = controller
        .begin_model_deletion_maintenance(&f.storage, &operation, false, false, &|| false)
        .unwrap();
    let _measurement = crate::operation_observation::Scope::enter("test", |_| {});
    assert!(crate::storage::deletion::automatic::model(
        &f.storage,
        &f.root,
        &lease,
        &operation,
        &|| false
    )
    .unwrap());
    assert!(!f.root.join(&f.package).exists());
    assert_eq!(crate::operation_observation::measurements(), (0, 0));
    assert_eq!(f.storage.list_meetings().unwrap().len(), 1);
}
