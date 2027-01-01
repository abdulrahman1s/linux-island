//! Keys as text, with compose and dead keys. Not the one of smithay-client-toolkit, as that keeps
//! copies of what was typed.

use super::prompt::Key;
use super::secret::wipe;
use std::{os::fd::OwnedFd, time::Duration};
use xkbcommon::xkb::{self, Keysym, compose};

/// What a key does. The text is wiped after use.
pub struct Stroke {
    pub key: Key,
    text: [u8; 32],
    len: usize,
}

impl Stroke {
    const fn new(key: Key) -> Self {
        Self {
            key,
            text: [0; 32],
            len: 0,
        }
    }

    /// Nothing for control characters.
    fn text(mut from: String) -> Option<Self> {
        let mut s = Self::new(Key::Type);
        let good =
            !from.is_empty() && from.len() <= s.text.len() && !from.contains(char::is_control);
        if good {
            s.len = from.len();
            s.text[..s.len].copy_from_slice(from.as_bytes());
        }
        // SAFETY: zeros are valid text.
        wipe(unsafe { from.as_bytes_mut() }, 0);
        good.then_some(s)
    }

    pub fn bytes(&self) -> &[u8] {
        &self.text[..self.len]
    }
}

impl Drop for Stroke {
    fn drop(&mut self) {
        wipe(&mut self.text, 0);
    }
}

pub struct Keyboard {
    context: xkb::Context,
    state: Option<xkb::State>,
    compose: Option<compose::State>,
    /// Chosen here: shortcuts of the compositor do nothing while the screen is locked, and a
    /// password in another alphabet could not be typed.
    layout: Option<u32>,
    masks: [u32; 4],
    delay: Duration,
    gap: Option<Duration>,
    /// The key that repeats.
    held: Option<u32>,
}

impl Keyboard {
    pub fn new() -> Self {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let locale = ["LC_ALL", "LC_CTYPE", "LANG"]
            .into_iter()
            .find_map(|name| std::env::var_os(name).filter(|v| !v.is_empty()))
            .unwrap_or_else(|| "C".into());
        let table = compose::Table::new_from_locale(&context, &locale, compose::COMPILE_NO_FLAGS);
        Self {
            context,
            state: None,
            compose: table
                .ok()
                .map(|t| compose::State::new(&t, compose::STATE_NO_FLAGS)),
            layout: None,
            masks: [0; 4],
            delay: Duration::from_millis(600),
            gap: None,
            held: None,
        }
    }

    pub fn set_keymap(&mut self, fd: OwnedFd, size: u32) {
        // SAFETY: the compositor promises a keymap of this size.
        let keymap = unsafe {
            xkb::Keymap::new_from_fd(
                &self.context,
                fd,
                size as usize,
                xkb::KEYMAP_FORMAT_TEXT_V1,
                xkb::COMPILE_NO_FLAGS,
            )
        };
        match keymap {
            Ok(Some(k)) => self.set(&k),
            // The one before still works.
            _ => eprintln!("the compositor's keymap cannot be read"),
        }
    }

    fn set(&mut self, keymap: &xkb::Keymap) {
        self.state = Some(xkb::State::new(keymap));
        self.layout = None;
        self.update();
    }

    pub fn set_modifiers(&mut self, pressed: u32, latched: u32, locked: u32, layout: u32) {
        if layout != self.masks[3] {
            // The compositor's choice is the newer one.
            self.layout = None;
        }
        self.masks = [pressed, latched, locked, layout];
        self.update();
    }

    fn update(&mut self) {
        let [pressed, latched, locked, layout] = self.masks;
        let layout = self.layout.unwrap_or(layout);
        if let Some(s) = &mut self.state {
            s.update_mask(pressed, latched, locked, 0, 0, layout);
        }
    }

    /// Keys per second and milliseconds. 0 keys: they do not repeat.
    pub fn set_repeat(&mut self, rate: i32, delay: i32) {
        self.delay = Duration::from_millis(delay.max(0).unsigned_abs().into());
        self.gap = (rate > 0).then(|| Duration::from_secs(1) / rate.unsigned_abs());
    }

    fn is(&self, modifier: &str) -> bool {
        self.state
            .as_ref()
            .is_some_and(|s| s.mod_name_is_active(modifier, xkb::STATE_MODS_EFFECTIVE))
    }

    pub fn caps_lock(&self) -> bool {
        self.is(xkb::MOD_NAME_CAPS)
    }

    /// The name of the layout, if there are several.
    pub fn layout(&self) -> Option<String> {
        let s = self.state.as_ref()?;
        let keymap = s.get_keymap();
        let active = s.serialize_layout(xkb::STATE_LAYOUT_EFFECTIVE);
        (keymap.num_layouts() > 1).then(|| keymap.layout_get_name(active).to_owned())
    }

    pub fn next_layout(&mut self) {
        if let Some(s) = &self.state {
            let active = s.serialize_layout(xkb::STATE_LAYOUT_EFFECTIVE);
            self.layout = Some((active + 1) % s.get_keymap().num_layouts().max(1));
            self.update();
        }
    }

    /// Of a key as the kernel numbers them. Also says when to repeat it.
    pub fn press(&mut self, code: u32) -> (Option<Stroke>, Option<Duration>) {
        let stroke = self.stroke(code);
        let repeats = self
            .state
            .as_ref()
            .is_some_and(|s| s.get_keymap().key_repeats((code + 8).into()));
        if !repeats {
            return (stroke, None);
        }
        self.held = Some(code);
        (stroke, self.gap.map(|_| self.delay))
    }

