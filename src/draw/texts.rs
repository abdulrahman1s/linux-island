//! Texts that are laid out already. Most of them are the same in each frame, and to look for
//! their fonts takes longer than to draw them.

use super::Style;
use skia_safe::textlayout::Paragraph;
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

/// Changes its width where it is drawn, and nothing else.
pub type Laid = Rc<RefCell<Paragraph>>;

/// More than one view has.
const MOST: usize = 96;

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    text: String,
    /// The size and the space between letters, as bits.
    numbers: [u32; 2],
    weight: i32,
    color: u32,
    align: i32,
    /// 0 is one line without dots at its end.
    lines: usize,
}

/// Those of now, and those of before that were not asked for since.
#[derive(Default)]
pub struct Texts {
    new: BTreeMap<Key, Laid>,
    old: BTreeMap<Key, Laid>,
}

impl Texts {
    pub fn get(
        &mut self,
        text: &str,
        s: Style,
        lines: usize,
        make: impl FnOnce() -> Paragraph,
    ) -> Laid {
        let key = Key {
            text: text.into(),
            numbers: [s.size.to_bits(), s.kerning.to_bits()],
            weight: *s.weight,
            color: u32::from_be_bytes([s.color.a(), s.color.r(), s.color.g(), s.color.b()]),
            align: s.align as i32,
            lines,
        };
        if let Some(laid) = self.new.get(&key) {
            return laid.clone();
        }
        let laid = self
            .old
            .remove(&key)
            .unwrap_or_else(|| Rc::new(RefCell::new(make())));
        if self.new.len() >= MOST {
            self.old = std::mem::take(&mut self.new);
        }
        self.new.insert(key, laid.clone());
        laid
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::draw::{LABEL, Painter};

    #[test]
    fn keeps_what_is_in_use_and_forgets_the_rest() {
        let painter = Painter::new("Inter");
        let first = painter.paragraph("stays", LABEL);
        for i in 0..MOST * 5 {
            painter.paragraph(&i.to_string(), LABEL);
            assert!(Rc::ptr_eq(&first, &painter.paragraph("stays", LABEL)));
        }
        let texts = painter.texts.borrow();
        assert!(texts.new.len() + texts.old.len() <= 2 * MOST);
    }

    #[test]
    fn another_look_is_another_text() {
        let painter = Painter::new("Inter");
        let wide = |style| {
            painter
                .paragraph("Wide", style)
                .borrow()
                .max_intrinsic_width()
        };
        let small = wide(LABEL);
        let large = Style {
            size: LABEL.size * 2.,
            ..LABEL
        };
        assert!(wide(large) > small * 1.5);
        assert_eq!(wide(LABEL), small);
    }
}
