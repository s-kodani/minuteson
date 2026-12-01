use sha2::{Digest, Sha256};
use std::cell::Cell;
use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::process::Command;
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::os::unix::fs::MetadataExt;

const MAX_HEADERS: usize = 64 * 1024;
const CANCELLED: &str = "モデルの取得を中断しました。途中ファイルは保全します";
const INVALID_RESPONSE: &str = "配布元のHTTP応答を確認できません";

pub(crate) struct Control<'a> {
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

struct Range<'a> {
    start: u64,
    etag: &'a str,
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

#[derive(Default)]
struct Headers<'a> {
    status: u16,
    etag: Option<&'a str>,
    length: Option<u64>,
    range: Option<&'a str>,
    encoded: bool,
}

fn headers(block: &[u8]) -> Result<Headers<'_>, String> {
    let mut lines = block.split(|&b| b == b'\n');
    let status = lines
        .next()
        .and_then(|line| {
            let mut fields = line.split(|&b| b == b' ');
            let protocol = fields.next()?;
            if !protocol.starts_with(b"HTTP/") {
                return None;
            }
            let code = fields.next()?.trim_ascii();
            std::str::from_utf8(code).ok()?.parse::<u16>().ok()
        })
        .ok_or(INVALID_RESPONSE)?;
    let mut result = Headers {
        status,
        ..Default::default()
    };
    for line in lines.filter(|line| !matches!(*line, b"" | b"\r")) {
        let colon = line
            .iter()
            .position(|&b| b == b':')
            .ok_or(INVALID_RESPONSE)?;
        let (name, value) = line.split_at(colon);
        let value = || std::str::from_utf8(value[1..].trim_ascii()).map_err(|_| INVALID_RESPONSE);
        if name.eq_ignore_ascii_case(b"etag") && result.etag.replace(value()?).is_some()
            || name.eq_ignore_ascii_case(b"content-range")
                && result.range.replace(value()?).is_some()
        {
            return Err(INVALID_RESPONSE.into());
        }
        if name.eq_ignore_ascii_case(b"content-length") {
            let length = value()?.parse().map_err(|_| INVALID_RESPONSE)?;
            if result.length.replace(length).is_some() {
                return Err(INVALID_RESPONSE.into());
            }
        }
        if name.eq_ignore_ascii_case(b"content-encoding") {
            result.encoded |= !value()?.eq_ignore_ascii_case("identity");
        }
    }
    Ok(result)
}

fn strong_etag(value: &str) -> bool {
    value.len() <= 256
        && value
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .is_some_and(|s| s.bytes().all(|b| b == b'!' || (b'#'..=b'~').contains(&b)))
}

struct Transfer<'a> {
    output: &'a mut File,
    expected_size: u64,
    count: u64,
    digest: Sha256,
    etag: Option<String>,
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
        self.etag = None;
        (self.progress)(0);
        Ok(())
    }
}

// 保持中のファイルハンドルが指す実体と、停止をまたぐ変更の有無を確認する。
fn partial_stamp(file: &File, count: u64) -> Result<[u64; 6], String> {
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
        meta.ctime() as u64,
        meta.ctime_nsec() as u64,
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
        etag: None,
        progress,
    };
    let mut remaining = deadline;
    loop {
        if (control.checkpoint)() {
            return Err(CANCELLED.into());
        }
        if remaining.is_zero() {
            return Err("モデルダウンロードの通信時間が上限を超えました".into());
        }
        let start = transfer.count;
        let etag = transfer.etag.clone();
        let range = etag
            .as_deref()
            .filter(|_| start > 0 && start < expected_size)
            .map(|etag| Range { start, etag });
        if start > 0 && range.is_none() {
            transfer.reset()?;
        }
        let status = if range.is_some() { 206 } else { 200 };
        let mut command = super::transport::command(url, protocol)?;
        #[cfg(windows)]
        configure(&mut command.command, range.as_ref());
        #[cfg(target_os = "macos")]
        configure(&mut command, range.as_ref());
        let interrupted_for_recording = Cell::new(false);
        let mut pending = Vec::new();
        let mut checked = false;
        let mut restart = false;
        let started = Instant::now();
        let result = super::transport::stream(
            command,
            status,
            &|| {
                if (control.cancelled)() {
                    return true;
                }
                let pause = (control.pause_requested)();
                interrupted_for_recording.set(pause);
                pause
            },
            &mut |bytes| {
                if checked {
                    return transfer.append(bytes);
                }
                pending.extend_from_slice(bytes);
                while let Some(end) = pending.windows(4).position(|s| s == b"\r\n\r\n") {
                    let end = end + 4;
                    if end > MAX_HEADERS {
                        return Err(INVALID_RESPONSE.into());
                    }
                    let header = headers(&pending[..end])?;
                    if matches!(header.status, 100..=199 | 301..=303 | 307 | 308) {
                        pending.drain(..end);
                        continue;
                    }
                    if let Some(range) = &range {
                        let expected_range = format!(
                            "bytes {}-{}/{}",
                            range.start,
                            expected_size - 1,
                            expected_size
                        );
                        restart = matches!(header.status, 200 | 416)
                            || (header.status == 206
                                && (header.encoded
                                    || header.etag != Some(range.etag)
                                    || header.range != Some(expected_range.as_str())
                                    || header
                                        .length
                                        .is_some_and(|n| n != expected_size - range.start)));
                        if restart {
                            return Err(INVALID_RESPONSE.into());
                        }
                    } else {
                        if header.encoded
                            || header.range.is_some()
                            || header.length.is_some_and(|n| n != expected_size)
                        {
                            return Err(INVALID_RESPONSE.into());
                        }
                        if header.length == Some(expected_size) {
                            transfer.etag = header
                                .etag
                                .filter(|etag| strong_etag(etag))
                                .map(str::to_owned);
                        }
                    }
                    if header.status != status {
                        return Err(mon_native::transport::HTTP_FAILURE.into());
                    }
                    checked = true;
                    return transfer.append(&pending[end..]);
                }
                if pending.len() > MAX_HEADERS {
                    return Err(INVALID_RESPONSE.into());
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
        if restart {
            transfer.reset()?;
            continue;
        }
        result?;
        if !checked
            || transfer.count != expected_size
            || mon_core::hash::sha256_output_hex(transfer.digest.finalize()) != expected_hash
        {
            return Err("ダウンロード本文の容量・SHA-256が一致しません".into());
        }
        return Ok(());
    }
}
