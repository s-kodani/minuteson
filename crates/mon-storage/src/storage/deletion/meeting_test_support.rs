use super::*;
use std::path::PathBuf;

pub struct Fixture {
    pub storage: Storage,
    pub(crate) meeting: String,
    pub(crate) other: String,
    pub audio: PathBuf,
    // 一時フォルダーは最後に破棄する。Windows では開いた DB があると削除できない。
    _root: tempfile::TempDir,
}
impl Default for Fixture {
    fn default() -> Self {
        Self::new()
    }
}
impl Fixture {
    pub fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let storage = Storage::open(root.path().into()).unwrap();
        let meeting = storage.create_meeting("削除対象").unwrap().id;
        let other = storage.create_meeting("保持対象").unwrap().id;
        let audio = storage
            .root()
            .join(format!("meetings/{meeting}/audio/source.flac"));
        std::fs::create_dir_all(audio.parent().unwrap()).unwrap();
        std::fs::write(&audio, b"TARGET").unwrap();
        storage
            .register_ready_meeting_asset(
                &meeting,
                &mon_native::test_support::slash(audio.strip_prefix(storage.root()).unwrap()),
                "audio/flac",
            )
            .unwrap();
        Self {
            _root: root,
            storage,
            meeting,
            other,
            audio,
        }
    }
    pub fn prepared(&self) -> Prepared {
        Prepared::fresh_directory(
            &self.storage,
            &self.meeting,
            &crate::storage::test_support::never_cancelled,
        )
        .unwrap()
    }
    pub fn pending(&self) -> Prepared {
        let p = self.prepared();
        let Target::Fresh(c) = &p.target else {
            unreachable!()
        };
        intent::prepare(
            &self.storage,
            &p.preview.operation_id,
            c,
            &crate::storage::test_support::never_cancelled,
        )
        .unwrap();
        Prepared::pending(
            &self.storage,
            &p.preview.operation_id,
            &crate::storage::test_support::never_cancelled,
        )
        .unwrap()
    }
    pub fn unaffected(&self) {
        assert!(self.storage.get_meeting(&self.other).unwrap().is_some());
    }
}
