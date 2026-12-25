use super::request::{BAD_REQUEST, Request, Upload, probe_size, read_head};
use super::response::{self, JSON, empty, reject, reply};
use super::{Client, Endpoint, Identity, Services};
use crate::application::{ClipboardAccess, Device, Session};
use crate::domain::Peer::{Desktop, Phone};
use crate::domain::{Audience, lower_hex};
use crate::infrastructure::stream::{Transport, timed};
use crate::infrastructure::system;
use serde::Serialize;
use serde_json::json;
use std::io;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SERVER_ERROR: &str = "500 Internal Server Error";
const NOT_FOUND: &str = "404 Not Found";
const CONFLICT: &str = "409 Conflict";

// Streaming handlers write their own headers and body directly to the socket.
enum Response {
    Json(Vec<u8>),
    Clipboard(String),
    Empty,
    Sent,
    Close,
    Reject(&'static str),
}
use Response::*;

fn json_response(value: &impl Serialize) -> io::Result<Response> {
    Ok(Json(serde_json::to_vec(value)?))
}

impl Response {
    async fn write(self, client: &mut Client<impl Transport>) -> io::Result<bool> {
        match self {
            Json(data) => reply(client, JSON, &data).await?,
            Clipboard(text) => reply(client, "text/plain; charset=utf-8", text.as_bytes()).await?,
            Empty => empty(client).await?,
            Sent => (),
            Close => return Ok(false),
            Reject(status) => {
                reject(client, status).await?;
                return Ok(false);
            }
        }
        Ok(true)
    }
}

impl Endpoint {
    pub(super) async fn connection(
        &self,
        client: &mut Client<impl Transport>,
        identity: Option<&Identity>,
    ) -> io::Result<()> {
        let prefix = if identity.is_some() {
            "/"
        } else {
            &self.prefix
        };
        let mut head = Vec::with_capacity(1024);
        let mut connected = None;
        while timed(read_head(client, &mut head)).await? {
            let mut headers = [httparse::EMPTY_HEADER; 64];
            let req = match Request::parse(&head, &mut headers, &self.host, prefix) {
                Ok(req) => req,
                Err(status) => return reject(client, status).await,
            };
            let response = match identity {
                None => self.route(client, &req, None).await?,
                Some(id) if req.method == "POST" && req.path == "pair" => pair(id, &req)?,
                Some(id) => {
                    self.paired_request(client, &req, id, &mut connected)
                        .await?
                }
            };
            let keep_alive = response.write(client).await?;
            if identity.is_some() {
                timed(client.get_mut().flush()).await?;
            }
            if req.close || !keep_alive {
                break;
            }
        }
        Ok(())
    }

    async fn paired_request<'a>(
        &'a self,
        client: &mut Client<impl Transport>,
        req: &Request<'_>,
        identity: &Identity,
        connected: &mut Option<crate::application::Phone<'a>>,
    ) -> io::Result<Response> {
        let (token, device) = match authenticate(identity, req) {
            Ok(pair) => pair,
            Err(status) => return Ok(Reject(status)),
        };
        connected.get_or_insert_with(|| self.services.session.connect());
        let _activity = self.services.direct.activity(token);
        match req.path {
            "clipboard" if req.method == "POST" => {
                return Ok(self.services.clipboard(identity, &device).await);
            }
            path if path.starts_with("sync/") => super::sync::handle(client, req, device).await?,
            path if path.starts_with("photos/") => {
                super::photos::handle(client, req, device).await?
            }
            path if path.starts_with("drive/") => super::drive::handle(client, req).await?,
            _ => return self.route(client, req, Some((token, &device))).await,
        }
        Ok(Close)
    }

    async fn route(
        &self,
        client: &mut Client<impl Transport>,
        req: &Request<'_>,
        paired: Option<(&str, &str)>,
    ) -> io::Result<Response> {
        let session = &self.services.session;
        let audience = match (self.peer, paired) {
            (Desktop, _) => Audience::Desktop,
            (Phone, Some((_, id))) => Audience::Device(id),
            (Phone, None) => Audience::Browser,
        };
        let token = paired.map(|(token, _)| token);
        match (req.method, req.path) {
            ("GET", "state") => {
                let handoff = cfg!(target_os = "macos") && self.services.native.is_some();
                return Ok(Json(response::snapshot(session, audience, handoff)));
            }
            ("GET", "events") => {
                response::events(client, session, audience).await?;
                return Ok(Close);
            }
            ("GET", path) => {
                if let Some((kind @ ("files" | "preview"), id)) = path.split_once('/') {
                    let Some(item) = session.find(id, audience) else {
                        return Ok(Reject(NOT_FOUND));
                    };
                    let open =
                        response::download(client, session, item, req, audience, kind == "preview")
                            .await?;
                    return Ok(if open { Sent } else { Close });
                }
                if token.is_none()
                    && let Some((kind, data)) = response::asset(path)
                {
                    reply(client, kind, data).await?;
                    return Ok(Sent);
                }
            }
            ("POST", "upload") => return self.upload(client, req, token).await,
            ("POST", "text") => return receive_text(client, req, session, audience).await,
            _ => (),
        }
        match self.peer {
            Desktop => self.services.desktop_request(client, req).await,
            Phone => self.phone_request(client, req, token).await,
        }
    }

