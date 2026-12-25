use super::*;
use crate::domain::{Audience, FileInfo, SharedFile};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, DuplexStream, duplex};

async fn download(
    socket: DuplexStream,
    session: &Session,
    item: Arc<SharedFile>,
    range: &str,
) -> io::Result<bool> {
    let head = format!("GET /files/item HTTP/1.1\r\nHost: test\r\n{range}\r\n");
    let mut headers = [httparse::EMPTY_HEADER; 8];
    let req = request::Request::parse(head.as_bytes(), &mut headers, "test", "/").unwrap();
    response::download(
        &mut BufReader::new(socket),
        session,
        item,
        &req,
        Audience::Device("test phone"),
        false,
    )
    .await
}

#[tokio::test]
async fn core_history_records_one_interrupted_then_resumed_download() {
    let file = tempfile::tempfile().unwrap();
    let size = 2 * 1024 * 1024;
    file.set_len(size).unwrap();
    let info = FileInfo {
        name: "resumed.bin".into(),
        size,
    };
    let item = Arc::new(SharedFile::new(info, file, None));
    let session = Session::default();

    let (socket, reader) = duplex(64 * 1024);
    let interrupt = async move {
        let mut partial = reader.take(600 * 1024);
        tokio::io::copy(&mut partial, &mut tokio::io::sink())
            .await
            .unwrap();
        assert_eq!(partial.limit(), 0);
    };
    let (sent, ()) = tokio::join!(download(socket, &session, item.clone(), ""), interrupt);
    assert_eq!(sent.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
    assert!(session.history().await.unwrap().is_empty());

    let (socket, reader) = duplex(64 * 1024);
    let (sent, reply) = tokio::join!(
        download(socket, &session, item, "Range: bytes=262144-\r\n"),
        client::Reply::read(reader)
    );
    assert!(sent.unwrap());
    reply.status(206);
    assert_eq!(reply.body().len(), size as usize - 262144);
    let entries = session.history().await.unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(
        serde_json::to_value(&entries[0]).unwrap()["name"],
        "resumed.bin"
    );
}

impl TestServer {
    async fn change_phone_address(&mut self) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let std::net::SocketAddr::V4(address) = listener.local_addr().unwrap() else {
            unreachable!();
        };
        assert_ne!(address, self.phone);
        self.mobile.disconnect().await;
        self.phone = address;
        self._tasks.spawn(serve(
            listener,
            Peer::Phone,
            self.prefix.clone(),
            self.mobile.services.clone(),
        ));
    }
}

async fn response_head(socket: &mut (impl AsyncBufRead + Unpin)) -> String {
    timeout(Duration::from_secs(2), async {
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            assert_ne!(socket.read_line(&mut head).await.unwrap(), 0);
        }
        head
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn paired_upload_survives_socket_loss_and_changed_address_without_republishing() {
    let mut server = TestServer::start().await;
    let token = server.pair("Phone").await;
    let id = "a".repeat(32);
    let headers = |range| {
        format!(
            "X-Filename: handoff.bin\r\nX-Upload-Id: {id}\r\nContent-Range: bytes {range}/8\r\n"
        )
    };
    assert_eq!(
        server
            .phone("POST upload", &token, &headers("0-2"), b"abc")
            .await
            .json(),
        serde_json::json!({"offset": 3, "complete": false})
    );

    let mut socket = BufReader::new(server.phone_socket(server.phone).await);
    let head = format!(
        "POST /upload HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {token}\r\nX-Transfer: 1\r\nContent-Length: 5\r\nExpect: 100-continue\r\n{}\r\n",
        server.phone,
        headers("3-7")
    );
    socket.get_mut().write_all(head.as_bytes()).await.unwrap();
    assert!(
        response_head(&mut socket)
            .await
            .starts_with("HTTP/1.1 100 ")
    );
    socket.get_mut().write_all(b"xx").await.unwrap();
    socket.get_mut().shutdown().await.unwrap();
    client::Reply::read(socket).await.status(400);
    server.change_phone_address().await;

    let status = format!("GET uploads/{id}");
    assert_eq!(
        server.phone(&status, &token, "", b"").await.json(),
        serde_json::json!({"offset": 3, "complete": false})
    );
    let mut socket = BufReader::new(server.phone_socket(server.phone).await);
    let head = format!(
        "POST /upload HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {token}\r\nX-Transfer: 1\r\nContent-Length: 5\r\nConnection: close\r\n{}\r\ndefgh",
        server.phone,
        headers("3-7")
    );
    socket.get_mut().write_all(head.as_bytes()).await.unwrap();
    assert!(
        response_head(&mut socket)
            .await
            .starts_with("HTTP/1.1 200 ")
    );
    drop(socket); // The client never consumes the final offset response.
    assert_eq!(
        server.phone(&status, &token, "", b"").await.json(),
        serde_json::json!({"offset": 8, "complete": true})
    );
    server
        .phone("POST upload", &token, &headers("3-7"), b"defgh")
        .await
        .status(409);

    let inbox = server._temp.path().join("inbox");
    assert_eq!(
        std::fs::read(inbox.join("handoff.bin")).unwrap(),
        b"abcdefgh"
    );
    assert_eq!(std::fs::read_dir(inbox).unwrap().count(), 1);
    let history = server.desktop("GET history", "", b"").await.json();
    assert_eq!(history["history"].as_array().unwrap().len(), 1);
    assert_eq!(history["history"][0]["direction"], "received");
}

#[tokio::test]
async fn paired_download_retains_prefix_across_listener_loss_and_records_one_job() {
    let mut server = TestServer::start().await;
    let token = server.pair("Phone").await;
    let file = tempfile::NamedTempFile::new().unwrap();
    let body: Vec<_> = (0..1_000_000).map(|i| (i % 251) as u8).collect();
    std::fs::write(file.path(), &body).unwrap();
    server
        .mobile
        .services
        .session
        .share_to(vec![file.path().to_owned()], None)
        .unwrap();
    let state = server.phone("GET state", &token, "", b"").await.json();
    let path = format!("files/{}", state["files"][0]["id"].as_str().unwrap());
    let job = "b".repeat(32);
    let headers = format!("X-Download-Id: {job}\r\n");
    let mut lan = BufReader::new(server.phone_socket(server.phone).await);
    let head = format!(
        "GET /{path} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {token}\r\n{headers}\r\n",
        server.phone
    );
    lan.get_mut().write_all(head.as_bytes()).await.unwrap();
    assert!(response_head(&mut lan).await.starts_with("HTTP/1.1 200 "));
    let mut partial = vec![0; 65_536];
    timeout(Duration::from_secs(2), lan.read_exact(&mut partial))
        .await
        .unwrap()
        .unwrap();
    server.change_phone_address().await;
    drop(lan);

    let op = format!("GET {path}");
    let range = format!("{headers}Range: bytes={}-\r\n", partial.len());
    let reply = server.phone(&op, &token, &range, b"").await;
    reply.status(206);
    partial.extend_from_slice(reply.body());
    assert!(partial == body);
    server.phone(&op, &token, &range, b"").await.status(206);
    let history = server.desktop("GET history", "", b"").await.json();
    assert_eq!(history["history"].as_array().unwrap().len(), 1);
    assert_eq!(history["history"][0]["direction"], "sent");

    // An old client's download still records independently.
    server.phone(&op, &token, "", b"").await.status(200);
    let history = server.desktop("GET history", "", b"").await.json();
    assert_eq!(history["history"].as_array().unwrap().len(), 2);
}
