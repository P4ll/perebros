mod application;
mod cli;
#[cfg(target_os = "macos")]
mod desktop;
mod domain;
mod http;
mod infrastructure;
mod qr;
mod uploads;

use application::Session;
use infrastructure::system;
use std::io::{self, Write};
use std::sync::Arc;
use tokio::runtime::Builder;

fn main() -> io::Result<()> {
    let cli::Options { local, open, paths } = cli::parse();
    let device = (!local).then(system::wifi_device).transpose()?;
    #[cfg(target_os = "macos")]
    let _monitor = device.as_deref().map(system::watch_wifi).transpose()?;
    let runtime = Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let session = Arc::new(Session::open());
    session.share_to(paths, None)?;
    #[cfg(target_os = "macos")]
    let native = (!local).then_some(application::DesktopActions {
        choose: desktop::menu::choose,
        read_clipboard: desktop::menu::read_clipboard,
    });
    #[cfg(not(target_os = "macos"))]
    let native = None;
    let server = runtime.block_on(http::start(device, session.clone(), native))?;
    println!("Perebros: {}", server.desktop);
    io::stdout().flush()?;
    if open {
        system::open_browser(&server.desktop)?;
    }

    let shutdown = session.clone();
    let stopped = runtime.spawn(async move {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => (),
             _ = shutdown.stopped() => (),
        }
        #[cfg(target_os = "macos")]
        if !local {
            desktop::menu::quit();
        }
    });
    #[cfg(target_os = "macos")]
    if !local {
        desktop::run(
            &runtime,
            &server.desktop,
            session,
            server.clipboard_access(),
        );
    }
    runtime.block_on(stopped)?;
    runtime.block_on(server.shutdown())
}