    async fn phone_request(
        &self,
        client: &mut Client<impl Transport>,
        req: &Request<'_>,
        token: Option<&str>,
    ) -> io::Result<Response> {
        let services = &self.services;
        match (req.method, req.path, token) {
            ("POST", "direct" | "direct/prepare" | "direct/lease" | "restore", Some(owner)) => {
                services.direct.handle(client, services, req, owner).await?;
                Ok(Close)
            }
            ("GET", path, token) => match (path.split_once('/'), token) {
                (Some(("uploads", id)), Some(owner)) => {
                    if !lower_hex(id, 32) {
                        return Ok(Reject(BAD_REQUEST));
                    }
                    json_response(&services.uploads.status(owner, id).await)
                }
                (Some(("speed", value)), _) => {
                    let Some(size) = probe_size(value) else {
                        return Ok(Reject(BAD_REQUEST));
                    };
                    response::speed(client, size as usize).await?;
                    Ok(Sent)
                }
                _ => Ok(Reject(NOT_FOUND)),
            },
            ("POST", "speed", _) => receive_probe(client, req).await,
            _ => Ok(Reject(NOT_FOUND)),
        }
    }

    async fn upload(
        &self,
        client: &mut Client<impl Transport>,
        req: &Request<'_>,
        token: Option<&str>,
    ) -> io::Result<Response> {
        let Some(upload) = req.upload(token) else {
            return Ok(Reject(BAD_REQUEST));
        };
        let session = &self.services.session;
        let target = match target(req, session, self.peer == Desktop) {
            Ok(target) => target,
            Err(status) => return Ok(Reject(status)),
        };
        if req.expects_continue() {
            response::send_continue(client).await?;
        }
        match upload {
            Upload::File { name, size } => upload_response(
                session
                    .upload(client, self.peer, name, size, target)
                    .await
                    .map(Some),
            ),
            Upload::Part { owner, id, chunk } => {
                let uploads = &self.services.uploads;
                upload_response(uploads.receive(client, session, owner, id, chunk).await)
            }
        }
    }
}

fn upload_response<T: Serialize>(result: io::Result<Option<T>>) -> io::Result<Response> {
    match result {
        Ok(Some(value)) => json_response(&value),
        Ok(None) => Ok(Reject(CONFLICT)),
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(Reject(BAD_REQUEST)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Reject(NOT_FOUND)),
        Err(e) => {
            eprintln!("Could not receive file: {e}");
            Ok(Reject(SERVER_ERROR))
        }
    }
}

#[derive(Serialize)]
struct Devices<'a> {
    devices: &'a [Device],
}

#[derive(Serialize)]
struct History<T> {
    history: T,
}

impl Services {
    async fn desktop_request(
        &self,
        client: &mut Client<impl Transport>,
        req: &Request<'_>,
    ) -> io::Result<Response> {
        match (req.method, req.path) {
            ("GET", "pair") => {
                let url = self.session.state().phone_url().map(str::to_owned);
                json_response(&json!({
                    "url": url, "qr": url.as_deref().map(crate::qr::svg), "native": self.native.is_some()
                }))
            }
            ("GET", "devices") => json_response(&Devices {
                devices: self.session.state().devices(),
            }),
            ("GET", "history") => match self.session.history().await {
                Ok(history) => json_response(&History { history }),
                Err(_) => Ok(Reject(SERVER_ERROR)),
            },
            ("POST", "android") => self.invite_android(),
            ("DELETE", "android") => self.forget_android().await,
            ("DELETE", path) => match path.split_once('/') {
                Some(("files", id)) if lower_hex(id, 32) => {
                    self.session.revoke(id);
                    Ok(Empty)
                }
                Some(("text", id)) if lower_hex(id, 32) => {
                    self.session.delete_text(id);
                    Ok(Empty)
                }
                _ => Ok(Reject(NOT_FOUND)),
            },
            ("POST", "choose") => self.choose_files(req),
            ("POST", "folder") => Ok(if system::open_inbox().await? {
                Empty
            } else {
                Reject(SERVER_ERROR)
            }),
            ("POST", "stop") => {
                empty(client).await?;
                self.session.stop();
                Ok(Close)
            }
            _ => Ok(Reject(NOT_FOUND)),
        }
    }

    fn choose_files(&self, req: &Request<'_>) -> io::Result<Response> {
        let Some(native) = &self.native else {
            return Ok(Reject(NOT_FOUND));
        };
        let target = match target(req, &self.session, true) {
            Ok(target) => target,
            Err(status) => return Ok(Reject(status)),
        };
        (native.choose)(target);
        Ok(Empty)
    }

