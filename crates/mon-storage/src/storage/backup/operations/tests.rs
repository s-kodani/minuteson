use super::*;
use mon_native::publication::Destination;
use publication::tests::all_rows;
use std::cell::RefCell;

#[test]
fn restore_operation_changed_validation_database_is_rejected_before_reconstruction_without_repair_or_live_writes(
) {
    let f = fixture();
    let mut selected = f
        .target
        .prepare_additive_restore(
            &f.path,
            &crate::storage::test_support::never_cancelled,
            &|_| {},
        )
        .unwrap();
    let preview = selected.preview();
    let before = rows(&f.target);
    selected.archive.database.execute_batch("PRAGMA query_only=OFF; UPDATE meetings SET title='changed source'; PRAGMA query_only=ON;").unwrap();
    assert!(selected
        .publish(
            &f.target,
            &preview.confirmation_id,
            &crate::storage::test_support::never_cancelled,
            &|_| panic!("must reject before rebuilding")
        )
        .err()
        .unwrap()
        .contains("確認用DB"));
    assert!(selected
        .refresh(
            &f.target,
            &crate::storage::test_support::never_cancelled,
            &|_| panic!("must reject before rebuilding")
        )
        .is_err());
    assert_eq!(selected.preview(), preview);
    assert_eq!(rows(&f.target), before);
    assert!(!f.target.maintenance.load(Ordering::Acquire));
    assert_eq!(
        selected
            .archive
            .database
            .query_row(
                "SELECT count(*) FROM meetings WHERE title='changed source'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        2
    );
}

#[test]
fn restore_operation_capacity_confirmation_is_rechecked_before_durable_reservation_and_refresh_restores_a_valid_bound(
) {
    let f = fixture();
    let mut selected = f
        .target
        .prepare_additive_restore(
            &f.path,
            &crate::storage::test_support::never_cancelled,
            &|_| {},
        )
        .unwrap();
    // Fault-inject the confirmation bound, not the disk's actual free capacity.
    selected.preview.required_bytes = 0;
    let before = rows(&f.target);
    assert!(selected
        .publish(
            &f.target,
            &selected.preview().confirmation_id,
            &crate::storage::test_support::never_cancelled,
            &|_| {}
        )
        .err()
        .unwrap()
        .contains("必要容量"));
    assert_eq!(rows(&f.target), before);
    let refreshed = selected
        .refresh(
            &f.target,
            &crate::storage::test_support::never_cancelled,
            &|_| {},
        )
        .unwrap();
    assert!(refreshed.required_bytes > CAPACITY_RESERVE);
    assert_eq!(rows(&f.target), before);
}

struct Fixture {
    target: Storage,
    path: PathBuf,
    // 一時フォルダーは最後に破棄する。Windows では開いた DB があると削除できない。
    output: tempfile::TempDir,
    target_root: tempfile::TempDir,
}
fn fixture() -> Fixture {
    static ARCHIVE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let output = tempfile::tempdir().unwrap();
    let path = output.path().join("selected.monbackup");
    archive::tests::cached_archive(&ARCHIVE, &path, |source| {
        archive::tests::meeting(source, "first");
        archive::tests::meeting(source, "second");
    });
    let target_root = tempfile::tempdir().unwrap();
    let target = Storage::open(target_root.path().into()).unwrap();
    archive::tests::meeting(&target, "existing");
    Fixture {
        output,
        target_root,
        target,
        path,
    }
}
fn rows(storage: &Storage) -> Vec<Vec<Vec<rusqlite::types::Value>>> {
    all_rows(&storage.connection.lock().unwrap())
}

#[test]
fn failed_and_cancelled_imports_do_not_block_restoring_other_meetings() {
    let root = tempfile::tempdir().unwrap();
    let output = tempfile::tempdir().unwrap();
    let target_root = tempfile::tempdir().unwrap();
    let source = Storage::open(root.path().into()).unwrap();
    archive::tests::meeting(&source, "completed-import");
    source.create_meeting("未収録の会議").unwrap();
    for code in ["failed", "cancelled"] {
        let (import, _, _) = crate::storage::imports::tests::pending(&source, code);
        source
            .fail_audio_import(&import.id, code, "音声確定前に終了")
            .unwrap();
    }
    let path = output.path().join("including-failed-imports.monbackup");
    source.create_backup_archive(&path, &|| false).unwrap();
    let target = Storage::open(target_root.path().into()).unwrap();
    let selected = target
        .prepare_additive_restore(&path, &|| false, &|_| {})
        .unwrap();
    let receipt = selected
        .publish(
            &target,
            &selected.preview().confirmation_id,
            &|| false,
            &|_| {},
        )
        .unwrap();
    assert_eq!(receipt.meeting_ids.len(), 4);
    let db = target.connection.lock().unwrap();
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM meetings WHERE lifecycle='draft'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap(),
        3
    );
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM meeting_audio_commits", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM audio_import_commits", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    drop(db);
    let second = output.path().join("backed-up-again.monbackup");
    target.create_backup_archive(&second, &|| false).unwrap();
    assert!(target
        .prepare_additive_restore(&second, &|| false, &|_| {})
        .is_ok());
}

