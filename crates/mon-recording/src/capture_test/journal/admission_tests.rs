use super::records::encode;
use super::*;
use rusqlite::params;

fn fixture(
    completed: bool,
    change_root: impl Fn(&mut Identity),
    change_run: impl Fn(&mut Identity),
) -> (tempfile::TempDir, PathBuf, String) {
    let parent = tempfile::tempdir().unwrap();
    let root = parent
        .path()
        .canonicalize()
        .unwrap()
        .join(".mon-capture-tests");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .unwrap();
    let pin = File::open(&root).unwrap();
    let owner = open_at(&pin, "owner.lock", true, 0).unwrap();
    let db_file = open_at(&pin, "ownership.sqlite3", true, DATABASE_LIMIT).unwrap();
    let mut proof_file = open_at(&pin, "root-proof.json", true, RECORD_LIMIT as u64).unwrap();
    let mut root_proof = RootProof {
        schema_version: 1,
        path: root.clone(),
        directory: Identity::read(&directory(&root).unwrap()).unwrap(),
        database: Identity::read(&regular(&db_file, DATABASE_LIMIT).unwrap()).unwrap(),
        lock: Identity::read(&regular(&owner, 0).unwrap()).unwrap(),
        certificate: Identity::read(&regular(&proof_file, RECORD_LIMIT as u64).unwrap()).unwrap(),
    };
    for item in [
        &mut root_proof.directory,
        &mut root_proof.database,
        &mut root_proof.lock,
        &mut root_proof.certificate,
    ] {
        change_root(item);
    }
    let root_proof = encode(&root_proof).unwrap();
    proof_file
        .write_all(&serde_json::to_vec(&root_proof).unwrap())
        .unwrap();

    let request = super::super::tests::request();
    let id = request.run_id.clone();
    let run = root.join(payload_name(&id));
    std::fs::DirBuilder::new().mode(0o700).create(&run).unwrap();
    let lease = open_at(&pin, &lease_name(&id), true, 0).unwrap();
    let mut pending = Pending {
        schema_version: 1,
        request,
        directory: Identity::read(&directory(&run).unwrap()).unwrap(),
        lease: Identity::read(&regular(&lease, 0).unwrap()).unwrap(),
        proof_hash: String::new(),
    };
    for item in [&mut pending.directory, &mut pending.lease] {
        change_run(item);
    }

    let run_proof = encode(&pending).unwrap();
    let db = Connection::open(root.join("ownership.sqlite3")).unwrap();
    // 保護トリガーを有効にしたまま初回書き込みで過去の割当てを再現する。
    db.execute_batch(&records::create_sql()).unwrap();
    db.execute(
        "INSERT INTO metadata VALUES(1,?1,?2)",
        params![root_proof.0, root_proof.1],
    )
    .unwrap();
    db.execute(
        "INSERT INTO runs VALUES(?1,?2,?3,?4)",
        params![
            id,
            run_proof.0,
            run_proof.1,
            if completed { "removed" } else { "allocated" }
        ],
    )
    .unwrap();
    if completed {
        std::fs::remove_dir(&run).unwrap();
    }
    (parent, root, id)
}

fn previous_device(i: &mut Identity) {
    i.device ^= 1;
}

fn proof_columns(db: &Connection) -> ((String, String), (String, String)) {
    let metadata = db
        .query_row("SELECT proof,hash FROM metadata", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    let run = db
        .query_row("SELECT proof,hash FROM runs", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    (metadata, run)
}

#[test]
fn device_only_change_reopens_active_ledger_and_preserves_proofs() {
    for completed in [false, true] {
        let (parent, root, id) = fixture(completed, previous_device, previous_device);
        let database = root.join("ownership.sqlite3");
        let saved_bytes = std::fs::read(&database).unwrap();
        let saved_cert = std::fs::read(root.join("root-proof.json")).unwrap();
        let saved = proof_columns(&Connection::open(&database).unwrap());
        let archive = root.with_file_name(format!(
            ".mon-capture-tests-retained-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir(&archive).unwrap();
        std::fs::copy(&database, archive.join("ownership.sqlite3")).unwrap();
        std::fs::write(archive.join("root-proof.json"), &saved_cert).unwrap();

        let registry = Registry::open(parent.path()).unwrap();
        assert_eq!(registry.root, root);
        assert_eq!(std::fs::read(&database).unwrap(), saved_bytes);
        let mut pending = registry.pending().unwrap();
        if !completed {
            let audio = root.join(payload_name(&id)).join("microphone.caf");
            let dir = File::open(audio.parent().unwrap()).unwrap();
            open_at(&dir, "microphone.caf", true, 1024).unwrap();
            registry.collect(pending.pop().unwrap()).unwrap();
            assert!(!audio.exists());
        }
        assert!(registry.pending().unwrap().is_empty());
        assert_eq!(registry.with_db(|db| Ok(proof_columns(db))).unwrap(), saved);
        assert_eq!(
            std::fs::read(root.join("root-proof.json")).unwrap(),
            saved_cert
        );
        assert_eq!(
            std::fs::read(archive.join("ownership.sqlite3")).unwrap(),
            saved_bytes
        );
        assert_eq!(
            std::fs::read(archive.join("root-proof.json")).unwrap(),
            saved_cert
        );
        assert_eq!(std::fs::read_dir(parent.path()).unwrap().count(), 2);
    }
}

#[test]
fn changed_inode_or_birth_holds_root_and_run() {
    for modify in [
        (|i: &mut Identity| i.inode ^= 1) as fn(&mut Identity),
        |i| i.birth_seconds += 1,
    ] {
        for completed in [false, true] {
            let (parent, root, _) = fixture(completed, modify, previous_device);
            assert!(Registry::open(parent.path()).is_err());
            assert!(root.exists());
            assert_eq!(std::fs::read_dir(parent.path()).unwrap().count(), 1);
        }
        let (parent, root, id) = fixture(false, previous_device, modify);
        let registry = Registry::open(parent.path()).unwrap();
        assert!(registry
            .collect(registry.pending().unwrap().pop().unwrap())
            .is_err());
        assert!(root.join(payload_name(&id)).is_dir());
    }
}

#[test]
fn live_device_change_refuses_collection_after_run_admission() {
    let (parent, root, id) = fixture(false, previous_device, previous_device);
    let registry = Registry::open(parent.path()).unwrap();
    let pending = registry.pending().unwrap().pop().unwrap();
    for lease in [false, true] {
        let mut area = registry.restore(pending.clone()).unwrap();
        previous_device(if lease {
            &mut area.lease_identity
        } else {
            area.directory_identity.as_mut().unwrap()
        });
        assert!(super::super::files::TestDirectory::recover_owned(area).is_err());
        assert!(root.join(payload_name(&id)).is_dir());
        assert_eq!(registry.pending().unwrap().len(), 1);
    }
}
