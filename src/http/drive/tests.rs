mod handset;
#[cfg(target_os = "macos")]
mod mount;

use super::{dav::Drive, serve};
use crate::domain::secret;
use std::fs;
use std::path::PathBuf;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio::time::{Duration, timeout};

struct Fixture {
    #[cfg(target_os = "macos")]
    url: String,
    host: String,
    prefix: String,
    directory: tempfile::TempDir,
    mac: JoinHandle<std::io::Result<()>>,
    phone: JoinHandle<()>,
}

impl Fixture {
    async fn start(writable: bool) -> Self {
        let directory = tempfile::tempdir().unwrap();
        fs::write(directory.path().join("sample & café.txt"), b"0123456789").unwrap();
        let handset = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let peer = TcpStream::connect(handset.local_addr().unwrap())
            .await
            .unwrap();
        let (phone, _) = handset.accept().await.unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = listener.local_addr().unwrap().to_string();
        let prefix = format!("/{}", secret());
        let drive = Drive::new(host.clone(), prefix.clone(), writable);
        #[cfg(target_os = "macos")]
        let url = drive.url();
        let mac =
            tokio::spawn(async move { serve(listener, drive, &mut BufReader::new(phone)).await });
        let phone = tokio::spawn(handset::serve(peer, directory.path().to_owned()));
        Self {
            #[cfg(target_os = "macos")]
            url,
            host,
            prefix,
            directory,
            mac,
            phone,
        }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }

    async fn request(
        &self,
        expected: u16,
        method: &str,
        path: &str,
        headers: &str,
        bytes: &[u8],
    ) -> (String, Vec<u8>) {
        let mut connection = TcpStream::connect(&self.host).await.unwrap();
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\n{headers}\r\n",
            self.host
        );
        connection.write_all(request.as_bytes()).await.unwrap();
        if !bytes.is_empty() {
            connection.write_all(bytes).await.unwrap();
        }
        // Half-close only the sender: this lets a truncated body finish promptly.
        connection.shutdown().await.unwrap();
        let mut all = Vec::new();
        timeout(Duration::from_secs(5), connection.read_to_end(&mut all))
            .await
            .unwrap()
            .unwrap();
        let end = all.windows(4).position(|span| span == b"\r\n\r\n").unwrap() + 4;
        let body = all.split_off(end);
        let header = String::from_utf8(all).unwrap();
        let status: u16 = header
            .split_ascii_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(status, expected, "{method} {path} {headers}");
        (header, body)
    }

    async fn put(&self, expected: u16, path: &str, headers: &str, bytes: &[u8]) {
        let headers = format!("{headers}Content-Length: {}\r\n", bytes.len());
        self.request(expected, "PUT", path, &headers, bytes).await;
    }

    async fn lock(&self, path: &str) -> String {
        let (header, _) = self.request(200, "LOCK", path, "Depth: 0\r\n", b"").await;
        header
            .lines()
            .find_map(|line| line.strip_prefix("Lock-Token: "))
            .unwrap()
            .to_owned()
    }

    async fn stop(self) {
        self.phone.abort();
        if let Err(error) = self.phone.await {
            assert!(error.is_cancelled(), "{error}");
        }
        timeout(Duration::from_secs(5), self.mac)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(
            TcpStream::connect(self.host).await.is_err(),
            "capability socket stayed open after disconnect"
        );
    }
}

async fn upgrade(
    socket: &mut BufReader<impl AsyncRead + AsyncWrite + Unpin>,
    address: &str,
    path: &str,
    token: &str,
) -> String {
    let head = format!(
        "POST {path} HTTP/1.1\r\nHost: {address}\r\nX-Transfer: 1\r\n\
         Connection: Upgrade\r\nUpgrade: perebros-drive\r\nX-Drive-Writable: 0\r\n\
         Authorization: Bearer {token}\r\nContent-Length: 0\r\n\r\n"
    );
    socket.write_all(head.as_bytes()).await.unwrap();
    socket.flush().await.unwrap();
    let mut reply = String::new();
    timeout(Duration::from_secs(5), async {
        while !reply.ends_with("\r\n\r\n") {
            if socket.read_line(&mut reply).await.unwrap() == 0 {
                break;
            }
        }
    })
    .await
    .unwrap();
    reply
}

