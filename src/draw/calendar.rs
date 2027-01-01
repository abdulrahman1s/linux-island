//! The calendar: its page, the duo with the player, and the event beside and below the notch.
//! All places are those of writing from the left; `place` turns them around.

use super::*;
use crate::agenda::{self, Agenda, Change, Content, Housing, Look, NUMBER, Page, Row, Target};
use crate::calendar::Kind;
use crate::icons_weather::{self, Shape as Symbol};

/// Of Apple's symbols of 13 that are a filled circle.
const SIGN: f64 = 15.5;

const SMALL: Style = Style {
    size: 10.,
    weight: Weight::SEMI_BOLD,
    color: WHITE,
    kerning: 0.,
    align: TextAlign::Left,
};
const CAPTION: Style = Style {
    color: gray(0.85),
    kerning: 0.075,
    ..SMALL
};

/// Everything in `draw` as `look` says, around the middle of `at`.
fn with_look(canvas: &Canvas, look: Look, at: Rect, draw: impl FnOnce()) {
    layer(canvas, look.opacity, look.blur, || {
        canvas.save();
        canvas.translate((0., look.down as f32));
        scaled(canvas, at.middle(), (look.scale, look.scale), draw);
        canvas.restore();
    });
}

/// One of two things that replace each other on the spot, at `p` of its way in.
fn popped(canvas: &Canvas, p: f64, blur: f64, at: (f64, f64), draw: impl FnOnce()) {
    layer(canvas, p, blur * (1. - p), || {
        let s = mix(0.6, 1., p);
        scaled(canvas, at, (s, s), draw);
    });
}

/// As `squircle`, with the radii of the corners from the top left one clockwise.
fn rounded(r: Rect, radii: [f64; 4]) -> Path {
    let (l, t, right, b) = (r.x as f32, r.y as f32, r.right() as f32, (r.y + r.h) as f32);
    let most = r.w.min(r.h) as f32 / 2. / LONG;
    let [tl, tr, br, bl] = radii.map(|r| (r as f32).min(most));
    let mut p = PathBuilder::new();
    p.move_to(((l + right) / 2., t));
    corner(&mut p, (right, t), (-1., 0.), (0., 1.), tr);
    corner(&mut p, (right, b), (0., -1.), (-1., 0.), br);
    corner(&mut p, (l, b), (1., 0.), (0., -1.), bl);
    corner(&mut p, (l, t), (0., 1.), (1., 0.), tl);
    p.close();
    p.detach()
}

fn capsule(canvas: &Canvas, r: Rect, color: Color) {
    let radius = r.w.min(r.h) as f32 / 2.;
    canvas.draw_rrect(RRect::new_rect_xy(rect(r), radius, radius), &fill(color));
}

/// What can be read on a button of this colour.
fn on_color(color: [u8; 3]) -> Color {
    let [r, g, b] = color.map(|c| {
        let c = f64::from(c) / 255.;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    });
    if 0.2126 * r + 0.7152 * g + 0.0722 * b > 0.7 {
        Color::BLACK
    } else {
        WHITE
    }
}

fn with_alpha(color: Color, alpha: f64) -> Color {
    color.with_a((f64::from(color.a()) * alpha) as u8)
}

/// Texts of the calendar for one writing direction.
struct Pen<'a> {
    painter: &'a Painter,
    canvas: &'a Canvas,
    agenda: &'a Agenda,
}

