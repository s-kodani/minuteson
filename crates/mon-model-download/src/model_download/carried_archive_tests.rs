//! An archive is read once while it is extracted, and the one the app carries is
//! read where it is. Everything here is synthetic.
use super::archive_reuse_tests::{archive, recipe};
use super::*;
use std::io::Read;

struct Counted<'a> {
    inner: std::io::Cursor<&'a [u8]>,
    read: u64,
}
impl Read for Counted<'_> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(out)?;
        self.read += n as u64;
        Ok(n)
    }
}

fn extract(bytes: &[u8], recipe: &Recipe) -> (Result<(), String>, u64) {
    let temp = tempfile::tempdir().unwrap();
    let root = Directory::root(&temp.path().canonicalize().unwrap().join("downloads")).unwrap();
    let payload = root.child("payload", true).unwrap();
    let mut input = Counted {
        inner: std::io::Cursor::new(bytes),
        read: 0,
    };
    let result = archive::extract(
        &mut input,
        &mut || Ok(()),
        &payload,
        recipe,
        &[0],
        &DownloadControl::uninterrupted(&|| false),
    );
    (result, input.read)
}

#[test]
fn an_archive_is_read_once_while_it_is_extracted() {
    let bytes = archive();
    let (result, read) = extract(&bytes, &recipe(false, &bytes));
    result.unwrap();
    assert_eq!(read, bytes.len() as u64);
}

#[test]
fn a_changed_byte_outside_the_selected_members_still_rejects_the_archive() {
    let bytes = archive();
    let expected = recipe(false, &bytes);
    let mut changed = bytes.clone();
    // The body of the member that this recipe does not take.
    let position = changed.len() - 1024 - 512;
    changed[position] ^= 1;
    assert_eq!(
        extract(&changed, &expected).0.unwrap_err(),
        "アーカイブの容量・SHAが一致しません"
    );
}

#[cfg(windows)]
#[test]
fn the_archive_the_app_carries_is_read_in_place_and_a_damaged_one_installs_nothing() {
    use super::archive_reuse_tests::tar;
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let carried_bytes = tar(&[
        ("bin/engine", b"synthetic diarization runtime"),
        ("unused", b"not taken by this recipe"),
    ]);
    let mut recipe = recipe(false, &archive());
    recipe.sources[0].archive = None;
    recipe.sources[0].url = "https://fixture.invalid/segmentation".into();
    recipe.sources[1].url = crate::model_download_recipe::BUNDLED_WINDOWS.into();
    recipe.sources[1].archive = Some(crate::model_download_recipe::ArchiveMember {
        format: "tar".into(),
        expected_size: carried_bytes.len() as u64,
        expected_hash: mon_core::hash::sha256_hex(&carried_bytes),
        member_path: "bin/engine".into(),
    });
    let mut damaged = carried_bytes.clone();
    let position = damaged.len() - 1024 - 512;
    damaged[position] ^= 1;
    for (name, bytes, installs) in [
        ("intact", &carried_bytes, true),
        ("damaged", &damaged, false),
    ] {
        let app = base.join(name);
        std::fs::create_dir(&app).unwrap();
        std::fs::write(app.join("runtime.tar"), bytes).unwrap();
        let root = app.join("downloads");
        let operation = uuid::Uuid::new_v4().to_string();
        let mut opened = 0;
        let result = stage_with_control(
            &root,
            &operation,
            &recipe,
            &recipe.hash().unwrap(),
            &[],
            &DownloadControl::uninterrupted(&|| false),
            &mut |_, _| {},
            Some(&mut || {
                opened += 1;
                Source::open(&app, "runtime.tar")
            }),
            &mut |url, _, _, output, _, _| {
                let bytes: &[u8] = match url {
                    "https://fixture.invalid/segmentation" => b"synthetic normal segmentation",
                    "https://fixture.invalid/models/embedding.onnx" => {
                        b"synthetic shared embedding"
                    }
                    _ => panic!("the carried archive is not fetched: {url}"),
                };
                output.write_all(bytes).map_err(|e| e.to_string())
            },
        );
        assert_eq!(result.is_ok(), installs, "{name}");
        assert_eq!(opened, 1, "{name}");
        assert!(!root.join(&operation).join("archives").exists(), "{name}");
        assert_eq!(
            root.join(&operation).join(COMPLETE).exists(),
            installs,
            "{name}"
        );
    }
}
