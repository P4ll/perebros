mod archive;

use crate::domain::{FileInfo, Peer, SharedFile, UploadName};
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use tempfile::TempPath;
use tokio::task::spawn_blocking;

pub fn inbox() -> io::Result<PathBuf> {
    let path = std::env::home_dir()
        .expect("Home directory not found")
        .join("Downloads/Perebros");
    fs::create_dir_all(&path)?;
    Ok(path)
}

pub fn photo_album(mut root: PathBuf, device: &str, month: &str) -> io::Result<PathBuf> {
    for segment in ["Photos", device, month] {
        root.push(segment);
        if let Err(error) = fs::DirBuilder::new().mode(0o700).create(&root)
            && (error.kind() != io::ErrorKind::AlreadyExists
                || !fs::symlink_metadata(&root)?.is_dir())
        {
            return Err(error);
        }
    }
    Ok(root)
}

pub fn open(path: PathBuf) -> io::Result<SharedFile> {
    let path: PathBuf = path.components().collect();
    let kind = fs::symlink_metadata(&path)?.file_type();
    if !kind.is_file() && !kind.is_dir() {
        return Err(io::Error::other("Choose a regular file or folder."));
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path)?;
    let metadata = file.metadata()?;
    let (name, file, size, modified) = if metadata.is_dir() {
        let name = path.file_name().map_or(Ok("Folder"), |name| {
            name.to_str().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "Folder name is not UTF-8")
            })
        })?;
        let file = archive::create(file, name)?;
        let size = file.metadata()?.len();
        (format!("{name}.zip"), file, size, None)
    } else if metadata.is_file() {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        (name, file, metadata.len(), Some(metadata.modified()?))
    } else {
        return Err(io::Error::other("Choose a regular file or folder."));
    };
    Ok(SharedFile::new(FileInfo { name, size }, file, modified))
}

pub async fn create(peer: Peer) -> io::Result<(tokio::fs::File, Option<TempPath>)> {
    spawn_blocking(move || {
        let (file, temp) = match peer {
            Peer::Desktop => (tempfile::tempfile()?, None),
            Peer::Phone => {
                let (file, path) = stage_in(&inbox()?)?;
                (file, Some(path))
            }
        };
        Ok((tokio::fs::File::from_std(file), temp))
    })
    .await?
}

pub(crate) fn stage_in(path: &Path) -> io::Result<(std::fs::File, TempPath)> {
    Ok(tempfile::Builder::new()
        .prefix(".part-")
        .tempfile_in(path)?
        .into_parts())
}

pub enum Collision {
    KeepBoth,
    SkipIdentical,
}

pub async fn publish(temp: TempPath, name: UploadName, collision: Collision) -> io::Result<String> {
    spawn_blocking(move || publish_file(temp, name.into_string(), collision)).await?
}

fn publish_file(temp: TempPath, name: String, collision: Collision) -> io::Result<String> {
    let folder = temp.parent().unwrap();
    let (stem, extension) = name.split_at(name.rfind('.').unwrap_or(name.len()));
    let mut candidate = None;
    let mut number = 1;
    loop {
        let path = folder.join(candidate.as_ref().unwrap_or(&name));
        // Linking a completed file never replaces a concurrent upload.
        match fs::hard_link(&temp, &path) {
            Ok(()) => return Ok(candidate.unwrap_or(name)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                if matches!(collision, Collision::SkipIdentical) && identical(&temp, &path)? {
                    return Ok(candidate.unwrap_or(name));
                }
                candidate = Some(format!("{stem} ({number}){extension}"));
                number += 1;
            }
            Err(e) => return Err(e),
        }
    }
}

// Compare only on a name collision, never follow a link outside the album.
fn identical(a: &Path, b: &Path) -> io::Result<bool> {
    let open = |path: &Path| {
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
    };
    let mut a = open(a)?;
    let mut b = open(b)?;
    let meta = b.metadata()?;
    if !meta.is_file() || a.metadata()?.len() != meta.len() {
        return Ok(false);
    }
    let mut left = [0; 32 * 1024];
    let mut right = [0; 32 * 1024];
    loop {
        let n = a.read(&mut left)?;
        if n == 0 {
            return Ok(true);
        }
        b.read_exact(&mut right[..n])?;
        if left[..n] != right[..n] {
            return Ok(false);
        }
    }
}