impl Pen<'_> {
    /// At the start, the middle or the end of its place. What is too long ends with dots.
    fn text(&self, text: &str, at: Rect, style: Style) {
        let rtl = self.agenda.options().right_to_left;
        let text = self.cut(text, at.w, style);
        // Within an Arabic text Latin names and times keep their order.
        let latin = text.chars().find(|c| c.is_alphabetic()).is_some() && !is_arabic(&text);
        let text = if latin || !rtl && !is_arabic(&text) {
            text
        } else {
            format!("\u{2067}{text}\u{2069}")
        };
        let align = match style.align {
            TextAlign::Left if rtl => TextAlign::Right,
            TextAlign::Right if rtl => TextAlign::Left,
            a => a,
        };
        let at = self.agenda.place(at);
        self.painter
            .text(self.canvas, &text, at, Style { align, ..style });
    }

    fn width(&self, text: &str, style: Style) -> f64 {
        f64::from(self.painter.paragraph(text, style).max_intrinsic_width())
    }

    fn cut(&self, text: &str, room: f64, style: Style) -> String {
        if self.width(text, style) <= room + 0.5 {
            return text.to_owned();
        }
        let letters: Vec<char> = text.chars().collect();
        let short = |n: usize| {
            let begin: String = letters[..n].iter().collect();
            format!("{}…", begin.trim_end())
        };
        let (mut low, mut high) = (0, letters.len());
        while low + 1 < high {
            let n = low.midpoint(high);
            if self.width(&short(n), style) <= room {
                low = n;
            } else {
                high = n;
            }
        }
        short(low)
    }

    /// A text that replaces another one on the spot.
    fn swap(&self, p: f64, before: &str, now: &str, blur: f64, at: Rect, style: Style) {
        if p > 0.998 || before == now {
            return self.text(now, at, style);
        }
        for (text, p) in [(before, 1. - p), (now, p)] {
            let w = self.width(text, style).min(at.w);
            let x = match style.align {
                TextAlign::Center => at.x + (at.w - w) / 2.,
                TextAlign::Right => at.right() - w,
                _ => at.x,
            };
            let middle = self.agenda.place(Rect::new(x, at.y, w, at.h)).middle();
            popped(self.canvas, p, blur, middle, || self.text(text, at, style));
        }
    }

    /// Digits that change roll upwards. The amounts are estimated: they are Apple's.
    fn roll(&self, change: &Change<String>, at: Rect, style: Style) {
        let (p, before, now) = (change.part(), &change.before, &change.now);
        if p > 0.998 || before == now {
            return self.text(now, at, style);
        }
        let simple = |t: &str| t.chars().all(|c| !c.is_alphabetic() || c.is_ascii());
        let count = now.chars().count();
        if before.chars().count() != count || !simple(now) || !simple(before) {
            return self.swap(p, before, now, 4., at, style);
        }
        let widths: Vec<f64> = now
            .chars()
            .map(|c| self.width(&c.to_string(), style))
            .collect();
        let all: f64 = widths.iter().sum();
        // Numbers are written from the left everywhere.
        let whole = self.agenda.place(at);
        let rtl = self.agenda.options().right_to_left;
        let mut x = match style.align {
            TextAlign::Center => whole.x + (whole.w - all) / 2.,
            TextAlign::Right if !rtl => whole.right() - all,
            TextAlign::Left if rtl => whole.right() - all,
            _ => whole.x,
        };
        let far = f64::from(style.size) * 0.5;
        let style = Style {
            align: TextAlign::Left,
            ..style
        };
        for ((old, new), w) in before.chars().zip(now.chars()).zip(widths) {
            let draw = |c: char, p: f64, down: f64| {
                layer(
                    self.canvas,
                    p,
                    f64::from(style.size) * 0.1 * (1. - p),
                    || {
                        let r = Rect::new(x, whole.y + down * (1. - p), w, whole.h);
                        self.painter.text(self.canvas, &c.to_string(), r, style);
                    },
                );
            };
            if old == new {
                draw(new, 1., 0.);
            } else {
                draw(old, 1. - p, -far);
                draw(new, p, far);
            }
            x += w;
        }
    }

    /// Something with its own picture, around the middle of its place.
    fn symbol(&self, at: Rect, draw: impl FnOnce(&Canvas)) {
        let (x, y) = self.agenda.place(at).middle();
        self.canvas.save();
        self.canvas.translate((x as f32, y as f32));
        draw(self.canvas);
        self.canvas.restore();
    }

    // The page

    fn board(&self, duo: bool) {
        let (board, _) = self.agenda.shown(duo);
        let (left, right) = self.agenda.columns(duo);
        let place = |r| self.agenda.place(r);
        for panel in &board.left {
            with_look(self.canvas, panel.fade.look(), place(left), || {
                if panel.content == Content::Empty {
                    self.empty(board, duo);
                } else {
                    self.sections(panel, self.agenda.list_top(duo, false), duo);
                }
            });
        }
        for panel in &board.right {
            let Some(column) = right else { break };
            with_look(self.canvas, panel.fade.look(), place(column), || {
                if panel.content == Content::Month {
                    self.month();
                } else {
                    self.sections(panel, self.agenda.list_top(duo, true), true);
                }
            });
        }
        self.header(board, duo);
    }

    fn header(&self, board: &agenda::Board, duo: bool) {
        let at = self.agenda.header_at(duo);
        let align = if self.agenda.header_is_trailing(duo) {
            TextAlign::Right
        } else {
            TextAlign::Left
        };
        let day = &board.header;
        let (weekday, number, _) = self.agenda.names(day.now);
        let (weekday_before, number_before, _) = self.agenda.names(day.before);
        let pressed = self.agenda.pressed(&Target::Header);
        layer(self.canvas, mix(1., 0.2, pressed), 0., || {
            let style = Style {
                color: opaque(ROSE),
                kerning: 0.075,
                align,
                ..SMALL
            };
            let line = Rect { h: 12., ..at };
            self.swap(day.part(), &weekday_before, &weekday, 3., line, style);
            let style = Style {
                size: 34.,
                weight: Weight::LIGHT,
                align,
                ..SMALL
            };
            let change = Change {
                now: number,
                before: number_before,
                p: day.p.clone(),
            };
            let line = Rect::new(at.x, at.y + 9., at.w, NUMBER);
            self.roll(&change, line, style);
        });
    }

    fn empty(&self, board: &agenda::Board, duo: bool) {
        let style = Style { size: 11., ..SMALL };
        let words = &board.words;
        let p = words.part();
        for (i, r) in self.agenda.words_at(duo).into_iter().enumerate() {
            let style = Style {
                weight: [Weight::SEMI_BOLD, Weight::MEDIUM][i],
                color: gray([0.85, 0.45][i]),
                ..style
            };
            if words.before[i] == words.now[i] {
                self.text(&words.now[i], r, style);
                continue;
            }
            layer(self.canvas, 1. - p, 0., || {
                self.text(&words.before[i], r, style);
            });
            layer(self.canvas, p, 0., || self.text(&words.now[i], r, style));
        }
        self.weather(self.agenda.weather_at(duo));
    }

    /// The symbol and the name of the weather.
    fn weather(&self, at: Rect) {
        const SIDE: f64 = 17.;
        let weather = &self.agenda.weather;
        let Some(now) = weather.now else { return };
        let before = weather.before.unwrap_or(now);
        let p = weather.part();
        let pressed = self.agenda.pressed(&Target::Weather);
        let seen = self.agenda.weather_seen.get().clamp(0., 1.);
        replaced(self.canvas, seen, self.agenda.place(at), || {
            layer(self.canvas, mix(1., 0.2, pressed), 0., || {
                let symbol = Rect { w: SIDE, ..at };
                let draw = |sky, p| {
                    layer(self.canvas, p, 0., || {
                        self.symbol(symbol, |c| icons_weather::weather(c, sky, SIDE));
                    });
                };
                if before != now {
                    draw(before, 1. - p);
                }
                draw(now, if before == now { 1. } else { p });
                let style = Style {
                    size: 13.,
                    weight: Weight::MEDIUM,
                    ..SMALL
                };
                let from = SIDE + 5.;
                let r = Rect::new(at.x + from, at.y, at.w - from, at.h);
                let name = |sky: agenda::Sky| sky.condition.name(sky.day);
                self.swap(p, &name(before), &name(now), 3., r, style);
            });
        });
    }

    fn sections(&self, panel: &agenda::Panel, top: Rect, far: bool) {
        for s in &panel.sections {
            with_look(self.canvas, s.fade.look(), self.agenda.place(top), || {
                for (shown, at) in self.agenda.rows_at(s, top) {
                    with_look(
                        self.canvas,
                        shown.fade.look(),
                        self.agenda.place(at),
                        || {
                            let target = Target::Row(s.day, shown.key.clone());
                            self.row(shown, at, &target, far);
                        },
                    );
                }
            });
        }
    }

    /// `far` if the panel's corner is at the end of the row.
    fn row(&self, shown: &agenda::Shown, at: Rect, target: &Target, far: bool) {
        let p = shown.row.part();
        let before = &shown.row.before;
        let down = self.agenda.is_pressed(target);
        let button = |color: [u8; 3]| {
            if down {
                (opaque(color), on_color(color))
            } else {
                (faint(color, 0.125), opaque(color))
            }
        };
        let dim = mix(1., 0.25, self.agenda.pressed(target));
        match &shown.row.now {
            Row::Title(text) => {
                let align = if self.agenda.options().housing == Housing::Notch {
                    TextAlign::Right
                } else {
                    TextAlign::Left
                };
                let style = Style { align, ..CAPTION };
                let old = if let Row::Title(t) = before { t } else { text };
                self.swap(p, old, text, 4., at, style);
            }
            Row::AllDay { item, sign } => {
                let (back, front) = button(item.color);
                capsule(self.canvas, self.agenda.place(at), back);
                let symbol = Rect::new(at.x + 0.5, at.y + 0.5, SIGN, SIGN);
                self.symbol(symbol, |c| icons_weather::sign(c, *sign, SIGN, front));
                let from = 0.5 + SIGN + 2.;
                let r = Rect::new(at.x + from, at.y, at.w - from - 2.5, at.h);
                let old = before_title(before).unwrap_or(&item.title);
                let style = Style {
                    color: front,
                    ..SMALL
                };
                self.swap(p, old, &item.title, 4., r, style);
            }
            Row::MoreAllDay { signs, text, .. } => layer(self.canvas, dim, 0., || {
                let mut x = at.x + 0.5;
                for (sign, color) in signs {
                    let symbol = Rect::new(x, at.y + 0.5, SIGN, SIGN);
                    self.symbol(symbol, |c| {
                        c.draw_circle((0., 0.), 5., &fill(Color::BLACK));
                        icons_weather::sign(c, *sign, SIGN, opaque(*color));
                    });
                    x += SIGN - 9.;
                }
                let from = x + 9. + 2. - at.x;
                let r = Rect::new(at.x + from, at.y, at.w - from, at.h);
                let old = before_text(before).unwrap_or(text);
                self.swap(p, old, text, 4., r, CAPTION_PLAIN);
            }),
            Row::More { colors, text, .. } => layer(self.canvas, dim, 0., || {
                let mut x = at.x + 3.5;
                for color in colors {
                    let bar = self.agenda.place(Rect::new(x, at.y, 2.5, at.h));
                    capsule(self.canvas, bar, opaque(*color));
                    x += 2.5 + 3.;
                }
                let r = Rect::new(x, at.y, at.right() - x - 3.5, at.h);
                let old = before_text(before).unwrap_or(text);
                self.swap(p, old, text, 4., r, CAPTION_PLAIN);
            }),
            Row::Event {
                item,
                detail,
                time,
                corner,
            } => {
                let (back, front) = button(item.color);
                let round = if *corner { 8. } else { 6. };
                let radii = if far {
                    [6., 6., round, 6.]
                } else {
                    [6., 6., 6., round]
                };
                let radii = if self.agenda.options().right_to_left {
                    [radii[1], radii[0], radii[3], radii[2]]
                } else {
                    radii
                };
                let shape = rounded(self.agenda.place(at), radii);
                self.canvas.draw_path(&shape, &fill(back));
                let bar = Rect::new(at.x + 4., at.y + 4., 2.5, at.h - 8.);
                capsule(self.canvas, self.agenda.place(bar), front);

                let line = |y: f64| Rect::new(at.x + 9.5, y, at.w - 13.5, 12.);
                let (old_title, old_detail, old_time) = match before {
                    Row::Event {
                        item, detail, time, ..
                    } => (&item.title, detail, time),
                    _ => (&item.title, detail, time),
                };
                let title = Style {
                    color: front,
                    ..SMALL
                };
                let small = Style {
                    weight: Weight::NORMAL,
                    color: with_alpha(front, 0.75),
                    ..SMALL
                };
                let top = at.y + 1.5;
                self.swap(p, old_title, &item.title, 4., line(top), title);
                // It is at the bottom, so it makes room for the line between as the row grows.
                let bottom = line(at.y + at.h - 13.5);
                self.swap(p, old_time, time, 4., bottom, small);

                let draw = |(place, name): &(bool, String)| {
                    let r = line(top + 11.);
                    let icon = if *place { Symbol::Pin } else { Symbol::Camera };
                    self.symbol(Rect { w: 8.5, ..r }, |c| icon.draw(c, 9., small.color));
                    let r = Rect::new(r.x + 10.5, r.y, r.w - 10.5, r.h);
                    self.text(name, r, small);
                };
                let middle = self.agenda.place(line(top + 11.)).middle();
                if old_detail == detail {
                    detail.iter().for_each(draw);
                } else {
                    if let Some(old) = old_detail {
                        popped(self.canvas, 1. - p, 4., middle, || draw(old));
                    }
                    if let Some(new) = detail {
                        popped(self.canvas, p, 4., middle, || draw(new));
                    }
                }
            }
        }
    }

    fn month(&self) {
        let Some([name, top]) = self.agenda.month_at() else {
            return;
        };
        let (_, _, month) = self.agenda.names(self.agenda.selected());
        let notch = self.agenda.options().housing == Housing::Notch;
        let style = Style {
            color: opaque(ROSE),
            kerning: 0.075,
            align: if notch {
                TextAlign::Right
            } else {
                TextAlign::Left
            },
            ..SMALL
        };
        self.text(&month, name, style);
        let middle = Style {
            align: TextAlign::Center,
            ..SMALL
        };
        let w = top.w / 7.;
        for (i, (letter, weekend)) in self.agenda.letters().into_iter().enumerate() {
            let r = Rect::new(top.x + w * i as f64, top.y, w, top.h);
            let color = if weekend { gray(0.75) } else { WHITE };
            self.text(&letter, r, Style { color, ..middle });
        }
        for cell in self.agenda.cells() {
            let p = cell.selected.clamp(0., 1.);
            let (x, y) = self.agenda.place(cell.at).middle();
            if p > 0.002 {
                let color = if cell.today { opaque(ROSE) } else { WHITE };
                let radius = cell.size / 2. * mix(0.45, 1., p);
                let center = (x as f32, y as f32);
                let paint = fill(with_alpha(color, p));
                self.canvas.draw_circle(center, radius as f32, &paint);
            }
            let number = self.agenda.names(cell.day).1;
            let plain = match cell {
                agenda::Cell { today: true, .. } => faint(ROSE, 0.95),
                agenda::Cell { weekend: true, .. } => gray(0.85),
                _ => WHITE,
            };
            let on_circle = if cell.today { WHITE } else { Color::BLACK };
            for (color, weight, p) in [
                (plain, Weight::MEDIUM, 1. - p),
                (on_circle, Weight::SEMI_BOLD, p),
            ] {
                if p > 0.002 {
                    let color = with_alpha(color, p);
                    let style = Style {
                        color,
                        weight,
                        ..middle
                    };
                    self.text(&number, cell.at, style);
                }
            }
            let count = cell.marks.len() as f64;
            let mut mark = x - (count * 4.5 - 1.5) / 2.;
            let bottom = cell.at.y + cell.at.h - 1.5 - 1.5;
            for color in &cell.marks {
                let bar = Rect::new(mark, bottom, 3., 1.5);
                capsule(self.canvas, bar, with_alpha(opaque(*color), 1. - p));
                mark += 4.5;
            }
        }
    }
}

