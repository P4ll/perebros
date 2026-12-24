use super::*;
use tokio::io::{AsyncBufReadExt, AsyncReadExt};

async fn get(addr: SocketAddrV4, path: &str) -> Vec<u8> {
    let mut socket = TcpStream::connect(addr).await.unwrap();
    let request = format!("GET /{path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    socket.write_all(request.as_bytes()).await.unwrap();
    let mut response = vec![];
    socket.read_to_end(&mut response).await.unwrap();
    response
}

#[tokio::test]
async fn reconnect_revokes_existing_connections_and_links_but_keeps_files() {
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), b"keep this file").unwrap();
    let session = Arc::new(Session::default());
    session.share(vec![file.path().to_owned()]).unwrap();
    let mut mobile = Mobile {
        services: Arc::new(Services {
            session: session.clone(),
            identity: None,
            revoked: watch::Sender::new(()),
            uploads: Uploads::default(),
            direct: direct::Direct::default(),
            choose: None,
        }),
        port: 0,
        listeners: JoinSet::new(),
    };
    mobile.bind(Ipv4Addr::LOCALHOST).await.unwrap();
    let addr = session.state().phone_addr().unwrap();
    let prefix = || {
        session
            .state()
            .phone_url()
            .unwrap()
            .strip_prefix(&format!("http://{addr}/"))
            .unwrap()
            .to_owned()
    };
    let old = prefix();
    let mut socket = BufReader::new(TcpStream::connect(addr).await.unwrap());
    let request = format!("GET /{old}events HTTP/1.1\r\nHost: {addr}\r\n\r\n");
    socket
        .get_mut()
        .write_all(request.as_bytes())
        .await
        .unwrap();
    let mut line = String::new();
    loop {
        line.clear();
        assert!(socket.read_line(&mut line).await.unwrap() > 0);
        if line.starts_with("data: ") {
            break;
        }
    }
    let files: serde_json::Value = serde_json::from_str(&line[6..]).unwrap();
    let id = files["files"][0]["id"].as_str().unwrap();
    mobile.disconnect().await;
    assert!(session.state().phone_url().is_none());
    timeout(Duration::from_secs(2), socket.read_to_end(&mut vec![]))
        .await
        .unwrap()
        .unwrap();
    assert!(!session.state().connected());
    // Even if the next network assigns the same address, its browser capability must be new.
    mobile.bind(Ipv4Addr::LOCALHOST).await.unwrap();
    assert!(
        get(addr, &format!("{old}files/{id}"))
            .await
            .starts_with(b"HTTP/1.1 404")
    );
    assert!(
        get(addr, &format!("{}files/{id}", prefix()))
            .await
            .ends_with(b"keep this file")
    );
}
