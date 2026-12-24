use super::Client;
use crate::application::{Download, Session};
use crate::domain::{Peer, SharedFile};
use crate::infrastructure::stream::{self, Transport, timed};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use std::io;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use tokio::time::sleep;

pub(super) const JSON: &str = "application/json";
const HEADERS: &str = "Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: default-src 'self'; img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'\r\n";
const JS: &str = "text/javascript; charset=utf-8";

pub(super) fn asset(path: &str) -> Option<(&'static str, &'static [u8])> {
    Some(match path {
        "" => (
            "text/html; charset=utf-8",
            include_bytes!("../../web/index.html"),
        ),
        "style.css" => (
            "text/css; charset=utf-8",
            include_bytes!("../../web/style.css"),
        ),
        "app.js" => (JS, include_bytes!("../../web/app.js")),
        "api.js" => (JS, include_bytes!("../../web/api.js")),
        "view.js" => (JS, include_bytes!("../../web/view.js")),
        "pairing.js" => (JS, include_bytes!("../../web/pairing.js")),
        "speed.js" => (JS, include_bytes!("../../web/speed.js")),
        _ => return None,
    })
}

pub(super) async fn reject(client: &mut Client<impl Transport>, status: &str) -> io::Result<()> {
    let head =
        format!("HTTP/1.1 {status}\r\n{HEADERS}Connection: close\r\nContent-Length: 0\r\n\r\n");
    timed(client.get_mut().write_all(head.as_bytes())).await
}

pub(super) async fn reply(
    client: &mut Client<impl Transport>,
    kind: &str,
    data: &[u8],
) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 200 OK\r\n{HEADERS}Content-Type: {kind}\r\nContent-Length: {}\r\n\r\n",
        data.len()
    );
    let socket = client.get_mut();
    timed(socket.write_all(head.as_bytes())).await?;
    timed(socket.write_all(data)).await
}

pub(super) async fn send_continue(client: &mut Client<impl Transport>) -> io::Result<()> {
    let socket = client.get_mut();
    timed(socket.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")).await?;
    timed(socket.flush()).await
}

pub(super) async fn empty(client: &mut Client<impl Transport>) -> io::Result<()> {
    timed(
        client
            .get_mut()
            .write_all(format!("HTTP/1.1 204 No Content\r\n{HEADERS}\r\n").as_bytes()),
    )
    .await
}

pub(super) async fn download(
    client: &mut Client<impl Transport>,
    session: &Session,
    item: Arc<SharedFile>,
    req: &super::request::Request<'_>,
) -> io::Result<()> {
    let name = utf8_percent_encode(&item.info.name, NON_ALPHANUMERIC);
    let size = item.info.size;
    // A selected original can be edited between requests. Never splice two versions.
    if let Some(modified) = item.modified {
        let metadata = item.file.metadata()?;
        if metadata.len() != size || metadata.modified()? != modified {
            return reject(client, "409 Conflict").await;
        }
    }
    let etag = format!("\"{}\"", item.id);
    let partial =
        req.header("Range").is_some() && req.header("If-Range").is_none_or(|value| value == etag);
    let (status, content_range, range) = if partial {
        let Some(range) = req.range(size) else {
            let head = format!(
                "HTTP/1.1 416 Range Not Satisfiable\r\n{HEADERS}Content-Range: bytes */{size}\r\nContent-Length: 0\r\n\r\n"
            );
            return timed(client.get_mut().write_all(head.as_bytes())).await;
        };
        let header = format!(
            "Content-Range: bytes {}-{}/{size}\r\n",
            range.start,
            range.end - 1
        );
        ("206 Partial Content", header, range)
    } else {
        ("200 OK", String::new(), 0..size)
    };
    let head = format!(
        "HTTP/1.1 {status}\r\n{HEADERS}{content_range}Accept-Ranges: bytes\r\nETag: {etag}\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nContent-Disposition: attachment; filename*=UTF-8''{name}\r\n\r\n",
        range.end - range.start
    );
    timed(client.get_mut().write_all(head.as_bytes())).await?;
    let mut progress = Download::new(session);
    stream::download(client.get_mut(), item, range, |name, size, bytes| {
        progress.progress(name, size, bytes);
    })
    .await
}

pub(super) async fn speed(client: &mut Client<impl Transport>, mut size: usize) -> io::Result<()> {
    static BYTES: [u8; 64 * 1024] = [0; 64 * 1024];
    let head = format!(
        "HTTP/1.1 200 OK\r\n{HEADERS}Content-Type: application/octet-stream\r\nContent-Length: {size}\r\n\r\n"
    );
    let socket = client.get_mut();
    timed(socket.write_all(head.as_bytes())).await?;
    while size > 0 {
        let n = size.min(BYTES.len());
        timed(socket.write_all(&BYTES[..n])).await?;
        size -= n;
    }
    Ok(())
}

pub(super) fn snapshot(session: &Session, peer: Peer) -> Vec<u8> {
    serde_json::to_vec(&session.state().snapshot(peer)).unwrap()
}

pub(super) async fn events(
    client: &mut Client<impl Transport>,
    session: &Session,
    peer: Peer,
) -> io::Result<()> {
    let _phone = (peer == Peer::Phone).then(|| session.connect());
    let mut changes = session.subscribe();
    let head = format!(
        "HTTP/1.1 200 OK\r\n{HEADERS}Content-Type: text/event-stream\r\nConnection: close\r\n\r\n"
    );
    timed(client.get_mut().write_all(head.as_bytes())).await?;
    let mut files_revision = None;
    changes.mark_changed();
    loop {
        tokio::select! {
            _ = client.fill_buf() => return Ok(()),
            _ = changes.changed() => {
                let state = {
                    let state = changes.borrow_and_update();
                    let revision = state.files_revision();
                    if peer == Peer::Phone && files_revision == Some(revision) {
                        continue;
                    }
                    files_revision = Some(revision);
                    serde_json::to_vec(&state.snapshot(peer))?
                };
                let socket = client.get_mut();
                timed(socket.write_all(b"data: ")).await?;
                timed(socket.write_all(&state)).await?;
                timed(socket.write_all(b"\n\n")).await?;
                timed(socket.flush()).await?;
                // Coalesce bursts of completed files before rebuilding the full list.
                sleep(Duration::from_millis(80)).await;
            }
            _ = sleep(Duration::from_secs(15)) => {
                timed(client.get_mut().write_all(b":\n\n")).await?;
                timed(client.get_mut().flush()).await?;
            }
        }
    }
}
