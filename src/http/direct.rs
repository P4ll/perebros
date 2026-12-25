#[cfg(target_os = "macos")]
mod link;

use super::request::Request;
use super::response::reject;
use super::{Client, Services};
use crate::infrastructure::stream::Transport;
#[cfg(target_os = "macos")]
use crate::infrastructure::stream::timed;
use std::io;
use std::net::Ipv4Addr;
use std::sync::Arc;
#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::{RwLock, watch};

struct Lease {
    owner: String,
    activity: watch::Sender<usize>,
    #[cfg(target_os = "macos")]
    claim: Option<Claim>,
}

#[cfg(target_os = "macos")]
struct Claim {
    ssid: String,
    open: Option<tokio::sync::oneshot::Sender<tokio::sync::oneshot::Receiver<()>>>,
}

#[derive(Default)]
pub(super) struct Direct(Arc<RwLock<Option<Lease>>>);

pub(super) struct Activity(watch::Sender<usize>);

impl Drop for Activity {
    fn drop(&mut self) {
        self.0.send_modify(|n| *n -= 1);
    }
}

struct Group {
    ssid: String,
    password: String,
    owner: Ipv4Addr,
}

impl Group {
    fn parse(req: &Request<'_>) -> Option<Self> {
        let ssid = req.header("X-Network")?;
        let password = req.header("X-Passphrase")?;
        let owner: Ipv4Addr = req.header("X-Owner")?.parse().ok()?;
        if !ssid.starts_with("DIRECT-")
            || !(9..=32).contains(&ssid.len())
            || !ssid
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            || !(8..=63).contains(&password.len())
            || !password.bytes().all(|b| b.is_ascii_alphanumeric())
            || !owner.is_private()
            || matches!(owner.octets()[3], 0 | 255)
        {
            return None;
        }
        Some(Self {
            ssid: ssid.into(),
            password: password.into(),
            owner,
        })
    }
}

impl Direct {
    pub fn activity(&self, token: &str) -> Option<Activity> {
        // An unanswered consent panel must not stall other paired phones.
        let lease = self.0.try_read().ok()?;
        let lease = lease.as_ref().filter(|lease| lease.owner == token)?;
        lease.activity.send_modify(|n| *n += 1);
        Some(Activity(lease.activity.clone()))
    }

    pub async fn restore(&self) -> io::Result<()> {
        let mut lease = self.0.write().await;
        lease.take();
        // CoreWLAN can still be finishing an association after its HTTP request was cancelled.
        #[cfg(target_os = "macos")]
        crate::desktop::restore_wifi().await?;
        Ok(())
    }

    pub async fn handle(
        &self,
        client: &mut Client<impl Transport>,
        services: &Arc<Services>,
        req: &Request<'_>,
        token: &str,
    ) -> io::Result<()> {
        let staged = req.path == "direct/prepare";
        let group = if staged || req.path == "direct" {
            if staged && (req.header("Content-Length") != Some("1") || !req.expects_continue()) {
                return reject(client, "400 Bad Request").await;
            }
            let Some(group) = Group::parse(req) else {
                return reject(client, "400 Bad Request").await;
            };
            Some(group)
        } else {
            None
        };
        if services.native.is_none() {
            return reject(client, "409 Conflict").await;
        }
        #[cfg(target_os = "macos")]
        {
            if req.path == "direct/lease" {
                return self.hold(client, req, token).await;
            }
            let Ok(lease) = self.0.clone().try_write_owned() else {
                return reject(client, "409 Conflict").await;
            };
            if let Some(group) = &group {
                if lease.is_some() {
                    return reject(client, "409 Conflict").await;
                }
                if !authorize(
                    client,
                    staged,
                    crate::desktop::confirm_direct(group.ssid.clone(), staged),
                )
                .await?
                {
                    return Ok(());
                }
            } else if lease
                .as_ref()
                .is_none_or(|l| l.owner != token || l.claim.is_some())
            {
                return reject(client, "403 Forbidden").await;
            }
            // The acknowledgement must leave over the original network before switching away.
            send_head(client, ACCEPTED).await?;
            let guard = staged.then(Association::new);
            tokio::spawn(link::switch(
                services.clone(),
                lease,
                group,
                token.to_owned(),
                guard.as_ref().map(|guard| guard.0.clone()),
            ));
            if let Some(_guard) = guard {
                use std::time::Duration;
                use tokio::io::AsyncBufReadExt;
                // Ending the LAN connection before association cancels the pending switch.
                let _ = tokio::time::timeout(Duration::from_secs(45), client.fill_buf()).await;
            }
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (token, group);
            reject(client, "409 Conflict").await
        }
    }