#[test]
fn restore_operation_preview_fully_reconstructs_read_only_reports_capacity_and_cleans_owned_copies_on_drop(
) {
    let f = fixture();
    let before = rows(&f.target);
    let paths = std::fs::read_dir(f.target_root.path()).unwrap().count();
    let phases = RefCell::new(vec![]);
    let selected = f
        .target
        .prepare_additive_restore(
            &f.path,
            &crate::storage::test_support::never_cancelled,
            &|p| {
                phases.borrow_mut().push(p.to_owned());
                assert!(f.target.create_meeting("確認中の書込みを拒否").is_err());
                assert!(f
                    .target
                    .connection
                    .lock()
                    .unwrap()
                    .execute_batch("PRAGMA foreign_keys=OFF")
                    .is_err());
            },
        )
        .unwrap();
    let preview = selected.preview();
    assert_eq!(preview.meeting_titles.len(), 2);
    assert!(preview.required_bytes >= CAPACITY_RESERVE);
    assert!(preview.available_bytes >= preview.required_bytes);
    assert_eq!(
        *phases.borrow(),
        vec!["reading", "reconstructing", "verifying"]
    );
    assert_eq!(rows(&f.target), before);
    assert!(!f.target.maintenance.load(Ordering::Acquire));
    assert_eq!(
        std::fs::read_dir(f.target_root.path()).unwrap().count(),
        paths + 1
    );
    drop(selected);
    assert_eq!(
        std::fs::read_dir(f.target_root.path()).unwrap().count(),
        paths
    );
}

#[test]
fn backup_operation_confirmed_publication_is_terminal_on_lost_response_and_never_overwrites_later_external_edits(
) {
    let f = fixture();
    let path = f.output.path().join("new.monbackup");
    let mut selected = f
        .target
        .prepare_backup_destination(&path, &crate::storage::test_support::never_cancelled)
        .unwrap();
    let preview = selected.preview();
    assert!(!preview.replaces_existing);
    assert!(selected
        .publish(
            &f.target,
            &Uuid::new_v4().to_string(),
            &crate::storage::test_support::never_cancelled
        )
        .is_err());
    assert!(!path.exists());
    let receipt = selected
        .publish(
            &f.target,
            &preview.confirmation_id,
            &crate::storage::test_support::never_cancelled,
        )
        .unwrap();
    std::fs::write(&path, b"external edit after publication").unwrap();
    assert_eq!(
        selected
            .publish(&f.target, &preview.confirmation_id, &|| true)
            .unwrap(),
        receipt
    );
    assert_eq!(
        std::fs::read(&path).unwrap(),
        b"external edit after publication"
    );
    let path = f.output.path().join("race.monbackup");
    let mut selected = f
        .target
        .prepare_backup_destination(&path, &crate::storage::test_support::never_cancelled)
        .unwrap();
    std::fs::write(&path, b"created after selection").unwrap();
    assert!(selected
        .publish(
            &f.target,
            &selected.preview().confirmation_id,
            &crate::storage::test_support::never_cancelled
        )
        .is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"created after selection");
}

