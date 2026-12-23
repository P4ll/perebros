use crate::domain::SharedFile;
use std::io::{self, ErrorKind};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::task::spawn_blocking;
use tokio::time::timeout;

const CHUNK: usize = 512 * 1024;

pub async fn timed<T>(work: impl Future<Output = io::Result<T>>) -> io::Result<T> {
    timeout(Duration::from_secs(60), work).await?
}

pub async fn receive(
    reader: &mut (impl AsyncRead + Unpin),
    target: &mut tokio::fs::File,
    size: u64,
) -> io::Result<()> {
    let mut remaining = size;
    let mut buffer = vec![0; size.min(CHUNK as u64) as usize];
    while remaining > 0 {
        let n = remaining.min(CHUNK as u64) as usize;
        timed(reader.read_exact(&mut buffer[..n])).await?;
        target.write_all(&buffer[..n]).await?;
        remaining -= n as u64;
    }
    target.flush().await
}

pub async fn download(socket: &mut TcpStream, item: Arc<SharedFile>) -> io::Result<()> {
    use std::os::unix::fs::FileExt;
    let mut offset = 0;
    #[cfg(target_os = "macos")]
    while offset < item.info.size {
        use std::os::fd::AsRawFd;
        let file = &item.file;
        let sent = timed(socket.async_io(tokio::io::Interest::WRITABLE, || {
            let mut len = (item.info.size - offset).min(1024 * 1024) as libc::off_t;
            // Darwin returns partial progress through len even on EAGAIN. Both descriptors
            // stay borrowed for the call; explicit offsets isolate simultaneous downloads.
            let result = unsafe {
                libc::sendfile(
                    file.as_raw_fd(),
                    socket.as_raw_fd(),
                    offset as _,
                    &mut len,
                    std::ptr::null_mut(),
                    0,
                )
            };
            if result == 0 {
                return Ok(len as u64);
            }
            let err = io::Error::last_os_error();
            if len > 0 && matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) {
                Ok(len as u64)
            } else {
                Err(err)
            }
        }))
        .await;
        match sent {
            Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
            Ok(n) => offset += n,
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) if matches!(err.raw_os_error(), Some(libc::ENOTSUP | libc::EOPNOTSUPP)) => {
                break;
            }
            Err(err) => return Err(err),
        }
    }
    if offset == item.info.size {
        return Ok(());
    }
    let mut buffer = vec![0; CHUNK];
    while offset < item.info.size {
        let count = (item.info.size - offset).min(CHUNK as u64) as usize;
        let source = item.clone();
        buffer = spawn_blocking(move || {
            source.file.read_exact_at(&mut buffer[..count], offset)?;
            Ok::<_, io::Error>(buffer)
        })
        .await??;
        timed(socket.write_all(&buffer[..count])).await?;
        offset += count as u64;
    }
    Ok(())
}