const CAPTION_PLAIN: Style = Style {
    color: gray(0.85),
    ..SMALL
};

fn before_title(row: &Row) -> Option<&String> {
    match row {
        Row::AllDay { item, .. } => Some(&item.title),
        _ => None,
    }
}

fn before_text(row: &Row) -> Option<&String> {
    match row {
        Row::More { text, .. } | Row::MoreAllDay { text, .. } => Some(text),
        _ => None,
    }
}

impl Painter {
    /// What the expanded island shows: a page, or two while one replaces the other.
    pub(super) fn pages(&mut self, canvas: &Canvas, island: &Island) {
        let (w, h) = island.agenda.options().size;
        let all = Rect::new(-w / 2., 0., w, h);
        for (page, look) in island.agenda.pages() {
            with_look(canvas, look, all, || match page {
                Page::Player => self.now_playing(canvas, island),
                Page::Calendar => self.calendar(canvas, &island.agenda, false),
                Page::Duo => self.duo(canvas, island),
            });
        }
    }

    /// The calendar, or its half of the duo.
    pub(super) fn calendar(&self, canvas: &Canvas, agenda: &Agenda, duo: bool) {
        let pen = Pen {
            painter: self,
            canvas,
            agenda,
        };
        pen.board(duo);
    }

    /// Player and calendar side by side.
    pub(super) fn duo(&mut self, canvas: &Canvas, island: &Island) {
        let options = island.agenda.options();
        let (w, h) = options.size;
        let top = match options.housing {
            Housing::Notch => island.options.notch.1 + 18.,
            _ => 18.,
        };
        let line = Rect::new(-w / 2. + agenda::half(w), top, 1., h - top - 18.);
        canvas.draw_rect(rect(island.agenda.place(line)), &fill(white(0.075)));
        self.calendar(canvas, &island.agenda, true);
        self.player_half(canvas, island);
    }

