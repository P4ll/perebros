use crate::infrastructure::stream::timed;
use serde::{Deserialize, Serialize};
use std::io::{self, ErrorKind};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const MAX_FRAME: u32 = 4 * 1024 * 1024;
const BLOCK: usize = 64 * 1024;

#[derive(Serialize)]
pub(super) struct Command<'a> {
    pub op: &'a str,
    pub path: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range: Option<&'a str>,
}

#[derive(Deserialize)]
pub(super) struct Reply {
    pub status: u16,
    #[serde(default)]
    pub items: Vec<Item>,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub start: u64,
    #[serde(default)]
    pub length: u64,
}

#[derive(Deserialize)]
pub(super) struct Item {
    pub name: String,
    pub directory: bool,
    pub size: u64,
    pub modified: u64,
}

pub(super) async fn ping(phone: &mut (impl AsyncRead + AsyncWrite + Unpin)) -> io::Result<()> {
    let ping = Command {
        op: "ping",
        path: &[],
        range: None,
    };
    if command(phone, ping).await?.status != 204 {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(())
}

pub(super) async fn command(
    phone: &mut (impl AsyncRead + AsyncWrite + Unpin),
    command: Command<'_>,
) -> io::Result<Reply> {
    let data = serde_json::to_vec(&command)?;
    timed(phone.write_u32(data.len() as u32)).await?;
    timed(phone.write_all(&data)).await?;
    timed(phone.flush()).await?;
    reply(phone).await
}

async fn reply(phone: &mut (impl AsyncRead + Unpin)) -> io::Result<Reply> {
    let n = timed(phone.read_u32()).await?;
    if n == 0 || n > MAX_FRAME {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut data = vec![0; n as usize];
    timed(phone.read_exact(&mut data)).await?;
    Ok(serde_json::from_slice(&data)?)
}

pub(super) enum Body {
    Fixed(u64),
    Chunked,
}

pub(super) async fn put(
    source: &mut (impl AsyncBufReadExt + Unpin),
    phone: &mut (impl AsyncRead + AsyncWrite + Unpin),
    body: Body,
) -> io::Result<u16> {
    let complete = match body {
        Body::Fixed(n) => {
            let mut buffer = vec![0; n.min(BLOCK as u64) as usize];
            upload_blocks(source, phone, &mut buffer, n).await?
        }
        Body::Chunked => upload_chunks(source, phone).await?,
    };
    if !complete {
        abort_put(phone).await?;
        return Ok(400);
    }
    finish_put(phone, 0).await
}

pub(super) async fn abort_put(
    phone: &mut (impl AsyncRead + AsyncWrite + Unpin),
) -> io::Result<u16> {
    finish_put(phone, u32::MAX).await
}

async fn finish_put(
    phone: &mut (impl AsyncRead + AsyncWrite + Unpin),
    marker: u32,
) -> io::Result<u16> {
    timed(phone.write_u32(marker)).await?;
    timed(phone.flush()).await?;
    Ok(reply(phone).await?.status)
}

async fn upload_blocks(
    source: &mut (impl AsyncRead + Unpin),
    phone: &mut (impl AsyncWrite + Unpin),
    buffer: &mut [u8],
    mut left: u64,
) -> io::Result<bool> {
    while left != 0 {
        let n = left.min(buffer.len() as u64) as usize;
        if timed(source.read_exact(&mut buffer[..n])).await.is_err() {
            return Ok(false);
        }
        timed(phone.write_u32(n as u32)).await?;
        timed(phone.write_all(&buffer[..n])).await?;
        left -= n as u64;
    }
    Ok(true)
}

async fn upload_chunks(
    source: &mut (impl AsyncBufReadExt + Unpin),
    phone: &mut (impl AsyncWrite + Unpin),
) -> io::Result<bool> {
    let mut line = Vec::new();
    let mut buffer = vec![0; BLOCK];
    loop {
        let Some(n) = chunk_size(source, &mut line).await else {
            return Ok(false);
        };
        if !upload_blocks(source, phone, &mut buffer, n).await? {
            return Ok(false);
        }
        // shortcut: Finder sends no trailers, parse them if another supported client needs them.
        let mut end = [0; 2];
        if timed(source.read_exact(&mut end)).await.is_err() || end != *b"\r\n" {
            return Ok(false);
        }
        if n == 0 {
            return Ok(true);
        }
    }
}

async fn chunk_size(
    source: &mut (impl AsyncBufReadExt + Unpin),
    line: &mut Vec<u8>,
) -> Option<u64> {
    line.clear();
    timed(source.take(1024).read_until(b'\n', line))
        .await
        .ok()?;
    let size = line.strip_suffix(b"\r\n")?.split(|&b| b == b';').next()?;
    if size.is_empty() || !size.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    u64::from_str_radix(std::str::from_utf8(size).ok()?, 16).ok()
}

pub(super) async fn download(
    phone: &mut (impl AsyncRead + Unpin),
    finder: &mut (impl AsyncWrite + Unpin),
    mut left: u64,
    mut connected: bool,
) -> io::Result<()> {
    let mut buffer = vec![0; left.min(BLOCK as u64) as usize];
    while left != 0 {
        let n = left.min(buffer.len() as u64) as usize;
        timed(phone.read_exact(&mut buffer[..n])).await?;
        if connected && timed(finder.write_all(&buffer[..n])).await.is_err() {
            connected = false; // Finish the frame so Finder can retry on a new connection.
        }
        left -= n as u64;
    }
    Ok(())
}
