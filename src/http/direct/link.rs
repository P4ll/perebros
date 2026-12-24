use super::{Group, Lease, Services};
use crate::{desktop, infrastructure::system::NETWORK_CHANGED};
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::sync::{OwnedRwLockWriteGuard, watch};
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
    if let Err(e) = desktop::join_direct(group.ssid, group.password).await {
        eprintln!("Could not join Wi-Fi Direct: {e}");
        restore().await;
        return;
    }
    let (activity, mut rx) = watch::channel(0);
    *lease = Some(Lease { owner, activity });
    drop(lease);
    NETWORK_CHANGED.notify_one();
    tokio::select! {
        _ = timeout(Duration::from_secs(30), announce(&services, group.owner)) => (),
        _ = rx.changed() => (),
    }
    restore_when_idle(&services, rx).await;
}

// The phone may not run Bonjour on its group-owner interface. This hint contains no secrets.
async fn announce(services: &Services, owner: Ipv4Addr) {
    let mut states = services.session.subscribe();
    loop {
        let addr = states.borrow_and_update().phone_addr();
        if let Some(addr) = addr
            .filter(|addr| addr.ip().octets()[..3] == owner.octets()[..3] && *addr.ip() != owner)
            && let Ok(socket) = UdpSocket::bind((*addr.ip(), 0)).await
        {
            let message = format!("Perebros/1 {}", addr.port());
            loop {
                let _ = socket.send_to(message.as_bytes(), (owner, 45437)).await;
                tokio::select! {
                    _ = states.changed() => break,
                    _ = sleep(Duration::from_millis(500)) => (),
                }
            }
        } else if states.changed().await.is_err() {
            return;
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
