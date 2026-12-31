//! Test-only helpers for storage integration coverage.
//!
//! Enabled with the `test-support` feature (or in unit-test builds of this crate).
//! Product binaries must not enable the feature; query helpers keep `Storage::connection`
//! private.

#[cfg(any(test, feature = "test-support"))]
pub mod admission;
#[cfg(any(test, feature = "test-support"))]
pub(crate) mod maintenance;

#[cfg(feature = "test-support")]
pub use crate::storage::test_support::database;
#[cfg(target_os = "windows")]
#[cfg(any(test, feature = "test-support"))]
pub use crate::storage::test_support::pending_audio_import;
#[cfg(all(any(test, feature = "test-support"), any(target_os = "macos", windows)))]
pub use crate::storage::test_support::rebinding_inspections;
#[cfg(any(test, feature = "test-support"))]
pub use crate::storage::test_support::{
    absolute, analysis_input, backup_fixture_meeting, canonical_document,
    delete_meeting_audio_with_admission, never_cancelled, saved_meeting, saved_probe_fixture,
};

#[cfg(any(test, feature = "test-support"))]
pub use crate::storage::test_support::fake_worker;

#[cfg(feature = "test-support")]
pub use crate::storage::imports::tests::pending_wav;

#[cfg(all(feature = "test-support", any(target_os = "macos", windows)))]
pub use crate::storage::test_support::{audio_cleanup, flac_relocation};

#[cfg(feature = "test-support")]
pub mod speaker_completion {
    pub use crate::storage::speaker_completion::test_support::*;
}

#[cfg(feature = "test-support")]
pub mod model_deletion {
    pub use crate::storage::deletion::models::test_support::*;
}

#[cfg(feature = "test-support")]
pub mod voice {
    pub use crate::storage::voice::audio::test_support::*;
    #[cfg(any(unix, windows))]
    pub use crate::storage::voice::enrollment::tests::assign_manual;
    pub use crate::storage::voice::test_support::*;
}

#[cfg(feature = "test-support")]
pub mod post_analysis_voice {
    pub use crate::storage::post_analysis::test_support::*;
    pub use crate::storage::post_analysis::Intent;
}

#[cfg(all(feature = "test-support", target_os = "macos"))]
pub mod restore_history {
    pub use crate::storage::backup::restore_history_support::*;
}

#[cfg(all(any(test, feature = "test-support"), any(target_os = "macos", windows)))]
pub use crate::storage::backup::recovery::test_support as backup_recovery;

#[cfg(feature = "test-support")]
pub mod backup {
    pub use crate::storage::backup::test_support::*;
}

#[cfg(feature = "test-support")]
pub mod audio_deletion {
    pub use crate::storage::deletion::audio::test_support::*;
}

#[cfg(all(feature = "test-support", any(unix, windows)))]
pub mod wav_receipts {
    pub use crate::storage::recordings::wav::receipts::test_support::*;
}

#[cfg(any(test, feature = "test-support"))]
pub use crate::storage::test_support::diarization;

#[cfg(all(any(unix, windows), feature = "test-support"))]
pub mod meeting_deletion {
    pub use crate::storage::deletion::operations::test_support::Fixture;
}

#[cfg(all(feature = "test-support", target_os = "macos"))]
pub mod wav_relocation {
    pub use crate::storage::backup::wav_relocation_support::*;
}

#[cfg(feature = "test-support")]
pub use crate::storage::test_support::analysis_flow;

#[cfg(all(any(unix, windows), feature = "test-support"))]
pub mod post_analysis {
    pub use crate::storage::post_analysis::test_support_flow::*;
}

#[cfg(feature = "test-support")]
pub use crate::storage::test_support::hosted;
