use super::{Session, State};
use crate::domain::{Audience, secret};
use serde::Serialize;
use std::io;

pub const MAX_TEXT: usize = 65536;
const MESSAGE_LIMIT: usize = 100;

#[derive(Serialize)]
pub(super) struct Message {
    id: String,
    text: String,
    from: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) target: Option<String>,
    #[serde(skip)]
    incoming: bool,
}

impl Message {
    pub(super) fn visible_to(&self, audience: Audience<'_>) -> bool {
        audience == Audience::Desktop || (!self.incoming && audience.sees(self.target.as_deref()))
    }
}

impl State {
    fn sender_name(&self, from: Audience<'_>) -> io::Result<&str> {
        match from {
            Audience::Desktop => Ok("Mac"),
            Audience::Browser => Ok("Browser"),
            Audience::Device(id) => self.device_name(id).ok_or(io::ErrorKind::NotFound.into()),
        }
    }

    fn remove_message(&mut self, index: usize) {
        let removed = self.messages.remove(index).unwrap();
        if !removed.incoming {
            self.touch(removed.target.as_deref());
        }
    }

    fn push_message(&mut self, message: Message) {
        // Private traffic must not evict messages from the public feed.
        let public = message.visible_to(Audience::Browser);
        let expired = self
            .messages
            .iter()
            .enumerate()
            .filter(|(_, item)| item.visible_to(Audience::Browser) == public)
            .nth(MESSAGE_LIMIT - 1);
        if let Some((index, _)) = expired {
            self.remove_message(index);
        }
        if !message.incoming {
            self.touch(message.target.as_deref());
        }
        self.messages.push_front(message);
    }
}

impl Session {
    pub fn send_text(&self, text: String, target: Option<String>) -> io::Result<()> {
        self.add_message(text, target, Audience::Desktop)
    }

    pub fn add_message(
        &self,
        text: String,
        target: Option<String>,
        from: Audience<'_>,
    ) -> io::Result<()> {
        let incoming = from != Audience::Desktop;
        if !(1..=MAX_TEXT).contains(&text.len()) || (incoming && target.is_some()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid text transfer",
            ));
        }
        self.try_update(|state| {
            state.validate_target(target.as_deref())?;
            state.push_message(Message {
                id: secret(),
                text,
                from: state.sender_name(from)?.to_owned(),
                target,
                incoming,
            });
            Ok(())
        })
    }

    pub fn delete_text(&self, id: &str) {
        self.state.send_if_modified(|state| {
            let Some(index) = state.messages.iter().position(|msg| msg.id == id) else {
                return false;
            };
            state.remove_message(index);
            true
        });
    }
}
