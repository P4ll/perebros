use super::Client;
use crate::application::Session;
use crate::domain::{Peer, SharedFile};
use crate::infrastructure::stream::{self, timed};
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
        _ => return None,
    })
}

pub(super) async fn reject(client: &mut Client, status: &str) -> io::Result<()> {
    let head =
        format!("HTTP/1.1 {status}\r\n{HEADERS}Connection: close\r\nContent-Length: 0\r\n\r\n");
    timed(client.get_mut().write_all(head.as_bytes())).await
}

pub(super) async fn reply(client: &mut Client, kind: &str, data: &[u8]) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 200 OK\r\n{HEADERS}Content-Type: {kind}\r\nContent-Length: {}\r\n\r\n",
        data.len()
    );
    let socket = client.get_mut();
    timed(socket.write_all(head.as_bytes())).await?;
    timed(socket.write_all(data)).await
}

pub(super) async fn empty(client: &mut Client) -> io::Result<()> {
    timed(
        client
            .get_mut()
            .write_all(format!("HTTP/1.1 204 No Content\r\n{HEADERS}\r\n").as_bytes()),
    )
    .await
}

pub(super) async fn download(client: &mut Client, item: Arc<SharedFile>) -> io::Result<()> {
    let name = utf8_percent_encode(&item.info.name, NON_ALPHANUMERIC);
    let head = format!(
        "HTTP/1.1 200 OK\r\n{HEADERS}Content-Type: application/octet-stream\r\nContent-Length: {}\r\nContent-Disposition: attachment; filename*=UTF-8''{name}\r\n\r\n",
        item.info.size
    );
    timed(client.get_mut().write_all(head.as_bytes())).await?;
    stream::download(client.get_mut(), item).await
}

pub(super) fn snapshot(session: &Session, peer: Peer) -> Vec<u8> {
    serde_json::to_vec(&session.state().snapshot(peer)).unwrap()
}

pub(super) async fn events(client: &mut Client, session: &Session, peer: Peer) -> io::Result<()> {
    let _phone = (peer == Peer::Phone).then(|| session.connect());
    let mut changes = session.subscribe();
    let head = format!(
        "HTTP/1.1 200 OK\r\n{HEADERS}Content-Type: text/event-stream\r\nConnection: close\r\n\r\n"
    );
    timed(client.get_mut().write_all(head.as_bytes())).await?;
    changes.mark_changed();
    loop {
        tokio::select! {
            _ = client.fill_buf() => return Ok(()),
            _ = changes.changed() => {
                let state = snapshot(session, peer);
                let socket = client.get_mut();
                timed(socket.write_all(b"data: ")).await?;
                timed(socket.write_all(&state)).await?;
                timed(socket.write_all(b"\n\n")).await?;
                // Coalesce bursts of completed files before rebuilding the full list.
                sleep(Duration::from_millis(80)).await;
            }
            _ = sleep(Duration::from_secs(15)) => timed(client.get_mut().write_all(b":\n\n")).await?,
        }
    }
}
