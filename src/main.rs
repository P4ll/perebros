mod application;
mod cli;
#[cfg(target_os = "macos")]
mod desktop;
mod domain;
mod http;
mod infrastructure;
mod qr;

use application::Session;
use infrastructure::system;
use std::io::{self, Write};
use std::net::Ipv4Addr;
use std::sync::Arc;
use tokio::runtime::Builder;

fn main() -> io::Result<()> {
    let cli::Options { local, open, paths } = cli::parse();
    let ip = if local {
        Ipv4Addr::LOCALHOST
    } else {
        system::wifi_address()?
    };
    let runtime = Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let session = Arc::new(Session::default());
    session.share(paths)?;
    #[cfg(target_os = "macos")]
    let choose = (!local).then_some(desktop::menu::choose as fn());
    #[cfg(not(target_os = "macos"))]
    let choose = None;
    let urls = runtime.block_on(http::start(ip, session.clone(), choose))?;
    println!("Переброс: {}", urls.desktop);
    io::stdout().flush()?;
    if open {
        system::open_browser(&urls.desktop)?;
    }

    let server = session.clone();
    let stopped = runtime.spawn(async move {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => (),
            _ = server.stopped() => (),
        }
        #[cfg(target_os = "macos")]
        if !local {
            desktop::menu::quit();
        }
    });
    #[cfg(target_os = "macos")]
    if !local {
        desktop::run(&runtime, &urls.desktop, &urls.phone, session);
    }
    runtime.block_on(stopped)?;
    Ok(())
}
