#[cfg(target_os = "macos")]
mod link;

use super::request::Request;
use super::response::reject;
use super::{Client, Services};
use crate::infrastructure::stream::{Transport, timed};
use std::io;
use std::net::Ipv4Addr;
use std::sync::Arc;
use tokio::sync::{RwLock, watch};

struct Lease {
    owner: String,
    activity: watch::Sender<usize>,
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
        let group = if req.path == "direct" {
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
            use std::time::Duration;
            use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
            let Ok(lease) = self.0.clone().try_write_owned() else {
                return reject(client, "409 Conflict").await;
            };
            if let Some(group) = &group {
                if lease.is_some() {
                    return reject(client, "409 Conflict").await;
                }
                // Do not switch for a phone that has already left or given up.
                let approved = tokio::select! {
                    biased;
                    _ = client.fill_buf() => return Ok(()),
                    _ = tokio::time::sleep(Duration::from_secs(90)) => false,
                    ok = crate::desktop::confirm_direct(group.ssid.clone()) => ok,
                };
                if !approved {
                    return reject(client, "403 Forbidden").await;
                }
            } else if lease.as_ref().is_none_or(|l| l.owner != token) {
                return reject(client, "403 Forbidden").await;
            }
            // The acknowledgement must leave over the original network before switching away.
            let socket = client.get_mut();
            timed(socket.write_all(
                b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            ))
            .await?;
            timed(socket.flush()).await?;
            tokio::spawn(link::switch(
                services.clone(),
                lease,
                group,
                token.to_owned(),
            ));
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (token, group);
            reject(client, "409 Conflict").await
        }
    }
}
