use crate::application::Session;
use crate::domain::{Peer, UploadName};
use crate::infrastructure::{storage, stream};
use serde::Serialize;
use std::collections::HashMap;
use std::io::{self, SeekFrom};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempPath;
use tokio::io::{AsyncRead, AsyncSeekExt};
use tokio::sync::Mutex as AsyncMutex;

#[derive(Clone, Copy, Default, Serialize)]
pub struct Status {
    offset: u64,
    complete: bool,
}

pub struct Chunk {
    pub name: UploadName,
    pub offset: u64,
    pub length: u64,
    pub total: u64,
}

struct Part {
    name: UploadName,
    size: u64,
    file: tokio::fs::File,
    temp: TempPath,
}

#[derive(Default)]
struct Entry {
    part: Option<Part>,
    status: Status,
}

struct Slot {
    owner: String,
    touched: Instant,
    entry: Arc<AsyncMutex<Entry>>,
}

#[derive(Default)]
pub struct Uploads {
    slots: Mutex<HashMap<String, Slot>>,
    #[cfg(test)]
    directory: Option<std::path::PathBuf>,
}

impl Uploads {
    #[cfg(test)]
    pub(crate) fn isolated(directory: std::path::PathBuf) -> Self {
        Self {
            directory: Some(directory),
            ..Self::default()
        }
    }

    pub fn clear(&self) {
        self.slots.lock().unwrap().clear();
    }

    pub async fn status(&self, owner: &str, id: &str) -> Status {
        let entry = self
            .slots
            .lock()
            .unwrap()
            .get(id)
            .filter(|slot| slot.owner == owner)
            .map(|slot| slot.entry.clone());
        match entry {
            Some(entry) => entry.lock().await.status,
            None => Status::default(),
        }
    }

    fn slot(&self, owner: &str, id: &str, offset: u64) -> Option<Arc<AsyncMutex<Entry>>> {
        let mut slots = self.slots.lock().unwrap();
        let now = Instant::now();
        if let Some(slot) = slots.get_mut(id) {
            if slot.owner != owner {
                return None;
            }
            slot.touched = now;
            return Some(slot.entry.clone());
        }
        if offset != 0 {
            return None;
        }
        slots.retain(|_, slot| {
            Arc::strong_count(&slot.entry) > 1
                || now.duration_since(slot.touched) < Duration::from_secs(3600)
        });
        if slots.len() >= 1024 {
            let oldest = slots
                .iter()
                .filter(|(_, s)| s.entry.try_lock().is_ok_and(|e| e.status.complete))
                .min_by_key(|(_, s)| s.touched)?
                .0
                .clone();
            slots.remove(&oldest);
        }
        let entry = Arc::new(AsyncMutex::new(Entry::default()));
        slots.insert(
            id.into(),
            Slot {
                owner: owner.into(),
                touched: now,
                entry: entry.clone(),
            },
        );
        Some(entry)
    }

    pub async fn receive(
        &self,
        reader: &mut (impl AsyncRead + Unpin),
        session: &Arc<Session>,
        owner: &str,
        id: &str,
        chunk: Chunk,
    ) -> io::Result<Option<Status>> {
        let Some(slot) = self.slot(owner, id, chunk.offset) else {
            return Ok(None);
        };
        let mut entry = slot.lock_owned().await;
        if entry.status.complete || entry.status.offset != chunk.offset {
            return Ok(None);
        }
        if let Some(part) = &entry.part {
            if part.name != chunk.name || part.size != chunk.total {
                return Ok(None);
            }
        } else {
            let (file, temp) = self.stage().await?;
            entry.part = Some(Part {
                name: chunk.name,
                size: chunk.total,
                file,
                temp,
            });
        }
        // Only a fully flushed chunk advances the offset. Retry overwrites an interrupted tail.
        let part = entry.part.as_mut().unwrap();
        part.file.seek(SeekFrom::Start(chunk.offset)).await?;
        stream::receive(reader, &mut part.file, chunk.length).await?;
        let offset = chunk.offset + chunk.length;
        if offset != chunk.total {
            entry.status.offset = offset;
            return Ok(Some(entry.status));
        }
        // Finish publication even if the transport disappears before the acknowledgement.
        let session = session.clone();
        tokio::spawn(async move {
            let part = entry.part.take().unwrap();
            entry.status = Status::default();
            session.finish_receive(part.temp, part.name, offset).await?;
            entry.status = Status {
                offset,
                complete: true,
            };
            Ok(Some(entry.status))
        })
        .await?
    }

    async fn stage(&self) -> io::Result<(tokio::fs::File, TempPath)> {
        #[cfg(test)]
        if let Some(directory) = &self.directory {
            let (file, path) = storage::stage_in(directory)?;
            return Ok((tokio::fs::File::from_std(file), path));
        }
        let (file, temp) = storage::create(Peer::Phone).await?;
        Ok((file, temp.unwrap()))
    }
}