#[test]
fn restore_operation_partial_publication_cancel_keeps_existing_and_reconfirms_same_batch_without_double_addition(
) {
    let f = fixture();
    let mut selected = f
        .target
        .prepare_additive_restore(
            &f.path,
            &crate::storage::test_support::never_cancelled,
            &|_| {},
        )
        .unwrap();
    let preview = selected.preview();
    let before = f.target.list_meetings().unwrap();
    let existing = before
        .iter()
        .map(|m| m.id.clone())
        .collect::<std::collections::BTreeSet<_>>();
    let cancelled = std::cell::Cell::new(false);
    let check = || {
        let created = std::fs::read_dir(f.target_root.path().join("meetings"))
            .unwrap()
            .flatten()
            .any(|entry| {
                entry.file_type().unwrap().is_dir()
                    && entry
                        .file_name()
                        .to_str()
                        .is_some_and(|id| Uuid::parse_str(id).is_ok() && !existing.contains(id))
            });
        if created {
            cancelled.set(true);
        }
        cancelled.get()
    };
    assert!(selected
        .publish(&f.target, &preview.confirmation_id, &check, &|_| {})
        .is_err());
    assert!(cancelled.get());
    assert_eq!(f.target.list_meetings().unwrap(), before);
    for entry in std::fs::read_dir(f.target_root.path().join("meetings"))
        .unwrap()
        .flatten()
    {
        if let Some(id) = entry.file_name().to_str() {
            if Uuid::parse_str(id).is_ok() {
                assert!(existing.contains(id));
            }
        }
    }
    let refreshed = selected
        .refresh(
            &f.target,
            &crate::storage::test_support::never_cancelled,
            &|_| {},
        )
        .unwrap();
    assert_eq!(refreshed.batch_id, preview.batch_id);
    let receipt = selected
        .publish(
            &f.target,
            &refreshed.confirmation_id,
            &crate::storage::test_support::never_cancelled,
            &|_| {},
        )
        .unwrap();
    assert!(!receipt.already_published);
    assert_eq!(f.target.list_meetings().unwrap().len(), 3);
    assert!(
        selected
            .publish(
                &f.target,
                &refreshed.confirmation_id,
                &crate::storage::test_support::never_cancelled,
                &|_| {}
            )
            .unwrap()
            .already_published
    );
    assert_eq!(f.target.list_meetings().unwrap().len(), 3);
}

#[test]
fn restore_operation_exact_confirm_adds_and_replays_same_batch_after_source_moves_but_explicit_new_selection_adds_another_batch(
) {
    let f = fixture();
    let keep = f.target.list_meetings().unwrap();
    let selected = f
        .target
        .prepare_additive_restore(
            &f.path,
            &crate::storage::test_support::never_cancelled,
            &|_| {},
        )
        .unwrap();
    let preview = selected.preview();
    std::fs::rename(&f.path, f.output.path().join("moved.monbackup")).unwrap();
    let before = rows(&f.target);
    assert!(selected
        .publish(
            &f.target,
            &Uuid::new_v4().to_string(),
            &crate::storage::test_support::never_cancelled,
            &|_| {}
        )
        .is_err());
    assert_eq!(rows(&f.target), before);
    let receipt = selected
        .publish(
            &f.target,
            &preview.confirmation_id,
            &crate::storage::test_support::never_cancelled,
            &|_| {},
        )
        .unwrap();
    assert!(!receipt.already_published);
    assert_eq!(receipt.meeting_ids.len(), 2);
    for meeting in &keep {
        assert_eq!(
            f.target.get_meeting(&meeting.id).unwrap().as_ref(),
            Some(meeting)
        );
    }
    let before = rows(&f.target);
    let replay = selected
        .publish(
            &f.target,
            &preview.confirmation_id,
            &crate::storage::test_support::never_cancelled,
            &|_| panic!("terminal replay must not reconstruct"),
        )
        .unwrap();
    assert!(replay.already_published);
    assert_eq!(rows(&f.target), before);
    assert_eq!(
        receipt
            .meeting_ids
            .iter()
            .collect::<std::collections::BTreeSet<_>>(),
        replay.meeting_ids.iter().collect()
    );
    let another = f
        .target
        .prepare_additive_restore(
            &f.output.path().join("moved.monbackup"),
            &crate::storage::test_support::never_cancelled,
            &|_| {},
        )
        .unwrap();
    assert_ne!(another.preview().batch_id, preview.batch_id);
    let next = another
        .publish(
            &f.target,
            &another.preview().confirmation_id,
            &crate::storage::test_support::never_cancelled,
            &|_| {},
        )
        .unwrap();
    assert!(next
        .meeting_ids
        .iter()
        .all(|id| !receipt.meeting_ids.contains(id)));
    assert_eq!(f.target.list_meetings().unwrap().len(), 5);
}

#[test]
fn restore_operation_cancelled_preview_and_changed_private_audio_are_read_only_failures_and_never_redirect_input(
) {
    let f = fixture();
    let before = rows(&f.target);
    let paths = std::fs::read_dir(f.target_root.path()).unwrap().count();
    let phase = RefCell::new(String::new());
    assert!(f
        .target
        .prepare_additive_restore(
            &f.path,
            &|| phase.borrow().as_str() == "reconstructing",
            &|p| *phase.borrow_mut() = p.into()
        )
        .is_err());
    assert_eq!(rows(&f.target), before);
    assert_eq!(
        std::fs::read_dir(f.target_root.path()).unwrap().count(),
        paths
    );
    let selected = f
        .target
        .prepare_additive_restore(
            &f.path,
            &crate::storage::test_support::never_cancelled,
            &|_| {},
        )
        .unwrap();
    let asset = selected.archive.assets.values().next().unwrap();
    std::fs::write(asset, b"changed").unwrap();
    assert!(selected
        .publish(
            &f.target,
            &selected.preview().confirmation_id,
            &crate::storage::test_support::never_cancelled,
            &|_| {}
        )
        .is_err());
    assert_eq!(rows(&f.target), before);
    assert!(!f.target.maintenance.load(Ordering::Acquire));
}

