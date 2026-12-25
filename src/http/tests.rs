pub(super) mod client;
mod resume;
mod sharing;

use crate::application::ClipboardAccess;

use super::*;
use tokio::io::AsyncReadExt;
use tokio_rustls::TlsConnector;

impl crate::infrastructure::stream::Transport for tokio::io::DuplexStream {
    fn plain(&self) -> Option<&TcpStream> {
        None
    }
}

fn phone_endpoint(session: &Session) -> (SocketAddrV4, String) {
    let state = session.state();
    let addr = state.phone_addr().unwrap();
    let prefix = state
        .phone_url()
        .unwrap()
        .strip_prefix(&format!("http://{addr}"))
        .unwrap();
    (addr, prefix.to_owned())
}

struct TestServer {
    _temp: tempfile::TempDir,
    _tasks: JoinSet<()>,
    desktop: SocketAddrV4,
    mobile: Mobile,
    connector: TlsConnector,
    phone: SocketAddrV4,
    prefix: String,
}

static CHOSEN: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

impl TestServer {
    async fn start() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let inbox = temp.path().join("inbox");
        std::fs::create_dir(&inbox).unwrap();
        let session = Arc::new(Session::default());
        let identity = Identity::open_at(temp.path().join("Perebros"), session.clone()).unwrap();
        let connector = identity.test_connector();
        let services = Arc::new(Services {
            session,
            identity: Some(Arc::new(identity)),
            revoked: watch::Sender::new(()),
            uploads: Uploads::isolated(inbox),
            direct: direct::Direct::default(),
            native: Some(crate::application::DesktopActions {
                choose: |target| *CHOSEN.lock().unwrap() = target,
                read_clipboard: || {
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    tx.send(Some("sample clipboard".into())).unwrap();
                    rx
                },
            }),
        });
        let mut mobile = Mobile {
            services,
            port: 0,
            listeners: JoinSet::new(),
        };
        mobile.bind(Ipv4Addr::LOCALHOST).await.unwrap();
        let (phone, prefix) = phone_endpoint(&mobile.services.session);
        let desktop = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let std::net::SocketAddr::V4(addr) = desktop.local_addr().unwrap() else {
            unreachable!()
        };
        let mut tasks = JoinSet::new();
        tasks.spawn(serve(
            desktop,
            Peer::Desktop,
            "/".into(),
            mobile.services.clone(),
        ));
        Self {
            _temp: temp,
            _tasks: tasks,
            desktop: addr,
            mobile,
            connector,
            phone,
            prefix,
        }
    }

    fn invite(&self) -> String {
        self.mobile
            .services
            .identity
            .as_ref()
            .unwrap()
            .invite(self.phone)
    }
}

#[tokio::test]
async fn reconnect_revokes_existing_connections_and_links_but_keeps_files() {
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), b"keep this file").unwrap();
    let session = Arc::new(Session::default());
    session
        .share_to(vec![file.path().to_owned()], None)
        .unwrap();
    let mut mobile = Mobile {
        services: Arc::new(Services {
            session: session.clone(),
            identity: None,
            revoked: watch::Sender::new(()),
            uploads: Uploads::default(),
            direct: direct::Direct::default(),
            native: None,
        }),
        port: 0,
        listeners: JoinSet::new(),
    };
    mobile.bind(Ipv4Addr::LOCALHOST).await.unwrap();
    let (addr, old) = phone_endpoint(&session);
    let (state, mut socket) = client::events(addr, &old).await;
    let id = state["files"][0]["id"].as_str().unwrap();

    mobile.disconnect().await;
    assert!(session.state().phone_url().is_none());
    timeout(Duration::from_secs(2), socket.read_to_end(&mut vec![]))
        .await
        .unwrap()
        .unwrap();
    assert!(!session.state().connected());

    // Even if the next network assigns the same address, its browser capability must be new.
    mobile.bind(Ipv4Addr::LOCALHOST).await.unwrap();
    let (_, new) = phone_endpoint(&session);
    client::get(addr, &format!("{old}files/{id}"))
        .await
        .status(404);
    let file = client::get(addr, &format!("{new}files/{id}")).await;
    file.status(200);
    assert_eq!(file.body(), b"keep this file");
}

#[tokio::test]
async fn core_pairing_rejects_invalid_names_without_spending_the_invite() {
    let server = TestServer::start().await;
    let invite = server.invite();
    for name in ["%FF", "%", "a%0Ab", "%E2%80%AE", "%20", &"a".repeat(121)] {
        server.pair_with(&invite, name).await.status(400);
    }
    let reply = server
        .pair_with(&invite, "T%C3%A9l%C3%A9phone%20A")
        .await
        .json();
    let token = reply["token"].as_str().unwrap();
    let devices = server.desktop("GET devices", "", b"").await.json();
    let device = &devices["devices"][0];
    let id = device["id"].as_str().unwrap();
    assert!(crate::domain::lower_hex(id, 32));
    assert!(!token.starts_with(id));
    assert_eq!(device["name"], "Téléphone A");
}

#[tokio::test]
async fn core_file_picker_accepts_only_known_targets() {
    let server = TestServer::start().await;
    let (_, id) = server.pair_recipient().await;
    for (target, status) in [(id.as_str(), 204), ("nope", 400), (&"f".repeat(32), 404)] {
        let header = format!("X-Target: {target}\r\n");
        server
            .desktop("POST choose", &header, b"")
            .await
            .status(status);
    }
    assert_eq!(CHOSEN.lock().unwrap().take(), Some(id));
}

#[tokio::test]
async fn clipboard_is_not_available_to_guests_or_to_a_different_paired_phone() {
    let server = TestServer::start().await;
    let first = server.pair("Phone").await;
    let second = server.pair("Phone").await;
    let op = "POST clipboard";
    server.phone(op, &first, "", b"").await.status(403);
    let identity = server.mobile.services.identity.as_ref().unwrap();
    let id = identity.authenticate(&first, None).unwrap().unwrap();
    identity.toggle_clipboard(&id).unwrap();
    let clipboard = server.phone(op, &first, "", b"").await;
    clipboard.status(200);
    assert_eq!(clipboard.body(), b"sample clipboard");
    server.browser(op, "", b"").await.status(404);
    server.desktop(op, "", b"").await.status(404);
    server.phone(op, "", "", b"").await.status(401);
    server.phone(op, &second, "", b"").await.status(403);
    server
        .phone("GET clipboard", &first, "", b"")
        .await
        .status(404);
    identity.toggle_clipboard(&id).unwrap();
    server.phone(op, &first, "", b"").await.status(403);
}
