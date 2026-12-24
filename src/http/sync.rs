#[cfg(test)]
mod tests;

use super::{
    Client,
    request::{Request, decode_component, number},
    response,
};
use crate::domain::lower_hex;
use crate::infrastructure::folder::{self, valid_name};
use crate::infrastructure::stream::{Transport, receive, timed};
use std::ffi::CString;
use std::io;
use std::path::PathBuf;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::task::spawn_blocking;

const CONFLICT: &str = "409 Conflict";
const BAD: &str = "400 Bad Request";
const NOT_FOUND: &str = "404 Not Found";

pub(super) async fn handle(
    client: &mut Client<impl Transport>,
    req: &Request<'_>,
    device: String,
) -> io::Result<()> {
    match route(client, req, device, std::env::home_dir()).await {
        Ok(written) => written,
        Err(status) => response::reject(client, status).await,
    }
}

async fn route(
    client: &mut Client<impl Transport>,
    req: &Request<'_>,
    device: String,
    home: Option<PathBuf>,
) -> Result<io::Result<()>, &'static str> {
    let open = |create| {
        disk(move || {
            let home = home.ok_or(io::ErrorKind::NotFound)?;
            folder::root(&home, &device, create)
        })
    };
    match (req.method, req.path) {
        ("POST", "sync/enable") => {
            require_empty_body(req)?;
            open(true).await?;
            Ok(response::empty(client).await)
        }
        ("GET", "sync/manifest") => {
            let root = open(false).await?;
            let bytes = disk(move || folder::manifest(&root)).await?;
            Ok(response::reply(client, response::JSON, &bytes).await)
        }
        ("GET", "sync/file") | ("POST", "sync/file" | "sync/dir") => {
            let mut path = req.header("X-Sync-Path").and_then(parse_path).ok_or(BAD)?;
            let name = path.pop().ok_or(BAD)?;
            if req.path == "sync/dir" {
                require_empty_body(req)?;
            }
            let length = if req.method == "POST" && req.path == "sync/file" {
                Some(
                    req.header("Content-Length")
                        .and_then(number)
                        .filter(|&n| n <= i64::MAX as u64)
                        .ok_or(BAD)?,
                )
            } else {
                None
            };
            let root = open(false).await?;
            let parent = disk(move || root.descend(&path)).await?;
            transfer(client, req, parent, name, length).await
        }
        _ => Err(NOT_FOUND),
    }
}

fn require_empty_body(req: &Request<'_>) -> Result<(), &'static str> {
    match req.header("Content-Length") {
        None | Some("0") => Ok(()),
        _ => Err(BAD),
    }
}

async fn transfer(
    client: &mut Client<impl Transport>,
    req: &Request<'_>,
    parent: folder::Dir,
    name: CString,
    length: Option<u64>,
) -> Result<io::Result<()>, &'static str> {
    if req.path == "sync/dir" {
        disk(move || parent.mkdir(&name)).await?;
        return Ok(response::empty(client).await);
    }
    let hash = req
        .header("X-Sync-Hash")
        .filter(|h| lower_hex(h, 64))
        .ok_or(BAD)?
        .to_owned();
    let Some(length) = length else {
        let (file, size) = disk(move || parent.verified_file(&name, &hash)).await?;
        // Never send a second response if streaming fails after the headers.
        return Ok(send_file(client, file, size).await);
    };
    let prior = match req.header("X-Sync-Prior").ok_or(BAD)? {
        "new" => None,
        value if lower_hex(value, 64) => Some(value.to_owned()),
        _ => return Err(BAD),
    };
    let (stage, file) = disk(move || parent.stage()).await?;
    let mut file = tokio::fs::File::from_std(file);
    if req.expects_continue() {
        response::send_continue(client).await.map_err(status)?;
    }
    receive(client, &mut file, length).await.map_err(status)?;
    let file = file.into_std().await;
    disk(move || stage.finish(file, &name, (length, hash), prior.as_deref())).await?;
    Ok(response::empty(client).await)
}

async fn send_file(
    client: &mut Client<impl Transport>,
    file: std::fs::File,
    size: u64,
) -> io::Result<()> {
    let socket = client.get_mut();
    timed(socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {size}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n").as_bytes())).await?;
    let mut file = tokio::fs::File::from_std(file).take(size);
    let mut buffer = vec![0; size.min(512 * 1024) as usize];
    let mut remaining = size;
    while remaining != 0 {
        let n = file.read(&mut buffer).await?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        timed(socket.write_all(&buffer[..n])).await?;
        remaining -= n as u64;
    }
    Ok(())
}

async fn disk<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> Result<T, &'static str> {
    spawn_blocking(work)
        .await
        .map_err(|_| "500 Internal Server Error")?
        .map_err(status)
}

fn status(error: io::Error) -> &'static str {
    match error.kind() {
        io::ErrorKind::NotFound => NOT_FOUND,
        io::ErrorKind::AlreadyExists
        | io::ErrorKind::InvalidData
        | io::ErrorKind::NotADirectory
        | io::ErrorKind::IsADirectory => CONFLICT,
        io::ErrorKind::PermissionDenied => "403 Forbidden",
        io::ErrorKind::UnexpectedEof => BAD,
        io::ErrorKind::FileTooLarge => "413 Content Too Large",
        _ => "500 Internal Server Error",
    }
}

fn parse_path(raw: &str) -> Option<Vec<CString>> {
    let decoded = decode_component(raw)?;
    if decoded.len() > 4096 {
        return None;
    }
    let mut parts = Vec::new();
    for name in decoded.split('/') {
        if parts.len() == 64 || !valid_name(name) {
            return None;
        }
        parts.push(CString::new(name).ok()?);
    }
    Some(parts)
}
