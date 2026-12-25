mod history;
mod messages;

pub use messages::MAX_TEXT;
use messages::Message;

use crate::domain::{Audience, FileInfo, Peer, SharedFile, UploadName, lower_hex};
use crate::infrastructure::{private, storage, stream};
use history::{Direction, Entry, History};
use serde::{Serialize, Serializer};
use std::collections::VecDeque;
use std::io;
use std::net::SocketAddrV4;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::TempPath;
use tokio::io::AsyncRead;
use tokio::sync::{Notify, watch};

pub struct DesktopActions {
    pub choose: fn(Option<String>),
    pub read_clipboard: fn() -> tokio::sync::oneshot::Receiver<Option<String>>,
}

pub trait ClipboardAccess: Send + Sync {
    fn clipboard_allowed(&self, id: &str) -> bool;
    #[cfg(any(target_os = "macos", test))]
    fn toggle_clipboard(&self, id: &str) -> io::Result<()>;
}

#[derive(Default)]
pub struct State {
    sent: VecDeque<Arc<SharedFile>>,
    public_revision: u64,
    messages: VecDeque<Message>,
    devices: Vec<Device>,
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
pub struct Device {
    id: String,
    name: String,
    #[serde(skip)]
    revision: u64,
}

struct Visible<I>(I);

impl<I> Serialize for Visible<I>
where
    I: Iterator + Clone,
    I::Item: Serialize,
{
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.clone())
    }
}

