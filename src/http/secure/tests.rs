use super::*;
use std::fs::{self, Permissions};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const ADDR: SocketAddrV4 = SocketAddrV4::new(std::net::Ipv4Addr::LOCALHOST, 4343);

fn open(directory: PathBuf) -> io::Result<Identity> {
    Identity::open_at(directory, Arc::default())
}

fn code(url: &str) -> &str {
    url.rsplit_once('/').unwrap().1
}

fn pin(url: &str) -> &str {
    url.rsplit('/').nth(1).unwrap()
}

#[test]
fn trust_and_certificate_survive_restart_until_forgotten() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("Perebros");
    let identity = open(directory.clone()).unwrap();
    let first = identity.invite(ADDR);
    assert!(first.starts_with("perebros://127.0.0.1:4343/"));
    assert!(lower_hex(pin(&first), 64));
    assert!(lower_hex(code(&first), 32));
    assert!(!identity.trusted(code(&first)));
    let a = identity.pair(code(&first), None).unwrap().unwrap();
    let b = identity
        .pair(code(&identity.invite(ADDR)), None)
        .unwrap()
        .unwrap();
    assert!(a != b && lower_hex(&a, 64) && lower_hex(&b, 64));
    assert!(identity.trusted(&a) && identity.trusted(&b));
    let pending = identity.invite(ADDR);
    drop(identity);

    let identity = open(directory.clone()).unwrap();
    assert!(identity.trusted(&a) && identity.trusted(&b));
    assert!(identity.pair(code(&pending), None).unwrap().is_none());
    let latest = identity.invite(ADDR);
    assert_eq!(pin(&first), pin(&latest));
    for name in [IDENTITY_FILE, TRUST_FILE, ".companion-lock"] {
        assert_eq!(
            fs::metadata(directory.join(name)).unwrap().mode() & 0o777,
            0o600
        );
    }
    assert_eq!(fs::metadata(&directory).unwrap().mode() & 0o777, 0o700);
    assert!(
        !fs::read_to_string(directory.join(TRUST_FILE))
            .unwrap()
            .contains(&a)
    );
    identity.forget().unwrap();
    assert!(identity.pair(code(&latest), None).unwrap().is_none());
    assert!(!identity.trusted(&a) && !identity.trusted(&b));
    drop(identity);

    let identity = open(directory).unwrap();
    assert!(!identity.trusted(&a) && !identity.trusted(&b));
    let new = identity
        .pair(code(&identity.invite(ADDR)), None)
        .unwrap()
        .unwrap();
    assert!(identity.trusted(&new));
}

#[test]
fn invitation_rotates_expires_cancels_and_cannot_be_replayed() {
    let temp = tempfile::tempdir().unwrap();
    let identity = open(temp.path().join("Perebros")).unwrap();
    let replaced = identity.invite(ADDR);
    let cancelled = identity.invite(ADDR);
    assert!(identity.pair(code(&replaced), None).unwrap().is_none());
    identity.cancel_invite();
    assert!(identity.pair(code(&cancelled), None).unwrap().is_none());
    let expired = identity.invite_at(ADDR, Instant::now() - Duration::from_secs(120));
    assert!(identity.pair(code(&expired), None).unwrap().is_none());
    let active = identity.invite(ADDR);
    assert!(identity.pair("invalid", None).unwrap().is_none());
    std::thread::scope(|scope| {
        let first = scope.spawn(|| identity.pair(code(&active), None).unwrap());
        let second = identity.pair(code(&active), None).unwrap();
        let first = first.join().unwrap();
        assert!(first.is_some() ^ second.is_some());
        assert!(identity.trusted(&first.or(second).unwrap()));
    });
    assert!(identity.pair(code(&active), None).unwrap().is_none());
}