    /// The held key once more, and when it comes again.
    pub fn repeat(&mut self) -> Option<(Option<Stroke>, Duration)> {
        let (code, gap) = (self.held?, self.gap?);
        Some((self.stroke(code), gap))
    }

    pub fn release(&mut self, code: u32) {
        self.held.take_if(|held| *held == code);
    }

    pub fn release_all(&mut self) {
        self.held = None;
        if let Some(c) = &mut self.compose {
            c.reset();
        }
    }

    fn stroke(&mut self, code: u32) -> Option<Stroke> {
        let (ctrl, logo) = (self.is(xkb::MOD_NAME_CTRL), self.is(xkb::MOD_NAME_LOGO));
        let code = (code + 8).into();
        let state = self.state.as_ref()?;
        let symbol = state.key_get_one_sym(code);
        let key = match symbol {
            Keysym::Return | Keysym::KP_Enter | Keysym::ISO_Enter => Some(Key::Enter),
            Keysym::Escape => Some(Key::Escape),
            Keysym::ISO_Left_Tab => Some(Key::Previous),
            Keysym::Tab if self.is(xkb::MOD_NAME_SHIFT) => Some(Key::Previous),
            Keysym::Tab => Some(Key::Next),
            Keysym::BackSpace | Keysym::Delete if ctrl || logo => Some(Key::Clear),
            Keysym::BackSpace => Some(Key::Backspace),
            Keysym::u | Keysym::U if ctrl => Some(Key::Clear),
            _ => None,
        };
        if let Some(key) = key {
            let composes = self.compose.as_mut().is_some_and(|c| {
                let half = c.status() == compose::Status::Composing;
                c.reset();
                half
            });
            // Backspace and Escape end a dead key first.
            return (!composes || key == Key::Enter).then(|| Stroke::new(key));
        }
        if ctrl && symbol == Keysym::space {
            self.next_layout();
            return None;
        }
        if ctrl || logo {
            return None;
        }
        if let Some(c) = &mut self.compose {
            if c.feed(symbol) == compose::FeedResult::Ignored {
                return None;
            }
            match c.status() {
                compose::Status::Composed => {
                    let text = c.utf8();
                    c.reset();
                    return Stroke::text(text?);
                }
                compose::Status::Nothing => {}
                compose::Status::Composing => return None,
                compose::Status::Cancelled => {
                    c.reset();
                    return None;
                }
            }
        }
        Stroke::text(state.key_get_utf8(code))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // As in linux/input-event-codes.h.
    const E: u32 = 18;
    const Q: u32 = 16;
    const QUOTE: u32 = 40;
    const SPACE: u32 = 57;
    const ENTER: u32 = 28;
    const SHIFT: u32 = 1;
    const CTRL: u32 = 4;

    /// `None` where the computer has no keyboard layouts, as in a build of Nix.
    fn keyboard(layouts: &str, variants: &str) -> Option<Keyboard> {
        let mut k = Keyboard::new();
        let flags = xkb::COMPILE_NO_FLAGS;
        let keymap =
            xkb::Keymap::new_from_names(&k.context, "", "", layouts, variants, None, flags)?;
        k.set(&keymap);
        Some(k)
    }

    fn typed(k: &mut Keyboard, code: u32) -> String {
        let (stroke, _) = k.press(code);
        stroke.map_or_else(String::new, |s| {
            String::from_utf8(s.bytes().to_vec()).unwrap()
        })
    }

    #[test]
    fn layouts_and_modifiers() {
        let Some(mut k) = keyboard("us,ara", ",") else {
            return;
        };
        assert_eq!(typed(&mut k, Q), "q");
        k.set_modifiers(SHIFT, 0, 0, 0);
        assert_eq!(typed(&mut k, Q), "Q");
        k.set_modifiers(0, 0, 2, 0);
        assert!(k.caps_lock());
        k.set_modifiers(0, 0, 0, 1);
        assert_eq!(typed(&mut k, Q), "ض");
        k.set_modifiers(CTRL, 0, 0, 1);
        assert_eq!(typed(&mut k, SPACE), "", "the next layout");
        k.set_modifiers(0, 0, 0, 1);
        assert_eq!(typed(&mut k, Q), "q");
        assert!(k.layout().unwrap().contains("English"));
    }

    #[test]
    fn dead_keys() {
        let Some(mut k) = keyboard("us", "intl") else {
            return;
        };
        let table = compose::Table::new_from_buffer(
            &k.context,
            "<dead_acute> <e> : \"é\"\n",
            "C",
            compose::FORMAT_TEXT_V1,
            compose::COMPILE_NO_FLAGS,
        );
        k.compose = Some(compose::State::new(
            &table.unwrap(),
            compose::STATE_NO_FLAGS,
        ));
        assert_eq!(typed(&mut k, QUOTE), "");
        assert_eq!(typed(&mut k, E), "é");
        assert_eq!(typed(&mut k, E), "e");
    }

    #[test]
    fn repeats_until_it_is_let_go() {
        let Some(mut k) = keyboard("us", "") else {
            return;
        };
        k.set_repeat(50, 300);
        assert_eq!(k.press(Q).1, Some(Duration::from_millis(300)));
        assert_eq!(k.repeat().unwrap().1, Duration::from_millis(20));
        k.release(E);
        assert!(k.repeat().is_some());
        k.release(Q);
        assert!(k.repeat().is_none());
        k.set_repeat(0, 300);
        assert_eq!(k.press(Q).1, None);
        assert_eq!(k.press(ENTER).0.unwrap().key, Key::Enter);
    }
}
