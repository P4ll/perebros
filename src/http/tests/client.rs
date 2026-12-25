use super::*;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite};

impl TestServer {
    pub(super) async fn desktop(&self, op: &str, headers: &str, body: &[u8]) -> Reply {
        let socket = TcpStream::connect(self.desktop).await.unwrap();
        exchange(socket, op, self.desktop, "/", headers, body).await
    }

    pub(super) async fn browser(&self, op: &str, headers: &str, body: &[u8]) -> Reply {
        let socket = TcpStream::connect(self.phone).await.unwrap();
        exchange(socket, op, self.phone, &self.prefix, headers, body).await
    }

    pub(super) async fn phone_socket(
        &self,
        address: SocketAddrV4,
    ) -> tokio_rustls::client::TlsStream<TcpStream> {
        let tcp = TcpStream::connect(address).await.unwrap();
        self.connector
            .connect("perebros.local".try_into().unwrap(), tcp)
            .await
            .unwrap()
    }

    pub(super) async fn phone(&self, op: &str, token: &str, headers: &str, body: &[u8]) -> Reply {
        let tls = self.phone_socket(self.phone).await;
        let auth;
        let headers = if token.is_empty() {
            headers
        } else {
            auth = format!("Authorization: Bearer {token}\r\n{headers}");
            &auth
        };
        exchange(tls, op, self.phone, "/", headers, body).await
    }

    pub(super) async fn pair_with(&self, invite: &str, name: &str) -> Reply {
        let code = invite.rsplit_once('/').unwrap().1;
        let headers = format!("X-Pair-Code: {code}\r\nX-Device-Name: {name}\r\n");
        self.phone("POST pair", "", &headers, b"").await
    }

    pub(super) async fn pair(&self, name: &str) -> String {
        let reply = self.pair_with(&self.invite(), name).await;
        reply.json()["token"].as_str().unwrap().to_owned()
    }

    pub(super) async fn pair_recipient(&self) -> (String, String) {
        let token = self.pair("Phone%20A").await;
        let devices = self.desktop("GET devices", "", b"").await.json();
        let id = devices["devices"][0]["id"].as_str().unwrap();
        (token, id.to_owned())
    }
}

pub(super) async fn events(addr: SocketAddrV4, prefix: &str) -> (Value, BufReader<TcpStream>) {
    let mut socket = BufReader::new(TcpStream::connect(addr).await.unwrap());
    let request = format!("GET {prefix}events HTTP/1.1\r\nHost: {addr}\r\n\r\n");
    socket
        .get_mut()
        .write_all(request.as_bytes())
        .await
        .unwrap();
    timeout(Duration::from_secs(2), async move {
        let mut line = String::new();
        loop {
            assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
            if let Some(value) = line.strip_prefix("data: ") {
                return (serde_json::from_str(value).unwrap(), socket);
            }
            line.clear();
        }
    })
    .await
    .unwrap()
}

pub(super) async fn get(addr: SocketAddrV4, path: &str) -> Reply {
    let mut socket = TcpStream::connect(addr).await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    socket.write_all(request.as_bytes()).await.unwrap();
    Reply::read(socket).await
}

async fn exchange(
    mut socket: impl AsyncRead + AsyncWrite + Unpin,
    op: &str,
    addr: SocketAddrV4,
    prefix: &str,
    headers: &str,
    body: &[u8],
) -> Reply {
    let (method, path) = op.split_once(' ').unwrap();
    let size = if body.is_empty() {
        String::new()
    } else {
        format!("Content-Length: {}\r\n", body.len())
    };
    let request = format!(
        "{method} {prefix}{path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nX-Transfer: 1\r\n{headers}{size}\r\n"
    );
    socket.write_all(request.as_bytes()).await.unwrap();
    socket.write_all(body).await.unwrap();
    Reply::read(socket).await
}

pub(in crate::http) struct Reply {
    bytes: Vec<u8>,
    body_start: usize,
}

impl Reply {
    pub(in crate::http) async fn read(mut socket: impl AsyncRead + Unpin) -> Self {
        let mut bytes = Vec::new();
        timeout(Duration::from_secs(2), socket.read_to_end(&mut bytes))
            .await
            .unwrap()
            .unwrap();
        let boundary = bytes
            .windows(4)
            .position(|part| part == b"\r\n\r\n")
            .unwrap();
        Self {
            bytes,
            body_start: boundary + 4,
        }
    }

    pub(super) fn head(&self) -> &str {
        std::str::from_utf8(&self.bytes[..self.body_start]).unwrap()
    }

    pub(in crate::http) fn body(&self) -> &[u8] {
        &self.bytes[self.body_start..]
    }

    pub(in crate::http) fn status(&self, status: u16) {
        let head = self.head();
        assert!(head.starts_with(&format!("HTTP/1.1 {status} ")), "{head}");
    }

    pub(super) fn json(&self) -> Value {
        self.status(200);
        serde_json::from_slice(self.body()).unwrap()
    }
}
