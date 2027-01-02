//! What can be chosen for the tool that is used, at the bottom of the window.

use super::{
    board::{COLORS, Tool},
    document::{Color, Kind, State},
    draw::rgba,
    icon::Icon,
    tr,
    window::{Editor, button, label, line, name_it, separator},
};
use gtk::{gdk, glib, prelude::*};
use std::{cell::Cell, rc::Rc};

/// What they were made for. Others are needed when it is not the same any more.
pub type For = (Tool, Option<Kind>, Option<u64>);

impl Editor {
    /// Fills the bar at the bottom.
    pub fn show_options(self: &Rc<Self>) {
        let bar = &self.options;
        while let Some(child) = bar.first_child() {
            bar.remove(&child);
        }
        self.size_of_crop.replace(None);
        let (tool, kind, selected) = {
            let board = self.board.borrow();
            (board.tool, board.kind(), board.selected)
        };
        match (tool, kind) {
            (Tool::Crop, _) => self.crop_options(),
            (Tool::Resize, _) => self.size_options(),
            (Tool::Pick(_), _) => bar.append(&label(&tr!("editor-pick-hint"), "hint")),
            (_, Some(kind)) => self.kind_options(kind),
            _ => bar.append(&label(&tr!("editor-select-hint"), "hint")),
        }
        if selected.is_some() {
            bar.append(&separator());
            let delete = button("edit-trash", &tr!("editor-delete"), Some("Delete"));
            self.on_click(&delete, |editor| {
                editor.board.borrow_mut().delete();
                editor.refresh();
            });
            bar.append(&delete);
        }
    }

    fn kind_options(self: &Rc<Self>, kind: Kind) {
        let bar = &self.options;
        if kind.hides() {
            bar.append(&self.slider(kind, &tr!("editor-strength")));
            bar.append(&label(&tr!("editor-hide-hint"), "hint"));
            return;
        }
        bar.append(&self.colors(kind));
        if kind != Kind::Cover {
            bar.append(&separator());
            let name = match kind {
                Kind::Text | Kind::Step => tr!("editor-size"),
                _ => tr!("editor-thickness"),
            };
            bar.append(&self.slider(kind, &name));
        }
        if let Kind::Rectangle | Kind::Ellipse | Kind::Text = kind {
            let (icon, name) = if kind == Kind::Text {
                ("edit-ground", tr!("editor-ground"))
            } else {
                ("edit-fill", tr!("editor-fill"))
            };
            let fill = gtk::ToggleButton::new();
            fill.set_child(Some(&Icon::new(icon, 18)));
            fill.add_css_class("tool");
            fill.set_tooltip_text(Some(&name));
            name_it(&fill, &name);
            fill.set_active(self.board.borrow().style(kind).fill);
            fill.connect_toggled(glib::clone!(
                #[weak(rename_to = editor)]
                self,
                move |fill| {
                    let on = fill.is_active();
                    let mut board = editor.board.borrow_mut();
                    board.restyle(kind, "fill", |s| s.fill = on);
                    drop(board);
                    editor.refresh();
                }
            ));
            bar.append(&fill);
        }
        let text = self.board.borrow().object().map(|o| (o.id, o.kind));
        if let Some((id, Kind::Text)) = text {
            let write = button("edit-write", &tr!("editor-write"), Some("Enter"));
            self.on_click(&write, move |editor| editor.write(id, false));
            bar.append(&write);
        }
    }

