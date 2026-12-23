use crate::domain::{FileInfo, Peer, SharedFile, UploadName};
use crate::infrastructure::{storage, stream};
use serde::Serialize;
use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::io::AsyncRead;
use tokio::sync::{Notify, watch};

#[derive(Default)]
pub struct State {
    sent: VecDeque<Arc<SharedFile>>,
    received: VecDeque<Arc<FileInfo>>,
    phones: usize,
}

#[derive(Serialize)]
pub struct Snapshot<'a> {
    files: &'a VecDeque<Arc<SharedFile>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    received: Option<&'a VecDeque<Arc<FileInfo>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    connected: Option<bool>,
}

impl State {
    pub fn snapshot(&self, peer: Peer) -> Snapshot<'_> {
        let desktop = peer == Peer::Desktop;
        Snapshot {
            files: &self.sent,
            received: desktop.then_some(&self.received),
            connected: desktop.then_some(self.phones > 0),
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
    pub fn share(&self, paths: Vec<PathBuf>) -> io::Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let files = paths
            .into_iter()
            .map(storage::open)
            .collect::<io::Result<Vec<_>>>()?;
        self.state.send_modify(|state| {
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
            Upload::Shared(Arc::new(SharedFile::new(info, file.into_std().await)))
        };
        self.state.send_modify(|state| match &item {
            Upload::Shared(file) => state.sent.push_front(file.clone()),
            Upload::Received(info) => state.received.push_front(info.clone()),
        });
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
        self.state
            .send_modify(|state| state.sent.retain(|item| item.id != id));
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

pub struct Phone<'a>(&'a Session);

impl Drop for Phone<'_> {
    fn drop(&mut self) {
        self.0.state.send_modify(|state| state.phones -= 1);
    }
}