    async fn clipboard(&self, access: &dyn ClipboardAccess, device: &str) -> Response {
        if !access.clipboard_allowed(device) {
            return Reject("403 Forbidden");
        }
        let Some(native) = &self.native else {
            return Reject("422 Unprocessable Content");
        };
        // Permission may change while the request waits on the main thread.
        match (native.read_clipboard)().await {
            Ok(Some(text)) if access.clipboard_allowed(device) => Clipboard(text),
            Ok(Some(_)) => Reject("403 Forbidden"),
            _ => Reject("422 Unprocessable Content"),
        }
    }

    fn invite_android(&self) -> io::Result<Response> {
        let Some(identity) = &self.identity else {
            return Ok(Reject("503 Service Unavailable"));
        };
        let uri = self
            .session
            .state()
            .phone_addr()
            .map(|addr| identity.invite(addr));
        let Some(uri) = uri else {
            return Ok(Reject(CONFLICT));
        };
        json_response(&json!({"qr": crate::qr::svg(&uri)}))
    }

    async fn forget_android(&self) -> io::Result<Response> {
        if let Some(identity) = &self.identity {
            if identity.forget().is_err() {
                return Ok(Reject(SERVER_ERROR));
            }
            self.revoked.send_replace(());
            self.uploads.clear();
            if let Err(e) = self.direct.restore().await {
                eprintln!("Could not restore Wi-Fi: {e}");
            }
        }
        Ok(Empty)
    }
}

fn authenticate<'a>(
    identity: &Identity,
    req: &'a Request<'_>,
) -> Result<(&'a str, String), &'static str> {
    const UNAUTHORIZED: &str = "401 Unauthorized";
    let token = req
        .header("Authorization")
        .and_then(|value| value.strip_prefix("Bearer "))
        .ok_or(UNAUTHORIZED)?;
    let name = match (req.method, req.path) {
        ("GET", "state") => req.device_name()?,
        _ => None,
    };
    let device = identity
        .authenticate(token, name)
        .map_err(|_| SERVER_ERROR)?
        .ok_or(UNAUTHORIZED)?;
    Ok((token, device))
}

fn pair(identity: &Identity, req: &Request<'_>) -> io::Result<Response> {
    let Some(code) = req.header("X-Pair-Code") else {
        return Ok(Reject(BAD_REQUEST));
    };
    let name = match req.device_name() {
        Ok(name) => name,
        Err(status) => return Ok(Reject(status)),
    };
    match identity.pair(code, name) {
        Ok(Some(token)) => json_response(&json!({"token": token})),
        Ok(None) => Ok(Reject("403 Forbidden")),
        Err(_) => Ok(Reject(SERVER_ERROR)),
    }
}

fn target(
    req: &Request<'_>,
    session: &Session,
    desktop: bool,
) -> Result<Option<String>, &'static str> {
    let value = req.header("X-Target");
    if value.is_some() && !desktop {
        return Err("403 Forbidden");
    }
    session.validate_target(value).map_err(transfer_error)?;
    Ok(value.map(str::to_owned))
}

fn transfer_error(err: io::Error) -> &'static str {
    match err.kind() {
        io::ErrorKind::InvalidInput => BAD_REQUEST,
        io::ErrorKind::NotFound => NOT_FOUND,
        _ => SERVER_ERROR,
    }
}

async fn receive_text(
    client: &mut Client<impl Transport>,
    req: &Request<'_>,
    session: &Session,
    audience: Audience<'_>,
) -> io::Result<Response> {
    let Some(length) = req.text_length() else {
        return Ok(Reject(BAD_REQUEST));
    };
    let target = match target(req, session, audience == Audience::Desktop) {
        Ok(target) => target,
        Err(status) => return Ok(Reject(status)),
    };
    if req.expects_continue() {
        response::send_continue(client).await?;
    }
    let mut body = vec![0; length];
    if let Err(err) = timed(client.read_exact(&mut body)).await {
        return if err.kind() == io::ErrorKind::UnexpectedEof {
            Ok(Reject(BAD_REQUEST))
        } else {
            Err(err)
        };
    }
    let Ok(text) = String::from_utf8(body) else {
        return Ok(Reject(BAD_REQUEST));
    };
    Ok(match session.add_message(text, target, audience) {
        Ok(()) => Empty,
        Err(err) => Reject(transfer_error(err)),
    })
}

async fn receive_probe(
    client: &mut Client<impl Transport>,
    req: &Request<'_>,
) -> io::Result<Response> {
    let Some(size) = req.header("Content-Length").and_then(probe_size) else {
        return Ok(Reject(BAD_REQUEST));
    };
    if req.expects_continue() {
        response::send_continue(client).await?;
    }
    let received = timed(tokio::io::copy(
        &mut client.take(size),
        &mut tokio::io::sink(),
    ))
    .await?;
    Ok(if received == size {
        Empty
    } else {
        Reject(BAD_REQUEST)
    })
}
