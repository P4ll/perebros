use super::Client;
use super::request::{BAD_REQUEST, Request, Upload};
use super::response::{empty, reject, send_continue};
use crate::domain::UploadName;
use crate::infrastructure::{storage, stream};
use std::io;
use tempfile::NamedTempFile;
use tokio::task::spawn_blocking;

fn month(path: &str) -> Option<&str> {
    let value = path.strip_prefix("photos/")?;
    let (year, month) = value.split_once('-')?;
    (year.len() == 4
        && year.bytes().all(|c| c.is_ascii_digit())
        && month.len() == 2
        && month.bytes().all(|c| c.is_ascii_digit())
        && ("01"..="12").contains(&month))
    .then_some(value)
}

async fn receive(
    client: &mut Client<impl stream::Transport>,
    device: String,
    month: String,
    name: UploadName,
    size: u64,
) -> io::Result<()> {
    let (file, temp) = spawn_blocking(move || {
        let dir = storage::photo_album(storage::inbox()?, &device, &month)?;
        NamedTempFile::new_in(dir).map(NamedTempFile::into_parts)
    })
    .await??;
    let mut file = tokio::fs::File::from_std(file);
    stream::receive(client, &mut file, size).await?;
    file.sync_all().await?;
    storage::publish(temp, name, storage::Collision::SkipIdentical).await?;
    Ok(())
}

pub(super) async fn handle(
    client: &mut Client<impl stream::Transport>,
    req: &Request<'_>,
    device: String,
) -> io::Result<()> {
    let ("POST", Some(month), Some(Upload::File { name, size })) =
        (req.method, month(req.path), req.upload(None))
    else {
        return reject(client, BAD_REQUEST).await;
    };
    if size == 0 {
        return reject(client, BAD_REQUEST).await;
    }
    if req.expects_continue() {
        send_continue(client).await?;
    }
    match receive(client, device, month.to_owned(), name, size).await {
        Ok(()) => empty(client).await,
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => reject(client, BAD_REQUEST).await,
        Err(_) => reject(client, "500 Internal Server Error").await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infrastructure::storage::photo_album;
    use std::fs;
    use std::os::unix::fs::symlink;

    #[tokio::test]
    async fn repeated_backup_keeps_distinct_originals_per_device() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let dir = photo_album(root.path().into(), "phone", "2026-12")?;
        let other = photo_album(root.path().into(), "second", "2026-12")?;
        for bytes in [b"first", b"other", b"other"] {
            let temp = NamedTempFile::new_in(&dir)?.into_temp_path();
            fs::write(&temp, bytes)?;
            let name = UploadName::parse("photo.jpg".into()).unwrap();
            storage::publish(temp, name, storage::Collision::SkipIdentical).await?;
        }
        assert_eq!(fs::read(dir.join("photo.jpg"))?, b"first");
        assert_eq!(fs::read(dir.join("photo (1).jpg"))?, b"other");
        assert_eq!(dir.read_dir()?.count(), 2);
        assert_eq!(other.read_dir()?.count(), 0);
        Ok(())
    }

    #[test]
    fn refuses_paths_outside_the_album() -> io::Result<()> {
        for path in [
            "photos/2026-00",
            "photos/2026-13",
            "photos/2026-12/..",
            "photos/../12",
        ] {
            assert_eq!(month(path), None);
        }
        let root = tempfile::tempdir()?;
        symlink(root.path(), root.path().join("Photos"))?;
        assert!(photo_album(root.path().into(), "phone", "2026-12").is_err());
        Ok(())
    }
}