#[derive(Serialize)]
struct Snapshot<'a, F: Serialize, M: Serialize> {
    files: F,
    messages: M,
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
    pub fn feed_revision(&self, audience: Audience<'_>) -> (u64, u64) {
        (
            self.public_revision,
            match audience {
                Audience::Device(id) => self.device(id).map_or(0, |device| device.revision),
                _ => 0,
            },
        )
    }

    pub fn devices(&self) -> &[Device] {
        &self.devices
    }

    pub fn device_name(&self, id: &str) -> Option<&str> {
        self.device(id).map(|device| device.name.as_str())
    }

    fn device(&self, id: &str) -> Option<&Device> {
        self.devices.iter().find(|device| device.id == id)
    }

    fn touch(&mut self, target: Option<&str>) {
        if let Some(id) = target {
            if let Some(device) = self.devices.iter_mut().find(|device| device.id == id) {
                device.revision += 1;
            }
        } else {
            self.public_revision += 1;
        }
    }

    fn validate_target(&self, target: Option<&str>) -> io::Result<()> {
        if target.is_some_and(|id| !lower_hex(id, 32)) {
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid device ID",
            ))
        } else if target.is_some_and(|id| self.device(id).is_none()) {
            Err(io::Error::new(
                io::ErrorKind::NotFound,
                "Paired device not found",
            ))
        } else {
            Ok(())
        }
    }

    pub fn received_count(&self) -> u64 {
        self.received.len() as u64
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

    pub fn snapshot<'a>(&'a self, audience: Audience<'a>) -> impl Serialize + 'a {
        let desktop = audience == Audience::Desktop;
        Snapshot {
            files: Visible(
                self.sent
                    .iter()
                    .filter(move |file| audience.sees(file.target.as_deref())),
            ),
            messages: Visible(
                self.messages
                    .iter()
                    .filter(move |msg| msg.visible_to(audience)),
            ),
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
    history: Arc<History>,
}

impl Session {
    pub fn open() -> Self {
        let history = match private::support_directory() {
            Ok(dir) => History::Disk(dir),
            Err(err) => {
                eprintln!("Transfer history is not persistent: {err}");
                History::default()
            }
        };
        Self {
            history: Arc::new(history),
            ..Self::default()
        }
    }

    pub async fn history(&self) -> io::Result<VecDeque<Entry>> {
        self.history.list().await
    }

    pub async fn sent(&self, info: &FileInfo, job: Option<String>) {
        self.history.record(info, Direction::Sent, job).await;
    }

    pub fn devices(&self) -> Vec<(String, String)> {
        self.state
            .borrow()
            .devices
            .iter()
            .map(|device| (device.id.clone(), device.name.clone()))
            .collect()
    }

    pub fn register_device(&self, id: String, name: String) {
        self.state.send_if_modified(|state| {
            if let Some(device) = state.devices.iter_mut().find(|device| device.id == id) {
                if device.name == name {
                    return false;
                }
                device.name = name;
            } else {
                state.devices.push(Device {
                    id,
                    name,
                    revision: 0,
                });
            }
            true
        });
    }

    pub fn forget_devices(&self) {
        self.state.send_modify(|state| {
            state.devices.clear();
            state.sent.retain(|file| file.target.is_none());
            state.messages.retain(|msg| msg.target.is_none());
        });
    }

    pub fn validate_target(&self, target: Option<&str>) -> io::Result<()> {
        self.state.borrow().validate_target(target)
    }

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

    pub async fn finish_receive(
        &self,
        temp: TempPath,
        name: UploadName,
        size: u64,
    ) -> io::Result<Arc<FileInfo>> {
        let name = storage::publish(temp, name, storage::Collision::KeepBoth).await?;
        let info = Arc::new(FileInfo { name, size });
        self.history.record(&info, Direction::Received, None).await;
        self.state.send_modify(|state| {
            state.received.push_front(info.clone());
        });
        Ok(info)
    }

    pub fn share_to(&self, paths: Vec<PathBuf>, target: Option<String>) -> io::Result<()> {
        self.validate_target(target.as_deref())?;
        if paths.is_empty() {
            return Ok(());
        }
        let files = paths
            .into_iter()
            .map(|path| {
                let mut file = storage::open(path)?;
                file.target = target.clone();
                Ok(Arc::new(file))
            })
            .collect::<io::Result<Vec<_>>>()?;
        self.publish(files, target.as_deref())
    }

    // Validation and mutation must see the same set of paired devices.
    fn try_update(&self, update: impl FnOnce(&mut State) -> io::Result<()>) -> io::Result<()> {
        let mut result = Ok(());
        self.state.send_if_modified(|state| {
            result = update(state);
            result.is_ok()
        });
        result
    }

    fn publish(
        &self,
        files: impl IntoIterator<Item = Arc<SharedFile>>,
        target: Option<&str>,
    ) -> io::Result<()> {
        self.try_update(|state| {
            state.validate_target(target)?;
            state.touch(target);
            for file in files {
                state.sent.push_front(file);
            }
            Ok(())
        })
    }

    pub async fn upload(
        self: &Arc<Self>,
        reader: &mut (impl AsyncRead + Unpin),
        peer: Peer,
        name: UploadName,
        size: u64,
        target: Option<String>,
    ) -> io::Result<Upload> {
        let (mut file, temp) = storage::create(peer).await?;
        stream::receive(reader, &mut file, size).await?;
        if let Some(temp) = temp {
            let session = self.clone();
            return tokio::spawn(async move {
                session
                    .finish_receive(temp, name, size)
                    .await
                    .map(Upload::Received)
            })
            .await?;
        }
        let info = FileInfo {
            name: name.into_string(),
            size,
        };
        let mut file = SharedFile::new(info, file.into_std().await, None);
        file.target = target;
        let file = Arc::new(file);
        self.publish([file.clone()], file.target.as_deref())?;
        Ok(Upload::Shared(file))
    }

    pub fn find(&self, id: &str, audience: Audience<'_>) -> Option<Arc<SharedFile>> {
        self.state
            .borrow()
            .sent
            .iter()
            .find(|item| item.id == id && audience.sees(item.target.as_deref()))
            .cloned()
    }

    pub fn revoke(&self, id: &str) {
        self.state.send_if_modified(|state| {
            let Some(index) = state.sent.iter().position(|file| file.id == id) else {
                return false;
            };
            let file = state.sent.remove(index).unwrap();
            state.touch(file.target.as_deref());
            true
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
