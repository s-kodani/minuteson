//! Storage fixture inputs shared by application integration tests.
//! These helpers exist only in test builds and stay with storage.

pub use super::analysis::tests::{input as analysis_input, saved_meeting};
#[cfg(target_os = "windows")]
pub use super::imports::tests::pending as pending_audio_import;
pub use super::recordings::tests::saved_probe_fixture;
use super::{with_test_database, Storage};

/// このスレッドで解析版の内容全体のハッシュを計算した回数。
pub fn content_hashes() -> usize {
    super::revisions::content_hashes()
}

/// このスレッドで音声履歴の引継ぎの記録を読み出した問い合わせの回数。
#[cfg(any(unix, windows))]
pub fn supersession_marker_reads() -> usize {
    super::deletion::audio_supersession::marker_reads()
}

/// `action` の間にこの保存先が準備した SQL の数（SELECT・INSERT・UPDATE の認可の回数）。
/// 行の数だけ準備し直す処理を、件数を変えて比べるために使う。
pub fn prepared_statements<T>(storage: &Storage, action: impl FnOnce() -> T) -> (T, usize) {
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let count = std::sync::Arc::new(AtomicUsize::new(0));
    let counting = count.clone();
    with_test_database(storage, |db| {
        db.flush_prepared_statement_cache();
        db.authorizer(Some(move |context: AuthContext<'_>| {
            if matches!(
                context.action,
                AuthAction::Select | AuthAction::Insert { .. } | AuthAction::Update { .. }
            ) {
                counting.fetch_add(1, Ordering::Relaxed);
            }
            Authorization::Allow
        }))
        .unwrap();
    });
    let result = action();
    with_test_database(storage, |db| {
        db.authorizer(None::<fn(AuthContext<'_>) -> Authorization>)
            .unwrap();
    });
    (result, count.load(Ordering::Relaxed))
}

/// Reuse one function item across cancellation-free test calls so generic
/// storage paths do not specialize for every `|| false` closure.
pub fn never_cancelled() -> bool {
    false
}

/// Install the fake worker as `name`. Like the product's workers, it refuses to run
/// outside the product's working directory and finds its unit directory from the absolute
/// path after `path_option` (`"wave"` selects the `.wav` argument), then runs `body`.
#[cfg(any(test, feature = "test-support"))]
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

/// Absolute fixture identity without assuming a Unix root on Windows.
pub fn absolute(path: &str) -> String {
    if cfg!(windows) {
        format!("C:{path}")
    } else {
        path.into()
    }
}

#[cfg(any(target_os = "macos", windows))]
std::thread_local! {
    static REBINDING_INSPECTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(any(target_os = "macos", windows))]
pub(super) fn count_rebinding_inspection() {
    REBINDING_INSPECTIONS.set(REBINDING_INSPECTIONS.get() + 1);
}

/// このスレッドで、復旧対象DBの全体の検査を行った回数。
#[cfg(any(target_os = "macos", windows))]
pub fn rebinding_inspections() -> usize {
    REBINDING_INSPECTIONS.get()
}

#[cfg(target_os = "macos")]
pub mod relocation_identity {
    use std::cell::Cell;

    thread_local! {
        static CHANGE: Cell<Option<(&'static str, bool)>> = const { Cell::new(None) };
    }

    /// 起動時に読んだ履歴の証拠をテスト内だけで差し替える。保存済み記録は保持する。
    pub fn with_change<T>(scope: &'static str, device_only: bool, test: impl FnOnce() -> T) -> T {
        struct Restore(Option<(&'static str, bool)>);
        impl Drop for Restore {
            fn drop(&mut self) {
                CHANGE.set(self.0);
            }
        }
        let _restore = Restore(CHANGE.replace(Some((scope, device_only))));
        test()
    }

    pub fn perturb(scope: &str, device: &mut u64, inode: &mut u64) {
        if let Some((selected, device_only)) = CHANGE.get() {
            if selected == scope {
                if device_only {
                    *device ^= 1;
                } else {
                    *inode ^= 1;
                }
            }
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
pub fn backup_fixture_meeting(storage: &Storage, operation: &str) -> String {
    super::backup::archive::tests::meeting(storage, operation)
}

#[cfg(any(feature = "test-support", feature = "test-support"))]
pub fn deleted_current_meeting_for_test(storage: &Storage, operation: &str) -> String {
    let meeting = backup_fixture_meeting(storage, operation);
    let lease = crate::analysis_worker::AnalysisController::default()
        .begin_data_maintenance(false, false, never_cancelled)
        .unwrap();
    delete_meeting_audio_with_admission(storage, &meeting, &lease).unwrap();
    meeting
}

#[cfg(any(test, feature = "test-support"))]
pub fn delete_meeting_audio_with_admission(
    storage: &Storage,
    meeting: &str,
    admission: &dyn mon_core::operation::MaintenanceAdmission,
) -> Result<String, String> {
    use super::deletion::audio;
    let op = uuid::Uuid::new_v4().to_string();
    let census = audio::Census::capture(storage, meeting, &never_cancelled)?;
    audio::intent::prepare(
        storage,
        &op,
        &census,
        audio::intent::Policy {
            include_unregistered_audio: true,
            retain_unclassified: true,
        },
        admission,
        &never_cancelled,
    )?;
    audio::intent::removal::start(storage, &op, admission, &never_cancelled)?;
    audio::intent::removal::run(storage, &op, admission, &never_cancelled)?;
    audio::intent::removal::completion::finish(storage, &op, admission, &never_cancelled)?;
    Ok(op)
}

pub fn canonical_document(storage: &Storage, meeting: &str) -> serde_json::Value {
    let relative: String = with_test_database(storage, |db| {
        db.query_row(
        "SELECT f.relative_path FROM meeting_audio_commits a JOIN file_assets f ON f.id=a.manifest_asset_id WHERE a.meeting_id=?1",
        [meeting], |row| row.get(0)).unwrap()
    });
    serde_json::from_slice(&std::fs::read(storage.root().join(relative)).unwrap()).unwrap()
}

#[cfg(all(feature = "test-support", any(target_os = "macos", windows)))]
pub mod flac_relocation {
    pub use super::super::recordings::flac::test_support::*;
}

#[cfg(all(feature = "test-support", any(target_os = "macos", windows)))]
pub mod audio_cleanup {
    use super::Storage;
    use std::path::PathBuf;

    pub fn fixture() -> (tempfile::TempDir, Storage, String, Vec<PathBuf>) {
        crate::storage::audio_publication::tests::fixture()
    }

    pub fn publish_single_wav(
        storage: &Storage,
        meeting: &str,
        cancelled: &impl Fn() -> bool,
        progress: &impl Fn(u64, u64),
    ) -> Result<(), String> {
        storage.publish_single_wav(meeting, cancelled, progress)
    }

    pub fn finish_pending_meeting_audio(storage: &Storage) -> Result<(), String> {
        storage.finish_pending_meeting_audio()
    }

    pub fn wav(storage: &Storage, meeting: &str) -> PathBuf {
        let plan = storage.verify_canonical_audio(meeting, &|| false).unwrap();
        storage.meeting_mix_path(meeting, &plan.tracks[0]).unwrap()
    }
}

#[cfg(any(test, feature = "test-support"))]
pub mod database;

#[cfg(any(test, feature = "test-support"))]
pub mod transcription;

#[cfg(any(test, feature = "test-support"))]
pub mod diarization;

#[cfg(feature = "test-support")]
pub mod analysis_flow;

#[cfg(feature = "test-support")]
#[path = "test_support_hosted.rs"]
pub mod hosted;
