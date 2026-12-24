use super::{Body, Drive, Local, send_continue};
use crate::http::request::{decode_component, header_value, read_head};
use crate::infrastructure::stream::timed;
use std::time::Duration;
use tokio::io::AsyncReadExt;

pub(super) struct Request<'a> {
    pub method: &'a str,
    pub path: Vec<String>,
    pub body: Body,
    pub expects: bool,
    headers: &'a [httparse::Header<'a>],
}

impl<'a> Request<'a> {
    pub(super) async fn read(
        local: &mut Local,
        drive: &Drive,
        head: &'a mut Vec<u8>,
        headers: &'a mut [httparse::Header<'a>],
    ) -> Result<Option<Self>, u16> {
        if !matches!(
            tokio::time::timeout(Duration::from_secs(5), read_head(local, head)).await,
            Ok(Ok(true))
        ) {
            return Ok(None);
        }
        let request = Self::parse(head, headers, drive)?;
        // Only PUT streams to the phone. Consume bounded DAV metadata before dispatch.
        if request.method != "PUT"
            && let Body::Fixed(n) = request.body
            && n != 0
        {
            if !matches!(request.method, "PROPFIND" | "LOCK" | "PROPPATCH") || n > 32768 {
                return Err(400);
            }
            if request.expects && !send_continue(local).await {
                return Ok(None);
            }
            let mut bytes = vec![0; n as usize];
            timed(local.read_exact(&mut bytes))
                .await
                .map_err(|_| 400u16)?;
        }
        Ok(Some(request))
    }

    fn parse(
        head: &'a [u8],
        headers: &'a mut [httparse::Header<'a>],
        drive: &Drive,
    ) -> Result<Self, u16> {
        let mut raw = httparse::Request::new(headers);
        if !matches!(raw.parse(head), Ok(httparse::Status::Complete(n)) if n == head.len()) {
            return Err(400);
        }
        let header = |name: &str| header_value(raw.headers, name);
        if header("Host") != Some(&drive.host) || header("Origin").is_some() {
            return Err(404);
        }
        let path = path(raw.path.unwrap(), &drive.prefix).ok_or(404u16)?;
        let method = raw.method.unwrap();
        let body = match (header("Content-Length"), header("Transfer-Encoding")) {
            (None, None) => Body::Fixed(0),
            (Some(size), None) if size.bytes().all(|b| b.is_ascii_digit()) => {
                Body::Fixed(size.parse().map_err(|_| 400u16)?)
            }
            (None, Some(value)) if method == "PUT" && value.eq_ignore_ascii_case("chunked") => {
                Body::Chunked
            }
            _ => return Err(400),
        };
        let expects = match header("Expect") {
            None => false,
            Some(value) if value.eq_ignore_ascii_case("100-continue") => true,
            _ => return Err(417),
        };
        Ok(Self {
            method,
            path,
            body,
            expects,
            headers: raw.headers,
        })
    }

    pub(super) fn header(&self, name: &str) -> Option<&'a str> {
        header_value(self.headers, name)
    }
}

fn path(target: &str, prefix: &str) -> Option<Vec<String>> {
    let rest = target.strip_prefix(prefix)?;
    if matches!(rest, "" | "/") {
        return Some(Vec::new());
    }
    let rest = rest.strip_prefix('/')?;
    if rest.len() > 4096 || rest.contains(['?', '#']) {
        return None;
    }
    let mut parts = Vec::new();
    for encoded in rest.strip_suffix('/').unwrap_or(rest).split('/') {
        let name = decode_component(encoded)?;
        if parts.len() == 64 || !safe_name(&name) {
            return None;
        }
        parts.push(name.into_owned());
    }
    Some(parts)
}

pub(super) fn safe_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && name.len() <= 255
        && !name
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\' | ':' | '\u{fffe}' | '\u{ffff}'))
}
