use std::io;
use std::process::{Command, Stdio};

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

pub async fn confirm_direct(ssid: String) -> bool {
    if !prompt::ask(format!(
        "Your paired Android phone wants this Mac to join {ssid}. This may interrupt Internet access. Perebros will try to reconnect to your previous Wi-Fi when finished."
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

pub async fn join_direct(ssid: String, password: String) -> io::Result<()> {
    let mut switched = SWITCH.lock().await;
    let result = tokio::task::spawn_blocking(move || {
        autoreleasepool(|_| join(&mut switched, ssid, password))
    })
    .await
    .map_err(io::Error::other)
    .and_then(|result| result);
    if let Err(error) = &result {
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

fn strongest_network(interface: &CWInterface, ssid: &str) -> io::Result<Retained<CWNetwork>> {
    let target = NSData::with_bytes(ssid.as_bytes());
    let networks = interface
        .scan(&target)
        .map_err(|error| core_wlan_error("scan for Wi-Fi networks", &error))?;
    networks
        .iter()
        .filter(|network| network.ssid().is_some_and(|ssid| ssid.isEqualToData(&target)))
        .max_by_key(|network| network.strength())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "The phone’s Wi-Fi Direct network is not visible. Keep the Android app open and try again."))
}

fn join(switched: &mut Option<Switch>, ssid: String, password: String) -> io::Result<()> {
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

    let network = strongest_network(&interface, &ssid)?;
    // Don't touch an unrelated network chosen while the scan was running.
    if interface
        .ssid()
        .is_none_or(|ssid| ssid.to_vec() != previous.as_bytes())
    {
        return Err(io::Error::other(
            "The current Wi-Fi changed during setup. Try again.",
        ));
    }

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
    // Leave a network the user has already chosen alone, including the previous Wi-Fi.
    if needs_restore(interface.ssid().as_deref(), network.direct.as_bytes()) {
        // macOS can use its saved credentials without giving Perebros access to them.
        Command::new("/usr/sbin/networksetup")
            .args(["-setairportnetwork", &network.device, &network.previous])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|_| failed())?;
        crate::infrastructure::system::NETWORK_CHANGED.notify_one();
        // networksetup does not consistently signal association failure via its exit status.
        if interface
            .ssid()
            .is_none_or(|ssid| ssid.to_vec() != network.previous.as_bytes())
        {
            return Err(failed());
        }
    }
    *switched = None;
    Ok(())
}

fn needs_restore(current: Option<&NSData>, direct: &[u8]) -> bool {
    current.is_none_or(|ssid| ssid.to_vec() == direct)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restoration_leaves_a_manually_selected_network_alone() {
        let direct = b"DIRECT-ab";
        assert!(!needs_restore(Some(&NSData::with_bytes(b"Home")), direct));
        assert!(!needs_restore(
            Some(&NSData::with_bytes(b"Other Wi-Fi")),
            direct
        ));
        assert!(needs_restore(Some(&NSData::with_bytes(direct)), direct));
        assert!(needs_restore(None, direct));
    }
}
