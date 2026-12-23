mod request;
mod response;
mod routes;

use crate::application::Session;
use crate::domain::{Peer, secret};
use std::io;
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::BufReader;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::time::sleep;

type Client = BufReader<TcpStream>;

pub struct Urls {
    pub desktop: String,
    pub phone: String,
}

enum Access {
    Desktop { pair: Vec<u8>, choose: Option<fn()> },
    Phone { prefix: String },
}

impl Access {
    fn peer(&self) -> Peer {
        match self {
            Self::Desktop { .. } => Peer::Desktop,
            Self::Phone { .. } => Peer::Phone,
        }
    }

    fn prefix(&self) -> &str {
        match self {
            Self::Desktop { .. } => "/",
            Self::Phone { prefix } => prefix,
        }
    }
}

struct Endpoint {
    host: String,
    access: Access,
    session: Arc<Session>,
}

pub async fn start(ip: Ipv4Addr, session: Arc<Session>, choose: Option<fn()>) -> io::Result<Urls> {
    let phone = TcpListener::bind((ip, 0)).await?;
    let addr = phone.local_addr()?;
    let port = if ip.is_loopback() { 0 } else { addr.port() };
    let desktop = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
    let prefix = format!("/{}/", secret());
    let urls = Urls {
        desktop: format!("http://{}/", desktop.local_addr()?),
        phone: format!("http://{addr}{prefix}"),
    };
    let pair = serde_json::to_vec(&serde_json::json!({
        "url": urls.phone, "qr": crate::qr::svg(&urls.phone), "native": choose.is_some(),
    }))?;
    tokio::spawn(serve(
        desktop,
        Access::Desktop { pair, choose },
        session.clone(),
    ));
    tokio::spawn(serve(phone, Access::Phone { prefix }, session));
    Ok(urls)
}

async fn serve(listener: TcpListener, access: Access, session: Arc<Session>) {
    let endpoint = Arc::new(Endpoint {
        host: listener.local_addr().unwrap().to_string(),
        access,
        session,
    });
    let limit = Arc::new(Semaphore::new(64));
    loop {
        let permit = limit.clone().acquire_owned().await.unwrap();
        let Ok((stream, _)) = listener.accept().await else {
            sleep(Duration::from_millis(100)).await;
            continue;
        };
        let endpoint = endpoint.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let _ = stream.set_nodelay(true);
            let _ = endpoint.connection(&mut BufReader::new(stream)).await;
        });
    }
}
