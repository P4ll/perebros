use crate::domain::SharedFile;
use std::io;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::task::spawn_blocking;
use tokio::time::timeout;

const CHUNK: usize = 512 * 1024;

pub trait Transport: AsyncRead + AsyncWrite + Unpin + Send {
    fn plain(&self) -> Option<&TcpStream>;
}

impl Transport for TcpStream {
    fn plain(&self) -> Option<&TcpStream> {
        Some(self)
    }
}

impl Transport for tokio_rustls::server::TlsStream<TcpStream> {
    fn plain(&self) -> Option<&TcpStream> {
        None
    }
}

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

#[cfg(target_os = "macos")]
fn sendfile(
    socket: &TcpStream,
    file: &std::fs::File,
    offset: u64,
    remaining: u64,
) -> io::Result<u64> {
    use std::io::ErrorKind;
    use std::os::fd::AsRawFd;

    let mut len = remaining.min(1024 * 1024) as libc::off_t;
    // Both descriptors stay borrowed; explicit offsets isolate simultaneous downloads.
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
    // Darwin reports partial progress through len even on EAGAIN.
    let err = io::Error::last_os_error();
    if len > 0 && matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) {
        Ok(len as u64)
    } else {
        Err(err)
    }
}

#[cfg(target_os = "macos")]
async fn sendfile_range(
    socket: &TcpStream,
    file: &std::fs::File,
    range: std::ops::Range<u64>,
    mut progress: impl FnMut(u64),
) -> io::Result<u64> {
    use std::io::ErrorKind;

    let mut offset = range.start;
    while offset < range.end {
        let sent = timed(socket.async_io(tokio::io::Interest::WRITABLE, || {
            sendfile(socket, file, offset, range.end - offset)
        }))
        .await;
        match sent {
            Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
            Ok(n) => {
                offset += n;
                progress(offset);
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            // Unsupported filesystems fall back to buffered I/O from the first unsent byte.
            Err(err) if matches!(err.raw_os_error(), Some(libc::ENOTSUP | libc::EOPNOTSUPP)) => {
                break;
            }
            Err(err) => return Err(err),
        }
    }
    Ok(offset)
}

pub async fn download(
    socket: &mut impl Transport,
    item: Arc<SharedFile>,
    range: std::ops::Range<u64>,
    mut report: impl FnMut(&str, u64, u64),
) -> io::Result<()> {
    use std::os::unix::fs::FileExt;
    let mut progress = |offset| {
        report(
            &item.info.name,
            range.end - range.start,
            offset - range.start,
        )
    };
    let mut offset = range.start;
    #[cfg(target_os = "macos")]
    if let Some(socket) = socket.plain() {
        offset = sendfile_range(socket, &item.file, range.clone(), &mut progress).await?;
    }
    if offset == range.end {
        return Ok(());
    }
    let mut buffer = vec![0; (range.end - offset).min(CHUNK as u64) as usize];
    while offset < range.end {
        let count = (range.end - offset).min(CHUNK as u64) as usize;
        let source = item.clone();
        buffer = spawn_blocking(move || {
            source.file.read_exact_at(&mut buffer[..count], offset)?;
            Ok::<_, io::Error>(buffer)
        })
        .await??;
        timed(socket.write_all(&buffer[..count])).await?;
        offset += count as u64;
        progress(offset);
    }
    Ok(())
}
