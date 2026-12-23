pub mod menu;
mod qr;

use crate::application::Session;
use std::sync::Arc;
use tokio::runtime::Runtime;

pub fn run(runtime: &Runtime, desktop_url: &str, phone_url: &str, session: Arc<Session>) {
    let sharing = session.clone();
    let handle = runtime.handle().clone();
    menu::run(
        desktop_url,
        phone_url,
        move |files| {
            let session = sharing.clone();
            handle.spawn_blocking(move || {
                if let Err(error) = session.share(files) {
                    eprintln!("Не удалось открыть файл: {error}");
                }
            });
        },
        move || session.stop(),
    );
}
