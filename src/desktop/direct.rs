use std::io;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use objc2::rc::{Retained, autoreleasepool};
use objc2::{extern_class, extern_methods};
use objc2_foundation::{NSData, NSError, NSObject, NSSet, NSString};
use tokio::sync::Mutex;

use super::{location, prompt};

#[link(name = "CoreWLAN", kind = "framework")]
unsafe extern "C" {}

extern_class!(
    #[unsafe(super(NSObject))]
    struct CWWiFiClient;
);
extern_class!(
    #[unsafe(super(NSObject))]
    struct CWInterface;
);
extern_class!(
    #[unsafe(super(NSObject))]
    struct CWNetwork;
);

impl CWWiFiClient {
    extern_methods!(
        #[unsafe(method(sharedWiFiClient))]
        #[unsafe(method_family = none)]
        fn shared() -> Retained<Self>;

        #[unsafe(method(interfaceWithName:))]
        #[unsafe(method_family = none)]
        fn interface(&self, name: &NSString) -> Option<Retained<CWInterface>>;
    );
}

impl CWInterface {
    extern_methods!(
        #[unsafe(method(disassociate))]
        #[unsafe(method_family = none)]
        fn disassociate(&self);

        #[unsafe(method(powerOn))]
        #[unsafe(method_family = none)]
        fn power_on(&self) -> bool;

        #[unsafe(method(ssidData))]
        #[unsafe(method_family = none)]
        fn ssid(&self) -> Option<Retained<NSData>>;

        #[unsafe(method(scanForNetworksWithSSID:error:_))]
        #[unsafe(method_family = none)]
        fn scan(&self, ssid: &NSData) -> Result<Retained<NSSet<CWNetwork>>, Retained<NSError>>;

        #[unsafe(method(associateToNetwork:password:error:_))]
        #[unsafe(method_family = none)]
        fn associate(
            &self,
            network: &CWNetwork,
            password: &NSString,
        ) -> Result<(), Retained<NSError>>;
    );
}

impl CWNetwork {
    extern_methods!(
        #[unsafe(method(ssidData))]
        #[unsafe(method_family = none)]
        fn ssid(&self) -> Option<Retained<NSData>>;

        #[unsafe(method(rssiValue))]
        #[unsafe(method_family = none)]
        fn strength(&self) -> isize;
    );
}

struct Switch {
    device: String,
    previous: String,
    direct: String,
}

// The guard moves to the blocking job so shutdown waits even if the join caller is cancelled.
static SWITCH: Mutex<Option<Switch>> = Mutex::const_new(None);

const FALLBACK: &str = "Use the same Wi-Fi, or enable your phone’s hotspot and join it manually from the Mac’s Wi-Fi menu.";

pub async fn confirm_direct(ssid: String, staged: bool) -> bool {
    let when = if staged {
        " if the transfer still has data left to send"
    } else {
        ""
    };
    if !prompt::ask(format!(
        "Your paired Android phone wants this Mac to join {ssid}{when}. This may interrupt Internet access. Perebros will try to reconnect to your previous Wi-Fi when finished."
    ))
    .await
    {
        return false;
    }

    if location::authorized().await {
        true
    } else {
        prompt::warn(
            "Wi-Fi Direct needs Location Services",
            format!(
                "Allow Perebros in System Settings → Privacy & Security → Location Services so it can identify the current Wi-Fi. {FALLBACK}"
            ),
        );
        false
    }
}

pub async fn join_direct(
    ssid: String,
    password: String,
    deadline: Instant,
    wanted: impl Fn() -> bool + Send + 'static,
) -> io::Result<()> {
    let mut switched = SWITCH.lock().await;
    let result = tokio::task::spawn_blocking(move || {
        autoreleasepool(|_| join(&mut switched, ssid, password, deadline, wanted))
    })
    .await
    .map_err(io::Error::other)
    .and_then(|result| result);
    if let Err(error) = &result
        && error.kind() != io::ErrorKind::Interrupted
    {
        prompt::warn(
            "Could not join Android Wi-Fi Direct",
            format!("{error} {FALLBACK}"),
        );
    }
    result
}

pub async fn restore_wifi() -> io::Result<()> {
    let mut switched = SWITCH.lock().await;
    if switched.is_none() {
        return Ok(());
    }
    let result = tokio::task::spawn_blocking(move || autoreleasepool(|_| restore(&mut switched)))
        .await
        .map_err(io::Error::other)
        .and_then(|result| result);
    if let Err(error) = &result {
        prompt::warn("Could not restore Wi-Fi", error.to_string());
    }
    result
}