    /// Artwork, titles and three buttons, below each other.
    fn player_half(&mut self, canvas: &Canvas, island: &Island) {
        let places = agenda::Player::new(&island.agenda);
        let Some(media) = &island.media else {
            canvas.draw_path(&squircle(places.artwork, 12.), &fill(white(0.08)));
            let (x, y) = places.artwork.middle();
            canvas.save();
            canvas.translate((x as f32, y as f32));
            canvas.scale((1.65, 1.65));
            music_note(canvas, gray(0.425));
            canvas.restore();
            let style = Style {
                size: 13.5,
                color: gray(0.55),
                kerning: 0.05,
                align: start(),
                ..SMALL
            };
            let r = places.titles[0];
            let r = Rect::new(r.x + 4.5, r.y, r.w - 9., r.h);
            self.text(canvas, &tr!("nothing-playing"), r, style);
            return;
        };
        self.artwork(canvas, island, places.artwork, 12.);
        self.titles(canvas, island, media, places.titles);
        for (control, cell) in places.controls {
            let button = &island.buttons[control as usize];
            let (x, y) = cell.middle();
            let s = button.scale.get();
            let strength = if island.works(control) { 1. } else { 0.5 };
            layer(canvas, strength, 0., || {
                scaled(canvas, (x, y), (s, s), || {
                    let hover = button.hover.get().clamp(0., 1.);
                    if hover > 0.01 {
                        canvas.draw_path(&squircle(cell, 13.5), &fill(gray(hover * 0.165)));
                    }
                    canvas.save();
                    canvas.translate((x as f32, y as f32));
                    let p = island.skipping();
                    let side: f32 = 0.892_857;
                    match control {
                        Control::Previous => {
                            canvas.scale((-side, side));
                            canvas.translate((0.35, 0.));
                            skip(canvas, &island.skips[0], (-p).max(0.));
                        }
                        Control::Next => {
                            canvas.scale((side, side));
                            canvas.translate((1.15, 0.));
                            skip(canvas, &island.skips[1], p.max(0.));
                        }
                        _ => {
                            canvas.scale((27. / 29., 27. / 29.));
                            glyph(canvas, island.play_glyph.get(), Color::WHITE, play);
                            glyph(canvas, island.pause_glyph.get(), Color::WHITE, pause);
                        }
                    }
                    canvas.restore();
                });
            });
        }
    }