#[test]
fn backup_operation_retains_selected_overwrite_proof_denies_changed_target_wrong_owner_and_format_and_cancel_keeps_existing(
) {
    let f = fixture();
    let path = f.output.path().join("destination.monbackup");
    std::fs::write(&path, b"original").unwrap();
    let selected = Destination::selected_backup(
        f.target_root.path(),
        &path,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    assert!(selected.replaces_existing());
    std::fs::write(&path, b"changed elsewhere").unwrap();
    let error = f
        .target
        .create_backup_selected(&selected, &crate::storage::test_support::never_cancelled)
        .err()
        .unwrap();
    assert!(!error.published);
    assert_eq!(std::fs::read(&path).unwrap(), b"changed elsewhere");
    let selected = Destination::selected_backup(
        f.target_root.path(),
        &path,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    let error = f
        .target
        .create_backup_selected(&selected, &|| true)
        .err()
        .unwrap();
    assert!(!error.published);
    assert_eq!(std::fs::read(&path).unwrap(), b"changed elsewhere");
    let wrong =
        Destination::selected(f.target_root.path(), &f.output.path().join("other.md")).unwrap();
    assert!(f
        .target
        .create_backup_selected(&wrong, &crate::storage::test_support::never_cancelled)
        .is_err());
    let root = tempfile::tempdir().unwrap();
    let wrong = Destination::selected_backup(
        root.path(),
        &path,
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    assert!(f
        .target
        .create_backup_selected(&wrong, &crate::storage::test_support::never_cancelled)
        .is_err());
    let receipt = f
        .target
        .create_backup_selected(&selected, &crate::storage::test_support::never_cancelled)
        .unwrap();
    assert_eq!(receipt.meeting_count, 1);
    assert!(receipt.size > 0);
    assert_eq!(std::fs::read_dir(f.output.path()).unwrap().count(), 2);
}

#[cfg(any(unix, windows))]
#[test]
fn restore_operation_rejects_links_wrong_extension_and_cross_destination_capability_without_writes()
{
    let f = fixture();
    let before = rows(&f.target);
    let link = f.output.path().join("link.monbackup");
    mon_native::symlink_or_return!(&f.path, &link);
    assert!(f
        .target
        .prepare_additive_restore(
            &link,
            &crate::storage::test_support::never_cancelled,
            &|_| {}
        )
        .is_err());
    assert!(f
        .target
        .prepare_additive_restore(
            Path::new("relative.monbackup"),
            &crate::storage::test_support::never_cancelled,
            &|_| {}
        )
        .is_err());
    let wrong = f.output.path().join("wrong.txt");
    std::fs::copy(&f.path, &wrong).unwrap();
    assert!(f
        .target
        .prepare_additive_restore(
            &wrong,
            &crate::storage::test_support::never_cancelled,
            &|_| {}
        )
        .is_err());
    let mut selected = f
        .target
        .prepare_additive_restore(
            &f.path,
            &crate::storage::test_support::never_cancelled,
            &|_| {},
        )
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let other = Storage::open(root.path().into()).unwrap();
    assert!(selected
        .refresh(
            &other,
            &crate::storage::test_support::never_cancelled,
            &|_| {}
        )
        .is_err());
    assert!(selected
        .publish(
            &other,
            &selected.preview().confirmation_id,
            &crate::storage::test_support::never_cancelled,
            &|_| {}
        )
        .is_err());
    assert_eq!(rows(&f.target), before);
    let hard = f.output.path().join("hard.monbackup");
    std::fs::hard_link(&f.path, &hard).unwrap();
    assert!(f
        .target
        .prepare_additive_restore(
            &f.path,
            &crate::storage::test_support::never_cancelled,
            &|_| {}
        )
        .is_err());
}

#[test]
fn changed_voice_registry_requires_reconfirmation_before_any_restored_rows_are_published() {
    let f = fixture();
    let mut prepared = f
        .target
        .prepare_additive_restore(&f.path, &|| false, &|_| {})
        .unwrap();
    let p = prepared.preview();
    f.target
        .connection
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO voice_people VALUES(?1,'追加された人物',1,0)",
            [Uuid::new_v4().to_string()],
        )
        .unwrap();
    let before = rows(&f.target);
    assert!(prepared
        .publish(&f.target, &p.confirmation_id, &|| false, &|_| {})
        .unwrap_err()
        .contains("人物"));
    assert_eq!(rows(&f.target), before);
    let next = prepared.refresh(&f.target, &|| false, &|_| {}).unwrap();
    assert_eq!(next.batch_id, p.batch_id);
    assert_ne!(next.confirmation_id, p.confirmation_id);
    assert_eq!(rows(&f.target), before);
}

/// 会議2件と、音声を保存した登録者1人。
struct VoiceFixture {
    target: Storage,
    path: PathBuf,
    target_clip: PathBuf,
    _output: tempfile::TempDir,
    _target_root: tempfile::TempDir,
}

fn registered_voice(storage: &Storage) -> PathBuf {
    let person = Uuid::new_v4().to_string();
    storage
        .connection
        .lock()
        .unwrap()
        .execute("INSERT INTO voice_people VALUES(?1,'田中',1,0)", [&person])
        .unwrap();
    registered_clip(storage, &person)
}

/// 登録済みの人物に、声の音声を1つ足す。
fn registered_clip(storage: &Storage, person: &str) -> PathBuf {
    let sample = Uuid::new_v4().to_string();
    let relative = crate::storage::voice::audio::relative(person, &sample).unwrap();
    crate::native_fs::private_directories(&storage.root.join("voices").join(person), true).unwrap();
    let data: Vec<u8> = (0..16_000u32)
        .flat_map(|frame| (frame as i16).to_le_bytes())
        .collect();
    let mut bytes = b"RIFF".to_vec();
    bytes.extend_from_slice(&(data.len() as u32 + 36).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&16_000u32.to_le_bytes());
    bytes.extend_from_slice(&32_000u32.to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&data);
    let path = crate::native_fs::join(&storage.root, &relative);
    std::fs::write(&path, &bytes).unwrap();
    // 登録音声は、アプリと同じく本人だけが読める権限で置く。
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let db = storage.connection.lock().unwrap();
    db.execute(
        "INSERT INTO voice_samples VALUES(?1,?2,?3,?4,2,?5,NULL,NULL,NULL,0,1000000,0)",
        rusqlite::params![
            sample,
            person,
            "a".repeat(64),
            mon_core::media::voice_identity::EXTRACTOR,
            mon_core::media::voice_identity::encode(&[1., 0.]).unwrap()
        ],
    )
    .unwrap();
    db.execute(
        "INSERT INTO voice_sample_audio(id,relative_path,size_bytes,content_hash,frame_count,state) VALUES(?1,?2,?3,?4,16000,'ready')",
        rusqlite::params![sample, relative, bytes.len() as i64, mon_core::hash::sha256_hex(&bytes)],
    )
    .unwrap();
    path
}

fn voice_source() -> (tempfile::TempDir, Storage) {
    let root = tempfile::tempdir().unwrap();
    let source = Storage::open(root.path().into()).unwrap();
    archive::tests::meeting(&source, "first");
    archive::tests::meeting(&source, "second");
    registered_voice(&source);
    (root, source)
}

fn voice_fixture() -> VoiceFixture {
    let (_root, source) = voice_source();
    let output = tempfile::tempdir().unwrap();
    let path = output.path().join("voices.monbackup");
    source
        .create_backup_archive(&path, &crate::storage::test_support::never_cancelled)
        .unwrap();
    let target_root = tempfile::tempdir().unwrap();
    let target = Storage::open(target_root.path().into()).unwrap();
    archive::tests::meeting(&target, "existing");
    let target_clip = registered_voice(&target);
    VoiceFixture {
        target,
        path,
        target_clip,
        _output: output,
        _target_root: target_root,
    }
}

fn prepared(f: &VoiceFixture) -> PreparedRestore {
    f.target
        .prepare_additive_restore(
            &f.path,
            &crate::storage::test_support::never_cancelled,
            &|_| {},
        )
        .unwrap()
}

fn publish(f: &VoiceFixture, selected: &PreparedRestore) -> Result<RestoreReceipt, String> {
    selected.publish(
        &f.target,
        &selected.preview().confirmation_id,
        &crate::storage::test_support::never_cancelled,
        &|_| {},
    )
}

/// 利用者の会議音声と登録音声の一覧。追加物も既存の内容の変化も現れる。
fn files(root: &std::path::Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    let mut found = Vec::new();
    let mut pending = vec![root.join("meetings"), root.join("voices")];
    while let Some(directory) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(directory) else {
            continue;
        };
        for entry in entries {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path.clone());
                found.push((path, None));
            } else {
                let bytes = std::fs::read(&path).unwrap();
                found.push((path, Some(bytes)));
            }
        }
    }
    found.sort();
    found
}

