use mon_models::transfer::{Range, Response, ResponseError};
use sha2::{Digest, Sha256};
use std::cell::Cell;
use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::process::Command;
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::os::unix::fs::MetadataExt;

const CANCELLED: &str = "モデルの取得を中断しました。途中ファイルは保全します";
const INVALID_RESPONSE: &str = "配布元のHTTP応答を確認できません";

pub struct Control<'a> {
    pub cancelled: &'a dyn Fn() -> bool,
    pub pause_requested: &'a dyn Fn() -> bool,
    pub checkpoint: &'a dyn Fn() -> bool,
    pub paused_time: &'a dyn Fn() -> Duration,
}

impl<'a> Control<'a> {
    pub(super) fn uninterrupted(cancelled: &'a dyn Fn() -> bool) -> Self {
        Self {
            cancelled,
            pause_requested: &|| false,
            checkpoint: cancelled,
            paused_time: &|| Duration::ZERO,
        }
    }
}

pub(super) fn fetch_https(
    url: &str,
    expected_size: u64,
    expected_hash: &str,
    output: &mut File,
    control: &Control<'_>,
    progress: &mut dyn FnMut(u64),
) -> Result<(), String> {
    super::validate_url(url)?;
    fetch(
        url,
        "=https",
        expected_size,
        expected_hash,
        output,
        control,
        progress,
        mon_native::transport::DEADLINE,
    )
}

fn configure(command: &mut Command, range: Option<&Range<'_>>) {
    command.args(["--include", "--suppress-connect-headers", "--no-fail"]);
    if let Some(range) = range {
        command.args([
            "--range",
            &format!("{}-", range.start),
            "--header",
            &format!("If-Range: {}", range.etag),
        ]);
    }
}

struct Transfer<'a> {
    output: &'a mut File,
    expected_size: u64,
    count: u64,
    digest: Sha256,
    progress: &'a mut dyn FnMut(u64),
}

impl Transfer<'_> {
    fn append(&mut self, bytes: &[u8]) -> Result<(), String> {
        if bytes.is_empty() {
            return Ok(());
        }
        let count = self
            .count
            .checked_add(bytes.len() as u64)
            .filter(|n| *n <= self.expected_size)
            .ok_or("取得ファイルが確認済みの容量を超えています")?;
        self.output
            .write_all(bytes)
            .map_err(|_| "ダウンロード本文を保存できません")?;
        self.digest.update(bytes);
        self.count = count;
        (self.progress)(self.count);
        Ok(())
    }

    fn reset(&mut self) -> Result<(), String> {
        self.output.set_len(0).map_err(|e| e.to_string())?;
        self.output
            .seek(SeekFrom::Start(0))
            .map_err(|e| e.to_string())?;
        self.count = 0;
        self.digest = Sha256::new();
        (self.progress)(0);
        Ok(())
    }
}

// 保持中のファイルハンドルが指す実体と、停止をまたぐ変更の有無を確認する。
fn partial_stamp(file: &File, count: u64) -> Result<[u64; 4], String> {
    let meta = crate::native_fs::metadata(file).map_err(|e| e.to_string())?;
    if !meta.is_file()
        || meta.len() != count
        || meta.nlink() != 1
        || meta.uid() != crate::native_fs::current_owner()?
    {
        return Err("一時停止したモデルの途中ファイルを確認できません".into());
    }
    Ok([
        meta.dev(),
        meta.ino(),
        meta.mtime() as u64,
        meta.mtime_nsec() as u64,
    ])
}

pub(super) fn fetch(
    url: &str,
    protocol: &str,
    expected_size: u64,
    expected_hash: &str,
    output: &mut File,
    control: &Control<'_>,
    progress: &mut dyn FnMut(u64),
    deadline: Duration,
) -> Result<(), String> {
    let mut transfer = Transfer {
        output,
        expected_size,
        count: 0,
        digest: Sha256::new(),
        progress,
    };
    let mut remaining = deadline;
    let mut resume_etag: Option<String> = None;
    loop {
        if (control.checkpoint)() {
            return Err(CANCELLED.into());
        }
        if remaining.is_zero() {
            return Err("モデルダウンロードの通信時間が上限を超えました".into());
        }
        let start = transfer.count;
        let etag = resume_etag.clone();
        let mut response = Response::new(expected_size, start, etag.as_deref());
        if start > 0 && response.range().is_none() {
            transfer.reset()?;
            resume_etag = None;
        }
        let mut command = super::transport::command(url, protocol)?;
        #[cfg(windows)]
        configure(&mut command.command, response.range());
        #[cfg(target_os = "macos")]
        configure(&mut command, response.range());
        let interrupted_for_recording = Cell::new(false);
        let started = Instant::now();
        let result = super::transport::stream(
            command,
            response.expected_status(),
            &|| {
                if (control.cancelled)() {
                    return true;
                }
                let pause = (control.pause_requested)();
                interrupted_for_recording.set(pause);
                pause
            },
            &mut |bytes| {
                let body =
                    response
                        .receive(bytes, &mut resume_etag)
                        .map_err(|error| match error {
                            ResponseError::Invalid => INVALID_RESPONSE,
                            ResponseError::UnexpectedStatus => mon_native::transport::HTTP_FAILURE,
                        })?;
                if let Some(body) = body {
                    transfer.append(body)?;
                }
                Ok(())
            },
            remaining,
        );
        remaining = remaining.saturating_sub(started.elapsed());

        if (control.cancelled)() {
            return Err(CANCELLED.into());
        }
        if interrupted_for_recording.get() {
            transfer.output.sync_all().map_err(|e| e.to_string())?;
            let stamp = partial_stamp(transfer.output, transfer.count)?;
            if (control.checkpoint)() {
                return Err(CANCELLED.into());
            }
            if partial_stamp(transfer.output, transfer.count)? != stamp {
                return Err("一時停止したモデルの途中ファイルが変更されました".into());
            }
            continue;
        }
        if response.needs_restart() {
            transfer.reset()?;
            resume_etag = None;
            continue;
        }
        result?;
        if !response.header_accepted()
            || transfer.count != expected_size
            || mon_core::hash::sha256_output_hex(transfer.digest.finalize()) != expected_hash
        {
            return Err("ダウンロード本文の容量・SHA-256が一致しません".into());
        }
        return Ok(());
    }
}

#[cfg(test)]
mod change_time_tests {
    use super::*;

    #[test]
    fn change_time_only_update_does_not_change_the_paused_partial_file_stamp() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("partial");
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        file.write_all(b"partial").unwrap();
        file.sync_all().unwrap();
        let before = partial_stamp(&file, 7).unwrap();

        mon_native::change_time::advance(&path);
        assert_eq!(partial_stamp(&file, 7).unwrap(), before);

        std::thread::sleep(Duration::from_millis(50));
        file.write_all(b"!").unwrap();
        file.sync_all().unwrap();
        assert!(partial_stamp(&file, 8).unwrap() != before);
    }
}