    #[cfg(target_os = "macos")]
    async fn hold(
        &self,
        client: &mut Client<impl Transport>,
        req: &Request<'_>,
        token: &str,
    ) -> io::Result<()> {
        use tokio::sync::oneshot;
        if req.header("Upgrade") != Some("perebros-direct") || req.header("X-Network").is_none() {
            return reject(client, "400 Bad Request").await;
        }
        let ssid = req.header("X-Network");
        let matches = |lease: &Lease| {
            lease.owner == token
                && lease
                    .claim
                    .as_ref()
                    .is_some_and(|claim| ssid == Some(claim.ssid.as_str()) && claim.open.is_some())
        };
        {
            let Ok(lease) = self.0.try_read() else {
                return reject(client, "409 Conflict").await;
            };
            if !lease.as_ref().is_some_and(matches) {
                eprintln!("Wi-Fi Direct: authenticated lease request did not match an open claim");
                return reject(client, "403 Forbidden").await;
            }
        }
        let (release, released) = oneshot::channel();
        let result = heartbeat(client, async || {
            // A DHCP probe that disconnects after 101 must not consume the only claim.
            let mut lease = self.0.write().await;
            lease
                .as_mut()
                .filter(|lease| matches(lease))
                .and_then(|lease| lease.claim.as_mut())
                .and_then(|claim| claim.open.take())
                .is_some_and(|open| open.send(released).is_ok())
        })
        .await;
        drop(release);
        if let Err(error) = &result {
            eprintln!("Wi-Fi Direct: lease reply failed ({:?})", error.kind());
        }
        result
    }
}

#[cfg(target_os = "macos")]
struct Association(Arc<AtomicBool>);

#[cfg(target_os = "macos")]
impl Association {
    fn new() -> Self {
        Self(Arc::new(AtomicBool::new(true)))
    }
}

#[cfg(target_os = "macos")]
impl Drop for Association {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

#[cfg(target_os = "macos")]
const ACCEPTED: &[u8] = b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

#[cfg(target_os = "macos")]
async fn send_head(client: &mut Client<impl Transport>, head: &[u8]) -> io::Result<()> {
    use tokio::io::AsyncWriteExt;
    timed(client.get_mut().write_all(head)).await?;
    timed(client.get_mut().flush()).await
}

#[cfg(target_os = "macos")]
async fn authorize(
    client: &mut Client<impl Transport>,
    staged: bool,
    confirm: impl Future<Output = bool>,
) -> io::Result<bool> {
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt};
    use tokio::time::{sleep, timeout};

    let approved = tokio::select! {
        biased;
        _ = client.fill_buf() => return Ok(false),
        _ = sleep(Duration::from_secs(90)) => false,
        ok = confirm => ok,
    };
    if !approved {
        reject(client, "403 Forbidden").await?;
        return Ok(false);
    }
    if !staged {
        return Ok(true);
    }
    // Consent alone cannot move the Mac. The same LAN connection must commit the handoff.
    super::response::send_continue(client).await?;
    Ok(matches!(
        timeout(Duration::from_secs(90), client.read_u8()).await,
        Ok(Ok(b'1'))
    ))
}

