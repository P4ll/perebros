use super::Client;
use crate::domain::UploadName;
use percent_encoding::percent_decode_str;
use std::io;
use tokio::io::{AsyncBufReadExt, AsyncReadExt};

const MAX_HEAD: usize = 16 * 1024;
const BAD_REQUEST: &str = "400 Bad Request";

pub(super) async fn read_head(client: &mut Client, head: &mut Vec<u8>) -> io::Result<bool> {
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
        let upload = req.method == "POST" && req.path == "upload";
        if req.header("Transfer-Encoding").is_some()
            || (!upload && !matches!(req.header("Content-Length"), None | Some("0")))
        {
            return Err(BAD_REQUEST);
        }
        req.close |= req
            .header("Connection")
            .is_some_and(|s| s.eq_ignore_ascii_case("close"));
        Ok(req)
    }

    fn header(&self, name: &str) -> Option<&str> {
        let mut values = self
            .headers
            .iter()
            .filter(|h| h.name.eq_ignore_ascii_case(name));
        let first = values.next()?;
        if values.next().is_some() {
            return Some("");
        }
        Some(std::str::from_utf8(first.value).unwrap_or(""))
    }

    pub fn upload(&self) -> Option<(UploadName, u64)> {
        let decoded = percent_decode_str(self.header("X-Filename")?)
            .decode_utf8()
            .ok()?;
        let name = UploadName::parse(decoded)?;
        let size = self
            .header("Content-Length")
            .filter(|s| s.bytes().all(|c| c.is_ascii_digit()))?
            .parse()
            .ok()?;
        Some((name, size))
    }

    pub fn expects_continue(&self) -> bool {
        self.header("Expect")
            .is_some_and(|s| s.eq_ignore_ascii_case("100-continue"))
    }
}
