use super::*;
use std::io::Write;
use std::os::unix::fs::DirBuilderExt;

pub use crate::storage::test_support::relocation_identity::with_change;

pub fn pending(storage: &Storage) -> (String, String, String, FileIdentity) {
    let meeting = storage.create_meeting("単一WAVの未完了録音").unwrap().id;
    let owner = uuid::Uuid::new_v4().to_string();
    {
        let db = storage.connection.lock().unwrap();
        db.execute(
            "UPDATE meetings SET source_type='recording',lifecycle='recording' WHERE id=?1",
            [&meeting],
        )
        .unwrap();
        db.execute("INSERT INTO recording_sessions(id,meeting_id,state,capture_mode,capture_config_json,start_operation_id,created_at,updated_at) VALUES(?1,?2,'interrupted','system','{}',?1,0,0)",rusqlite::params![owner,meeting]).unwrap();
    }
    let base = format!("meetings/{meeting}/audio/{owner}");
    let path = storage.root.join(&base);
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&path)
        .unwrap();
    let mut file = super::super::private_file(&path.join("recording.wav")).unwrap();
    file.write_all(&mon_core::capture::wav::header(160).unwrap())
        .unwrap();
    file.write_all(&[0; 320]).unwrap();
    file.sync_all().unwrap();
    let recorded = file_identity(&Identity::file(&file).unwrap()).unwrap();
    let bytes=serde_json::to_vec(&serde_json::json!({"schemaVersion":1,"ownerId":owner,"fileName":"recording.wav","device":recorded.0,"inode":recorded.1,"birthNanoseconds":recorded.2})).unwrap();
    let mut reservation = super::super::private_file(&path.join("single-wav-owner.json")).unwrap();
    reservation.write_all(&bytes).unwrap();
    reservation.sync_all().unwrap();
    (owner, base, hash(&bytes), recorded)
}
pub fn private_file(path: &Path) -> Result<std::fs::File, String> {
    super::super::super::private_file(path)
}

pub struct ReservationAliases<'a>(&'a Aliases);

impl ReservationAliases<'_> {
    pub fn effective_identity(
        &self,
        owner: &str,
        reservation_hash: &str,
        recorded: FileIdentity,
    ) -> Result<Option<FileIdentity>, String> {
        self.0.effective_identity(owner, reservation_hash, recorded)
    }
}

pub fn aliases(storage: &Storage) -> ReservationAliases<'_> {
    ReservationAliases(storage.wav_history.as_ref().unwrap())
}
