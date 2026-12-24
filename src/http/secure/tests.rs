use super::*;
use std::os::unix::fs::symlink;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsConnector;

const ADDR: SocketAddrV4 = SocketAddrV4::new(std::net::Ipv4Addr::LOCALHOST, 4343);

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
    let identity = Identity::open_at(directory.clone()).unwrap();
    let first = identity.invite(ADDR);
    assert!(first.starts_with("perebros://127.0.0.1:4343/"));
    assert!(lower_hex(pin(&first), 64));
    assert!(lower_hex(code(&first), 32));
    assert!(!identity.trusted(code(&first)));
    let a = identity.pair(code(&first)).unwrap().unwrap();
    let b = identity
        .pair(code(&identity.invite(ADDR)))
        .unwrap()
        .unwrap();
    assert!(a != b && lower_hex(&a, 64) && lower_hex(&b, 64));
    assert!(identity.trusted(&a) && identity.trusted(&b));
    let pending = identity.invite(ADDR);
    drop(identity);

    let identity = Identity::open_at(directory.clone()).unwrap();
    assert!(identity.trusted(&a) && identity.trusted(&b));
    assert!(identity.pair(code(&pending)).unwrap().is_none());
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
    assert!(identity.pair(code(&latest)).unwrap().is_none());
    assert!(!identity.trusted(&a) && !identity.trusted(&b));
    drop(identity);

    let identity = Identity::open_at(directory).unwrap();
    assert!(!identity.trusted(&a) && !identity.trusted(&b));
    let new = identity
        .pair(code(&identity.invite(ADDR)))
        .unwrap()
        .unwrap();
    assert!(identity.trusted(&new));
}

#[test]
fn invitation_rotates_expires_cancels_and_cannot_be_replayed() {
    let temp = tempfile::tempdir().unwrap();
    let identity = Identity::open_at(temp.path().join("Perebros")).unwrap();
    let replaced = identity.invite(ADDR);
    let cancelled = identity.invite(ADDR);
    assert!(identity.pair(code(&replaced)).unwrap().is_none());
    identity.cancel_invite();
    assert!(identity.pair(code(&cancelled)).unwrap().is_none());
    let expired = identity.invite_at(ADDR, Instant::now() - Duration::from_secs(120));
    assert!(identity.pair(code(&expired)).unwrap().is_none());
    let active = identity.invite(ADDR);
    assert!(identity.pair("invalid").unwrap().is_none());
    std::thread::scope(|scope| {
        let first = scope.spawn(|| identity.pair(code(&active)).unwrap());
        let second = identity.pair(code(&active)).unwrap();
        let first = first.join().unwrap();
        assert!(first.is_some() ^ second.is_some());
        assert!(identity.trusted(&first.or(second).unwrap()));
    });
    assert!(identity.pair(code(&active)).unwrap().is_none());
}

#[test]
fn failed_trust_write_does_not_spend_the_invite() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("Perebros");
    let identity = Identity::open_at(directory.clone()).unwrap();
    let pending = identity.invite(ADDR);
    let trust = directory.join(TRUST_FILE);
    fs::create_dir(&trust).unwrap();
    assert!(identity.pair(code(&pending)).is_err());
    fs::remove_dir(trust).unwrap();
    let token = identity.pair(code(&pending)).unwrap().unwrap();
    assert!(identity.trusted(&token));
}

#[test]
fn refuses_unsafe_storage_paths_and_concurrent_trust_writers() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("Perebros");
    let identity = Identity::open_at(directory.clone()).unwrap();
    assert!(Identity::open_at(directory.clone()).is_err());
    drop(identity);
    fs::set_permissions(&directory, Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        Identity::open_at(directory.clone()).err().unwrap().kind(),
        io::ErrorKind::PermissionDenied
    );
    fs::set_permissions(&directory, Permissions::from_mode(0o700)).unwrap();
    let key = directory.join(IDENTITY_FILE);
    let original = directory.join("original");
    fs::rename(&key, &original).unwrap();
    symlink(&original, &key).unwrap();
    assert!(Identity::open_at(directory.clone()).is_err());
    assert!(key.is_symlink());
    assert!(original.is_file());
}

#[tokio::test]
async fn tls_grants_a_connection_for_the_certificate_in_the_invite() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("Perebros");
    let identity = Identity::open_at(directory.clone()).unwrap();
    let listener = TcpListener::bind((*ADDR.ip(), 0)).await.unwrap();
    let std::net::SocketAddr::V4(addr) = listener.local_addr().unwrap() else {
        unreachable!()
    };
    let invite = identity.invite(addr);
    let material = read_private::<KeyMaterial>(&directory.join(IDENTITY_FILE))
        .unwrap()
        .unwrap();
    let mut roots = rustls::RootCertStore::empty();
    roots.add(material.certificate.into()).unwrap();
    let config = rustls::ClientConfig::builder_with_provider(tls_provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let connector = TlsConnector::from(Arc::new(config));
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
