use super::request::{BAD_REQUEST, Request, Upload, probe_size, read_head};
use super::response::{self, JSON, empty, reject, reply};
use super::{Client, Endpoint, Identity, Services};
use crate::domain::Peer::{Desktop, Phone};
use crate::domain::lower_hex;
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
    Empty,
    Sent,
    Close,
    Reject(&'static str),
}
use Response::*;

fn json_response(value: &impl Serialize) -> io::Result<Response> {
    Ok(Json(serde_json::to_vec(value)?))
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
            let _activity;
            let response = match identity {
                None => self.route(client, &req, None).await?,
                Some(id) if req.method == "POST" && req.path == "pair" => pair(id, &req)?,
                Some(id) => {
                    let Some(token) = req
                        .header("Authorization")
                        .and_then(|h| h.strip_prefix("Bearer "))
                        .filter(|token| id.trusted(token))
                    else {
                        return reject(client, "401 Unauthorized").await;
                    };
                    connected.get_or_insert_with(|| self.services.session.connect());
                    _activity = self.services.direct.activity(token);
                    self.route(client, &req, Some(token)).await?
                }
            };
            match response {
                Json(data) => reply(client, JSON, &data).await?,
                Empty => empty(client).await?,
                Sent => (),
                Close => return Ok(()),
                Reject(status) => return reject(client, status).await,
            }
            if identity.is_some() {
                timed(client.get_mut().flush()).await?;
            }
            if req.close {
                break;
            }
        }
        Ok(())
    }

    async fn route(
        &self,
        client: &mut Client<impl Transport>,
        req: &Request<'_>,
        token: Option<&str>,
    ) -> io::Result<Response> {
        let session = &self.services.session;
        match (req.method, req.path) {
            ("GET", "state") => return Ok(Json(response::snapshot(session, self.peer))),
            ("GET", "events") => {
                response::events(client, session, self.peer).await?;
                return Ok(Close);
            }
            ("GET", path) => {
                if let Some(id) = path.strip_prefix("files/") {
                    let Some(item) = session.find(id) else {
                        return Ok(Reject(NOT_FOUND));
                    };
                    response::download(client, session, item, req).await?;
                    return Ok(Sent);
                }
                if token.is_none()
                    && let Some((kind, data)) = response::asset(path)
                {
                    reply(client, kind, data).await?;
                    return Ok(Sent);
                }
            }
            ("POST", "upload") => return self.upload(client, req, token).await,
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
            ("POST", "direct" | "restore", Some(owner)) => {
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
        if req.expects_continue() {
            response::send_continue(client).await?;
        }
        let session = &self.services.session;
        match upload {
            Upload::File { name, size } => upload_response(
                session
                    .upload(client, self.peer, name, size)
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
        Err(e) => {
            eprintln!("Could not receive file: {e}");
            Ok(Reject(SERVER_ERROR))
        }
    }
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
                    "url": url, "qr": url.as_deref().map(crate::qr::svg), "native": self.choose.is_some()
                }))
            }
            ("POST", "android") => self.invite_android(),
            ("DELETE", "android") => self.forget_android().await,
            ("DELETE", path) => {
                let Some(id) = path.strip_prefix("files/") else {
                    return Ok(Reject(NOT_FOUND));
                };
                self.session.revoke(id);
                Ok(Empty)
            }
            ("POST", "choose") => {
                let Some(choose) = self.choose else {
                    return Ok(Reject(NOT_FOUND));
                };
                choose();
                Ok(Empty)
            }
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

fn pair(identity: &Identity, req: &Request<'_>) -> io::Result<Response> {
    let Some(code) = req.header("X-Pair-Code") else {
        return Ok(Reject(BAD_REQUEST));
    };
    match identity.pair(code) {
        Ok(Some(token)) => json_response(&json!({"token": token})),
        Ok(None) => Ok(Reject("403 Forbidden")),
        Err(_) => Ok(Reject(SERVER_ERROR)),
    }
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
