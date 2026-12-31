//! Shared bounded TAR/gzip/bzip2 reader. Only this adapter opens pinned,
//! create-new destination handles; archive metadata never grants filesystem IO.
use super::{check, DownloadControl, Recipe, Source};
use crate::model_placement::fs::Directory;
use mon_native::archive::{Member, Policy, Target};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read, Write};

struct Destination {
    file: File,
    parent: Directory,
}
impl Write for Destination {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.parent.verify().map_err(std::io::Error::other)?;
        self.file.write(bytes)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}
impl Target for Destination {
    fn verify(&self) -> Result<(), String> {
        self.parent.verify()
    }
    fn finish(self: Box<Self>) -> Result<(), String> {
        self.file
            .sync_all()
            .map_err(|_| "展開したファイルを確定できません")?;
        self.parent.sync()
    }
}

struct Hashed<'a, R> {
    input: &'a mut R,
    digest: Sha256,
    size: u64,
}
impl<R: Read> Read for Hashed<'_, R> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let n = self.input.read(out)?;
        self.size += n as u64;
        self.digest.update(&out[..n]);
        Ok(n)
    }
}

/// Extracts from an opened archive: the copy in `directory`, or the one the app
/// carries. The file has to stay the same one throughout.
pub(super) fn extract_file(
    source: &Source,
    directory: Option<&Directory>,
    payload: &Directory,
    recipe: &Recipe,
    indices: &[usize],
    control: &DownloadControl<'_>,
) -> Result<(), String> {
    let mut input = source
        .file
        .try_clone()
        .map_err(|_| "アーカイブの読取ハンドルを保持できません")?;
    let mut unchanged = || {
        source.verify()?;
        directory.map_or(Ok(()), Directory::verify)
    };
    extract(
        &mut input,
        &mut unchanged,
        payload,
        recipe,
        indices,
        control,
    )
}

pub(super) fn extract(
    input: &mut impl Read,
    unchanged: &mut dyn FnMut() -> Result<(), String>,
    payload: &Directory,
    recipe: &Recipe,
    indices: &[usize],
    control: &DownloadControl<'_>,
) -> Result<(), String> {
    let cancelled = &|| (control.checkpoint)();
    check(cancelled)?;
    let started = std::time::Instant::now();
    let paused_before = (control.paused_time)();
    let elapsed = || {
        started
            .elapsed()
            .saturating_sub((control.paused_time)() - paused_before)
    };
    let policy = Policy::default();
    let first = &recipe.sources[*indices.first().ok_or("展開対象がありません")?];
    let archive = first.archive.as_ref().ok_or("アーカイブ指定がありません")?;
    let mut input = Hashed {
        input,
        digest: Sha256::new(),
        size: 0,
    };
    let members = indices
        .iter()
        .map(|index| {
            let file = &recipe.manifest.files[*index];
            Ok(Member {
                path: &recipe.sources[*index]
                    .archive
                    .as_ref()
                    .ok_or("アーカイブ指定がありません")?
                    .member_path,
                size: file.expected_size.ok_or("展開容量がありません")?,
                sha256: file.expected_hash.as_deref().ok_or("展開SHAがありません")?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    mon_native::archive::extract(
        &mut input,
        &members,
        cancelled,
        &elapsed,
        &mut || {
            unchanged()?;
            payload.verify()
        },
        &mut |index| {
            let (file, parent) =
                payload.create(&recipe.manifest.files[indices[index]].relative_path)?;
            Ok(Box::new(Destination { file, parent }))
        },
        policy,
    )?;
    // The archive is checked from the same read that extracted it. A mismatch
    // leaves the operation without its completion record.
    std::io::copy(&mut input, &mut std::io::sink()).map_err(|_| "アーカイブを読み取れません")?;
    if input.size != archive.expected_size
        || mon_core::hash::sha256_output_hex(input.digest.finalize()) != archive.expected_hash
    {
        return Err("アーカイブの容量・SHAが一致しません".into());
    }
    unchanged()?;
    payload.sync()?;
    Ok(())
}
