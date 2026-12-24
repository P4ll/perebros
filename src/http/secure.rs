#[cfg(target_os = "macos")]
mod bonjour;

#[cfg(target_os = "macos")]
pub use bonjour::Advertisement;
#[cfg(not(target_os = "macos"))]
pub struct Advertisement;

use crate::domain::lower_hex;
use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::fs::{self, DirBuilder, File, Metadata, OpenOptions, Permissions};
use std::io;
use std::net::SocketAddrV4;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use tokio::net::TcpStream;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use tokio_rustls::{TlsAcceptor, rustls, server::TlsStream};

const INVITE_TTL: Duration = Duration::from_secs(120);
const IDENTITY_FILE: &str = "identity.json";
const TRUST_FILE: &str = "trusted-devices.json";
const CERT_NAME: &str = "perebros.local";
type Hash = [u8; 32];

pub struct Identity {
    tls: TlsAcceptor,
    pin: String,
    directory: PathBuf,
    state: Mutex<State>,
    _lock: File,
}

#[derive(Default)]
struct State {
    invite: Option<Invite>,
    trusted: Vec<Hash>,
}

struct Invite {
    hash: Hash,
    expires: Instant,
}

#[derive(Serialize, Deserialize)]
struct KeyMaterial {
    certificate: Vec<u8>,
    private_key: Vec<u8>,
}

impl KeyMaterial {
    fn load_or_create(path: &Path) -> io::Result<Self> {
        if let Some(key) = read_private(path)? {
            return Ok(key);
        }
        let rcgen::CertifiedKey { cert, signing_key } =
            rcgen::generate_simple_self_signed(vec![CERT_NAME.into()]).map_err(io::Error::other)?;
        let key = Self {
            certificate: cert.der().to_vec(),
            private_key: signing_key.serialize_der(),
        };
        write_private(path, &key)?;
        Ok(key)
    }

    fn into_acceptor(self) -> io::Result<TlsAcceptor> {
        let config = rustls::ServerConfig::builder_with_provider(tls_provider())
            .with_safe_default_protocol_versions()
            .map_err(io::Error::other)?
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(self.certificate)],
                PrivatePkcs8KeyDer::from(self.private_key).into(),
            )
            .map_err(io::Error::other)?;
        Ok(TlsAcceptor::from(Arc::new(config)))
    }
}

impl Identity {
    pub fn open() -> io::Result<Self> {
        let support = std::env::home_dir()
            .ok_or_else(|| io::Error::other("Home directory not found"))?
            .join("Library/Application Support");
        fs::create_dir_all(&support)?;
        Self::open_at(support.join("Perebros"))
    }

    fn open_at(directory: PathBuf) -> io::Result<Self> {
        match DirBuilder::new().mode(0o700).create(&directory) {
            Ok(()) => (),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => (),
            Err(err) => return Err(err),
        }
        let metadata = fs::symlink_metadata(&directory)?;
        require_private(&metadata, metadata.is_dir())?;
        let lock = open_private(&directory.join(".companion-lock"), true)?;
        lock.try_lock().map_err(io::Error::from)?;

        let key = KeyMaterial::load_or_create(&directory.join(IDENTITY_FILE))?;
        let pin = hex(&hash(&key.certificate));
        let tls = key.into_acceptor()?;
        let trusted = read_private(&directory.join(TRUST_FILE))?.unwrap_or_default();
        Ok(Self {
            tls,
            pin,
            directory,
            state: Mutex::new(State {
                invite: None,
                trusted,
            }),
            _lock: lock,
        })
    }

    pub async fn accept(&self, tcp: TcpStream) -> io::Result<TlsStream<TcpStream>> {
        self.tls.accept(tcp).await
    }

    pub fn invite(&self, addr: SocketAddrV4) -> String {
        self.invite_at(addr, Instant::now())
    }

    fn invite_at(&self, addr: SocketAddrV4, now: Instant) -> String {
        let code = crate::domain::secret();
        self.state.lock().unwrap().invite = Some(Invite {
            hash: hash(code.as_bytes()),
            expires: now + INVITE_TTL,
        });
        format!("perebros://{addr}/{}/{code}", self.pin)
    }

    pub fn pair(&self, code: &str) -> io::Result<Option<String>> {
        if !lower_hex(code, 32) {
            return Ok(None);
        }
        let mut state = self.state.lock().unwrap();
        if !state.invite.as_ref().is_some_and(|invite| {
            Instant::now() < invite.expires && bool::from(invite.hash.ct_eq(&hash(code.as_bytes())))
        }) {
            return Ok(None);
        }

        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).map_err(|err| io::Error::other(err.to_string()))?;
        let token = hex(&bytes);
        state.trusted.push(hash(token.as_bytes()));
        if let Err(err) = write_private(&self.directory.join(TRUST_FILE), &state.trusted) {
            state.trusted.pop();
            return Err(err);
        }
        state.invite = None;
        Ok(Some(token))
    }

    pub fn trusted(&self, token: &str) -> bool {
        lower_hex(token, 64)
            && self
                .state
                .lock()
                .unwrap()
                .trusted
                .contains(&hash(token.as_bytes()))
    }

    pub fn forget(&self) -> io::Result<()> {
        let mut state = self.state.lock().unwrap();
        if !state.trusted.is_empty() {
            write_private(&self.directory.join(TRUST_FILE), &[] as &[Hash])?;
        }
        *state = State::default();
        Ok(())
    }

    pub fn cancel_invite(&self) {
        self.state.lock().unwrap().invite = None;
    }

    pub fn advertise(&self, addr: SocketAddrV4) -> io::Result<Advertisement> {
        #[cfg(target_os = "macos")]
        return Advertisement::register(addr, &self.pin);
        #[cfg(not(target_os = "macos"))]
        {
            let _ = addr;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Bonjour requires macOS",
            ))
        }
    }
}

#[allow(
    deprecated,
    reason = "Ring is the selected backend; post-quantum algorithms are not used"
)]
fn tls_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn hash(bytes: &[u8]) -> Hash {
    digest(&SHA256, bytes).as_ref().try_into().unwrap()
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut result = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        result.push(DIGITS[(byte >> 4) as usize].into());
        result.push(DIGITS[(byte & 0x0f) as usize].into());
    }
    result
}

fn require_private(metadata: &Metadata, expected_type: bool) -> io::Result<()> {
    if !expected_type
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o077 != 0
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Perebros companion storage must be private and owned by the current user",
        ));
    }
    Ok(())
}

fn open_private(path: &Path, create: bool) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(create)
        .create(create)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    require_private(&metadata, metadata.is_file())?;
    Ok(file)
}

fn read_private<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    match open_private(path, false) {
        Ok(file) => serde_json::from_reader(io::BufReader::new(file))
            .map(Some)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Invalid companion storage")),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

fn write_private(path: &Path, data: &(impl Serialize + ?Sized)) -> io::Result<()> {
    let mut temp = tempfile::Builder::new()
        .permissions(Permissions::from_mode(0o600))
        .tempfile_in(path.parent().unwrap())?;
    {
        use std::io::Write;
        let mut output = io::BufWriter::new(temp.as_file_mut());
        serde_json::to_writer(&mut output, data)?;
        output.flush()?;
    }
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests;
