use super::{Claim, Group, Lease, Services};
use crate::desktop;
use crate::infrastructure::system::{NETWORK_CHANGED, wifi_index};
use std::fmt;
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::os::fd::AsRawFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use tokio::sync::{OwnedRwLockWriteGuard, oneshot, watch};
use tokio::time::{sleep, timeout};

async fn restore() {
    if let Err(e) = desktop::restore_wifi().await {
        eprintln!("Could not restore Wi-Fi: {e}");
    }
}

pub(super) async fn switch(
    services: Arc<Services>,
    mut lease: OwnedRwLockWriteGuard<Option<Lease>>,
    group: Option<Group>,
    owner: String,
    association: Option<Arc<AtomicBool>>,
) {
    let Some(group) = group else {
        lease.take();
        restore().await;
        return;
    };
    if !services
        .identity
        .as_ref()
        .is_some_and(|id| id.trusted(&owner))
    {
        return;
    }
    let staged = association.is_some();
    let deadline = Instant::now() + Duration::from_secs(20);
    let wanted = move || {
        association
            .as_ref()
            .is_none_or(|connected| connected.load(Ordering::Acquire))
    };
    if let Err(e) = desktop::join_direct(group.ssid.clone(), group.password, deadline, wanted).await
    {
        if e.kind() != std::io::ErrorKind::Interrupted {
            eprintln!("Could not join Wi-Fi Direct: {e}");
        }
        restore().await;
        return;
    }
    let (activity, mut rx) = watch::channel(0);
    let (open, opened) = oneshot::channel();
    let claim = staged.then(|| Claim {
        ssid: group.ssid,
        open: Some(open),
    });
    *lease = Some(Lease {
        owner,
        activity,
        claim,
    });
    drop(lease);
    NETWORK_CHANGED.notify_one();
    let mut discovery = Discovery::NoListener;
    if staged {
        tokio::select! {
            biased;
            Ok(released) = opened => {
                eprintln!("Wi-Fi Direct: authenticated lease claimed");
                let _ = released.await;
            }
            _ = timeout(Duration::from_secs(40), announce(&services, group.owner, &mut discovery)) => {
                eprintln!("Wi-Fi Direct: no authenticated lease before timeout; {discovery}");
            }
        }
        restore_if_current(&services, &rx).await;
    } else {
        tokio::select! {
            _ = timeout(Duration::from_secs(30), announce(&services, group.owner, &mut discovery)) => {
                eprintln!("Wi-Fi Direct: no legacy connection before timeout; {discovery}");
            }
            _ = rx.changed() => (),
        }
        restore_when_idle(&services, rx).await;
    }
}

async fn restore_if_current(services: &Services, activity: &watch::Receiver<usize>) {
    let mut lease = services.direct.0.write().await;
    if lease
        .as_ref()
        .is_some_and(|lease| lease.activity.subscribe().same_channel(activity))
    {
        lease.take();
        restore().await;
    }
}

enum Discovery {
    NoListener,
    WrongSubnet,
    DatagramSent,
    Error(&'static str, io::Error),
}

impl fmt::Display for Discovery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoListener => f.write_str("no active IPv4 listener"),
            Self::WrongSubnet => f.write_str("listener is not on the Direct IPv4 subnet"),
            Self::DatagramSent => {
                f.write_str("UDP announcements accepted by the OS (delivery not confirmed)")
            }
            Self::Error(phase, error) => {
                write!(f, "{phase}: {:?}", error.kind())?;
                if let Some(errno) = error.raw_os_error() {
                    write!(f, " (errno {errno})")?;
                }
                if matches!(
                    error.raw_os_error(),
                    Some(libc::EHOSTUNREACH | libc::ENETUNREACH | libc::EACCES | libc::EPERM)
                ) {
                    f.write_str("; check routing and macOS Local Network access")?;
                }
                Ok(())
            }
        }
    }
}

fn announce_target(addr: Option<SocketAddrV4>, owner: Ipv4Addr) -> Result<SocketAddrV4, Discovery> {
    let addr = addr.ok_or(Discovery::NoListener)?;
    if addr.ip().octets()[..3] != owner.octets()[..3] || *addr.ip() == owner {
        return Err(Discovery::WrongSubnet);
    }
    Ok(addr)
}

fn announcement_socket(ip: Ipv4Addr, interface: u32) -> io::Result<UdpSocket> {
    let socket = std::net::UdpSocket::bind((ip, 0))?;
    // SAFETY: IP_BOUND_IF takes a C unsigned int interface index and only reads it during this call.
    let result = unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::IPPROTO_IP,
            libc::IP_BOUND_IF,
            std::ptr::from_ref(&interface).cast(),
            std::mem::size_of_val(&interface) as libc::socklen_t,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    socket.set_nonblocking(true)?;
    UdpSocket::from_std(socket)
}

