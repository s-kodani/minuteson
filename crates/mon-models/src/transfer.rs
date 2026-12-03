//! HTTP response parsing and validation for model transfers.
const MAX_HEADERS: usize = 64 * 1024;

pub struct Range<'a> {
    pub start: u64,
    pub etag: &'a str,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ResponseError {
    Invalid,
    UnexpectedStatus,
}

pub struct Response<'a> {
    expected_size: u64,
    range: Option<Range<'a>>,
    pending: Vec<u8>,
    accepted: bool,
    restart: bool,
}

impl<'a> Response<'a> {
    pub fn new(expected_size: u64, offset: u64, etag: Option<&'a str>) -> Self {
        Self {
            expected_size,
            range: etag
                .filter(|_| offset > 0 && offset < expected_size)
                .map(|etag| Range {
                    start: offset,
                    etag,
                }),
            pending: Vec::new(),
            accepted: false,
            restart: false,
        }
    }

    pub fn range(&self) -> Option<&Range<'a>> {
        self.range.as_ref()
    }

    pub fn expected_status(&self) -> u16 {
        if self.range.is_some() {
            206
        } else {
            200
        }
    }

    pub fn header_accepted(&self) -> bool {
        self.accepted
    }

    pub fn needs_restart(&self) -> bool {
        self.restart
    }

    /// Returns body bytes once a final response has been accepted. The resume
    /// ETag is updated only by a response advertising the full expected length.
    pub fn receive<'b>(
        &'b mut self,
        bytes: &'b [u8],
        resume_etag: &mut Option<String>,
    ) -> Result<Option<&'b [u8]>, ResponseError> {
        if self.accepted {
            return Ok(Some(bytes));
        }
        self.pending.extend_from_slice(bytes);
        while let Some(end) = self.pending.windows(4).position(|s| s == b"\r\n\r\n") {
            let end = end + 4;
            if end > MAX_HEADERS {
                return Err(ResponseError::Invalid);
            }
            let header = headers(&self.pending[..end])?;
            if matches!(header.status, 100..=199 | 301..=303 | 307 | 308) {
                self.pending.drain(..end);
                continue;
            }
            if let Some(range) = &self.range {
                let expected_range = format!(
                    "bytes {}-{}/{}",
                    range.start,
                    self.expected_size - 1,
                    self.expected_size
                );
                self.restart = matches!(header.status, 200 | 416)
                    || (header.status == 206
                        && (header.encoded
                            || header.etag != Some(range.etag)
                            || header.range != Some(expected_range.as_str())
                            || header
                                .length
                                .is_some_and(|n| n != self.expected_size - range.start)));
                if self.restart {
                    return Err(ResponseError::Invalid);
                }
            } else {
                if header.encoded
                    || header.range.is_some()
                    || header.length.is_some_and(|n| n != self.expected_size)
                {
                    return Err(ResponseError::Invalid);
                }
                if header.length == Some(self.expected_size) {
                    *resume_etag = header
                        .etag
                        .filter(|etag| strong_etag(etag))
                        .map(str::to_owned);
                }
            }
            if header.status != self.expected_status() {
                return Err(ResponseError::UnexpectedStatus);
            }
            self.accepted = true;
            return Ok(Some(&self.pending[end..]));
        }
        if self.pending.len() > MAX_HEADERS {
            return Err(ResponseError::Invalid);
        }
        Ok(None)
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

