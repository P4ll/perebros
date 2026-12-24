mod locks;
mod request;
mod xml;

use super::wire::{self, Body, Command, Reply};
use crate::http::Client;
use crate::infrastructure::stream::{Transport, timed};
use locks::Lock;
use request::Request;
use std::fmt::Write as _;
use std::io;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt, copy, sink};
use tokio::net::TcpStream;
use tokio::time::timeout;

type Local = Client<TcpStream>;
const XML: &str = "Content-Type: application/xml; charset=utf-8\r\n";
const READ: &str = "OPTIONS, PROPFIND, GET, HEAD";
const WRITE: &str = "OPTIONS, PROPFIND, GET, HEAD, PUT, MKCOL, LOCK, UNLOCK";

pub(super) struct Drive {
    host: String,
    prefix: String,
    writable: bool,
    locks: Vec<Lock>,
}

impl Drive {
    pub(super) fn new(host: String, prefix: String, writable: bool) -> Self {
        Self {
            host,
            prefix,
            writable,
            locks: Vec::new(),
        }
    }

    pub(super) fn url(&self) -> String {
        format!("http://{}{}/", self.host, self.prefix)
    }

    pub(super) async fn exchange(
        &mut self,
        local: &mut Local,
        phone: &mut Client<impl Transport>,
    ) -> io::Result<()> {
        let mut head = Vec::with_capacity(1024);
        let mut headers = [httparse::EMPTY_HEADER; 48];
        let request = match Request::read(local, self, &mut head, &mut headers).await {
            Ok(Some(request)) => request,
            Ok(None) => return Ok(()),
            Err(code) => return status(local, code).await,
        };

        self.expire_locks();
        let allow = if self.writable { WRITE } else { READ };
        let op = match request.method {
            "OPTIONS" => {
                let classes = if self.writable { "1, 2" } else { "1" };
                let headers = format!("DAV: {classes}\r\nAllow: {allow}\r\nMS-Author-Via: DAV\r\n");
                return finish(local, 200, &headers, "").await;
            }
            "PROPFIND" => match request.header("Depth") {
                Some("0") => "stat",
                Some("1") => "list",
                _ => return status(local, 403).await,
            },
            "GET" => "get",
            "HEAD" => "head",
            "PUT" | "MKCOL" | "LOCK" | "UNLOCK" if !self.writable => {
                return status(local, 403).await;
            }
            "LOCK" => return self.lock(local, request).await,
            "UNLOCK" => return status(local, self.unlock(&request)).await,
            "PUT" | "MKCOL" if !request.path.is_empty() => match self.write_operation(&request) {
                Ok(op) => op,
                Err(code) => return status(local, code).await,
            },
            _ => return finish(local, 405, &format!("Allow: {allow}\r\n"), "").await,
        };

        let command = Command {
            op,
            path: &request.path,
            range: request.header("Range").filter(|_| request.method == "GET"),
        };
        let reply = wire::command(phone, command).await?;
        self.respond(local, phone, request, reply).await
    }

    async fn lock(&mut self, local: &mut Local, request: Request<'_>) -> io::Result<()> {
        let root = self.href(&request.path, false);
        let lock = match self.acquire(request) {
            Ok(lock) => lock,
            Err(code) => return status(local, code).await,
        };
        let headers = format!("{XML}Lock-Token: <{}>\r\n", lock.token);
        let body = format!(
            "<?xml version=\"1.0\"?><D:prop xmlns:D=\"DAV:\"><D:lockdiscovery>{}</D:lockdiscovery></D:prop>",
            lock.xml(&root)
        );
        finish(local, 200, &headers, &body).await
    }

    async fn respond(
        &self,
        local: &mut Local,
        phone: &mut Client<impl Transport>,
        request: Request<'_>,
        reply: Reply,
    ) -> io::Result<()> {
        match (request.method, reply.status) {
            ("PUT", 100) => {
                let code = if request.expects && !send_continue(local).await {
                    wire::abort_put(phone).await?
                } else {
                    wire::put(local, phone, request.body).await?
                };
                status(local, code).await
            }
            ("PROPFIND", 200) => {
                let xml = self.properties(request.path, reply.items);
                finish(local, 207, XML, &xml).await
            }
            ("GET" | "HEAD", 200 | 206) => {
                send_file(local, phone, reply, request.method == "GET").await
            }
            ("GET", 416) => {
                let headers = format!("Content-Range: bytes */{}\r\n", reply.size);
                finish(local, 416, &headers, "").await
            }
            (_, code @ (201 | 204 | 403 | 404 | 405 | 409 | 412 | 413 | 415 | 423 | 500 | 507)) => {
                status(local, code).await
            }
            _ => status(local, 502).await,
        }
    }
}

async fn send_file(
    local: &mut Local,
    phone: &mut Client<impl Transport>,
    reply: Reply,
    with_body: bool,
) -> io::Result<()> {
    if reply.start > reply.size
        || reply.length > reply.size - reply.start
        || reply.status == 206 && reply.length == 0
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut headers =
        String::from("Content-Type: application/octet-stream\r\nAccept-Ranges: bytes\r\n");
    if reply.status == 206 {
        let _ = write!(
            headers,
            "Content-Range: bytes {}-{}/{}\r\n",
            reply.start,
            reply.start + reply.length - 1,
            reply.size
        );
    }
    let connected = send_head(local, reply.status, &headers, reply.length).await;
    if with_body {
        wire::download(phone, local, reply.length, connected).await?;
    }
    Ok(())
}

async fn status(local: &mut Local, code: u16) -> io::Result<()> {
    finish(local, code, "", "").await
}

async fn send_continue(local: &mut Local) -> bool {
    timed(local.write_all(b"HTTP/1.1 100 Continue\r\n\r\n"))
        .await
        .is_ok()
}

async fn send_head(local: &mut Local, code: u16, headers: &str, length: u64) -> bool {
    let reason = match code {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        206 => "Partial Content",
        207 => "Multi-Status",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        412 => "Precondition Failed",
        413 => "Content Too Large",
        415 => "Unsupported Media Type",
        416 => "Range Not Satisfiable",
        417 => "Expectation Failed",
        423 => "Locked",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        507 => "Insufficient Storage",
        _ => "Error",
    };
    let header = format!(
        "HTTP/1.1 {code} {reason}\r\n{headers}Connection: close\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Length: {length}\r\n\r\n"
    );
    timed(local.write_all(header.as_bytes())).await.is_ok()
}

async fn finish(local: &mut Local, code: u16, headers: &str, body: &str) -> io::Result<()> {
    if !send_head(local, code, headers, body.len() as u64).await {
        return Ok(());
    }
    if !body.is_empty() {
        let _ = timed(local.write_all(body.as_bytes())).await;
    }
    if code >= 400 && local.shutdown().await.is_ok() {
        // Closing with unread PUT bytes can reset TCP before Finder sees the rejection.
        let _ = timeout(
            Duration::from_millis(100),
            copy(&mut local.take(1024 * 1024), &mut sink()),
        )
        .await;
    }
    Ok(())
}