#[cfg(target_os = "macos")]
async fn heartbeat(
    client: &mut Client<impl Transport>,
    activate: impl AsyncFnOnce() -> bool,
) -> io::Result<()> {
    use std::time::Duration;
    use tokio::io::AsyncReadExt;
    use tokio::time::timeout;

    send_head(client, b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: perebros-direct\r\n\r\n").await?;
    if matches!(
        timeout(Duration::from_secs(8), client.read_u8()).await,
        Ok(Ok(b'1'))
    ) && activate().await
    {
        loop {
            send_head(client, b"1").await?;
            if !matches!(
                timeout(Duration::from_secs(8), client.read_u8()).await,
                Ok(Ok(b'1'))
            ) {
                break;
            }
        }
    }
    Ok(())
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::oneshot;
    use tokio::time::timeout;

    async fn sockets() -> (Client<TcpStream>, TcpStream) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let phone = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (mac, _) = listener.accept().await.unwrap();
        (Client::new(mac), phone)
    }

    #[tokio::test]
    async fn closing_lan_cancels_unanswered_prompt_without_committing() {
        let (mut mac, phone) = sockets().await;
        let (approve, answer) = oneshot::channel();
        let (prompting, shown) = oneshot::channel();
        let consent = async {
            prompting.send(()).unwrap();
            answer.await.unwrap_or(false)
        };
        let (commit, ()) = timeout(Duration::from_secs(2), async {
            let mut approve = approve;
            tokio::join!(authorize(&mut mac, true, consent), async {
                shown.await.unwrap();
                drop(phone);
                approve.closed().await;
                assert!(approve.send(true).is_err());
            })
        })
        .await
        .unwrap();
        assert!(!commit.unwrap());
    }

    #[tokio::test]
    async fn affirmative_consent_does_not_switch_a_finished_phone() {
        for continued in [false, true] {
            let (mut mac, mut phone) = sockets().await;
            let android = async {
                let mut head = [0; 25];
                phone.read_exact(&mut head).await.unwrap();
                assert_eq!(&head, b"HTTP/1.1 100 Continue\r\n\r\n");
                if continued {
                    phone.write_all(b"1").await.unwrap();
                }
                drop(phone);
            };
            let (commit, ()) = timeout(Duration::from_secs(2), async {
                tokio::join!(authorize(&mut mac, true, async { true }), android)
            })
            .await
            .unwrap();
            assert_eq!(commit.unwrap(), continued);
        }
    }

    #[tokio::test]
    async fn refusal_never_accepts_and_legacy_clients_do_not_send_a_commit() {
        let (mut mac, mut phone) = sockets().await;
        assert!(!authorize(&mut mac, true, async { false }).await.unwrap());
        drop(mac);
        let mut response = String::new();
        phone.read_to_string(&mut response).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 403 "));
        let (mut mac, _phone) = sockets().await;
        assert!(authorize(&mut mac, false, async { true }).await.unwrap());
    }

    #[tokio::test]
    async fn a_lost_probe_cannot_consume_the_lease_and_a_live_claim_ends_on_disconnect() {
        let mut claimed = false;
        for claim in [false, true] {
            let (mut mac, mut phone) = sockets().await;
            let android = async {
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    head.push(phone.read_u8().await.unwrap());
                }
                assert!(head.starts_with(b"HTTP/1.1 101 "));
                if claim {
                    phone.write_all(b"1").await.unwrap();
                    assert_eq!(phone.read_u8().await.unwrap(), b'1');
                }
                drop(phone);
            };
            let (released, ()) = timeout(Duration::from_secs(2), async {
                tokio::join!(
                    heartbeat(&mut mac, async || {
                        assert!(!claimed);
                        claimed = true;
                        true
                    }),
                    android
                )
            })
            .await
            .unwrap();
            released.unwrap();
            assert_eq!(claimed, claim);
        }
    }
}