#[tokio::test]
async fn drive_upgrade_requires_paired_tls_and_closes_on_revocation() {
    use super::super::{Identity, Services};
    use crate::{application::Session, domain::Peer, uploads::Uploads};
    use std::sync::Arc;

    let directory = tempfile::tempdir().unwrap();
    let session = Arc::new(Session::default());
    let identity = Identity::open_at(directory.path().join("identity"), session.clone()).unwrap();
    let tls = identity.test_connector();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let std::net::SocketAddr::V4(address) = listener.local_addr().unwrap() else {
        unreachable!()
    };
    let invitation = identity.invite(address);
    let token = identity
        .pair(invitation.rsplit_once('/').unwrap().1, None)
        .unwrap()
        .unwrap();
    let services = Arc::new(Services {
        session,
        identity: Some(Arc::new(identity)),
        revoked: tokio::sync::watch::Sender::new(()),
        uploads: Uploads::default(),
        direct: Default::default(),
        native: None,
    });
    let server = tokio::spawn(super::super::serve(
        listener,
        Peer::Phone,
        "/browser/".into(),
        services.clone(),
    ));
    let host = address.to_string();
    let mut plaintext = BufReader::new(TcpStream::connect(address).await.unwrap());
    assert!(
        upgrade(&mut plaintext, &host, "/browser/drive/start", &token)
            .await
            .starts_with("HTTP/1.1 404")
    );
    let secure = || async {
        BufReader::new(
            tls.connect(
                "perebros.local".try_into().unwrap(),
                TcpStream::connect(address).await.unwrap(),
            )
            .await
            .unwrap(),
        )
    };
    assert!(
        upgrade(&mut secure().await, &host, "/drive/start", "wrong")
            .await
            .starts_with("HTTP/1.1 401")
    );
    let mut phone = secure().await;
    let reply = upgrade(&mut phone, &host, "/drive/start", &token).await;
    assert!(reply.starts_with("HTTP/1.1 101"));
    let url = reply
        .lines()
        .find_map(|line| line.strip_prefix("X-Drive-URL: http://"))
        .unwrap();
    let (local, capability) = url.split_once('/').unwrap();
    assert!(local.starts_with("127.0.0.1:"));
    assert!(crate::domain::lower_hex(
        capability.trim_end_matches('/'),
        32
    ));
    TcpStream::connect(local).await.unwrap();
    services.revoked.send_replace(());
    let mut remaining = Vec::new();
    let _ = timeout(Duration::from_secs(5), phone.read_to_end(&mut remaining))
        .await
        .unwrap();
    assert!(TcpStream::connect(local).await.is_err());
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn loopback_read_only_browses_and_downloads_but_never_exposes_paths_or_writes() {
    let fixture = Fixture::start(false).await;
    let base = &fixture.prefix;
    let path = format!("{base}/sample%20%26%20caf%C3%A9.txt");
    let (header, _) = fixture.request(200, "OPTIONS", base, "", b"").await;
    assert!(header.contains("DAV: 1\r\n"));
    assert!(!header.contains("PUT"));

    let (_, body) = fixture
        .request(207, "PROPFIND", base, "Depth: 1\r\n", b"")
        .await;
    let xml = String::from_utf8(body).unwrap();
    assert!(xml.contains(&path));
    assert!(xml.contains("sample &amp; café.txt"));
    assert!(xml.contains("Tue, 14 Nov 2023 22:13:20 GMT"));

    let (header, body) = fixture
        .request(206, "GET", &path, "Range: bytes=3-6\r\n", b"")
        .await;
    assert_eq!(body, b"3456");
    assert!(header.contains("Content-Range: bytes 3-6/10"));
    let (header, _) = fixture
        .request(416, "GET", &path, "Range: bytes=10-\r\n", b"")
        .await;
    assert!(header.contains("Content-Range: bytes */10"));
    let (header, body) = fixture.request(200, "HEAD", &path, "", b"").await;
    assert!(header.contains("Content-Length: 10"));
    assert!(body.is_empty());

    for invalid in [
        "/",
        "/wrong/sample.txt",
        &format!("{base}/%2e%2e"),
        &format!("{base}/a%2fb"),
        &format!("{base}/%X1"),
    ] {
        fixture.request(404, "GET", invalid, "", b"").await;
    }
    fixture
        .request(404, "GET", &path, "Origin: null\r\n", b"")
        .await;
    fixture.put(403, &format!("{base}/new"), "", b"x").await;
    assert!(!fixture.file("new").exists());
    fixture.stop().await;
}

#[tokio::test]
async fn writable_finder_uses_locks_and_chunked_put_without_overwrite_or_partial_files() {
    let fixture = Fixture::start(true).await;
    let path = format!("{}/new.txt", fixture.prefix);
    let token = fixture.lock(&path).await;
    // The conflict must reach Finder even when the upload exceeds the socket reader's buffer.
    fixture.put(423, &path, "", &[b'x'; 32768]).await;
    let headers = format!("If: ({token})\r\nTransfer-Encoding: chunked\r\n");
    fixture
        .request(
            201,
            "PUT",
            &path,
            &headers,
            b"3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n",
        )
        .await;
    assert_eq!(fs::read(fixture.file("new.txt")).unwrap(), b"abcde");

    fixture
        .request(
            204,
            "UNLOCK",
            &path,
            &format!("Lock-Token: {token}\r\n"),
            b"",
        )
        .await;
    fixture.put(412, &path, "", b"x").await;
    fixture.request(405, "DELETE", &path, "", b"").await;
    assert_eq!(fs::read(fixture.file("new.txt")).unwrap(), b"abcde");
    fixture.stop().await;
}

#[tokio::test]
async fn invalid_uploads_leave_no_partial_file_and_keep_the_tunnel_usable() {
    let fixture = Fixture::start(true).await;
    let path = format!("{}/broken", fixture.prefix);
    for (headers, bytes) in [
        ("Content-Length: 1\r\nTransfer-Encoding: chunked\r\n", ""),
        ("Content-Length: 1\r\nContent-Length: 1\r\n", ""),
        ("Content-Length: 3\r\n", "a"),
        ("Transfer-Encoding: chunked\r\n", "3\r\na"),
        ("Transfer-Encoding: chunked\r\n", "1\r\na\r\n0\r\n"),
    ] {
        fixture
            .request(400, "PUT", &path, headers, bytes.as_bytes())
            .await;
        assert!(!fixture.file("broken").exists());
    }
    let folder = format!("{}/folder", fixture.prefix);
    fixture.request(201, "MKCOL", &folder, "", b"").await;
    assert!(fixture.file("folder").is_dir());
    fixture.stop().await;
}

#[tokio::test]
async fn finder_fills_only_its_locked_empty_placeholder() {
    let fixture = Fixture::start(true).await;
    let path = format!("{}/finder-new.txt", fixture.prefix);
    let agent = "User-Agent: WebDAVFS/3.0\r\n";
    fixture.put(201, &path, agent, b"").await;
    fixture.put(412, &path, agent, b"x").await;

    let token = fixture.lock(&path).await;
    let negative = format!("{agent}If: (Not {token})\r\n");
    fixture.put(423, &path, &negative, b"oops").await;
    let put = format!("{agent}If: ({token})\r\n");
    fixture.put(204, &path, &put, b"data").await;
    fixture.put(412, &path, &put, b"oops").await;
    assert_eq!(fs::read(fixture.file("finder-new.txt")).unwrap(), b"data");
    fixture.stop().await;
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "mounts a temporary loopback WebDAV volume on macOS"]
async fn macos_webdavfs_mount() {
    let fixture = Fixture::start(true).await;
    let url = fixture.url.clone();
    tokio::task::spawn_blocking(move || mount::copy_files(&url))
        .await
        .unwrap();
    assert_eq!(
        fs::read(fixture.file("uploads/from-mac.txt")).unwrap(),
        b"from Mac file"
    );
    assert_eq!(
        fixture.file("empty-from-mac.txt").metadata().unwrap().len(),
        0
    );
    fixture.stop().await;
}
