mod direct;
mod location;
pub mod menu;
mod notifications;
mod prompt;
mod qr;
mod sharing;

pub use direct::{confirm_direct, join_direct, restore_wifi};

use crate::application::{ClipboardAccess, Session};
use std::sync::Arc;
use tokio::runtime::Runtime;

pub fn run(
    runtime: &Runtime,
    desktop_url: &str,
    session: Arc<Session>,
    access: Option<Arc<dyn ClipboardAccess>>,
) {
    let mut states = session.subscribe();
    let updates = runtime.spawn(async move {
        let mut previous = (None::<String>, false, 0);
        loop {
            let changed = {
                let state = states.borrow_and_update();
                let url = state.phone_url();
                let received = state.received_count();
                let changed = (previous.0.as_deref(), previous.1, previous.2)
                    != (url, state.connected(), received);
                if changed {
                    previous = (url.map(str::to_owned), state.connected(), received);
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
    menu::run(desktop_url, session, runtime.handle().clone(), access);
    updates.abort();
}
