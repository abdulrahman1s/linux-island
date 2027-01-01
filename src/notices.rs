//! Which changes of the computer are shown for a moment, and how.

use crate::config::Config;
use crate::draw::INDIGO;
use crate::icons::Icon;
use crate::island::{Hud, HudKind};
use crate::pods::Pods;
use crate::{devices, focus, power};

#[derive(Default)]
pub struct Notices {
    power: power::State,
    focused: bool,
}

/// What the user wants to see at all.
fn enabled(c: &Config, kind: HudKind) -> bool {
    match kind {
        HudKind::Volume => c.enable_volume,
        HudKind::Brightness | HudKind::Keyboard => c.enable_brightness,
        HudKind::Charging => c.enable_battery,
        HudKind::Unplugged => c.enable_battery && c.notify_on_unplug,
        HudKind::LowBattery => c.enable_battery && c.warn_on_low_battery,
        HudKind::LowPower => c.enable_battery && c.notify_on_low_power_mode,
        HudKind::Headphones => c.enable_connectivity,
        HudKind::LowHeadphones => c.enable_connectivity && c.warn_on_low_connect_battery,
        HudKind::Focus => c.enable_focus,
        HudKind::Leave => c.notify_when_time_to_leave,
        HudKind::Copied => c.enable_copy,
        HudKind::Screenshot => c.enable_screenshot,
        HudKind::Workspace => c.enable_workspace,
        HudKind::Layout => c.enable_keyboard_layout,
    }
}

fn allowed_when_focused(c: &Config, kind: HudKind) -> bool {
    match kind {
        HudKind::Volume => c.allow_volume_when_focused,
        HudKind::Brightness | HudKind::Keyboard => c.allow_brightness_when_focused,
        k if k.is_battery() => c.allow_battery_when_focused,
        HudKind::Headphones | HudKind::LowHeadphones => c.allow_connectivity_when_focused,
        _ => true,
    }
}

impl Notices {
    pub fn wanted(&self, c: &Config, hud: Hud) -> bool {
        enabled(c, hud.kind) && (!self.focused || allowed_when_focused(c, hud.kind))
    }

    pub const fn focused(&self) -> bool {
        self.focused
    }

    pub fn focus(&mut self, event: focus::Event) -> Option<Hud> {
        let (on, changed) = match event {
            focus::Event::State(on) => (on.unwrap_or_default(), false),
            focus::Event::Changed(on) => (on, true),
        };
        self.focused = on;
        changed.then(|| Hud {
            off: !on,
            icon: Some(Icon::Moon),
            color: INDIGO,
            ..Hud::new(HudKind::Focus, 1.)
        })
    }

    /// A battery is low from a part `low` on.
    pub fn power(&mut self, event: power::Event, low: f64) -> Option<Hud> {
        let kind = match event {
            power::Event::State(s) => {
                self.power = s;
                return None;
            }
            power::Event::ChargerConnected => HudKind::Charging,
            power::Event::LowBattery => HudKind::LowBattery,
            power::Event::LowPower(true) => HudKind::LowPower,
            power::Event::ChargerDisconnected => HudKind::Unplugged,
            power::Event::LowPower(false) => return None,
        };
        let level = self.power.level?;
        Some(Hud {
            low: level <= low,
            // The warning is red in any case.
            saving: self.power.low_power && kind != HudKind::LowBattery,
            ..Hud::new(kind, level)
        })
    }
}

pub fn device(event: &devices::Event, low: f64) -> Option<Hud> {
    let (kind, device) = match event {
        devices::Event::Output(d) => (HudKind::Headphones, d),
        devices::Event::LowBattery(d) => (HudKind::LowHeadphones, d),
        _ => return None,
    };
    device
        .kind
        .is_airpods()
        .then(|| headphones(kind, device, low))
}

/// Their level often comes a moment after them.
pub fn level(event: &devices::Event, low: f64) -> Option<Hud> {
    match event {
        devices::Event::Changed(d) if d.kind.is_airpods() && d.battery.is_some() => {
            Some(headphones(HudKind::Headphones, d, low))
        }
        _ => None,
    }
}

fn headphones(kind: HudKind, device: &devices::Device, low: f64) -> Hud {
    use devices::Kind::{AirPodsMax, AirPodsMax2, AirPodsPro, AirPodsPro2, AirPodsPro3};
    let level = device.battery.unwrap_or_default();
    Hud {
        known: device.battery.is_some(),
        low: level <= low,
        pods: Some(match device.kind {
            AirPodsMax | AirPodsMax2 => Pods::OverEars,
            AirPodsPro | AirPodsPro2 | AirPodsPro3 => Pods::Pro,
            _ => Pods::Earbuds,
        }),
        ..Hud::new(kind, level)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn of_the_battery() {
        let mut n = Notices::default();
        assert_eq!(
            n.power(power::Event::ChargerConnected, 0.1),
            None,
            "no battery"
        );
        let state = power::State {
            level: Some(0.08),
            low_power: true,
            ..power::State::default()
        };
        assert_eq!(n.power(power::Event::State(state), 0.1), None);
        let hud = n.power(power::Event::LowBattery, 0.1).unwrap();
        assert!(hud.low && !hud.saving);
        assert!(n.power(power::Event::ChargerConnected, 0.1).unwrap().saving);
        assert_eq!(n.power(power::Event::LowPower(false), 0.1), None);
        let hud = n.power(power::Event::ChargerDisconnected, 0.1).unwrap();
        assert_eq!(hud.kind, HudKind::Unplugged);
    }

    #[test]
    fn of_headphones() {
        let mut d = devices::Device {
            address: String::new(),
            name: "x".into(),
            kind: devices::Kind::AirPodsPro2,
            battery: None,
        };
        let hud = device(&devices::Event::Output(d.clone()), 0.2).unwrap();
        assert!(!hud.known);
        d.battery = Some(0.7);
        assert_eq!(
            level(&devices::Event::Changed(d.clone()), 0.2)
                .unwrap()
                .value,
            0.7
        );
        assert_eq!(device(&devices::Event::Connected(d.clone()), 0.2), None);
        d.kind = devices::Kind::Mouse;
        assert_eq!(device(&devices::Event::LowBattery(d), 0.2), None);
    }

    #[test]
    fn a_focus_keeps_others_away() {
        let mut n = Notices::default();
        let c = Config {
            allow_volume_when_focused: false,
            ..Config::default()
        };
        let volume = Hud::new(HudKind::Volume, 0.5);
        assert!(n.wanted(&c, volume));
        assert!(n.focus(focus::Event::State(Some(true))).is_none());
        assert!(!n.wanted(&c, volume));
        assert!(n.focus(focus::Event::Changed(false)).unwrap().off);
        assert!(n.wanted(&c, volume));
    }
}