fn wifi(device: &str) -> io::Result<Retained<CWInterface>> {
    CWWiFiClient::shared()
        .interface(&NSString::from_str(device))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "The Mac’s Wi-Fi interface is unavailable.",
            )
        })
}

fn core_wlan_error(action: &str, error: &NSError) -> io::Error {
    // CoreWLAN's localized message may include request or network details.
    if error.code() == -3930 {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "macOS did not allow Perebros to {action}. Check Location Services and Wi-Fi permissions."
            ),
        )
    } else {
        io::Error::other(format!(
            "Could not {action} (macOS error {}).",
            error.code()
        ))
    }
}

fn current_network(interface: &CWInterface) -> io::Result<String> {
    if !interface.power_on() {
        return Err(io::Error::other(
            "Turn on Wi-Fi before trying Wi-Fi Direct.",
        ));
    }
    let previous = interface.ssid().ok_or_else(|| {
        io::Error::new(io::ErrorKind::PermissionDenied, "Perebros cannot identify the current Wi-Fi. Join Wi-Fi and allow Location Services before switching networks.")
    })?;
    String::from_utf8(previous.to_vec())
        .ok()
        .filter(|name| !name.is_empty() && !name.contains('\0'))
        .ok_or_else(|| {
            io::Error::other("Perebros cannot restore the current Wi-Fi network name safely.")
        })
}

fn strongest_network(
    interface: &CWInterface,
    target: &NSData,
) -> io::Result<Option<Retained<CWNetwork>>> {
    let networks = interface
        .scan(target)
        .map_err(|error| core_wlan_error("scan for Wi-Fi networks", &error))?;
    Ok(networks
        .iter()
        .filter(|network| {
            network
                .ssid()
                .is_some_and(|ssid| ssid.isEqualToData(target))
        })
        .max_by_key(|network| network.strength()))
}

fn scan_with_retry<T>(
    mut scan: impl FnMut() -> io::Result<Option<T>>,
    check: impl Fn() -> io::Result<()>,
    time_for_retry: impl Fn() -> bool,
    wait: impl FnOnce(),
) -> io::Result<T> {
    let mut scan = || {
        check()?;
        let result = scan();
        check()?;
        result
    };
    if let Some(network) = scan()? {
        return Ok(network);
    }
    if time_for_retry() {
        wait();
        check()?;
        if time_for_retry()
            && let Some(network) = scan()?
        {
            return Ok(network);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "The phone’s Wi-Fi Direct network is not visible. Keep the Android app open and try again.",
    ))
}

fn join(
    switched: &mut Option<Switch>,
    ssid: String,
    password: String,
    deadline: Instant,
    wanted: impl Fn() -> bool,
) -> io::Result<()> {
    let check = || {
        if !wanted() {
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Wi-Fi Direct handoff ended.",
            ))
        } else if Instant::now() >= deadline {
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Wi-Fi Direct association timed out.",
            ))
        } else {
            Ok(())
        }
    };
    check()?;
    if switched.is_some() {
        return Err(io::Error::other(
            "A previous Wi-Fi Direct switch has not been restored.",
        ));
    }
    let device = crate::infrastructure::system::wifi_device()?;
    let interface = wifi(&device)?;
    let previous = current_network(&interface)?;
    if previous == ssid {
        return Ok(());
    }

    let target = NSData::with_bytes(ssid.as_bytes());
    let network = scan_with_retry(
        || strongest_network(&interface, &target),
        check,
        || deadline.saturating_duration_since(Instant::now()) >= Duration::from_secs(5),
        || thread::sleep(Duration::from_millis(250)),
    )?;
    // Don't touch an unrelated network chosen while the scan was running.
    if interface
        .ssid()
        .is_none_or(|ssid| ssid.to_vec() != previous.as_bytes())
    {
        return Err(io::Error::other(
            "The current Wi-Fi changed during setup. Try again.",
        ));
    }

    check()?;
    *switched = Some(Switch {
        device,
        previous,
        direct: ssid,
    });
    if let Err(error) = interface.associate(&network, &NSString::from_str(&password)) {
        let error = core_wlan_error("join the phone’s Wi-Fi Direct network", &error);
        return match restore(switched) {
            Ok(()) => Err(error),
            Err(restore_error) => Err(io::Error::new(
                error.kind(),
                format!("{error} {restore_error}"),
            )),
        };
    }
    Ok(())
}