// The DHCP client address can be read by recent Android versions; keep UDP for older clients.
async fn announce(services: &Services, owner: Ipv4Addr, discovery: &mut Discovery) {
    let mut states = services.session.subscribe();
    let mut source = None;
    let mut sender = None;
    loop {
        let addr = states.borrow_and_update().phone_addr();
        let addr = match announce_target(addr, owner) {
            Ok(addr) => addr,
            Err(reason) => {
                *discovery = reason;
                source = None;
                sender = None;
                if states.changed().await.is_err() {
                    return;
                }
                continue;
            }
        };
        if source != Some(addr) {
            source = Some(addr);
            sender = None;
        }
        if sender.is_none() {
            match wifi_index(*addr.ip()).and_then(|index| announcement_socket(*addr.ip(), index)) {
                Ok(socket) => sender = Some((socket, format!("Perebros/1 {}", addr.port()))),
                Err(error) => *discovery = Discovery::Error("UDP interface bind", error),
            }
        }
        if let Some((socket, message)) = &sender {
            *discovery = match socket.send_to(message.as_bytes(), (owner, 45437)).await {
                Ok(_) => Discovery::DatagramSent,
                Err(error) => Discovery::Error("UDP send", error),
            };
        }
        tokio::select! {
            result = states.changed() => if result.is_err() { return; },
            _ = sleep(Duration::from_millis(500)) => (),
        }
    }
}

// Return even when the phone dies before POST /restore. Never expire an active transfer.
async fn restore_when_idle(services: &Services, mut activity: watch::Receiver<usize>) {
    loop {
        let idle = *activity.borrow_and_update() == 0;
        if !idle {
            if activity.changed().await.is_err() {
                return;
            }
            continue;
        }
        match timeout(Duration::from_secs(90), activity.changed()).await {
            Ok(Ok(())) => continue,
            Ok(Err(_)) => return,
            Err(_) => (),
        }
        // Recheck ownership and activity after acquiring the lock: a request may have won the race.
        let mut lease = services.direct.0.write().await;
        if !lease
            .as_ref()
            .is_some_and(|l| l.activity.subscribe().same_channel(&activity))
        {
            return;
        }
        if !matches!(activity.has_changed(), Ok(false)) {
            continue;
        }
        lease.take();
        restore().await;
        return;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_reports_why_a_listener_cannot_announce_without_exposing_addresses() {
        let owner = Ipv4Addr::new(192, 168, 49, 1);
        let other = SocketAddrV4::new(Ipv4Addr::new(192, 168, 50, 38), 7123);
        assert!(matches!(
            announce_target(None, owner),
            Err(Discovery::NoListener)
        ));
        assert!(matches!(
            announce_target(Some(other), owner),
            Err(Discovery::WrongSubnet)
        ));
        assert!(matches!(
            announce_target(Some(SocketAddrV4::new(owner, 7123)), owner),
            Err(Discovery::WrongSubnet)
        ));
        let direct = SocketAddrV4::new(Ipv4Addr::new(192, 168, 49, 38), 7123);
        assert!(announce_target(Some(direct), owner).is_ok_and(|actual| actual == direct));
        for errno in [libc::EHOSTUNREACH, libc::EPERM] {
            let status = Discovery::Error("UDP send", io::Error::from_raw_os_error(errno));
            let message = status.to_string();
            assert!(message.contains(&format!("errno {errno}")));
            assert!(message.contains("Local Network"));
            assert!(!message.contains("192."));
        }
        let private = Discovery::Error("UDP interface bind", io::Error::other("private metadata"));
        assert!(!private.to_string().contains("private metadata"));
    }

    #[tokio::test]
    async fn fallback_datagram_uses_the_bound_interface() {
        let ip = Ipv4Addr::LOCALHOST;
        // SAFETY: the interface name is a static NUL-terminated C string.
        let index = unsafe { libc::if_nametoindex(c"lo0".as_ptr()) };
        assert_ne!(index, 0);
        let receiver = UdpSocket::bind((ip, 0)).await.unwrap();
        let sender = announcement_socket(ip, index).unwrap();
        sender
            .send_to(b"Perebros/1 7123", receiver.local_addr().unwrap())
            .await
            .unwrap();
        let mut data = [0; 32];
        let (size, from) = timeout(Duration::from_secs(2), receiver.recv_from(&mut data))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&data[..size], b"Perebros/1 7123");
        assert_eq!(from, sender.local_addr().unwrap());
    }
}
