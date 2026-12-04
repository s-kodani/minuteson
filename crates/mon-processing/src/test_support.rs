pub use mon_storage::test_support::never_cancelled;
#[cfg(unix)]
pub use mon_storage::test_support::worker_script;

/// One second of canonical audio for protocol-only CLI tests.
pub fn write_wave(path: &std::path::Path) {
    let mut bytes = mon_media::audio::wave::header(16_000).unwrap();
    bytes.resize(bytes.len() + 32_000, 0);
    std::fs::write(path, bytes).unwrap();
}
