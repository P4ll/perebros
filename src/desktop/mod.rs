mod direct;
mod location;
pub mod menu;
mod prompt;
mod qr;

pub use direct::{confirm_direct, join_direct, restore_wifi};

use crate::application::Session;
use std::sync::Arc;
use tokio::runtime::Runtime;

pub fn run(runtime: &Runtime, desktop_url: &str, session: Arc<Session>) {
    let mut states = session.subscribe();
    let updates = runtime.spawn(async move {
        let mut previous = (None::<String>, false);
        loop {
            let changed = {
                let state = states.borrow_and_update();
                let url = state.phone_url();
                let changed = previous.0.as_deref() != url || previous.1 != state.connected();
                if changed {
                    previous = (url.map(str::to_owned), state.connected());
                }
                changed
            };
            if changed {
                menu::refresh();
            }
            if states.changed().await.is_err() {
                break;
            }
        }
    });
    let sharing = session.clone();
    let handle = runtime.handle().clone();
    menu::run(
        desktop_url,
        session.subscribe(),
        move |files| {
            let session = sharing.clone();
            handle.spawn_blocking(move || {
                if let Err(error) = session.share(files) {
                    eprintln!("Could not open file: {error}");
                }
            });
        },
        move || session.stop(),
    );
    updates.abort();
}