fn restore(switched: &mut Option<Switch>) -> io::Result<()> {
    let Some(network) = switched.as_ref() else {
        return Ok(());
    };
    let failed = || {
        io::Error::other(
            "Perebros could not confirm your previous network was restored. Reconnect manually using the Mac’s Wi-Fi menu if needed.",
        )
    };
    let interface = wifi(&network.device).map_err(|_| failed())?;
    let read = || restore_state(&interface, network);
    let mut last_error = None;
    let restored = wait_for_restore(
        read,
        || {
            if let Err(error) = reconnect(&interface, network) {
                last_error = Some(error.kind());
            }
        },
        || thread::sleep(Duration::from_millis(300)),
    );
    if !restored {
        if let Some(kind) = last_error {
            eprintln!("Wi-Fi restore command failed ({kind:?})");
        }
        return Err(failed());
    }
    *switched = None;
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WiFi {
    Previous,
    Direct,
    Disconnected,
    Unknown,
    LeaveAlone,
}

fn restore_state(interface: &CWInterface, network: &Switch) -> WiFi {
    if !interface.power_on() {
        return WiFi::LeaveAlone;
    }
    match interface.ssid().as_deref().map(NSData::to_vec) {
        Some(ssid) if ssid == network.previous.as_bytes() => WiFi::Previous,
        Some(ssid) if ssid == network.direct.as_bytes() => WiFi::Direct,
        Some(_) => WiFi::LeaveAlone,
        None if matches!(
            crate::infrastructure::system::wifi_address(&network.device),
            Ok(None)
        ) =>
        {
            WiFi::Disconnected
        }
        None => WiFi::Unknown,
    }
}

fn wait_for_restore(
    mut state: impl FnMut() -> WiFi,
    mut reconnect: impl FnMut(),
    mut wait: impl FnMut(),
) -> bool {
    // Allow auto-join after the phone removes its group. Wait for SSID to settle after each attempt.
    const GRACE: usize = 4;
    const BETWEEN_ATTEMPTS: usize = 12;
    const LAST_ATTEMPT: usize = GRACE + 2 * BETWEEN_ATTEMPTS;
    let mut stable_previous = 0;
    let mut retry_at = GRACE;
    for tick in 0..=LAST_ATTEMPT + BETWEEN_ATTEMPTS {
        let current = state();
        if current == WiFi::LeaveAlone {
            return true;
        }
        if current == WiFi::Previous {
            stable_previous += 1;
            if stable_previous >= 3 {
                return true;
            }
        } else {
            stable_previous = 0;
        }
        if tick >= retry_at
            && tick <= LAST_ATTEMPT
            && matches!(current, WiFi::Direct | WiFi::Disconnected)
        {
            reconnect();
            retry_at = tick + BETWEEN_ATTEMPTS;
        }
        wait();
    }
    false
}

fn reconnect(interface: &CWInterface, network: &Switch) -> io::Result<()> {
    // Check again immediately before either operation; never override a manually selected link.
    if restore_state(interface, network) == WiFi::Direct {
        interface.disassociate();
    }
    if !matches!(
        restore_state(interface, network),
        WiFi::Direct | WiFi::Disconnected
    ) {
        return Ok(());
    }
    // macOS can use saved credentials without giving Perebros access to them.
    let mut child = Command::new("/usr/sbin/networksetup")
        .args(["-setairportnetwork", &network.device, &network.previous])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = child.try_wait()? {
            if !status.success() {
                return Err(io::Error::other("Saved Wi-Fi association command failed."));
            }
            return Ok(());
        }
        let user_left = restore_state(interface, network) == WiFi::LeaveAlone;
        if user_left || Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return if user_left {
                Ok(())
            } else {
                Err(io::ErrorKind::TimedOut.into())
            };
        }
        thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn an_initial_match_skips_the_retry_even_with_time_available() {
        assert_eq!(
            scan_with_retry(
                || Ok(Some(7)),
                || Ok(()),
                || panic!("no retry needed"),
                || panic!("no delay needed"),
            )
            .unwrap(),
            7
        );
    }

    #[test]
    fn an_empty_targeted_scan_can_retry_once() {
        for (results, expected) in [
            ([None, Some(7)], Ok(7)),
            ([None, None], Err(io::ErrorKind::NotFound)),
        ] {
            let mut scans = results.into_iter();
            let result = scan_with_retry(|| Ok(scans.next().unwrap()), || Ok(()), || true, || {});
            assert_eq!(result.map_err(|error| error.kind()), expected);
            assert!(scans.next().is_none());
        }
    }

    #[test]
    fn scan_errors_and_cancelled_or_expired_attempts_do_not_scan_again() {
        for kind in [io::ErrorKind::PermissionDenied, io::ErrorKind::Other] {
            let mut scans = 0;
            let result = scan_with_retry::<()>(
                || {
                    scans += 1;
                    Err(kind.into())
                },
                || Ok(()),
                || true,
                || panic!("only successful empty scans can wait"),
            );
            assert_eq!(result.unwrap_err().kind(), kind);
            assert_eq!(scans, 1);
        }

        for kind in [io::ErrorKind::Interrupted, io::ErrorKind::TimedOut] {
            let cancelled = Cell::new(false);
            let mut scans = 0;
            let result = scan_with_retry::<()>(
                || {
                    scans += 1;
                    Ok(None)
                },
                || {
                    if cancelled.get() {
                        Err(kind.into())
                    } else {
                        Ok(())
                    }
                },
                || true,
                || cancelled.set(true),
            );
            assert_eq!(result.unwrap_err().kind(), kind);
            assert_eq!(scans, 1);
        }
    }

    #[test]
    fn next_scan_is_skipped_without_budget_and_late_results_cannot_associate() {
        let mut scans = 0;
        let result = scan_with_retry::<()>(
            || {
                scans += 1;
                Ok(None)
            },
            || Ok(()),
            || false,
            || panic!("no time for another scan"),
        );
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::NotFound);
        assert_eq!(scans, 1);

        let expired = Cell::new(false);
        let result = scan_with_retry(
            || {
                expired.set(true);
                Ok(Some(7))
            },
            || {
                if expired.get() {
                    Err(io::ErrorKind::TimedOut.into())
                } else {
                    Ok(())
                }
            },
            || true,
            || panic!("past the association deadline"),
        );
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn restoration_leaves_a_manually_selected_network_alone() {
        for (before, expected_attempts) in [(2, 0), (6, 1)] {
            let mut states =
                std::iter::repeat_n(WiFi::Direct, before).chain([WiFi::Unknown, WiFi::LeaveAlone]);
            let mut attempts = 0;
            assert!(wait_for_restore(
                || states.next().unwrap(),
                || attempts += 1,
                || {},
            ));
            assert_eq!(attempts, expected_attempts);
        }
    }

    #[test]
    fn restoration_waits_for_group_removal_and_retries_a_transient_rejoin() {
        let states = [
            WiFi::Direct,
            WiFi::Direct,
            WiFi::Disconnected,
            WiFi::Disconnected,
            WiFi::Direct,
            WiFi::Disconnected,
            WiFi::Previous,
            WiFi::Direct,
        ];
        let mut tick = 0;
        let mut attempts = 0;
        assert!(wait_for_restore(
            || {
                let active = states.get(tick).copied().unwrap_or(if tick < 20 {
                    WiFi::Direct
                } else {
                    WiFi::Previous
                });
                tick += 1;
                active
            },
            || attempts += 1,
            || {},
        ));
        assert_eq!(attempts, 2);
    }

    #[test]
    fn restoration_accepts_auto_join_and_does_not_force_an_unidentified_live_link() {
        let mut states = [
            WiFi::Direct,
            WiFi::Disconnected,
            WiFi::Previous,
            WiFi::Previous,
            WiFi::Previous,
        ]
        .into_iter();
        assert!(wait_for_restore(
            || states.next().unwrap(),
            || panic!("already rejoining"),
            || {}
        ));
        assert!(!wait_for_restore(
            || WiFi::Unknown,
            || panic!("cannot identify current Wi-Fi"),
            || {}
        ));
    }

    #[test]
    fn restoration_gives_up_after_bounded_attempts() {
        let mut attempts = 0;
        assert!(!wait_for_restore(|| WiFi::Direct, || attempts += 1, || {}));
        assert_eq!(attempts, 3);
    }
}
