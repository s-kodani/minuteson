//! Which files of a placed package keep their content hash between operations:
//! the weights, which are gigabytes and are never rewritten after placement.
//! Programs, libraries and notices are small and are read every time. The record
//! is `model-verification/<package>.json`, beside the `models` folder.
use crate::placement::canonical_id;
use mon_native::file_verification::record::{self, Target};
use std::ffi::OsStr;
use std::path::Path;

/// Call before a placed model is verified. Without it, weights are read every time.
pub fn register() {
    record::register(target);
}
/// `<models>/<package>/models/…` and `<models>/<package>/model.gguf`.
fn target(path: &Path) -> Option<Target> {
    let package = path.ancestors().find(|folder| {
        folder.parent().and_then(Path::file_name) == Some(OsStr::new("models"))
            && folder
                .file_name()
                .and_then(OsStr::to_str)
                .is_some_and(canonical_id)
    })?;
    let name = path
        .strip_prefix(package)
        .ok()?
        .components()
        .map(|part| part.as_os_str().to_str())
        .collect::<Option<Vec<_>>>()?
        .join("/");
    if !(name.starts_with("models/") || name == "model.gguf") {
        return None;
    }
    Some(Target {
        subject: package.into(),
        record: package
            .parent()?
            .parent()?
            .join("model-verification")
            .join(format!("{}.json", package.file_name()?.to_str()?)),
        name,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mon_contracts::Role;
    use mon_native::file_verification::verification::{physical_hash_bytes, Scope};
    use mon_native::file_verification::Fingerprint;

    const PACKAGE: &str = "0b9ad0a4-0f7e-4a57-9c0e-2a4a52c5b0d1";

    fn read_bytes(path: &Path) -> u64 {
        let _scope = Scope::enter(true).unwrap();
        Fingerprint::capture_retained(path, &|| false).unwrap();
        physical_hash_bytes()
    }
    fn placed(name: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        register();
        let app_data = tempfile::tempdir().unwrap();
        let path = app_data
            .path()
            .canonicalize()
            .unwrap()
            .join("models")
            .join(PACKAGE)
            .join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"content").unwrap();
        (app_data, path)
    }

    #[test]
    fn weights_of_a_placed_package_are_read_once() {
        for name in ["models/encoder.onnx", "model.gguf"] {
            let (app_data, path) = placed(name);
            assert_eq!(read_bytes(&path), 7, "{name}");
            assert_eq!(read_bytes(&path), 0, "{name}");
            let record = app_data
                .path()
                .join("model-verification")
                .join(format!("{PACKAGE}.json"));
            assert!(record.is_file(), "{name}");
        }
    }

    #[test]
    fn programs_libraries_notices_and_other_files_are_read_every_time() {
        for name in [
            "lib/onnxruntime.dll",
            "lib/libonnxruntime.dylib",
            "bin/engine",
            "notices/license.txt",
        ] {
            let (app_data, path) = placed(name);
            assert_eq!(read_bytes(&path), 7, "{name}");
            assert_eq!(read_bytes(&path), 7, "{name}");
            assert!(!app_data.path().join("model-verification").exists());
        }
        // A folder that is not named after a package is not a placed model.
        register();
        let outside = tempfile::tempdir().unwrap();
        let path = outside.path().join("models").join("own.onnx");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"content").unwrap();
        assert_eq!(read_bytes(&path), 7);
        assert_eq!(read_bytes(&path), 7);
    }

    #[test]
    fn every_weight_in_the_catalogs_is_recorded_and_no_program_is() {
        fn files(value: &serde_json::Value, found: &mut Vec<(Role, String)>) {
            match value {
                serde_json::Value::Object(object) => {
                    if let (Some(role), Some(path)) = (
                        object.get("role"),
                        object.get("relativePath").and_then(|p| p.as_str()),
                    ) {
                        let role = serde_json::from_value(role.clone()).unwrap();
                        found.push((role, path.to_string()));
                    }
                    object.values().for_each(|v| files(v, found));
                }
                serde_json::Value::Array(array) => array.iter().for_each(|v| files(v, found)),
                _ => {}
            }
        }
        let mut found = Vec::new();
        for catalog in [
            include_str!("../../../app/model-catalog/model-definitions.json"),
            include_str!("../../../app/model-catalog/macos.json"),
            include_str!("../../../app/model-catalog/asr-transducer.json"),
        ] {
            files(&serde_json::from_str(catalog).unwrap(), &mut found);
        }
        let root = std::env::temp_dir().join("models").join(PACKAGE);
        let mut weights = 0;
        for (role, path) in found {
            let expected = match role {
                Role::Asr
                | Role::AsrAsset
                | Role::Vad
                | Role::Segmentation
                | Role::SpeakerEmbedding
                | Role::Llm => true,
                Role::Executable | Role::RuntimeLibrary | Role::Notice => false,
            };
            weights += usize::from(expected);
            assert_eq!(target(&root.join(&path)).is_some(), expected, "{path}");
        }
        assert!(weights > 0);
    }
}
