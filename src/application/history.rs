use crate::domain::FileInfo;
use crate::infrastructure::private::{open_private, read_private, write_private};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

const LIMIT: usize = 200;

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Sent,
    Received,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Entry {
    name: String,
    size: u64,
    direction: Direction,
    time: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    download: Option<String>,
}

pub(super) enum History {
    Disk(PathBuf),
    Memory(Mutex<VecDeque<Entry>>),
}

impl Default for History {
    fn default() -> Self {
        Self::Memory(Mutex::default())
    }
}

impl History {
    fn read(&self) -> io::Result<VecDeque<Entry>> {
        let mut entries = match self {
            Self::Disk(dir) => read_private(&dir.join("history.json"))?.unwrap_or_default(),
            Self::Memory(entries) => entries.lock().unwrap().clone(),
        };
        entries.truncate(LIMIT);
        Ok(entries)
    }

    pub(super) async fn list(self: &Arc<Self>) -> io::Result<VecDeque<Entry>> {
        if matches!(**self, Self::Memory(_)) {
            return self.read();
        }
        let history = self.clone();
        tokio::task::spawn_blocking(move || history.read()).await?
    }

    pub(super) async fn record(
        self: &Arc<Self>,
        info: &FileInfo,
        direction: Direction,
        download: Option<String>,
    ) {
        let entry = Entry {
            name: info.name.clone(),
            size: info.size,
            direction,
            download,
            time: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
        };
        let result = match &**self {
            Self::Memory(_) => self.append(entry),
            Self::Disk(_) => {
                let history = self.clone();
                tokio::task::spawn_blocking(move || history.append(entry))
                    .await
                    .unwrap_or_else(|err| Err(err.into()))
            }
        };
        if let Err(err) = result {
            eprintln!("Could not save transfer history: {err}");
        }
    }

    fn append(&self, entry: Entry) -> io::Result<()> {
        let prepend = |entries: &mut VecDeque<Entry>| {
            if entry.download.as_ref().is_some_and(|id| {
                entries
                    .iter()
                    .any(|existing| existing.download.as_ref() == Some(id))
            }) {
                return;
            }
            let index = entries
                .iter()
                .position(|existing| existing.time <= entry.time)
                .unwrap_or(entries.len());
            if index < LIMIT {
                entries.insert(index, entry);
                entries.truncate(LIMIT);
            }
        };
        match self {
            Self::Disk(dir) => {
                let lock = open_private(&dir.join(".history-lock"), true)?;
                lock.lock()?;
                let mut entries = self.read()?;
                prepend(&mut entries);
                write_private(&dir.join("history.json"), &entries)
            }
            Self::Memory(entries) => {
                prepend(&mut entries.lock().unwrap());
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::Session;
    use crate::domain::{Audience, UploadName};
    use std::os::unix::fs::PermissionsExt;

    #[tokio::test]
    async fn history_uses_the_saved_filename_and_omits_text() {
        let dir = tempfile::tempdir().unwrap();
        let session = Session {
            history: Arc::new(History::Disk(dir.path().to_owned())),
            ..Session::default()
        };
        std::fs::write(dir.path().join("file.txt"), b"existing").unwrap();
        let staged = tempfile::NamedTempFile::new_in(dir.path())
            .unwrap()
            .into_temp_path();
        std::fs::write(&staged, b"new").unwrap();
        let name = UploadName::parse("file.txt".into()).unwrap();
        session.finish_receive(staged, name, 3).await.unwrap();
        assert_eq!(
            std::fs::read(dir.path().join("file (1).txt")).unwrap(),
            b"new"
        );
        assert_eq!(
            std::fs::read(dir.path().join("file.txt")).unwrap(),
            b"existing"
        );
        session
            .add_message("secret clipboard".into(), None, Audience::Browser)
            .unwrap();
        let entries = session.history().await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "file (1).txt");
        assert_eq!(entries[0].size, 3);
        assert!(matches!(entries[0].direction, Direction::Received));
        assert!(
            !std::fs::read_to_string(dir.path().join("history.json"))
                .unwrap()
                .contains("secret clipboard")
        );
    }

    #[test]
    fn history_keeps_newest_completions_across_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let history = History::Disk(dir.path().to_owned());
        let entry = |time| Entry {
            name: format!("file-{time}"),
            size: 3,
            direction: Direction::Sent,
            time,
            download: None,
        };
        let last = LIMIT as u64;
        let existing: Vec<_> = (1..=last).rev().map(entry).collect();
        write_private(&dir.path().join("history.json"), &existing).unwrap();
        history.append(entry(last + 1)).unwrap();
        history.append(entry(0)).unwrap(); // A slower transfer finished writing its history late.

        let entries = History::Disk(dir.path().to_owned()).read().unwrap();
        assert_eq!(entries.len(), LIMIT);
        assert_eq!(entries.front().unwrap().time, last + 1);
        assert_eq!(entries.back().unwrap().time, 2);
        assert_eq!(
            std::fs::metadata(dir.path().join("history.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
}
