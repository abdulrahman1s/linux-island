//! The window: tools above the picture, their options below it.

use super::{
    board::{Board, Tool},
    canvas::{self, Canvas},
    document::Kind,
    draw::{self, Painter},
    files,
    geometry::{Area, Point},
    icon::Icon,
    look,
    options::For,
    pixels::Pixels,
    tr,
};
use anyhow::{Context, Result};
use gtk::{gdk, gio, glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

pub struct Editor {
    window: gtk::ApplicationWindow,
    path: PathBuf,
    pub board: RefCell<Board>,
    painter: RefCell<Painter>,
    canvas: Canvas,
    tools: RefCell<Vec<(Tool, gtk::ToggleButton)>>,
    undo: gtk::Button,
    redo: gtk::Button,
    /// Copy, save and what else writes.
    writers: RefCell<Vec<gtk::Widget>>,
    pub options: gtk::Box,
    made_for: Cell<Option<For>>,
    pub size_of_crop: RefCell<Option<gtk::Label>>,
    zoom: gtk::Button,
    toast: gtk::Revealer,
    toast_text: gtk::Label,
    toasts: Cell<u32>,
    mouse: Cell<Point>,
    space: Cell<bool>,
    /// It is being written.
    busy: Cell<bool>,
    writing: RefCell<Option<gtk::Popover>>,
}

const TOOLS: [&[(Tool, &str, &str)]; 4] = [
    &[
        (Tool::Select, "select", "V"),
        (Tool::Crop, "crop", "C"),
        (Tool::Resize, "resize", "S"),
    ],
    &[
        (Tool::Draw(Kind::Blur), "blur", "B"),
        (Tool::Draw(Kind::Pixelate), "pixelate", "X"),
        (Tool::Draw(Kind::Cover), "cover", "K"),
    ],
    &[
        (Tool::Draw(Kind::Highlight), "highlight", "H"),
        (Tool::Draw(Kind::Pen), "pen", "P"),
        (Tool::Draw(Kind::Arrow), "arrow", "A"),
        (Tool::Draw(Kind::Line), "line", "L"),
        (Tool::Draw(Kind::Rectangle), "rectangle", "R"),
        (Tool::Draw(Kind::Ellipse), "ellipse", "O"),
    ],
    &[
        (Tool::Draw(Kind::Text), "text", "T"),
        (Tool::Draw(Kind::Step), "step", "N"),
    ],
];

/// Below this the buttons only have their symbols.
const WIDE: i32 = 900;

// ---- Small parts ----

pub fn line(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Horizontal, spacing)
}

pub fn label(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class(class);
    label
}

pub fn separator() -> gtk::Separator {
    gtk::Separator::new(gtk::Orientation::Vertical)
}

pub fn name_it(control: &impl IsA<gtk::Accessible>, name: &str) {
    control.update_property(&[gtk::accessible::Property::Label(name)]);
}

fn with_key(name: &str, key: Option<&str>) -> String {
    // Keys are Latin: without the marks they would change places with the brackets in Arabic.
    key.map_or_else(
        || name.to_owned(),
        |key| format!("{name} (\u{2068}{key}\u{2069})"),
    )
}

pub fn button(icon: &str, name: &str, key: Option<&str>) -> gtk::Button {
    let button = gtk::Button::new();
    button.set_child(Some(&Icon::new(icon, 18)));
    button.add_css_class("tool");
    button.set_valign(gtk::Align::Center);
    button.set_tooltip_text(Some(&with_key(name, key)));
    name_it(&button, name);
    button
}

/// With its name beside the symbol if there is room.
fn named(icon: &str, name: &str, key: &str) -> (gtk::Button, gtk::Label) {
    let content = line(6);
    content.append(&Icon::new(icon, 16));
    let text = gtk::Label::new(Some(name));
    content.append(&text);
    let button = gtk::Button::new();
    button.set_child(Some(&content));
    button.add_css_class("action");
    button.set_valign(gtk::Align::Center);
    button.set_tooltip_text(Some(&with_key(name, Some(key))));
    name_it(&button, name);
    (button, text)
}

// ---- The window ----