fn existing_rows(storage: &Storage) -> Vec<Vec<Vec<rusqlite::types::Value>>> {
    // 公開の予約の表は、失敗した公開でも残る。利用者のデータの表だけを比べる。
    rows(storage)
        .into_iter()
        .take(portable::TABLES.len())
        .collect()
}

fn set_modified(path: &std::path::Path, modified: std::time::SystemTime) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(modified)
        .unwrap();
}

/// 音声の長さは変えず、末尾の1バイトだけを変える。
fn flip_last_byte(path: &std::path::Path) {
    let mut bytes = std::fs::read(path).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    std::fs::write(path, bytes).unwrap();
}

/// 各音声の内容を、ちょうど2回だけ照合したことを確かめる。
fn assert_hashed_twice(sizes: &[u64]) {
    let hashed = super::super::HASHED.take();
    for size in sizes {
        let assets = sizes.iter().filter(|s| *s == size).count();
        assert_eq!(
            hashed.iter().filter(|s| *s == size).count(),
            2 * assets,
            "{size} bytes"
        );
    }
}

fn audio_sizes(archive: &archive::VerifiedArchive) -> Vec<u64> {
    archive
        .manifest
        .entries
        .iter()
        .filter(|entry| entry.asset_id.is_some())
        .map(|entry| entry.size)
        .collect()
}