#[test]
fn failed_trust_write_does_not_spend_the_invite() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("Perebros");
    let identity = open(directory.clone()).unwrap();
    let pending = identity.invite(ADDR);
    let trust = directory.join(TRUST_FILE);
    fs::create_dir(&trust).unwrap();
    assert!(identity.pair(code(&pending), None).is_err());
    fs::remove_dir(trust).unwrap();
    let token = identity.pair(code(&pending), None).unwrap().unwrap();
    assert!(identity.trusted(&token));
}

#[test]
fn refuses_unsafe_storage_paths_and_concurrent_trust_writers() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("Perebros");
    let identity = open(directory.clone()).unwrap();
    assert!(open(directory.clone()).is_err());
    drop(identity);
    fs::set_permissions(&directory, Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        open(directory.clone()).err().unwrap().kind(),
        io::ErrorKind::PermissionDenied
    );
    fs::set_permissions(&directory, Permissions::from_mode(0o700)).unwrap();
    let key = directory.join(IDENTITY_FILE);
    let original = directory.join("original");
    fs::rename(&key, &original).unwrap();
    symlink(&original, &key).unwrap();
    assert!(open(directory.clone()).is_err());
    assert!(key.is_symlink());
    assert!(original.is_file());
}

#[test]
fn core_legacy_trust_learns_and_persists_labels_without_exposing_tokens() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("Perebros");
    let token = "0123456789abcdef".repeat(4);
    let digest = hash(token.as_bytes());
    private::directory(directory.clone()).unwrap();
    write_private(&directory.join(TRUST_FILE), &[digest]).unwrap();
    let session = Arc::new(Session::default());
    let identity = Identity::open_at(directory.clone(), session.clone()).unwrap();
    // First 32 lowercase SHA-256 digits of the ASCII token, not its decoded bytes.
    let id = "a8ae6e6ee929abea3afcfc5258c8ccd6";
    assert_eq!(session.devices(), [(id.into(), "Android a8ae6e6e".into())]);
    assert!(!identity.clipboard_allowed(id));
    identity.toggle_clipboard(id).unwrap();
    assert_eq!(
        identity
            .authenticate(&token, Some("Téléphone".into()))
            .unwrap()
            .as_deref(),
        Some(id)
    );
    drop(identity);
    let session = Arc::new(Session::default());
    let identity = Identity::open_at(directory.clone(), session.clone()).unwrap();
    assert_eq!(session.devices(), [(id.into(), "Téléphone".into())]);
    assert!(identity.clipboard_allowed(id));
    assert!(
        !fs::read_to_string(directory.join(TRUST_FILE))
            .unwrap()
            .contains(&token)
    );
    identity.forget().unwrap();
    assert!(session.devices().is_empty());
    assert!(identity.authenticate(&token, None).unwrap().is_none());
    assert!(!identity.clipboard_allowed(id));
    assert!(identity.toggle_clipboard(id).is_err());
}

#[tokio::test]
async fn tls_grants_a_connection_for_the_certificate_in_the_invite() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("Perebros");
    let identity = open(directory.clone()).unwrap();
    let listener = TcpListener::bind((*ADDR.ip(), 0)).await.unwrap();
    let std::net::SocketAddr::V4(addr) = listener.local_addr().unwrap() else {
        unreachable!()
    };
    let invite = identity.invite(addr);
    let connector = identity.test_connector();
    let server = async {
        let mut stream = identity
            .accept(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        assert_eq!(stream.read_u8().await.unwrap(), b'?');
        stream.write_all(b"!").await.unwrap();
    };
    let client = async {
        let tcp = TcpStream::connect(addr).await.unwrap();
        let mut stream = connector
            .connect(CERT_NAME.try_into().unwrap(), tcp)
            .await
            .unwrap();
        let leaf = &stream.get_ref().1.peer_certificates().unwrap()[0];
        assert_eq!(pin(&invite), hex(digest(&SHA256, leaf.as_ref()).as_ref()));
        stream.write_all(b"?").await.unwrap();
        assert_eq!(stream.read_u8().await.unwrap(), b'!');
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(server, client)
    })
    .await
    .unwrap();
}
