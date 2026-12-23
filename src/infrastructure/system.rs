use super::storage;
use std::io;
use std::net::Ipv4Addr;
use std::process::Command;

pub fn wifi_address() -> io::Result<Ipv4Addr> {
    let ports = Command::new("/usr/sbin/networksetup")
        .arg("-listallhardwareports")
        .output()?;
    for port in String::from_utf8_lossy(&ports.stdout).split("\n\n") {
        if port.contains("Wi-Fi")
            && let Some(device) = port.lines().find_map(|s| s.strip_prefix("Device: "))
        {
            let output = Command::new("/usr/sbin/ipconfig")
                .args(["getifaddr", device])
                .output()?;
            if let Ok(ip) = String::from_utf8_lossy(&output.stdout).trim().parse() {
                return Ok(ip);
            }
        }
    }
    Err(io::Error::other(
        "Подключите Mac к Wi-Fi и запустите «Переброс» снова.",
    ))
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
