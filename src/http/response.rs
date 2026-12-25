use super::Client;
use super::request::Request;
use crate::application::{Download, Session};
use crate::domain::{Audience, DownloadPeer, SharedFile, lower_hex};
use crate::infrastructure::stream::{self, Transport, timed};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use std::borrow::Cow;
use std::io;
use std::ops::Range;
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
        "extras.js" => (JS, include_bytes!("../../web/extras.js")),
        "content.js" => (JS, include_bytes!("../../web/content.js")),
        "history.js" => (JS, include_bytes!("../../web/history.js")),
        "recipients.js" => (JS, include_bytes!("../../web/recipients.js")),
        "preview.js" => (JS, include_bytes!("../../web/preview.js")),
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
    req: &Request<'_>,
    audience: Audience<'_>,
    preview: bool,
) -> io::Result<bool> {
    let size = item.info.size;
    // A selected original can be edited between requests. Never splice two versions.
    if let Some(modified) = item.modified {
        let metadata = item.file.metadata()?;
        if metadata.len() != size || metadata.modified()? != modified {
            reject(client, "409 Conflict").await?;
            return Ok(false);
        }
    }
    let (content_type, disposition) = if preview {
        let file = item.clone();
        let kind = tokio::task::spawn_blocking(move || super::preview::kind(&file)).await??;
        let Some(kind) = kind else {
            reject(client, "415 Unsupported Media Type").await?;
            return Ok(false);
        };
        (kind, "inline")
    } else {
        ("application/octet-stream", "attachment")
    };
    let job = match (audience, preview, req.header("X-Download-Id")) {
        (Audience::Device(device), false, Some(job)) if lower_hex(job, 32) => Some((device, job)),
        (Audience::Device(_), false, Some(_)) => {
            reject(client, "400 Bad Request").await?;
            return Ok(false);
        }
        _ => None,
    };
    let socket = client.get_mut();
    let Some(bytes) = send_download_headers(socket, &item, req, content_type, disposition).await?
    else {
        return Ok(true);
    };
    if preview {
        stream::download(socket, item, bytes.range, |_, _, _| {}).await?;
    } else {
        send_attachment(socket, session, item, audience, bytes, job).await?;
    }
    Ok(true)
}

struct DownloadBytes {
    range: Range<u64>,
    partial: bool,
    open_ended: bool,
}

async fn send_download_headers(
    socket: &mut impl Transport,
    item: &SharedFile,
    req: &Request<'_>,
    content_type: &str,
    disposition: &str,
) -> io::Result<Option<DownloadBytes>> {
    let size = item.info.size;
    let etag = format!("\"{}\"", item.id);
    let partial =
        req.header("Range").is_some() && req.header("If-Range").is_none_or(|value| value == etag);
    let (status, content_range, range) = if partial {
        let Some(range) = req.range(size) else {
            let head = format!(
                "HTTP/1.1 416 Range Not Satisfiable\r\n{HEADERS}Content-Range: bytes */{size}\r\nContent-Length: 0\r\n\r\n"
            );
            timed(socket.write_all(head.as_bytes())).await?;
            return Ok(None);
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
    let name = utf8_percent_encode(&item.info.name, NON_ALPHANUMERIC);
    let head = format!(
        "HTTP/1.1 {status}\r\n{HEADERS}{content_range}Accept-Ranges: bytes\r\nETag: {etag}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nContent-Disposition: {disposition}; filename*=UTF-8''{name}\r\n\r\n",
        range.end - range.start
    );
    timed(socket.write_all(head.as_bytes())).await?;
    Ok(Some(DownloadBytes {
        range,
        partial,
        open_ended: partial
            && req
                .header("Range")
                .is_some_and(|range| range.ends_with('-')),
    }))
}

async fn send_attachment(
    socket: &mut impl Transport,
    session: &Session,
    item: Arc<SharedFile>,
    audience: Audience<'_>,
    bytes: DownloadBytes,
    job: Option<(&str, &str)>,
) -> io::Result<()> {
    let DownloadBytes {
        range,
        partial,
        open_ended,
    } = bytes;
    let peer = match audience {
        Audience::Device(id) => Some(DownloadPeer::Device(Cow::Borrowed(id))),
        _ => socket
            .plain()
            .and_then(|tcp| tcp.peer_addr().ok())
            .map(|addr| DownloadPeer::Address(addr.ip())),
    };
    let resume = open_ended
        && range.start != 0
        && (job.is_some()
            || peer
                .as_ref()
                .is_some_and(|peer| item.can_resume(peer, range.start)));
    // A media/range probe is not a completed download unless it resumes an interrupted one.
    let attachment = !partial || resume;
    let mut completion = Completion {
        file: &item,
        peer: peer.filter(|_| attachment && job.is_none()),
        offset: range.start,
        finished: false,
    };
    let start = range.start;
    let mut progress = Download::new(session);
    stream::download(socket, item.clone(), range, |name, size, bytes| {
        completion.offset = start + bytes;
        progress.progress(name, size, bytes);
    })
    .await?;
    if attachment {
        timed(socket.flush()).await?;
        completion.finished = true;
        drop(completion);
        drop(progress);
        let receipt = job.map(|(device, job)| format!("{}:{device}:{job}", item.id));
        session.sent(&item.info, receipt).await;
    }
    Ok(())
}

struct Completion<'a> {
    file: &'a SharedFile,
    peer: Option<DownloadPeer<'a>>,
    offset: u64,
    finished: bool,
}

impl Drop for Completion<'_> {
    fn drop(&mut self) {
        if let Some(peer) = &self.peer {
            self.file.download_ended(peer, self.offset, self.finished);
        }
    }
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

pub(super) fn snapshot(session: &Session, audience: Audience<'_>, handoff: bool) -> Vec<u8> {
    #[derive(serde::Serialize)]
    struct State<T> {
        #[serde(flatten)]
        state: T,
        #[serde(rename = "directHandoff", skip_serializing_if = "Option::is_none")]
        handoff: Option<bool>,
    }
    let state = session.state();
    serde_json::to_vec(&State {
        state: state.snapshot(audience),
        handoff: (handoff && matches!(audience, Audience::Device(_))).then_some(true),
    })
    .unwrap()
}

pub(super) async fn events(
    client: &mut Client<impl Transport>,
    session: &Session,
    audience: Audience<'_>,
) -> io::Result<()> {
    let _phone = (audience == Audience::Browser).then(|| session.connect());
    let mut changes = session.subscribe();
    let head = format!(
        "HTTP/1.1 200 OK\r\n{HEADERS}Content-Type: text/event-stream\r\nConnection: close\r\n\r\n"
    );
    timed(client.get_mut().write_all(head.as_bytes())).await?;
    let mut previous_revision = None;
    changes.mark_changed();
    loop {
        tokio::select! {
            _ = client.fill_buf() => return Ok(()),
            _ = changes.changed() => {
                let state = {
                    let state = changes.borrow_and_update();
                    let revision = state.feed_revision(audience);
                    if audience != Audience::Desktop && previous_revision == Some(revision) {
                        continue;
                    }
                    previous_revision = Some(revision);
                    serde_json::to_vec(&state.snapshot(audience))?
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