#[test]
fn backup_hashes_each_audio_file_only_while_writing_and_reading_back() {
    let (_root, source) = voice_source();
    let output = tempfile::tempdir().unwrap();
    let path = output.path().join("counted.monbackup");
    super::super::HASHED.take();
    source
        .create_backup_archive(&path, &crate::storage::test_support::never_cancelled)
        .unwrap();
    let written = super::super::HASHED.take();
    let verified = archive::read(
        &mut std::fs::File::open(&path).unwrap(),
        output.path(),
        &crate::storage::test_support::never_cancelled,
    )
    .unwrap();
    super::super::HASHED.set(written);
    // 会議の説明はメモリーから書くので、照合は読み戻しの1回だけになる。
    let manifest = contents::manifest_bytes().len() as u64;
    let (manifests, audio): (Vec<_>, Vec<_>) = audio_sizes(&verified)
        .into_iter()
        .partition(|size| *size == manifest);
    assert_eq!(
        super::super::HASHED.with_borrow(|sizes| sizes.iter().filter(|s| **s == manifest).count()),
        manifests.len()
    );
    assert!(!audio.is_empty());
    assert_hashed_twice(&audio);
}

#[test]
fn restore_hashes_each_audio_file_only_while_extracting_and_reading_back() {
    let f = voice_fixture();
    super::super::HASHED.take();
    let selected = prepared(&f);
    publish(&f, &selected).unwrap();
    assert_hashed_twice(&audio_sizes(&selected.archive));
}

#[test]
fn restore_rejects_extracted_audio_changed_after_preview_before_placing_anything() {
    let f = voice_fixture();
    let selected = prepared(&f);
    let before = (rows(&f.target), files(&f.target.root));
    for asset in selected.archive.assets.values() {
        let bytes = std::fs::read(asset).unwrap();
        let modified = std::fs::metadata(asset).unwrap().modified().unwrap();
        for change in ["size", "time", "identity"] {
            match change {
                "size" => {
                    std::fs::write(asset, &bytes[1..]).unwrap();
                    set_modified(asset, modified);
                }
                "time" => set_modified(asset, modified + std::time::Duration::from_secs(1)),
                _ => {
                    let replacement = asset.with_extension("replacement");
                    let kept = asset.with_extension("kept");
                    std::fs::write(&replacement, &bytes).unwrap();
                    mon_native::test_support::set_private(&replacement, 0o600);
                    set_modified(&replacement, modified);
                    std::fs::rename(asset, &kept).unwrap();
                    std::fs::rename(&replacement, asset).unwrap();
                }
            }
            let error = publish(&f, &selected).unwrap_err();
            assert!(
                error.contains("SHA・容量が一致しません"),
                "{change}: {error}"
            );
            assert!(
                (rows(&f.target), files(&f.target.root)) == before,
                "{change}"
            );
            if change == "identity" {
                std::fs::remove_file(asset).unwrap();
                std::fs::rename(asset.with_extension("kept"), asset).unwrap();
            } else {
                std::fs::write(asset, &bytes).unwrap();
                set_modified(asset, modified);
            }
        }
    }
    publish(&f, &selected).unwrap();
}

