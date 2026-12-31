//! 会議とモデルの削除で、DB全体の検査を繰り返す回数。
use super::database::{inspections, trusted_schema};
#[cfg(feature = "test-support")]
use super::models::{self, operations as model, tests::Fixture as ModelFixture};
use super::operations::{test_support::Fixture, Prepared};
use crate::storage::test_support::never_cancelled;
use crate::test_support::maintenance::DataMaintenanceLease;

fn counted<T>(work: impl FnOnce() -> T) -> (T, usize) {
    let before = inspections();
    let value = work();
    (value, inspections() - before)
}
fn review(f: &Fixture) -> Prepared {
    Prepared::fresh_directory(&f.storage, &f.meeting, &never_cancelled).unwrap()
}

#[test]
fn a_meeting_deletion_review_inspects_the_unchanged_database_once() {
    let f = Fixture::new();
    let (mut prepared, count) = counted(|| review(&f));
    assert!(prepared.preview().execute_allowed);
    assert_eq!(count, 1);
    let (result, count) = counted(|| prepared.refresh(&f.storage, &never_cancelled));
    result.unwrap();
    assert_eq!(count, 1);

    let pending = f.pending().preview().operation_id;
    let (prepared, count) =
        counted(|| Prepared::pending(&f.storage, &pending, &never_cancelled).unwrap());
    assert!(prepared.preview().execute_allowed);
    assert_eq!(count, 1);
}

#[test]
fn a_meeting_deletion_inspects_again_after_a_write_and_a_rollback() {
    let f = Fixture::new();
    let mut prepared = review(&f);
    let confirmation = prepared.preview().confirmation_id;
    let seen = std::cell::Cell::new(false);
    let receipt = prepared
        .execute(
            &f.storage,
            &DataMaintenanceLease,
            &confirmation,
            false,
            &never_cancelled,
            &|phase| {
                // 削除の同意を記録する前。ここは接続にまだ書き込める。
                if phase != "fixing_delete_scope" {
                    return;
                }
                seen.set(true);
                let db = f.storage.connection.lock().unwrap();
                trusted_schema(&db).unwrap();
                assert_eq!(counted(|| trusted_schema(&db).unwrap()).1, 0);
                // 行を書き込んで取り消した後は、内容が同じでも検査し直す。
                db.execute_batch("BEGIN IMMEDIATE; UPDATE meetings SET title=title; ROLLBACK")
                    .unwrap();
                assert_eq!(counted(|| trusted_schema(&db).unwrap()).1, 1);
                // 確定した書き込みの後も同じ。
                db.execute_batch("UPDATE meetings SET title=title").unwrap();
                assert_eq!(counted(|| trusted_schema(&db).unwrap()).1, 1);
            },
        )
        .unwrap();
    assert!(seen.get() && receipt.deleted);
}

#[test]
fn a_reference_broken_during_a_meeting_deletion_is_found() {
    let f = Fixture::new();
    let mut prepared = review(&f);
    let confirmation = prepared.preview().confirmation_id;
    let error = prepared
        .execute(
            &f.storage,
            &DataMaintenanceLease,
            &confirmation,
            false,
            &never_cancelled,
            &|phase| {
                if phase == "fixing_delete_scope" {
                    let db = f.storage.connection.lock().unwrap();
                    trusted_schema(&db).unwrap();
                    db.execute_batch(
                            "PRAGMA foreign_keys=OFF;
                             INSERT INTO speakers VALUES('orphan','missing','l','s',NULL,'mix','unknown',1);
                             PRAGMA foreign_keys=ON",
                        )
                        .unwrap();
                }
            },
        )
        .unwrap_err();
    assert_eq!(error, "削除前のDB参照整合性を確認できません");
    assert!(f.storage.get_meeting(&f.meeting).unwrap().is_some());
}

#[cfg(feature = "test-support")]
#[test]
fn a_model_deletion_review_inspects_the_unchanged_database_once() {
    let f = ModelFixture::new();
    let lease = DataMaintenanceLease;
    let operation = uuid::Uuid::new_v4().to_string();
    models::test_support::prepare_removal(&f, &operation, &lease, &never_cancelled).unwrap();
    let (mut prepared, count) = counted(|| {
        model::Prepared::pending(&f.storage, &f.root, &operation, &lease, &never_cancelled).unwrap()
    });
    assert!(prepared.preview().execute_allowed);
    assert_eq!(count, 1);
    let (result, count) = counted(|| prepared.refresh(&f.storage, &lease, &never_cancelled));
    result.unwrap();
    assert_eq!(count, 1);
}
