use super::storage;
use std::io;
use std::net::Ipv4Addr;
use std::process::Command;

#[cfg(target_os = "macos")]
pub fn wifi_device() -> io::Result<String> {
    use objc2_core_foundation::{CFArray, CFRetained};
    use objc2_system_configuration::{SCNetworkInterface, kSCNetworkInterfaceTypeIEEE80211};

    // SAFETY: SCNetworkInterfaceCopyAll returns an array of SCNetworkInterface objects.
    let interfaces = unsafe {
        CFRetained::cast_unchecked::<CFArray<SCNetworkInterface>>(SCNetworkInterface::all())
    };
    let wifi = unsafe { kSCNetworkInterfaceTypeIEEE80211 };
    interfaces
        .iter()
        .filter(|item| item.interface_type().is_some_and(|kind| &*kind == wifi))
        .find_map(|item| item.bsd_name().map(|name| name.to_string()))
        .ok_or_else(|| io::Error::other("No Wi-Fi interface found."))
}

#[cfg(not(target_os = "macos"))]
pub fn wifi_device() -> io::Result<String> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Wi-Fi sharing requires macOS.",
    ))
}

pub fn wifi_address(device: &str) -> io::Result<Option<Ipv4Addr>> {
    let mut head = std::ptr::null_mut();
    // SAFETY: getifaddrs owns the list until freeifaddrs; only AF_INET has sockaddr_in.
    unsafe {
        if libc::getifaddrs(&mut head) != 0 {
            return Err(io::Error::last_os_error());
        }
        let mut current = head;
        let mut result = None;
        while let Some(item) = current.as_ref() {
            current = item.ifa_next;
            if item.ifa_flags & libc::IFF_UP as u32 == 0
                || item
                    .ifa_addr
                    .as_ref()
                    .is_none_or(|a| a.sa_family as i32 != libc::AF_INET)
                || std::ffi::CStr::from_ptr(item.ifa_name).to_bytes() != device.as_bytes()
            {
                continue;
            }
            let addr = &*item.ifa_addr.cast::<libc::sockaddr_in>();
            let ip = Ipv4Addr::from(addr.sin_addr.s_addr.to_ne_bytes());
            if !ip.is_link_local() && !ip.is_loopback() && !ip.is_unspecified() {
                result = Some(ip);
                break;
            }
        }
        libc::freeifaddrs(head);
        Ok(result)
    }
}

#[cfg(target_os = "macos")]
pub fn wifi_index(ip: Ipv4Addr) -> io::Result<u32> {
    let device = wifi_device()?;
    if wifi_address(&device)? != Some(ip) {
        return Err(io::Error::new(
            io::ErrorKind::AddrNotAvailable,
            "Wi-Fi address changed.",
        ));
    }
    let name = std::ffi::CString::new(device)?;
    // SAFETY: name is a valid NUL-terminated interface name.
    match unsafe { libc::if_nametoindex(name.as_ptr()) } {
        0 => Err(io::Error::last_os_error()),
        index => Ok(index),
    }
}

pub static NETWORK_CHANGED: tokio::sync::Notify = tokio::sync::Notify::const_new();

#[cfg(target_os = "macos")]
pub fn watch_wifi(device: &str) -> io::Result<impl Drop + use<>> {
    use dispatch2::DispatchQueue;
    use objc2_core_foundation::{CFArray, CFRetained, CFString};
    use objc2_system_configuration::SCDynamicStore;
    use std::ptr::NonNull;

    unsafe extern "C-unwind" fn changed(
        _: NonNull<SCDynamicStore>,
        _: NonNull<CFArray>,
        _: *mut std::ffi::c_void,
    ) {
        NETWORK_CHANGED.notify_one();
    }

    struct Monitor(CFRetained<SCDynamicStore>);
    impl Drop for Monitor {
        fn drop(&mut self) {
            // SAFETY: disable the main queue before releasing the store.
            unsafe { self.0.set_dispatch_queue(None) };
        }
    }

    // SAFETY: changed only wakes a static Notify and takes no context.
    let store = unsafe {
        SCDynamicStore::new(
            None,
            &CFString::from_str("Perebros"),
            Some(changed),
            std::ptr::null_mut(),
        )
    }
    .ok_or_else(|| io::Error::other("Could not open System Configuration."))?;
    // AirPort also fires for background scans and Bluetooth activity, interrupting live transfers.
    let keys = CFArray::from_retained_objects(
        &["IPv4", "Link"]
            .map(|key| CFString::from_str(&format!("State:/Network/Interface/{device}/{key}"))),
    );
    // SAFETY: keys contains only CFStrings and AppKit runs the main queue.
    if !unsafe {
        store.set_notification_keys(Some(keys.as_opaque()), None)
            && store.set_dispatch_queue(Some(DispatchQueue::main()))
    } {
        return Err(io::Error::other("Could not watch Wi-Fi changes."));
    }
    Ok(Monitor(store))
}

pub fn open_browser(url: &str) -> io::Result<()> {
    Command::new("/usr/bin/open").arg(url).status()?;
    Ok(())
}

pub async fn open_inbox() -> io::Result<bool> {
    let result = tokio::task::spawn_blocking(|| {
        Command::new("/usr/bin/open")
            .arg(storage::inbox()?)
            .status()
    })
    .await?;
    Ok(result.is_ok_and(|status| status.success()))
}
