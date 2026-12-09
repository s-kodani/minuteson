use super::*;

pub struct Fixture {
    pub storage: Storage,
    pub bootstrap: Bootstrap,
    pub base: tempfile::TempDir,
}
impl Fixture {
    pub fn new() -> Self {
        let base = tempfile::Builder::new()
            .prefix("mon-issue238-move-")
            .tempdir()
            .unwrap();
        let parent = base.path().canonicalize().unwrap();
        let bootstrap = Bootstrap::open(&parent.join("config"), &parent.join("app-data")).unwrap();
        let storage = bootstrap.open_storage().unwrap();
        storage.create_meeting("same native meeting").unwrap();
        Self {
            base,
            bootstrap,
            storage,
        }
    }
    pub fn prepared(&self) -> Prepared {
        self.bootstrap
            .prepare_move(
                &self.storage,
                self.base.path(),
                &crate::test_support::never_cancelled,
                &|_| {},
            )
            .unwrap()
    }
}

impl Default for Fixture {
    fn default() -> Self {
        Self::new()
    }
}