fn headers(block: &[u8]) -> Result<Headers<'_>, ResponseError> {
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
        .ok_or(ResponseError::Invalid)?;
    let mut result = Headers {
        status,
        ..Default::default()
    };
    for line in lines.filter(|line| !matches!(*line, b"" | b"\r")) {
        let colon = line
            .iter()
            .position(|&b| b == b':')
            .ok_or(ResponseError::Invalid)?;
        let (name, value) = line.split_at(colon);
        let value =
            || std::str::from_utf8(value[1..].trim_ascii()).map_err(|_| ResponseError::Invalid);
        if name.eq_ignore_ascii_case(b"etag") && result.etag.replace(value()?).is_some()
            || name.eq_ignore_ascii_case(b"content-range")
                && result.range.replace(value()?).is_some()
        {
            return Err(ResponseError::Invalid);
        }
        if name.eq_ignore_ascii_case(b"content-length") {
            let length = value()?.parse().map_err(|_| ResponseError::Invalid)?;
            if result.length.replace(length).is_some() {
                return Err(ResponseError::Invalid);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fragmented_redirect_and_full_response_yield_only_the_final_body() {
        let mut response = Response::new(5, 0, None);
        let mut etag = None;
        let first = b"HTTP/1.1 302 Found\r\nLocation: /model\r\n\r";
        assert_eq!(response.receive(first, &mut etag), Ok(None));
        assert!(!response.header_accepted());
        let second = b"\nHTTP/2 200 OK\r\nContent-Length: 5\r\nETag: \"same\"\r\n\r\nhe";
        assert_eq!(
            response.receive(second, &mut etag),
            Ok(Some(b"he".as_slice()))
        );
        assert_eq!(etag.as_deref(), Some("\"same\""));
        assert!(response.header_accepted());
        assert_eq!(
            response.receive(b"llo", &mut etag),
            Ok(Some(b"llo".as_slice()))
        );
    }

    #[test]
    fn resume_accepts_matching_partial_response_and_restarts_on_changed_evidence() {
        let quoted = "\"same\"";
        let mut retained = Some(quoted.to_owned());
        let mut response = Response::new(5, 2, Some(quoted));
        assert_eq!(response.expected_status(), 206);
        let range = response.range().unwrap();
        assert_eq!((range.start, range.etag), (2, quoted));
        let valid = b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 2-4/5\r\nContent-Length: 3\r\nETag: \"same\"\r\n\r\nllo";
        assert_eq!(
            response.receive(valid, &mut retained),
            Ok(Some(b"llo".as_slice()))
        );
        assert_eq!(retained.as_deref(), Some(quoted));
        for invalid in [
            "HTTP/1.1 200 OK\r\n\r\n",
            "HTTP/1.1 416 Range Not Satisfiable\r\n\r\n",
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 2-4/5\r\nETag: \"other\"\r\n\r\n",
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 1-4/5\r\nETag: \"same\"\r\n\r\n",
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 2-4/5\r\nETag: \"same\"\r\nContent-Encoding: gzip\r\n\r\n",
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 2-4/5\r\nETag: \"same\"\r\nContent-Length: 4\r\n\r\n",
        ] {
            let mut response = Response::new(5, 2, Some(quoted));
            assert_eq!(response.receive(invalid.as_bytes(), &mut retained), Err(ResponseError::Invalid));
            assert!(response.needs_restart());
        }
        let mut response = Response::new(5, 2, Some(quoted));
        assert_eq!(
            response.receive(b"HTTP/1.1 404 Not Found\r\n\r\n", &mut retained),
            Err(ResponseError::UnexpectedStatus)
        );
        assert!(!response.needs_restart());
    }

    #[test]
    fn full_response_rejects_duplicate_or_oversized_headers_and_requires_a_strong_resume_tag() {
        let mut retained = None;
        let mut response = Response::new(5, 0, None);
        let weak = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nETag: W/\"weak\"\r\n\r\n";
        assert_eq!(
            response.receive(weak, &mut retained),
            Ok(Some(b"".as_slice()))
        );
        assert_eq!(retained, None);

        let mut response = Response::new(5, 0, None);
        let duplicate = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\ncontent-length: 5\r\n\r\n";
        assert_eq!(
            response.receive(duplicate, &mut retained),
            Err(ResponseError::Invalid)
        );
        let mut response = Response::new(5, 0, None);
        assert_eq!(
            response.receive(&vec![b'x'; MAX_HEADERS + 1], &mut retained),
            Err(ResponseError::Invalid)
        );
    }
}
