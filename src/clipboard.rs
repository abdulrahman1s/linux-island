//! Tells when something was copied, and of which sort it is. The content itself is never read.

use anyhow::{Context, Result};
use std::time::{Duration, Instant};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, event_created_child,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_registry::WlRegistry, wl_seat::WlSeat},
};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{self as device, ExtDataControlDeviceV1},
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_offer_v1::{self as offer, ExtDataControlOfferV1},
};

/// A program that keeps the clipboard offers it again so soon after another program has ended.
const KEPT: Duration = Duration::from_millis(700);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Copied {
    #[default]
    Text,
    Files,
    Picture,
}

/// `None` if there is nothing in it.
fn sort(types: &[String]) -> Option<Copied> {
    let has = |wanted: &[&str]| types.iter().any(|t| wanted.contains(&t.as_str()));
    Some(
        if has(&[
            "x-special/gnome-copied-files",
            "application/vnd.portal.files",
            "application/vnd.portal.filetransfer",
        ]) {
            Copied::Files
        } else if types.iter().any(|t| t.starts_with("image/")) {
            // Browsers also offer its address.
            Copied::Picture
        } else if has(&["text/uri-list"]) {
            Copied::Files
        } else if types.is_empty() {
            return None;
        } else {
            Copied::Text
        },
    )
}

struct Watch<F> {
    /// The offer that comes, or is there.
    offer: Option<ExtDataControlOfferV1>,
    types: Vec<String>,
    /// What was there at the start is no news.
    started: bool,
    emptied: Option<Instant>,
    changed: F,
    ended: bool,
}

/// Ends when `changed` returns `false`.
pub fn start(changed: impl Fn(Copied) -> bool + Send + 'static) -> Result<()> {
    let connection = Connection::connect_to_env()?;
    let (globals, queue) = registry_queue_init::<Watch<_>>(&connection)?;
    let qh = queue.handle();
    let manager: ExtDataControlManagerV1 = globals
        .bind(&qh, 1..=1, ())
        .context("the compositor does not tell about copies")?;
    let seat: WlSeat = globals.bind(&qh, 1..=1, ())?;
    manager.get_data_device(&seat, &qh, ());
    let watch = Watch {
        offer: None,
        types: Vec::new(),
        started: false,
        emptied: None,
        changed,
        ended: false,
    };
    std::thread::Builder::new()
        .name("clipboard".into())
        .spawn(move || run(queue, watch))?;
    Ok(())
}

fn run<F: Fn(Copied) -> bool + 'static>(mut queue: EventQueue<Watch<F>>, mut watch: Watch<F>) {
    if queue.roundtrip(&mut watch).is_err() {
        return;
    }
    watch.started = true;
    while !watch.ended && queue.blocking_dispatch(&mut watch).is_ok() {}
}

impl<F: Fn(Copied) -> bool + 'static> Watch<F> {
    fn selected(&mut self, selected: Option<ExtDataControlOfferV1>) {
        let Some(selected) = selected else {
            self.emptied = Some(Instant::now());
            return;
        };
        let kept = self.emptied.take().is_some_and(|t| t.elapsed() < KEPT);
        // The offer before this one was for the other clipboard otherwise.
        let ours = self.offer.as_ref() == Some(&selected);
        if self.started
            && ours
            && !kept
            && let Some(sort) = sort(&self.types)
        {
            self.ended = !(self.changed)(sort);
        }
        if ours {
            self.offer = None;
        }
        selected.destroy();
    }
}

impl<F: Fn(Copied) -> bool + 'static> Dispatch<ExtDataControlDeviceV1, ()> for Watch<F> {
    fn event(
        watch: &mut Self,
        _: &ExtDataControlDeviceV1,
        event: device::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            device::Event::DataOffer { id } => {
                watch.offer = Some(id);
                watch.types.clear();
            }
            device::Event::Selection { id } => watch.selected(id),
            // Only selected with the pointer.
            device::Event::PrimarySelection { id: Some(id) } => {
                if watch.offer.as_ref() == Some(&id) {
                    watch.offer = None;
                }
                id.destroy();
            }
            device::Event::Finished => watch.ended = true,
            _ => {}
        }
    }

    event_created_child!(Self, ExtDataControlDeviceV1, [
        device::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, ()),
    ]);
}

impl<F: 'static> Dispatch<ExtDataControlOfferV1, ()> for Watch<F> {
    fn event(
        watch: &mut Self,
        from: &ExtDataControlOfferV1,
        event: offer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let offer::Event::Offer { mime_type } = event
            && watch.offer.as_ref() == Some(from)
            && watch.types.len() < 100
        {
            watch.types.push(mime_type);
        }
    }
}

macro_rules! silent {
    ($($object:ty: $data:ty),+) => {$(
        impl<F: 'static> Dispatch<$object, $data> for Watch<F> {
            fn event(
                _: &mut Self,
                _: &$object,
                _: <$object as Proxy>::Event,
                _: &$data,
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
            }
        }
    )+};
}

silent!(ExtDataControlManagerV1: (), WlSeat: (), WlRegistry: GlobalListContents);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts() {
        let of = |types: &[&str]| sort(&types.iter().map(|t| (*t).into()).collect::<Vec<_>>());
        assert_eq!(of(&[]), None);
        assert_eq!(
            of(&["text/plain;charset=utf-8", "UTF8_STRING"]),
            Some(Copied::Text)
        );
        assert_eq!(
            of(&[
                "text/plain",
                "text/uri-list",
                "x-special/gnome-copied-files"
            ]),
            Some(Copied::Files)
        );
        assert_eq!(of(&["text/uri-list"]), Some(Copied::Files));
        assert_eq!(
            of(&["text/html", "text/uri-list", "image/png"]),
            Some(Copied::Picture)
        );
    }
}
