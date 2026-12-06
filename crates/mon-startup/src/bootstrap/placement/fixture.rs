use super::*;
use std::os::unix::fs::DirBuilderExt;

pub const JOURNAL: &str = super::history::JOURNAL;
pub const REGISTRY: &str = super::history::REGISTRY;

pub struct Fixture {
    pub bootstrap: Bootstrap,
    pub storage: Storage,
    pub target: PathBuf,
    pub operation: String,
    pub relative: String,
    pub meeting: String,
    // 一時フォルダーは最後に破棄する。Windows では開いた DB があると削除できない。
    pub _base: tempfile::TempDir,
}
impl Default for Fixture {
    fn default() -> Self {
        Self::new()
    }
}
impl Fixture {
    pub fn new() -> Self {
        let base = tempfile::tempdir().unwrap();
        let parent = base.path().canonicalize().unwrap();
        let b = Bootstrap::open(&parent.join("config"), &parent.join("app-data")).unwrap();
        let storage = Storage::open(b.root().into()).unwrap();
        b.initialize(&storage).unwrap();
        let meeting = storage.create_meeting("配置しても同じ会議").unwrap().id;
        let relative = format!("meetings/{meeting}/audio/source.flac");
        let file = storage.root().join(&relative);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, b"original audio").unwrap();
        storage
            .register_ready_meeting_asset(&meeting, Path::new(&relative), "audio/flac")
            .unwrap();
        let target = parent.join("target");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&target)
            .unwrap();
        Self {
            _base: base,
            bootstrap: b,
            storage,
            target,
            operation: Uuid::new_v4().to_string(),
            relative,
            meeting,
        }
    }
    pub fn intent(&self, snapshot: &NativeSnapshot<'_>) {
        self.bootstrap
            .begin_move(
                &self.operation,
                &Uuid::new_v4().to_string(),
                &self.target,
                snapshot.manifest_hash(),
                0,
            )
            .unwrap();
    }
    pub(super) fn control(&self) -> PathBuf {
        self.bootstrap
            .config
            .join(format!(".relocation-{}.sqlite3", self.operation))
    }
}
