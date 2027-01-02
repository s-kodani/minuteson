use super::fixture::Fixture;

#[test]
fn placement_runtime_and_reopen_refuse_changed_control_shape_or_identity() {
    for kind in ["shape", "metadata", "file", "lock", "missing-lock"] {
        // Windows refuses to write over or rename the lock that the pending placement holds.
        if cfg!(windows) && matches!(kind, "lock" | "missing-lock") {
            continue;
        }
        let f = Fixture::new();
        let snapshot = f
            .storage
            .prepare_relocation_snapshot(&crate::test_support::never_cancelled)
            .unwrap();
        f.intent(&snapshot);
        let p = f
            .bootstrap
            .pending_placement(&f.operation, &snapshot)
            .unwrap();
        match kind {
            "shape" => p.db.execute_batch("DROP TRIGGER path_fixed;").unwrap(),
            "metadata" => {
                p.db.execute("UPDATE metadata SET state='ready'", [])
                    .map(|_| ())
                    .unwrap()
            }
            "file" => {
                if !mon_native::test_support::rename_substitution(
                    f.control(),
                    f.control().with_extension("retained"),
                ) {
                    continue;
                }
                std::fs::write(f.control(), b"keep control replacement").unwrap();
            }
            "lock" => std::fs::write(&p.lock_path, b"keep lock replacement").unwrap(),
            "missing-lock" => {
                std::fs::rename(&p.lock_path, p.lock_path.with_extension("retained-lock")).unwrap()
            }
            _ => unreachable!(),
        }
        assert!(p.progress().is_err(), "{kind}");
        drop(p);
        assert!(
            f.bootstrap
                .pending_placement(&f.operation, &snapshot)
                .is_err(),
            "{kind}"
        );
        assert!(!f.target.join("meetings.sqlite3").exists());
    }
}

#[test]
fn placement_owner_drop_releases_only_its_lock_with_a_retained_duplicate_descriptor() {
    let f = Fixture::new();
    let snapshot = f
        .storage
        .prepare_relocation_snapshot(&crate::test_support::never_cancelled)
        .unwrap();
    f.intent(&snapshot);
    let p = f
        .bootstrap
        .pending_placement(&f.operation, &snapshot)
        .unwrap();
    // A duplicated open file description models the descriptor inherited by a
    // concurrently spawning child before its close-on-exec boundary. It grants
    // no placement owner and performs no protected SQLite work.
    let retained = p.lock.try_clone().unwrap();
    assert!(f
        .bootstrap
        .pending_placement(&f.operation, &snapshot)
        .is_err());
    drop(p);
    let next = f
        .bootstrap
        .pending_placement(&f.operation, &snapshot)
        .unwrap();
    assert!(retained.metadata().unwrap().is_file());
    // Closing a stale duplicate must not release a separately acquired owner.
    drop(retained);
    assert!(f
        .bootstrap
        .pending_placement(&f.operation, &snapshot)
        .is_err());
    drop(next);
    assert!(f
        .bootstrap
        .pending_placement(&f.operation, &snapshot)
        .is_ok());
}
