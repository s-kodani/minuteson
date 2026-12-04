use super::super::{relocation, tests, RecordingSession, Storage};
pub use super::super::{Checkpoint, Plan};
pub use super::PARTIAL_PLAN;
use crate::storage::backup::relocation::NativeSnapshot;
pub use crate::storage::deletion::audio::test_support::{preview, Disposition};
pub use crate::storage::publication_files::{Directory, Identity};
pub use crate::storage::recordings::partial::{Review, Summary};
pub use crate::storage::test_support::relocation_identity::with_change;
use std::path::Path;
pub use tests::{
    assert_partial_whole_meeting_playback, caf, interrupt_fixture, partial_fixture,
    published_document, remove_reviewed_audio, write, Fixture,
};

pub fn crash_point(phase: &str) {
    super::super::crash_point(phase);
}

pub fn load_recording_session(storage: &Storage, session: &str) -> RecordingSession {
    super::super::super::load_session(&storage.connection.lock().unwrap(), session)
        .unwrap()
        .unwrap()
}

pub fn unpublished_capture_rows(storage: &Storage) -> [(&'static str, i64); 5] {
    let db = storage.connection.lock().unwrap();
    [
        "file_assets",
        "audio_tracks",
        "audio_chunks",
        "track_clock_segments",
        "audio_gaps",
    ]
    .map(|table| {
        (
            table,
            db.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap(),
        )
    })
}

pub fn pending_capture_input(
    storage: &Storage,
    meeting: &str,
) -> Result<
    (
        crate::storage::RecordedAudioPlan,
        Option<crate::storage::KnownInput>,
    ),
    String,
> {
    storage.pending_capture_input_for_test(meeting)
}

pub fn pending_capture_audio(
    storage: &Storage,
    meeting: &str,
) -> Result<crate::storage::RecordedAudioPlan, String> {
    storage.pending_capture_audio_for_test(meeting)
}

pub const LOCK: &str = super::super::LOCK;

pub trait LegacyRecovery {
    fn review_partial_recording(&self, session: &str) -> Result<Review, String>;
    fn recover_legacy_recording(
        &self,
        review: &Review,
        consent: bool,
    ) -> Result<RecordingSession, String>;
    fn partial_recovery_result(&self, session: &str, hash: &str)
        -> Result<Option<Summary>, String>;
}

pub fn legacy_partial_publication(
    storage: &Storage,
    review: &Review,
) -> Result<super::LegacyPublication, String> {
    review
        .legacy_publication_for_test(storage)
        .map(super::LegacyPublication)
}

pub fn effective_plan(
    storage: &Storage,
    directory: &Path,
    name: &str,
    bytes: &[u8],
    plan: &mut Plan,
) -> Result<(), String> {
    relocation::effective_plan(storage, directory, name, bytes, plan)
}

pub fn capture_source(
    storage: &Storage,
    snapshot: &NativeSnapshot<'_>,
    check: &impl Fn() -> bool,
) -> Result<Option<()>, String> {
    relocation::Source::capture(storage, snapshot, check).map(|source| source.map(|_| ()))
}

pub fn audio_track_count(storage: &Storage) -> i64 {
    storage
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT count(*) FROM audio_tracks", [], |row| row.get(0))
        .unwrap()
}

pub fn reject_relocated_partial(storage: &Storage) {
    storage.connection.lock().unwrap().execute_batch("CREATE TRIGGER reject_moved_partial BEFORE UPDATE OF audio_manifest_hash ON recording_sessions BEGIN SELECT RAISE(ABORT,'synthetic relocated rollback'); END").unwrap();
}

pub fn allow_relocated_partial(storage: &Storage) {
    storage
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_moved_partial")
        .unwrap();
}

pub fn change_meeting_generation(storage: &Storage, meeting: &str) {
    storage
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE meetings SET lock_version=lock_version+1 WHERE id=?1",
            [meeting],
        )
        .unwrap();
}

// Retained FLAC migration tests explicitly resume their historical producer.
// The public recovery path now writes WAV directly and cannot create this state.
impl LegacyRecovery for Storage {
    fn review_partial_recording(&self, session: &str) -> Result<Review, String> {
        Storage::review_partial_recording(self, session)
    }
    fn partial_recovery_result(
        &self,
        session: &str,
        hash: &str,
    ) -> Result<Option<Summary>, String> {
        Storage::partial_recovery_result(self, session, hash)
    }

    fn recover_legacy_recording(
        &self,
        review: &crate::storage::recordings::partial::Review,
        consent: bool,
    ) -> Result<crate::storage::recordings::RecordingSession, String> {
        if !consent {
            return self.recover_partial_recording(review, false);
        }
        let fresh = self.review_partial_recording(&review.summary.session_id)?;
        if fresh.summary != review.summary {
            return Err("旧部分救出の確認対象が変更されています".into());
        }
        let publication = legacy_partial_publication(self, review)?;
        publication.verify(self)?;
        drop(publication);
        self.recover_partial_recording(review, true)
    }
}
