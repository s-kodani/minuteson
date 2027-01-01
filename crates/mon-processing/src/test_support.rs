pub mod markdown;
pub use mon_storage::test_support::fake_worker;
pub use mon_storage::test_support::never_cancelled;

/// The storage speaker completion fixture, with the resident runtime that this
/// crate prepares for it.
pub fn speaker_completion_fixture() -> (
    tempfile::TempDir,
    mon_storage::storage::Storage,
    String,
    mon_storage::storage::JobSpec,
    mon_storage::storage::speaker_completion::Plan,
) {
    mon_storage::test_support::speaker_completion::fixture(|root| {
        crate::local_engine::resident::prepare(
            root,
            crate::local_engine::resident::WorkerEngine::Sherpa,
        )
    })
}

/// One second of canonical audio for protocol-only CLI tests.
pub fn write_wave(path: &std::path::Path) {
    let mut bytes = mon_media::audio::wave::header(16_000).unwrap();
    bytes.resize(bytes.len() + 32_000, 0);
    std::fs::write(path, bytes).unwrap();
}
