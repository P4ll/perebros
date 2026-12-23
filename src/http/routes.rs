use super::request::{Request, read_head};
use super::response::{self, JSON, empty, reject, reply};
use super::{Access::Desktop, Client, Endpoint};
use crate::infrastructure::{stream::timed, system};
use std::io;
use tokio::io::AsyncWriteExt;

impl Endpoint {
    pub(super) async fn connection(&self, client: &mut Client) -> io::Result<()> {
        let session = &self.session;
        let peer = self.access.peer();
        let mut head = Vec::with_capacity(1024);
        while timed(read_head(client, &mut head)).await? {
            let mut headers = [httparse::EMPTY_HEADER; 64];
            let req = match Request::parse(&head, &mut headers, &self.host, self.access.prefix()) {
                Ok(req) => req,
                Err(status) => return reject(client, status).await,
            };
            match (req.method, req.path, &self.access) {
                ("GET", "pair", Desktop { pair, .. }) => reply(client, JSON, pair).await?,
                ("GET", "state", _) => {
                    reply(client, JSON, &response::snapshot(session, peer)).await?
                }
                ("GET", "events", _) => return response::events(client, session, peer).await,
                ("GET", path, _) if path.starts_with("files/") => {
                    let Some(item) = session.find(&path[6..]) else {
                        return reject(client, "404 Not Found").await;
                    };
                    response::download(client, item).await?;
                }
                ("GET", path, _) => {
                    let Some((kind, data)) = response::asset(path) else {
                        return reject(client, "404 Not Found").await;
                    };
                    reply(client, kind, data).await?;
                }
                ("POST", "upload", _) => {
                    let Some((name, size)) = req.upload() else {
                        return reject(client, "400 Bad Request").await;
                    };
                    if req.expects_continue() {
                        timed(client.get_mut().write_all(b"HTTP/1.1 100 Continue\r\n\r\n")).await?;
                    }
                    match session.upload(client, peer, name, size).await {
                        Ok(item) => reply(client, JSON, &serde_json::to_vec(&item)?).await?,
                        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                            return reject(client, "400 Bad Request").await;
                        }
                        Err(e) => {
                            eprintln!("Could not receive file: {e}");
                            return reject(client, "500 Internal Server Error").await;
                        }
                    }
                }
                ("DELETE", path, Desktop { .. }) if path.starts_with("files/") => {
                    session.revoke(&path[6..]);
                    empty(client).await?;
                }
                (
                    "POST",
                    "choose",
                    Desktop {
                        choose: Some(choose),
                        ..
                    },
                ) => {
                    choose();
                    empty(client).await?;
                }
                ("POST", "folder", Desktop { .. }) => {
                    if !system::open_inbox().await? {
                        return reject(client, "500 Internal Server Error").await;
                    }
                    empty(client).await?;
                }
                ("POST", "stop", Desktop { .. }) => {
                    empty(client).await?;
                    session.stop();
                    return Ok(());
                }
                _ => return reject(client, "404 Not Found").await,
            }
            if req.close {
                break;
            }
        }
        Ok(())
    }
}