    fn slider(self: &Rc<Self>, kind: Kind, name: &str) -> gtk::Scale {
        let (least, most) = kind.sizes();
        let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, least, most, 1.);
        scale.set_width_request(120);
        scale.set_valign(gtk::Align::Center);
        scale.set_tooltip_text(Some(name));
        name_it(&scale, name);
        scale.set_value(self.board.borrow().style(kind).size);
        scale.connect_value_changed(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            move |scale| {
                let size = scale.value();
                let mut board = editor.board.borrow_mut();
                board.restyle(kind, "size", |s| s.size = size);
                drop(board);
                editor.refresh();
            }
        ));
        scale
    }

    fn colors(self: &Rc<Self>, kind: Kind) -> gtk::Box {
        let all = line(2);
        all.set_accessible_role(gtk::AccessibleRole::RadioGroup);
        name_it(&all, &tr!("editor-color"));
        let now = self.board.borrow().style(kind).color;
        let mut first: Option<gtk::ToggleButton> = None;
        for (color, name) in COLORS {
            let swatch = gtk::ToggleButton::new();
            swatch.add_css_class("swatch");
            swatch.set_valign(gtk::Align::Center);
            swatch.set_child(Some(&dot(color)));
            let name = tr!(&format!("editor-{name}"));
            swatch.set_tooltip_text(Some(&name));
            name_it(&swatch, &name);
            if let Some(first) = &first {
                swatch.set_group(Some(first));
            }
            first.get_or_insert_with(|| swatch.clone());
            swatch.set_active(color == now);
            swatch.connect_toggled(glib::clone!(
                #[weak(rename_to = editor)]
                self,
                move |swatch| {
                    if swatch.is_active() {
                        editor.set_color(kind, color);
                    }
                }
            ));
            all.append(&swatch);
        }
        let own = gtk::ColorDialogButton::new(Some(
            gtk::ColorDialog::builder()
                .title(tr!("editor-other-color"))
                .with_alpha(false)
                .build(),
        ));
        own.set_rgba(&rgba(now, 1.));
        own.add_css_class("own-color");
        own.set_valign(gtk::Align::Center);
        own.set_tooltip_text(Some(&tr!("editor-other-color")));
        name_it(&own, &tr!("editor-other-color"));
        own.connect_rgba_notify(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            #[weak(rename_to = swatches)]
            all,
            move |own| {
                let color = bytes(own.rgba());
                editor.set_color(kind, color);
                // None of the others is chosen then.
                let mut child = swatches.first_child();
                for (other, _) in COLORS {
                    let Some(swatch) = child.and_downcast::<gtk::ToggleButton>() else {
                        break;
                    };
                    swatch.set_active(other == color);
                    child = swatch.next_sibling();
                }
            }
        ));
        all.append(&own);
        let pick = button("edit-pick", &tr!("editor-pick"), Some("I"));
        self.on_click(&pick, move |editor| editor.choose(Tool::Pick(kind)));
        all.append(&pick);
        all
    }

    pub fn set_color(self: &Rc<Self>, kind: Kind, color: Color) {
        let mut board = self.board.borrow_mut();
        if board.style(kind).color == color {
            return;
        }
        board.restyle(kind, "color", |s| s.color = color);
        drop(board);
        self.refresh();
    }

    fn crop_options(self: &Rc<Self>) {
        let bar = &self.options;
        let (base, now) = {
            let board = self.board.borrow();
            let area = board.state().base.area();
            (area.w / area.h, board.aspect)
        };
        let aspects = [
            (tr!("editor-free"), None),
            (tr!("editor-original"), Some(base)),
            ("1:1".into(), Some(1.)),
            ("4:3".into(), Some(4. / 3.)),
            ("16:9".into(), Some(16. / 9.)),
            ("9:16".into(), Some(9. / 16.)),
        ];
        let all = line(4);
        all.set_accessible_role(gtk::AccessibleRole::RadioGroup);
        name_it(&all, &tr!("editor-aspect"));
        let mut first: Option<gtk::ToggleButton> = None;
        let mut found = false;
        for (name, aspect) in aspects {
            let chip = gtk::ToggleButton::with_label(&name);
            chip.add_css_class("chip");
            if let Some(first) = &first {
                chip.set_group(Some(first));
            }
            first.get_or_insert_with(|| chip.clone());
            if aspect == now && !found {
                found = true;
                chip.set_active(true);
            }
            chip.connect_toggled(glib::clone!(
                #[weak(rename_to = editor)]
                self,
                move |chip| {
                    if chip.is_active() {
                        editor.board.borrow_mut().crop_to(aspect);
                        editor.refresh();
                    }
                }
            ));
            all.append(&chip);
        }
        bar.append(&all);
        bar.append(&separator());
        let size = label("", "numbers");
        bar.append(&size);
        self.size_of_crop.replace(Some(size));
        let reset = gtk::Button::with_label(&tr!("editor-reset"));
        reset.add_css_class("chip");
        self.on_click(&reset, |editor| {
            editor.board.borrow_mut().reset_crop();
            editor.show_options();
            editor.refresh();
        });
        bar.append(&reset);
        let done = gtk::Button::with_label(&tr!("editor-done"));
        done.add_css_class("chip");
        done.add_css_class("main");
        done.set_tooltip_text(Some("Enter"));
        self.on_click(&done, |editor| editor.choose(Tool::Select));
        bar.append(&done);
    }

    fn size_options(self: &Rc<Self>) {
        let bar = &self.options;
        let crop = self.board.borrow().state().crop;
        let (old_w, old_h) = (crop.w, crop.h);
        let field = |value: f64, unit: &str, name: &str| {
            let text = gtk::Text::new();
            text.set_input_purpose(gtk::InputPurpose::Digits);
            text.set_max_length(5);
            text.set_width_chars(5);
            text.set_max_width_chars(5);
            text.set_text(&value.to_string());
            name_it(&text, name);
            let pill = line(3);
            pill.add_css_class("pill");
            pill.set_valign(gtk::Align::Center);
            pill.append(&text);
            pill.append(&label(unit, "unit"));
            pill.set_tooltip_text(Some(name));
            (pill, text)
        };
        let pixels = tr!("editor-pixels");
        let (wide, w) = field(old_w, &pixels, &tr!("editor-width"));
        let (high, h) = field(old_h, &pixels, &tr!("editor-height"));
        let (part, percent) = field(100., "%", &tr!("editor-percent"));
        let keep = gtk::ToggleButton::new();
        keep.set_child(Some(&Icon::new("link", 16)));
        keep.add_css_class("tool");
        keep.set_active(true);
        keep.set_tooltip_text(Some(&tr!("editor-keep-aspect")));
        name_it(&keep, &tr!("editor-keep-aspect"));
        let apply = gtk::Button::with_label(&tr!("editor-resize-apply"));
        apply.add_css_class("chip");
        apply.add_css_class("main");

        // A change of one changes the others, and these must not change it again.
        let busy = Rc::new(Cell::new(false));
        let read = |text: &gtk::Text| latin(&text.text()).parse::<f64>().ok().filter(|v| *v > 0.);
        let check = glib::clone!(
            #[weak]
            w,
            #[weak]
            h,
            #[weak]
            apply,
            move || {
                let size = read(&w).zip(read(&h));
                let good = size.is_some_and(|(w, h)| super::fits(w as i32, h as i32));
                let same = size == Some((old_w, old_h));
                apply.set_sensitive(good && !same);
            }
        );
        check();
        let follow = |from: &gtk::Text, change: Box<dyn Fn(f64)>| {
            from.connect_changed(glib::clone!(
                #[strong]
                busy,
                #[strong]
                check,
                move |from| {
                    if busy.replace(true) {
                        return;
                    }
                    if let Some(value) = read(from) {
                        change(value);
                    }
                    busy.set(false);
                    check();
                }
            ));
        };
        let set = |text: &gtk::Text, value: f64| text.set_text(&value.round().max(1.).to_string());
        follow(
            &w,
            Box::new(glib::clone!(
                #[weak]
                h,
                #[weak]
                percent,
                #[weak]
                keep,
                move |value| if keep.is_active() {
                    set(&h, value * old_h / old_w);
                    set(&percent, value / old_w * 100.);
                }
            )),
        );
        follow(
            &h,
            Box::new(glib::clone!(
                #[weak]
                w,
                #[weak]
                percent,
                #[weak]
                keep,
                move |value| if keep.is_active() {
                    set(&w, value * old_w / old_h);
                    set(&percent, value / old_h * 100.);
                }
            )),
        );
        follow(
            &percent,
            Box::new(glib::clone!(
                #[weak]
                w,
                #[weak]
                h,
                move |value| {
                    set(&w, old_w * value / 100.);
                    set(&h, old_h * value / 100.);
                }
            )),
        );
        keep.connect_toggled(glib::clone!(
            #[weak]
            w,
            move |keep| {
                if keep.is_active() {
                    w.emit_by_name::<()>("changed", &[]);
                }
            }
        ));
        self.on_click(
            &apply,
            glib::clone!(
                #[weak]
                w,
                #[weak]
                h,
                move |editor| {
                    let Some((w, h)) = read(&w).zip(read(&h)) else {
                        return;
                    };
                    editor.transform(|s| s.resize(w as usize, h as usize));
                }
            ),
        );
        for text in [&w, &h, &percent] {
            text.connect_activate(glib::clone!(
                #[weak]
                apply,
                move |_| {
                    if apply.is_sensitive() {
                        apply.emit_clicked();
                    }
                }
            ));
        }
        bar.append(&wide);
        bar.append(&keep);
        bar.append(&high);
        bar.append(&part);
        for half in [50., 75.] {
            let chip = gtk::Button::with_label(&tr!("editor-percent-of", part = half));
            chip.add_css_class("chip");
            chip.connect_clicked(glib::clone!(
                #[weak]
                percent,
                #[weak]
                keep,
                move |_| {
                    keep.set_active(true);
                    percent.set_text(&half.to_string());
                }
            ));
            bar.append(&chip);
        }
        bar.append(&apply);
    }

    pub fn transform(self: &Rc<Self>, change: impl FnOnce(&mut State)) {
        self.board.borrow_mut().transform(change);
        self.show_options();
        self.refresh();
    }
}

