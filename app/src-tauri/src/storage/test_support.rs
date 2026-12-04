//! Storage fixture inputs shared by application integration tests.
//! These helpers exist only in test builds and stay with storage.

pub(crate) use super::analysis::tests::{input as analysis_input, saved_meeting};
#[cfg(target_os = "windows")]
pub(crate) use super::imports::tests::pending as pending_audio_import;
pub(crate) use super::recordings::tests::saved_probe_fixture;
use super::{with_test_database, Storage};

/// Reuse one function item across cancellation-free test calls so generic
/// storage paths do not specialize for every `|| false` closure.
pub(crate) fn never_cancelled() -> bool {
    false
}

#[cfg(unix)]
pub(crate) fn worker_script(path_option: &str, body: &str) -> String {
    // テストの観測ファイルも、実際のワーカーと同様に絶対パスから配置先を決める。
    format!(
        r#"#!/bin/sh
set -e
test "$PWD" = /
worker_file=
previous=
for argument in "$@"; do
    if [ "$previous" = '{path_option}' ]; then
        worker_file=$argument
        break
    fi
    case "$argument" in
        /*.wav) if [ '{path_option}' = wave ]; then worker_file=$argument; break; fi ;;
    esac
    previous=$argument
done
case "$worker_file" in /*) ;; *) exit 2 ;; esac
unit_dir=$(/usr/bin/dirname "$worker_file")
test "$unit_dir" != /
{body}
"#
    )
}

/// Absolute fixture identity without assuming a Unix root on Windows.
pub(crate) fn absolute(path: &str) -> String {
    if cfg!(windows) {
        format!("C:{path}")
    } else {
        path.into()
    }
}

#[cfg(target_os = "macos")]
pub(crate) mod relocation_identity {
    use std::cell::Cell;

    thread_local! {
        static CHANGE: Cell<Option<(&'static str, bool)>> = const { Cell::new(None) };
    }

    /// 起動時に読んだ履歴の証拠をテスト内だけで差し替える。保存済み記録は保持する。
    pub(crate) fn with_change<T>(
        scope: &'static str,
        device_only: bool,
        test: impl FnOnce() -> T,
    ) -> T {
        struct Restore(Option<(&'static str, bool)>);
        impl Drop for Restore {
            fn drop(&mut self) {
                CHANGE.set(self.0);
            }
        }
        let _restore = Restore(CHANGE.replace(Some((scope, device_only))));
        test()
    }

    pub(crate) fn perturb(scope: &str, device: &mut u64, inode: &mut u64) {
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

pub(crate) fn canonical_document(storage: &Storage, meeting: &str) -> serde_json::Value {
    let relative: String = with_test_database(storage, |db| {
        db.query_row(
        "SELECT f.relative_path FROM meeting_audio_commits a JOIN file_assets f ON f.id=a.manifest_asset_id WHERE a.meeting_id=?1",
        [meeting], |row| row.get(0)).unwrap()
    });
    serde_json::from_slice(&std::fs::read(storage.root().join(relative)).unwrap()).unwrap()
}
