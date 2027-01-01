//! The notifications of apps on the island: which ones, and as which card.

use crate::card::{Card, Face, Sort};
use crate::config::Config;
use crate::island::Artwork;
use crate::notify::{Notification, Urgency};

/// Above the numbers of other cards.
const FIRST: u64 = 1 << 32;
/// More do not fit beside each other.
const BUTTONS: usize = 3;
/// Beside the picture and at the edges.
const AROUND: f64 = 36.;
const PICTURE: f64 = 56.;

pub fn card_id(note: u32) -> u64 {
    FIRST + u64::from(note)
}

pub fn note_id(card: u64) -> Option<u32> {
    card.checked_sub(FIRST)?.try_into().ok()
}

/// `focused`: do not disturb. `gaming`: a game is in front.
pub fn wanted(n: &Notification, c: &Config, focused: bool, gaming: bool) -> bool {
    // The island has its own for these.
    let own = n.system_level
        || n.app == "niri" && c.enable_screenshot && n.summary.starts_with("Screenshot");
    let quiet = focused && !c.allow_notifications_when_focused
        || gaming && !c.allow_notifications_when_gaming;
    !own && (!quiet || n.urgency == Urgency::Critical)
}

/// For how many seconds.
pub fn stays(n: &Notification, c: &Config) -> f64 {
    let usual = c.notification_duration;
    match n.timeout {
        _ if n.urgency == Urgency::Critical => 30.,
        Some(0.) | None => usual,
        Some(s) => s.clamp(2., usual.max(10.)),
    }
}

/// The buttons that are shown, as the key and the label.
pub fn buttons(n: &Notification) -> impl Iterator<Item = &(String, String)> {
    n.actions.iter().take(BUTTONS)
}

/// `count` tells how many lines a text needs at a width.
pub fn card(n: &Notification, wide: f64, count: impl Fn(&str, usize, f64) -> usize) -> Card {
    let app = match (&n.app_id, n.app.as_str()) {
        // Of a script, that says nothing.
        (_, "notify-send") => String::new(),
        (Some(id), "") => id.rsplit('.').next().unwrap_or_default().to_owned(),
        (_, app) => app.to_owned(),
    };
    let text = n.body.split_whitespace().collect::<Vec<_>>().join(" ");
    let (title, text) = if n.summary.is_empty() {
        (text, String::new())
    } else {
        (n.summary.clone(), text)
    };
    let picture = n.image.as_ref().or(n.icon.as_ref());
    let room = wide - AROUND - if picture.is_some() { PICTURE } else { 0. };
    Card {
        sort: Sort::Note,
        id: card_id(n.id),
        picture: picture.map(|bytes| Artwork {
            // A new picture for the same one has to be another artwork.
            id: card_id(n.id) ^ hash(bytes),
            bytes: Some(bytes.clone()),
        }),
        mark: Default::default(),
        clock: None,
        aspect: 1.,
        over: app,
        title,
        lines: count(&text, 3, room),
        text,
        progress: None,
        ends: Default::default(),
        rows: Vec::new(),
        buttons: buttons(n)
            .map(|(_, label)| Face::Text(label.clone()))
            .collect(),
    }
}

fn hash(bytes: &[u8]) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note() -> Notification {
        Notification {
            id: 7,
            app: "Mail".into(),
            app_id: None,
            summary: "Hello".into(),
            body: "One\n two".into(),
            icon: None,
            image: None,
            urgency: Urgency::Normal,
            actions: (0..5).map(|i| (i.to_string(), i.to_string())).collect(),
            default_action: false,
            transient: false,
            timeout: None,
            silent: false,
            system_level: false,
            pid: None,
            parents: Vec::new(),
        }
    }

    #[test]
    fn becomes_a_card() {
        let card = card(&note(), 345., |text, most, wide| {
            assert_eq!((text, most, wide), ("One two", 3, 309.));
            1
        });
        assert_eq!(note_id(card.id), Some(7));
        assert_eq!(note_id(7), None, "another card");
        assert_eq!((card.over.as_str(), card.buttons.len()), ("Mail", 3));
    }

    #[test]
    fn respects_do_not_disturb_and_own_events() {
        let c = Config::default();
        let mut n = note();
        assert!(wanted(&n, &c, false, false));
        assert!(!wanted(&n, &c, true, false));
        n.urgency = Urgency::Critical;
        assert!(wanted(&n, &c, true, false));
        assert_eq!(stays(&n, &c), 30.);
        n.system_level = true;
        assert!(!wanted(&n, &c, false, false));
        let n = Notification {
            app: "niri".into(),
            summary: "Screenshot captured".into(),
            timeout: Some(0.),
            ..note()
        };
        assert!(!wanted(&n, &c, false, false));
        assert_eq!(stays(&n, &c), c.notification_duration);
    }

    #[test]
    fn a_game_can_keep_them_away() {
        let mut c = Config::default();
        let mut n = note();
        assert!(wanted(&n, &c, false, true), "unless the user wants it");
        c.allow_notifications_when_gaming = false;
        assert!(wanted(&n, &c, false, false) && !wanted(&n, &c, false, true));
        c.allow_notifications_when_focused = true;
        assert!(!wanted(&n, &c, true, true), "each for itself");
        n.urgency = Urgency::Critical;
        assert!(wanted(&n, &c, false, true));
    }
}