fn bytes(color: gdk::RGBA) -> Color {
    [color.red(), color.green(), color.blue()].map(|c| (c * 255.).round() as u8)
}

fn dot(color: Color) -> gtk::Widget {
    let dot = gtk::DrawingArea::new();
    dot.set_content_width(16);
    dot.set_content_height(16);
    dot.set_halign(gtk::Align::Center);
    dot.set_valign(gtk::Align::Center);
    dot.add_css_class("dot");
    dot.set_draw_func(move |_, context, _, _| {
        let [r, g, b] = color.map(|c| f64::from(c) / 255.);
        context.set_source_rgb(r, g, b);
        let _ = context.paint();
    });
    dot.set_overflow(gtk::Overflow::Hidden);
    dot.upcast()
}

/// Of an Arabic or Persian keyboard.
fn latin(text: &str) -> String {
    let digit = |c: char| match c {
        '٠'..='٩' => char::from(b'0' + (c as u32 - '٠' as u32) as u8),
        '۰'..='۹' => char::from(b'0' + (c as u32 - '۰' as u32) as u8),
        _ => c,
    };
    text.trim().chars().map(digit).collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn digits_of_other_keyboards() {
        assert_eq!(super::latin(" ١٢٠٫"), "120٫");
        assert_eq!(super::latin("۴۵6"), "456");
    }
}
