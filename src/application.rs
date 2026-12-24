use crate::domain::{FileInfo, Peer, SharedFile, UploadName};
use crate::infrastructure::{storage, stream};
use serde::Serialize;
use std::collections::VecDeque;
use std::io;
use std::net::SocketAddrV4;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::AsyncRead;
use tokio::sync::{Notify, watch};

#[derive(Default)]
pub struct State {
    sent: VecDeque<Arc<SharedFile>>,
    files_revision: u64,
    received: VecDeque<Arc<FileInfo>>,
    phones: usize,
    network: u64,
    phone: Option<(SocketAddrV4, String)>,
    transfers: Vec<Transfer>,
}

#[derive(Serialize)]
struct Transfer {
    #[serde(skip)]
    id: usize,
    name: String,
    size: u64,
    bytes: u64,
    seconds: f64,
}

#[derive(Serialize)]
pub struct Snapshot<'a> {
    files: &'a VecDeque<Arc<SharedFile>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    received: Option<&'a VecDeque<Arc<FileInfo>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    connected: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    network: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    online: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    transfers: Option<&'a [Transfer]>,
}

impl State {
    pub fn files_revision(&self) -> u64 {
        self.files_revision
    }

    pub fn phone_url(&self) -> Option<&str> {
        self.phone.as_ref().map(|(_, url)| url.as_str())
    }

    pub fn phone_addr(&self) -> Option<SocketAddrV4> {
        self.phone.as_ref().map(|&(addr, _)| addr)
    }

    pub fn connected(&self) -> bool {
        self.phones > 0
    }

    pub fn snapshot(&self, peer: Peer) -> Snapshot<'_> {
        let desktop = peer == Peer::Desktop;
        Snapshot {
            files: &self.sent,
            received: desktop.then_some(&self.received),
            connected: desktop.then_some(self.connected()),
            network: desktop.then_some(self.network),
            online: desktop.then_some(self.phone.is_some()),
            transfers: (desktop && !self.transfers.is_empty()).then_some(&self.transfers),
        }
    }
}

#[derive(Serialize)]
#[serde(untagged)]
pub enum Upload {
    Shared(Arc<SharedFile>),
    Received(Arc<FileInfo>),
}

#[derive(Default)]
pub struct Session {
    state: watch::Sender<State>,
    stop: Notify,
}

impl Session {
    pub fn set_phone(&self, phone: Option<(SocketAddrV4, String)>) {
        self.state.send_if_modified(|state| {
            if state.phone == phone {
                return false;
            }
            state.phone = phone;
            state.network += 1;
            true
        });
    }

    pub fn received(&self, info: Arc<FileInfo>) {
        self.state
            .send_modify(|state| state.received.push_front(info));
    }

    pub fn share(&self, paths: Vec<PathBuf>) -> io::Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let files = paths
            .into_iter()
            .map(storage::open)
            .collect::<io::Result<Vec<_>>>()?;
        self.state.send_modify(|state| {
            state.files_revision += 1;
            for file in files {
                state.sent.push_front(Arc::new(file));
            }
        });
        Ok(())
    }

    pub async fn upload(
        &self,
        reader: &mut (impl AsyncRead + Unpin),
        peer: Peer,
        name: UploadName,
        size: u64,
    ) -> io::Result<Upload> {
        let (mut file, temp) = storage::create(peer).await?;
        stream::receive(reader, &mut file, size).await?;
        let item = if let Some(temp) = temp {
            let name = storage::publish(temp, name).await?;
            Upload::Received(Arc::new(FileInfo { name, size }))
        } else {
            let info = FileInfo {
                name: name.into_string(),
                size,
            };
            Upload::Shared(Arc::new(SharedFile::new(info, file.into_std().await, None)))
        };
        match &item {
            Upload::Shared(file) => self.state.send_modify(|state| {
                state.files_revision += 1;
                state.sent.push_front(file.clone());
            }),
            Upload::Received(info) => self.received(info.clone()),
        }
        Ok(item)
    }

    pub fn find(&self, id: &str) -> Option<Arc<SharedFile>> {
        self.state
            .borrow()
            .sent
            .iter()
            .find(|item| item.id == id)
            .cloned()
    }

    pub fn revoke(&self, id: &str) {
        self.state.send_modify(|state| {
            state.sent.retain(|item| item.id != id);
            state.files_revision += 1;
        });
    }

    pub fn state(&self) -> watch::Ref<'_, State> {
        self.state.borrow()
    }

    pub fn subscribe(&self) -> watch::Receiver<State> {
        self.state.subscribe()
    }

    pub fn connect(&self) -> Phone<'_> {
        self.state.send_modify(|state| state.phones += 1);
        Phone(self)
    }

    pub fn stop(&self) {
        self.stop.notify_one();
    }

    pub async fn stopped(&self) {
        self.stop.notified().await;
    }
}

pub struct Download<'a> {
    session: &'a Session,
    started: Instant,
    last: Duration,
    id: usize,
}

impl<'a> Download<'a> {
    pub fn new(session: &'a Session) -> Self {
        Self {
            session,
            started: Instant::now(),
            last: Duration::ZERO,
            id: 0,
        }
    }

    pub fn progress(&mut self, name: &str, size: u64, bytes: u64) {
        let elapsed = self.started.elapsed();
        if elapsed - self.last < Duration::from_millis(250) {
            return;
        }
        let seconds = elapsed.as_secs_f64();
        self.session.state.send_modify(|state| {
            if self.last.is_zero() {
                self.id = state.transfers.last().map_or(1, |t| t.id + 1);
                state.transfers.push(Transfer {
                    id: self.id,
                    name: name.to_owned(),
                    size,
                    bytes,
                    seconds,
                });
            } else if let Some(t) = state.transfers.iter_mut().find(|t| t.id == self.id) {
                t.bytes = bytes;
                t.seconds = seconds;
            }
        });
        self.last = elapsed;
    }
}

impl Drop for Download<'_> {
    fn drop(&mut self) {
        if self.id != 0 {
            self.session
                .state
                .send_modify(|state| state.transfers.retain(|t| t.id != self.id));
        }
    }
}

pub struct Phone<'a>(&'a Session);

impl Drop for Phone<'_> {
    fn drop(&mut self) {
        self.0.state.send_modify(|state| state.phones -= 1);
    }
}