#[test]
fn restore_read_back_failure_removes_every_addition_and_keeps_existing_data() {
    let f = voice_fixture();
    let selected = prepared(&f);
    let before = (existing_rows(&f.target), files(&f.target.root));
    let clip = std::fs::read(&f.target_clip).unwrap();
    // 1件目の会議・2件目の会議・登録音声のどれが壊れていても、全部を回収する。
    for asset in selected.archive.assets.values() {
        let bytes = std::fs::read(asset).unwrap();
        let modified = std::fs::metadata(asset).unwrap().modified().unwrap();
        // サイズ・更新日時・ファイルIDは変えずに書き換える。
        flip_last_byte(asset);
        set_modified(asset, modified);
        let error = publish(&f, &selected).unwrap_err();
        assert!(error.contains("公開前の管理ファイル"), "{error}");
        assert!((existing_rows(&f.target), files(&f.target.root)) == before);
        std::fs::write(asset, &bytes).unwrap();
        set_modified(asset, modified);
    }
    let receipt = publish(&f, &selected).unwrap();
    assert_eq!(receipt.meeting_ids.len(), 2);
    assert_eq!(std::fs::read(&f.target_clip).unwrap(), clip);
}

#[test]
fn backup_of_corrupted_audio_leaves_no_partial_file_and_keeps_the_previous_backup() {
    for kind in ["meeting", "voice"] {
        let (_root, source) = voice_source();
        let output = tempfile::tempdir().unwrap();
        let previous = output.path().join("previous.monbackup");
        source
            .create_backup_archive(&previous, &crate::storage::test_support::never_cancelled)
            .unwrap();
        let kept = std::fs::read(&previous).unwrap();
        let relative: String = source
            .connection
            .lock()
            .unwrap()
            .query_row(
                if kind == "voice" {
                    "SELECT relative_path FROM voice_sample_audio"
                } else {
                    "SELECT relative_path FROM file_assets WHERE media_type='audio/wav' AND state='ready' LIMIT 1"
                },
                [],
                |row| row.get(0),
            )
            .unwrap();
        flip_last_byte(&crate::native_fs::join(&source.root, &relative));
        for target in [&previous, &output.path().join("new.monbackup")] {
            assert!(
                source
                    .create_backup_archive(target, &crate::storage::test_support::never_cancelled)
                    .is_err(),
                "{kind}"
            );
        }
        assert_eq!(std::fs::read(&previous).unwrap(), kept, "{kind}");
        assert_eq!(
            std::fs::read_dir(output.path()).unwrap().count(),
            1,
            "{kind}"
        );
        assert!(source.create_meeting("再開").is_ok());
    }
}

/// 同じ段階の中で進み具合が戻らないことを確かめ、段階の並びを返す。
fn stages(run: impl FnOnce()) -> Vec<String> {
    let seen = std::rc::Rc::new(RefCell::new(Vec::<mon_core::observation::Progress>::new()));
    let record = seen.clone();
    let scope = mon_core::observation::Scope::enter("data", move |p| record.borrow_mut().push(p));
    run();
    drop(scope);
    let seen = seen.borrow();
    let mut names: Vec<String> = Vec::new();
    for pair in seen.windows(2) {
        if pair[0].stage == pair[1].stage {
            assert!(pair[1].completed >= pair[0].completed, "{}", pair[1].stage);
        }
    }
    for progress in seen.iter() {
        if names.last() != Some(&progress.stage) {
            names.push(progress.stage.clone());
        }
    }
    names
}

#[test]
fn backup_and_restore_progress_uses_existing_stages_and_never_moves_back() {
    let (_root, source) = voice_source();
    let output = tempfile::tempdir().unwrap();
    let path = output.path().join("progress.monbackup");
    let backup = stages(|| {
        source
            .create_backup_archive(&path, &crate::storage::test_support::never_cancelled)
            .unwrap();
    });
    assert_eq!(
        backup,
        [
            "collecting_meetings",
            "checking_source",
            "building_meetings",
            "writing_backup",
            "verifying_backup",
            "checking_source"
        ]
    );
    let f = voice_fixture();
    let selected = prepared(&f);
    let restore = stages(|| {
        publish(&f, &selected).unwrap();
    });
    assert_eq!(
        restore,
        [
            "building_meetings",
            "checking_restore",
            "publishing_restore",
            "copying_restore",
            "checking_restore",
            "publishing_restore"
        ]
    );
}

