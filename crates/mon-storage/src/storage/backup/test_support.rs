use super::{archive, restore_fixed, restore_ids, Storage};
use restore_fixed::workspace::seal::SealedWorkspace;
use restore_fixed::FixedData;
use restore_ids::RestoreIds;
use std::path::Path;

pub struct PreparedRestore<'a> {
    format_version: i64,
    sealed: &'a SealedWorkspace,
    ids: &'a RestoreIds<'a>,
}

impl PreparedRestore<'_> {
    pub fn format_version(&self) -> i64 {
        self.format_version
    }

    pub fn publish(&self, storage: &Storage) -> Result<(), String> {
        storage
            .publish_restore(self.sealed, self.ids, &|| false)
            .map(|_| ())
    }
}

pub fn with_prepared_restore(
    path: &Path,
    output: &Path,
    inspect: impl FnOnce(PreparedRestore<'_>),
) {
    let source = archive::read(&mut std::fs::File::open(path).unwrap(), output, &|| false).unwrap();
    let ids = RestoreIds::prepare(&source, output, &uuid::Uuid::new_v4().to_string(), &|| {
        false
    })
    .unwrap();
    let fixed = FixedData::new(&ids, output, &|| false).unwrap();
    let sealed = SealedWorkspace::prepare(&fixed, output, &|| false).unwrap();
    inspect(PreparedRestore {
        format_version: source.manifest.format_version.into(),
        sealed: &sealed,
        ids: &ids,
    });
}

#[cfg(any(unix, windows))]
mod voice;
#[cfg(any(unix, windows))]
pub use voice::*;
