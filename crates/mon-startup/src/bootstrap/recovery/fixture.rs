use super::*;

pub struct Fixture {
    pub(super) _temp: tempfile::TempDir,
    pub(super) config: PathBuf,
    pub data: PathBuf,
}
impl Default for Fixture {
    fn default() -> Self {
        Self::new()
    }
}
impl Fixture {
    pub fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        Self {
            config: root.join("config"),
            data: root.join("app"),
            _temp: temp,
        }
    }
    pub fn start(&self) -> (Bootstrap, Storage) {
        let bootstrap = Bootstrap::open(&self.config, &self.data).unwrap();
        let storage = bootstrap.open_storage().unwrap();
        (bootstrap, storage)
    }
    #[cfg(test)]
    pub(super) fn change_device(&self) {
        self.change_saved_root(|root| {
            root.directory.device += 100;
            root.database.device += 100;
        });
    }
    #[cfg(test)]
    pub(super) fn change_birth(&self) {
        self.change_saved_root(|root| root.database.birth_ns += 1);
    }
    #[cfg(test)]
    pub(super) fn change_saved_root(&self, change: impl FnOnce(&mut Root)) {
        let path = self.config.join(NAME);
        let mut doc: Document = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        change(&mut doc.record.current);
        if let Some(pending) = &mut doc.record.pending_move {
            pending.source = doc.record.current.clone();
        }
        doc.sha256 = hash(&serde_json::to_vec(&doc.record).unwrap());
        std::fs::write(path, serde_json::to_vec(&doc).unwrap()).unwrap();
    }
}

pub fn copy_tree(source: &Path, target: &Path) {
    std::fs::create_dir(target).unwrap();
    std::fs::set_permissions(target, std::fs::metadata(source).unwrap().permissions()).unwrap();
    for item in std::fs::read_dir(source).unwrap() {
        let item = item.unwrap();
        let to = target.join(item.file_name());
        if item.file_type().unwrap().is_dir() {
            copy_tree(&item.path(), &to);
        } else {
            std::fs::copy(item.path(), to).unwrap();
        }
    }
}
