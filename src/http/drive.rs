mod dav;
#[cfg(test)]
mod tests;
mod wire;

use super::{Client, request::Request, response::reject};
use crate::domain::secret;
use crate::infrastructure::stream::{Transport, timed};
use std::io;
use std::net::Ipv4Addr;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

pub(super) async fn handle(
    client: &mut Client<impl Transport>,
    req: &Request<'_>,
) -> io::Result<()> {
    // Dispatch already authenticated this pairing and owns TLS/revocation for the entire upgrade.
    if req.method != "POST" || req.path != "drive/start" || client.get_ref().plain().is_some() {
        return reject(client, "404 Not Found").await;
    }
    let writable = match req.header("X-Drive-Writable") {
        Some("1") => true,
        Some("0") => false,
        _ => return reject(client, "400 Bad Request").await,
    };
    if req.header("Upgrade") != Some("perebros-drive")
        || req
            .header("Content-Length")
            .is_some_and(|value| value != "0")
        || req.header("Transfer-Encoding").is_some()
    {
        return reject(client, "400 Bad Request").await;
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let host = listener.local_addr()?.to_string();
    let dav = dav::Drive::new(host, format!("/{}", secret()), writable);
    let header = format!(
        "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: perebros-drive\r\nX-Drive-URL: {}\r\n\r\n",
        dav.url()
    );
    timed(client.get_mut().write_all(header.as_bytes())).await?;
    timed(client.get_mut().flush()).await?;
    serve(listener, dav, client).await
}

async fn serve(
    listener: TcpListener,
    mut dav: dav::Drive,
    phone: &mut Client<impl Transport>,
) -> io::Result<()> {
    loop {
        let (socket, _) = tokio::select! {
            biased;
            input = phone.fill_buf() => {
                return if input?.is_empty() { Ok(()) } else { Err(io::ErrorKind::InvalidData.into()) };
            }
            () = tokio::time::sleep(std::time::Duration::from_secs(20)) => {
                wire::ping(phone).await?;
                continue;
            }
            local = listener.accept() => local?,
        };
        // Finder opens concurrent HTTP connections; the paired tunnel handles one operation at a time.
        let _ = socket.set_nodelay(true);
        dav.exchange(&mut Client::new(socket), phone).await?;
    }
}