pub fn build(app: &gtk::Application, path: PathBuf, picture: Pixels) {
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title(tr!(
            "editor-title",
            name = path.file_name().unwrap_or_default().to_string_lossy()
        ))
        .build();
    window.add_css_class("editor");
    if std::env::var_os("NIRI_SOCKET").is_some() {
        window.add_css_class("bare");
    }
    if let Err(error) = look::add_font(&window) {
        eprintln!("{error:#}");
    }
    let (width, height) = usual_size(&picture);
    window.set_default_size(width, height);
    let painter = Painter::new(&window.pango_context());
    let editor = Rc::new(Editor {
        path,
        board: RefCell::new(Board::new(picture)),
        painter: RefCell::new(painter),
        canvas: Canvas::new(),
        tools: RefCell::default(),
        undo: button("edit-undo", &tr!("editor-undo"), Some("Ctrl+Z")),
        redo: button("edit-redo", &tr!("editor-redo"), Some("Ctrl+Shift+Z")),
        writers: RefCell::default(),
        options: line(8),
        made_for: Cell::new(None),
        size_of_crop: RefCell::default(),
        zoom: gtk::Button::with_label(""),
        toast: gtk::Revealer::new(),
        toast_text: label("", "toast"),
        toasts: Cell::new(0),
        mouse: Cell::default(),
        space: Cell::new(false),
        busy: Cell::new(false),
        writing: RefCell::default(),
        window,
    });
    editor.build_header();
    editor.build_content();
    editor.follow_mouse();
    editor.follow_keys();
    editor.window.connect_close_request(glib::clone!(
        #[strong]
        editor,
        move |_| editor.close_asked()
    ));
    editor.refresh();
    editor.window.present();
    editor.canvas.grab_focus();
}

/// Large enough for the picture, if the display is.
fn usual_size(picture: &Pixels) -> (i32, i32) {
    let display = gdk::Display::default().expect("GTK has started");
    let monitor = display.monitors().item(0).and_downcast::<gdk::Monitor>();
    let (room, scale) = monitor.map_or((Area::new(0., 0., 1280., 800.), 1.), |m| {
        let g = m.geometry();
        (
            Area::new(0., 0., g.width().into(), g.height().into()),
            m.scale(),
        )
    });
    let side = |size: usize, more: f64, least: f64, room: f64| {
        (size as f64 / scale + more)
            .clamp(least, 1500.)
            .min(room * 0.85) as i32
    };
    (
        side(picture.w, 40., 940., room.w),
        side(picture.h, 150., 600., room.h),
    )
}

