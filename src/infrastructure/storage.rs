use crate::domain::{FileInfo, Peer, SharedFile, UploadName};
use std::fs::{self, File};
use std::io;
use std::path::PathBuf;
use tempfile::TempPath;
use tokio::task::spawn_blocking;

pub fn inbox() -> io::Result<PathBuf> {
    let path = std::env::home_dir()
        .expect("Home directory not found")
        .join("Downloads/Perebros");
    fs::create_dir_all(&path)?;
    Ok(path)
}

pub fn open(path: PathBuf) -> io::Result<SharedFile> {
    let file = File::open(&path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::other("Choose a regular file."));
    }
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    Ok(SharedFile::new(
        FileInfo {
            name,
            size: metadata.len(),
        },
        file,
        Some(metadata.modified()?),
    ))
}

pub async fn create(peer: Peer) -> io::Result<(tokio::fs::File, Option<TempPath>)> {
    spawn_blocking(move || {
        let (file, temp) = match peer {
            Peer::Desktop => (tempfile::tempfile()?, None),
            Peer::Phone => {
                let (file, path) = tempfile::Builder::new()
                    .prefix(".part-")
                    .tempfile_in(inbox()?)?
                    .into_parts();
                (file, Some(path))
            }
        };
        Ok((tokio::fs::File::from_std(file), temp))
    })
    .await?
}

pub async fn publish(temp: TempPath, name: UploadName) -> io::Result<String> {
    spawn_blocking(move || {
        let folder = temp.parent().unwrap();
        let name = name.into_string();
        let (stem, extension) = name.split_at(name.rfind('.').unwrap_or(name.len()));
        let mut candidate = None;
        let mut number = 1;
        loop {
            // Linking a completed file never replaces a concurrent upload.
            match fs::hard_link(&temp, folder.join(candidate.as_ref().unwrap_or(&name))) {
                Ok(()) => return Ok(candidate.unwrap_or(name)),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                    candidate = Some(format!("{stem} ({number}){extension}"));
                    number += 1;
                }
                Err(err) => return Err(err),
            }
        }
    })
    .await?
}