#[test]
fn a_backup_and_an_additive_restore_read_each_database_only_as_often_as_needed() {
    use super::super::counted::*;
    let read = || {
        [
            &PROVENANCE_COMMITS,
            &DESTINATION_ID_READS,
            &DATABASE_CHECKS,
            &DATABASE_HASHES,
        ]
        .map(|counter| counter.replace(0))
    };
    let (_root, source) = voice_source();
    let output = tempfile::tempdir().unwrap();
    let path = output.path().join("counted.monbackup");
    read();
    source
        .create_backup_archive(&path, &crate::storage::test_support::never_cancelled)
        .unwrap();
    let backup = read();
    let f = fixture();
    read();
    let selected = f
        .target
        .prepare_additive_restore(
            &f.path,
            &crate::storage::test_support::never_cancelled,
            &|_| {},
        )
        .unwrap();
    let selection = read();
    selected
        .publish(
            &f.target,
            &selected.preview().confirmation_id,
            &crate::storage::test_support::never_cancelled,
            &|_| {},
        )
        .unwrap();
    // [由来の確定, 保存先の既存IDの読み出し, DB全体の検査, DBファイルのハッシュ]。
    // 検査は、作り直したDB（バックアップと確定）と、展開した確認用DBと復元DB（選択）だけ。
    assert_eq!(
        (backup, selection, read()),
        ([0, 0, 1, 0], [1, 0, 2, 0], [1, 2, 1, 0])
    );
}

#[test]
fn the_syncs_and_commits_of_an_additive_restore_do_not_grow_with_the_number_of_files() {
    use super::super::counted::DIRECTORY_SYNCS;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    #[derive(Debug, PartialEq, Clone, Copy)]
    struct Counts {
        prepare_syncs: usize,
        prepare_commits: usize,
        syncs: usize,
        commits: usize,
        scratch_commits: usize,
        cleanup_syncs: usize,
        cleanup_commits: usize,
    }
    let measure = |meetings: usize, clips: usize| {
        let root = tempfile::tempdir().unwrap();
        let source = Storage::open(root.path().into()).unwrap();
        for index in 0..meetings {
            archive::tests::meeting(&source, &format!("counted-{index}"));
        }
        let first = registered_voice(&source);
        let person = first.parent().unwrap().file_name().unwrap();
        for _ in 1..clips {
            registered_clip(&source, person.to_str().unwrap());
        }
        let output = tempfile::tempdir().unwrap();
        let path = output.path().join("counted.monbackup");
        let check = crate::storage::test_support::never_cancelled;
        source.create_backup_archive(&path, &check).unwrap();
        let target_root = tempfile::tempdir().unwrap();
        let target = Storage::open(target_root.path().into()).unwrap();
        archive::tests::meeting(&target, "existing");
        let scratch = target.scratch.as_ref().unwrap().count_commits();
        DIRECTORY_SYNCS.set(0);
        let selected = target
            .prepare_additive_restore(&path, &check, &|_| {})
            .unwrap();
        let prepare_syncs = DIRECTORY_SYNCS.replace(0);
        let prepare_commits = scratch.swap(0, Ordering::SeqCst);
        let commits = Arc::new(AtomicUsize::new(0));
        let seen = commits.clone();
        target
            .connection
            .lock()
            .unwrap()
            .commit_hook(Some(move || {
                seen.fetch_add(1, Ordering::SeqCst);
                false
            }))
            .unwrap();
        let confirmation = selected.preview().confirmation_id;
        selected
            .publish(&target, &confirmation, &check, &|_| {})
            .unwrap();
        let syncs = DIRECTORY_SYNCS.replace(0);
        let commits = commits.load(Ordering::SeqCst);
        let scratch_commits = scratch.swap(0, Ordering::SeqCst);
        drop(selected);
        Counts {
            prepare_syncs,
            prepare_commits,
            syncs,
            commits,
            scratch_commits,
            cleanup_syncs: DIRECTORY_SYNCS.replace(0),
            cleanup_commits: scratch.load(Ordering::SeqCst),
        }
    };
    let one = measure(1, 1);
    // 展開だけは、作ったファイルの所有を1つずつ記録する。作るまで実体が決まらない。
    assert_eq!(
        measure(1, 5),
        Counts {
            prepare_commits: one.prepare_commits + 4,
            ..one
        }
    );
    // 会議ごとに残るのは、会議の2つのフォルダーの同期と所有の記録だけ。
    // 片付けは会議の数にもよらない。
    let many = measure(4, 1);
    assert_eq!(
        many,
        Counts {
            // 会議の音声は1件につき2ファイル。
            prepare_commits: one.prepare_commits + 3 * 2,
            syncs: one.syncs + 3 * 2,
            commits: one.commits + 3 * 2,
            ..one
        }
    );
}