impl Editor {
    pub fn on_click(self: &Rc<Self>, button: &gtk::Button, act: impl Fn(&Rc<Self>) + 'static) {
        button.connect_clicked(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            move |_| act(&editor)
        ));
    }

    fn build_header(self: &Rc<Self>) {
        let start = line(4);
        let (cancel, cancel_text) = named("edit-close", &tr!("editor-cancel"), "Esc");
        self.on_click(&cancel, |editor| editor.window.close());
        start.append(&cancel);
        for (button, redo) in [(&self.undo, false), (&self.redo, true)] {
            button.add_css_class("directed");
            self.on_click(button, move |editor| editor.step(redo));
            start.append(button);
        }

        let middle = line(2);
        middle.set_accessible_role(gtk::AccessibleRole::Toolbar);
        name_it(&middle, &tr!("editor-tools"));
        let mut first: Option<gtk::ToggleButton> = None;
        for (i, group) in TOOLS.iter().enumerate() {
            if i > 0 {
                middle.append(&separator());
            }
            for (tool, name, key) in *group {
                let button = gtk::ToggleButton::new();
                button.set_child(Some(&Icon::new(&format!("edit-{name}"), 18)));
                button.add_css_class("tool");
                button.set_valign(gtk::Align::Center);
                let name = tr!(&format!("editor-{name}"));
                button.set_tooltip_text(Some(&with_key(&name, Some(key))));
                name_it(&button, &name);
                if let Some(first) = &first {
                    button.set_group(Some(first));
                }
                first.get_or_insert_with(|| button.clone());
                let tool = *tool;
                button.connect_clicked(glib::clone!(
                    #[weak(rename_to = editor)]
                    self,
                    move |_| editor.choose(tool)
                ));
                middle.append(&button);
                self.tools.borrow_mut().push((tool, button));
            }
        }

        let end = line(4);
        end.append(&self.menu());
        let (copy, copy_text) = named("copy", &tr!("editor-copy"), "Ctrl+C");
        self.on_click(&copy, |editor| editor.copy());
        let (save, save_text) = named("edit-save", &tr!("editor-save"), "Ctrl+S");
        save.add_css_class("main");
        self.on_click(&save, |editor| editor.save(None));
        for button in [copy, save] {
            end.append(&button);
            self.writers.borrow_mut().push(button.upcast());
        }

        let all = gtk::CenterBox::new();
        all.add_css_class("tools");
        all.set_start_widget(Some(&start));
        all.set_center_widget(Some(&middle));
        all.set_end_widget(Some(&end));
        let handle = gtk::WindowHandle::new();
        handle.set_child(Some(&all));
        self.window.set_titlebar(Some(&handle));

        let texts = [cancel_text, copy_text, save_text];
        self.canvas.connect_resized(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            move || {
                let canvas = &editor.canvas;
                let wide = canvas.width() >= WIDE;
                if texts[0].is_visible() != wide {
                    // Not while the window gives everything its place.
                    let texts = texts.clone();
                    glib::idle_add_local_once(move || {
                        texts.iter().for_each(|text| text.set_visible(wide));
                    });
                }
                let size = (f64::from(canvas.width()), f64::from(canvas.height()));
                let scale = canvas.scale();
                editor.board.borrow_mut().resize_window(size, scale);
                glib::idle_add_local_once(glib::clone!(
                    #[weak]
                    editor,
                    move || editor.refresh()
                ));
            }
        ));
    }

    fn menu(self: &Rc<Self>) -> gtk::MenuButton {
        let menu = gio::Menu::new();
        let turns = gio::Menu::new();
        let add = |menu: &gio::Menu, name: &str, act: fn(&Rc<Self>)| {
            let action = gio::SimpleAction::new(name, None);
            action.connect_activate(glib::clone!(
                #[weak(rename_to = editor)]
                self,
                move |_, _| {
                    act(&editor);
                    // The menu gives it back to its button.
                    glib::idle_add_local_once(move || {
                        editor.canvas.grab_focus();
                    });
                }
            ));
            self.window.add_action(&action);
            let text = tr!(&format!("editor-{name}"));
            menu.append(Some(&text), Some(&format!("win.{name}")));
        };
        add(&turns, "turn-right", |e| e.transform(|s| s.turn(true)));
        add(&turns, "turn-left", |e| e.transform(|s| s.turn(false)));
        add(&turns, "mirror-sideways", |e| {
            e.transform(|s| s.mirror(true));
        });
        add(&turns, "mirror-upside", |e| {
            e.transform(|s| s.mirror(false))
        });
        menu.append_section(None, &turns);
        let files = gio::Menu::new();
        add(&files, "save-as", |editor| editor.save_as());
        menu.append_section(None, &files);
        let more = gtk::MenuButton::new();
        more.set_child(Some(&Icon::new("edit-more", 18)));
        more.add_css_class("more");
        more.set_valign(gtk::Align::Center);
        more.set_tooltip_text(Some(&tr!("editor-more")));
        name_it(&more, &tr!("editor-more"));
        more.set_menu_model(Some(&menu));
        more
    }

    fn build_content(self: &Rc<Self>) {
        let all = gtk::Overlay::new();
        all.add_css_class("board");
        all.set_child(Some(&self.canvas));

        self.options.add_css_class("options");
        self.options.set_halign(gtk::Align::Center);
        self.options.set_valign(gtk::Align::End);
        self.options
            .set_accessible_role(gtk::AccessibleRole::Toolbar);
        name_it(&self.options, &tr!("editor-options"));
        all.add_overlay(&self.options);

        self.zoom.add_css_class("zoom");
        self.zoom.set_halign(gtk::Align::End);
        self.zoom.set_valign(gtk::Align::Start);
        self.zoom
            .set_tooltip_text(Some(&with_key(&tr!("editor-fit"), Some("0"))));
        self.on_click(&self.zoom, |editor| {
            let mut board = editor.board.borrow_mut();
            // There and back.
            if board.fits {
                board.zoom_to(1., None);
            } else {
                board.fit();
            }
            drop(board);
            editor.refresh();
        });
        all.add_overlay(&self.zoom);

        self.toast.set_child(Some(&self.toast_text));
        self.toast
            .set_transition_type(gtk::RevealerTransitionType::Crossfade);
        self.toast.set_halign(gtk::Align::Center);
        self.toast.set_valign(gtk::Align::Start);
        self.toast.set_can_target(false);
        all.add_overlay(&self.toast);
        self.window.set_child(Some(&all));

        self.canvas.connect_draw(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            move |snapshot| {
                let mut painter = editor.painter.borrow_mut();
                let board = editor.board.borrow();
                canvas::draw(snapshot, &board, &mut painter, editor.canvas.scale());
            }
        ));
        // Another display can have another scale.
        self.canvas.connect_realize(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            move |canvas| {
                let Some(surface) = canvas.native().and_then(|n| n.surface()) else {
                    return;
                };
                surface.connect_scale_notify(glib::clone!(
                    #[weak]
                    editor,
                    move |_| editor.canvas.queue_resize()
                ));
            }
        ));
    }

    /// After anything has changed.
    pub fn refresh(self: &Rc<Self>) {
        let painter = self.painter.borrow();
        let mut board = self.board.borrow_mut();
        let sizes: Vec<_> = board
            .state()
            .objects
            .iter()
            .filter(|o| o.kind == Kind::Text)
            .map(|o| (o.id, painter.extent(o)))
            .collect();
        for (id, size) in sizes {
            board.document.measured(id, size);
        }
        self.undo.set_sensitive(board.document.can_undo());
        self.redo.set_sensitive(board.document.can_redo());
        let percent = (board.zoom() * 100.).round();
        self.zoom
            .set_label(&tr!("editor-percent-of", part = percent));
        if let Some(label) = &*self.size_of_crop.borrow() {
            let crop = board.state().crop;
            label.set_label(&format!("\u{2068}{} × {}\u{2069}", crop.w, crop.h));
        }
        let objects = &board.state().objects;
        let place = objects.iter().position(|o| Some(o.id) == board.selected);
        let (w, h) = (board.state().crop.w, board.state().crop.h);
        let text = match place {
            Some(at) => tr!(
                "editor-selected",
                what = kind_name(objects[at].kind),
                number = at + 1,
                count = objects.len()
            ),
            None => tr!("editor-picture", width = w, height = h),
        };
        name_it(&self.canvas, &text);
        let made_for = (board.tool, board.kind(), board.selected);
        drop((board, painter));
        if self.made_for.replace(Some(made_for)) != Some(made_for) {
            self.show_options();
            for (tool, button) in self.tools.borrow().iter() {
                let on = *tool == made_for.0
                    || matches!(made_for.0, Tool::Pick(kind) if *tool == Tool::Draw(kind));
                button.set_active(on);
            }
        }
        self.point();
        self.canvas.queue_draw();
    }

    /// The form of the pointer.
    fn point(&self) {
        let board = self.board.borrow();
        let name = canvas::cursor(&board, self.mouse.get(), self.space.get());
        self.canvas.set_cursor_from_name(Some(name));
    }

    pub fn choose(self: &Rc<Self>, tool: Tool) {
        self.board.borrow_mut().choose(tool);
        self.refresh();
        // So that the keys draw and move.
        self.canvas.grab_focus();
    }

    fn step(self: &Rc<Self>, redo: bool) {
        let mut board = self.board.borrow_mut();
        let _ = if redo { board.redo() } else { board.undo() };
        drop(board);
        self.made_for.set(None);
        self.refresh();
    }

    // ---- Mouse ----

    fn follow_mouse(self: &Rc<Self>) {
        let drag = gtk::GestureDrag::new();
        drag.set_button(0);
        drag.connect_drag_begin(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            move |drag, x, y| {
                let at = Point::new(x, y);
                editor.canvas.grab_focus();
                let pan = match drag.current_button() {
                    gdk::BUTTON_PRIMARY => editor.space.get(),
                    gdk::BUTTON_MIDDLE => true,
                    _ => {
                        drag.set_state(gtk::EventSequenceState::Denied);
                        return;
                    }
                };
                editor.press(at, pan);
            }
        ));
        drag.connect_drag_update(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            move |drag, x, y| {
                let Some((from_x, from_y)) = drag.start_point() else {
                    return;
                };
                let at = Point::new(from_x + x, from_y + y);
                let even = drag
                    .current_event_state()
                    .contains(gdk::ModifierType::SHIFT_MASK);
                editor.mouse.set(at);
                editor.board.borrow_mut().drag(at, even);
                editor.refresh();
            }
        ));
        drag.connect_end(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            move |_, _| {
                editor.board.borrow_mut().release();
                editor.refresh();
            }
        ));
        self.canvas.add_controller(drag);

        let clicks = gtk::GestureClick::new();
        clicks.connect_pressed(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            move |_, count, _, _| {
                let text = editor.board.borrow().object().map(|o| (o.id, o.kind));
                if count == 2
                    && let Some((id, Kind::Text)) = text
                {
                    editor.write(id, false);
                }
            }
        ));
        self.canvas.add_controller(clicks);

        let motion = gtk::EventControllerMotion::new();
        motion.connect_motion(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            move |_, x, y| {
                editor.mouse.set(Point::new(x, y));
                editor.point();
            }
        ));
        self.canvas.add_controller(motion);

        let scroll = gtk::EventControllerScroll::new(
            gtk::EventControllerScrollFlags::BOTH_AXES | gtk::EventControllerScrollFlags::KINETIC,
        );
        scroll.connect_scroll(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |scroll, x, y| {
                let keys = scroll.current_event_state();
                let wheel = scroll.unit() == gdk::ScrollUnit::Wheel;
                let mut board = editor.board.borrow_mut();
                if keys.contains(gdk::ModifierType::CONTROL_MASK) {
                    let speed = if wheel { 0.18 } else { 0.01 };
                    let zoom = board.zoom() * (-y * speed).exp();
                    board.zoom_to(zoom, Some(editor.mouse.get()));
                } else {
                    let far = if wheel { 60. } else { 1. };
                    // A wheel goes sideways with Shift.
                    let sideways = wheel && keys.contains(gdk::ModifierType::SHIFT_MASK);
                    let (x, y) = if sideways && x == 0. { (y, 0.) } else { (x, y) };
                    board.pan(Point::new(-x * far, -y * far));
                }
                drop(board);
                editor.refresh();
                glib::Propagation::Stop
            }
        ));
        self.canvas.add_controller(scroll);

        let pinch = gtk::GestureZoom::new();
        let before = Rc::new(Cell::new(1.));
        pinch.connect_begin(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            #[strong]
            before,
            move |_, _| {
                // The first finger has begun to draw.
                editor.board.borrow_mut().release();
                before.set(editor.board.borrow().zoom());
            }
        ));
        pinch.connect_scale_changed(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            move |pinch, scale| {
                let at = pinch.bounding_box_center().map(|(x, y)| Point::new(x, y));
                editor.board.borrow_mut().zoom_to(before.get() * scale, at);
                editor.refresh();
            }
        ));
        self.canvas.add_controller(pinch);
    }

    fn press(self: &Rc<Self>, at: Point, pan: bool) {
        self.mouse.set(at);
        let mut board = self.board.borrow_mut();
        let p = board.view.to_picture(at);
        if let (Tool::Pick(kind), false) = (board.tool, pan) {
            drop(board);
            self.pick(kind, p);
            return;
        }
        let was_text = board.object().filter(|o| o.kind == Kind::Text);
        let was_text = was_text.map(|o| o.id);
        board.press(at, pan);
        // A click beside all others begins a new text.
        let new = board.tool == Tool::Draw(Kind::Text) && !pan && !board.is_dragging();
        if new {
            let near = 2. / board.view.zoom;
            let there = board.state().find(p, near);
            let there = there.filter(|id| {
                let object = board.state().object(*id);
                Some(*id) != was_text && object.is_some_and(|o| o.kind == Kind::Text)
            });
            let id = there.unwrap_or_else(|| {
                let half = board.style(Kind::Text).size * board.unit * 0.6;
                board.place_at(Kind::Text, p.minus(Point::new(0., half)))
            });
            board.select(Some(id));
            drop(board);
            self.refresh();
            self.write(id, there.is_none());
            return;
        }
        drop(board);
        self.refresh();
    }

    fn pick(self: &Rc<Self>, kind: Kind, p: Point) {
        let found = {
            let board = self.board.borrow();
            let pixel = Area::new(p.x.floor(), p.y.floor(), 1., 1.);
            if !board.shown().has(p) {
                return;
            }
            let node = self.painter.borrow_mut().picture(board.state());
            node.and_then(|node| draw::pixels(&node, pixel).ok())
        };
        if let Some(pixel) = found {
            let [r, g, b, _] = pixel.at(0, 0);
            self.set_color(kind, [r, g, b]);
            self.say(&format!("\u{2068}#{r:02x}{g:02x}{b:02x}\u{2069}"));
        }
        let selected = self.board.borrow().selected;
        // A line of the pen stays selected only with the other tool.
        let back = if selected.is_some() {
            Tool::Select
        } else {
            Tool::Draw(kind)
        };
        self.choose(back);
    }

    // ---- Text ----

    /// Opens a small window to write in. The text on the picture follows.
    pub fn write(self: &Rc<Self>, id: u64, new: bool) {
        let (text, frame) = {
            let board = self.board.borrow();
            let Some(o) = board.state().object(id) else {
                return;
            };
            (o.text.clone(), board.view.area(o.frame()))
        };
        let view = gtk::TextView::new();
        view.set_wrap_mode(gtk::WrapMode::WordChar);
        view.set_accepts_tab(false);
        view.buffer().set_text(&text);
        view.buffer()
            .select_range(&view.buffer().start_iter(), &view.buffer().end_iter());
        name_it(&view, &tr!("editor-text"));
        let scroll = gtk::ScrolledWindow::builder()
            .child(&view)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(140)
            .width_request(260)
            .build();
        let all = gtk::Box::new(gtk::Orientation::Vertical, 4);
        all.append(&scroll);
        all.append(&label(&tr!("editor-write-hint"), "hint"));
        let popover = gtk::Popover::builder()
            .child(&all)
            .position(gtk::PositionType::Bottom)
            .build();
        popover.add_css_class("writing");
        popover.set_parent(&self.canvas);
        let place = |popover: &gtk::Popover, a: Area| {
            popover.set_pointing_to(Some(&gdk::Rectangle::new(
                a.x as i32,
                a.y as i32,
                a.w.max(1.) as i32,
                a.h.max(1.) as i32,
            )));
        };
        place(&popover, frame);

        view.buffer().connect_changed(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            #[weak]
            popover,
            move |buffer| {
                let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
                editor.board.borrow_mut().write(id, &text);
                editor.refresh();
                let board = editor.board.borrow();
                if let Some(o) = board.state().object(id) {
                    place(&popover, board.view.area(o.frame()));
                }
            }
        ));
        // While a word is being put together, Enter belongs to the input method.
        let composing = Rc::new(Cell::new(false));
        view.connect_preedit_changed(glib::clone!(
            #[strong]
            composing,
            move |_, text| composing.set(!text.is_empty())
        ));
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak]
            popover,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, state| {
                let enter = matches!(key, gdk::Key::Return | gdk::Key::KP_Enter);
                let more = state.contains(gdk::ModifierType::SHIFT_MASK);
                if enter && !more && !composing.get() {
                    popover.popdown();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            }
        ));
        view.add_controller(keys);
        popover.connect_closed(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            move |popover| {
                editor.written(id, new);
                let popover = popover.clone();
                // Not while it is being closed.
                glib::idle_add_local_once(move || popover.unparent());
            }
        ));
        self.writing.replace(Some(popover.clone()));
        popover.popup();
        view.grab_focus();
    }

    fn written(self: &Rc<Self>, id: u64, new: bool) {
        self.writing.replace(None);
        let mut board = self.board.borrow_mut();
        let empty = board.state().object(id).is_some_and(|o| o.is_nothing(1.));
        if empty {
            if new {
                board.document.forget();
            } else {
                board.document.change(Some((id, "text")), |s| s.remove(id));
            }
            board.select(None);
        }
        board.document.settle();
        drop(board);
        self.refresh();
        self.canvas.grab_focus();
    }

    // ---- Keys ----

    fn follow_keys(self: &Rc<Self>) {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, code, state| {
                if editor.key(key, code, state) {
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            }
        ));
        keys.connect_key_released(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            move |_, key, _, _| {
                if key == gdk::Key::space {
                    editor.space.set(false);
                    editor.point();
                }
            }
        ));
        self.window.add_controller(keys);
    }

    /// Whether it did something.
    fn key(self: &Rc<Self>, key: gdk::Key, code: u32, state: gdk::ModifierType) -> bool {
        let control = state.contains(gdk::ModifierType::CONTROL_MASK);
        let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
        if state.contains(gdk::ModifierType::ALT_MASK) || self.writing.borrow().is_some() {
            return false;
        }
        let letter = latin_letter(&self.canvas.display(), code, key);
        if control {
            match (letter, key) {
                (Some('s'), _) if shift => self.save_as(),
                (Some('s'), _) => self.save(None),
                (Some('w' | 'q'), _) => self.window.close(),
                _ if self.is_typing() => return false,
                (Some('z'), _) => self.step(shift),
                (Some('y'), _) => self.step(true),
                (Some('c'), _) => self.copy(),
                _ => return self.zoom_key(key) || self.canvas_key(key, true, shift),
            }
            return true;
        }
        if key == gdk::Key::Escape {
            let board = self.board.borrow();
            let (selected, tool) = (board.selected, board.tool);
            drop(board);
            if selected.is_some() && !matches!(tool, Tool::Pick(_)) {
                self.board.borrow_mut().select(None);
                self.refresh();
            } else if let Tool::Crop | Tool::Resize | Tool::Pick(_) = tool {
                self.choose(Tool::Select);
            } else {
                self.window.close();
            }
            return true;
        }
        if self.is_typing() {
            return false;
        }
        if matches!(key, gdk::Key::Delete | gdk::Key::BackSpace) {
            self.board.borrow_mut().delete();
            self.refresh();
            return true;
        }
        if self.zoom_key(key) {
            return true;
        }
        if let (Some(letter), false) = (letter, shift) {
            let found = TOOLS
                .iter()
                .copied()
                .flatten()
                .find(|(_, _, key)| key.chars().all(|k| k.to_ascii_lowercase() == letter));
            if let Some((tool, ..)) = found {
                self.choose(*tool);
                return true;
            }
            let kind = self.board.borrow().kind();
            if letter == 'i'
                && let Some(kind) = kind.filter(|k| !k.hides())
            {
                self.choose(Tool::Pick(kind));
                return true;
            }
        }
        self.canvas_key(key, false, shift)
    }

    fn zoom_key(self: &Rc<Self>, key: gdk::Key) -> bool {
        let mut board = self.board.borrow_mut();
        let zoom = board.zoom();
        match key {
            gdk::Key::plus | gdk::Key::equal | gdk::Key::KP_Add => board.zoom_to(zoom * 1.25, None),
            gdk::Key::minus | gdk::Key::KP_Subtract => board.zoom_to(zoom / 1.25, None),
            gdk::Key::_0 | gdk::Key::KP_0 => board.fit(),
            gdk::Key::_1 | gdk::Key::KP_1 => board.zoom_to(1., None),
            _ => return false,
        }
        drop(board);
        self.refresh();
        true
    }

    /// Those that a button or a slider would need itself.
    fn canvas_key(self: &Rc<Self>, key: gdk::Key, far: bool, shift: bool) -> bool {
        if !self.canvas.has_focus() {
            return false;
        }
        let far = if far { 10. } else { 1. };
        let by = match key {
            gdk::Key::Left | gdk::Key::KP_Left => Point::new(-far, 0.),
            gdk::Key::Right | gdk::Key::KP_Right => Point::new(far, 0.),
            gdk::Key::Up | gdk::Key::KP_Up => Point::new(0., -far),
            gdk::Key::Down | gdk::Key::KP_Down => Point::new(0., far),
            gdk::Key::space => {
                self.space.set(true);
                self.point();
                return true;
            }
            gdk::Key::period | gdk::Key::comma => {
                self.board.borrow_mut().cycle(key == gdk::Key::period);
                self.refresh();
                return true;
            }
            gdk::Key::Return | gdk::Key::KP_Enter => {
                self.enter();
                return true;
            }
            _ => return false,
        };
        let moved = self.board.borrow_mut().nudge(by, shift);
        if !moved {
            // Nothing is selected: the picture moves.
            self.board.borrow_mut().pan(by.times(-40.));
        }
        self.refresh();
        true
    }

    fn enter(self: &Rc<Self>) {
        let (tool, object) = {
            let board = self.board.borrow();
            (board.tool, board.object().map(|o| (o.id, o.kind)))
        };
        match (tool, object) {
            (_, Some((id, Kind::Text))) => self.write(id, false),
            (Tool::Crop, _) => self.choose(Tool::Select),
            (Tool::Draw(kind), _) => {
                let id = self.board.borrow_mut().place(kind);
                self.refresh();
                if kind == Kind::Text {
                    self.write(id, true);
                }
            }
            _ => {}
        }
    }

    fn is_typing(&self) -> bool {
        let focus = gtk::prelude::GtkWindowExt::focus(&self.window);
        focus.is_some_and(|w| w.is::<gtk::Text>() || w.is::<gtk::TextView>())
    }

    // ---- Files ----

    /// A short message, which goes by itself.
    fn say(self: &Rc<Self>, text: &str) {
        self.toast_text.set_label(text);
        self.toast.set_reveal_child(true);
        self.canvas
            .announce(text, gtk::AccessibleAnnouncementPriority::Medium);
        let number = self.toasts.get() + 1;
        self.toasts.set(number);
        glib::timeout_add_local_once(
            Duration::from_millis(2200),
            glib::clone!(
                #[weak(rename_to = editor)]
                self,
                move || {
                    if editor.toasts.get() == number {
                        editor.toast.set_reveal_child(false);
                    }
                }
            ),
        );
    }

    /// The picture as it will be in the file.
    fn result(&self) -> Result<gdk::Texture> {
        let board = self.board.borrow();
        let state = board.state();
        let node = self.painter.borrow_mut().picture(state);
        let node = node.context("nothing was drawn")?;
        Ok(draw::pixels(&node, state.crop)?.texture().clone())
    }

    /// Makes the file, and does something with it while the window goes on. Nothing can be
    /// changed before it has ended, as it would not be in it.
    async fn with_png(&self, act: impl FnOnce(&[u8]) -> Result<()> + Send + 'static) -> Result<()> {
        if self.busy.replace(true) {
            anyhow::bail!("busy");
        }
        self.window.child().inspect(|all| all.set_sensitive(false));
        for widget in self.writers.borrow().iter() {
            widget.set_sensitive(false);
        }
        let done = match self.result() {
            Ok(texture) => {
                let work = move || {
                    let bytes = files::png(&texture);
                    anyhow::ensure!(!bytes.is_empty(), "no PNG");
                    act(&bytes)
                };
                let done = gio::spawn_blocking(work).await;
                done.unwrap_or_else(|_| Err(anyhow::anyhow!("it has crashed")))
            }
            Err(error) => Err(error),
        };
        self.busy.set(false);
        self.window.child().inspect(|all| all.set_sensitive(true));
        for widget in self.writers.borrow().iter() {
            widget.set_sensitive(true);
        }
        self.canvas.grab_focus();
        if done.is_ok() {
            self.board.borrow_mut().document.keep();
        }
        done
    }

    pub fn copy(self: &Rc<Self>) {
        let editor = self.clone();
        if editor.busy.get() {
            return;
        }
        glib::spawn_future_local(async move {
            match editor.with_png(files::copy).await {
                Ok(()) => editor.say(&tr!("editor-copied")),
                Err(error) => editor.problem(&tr!("editor-cannot-copy"), &error).await,
            }
        });
    }

    /// Into the file it came from if there is no other. Then the work is done.
    fn save(self: &Rc<Self>, other: Option<PathBuf>) {
        let editor = self.clone();
        if editor.busy.get() {
            return;
        }
        let path = other.unwrap_or_else(|| {
            let own = files::target(&self.path);
            // Beside a picture that is no PNG there can be another one.
            if own != self.path && own.exists() {
                files::another(&own)
            } else {
                own
            }
        });
        glib::spawn_future_local(async move {
            let written = editor
                .with_png(move |bytes| files::write(&path, bytes))
                .await;
            match written {
                Ok(()) => editor.window.close(),
                Err(error) => editor.problem(&tr!("editor-cannot-save"), &error).await,
            }
        });
    }

    fn save_as(self: &Rc<Self>) {
        let editor = self.clone();
        if editor.busy.get() {
            return;
        }
        glib::spawn_future_local(async move {
            let free = files::another(&files::target(&editor.path));
            let dialog = gtk::FileDialog::builder()
                .title(tr!("editor-save-as"))
                .initial_file(&gio::File::for_path(&free))
                .build();
            match dialog.save_future(Some(&editor.window)).await {
                Ok(file) => {
                    if let Some(path) = file.path() {
                        editor.save(Some(with_end(&path)));
                    }
                }
                Err(error) if error.matches(gtk::DialogError::Dismissed) => {}
                Err(error) => {
                    editor
                        .problem(&tr!("editor-cannot-save"), &error.into())
                        .await;
                }
            }
        });
    }

    async fn problem(&self, what: &str, error: &anyhow::Error) {
        let text = format!("{error:#}");
        eprintln!("{what}: {text}");
        let alert = gtk::AlertDialog::builder()
            .message(what)
            .detail(text)
            .modal(true)
            .build();
        let _ = alert.choose_future(Some(&self.window)).await;
    }

    fn close_asked(self: &Rc<Self>) -> glib::Propagation {
        if self.busy.get() {
            return glib::Propagation::Stop;
        }
        if self.board.borrow().document.is_kept() {
            return glib::Propagation::Proceed;
        }
        let editor = self.clone();
        glib::spawn_future_local(async move {
            let alert = gtk::AlertDialog::builder()
                .message(tr!("editor-unsaved"))
                .detail(tr!("editor-unsaved-detail"))
                .buttons([
                    tr!("editor-continue"),
                    tr!("editor-discard"),
                    tr!("editor-save"),
                ])
                .cancel_button(0)
                .default_button(2)
                .modal(true)
                .build();
            match alert.choose_future(Some(&editor.window)).await {
                Ok(1) => editor.window.destroy(),
                Ok(2) => editor.save(None),
                _ => {}
            }
        });
        glib::Propagation::Stop
    }
}