    /// The event beside the notch, on the artwork if music plays too.
    pub(super) fn calendar_row(&mut self, canvas: &Canvas, island: &Island, width: f64) {
        let agenda = &island.agenda;
        let b = &agenda.beside;
        let p = b.row.get().clamp(0., 1.);
        if p < 0.002 || b.text.now.is_empty() {
            return;
        }
        let options = agenda.options();
        // On a pill everything is smaller.
        let pill = options.housing == Housing::Pill;
        let font = |x: f64| if pill { x - 2. } else { x };
        let pad = |x: f64| if pill { x - 1.5 } else { x };
        let middle = island.options.notch.1 / 2.;
        let open = island.expansion.get().clamp(0., 1.);
        let raised = mix(1., 1.075, island.raised.get());
        let up = (-island.way.1.get() / 12.).clamp(0., 1.);
        let down = (island.way.1.get() / 12.).clamp(0., 1.);
        let thin = mix(0.1, 1. - 0.15 * up, p);
        let side = if options.right_to_left { -1. } else { 1. };
        let edge = side * width / 2.;
        let color = match &b.live {
            Some(live) if options.calendar_color || live.item.kind == Kind::Prayer => {
                opaque(live.item.color)
            }
            _ => opaque(ROSE),
        };
        let pen = Pen {
            painter: self,
            canvas,
            agenda,
        };
        let right = || {
            let end = width / 2. - pad(9.);
            let ring = b.ring.get().clamp(0., 1.);
            let from = Rect::new(end - 34., middle - 9., 34., 18.);
            let swapped = |p: f64, at: Rect, draw: &dyn Fn()| {
                let at = agenda.place(at);
                layer(canvas, p, 7. * (1. - p), || {
                    scaled(canvas, at.middle(), (p, p), draw);
                });
            };
            let style = Style {
                size: 12.,
                color,
                kerning: -0.25,
                align: TextAlign::Right,
                ..SMALL
            };
            let w = pen.width(&b.text.now, style);
            let text = Rect::new(end - w, from.y, w, from.h);
            swapped(1. - ring, text, &|| pen.roll(&b.text, from, style));
            let size = font(14.);
            let end = end - font(1.).max(0.);
            let circle = Rect::new(end - size, middle - size / 2., size, size);
            swapped(ring, circle, &|| {
                let radius = size as f32 / 2. - 1.25;
                let (x, y) = agenda.place(circle).middle();
                let (x, y) = (x as f32, y as f32);
                canvas.draw_circle((x, y), radius, &stroke(with_alpha(color, 0.3), 2.5));
                let around = 2. * radius;
                let oval = SkRect::from_xywh(x - radius, y - radius, around, around);
                let part = 360. * b.progress.get().clamp(0., 1.) as f32;
                if part > 0.5 {
                    canvas.draw_arc(oval, -90., part, false, &stroke(color, 2.5));
                }
            });
        };
        layer(
            canvas,
            p * (1. - 0.5 * up),
            10. * (1. - p) + 1.5 * up,
            || {
                scaled(canvas, (edge, middle), (thin, 1.), || {
                    let s = mix(1., 1.15, open) * (1. + 0.15 * down);
                    scaled(canvas, (edge, middle), (raised * s, s), right);
                });
            },
        );
        let (sheet, badge) = (b.sheet.get(), b.badge.get());
        layer(
            canvas,
            p * (1. - 0.5 * up),
            10. * (1. - p) + 1.5 * up,
            || {
                scaled(canvas, (-edge + side * 17.5, middle), (thin, 1.), || {
                    let s = mix(1., 1.5, open) * (1. + 0.2375 * down);
                    scaled(canvas, (-edge, middle), (raised * s, s), || {
                        let peek = mix(1., 1.2, b.peek.get());
                        let start = -edge + side * pad(7.);
                        scaled(canvas, (start, middle - 10.), (peek, peek), || {
                            let seen = badge.clamp(0., 1.);
                            let artwork = font(20.) - if pill { 2.5 } else { 0. };
                            if seen > 0.002 && island.media.is_some() {
                                let x = -width / 2. + pad(7.) + if pill { 1. } else { 0. };
                                let at = Rect::new(x, middle - artwork / 2., artwork, artwork);
                                let at = if side < 0. { at.mirrored() } else { at };
                                let radius = font(5.).max(4.) + 0.5 * island.raised.get();
                                layer(canvas, seen, 0., || {
                                    self.artwork(canvas, island, at, radius);
                                });
                            }
                            let size = font(14.);
                            let k = size / 14.;
                            let x = -edge + side * (pad(9.) + size * SYMBOL / 2.);
                            let lower = match options.housing {
                                Housing::Notch => 4. * k,
                                Housing::Simulated => 4. * k - 1.,
                                Housing::Pill => 4. * k - 1.5,
                            };
                            canvas.save();
                            canvas.translate((x as f32, middle as f32));
                            let live = b.live.as_ref();
                            let prayer = live.is_some_and(|l| l.item.kind == Kind::Prayer);
                            if prayer {
                                mosque(canvas, k, sheet, color);
                            } else {
                                sheet_of_days(canvas, k, sheet, color);
                            }
                            canvas.translate(((side * badge * k) as f32, (badge * lower) as f32));
                            if prayer {
                                layer(canvas, seen, 0., || clock(canvas, k, side, color));
                            } else {
                                clock(canvas, k, side, color);
                            }
                            canvas.restore();
                        });
                    });
                });
            },
        );
    }

