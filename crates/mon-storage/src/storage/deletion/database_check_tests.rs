//! 会議とモデルの削除と削除の状態の表示で、DB全体の検査を繰り返す回数。
use super::audio::{operations as audio, source_deleted as audio_source_deleted};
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

fn delete_audio(f: &Fixture, meeting: &str) {
    let lease = DataMaintenanceLease;
    let mut prepared =
        audio::Prepared::fresh(&f.storage, meeting, &lease, &never_cancelled).unwrap();
    let confirmation = prepared.preview().confirmation_id;
    let receipt = prepared
        .execute(
            &f.storage,
            &lease,
            &confirmation,
            false,
            &never_cancelled,
            &|_| {},
        )
        .unwrap();
    assert!(receipt.audio_deleted);
}

#[test]
fn showing_that_audio_was_deleted_does_not_inspect_the_database() {
    let f = Fixture::new();
    delete_audio(&f, &f.meeting);
    let ids = [f.meeting.clone(), f.other.clone()];
    let (rows, count) = counted(|| f.storage.meeting_deletion_availability(&ids).unwrap());
    assert_eq!(rows[0].audio_deleted, Some(true));
    assert_eq!(rows[1].audio_deleted, Some(false));
    assert!(rows
        .iter()
        .all(|row| row.available && row.blockers.is_empty()));
    assert_eq!(count, 0);
}

#[test]
fn audio_that_was_changed_after_deletion_is_still_checked_before_use() {
    let f = Fixture::new();
    delete_audio(&f, &f.meeting);
    let db = f.storage.connection.lock().unwrap();
    db.execute(
        "UPDATE file_assets SET state='ready' WHERE meeting_id=?1",
        [&f.meeting],
    )
    .unwrap();
    // 表示は DB 全体を検査せずに「不明」にする。使う前の確認は、これまでどおり記録を照合して止める。
    drop(db);
    let (rows, count) = counted(|| {
        f.storage
            .meeting_deletion_availability(std::slice::from_ref(&f.meeting))
            .unwrap()
    });
    assert_eq!(rows[0].audio_deleted, None);
    assert_eq!(count, 0);
    let db = f.storage.connection.lock().unwrap();
    let (error, count) = counted(|| audio_source_deleted(&db, &f.meeting).unwrap_err());
    assert_eq!(
        error,
        "削除済み音声の資産・区間・トラック履歴が変更されています"
    );
    assert!(count > 0);
}

/// 会議の削除と音声だけの削除を `each` 件ずつ完了させて閉じる。
fn completed_deletions(root: &std::path::Path, each: usize) {
    let storage = crate::storage::Storage::open(root.into()).unwrap();
    let lease = DataMaintenanceLease;
    for _ in 0..each {
        let meeting = storage.create_meeting("削除する会議").unwrap().id;
        let mut prepared = Prepared::fresh_directory(&storage, &meeting, &never_cancelled).unwrap();
        let confirmation = prepared.preview().confirmation_id;
        let receipt = prepared
            .execute(
                &storage,
                &lease,
                &confirmation,
                false,
                &never_cancelled,
                &|_| {},
            )
            .unwrap();
        assert!(receipt.deleted);

        let meeting = storage.create_meeting("音声を消す会議").unwrap().id;
        let audio = format!("meetings/{meeting}/audio/source.flac");
        let path = storage.root().join(&audio);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"audio").unwrap();
        storage
            .register_ready_meeting_asset(&meeting, std::path::Path::new(&audio), "audio/flac")
            .unwrap();
        let mut prepared =
            audio::Prepared::fresh(&storage, &meeting, &lease, &never_cancelled).unwrap();
        let confirmation = prepared.preview().confirmation_id;
        let receipt = prepared
            .execute(
                &storage,
                &lease,
                &confirmation,
                false,
                &never_cancelled,
                &|_| {},
            )
            .unwrap();
        assert!(receipt.audio_deleted);
    }
}

#[test]
fn startup_inspects_the_database_once_however_many_deletions_were_completed() {
    for each in [1, 4] {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("data");
        completed_deletions(&root, each);
        let (storage, count) = counted(|| crate::storage::Storage::open(root).unwrap());
        assert!(!storage.data_write_blocked());
        assert_eq!(count, 1, "削除の記録 {each} 件ずつ");
    }
}
