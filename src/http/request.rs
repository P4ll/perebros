use super::Client;
use crate::application::MAX_TEXT;
use crate::domain::{UploadName, lower_hex};
use crate::infrastructure::stream::Transport;
use crate::uploads::Chunk;
use percent_encoding::percent_decode_str;
use std::io;
use tokio::io::{AsyncBufReadExt, AsyncReadExt};

const MAX_HEAD: usize = 16 * 1024;
const MAX_CHUNK: u64 = 8_000_000;
pub(super) const BAD_REQUEST: &str = "400 Bad Request";

pub(super) enum Upload<'a> {
    File {
        name: UploadName,
        size: u64,
    },
    Part {
        owner: &'a str,
        id: &'a str,
        chunk: Chunk,
    },
}

pub(super) fn probe_size(value: &str) -> Option<u64> {
    number(value).filter(|n| (1..=MAX_CHUNK).contains(n))
}

pub(super) async fn read_head(
    client: &mut Client<impl Transport>,
    head: &mut Vec<u8>,
) -> io::Result<bool> {
    head.clear();
    let mut input = client.take(MAX_HEAD as u64);
    while input.read_until(b'\n', head).await? != 0 {
        if head.ends_with(b"\r\n\r\n") {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) struct Request<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub close: bool,
    headers: &'a [httparse::Header<'a>],
}

impl<'a> Request<'a> {
    pub fn parse(
        head: &'a [u8],
        headers: &'a mut [httparse::Header<'a>],
        host: &str,
        prefix: &str,
    ) -> Result<Self, &'static str> {
        let mut raw = httparse::Request::new(headers);
        if !matches!(raw.parse(head), Ok(httparse::Status::Complete(n)) if n == head.len()) {
            return Err(BAD_REQUEST);
        }
        let mut req = Self {
            method: raw.method.unwrap(),
            path: raw
                .path
                .unwrap()
                .strip_prefix(prefix)
                .ok_or("404 Not Found")?,
            headers: raw.headers,
            close: raw.version != Some(1),
        };
        if req.header("Host") != Some(host) {
            return Err("404 Not Found");
        }
        if req.method != "GET" && req.header("X-Transfer") != Some("1") {
            return Err("403 Forbidden");
        }
        let accepts_body = req.method == "POST"
            && (matches!(req.path, "upload" | "speed" | "text" | "direct/prepare")
                || req.path.starts_with("sync/")
                || req.path.starts_with("photos/"));
        if req.header("Transfer-Encoding").is_some()
            || req.header("Content-Length").is_some_and(|value| {
                if accepts_body {
                    number(value).is_none()
                } else {
                    value != "0"
                }
            })
        {
            return Err(BAD_REQUEST);
        }
        req.close |= req
            .header("Connection")
            .is_some_and(|s| s.eq_ignore_ascii_case("close"));
        Ok(req)
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        header_value(self.headers, name)
    }

    pub fn device_name(&self) -> Result<Option<String>, &'static str> {
        let Some(encoded) = self.header("X-Device-Name") else {
            return Ok(None);
        };
        let decoded = decode_component(encoded).ok_or(BAD_REQUEST)?;
        let name = decoded.trim();
        if name.is_empty() || decoded.len() > 120 || decoded.chars().any(|c| {
            c.is_control() || matches!(c, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        }) {
            return Err(BAD_REQUEST);
        }
        Ok(Some(name.to_owned()))
    }

    pub fn text_length(&self) -> Option<usize> {
        self.header("Content-Length")
            .and_then(number)
            .filter(|&size| (1..=MAX_TEXT as u64).contains(&size))
            .map(|size| size as usize)
    }

    pub fn upload<'b>(&'b self, owner: Option<&'b str>) -> Option<Upload<'b>> {
        let decoded = decode_component(self.header("X-Filename")?)?;
        let name = UploadName::parse(decoded)?;
        let size = number(self.header("Content-Length")?)?;
        let id = self.header("X-Upload-Id");
        if id.is_none() && self.header("Content-Range").is_none() {
            return Some(Upload::File { name, size });
        }

        let id = id.filter(|id| lower_hex(id, 32))?;
        if size > MAX_CHUNK {
            return None;
        }
        let (offset, total) = self.chunk(size)?;
        Some(Upload::Part {
            owner: owner?,
            id,
            chunk: Chunk {
                name,
                offset,
                length: size,
                total,
            },
        })
    }

    pub fn range(&self, size: u64) -> Option<std::ops::Range<u64>> {
        let (start, end) = self
            .header("Range")?
            .strip_prefix("bytes=")?
            .split_once('-')?;
        let (start, end) = if start.is_empty() {
            (size.saturating_sub(number(end)?), size)
        } else {
            let limit = if end.is_empty() {
                size
            } else {
                number(end)?.saturating_add(1).min(size)
            };
            (number(start)?, limit)
        };
        (start < end).then_some(start..end)
    }

    fn chunk(&self, length: u64) -> Option<(u64, u64)> {
        let range = self.header("Content-Range")?.strip_prefix("bytes ")?;
        if range == "*/0" && length == 0 {
            return Some((0, 0));
        }
        let (span, size) = range.split_once('/')?;
        let (from, last) = span.split_once('-')?;
        let (from, end, size) = (number(from)?, number(last)?.checked_add(1)?, number(size)?);
        (from < end && end <= size && end - from == length).then_some((from, size))
    }

    pub fn expects_continue(&self) -> bool {
        self.header("Expect")
            .is_some_and(|s| s.eq_ignore_ascii_case("100-continue"))
    }
}

// Duplicate and malformed headers must not be treated as absent.
pub(super) fn header_value<'a>(headers: &[httparse::Header<'a>], name: &str) -> Option<&'a str> {
    let mut values = headers.iter().filter(|h| h.name.eq_ignore_ascii_case(name));
    let first = values.next()?;
    if values.next().is_some() {
        return Some("");
    }
    Some(std::str::from_utf8(first.value).unwrap_or(""))
}

pub(super) fn decode_component(encoded: &str) -> Option<std::borrow::Cow<'_, str>> {
    let bytes = encoded.as_bytes();
    for (i, byte) in bytes.iter().enumerate() {
        if *byte == b'%' && !bytes.get(i + 1..i + 3)?.iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
    }
    percent_decode_str(encoded).decode_utf8().ok()
}

pub(super) fn number(s: &str) -> Option<u64> {
    if s.bytes().all(|c| c.is_ascii_digit()) {
        s.parse().ok()
    } else {
        None
    }
}