    /// The name of the event and its time, below the notch.
    pub(super) fn calendar_peek(&self, canvas: &Canvas, island: &Island) {
        let agenda = &island.agenda;
        let b = &agenda.beside;
        let p = b.peek.get().clamp(0., 1.);
        let Some(live) = b.live.as_ref().filter(|_| p > 0.002) else {
            return;
        };
        let pen = Pen {
            painter: self,
            canvas,
            agenda,
        };
        let w = island.options.notch.0 + 74. - 16. - 8.;
        let y = island.options.notch.1 + 13.;
        let all = Rect::new(-w / 2., y, w, 15.5);
        let style = Style {
            size: 13.,
            weight: Weight::NORMAL,
            color: white(0.675),
            kerning: 0.1,
            ..SMALL
        };
        layer(canvas, p, 10. * (1. - p), || {
            canvas.save();
            canvas.translate((0., (-6. * (1. - p)) as f32));
            scaled(canvas, (0., y), (mix(0.75, 1., p), p), || {
                let color = if agenda.options().colored_bar {
                    opaque(live.item.color)
                } else {
                    gray(0.55)
                };
                let bar = Rect::new(all.x, all.y + 0.75, 3., 14.);
                capsule(canvas, agenda.place(bar), color);
                let mut room = all.w;
                if !b.time.now.is_empty() {
                    const ICON: f64 = 15.;
                    let style = Style {
                        kerning: -0.1,
                        align: TextAlign::Right,
                        ..style
                    };
                    let time = pen.width(&b.time.now, style);
                    pen.roll(&b.time, all, style);
                    let icon = Rect::new(all.right() - time - 3. - ICON, all.y, ICON, all.h);
                    let middle = agenda.place(icon).middle();
                    let runs = b.ring.get().clamp(0., 1.);
                    let prayer = live.item.kind == Kind::Prayer;
                    let draw = |shape: Symbol| {
                        if prayer {
                            return;
                        }
                        pen.symbol(icon, |c| shape.draw(c, 15., gray(0.55)));
                    };
                    popped(canvas, 1. - runs, 4., middle, || draw(Symbol::Gauge));
                    popped(canvas, runs, 4., middle, || {
                        // Eased at both ends.
                        let t = b.sand.part();
                        let t = t * t * (3. - 2. * t);
                        if b.sand.before != b.sand.now {
                            layer(canvas, 1. - t, 0., || draw(b.sand.before.into()));
                            layer(canvas, t, 0., || draw(b.sand.now.into()));
                        } else {
                            draw(b.sand.now.into());
                        }
                    });
                    room -= time + 3. + ICON + 16.;
                }
                let title = Rect::new(all.x + 8., all.y, room - 8., all.h);
                let change = &b.title;
                pen.swap(change.part(), &change.before, &change.now, 4., title, style);
            });
            canvas.restore();
        });
    }
}

