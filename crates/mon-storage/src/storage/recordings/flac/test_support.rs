use super::{tests, Plan, Publication, RecordingSession, Storage};
use crate::storage::recordings::partial::Review;
use std::path::PathBuf;

pub const COMPLETED_PLAN: &str = super::COMPLETED_PLAN;
pub const PARTIAL_PLAN: &str = super::PARTIAL_PLAN;

pub struct RecordingFixture {
    pub storage: Storage,
    pub session: RecordingSession,
    pub base: PathBuf,
    // 一時フォルダーは最後に破棄する。Windows では開いた DB があると削除できない。
    _temp: tempfile::TempDir,
}

impl From<tests::Fixture> for RecordingFixture {
    fn from(fixture: tests::Fixture) -> Self {
        Self {
            _temp: fixture.temp,
            storage: fixture.storage,
            session: fixture.session,
            base: fixture.base,
        }
    }
}

pub fn compact_fixture(gap: bool) -> RecordingFixture {
    tests::completed::compact_fixture(gap).into()
}

pub fn partial_fixture() -> RecordingFixture {
    tests::partial_fixture().into()
}

pub fn read_plan(bytes: &[u8]) -> impl Eq + std::fmt::Debug {
    serde_json::from_slice::<Plan>(bytes).unwrap()
}

pub struct LegacyPublication(Publication);

impl LegacyPublication {
    pub fn verify(&self, storage: &Storage) -> Result<(), String> {
        self.0.verify(storage)
    }
}

pub fn legacy_completed_publication(storage: &Storage, session: &str) -> LegacyPublication {
    LegacyPublication(tests::completed::legacy_completed_publication(
        storage, session,
    ))
}

pub struct PartialReview(Review);

pub fn review_partial_recording(storage: &Storage, session: &str) -> Result<PartialReview, String> {
    storage.review_partial_recording(session).map(PartialReview)
}

pub fn legacy_partial_publication(
    storage: &Storage,
    review: &PartialReview,
) -> Result<LegacyPublication, String> {
    review
        .0
        .legacy_publication_for_test(storage)
        .map(LegacyPublication)
}

pub fn recover_partial_recording(
    storage: &Storage,
    review: &PartialReview,
    confirmed: bool,
) -> Result<RecordingSession, String> {
    storage.recover_partial_recording(&review.0, confirmed)
}

pub fn recover_completed_recordings(storage: &Storage) -> Result<Vec<String>, String> {
    storage.recover_completed_recordings()
}

#[cfg(target_os = "macos")]
#[path = "test_support/macos.rs"]
pub mod macos;