fn with_end(path: &Path) -> PathBuf {
    if files::target(path) == path {
        return path.into();
    }
    // `a.b` is a name here, not a kind of file.
    let mut name = path.as_os_str().to_owned();
    name.push(".png");
    name.into()
}

fn kind_name(kind: Kind) -> String {
    let tools = TOOLS.iter().copied().flatten();
    let mut names = tools.filter(|(tool, ..)| *tool == Tool::Draw(kind));
    let (_, name, _) = names.next().expect("each kind has a tool");
    tr!(&format!("editor-{name}"))
}

/// The letter that a key has in Latin layouts, also while another one is used.
fn latin_letter(display: &gdk::Display, code: u32, key: gdk::Key) -> Option<char> {
    let letter = |key: gdk::Key| {
        key.to_unicode()
            .map(|c| c.to_ascii_lowercase())
            .filter(char::is_ascii_lowercase)
    };
    letter(key)
        .or_else(|| {
            let all = display.map_keycode(code)?;
            all.into_iter().find_map(|(_, key)| letter(key))
        })
        .or_else(|| by_place(code))
}

/// If there is no Latin layout at all: as on an American keyboard.
fn by_place(code: u32) -> Option<char> {
    let (row, first) = match code {
        24..=33 => ("qwertyuiop", 24),
        38..=46 => ("asdfghjkl", 38),
        52..=58 => ("zxcvbnm", 52),
        _ => return None,
    };
    row.chars().nth((code - first) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_tool_has_a_key_of_its_own() {
        let mut keys: Vec<_> = TOOLS
            .iter()
            .copied()
            .flatten()
            .map(|(_, _, k)| *k)
            .collect();
        keys.push("I");
        let count = keys.len();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), count);
    }

    #[test]
    fn keys_without_a_latin_layout() {
        assert_eq!(by_place(24), Some('q'));
        assert_eq!(by_place(38), Some('a'));
        assert_eq!(by_place(58), Some('m'));
        assert_eq!(by_place(47), None);
    }

    #[test]
    fn names_get_an_end() {
        assert_eq!(with_end(Path::new("/a/b")), Path::new("/a/b.png"));
        assert_eq!(with_end(Path::new("/a/v1.2")), Path::new("/a/v1.2.png"));
        assert_eq!(with_end(Path::new("/a/b.PNG")), Path::new("/a/b.PNG"));
    }
}
