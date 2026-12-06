#[cfg(unix)]
pub mod markdown;
pub use mon_storage::test_support::never_cancelled;
#[cfg(unix)]
pub use mon_storage::test_support::worker_script;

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
        crate::local_engine::resident::prepare(root, "sherpa")
    })
}

/// Install the fake worker as `name`. Like `worker_script`, it refuses to run outside the
/// product's working directory and finds its unit directory from the absolute path after
/// `path_option` (`"wave"` selects the `.wav` argument), then runs `body`.
#[cfg(test)]
pub fn fake_worker(
    directory: &std::path::Path,
    name: &str,
    path_option: &str,
    body: &[mon_test_worker::Step],
) -> std::path::PathBuf {
    use mon_test_worker::Step;
    let mut steps = vec![
        Step::RequireCwd {
            path: mon_native::process::worker_directory(),
            code: 1,
        },
        Step::WorkerFile {
            option: path_option.into(),
        },
    ];
    steps.extend_from_slice(body);
    mon_test_worker::install(directory, name, &steps)
}

/// One second of canonical audio for protocol-only CLI tests.
pub fn write_wave(path: &std::path::Path) {
    let mut bytes = mon_media::audio::wave::header(16_000).unwrap();
    bytes.resize(bytes.len() + 32_000, 0);
    std::fs::write(path, bytes).unwrap();
}