/// The calendar behind the clock. It goes while there is an artwork.
fn sheet_of_days(canvas: &Canvas, k: f64, shown: f64, color: Color) {
    let p = shown.clamp(0., 1.);
    if p < 0.002 {
        return;
    }
    let s = k * mix(0.6, 1., shown);
    layer(canvas, p, 4. * (1. - p), || {
        canvas.save();
        canvas.scale((s as f32, s as f32));
        let r = SkRect::from_xywh(-7.5, -6.3, 14.5, 12.8);
        let outline = RRect::new_rect_xy(r, 2.6, 2.6);
        canvas.draw_rrect(outline, &stroke(color, 1.4));
        canvas.save();
        canvas.clip_rrect(outline, None, true);
        canvas.draw_rect(SkRect::from_xywh(-8., -7., 16., 4.), &fill(color));
        canvas.restore();
        for (x, y) in [
            (-4.2, 0.2),
            (-0.3, 0.2),
            (3.6, 0.2),
            (-4.2, 3.4),
            (-0.3, 3.4),
        ] {
            canvas.draw_circle((x, y), 0.95, &fill(color));
        }
        canvas.restore();
    });
}

/// As `sheet_of_days`, for a prayer.
fn mosque(canvas: &Canvas, k: f64, shown: f64, color: Color) {
    let p = shown.clamp(0., 1.);
    if p < 0.002 {
        return;
    }
    let s = k * mix(0.6, 1., shown);
    layer(canvas, p, 4. * (1. - p), || {
        canvas.save();
        canvas.scale((s as f32, s as f32));
        let mut shape = PathBuilder::new();
        // The dome with its tip, the hall and the door.
        shape
            .move_to((1., -7.6))
            .cubic_to((1.3, -5.4), (6.2, -4.6), (6.2, -1.))
            .cubic_to((6.2, -0.2), (6., 0.4), (5.7, 0.9))
            .line_to((-3.7, 0.9))
            .cubic_to((-4., 0.4), (-4.2, -0.2), (-4.2, -1.))
            .cubic_to((-4.2, -4.6), (0.7, -5.4), (1., -7.6))
            .close();
        canvas.draw_path(&shape.detach(), &fill(color));
        let mut hall = PathBuilder::new();
        hall.move_to((-4.2, 2.1))
            .line_to((7., 2.1))
            .line_to((7., 6.6))
            .line_to((3., 6.6))
            .line_to((3., 5.4))
            .cubic_to((3., 3.9), (1.7, 3.6), (1., 2.9))
            .cubic_to((0.3, 3.6), (-1., 3.9), (-1., 5.4))
            .line_to((-1., 6.6))
            .line_to((-4.2, 6.6))
            .close();
        canvas.draw_path(&hall.detach(), &fill(color));
        // The minaret.
        let mut tower = PathBuilder::new();
        tower
            .move_to((-6.6, -6.4))
            .line_to((-5.4, -3.7))
            .line_to((-5.4, 6.6))
            .line_to((-7.8, 6.6))
            .line_to((-7.8, -3.7))
            .close();
        canvas.draw_path(&tower.detach(), &fill(color));
        canvas.restore();
    });
}

/// The black around it cuts it out of what is behind it.
fn clock(canvas: &Canvas, k: f64, side: f64, color: Color) {
    canvas.save();
    canvas.scale((k as f32, k as f32));
    canvas.translate((side as f32 * 5.75, 2.75));
    canvas.draw_oval(
        SkRect::from_xywh(-3.5 - 1.25, -3.625 - 1.25, 9.5, 9.75),
        &fill(Color::BLACK),
    );
    canvas.draw_circle((0., 0.), 3.6, &fill(color));
    let mut hands = PathBuilder::new();
    hands.move_to((0., -2.1));
    hands.line_to((0., 0.2));
    hands.line_to((1.4, 1.));
    canvas.draw_path(&hands.detach(), &stroke(Color::BLACK, 0.95));
    canvas.restore();
}
