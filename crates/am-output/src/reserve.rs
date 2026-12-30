//! Asks PipeWire or PulseAudio to leave a sound card, and gives it back.
//!
//! They keep the card open, so taking it would fail with "busy". Both follow the
//! device reservation protocol: who owns the name of a card on the session bus has
//! the card, and may be asked to leave it. They take it back when the name is free.

use std::time::Duration;

use zbus::blocking::{connection, Connection};
use zbus::fdo::{RequestNameFlags, RequestNameReply};

const INTERFACE: &str = "org.freedesktop.ReserveDevice1";

struct Held {
    device: String,
}

#[zbus::interface(name = "org.freedesktop.ReserveDevice1")]
impl Held {
    /// The card is left when the music pauses, not when another program asks.
    fn request_release(&self, _priority: i32) -> bool {
        false
    }

    #[zbus(property)]
    fn priority(&self) -> i32 {
        i32::MAX
    }

    #[zbus(property)]
    fn application_name(&self) -> &str {
        "Apple Music Rust"
    }

    #[zbus(property)]
    fn application_device_name(&self) -> &str {
        &self.device
    }
}

/// The card is ours until this is dropped.
pub struct Reserved(#[allow(dead_code)] Connection);

/// Takes the card with this number. Without a session bus there is nobody to ask.
pub fn take(card: i32, device: &str) -> Option<Reserved> {
    match ask(card, device) {
        Ok(reserved) => reserved,
        Err(error) => {
            tracing::info!(%error, card, "the card can't be reserved");
            None
        }
    }
}

fn ask(card: i32, device: &str) -> zbus::Result<Option<Reserved>> {
    let name = format!("{INTERFACE}.Audio{card}");
    let path = format!("/org/freedesktop/ReserveDevice1/Audio{card}");
    let held = Held {
        device: device.to_string(),
    };
    let bus = connection::Builder::session()?
        .method_timeout(Duration::from_secs(2))
        .serve_at(path.as_str(), held)?
        .build()?;
    let own = |flags| match bus.request_name_with_flags(name.as_str(), flags) {
        Ok(reply) => Ok(matches!(
            reply,
            RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner
        )),
        Err(zbus::Error::NameTaken) => Ok(false),
        Err(error) => Err(error),
    };
    if own(RequestNameFlags::DoNotQueue.into())? {
        return Ok(Some(Reserved(bus)));
    }
    let answer = bus.call_method(
        Some(name.as_str()),
        path.as_str(),
        Some(INTERFACE),
        "RequestRelease",
        &(i32::MAX),
    )?;
    if !answer.body().deserialize::<bool>()? {
        return Ok(None);
    }
    let owned = own(RequestNameFlags::DoNotQueue | RequestNameFlags::ReplaceExisting)?;
    Ok(owned.then_some(Reserved(bus)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run with `dbus-run-session`.
    #[test]
    #[ignore = "requires a session bus"]
    fn a_card_has_one_owner_at_a_time() {
        let first = take(97, "test").expect("free card");
        // This program doesn't leave a card on request.
        assert!(take(97, "test").is_none());
        drop(first);
        std::thread::sleep(Duration::from_millis(200));
        assert!(take(97, "test").is_some());
    }
}
