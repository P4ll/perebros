mod direct;
mod drive;
mod photos;
mod preview;
mod request;
mod response;
mod routes;
mod secure;
mod sync;
#[cfg(test)]
mod tests;

use crate::application::{DesktopActions, Session};
use crate::domain::{Peer, secret};
use crate::infrastructure::{stream::timed, system};
use crate::uploads::Uploads;
use secure::Identity;
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

type Client<S> = BufReader<S>;

struct Services {
    session: Arc<Session>,
    identity: Option<Arc<Identity>>,
    revoked: watch::Sender<()>,
    uploads: Uploads,
    direct: direct::Direct,
    native: Option<DesktopActions>,
}

pub struct Server {
    pub desktop: String,
    services: Arc<Services>,
    tasks: JoinSet<()>,
}

impl Server {
    #[cfg(target_os = "macos")]
    pub fn clipboard_access(&self) -> Option<Arc<dyn crate::application::ClipboardAccess>> {
        Some(self.services.identity.as_ref()?.clone())
    }

    pub async fn shutdown(mut self) -> io::Result<()> {
        self.tasks.shutdown().await;
        self.services.direct.restore().await
    }
}

struct Endpoint {
    host: String,
    peer: Peer,
    prefix: String,
    services: Arc<Services>,
}

pub async fn start(
    device: Option<String>,
    session: Arc<Session>,
    native: Option<DesktopActions>,
) -> io::Result<Server> {
    let desktop = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let addr = desktop.local_addr()?;
    let identity = Identity::open(session.clone())
        .map(Arc::new)
        .map_err(|e| eprintln!("Android pairing unavailable: {e}"))
        .ok();
    let services = Arc::new(Services {
        session,
        identity,
        revoked: watch::Sender::new(()),
        uploads: Uploads::default(),
        direct: direct::Direct::default(),
        native,
    });
    let mut tasks = JoinSet::new();
    tasks.spawn(serve(desktop, Peer::Desktop, "/".into(), services.clone()));
    let mut mobile = Mobile {
        services: services.clone(),
        port: if device.is_some() { addr.port() } else { 0 },
        listeners: JoinSet::new(),
    };
    if let Some(device) = device {
        if let Some(ip) = system::wifi_address(&device)? {
            mobile.bind(ip).await?;
        }
        tasks.spawn(mobile.monitor(device));
    } else {
        mobile.bind(Ipv4Addr::LOCALHOST).await?;
        tasks.spawn(async move {
            mobile.listeners.join_next().await;
        });
    }
    Ok(Server {
        desktop: format!("http://{addr}/"),
        services,
        tasks,
    })
}

struct Mobile {
    services: Arc<Services>,
    port: u16,
    listeners: JoinSet<()>,
}

impl Mobile {
    async fn disconnect(&mut self) {
        self.services.session.set_phone(None);
        if let Some(identity) = &self.services.identity {
            identity.cancel_invite();
        }
        // Dropping the previous accept loop also cancels its keep-alive and SSE connections.
        self.listeners.shutdown().await;
    }

    async fn bind(&mut self, ip: Ipv4Addr) -> io::Result<()> {
        let listener = TcpListener::bind((ip, self.port)).await?;
        self.port = listener.local_addr()?.port();
        let addr = SocketAddrV4::new(ip, self.port);
        let prefix = format!("/{}/", secret());
        let url = format!("http://{addr}{prefix}");
        let services = self.services.clone();
        self.listeners.spawn(async move {
            let _advertisement = services
                .identity
                .as_ref()
                .filter(|_| !ip.is_loopback())
                .and_then(|identity| {
                    identity
                        .advertise(addr)
                        .map_err(|e| eprintln!("Bonjour unavailable: {e}"))
                        .ok()
                });
            serve(listener, Peer::Phone, prefix, services).await;
        });
        self.services.session.set_phone(Some((addr, url)));
        Ok(())
    }

    async fn monitor(mut self, device: String) {
        loop {
            system::NETWORK_CHANGED.notified().await;
            self.disconnect().await;
            // Link and DHCP can change several times during one association.
            while timeout(
                Duration::from_millis(250),
                system::NETWORK_CHANGED.notified(),
            )
            .await
            .is_ok()
            {}
            match system::wifi_address(&device) {
                Ok(Some(ip)) => {
                    if let Err(e) = self.bind(ip).await {
                        eprintln!("Could not listen on Wi-Fi: {e}");
                    }
                }
                Ok(None) => (),
                Err(e) => eprintln!("Could not read Wi-Fi address: {e}"),
            }
        }
    }
}

async fn serve(listener: TcpListener, peer: Peer, prefix: String, services: Arc<Services>) {
    let endpoint = Arc::new(Endpoint {
        host: listener.local_addr().unwrap().to_string(),
        peer,
        prefix,
        services,
    });
    let mut clients = JoinSet::new();
    loop {
        tokio::select! {
            Some(_) = clients.join_next(), if !clients.is_empty() => (),
            socket = listener.accept(), if clients.len() < 64 => {
                let Ok((stream, _)) = socket else {
                    sleep(Duration::from_millis(100)).await;
                    continue;
                };
                let endpoint = endpoint.clone();
                clients.spawn(async move {
                    let _ = stream.set_nodelay(true);
                    let _ = endpoint.handle(stream).await;
                });
            }
        }
    }
}

impl Endpoint {
    async fn handle(&self, stream: TcpStream) -> io::Result<()> {
        if self.peer == Peer::Phone {
            let mut first = [0];
            timed(stream.peek(&mut first)).await?;
            // A TLS handshake and an HTTP method cannot have the same first byte.
            if first[0] == 0x16 {
                let Some(identity) = &self.services.identity else {
                    return Ok(());
                };
                let mut revoked = self.services.revoked.subscribe();
                let mut client = BufReader::new(timed(identity.accept(stream)).await?);
                tokio::select! {
                    biased;
                    _ = revoked.changed() => return Ok(()),
                    result = self.connection(&mut client, Some(identity)) => result?,
                }
                return timed(client.get_mut().shutdown()).await;
            }
        }
        self.connection(&mut BufReader::new(stream), None).await
    }
}
