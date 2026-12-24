#[cfg(target_os = "macos")]
mod bonjour;

#[cfg(target_os = "macos")]
pub use bonjour::Advertisement;
#[cfg(not(target_os = "macos"))]
pub struct Advertisement;

use crate::application::{ClipboardAccess, Session};
use crate::domain::{hex, lower_hex};
use crate::infrastructure::private::{self, open_private, read_private, write_private};
use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io;
use std::net::SocketAddrV4;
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
    session: Arc<Session>,
    state: Mutex<State>,
    _lock: File,
}

#[derive(Default)]
struct State {
    invite: Option<Invite>,
    trusted: Vec<Trusted>,
}

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum Trusted {
    Device {
        hash: Hash,
        name: Option<String>,
        #[serde(default)]
        clipboard: bool,
    },
    Legacy(Hash),
}

impl Trusted {
    fn hash(&self) -> &Hash {
        match self {
            Self::Device { hash, .. } | Self::Legacy(hash) => hash,
        }
    }

    fn name(&self) -> Option<&str> {
        match self {
            Self::Device { name, .. } => name.as_deref(),
            Self::Legacy(_) => None,
        }
    }

    fn clipboard(&self) -> bool {
        matches!(
            self,
            Self::Device {
                clipboard: true,
                ..
            }
        )
    }

    fn id(&self) -> String {
        hex(&self.hash()[..16])
    }

    fn display_name(&self, id: &str) -> String {
        self.name()
            .map(str::to_owned)
            .unwrap_or_else(|| format!("Android {}", &id[..8]))
    }

    fn register(&self, session: &Session) {
        let id = self.id();
        let name = self.display_name(&id);
        session.register_device(id, name);
    }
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
    pub fn open(session: Arc<Session>) -> io::Result<Self> {
        Self::open_at(private::support_directory()?, session)
    }

    pub(super) fn open_at(directory: PathBuf, session: Arc<Session>) -> io::Result<Self> {
        let directory = private::directory(directory)?;
        let lock = open_private(&directory.join(".companion-lock"), true)?;
        lock.try_lock().map_err(io::Error::from)?;

        let key = KeyMaterial::load_or_create(&directory.join(IDENTITY_FILE))?;
        let pin = hex(&hash(&key.certificate));
        let tls = key.into_acceptor()?;
        let trusted: Vec<Trusted> = read_private(&directory.join(TRUST_FILE))?.unwrap_or_default();
        for device in &trusted {
            device.register(&session);
        }
        Ok(Self {
            tls,
            pin,
            directory,
            session,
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

    #[cfg(test)]
    pub(super) fn test_connector(&self) -> tokio_rustls::TlsConnector {
        let key: KeyMaterial = read_private(&self.directory.join(IDENTITY_FILE))
            .unwrap()
            .unwrap();
        let mut roots = rustls::RootCertStore::empty();
        roots.add(key.certificate.into()).unwrap();
        let config = rustls::ClientConfig::builder_with_provider(tls_provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        tokio_rustls::TlsConnector::from(Arc::new(config))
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

    pub fn pair(&self, code: &str, name: Option<String>) -> io::Result<Option<String>> {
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
        state.trusted.push(Trusted::Device {
            hash: hash(token.as_bytes()),
            name,
            clipboard: false,
        });
        if let Err(err) = write_private(&self.directory.join(TRUST_FILE), &state.trusted) {
            state.trusted.pop();
            return Err(err);
        }
        state.trusted.last().unwrap().register(&self.session);
        state.invite = None;
        Ok(Some(token))
    }

    pub fn authenticate(&self, token: &str, name: Option<String>) -> io::Result<Option<String>> {
        if !lower_hex(token, 64) {
            return Ok(None);
        }
        let hash = hash(token.as_bytes());
        let mut state = self.state.lock().unwrap();
        let Some(index) = state.trusted.iter().position(|item| item.hash() == &hash) else {
            return Ok(None);
        };
        if let Some(name) = name
            && state.trusted[index].name() != Some(&name)
        {
            let clipboard = state.trusted[index].clipboard();
            self.update_device(&mut state, index, Some(name), clipboard)?;
            state.trusted[index].register(&self.session);
        }
        Ok(Some(state.trusted[index].id()))
    }

    fn update_device(
        &self,
        state: &mut State,
        index: usize,
        name: Option<String>,
        clipboard: bool,
    ) -> io::Result<()> {
        let hash = *state.trusted[index].hash();
        let previous = std::mem::replace(
            &mut state.trusted[index],
            Trusted::Device {
                hash,
                name,
                clipboard,
            },
        );
        if let Err(err) = write_private(&self.directory.join(TRUST_FILE), &state.trusted) {
            state.trusted[index] = previous;
            return Err(err);
        }
        Ok(())
    }

    #[cfg(any(target_os = "macos", test))]
    pub fn trusted(&self, token: &str) -> bool {
        lower_hex(token, 64) && {
            let hash = hash(token.as_bytes());
            self.state
                .lock()
                .unwrap()
                .trusted
                .iter()
                .any(|device| device.hash() == &hash)
        }
    }

    pub fn forget(&self) -> io::Result<()> {
        let mut state = self.state.lock().unwrap();
        if !state.trusted.is_empty() {
            write_private(&self.directory.join(TRUST_FILE), &[] as &[Trusted])?;
        }
        *state = State::default();
        self.session.forget_devices();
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

impl ClipboardAccess for Identity {
    fn clipboard_allowed(&self, id: &str) -> bool {
        self.state
            .lock()
            .unwrap()
            .trusted
            .iter()
            .any(|device| device.clipboard() && device.id() == id)
    }

    #[cfg(any(target_os = "macos", test))]
    fn toggle_clipboard(&self, id: &str) -> io::Result<()> {
        let mut state = self.state.lock().unwrap();
        let index = state
            .trusted
            .iter()
            .position(|device| device.id() == id)
            .ok_or(io::ErrorKind::NotFound)?;
        let device = &state.trusted[index];
        let name = device.name().map(str::to_owned);
        let allow = !device.clipboard();
        self.update_device(&mut state, index, name, allow)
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

#[cfg(test)]
mod tests;
