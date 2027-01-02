//! How the picture looks, in the window and in the file: both come from the same nodes.

use super::{
    document::{Color, Kind, Object, State, head},
    geometry::{Area, Point},
    pixels::Pixels,
};
use anyhow::Result;
use gtk::{gdk, graphene, gsk, pango, prelude::*};
use std::collections::HashMap;

pub fn rgba(color: Color, alpha: f32) -> gdk::RGBA {
    let [r, g, b] = color.map(|c| f32::from(c) / 255.);
    gdk::RGBA::new(r, g, b, alpha)
}

/// Black or white, whichever can be read on it.
pub fn contrast(color: Color) -> Color {
    let [r, g, b] = color.map(f64::from);
    if 0.299 * r + 0.587 * g + 0.114 * b > 150. {
        [20, 20, 20]
    } else {
        [255; 3]
    }
}

pub fn rect(a: Area) -> graphene::Rect {
    graphene::Rect::new(a.x as f32, a.y as f32, a.w as f32, a.h as f32)
}

fn point(p: Point) -> graphene::Point {
    graphene::Point::new(p.x as f32, p.y as f32)
}

/// What the blocks of an object are made from, and the blocks.
struct Hidden {
    area: Area,
    size: f64,
    below: Vec<Object>,
    base: *const Pixels,
    texture: gdk::Texture,
}

/// Draws states, and remembers what takes time.
pub struct Painter {
    text: pango::Context,
    hidden: HashMap<u64, Hidden>,
    /// The last one, with the mark of its state.
    last: Option<(u64, bool, gsk::RenderNode)>,
    /// Pixels are squares, not a blur, as they are larger than those of the display.
    pub sharp: bool,
}

impl Painter {
    pub fn new(fonts: &pango::Context) -> Self {
        let text = fonts.font_map().map_or_else(
            || fonts.clone(),
            |map| {
                let text = map.create_context();
                // The same letters at the same places for each size.
                text.set_round_glyph_positions(false);
                text
            },
        );
        Self {
            text,
            hidden: HashMap::new(),
            last: None,
            sharp: false,
        }
    }

    pub fn layout(&self, o: &Object) -> pango::Layout {
        let layout = pango::Layout::new(&self.text);
        let mut font = pango::FontDescription::from_string(
            "Inter, Inter Variable, Noto Sans, Noto Sans Arabic, sans-serif",
        );
        font.set_weight(pango::Weight::Semibold);
        font.set_absolute_size(o.size * f64::from(pango::SCALE));
        layout.set_font_description(Some(&font));
        layout.set_text(&o.text);
        layout
    }

    /// Width and height with the ground.
    pub fn extent(&self, o: &Object) -> (f64, f64) {
        let (_, logical) = self.layout(o).extents();
        let scale = f64::from(pango::SCALE);
        let (across, down) = padding(o);
        (
            f64::from(logical.width()) / scale + 2. * across,
            f64::from(logical.height()) / scale + 2. * down,
        )
    }

    /// The whole picture with its objects, in its own pixels.
    pub fn picture(&mut self, state: &State) -> Option<gsk::RenderNode> {
        if let Some((mark, sharp, node)) = &self.last
            && (*mark, *sharp) == (state.mark(), self.sharp)
        {
            return Some(node.clone());
        }
        self.hidden.retain(|id, _| state.object(*id).is_some());
        let node = self.layers(state, &state.objects)?;
        self.last = Some((state.mark(), self.sharp, node.clone()));
        Some(node)
    }

    fn layers(&mut self, state: &State, objects: &[Object]) -> Option<gsk::RenderNode> {
        let snapshot = gtk::Snapshot::new();
        snapshot.append_scaled_texture(
            state.base.texture(),
            if self.sharp {
                gsk::ScalingFilter::Nearest
            } else {
                gsk::ScalingFilter::Trilinear
            },
            &rect(state.base.area()),
        );
        let mut done = snapshot.to_node()?;
        let mut rest = objects;
        while let Some(first) = rest.first() {
            let marker = first.kind == Kind::Highlight;
            let same = |o: &Object| (o.kind == Kind::Highlight) == marker;
            let end = rest.iter().position(|o| !same(o)).unwrap_or(rest.len());
            let (these, others) = rest.split_at(end);
            let snapshot = gtk::Snapshot::new();
            if marker {
                // As ink on paper: what is black stays black.
                snapshot.push_blend(gsk::BlendMode::Multiply);
                snapshot.append_node(&done);
                snapshot.pop();
                these.iter().for_each(|o| self.object(&snapshot, o));
                snapshot.pop();
            } else {
                snapshot.append_node(&done);
                for o in these {
                    if o.kind.hides() {
                        self.hide(&snapshot, state, objects, o);
                    } else {
                        self.object(&snapshot, o);
                    }
                }
            }
            done = snapshot.to_node()?;
            rest = others;
        }
        Some(done)
    }

    fn hide(&mut self, snapshot: &gtk::Snapshot, state: &State, all: &[Object], o: &Object) {
        let area = o.frame().within(state.base.area()).whole();
        if area.is_empty() {
            return;
        }
        let place = all.iter().position(|other| other.id == o.id).unwrap_or(0);
        let touches = |other: &&Object| !other.bounds().within(area).is_empty();
        let below: Vec<_> = all[..place].iter().filter(touches).cloned().collect();
        let base = std::rc::Rc::as_ptr(&state.base);
        let known = self.hidden.get(&o.id).is_some_and(|h| {
            h.area == area && h.size == o.size && h.base == base && h.below == below
        });
        if !known {
            let part = if below.is_empty() {
                state.base.part(area)
            } else {
                // What was drawn there must not be seen either.
                let drawn = self
                    .layers(state, &all[..place])
                    .and_then(|node| pixels(&node, area).ok());
                drawn.unwrap_or_else(|| {
                    Pixels::new(
                        area.w as usize,
                        area.h as usize,
                        [0, 0, 0, 255].repeat((area.w * area.h) as usize),
                    )
                })
            };
            // Only the blocks are left here, so nothing else can get into the file.
            let mut blocks = part.blocks(block(o.size, area), o.seed);
            if o.kind == Kind::Blur {
                blocks = blocks.smooth();
            }
            self.hidden.insert(
                o.id,
                Hidden {
                    area,
                    size: o.size,
                    below,
                    base,
                    texture: blocks.texture().clone(),
                },
            );
        }
        let filter = if o.kind == Kind::Blur {
            gsk::ScalingFilter::Linear
        } else {
            gsk::ScalingFilter::Nearest
        };
        let texture = &self.hidden[&o.id].texture;
        snapshot.append_scaled_texture(texture, filter, &rect(area));
    }

    fn object(&self, snapshot: &gtk::Snapshot, o: &Object) {
        let color = rgba(o.color, 1.);
        let size = o.size as f32;
        let line = |path: &gsk::Path| {
            let stroke = gsk::Stroke::builder(size)
                .line_cap(gsk::LineCap::Round)
                .line_join(gsk::LineJoin::Round)
                .build();
            snapshot.append_stroke(path, &stroke, &color);
        };
        let fill = |path: &gsk::Path| snapshot.append_fill(path, gsk::FillRule::Winding, &color);
        match o.kind {
            Kind::Pen | Kind::Highlight => line(&way(&o.points)),
            Kind::Line => line(&way(&o.points)),
            Kind::Arrow => {
                let [from, to] = o.points[..] else { return };
                let (shaft, top) = arrow(from, to, o.size);
                line(&way(&[from, shaft]));
                fill(&top);
            }
            Kind::Rectangle | Kind::Ellipse => {
                let frame = o.frame();
                let path = gsk::PathBuilder::new();
                if o.kind == Kind::Rectangle {
                    let round = (size * 1.5).min(frame.w.min(frame.h) as f32 / 2.);
                    path.add_rounded_rect(&gsk::RoundedRect::from_rect(rect(frame), round));
                } else {
                    ellipse(&path, frame);
                }
                let path = path.to_path();
                if o.fill {
                    fill(&path);
                } else {
                    line(&path);
                }
            }
            Kind::Cover => snapshot.append_color(&color, &rect(o.frame().whole())),
            Kind::Text => self.words(snapshot, o),
            Kind::Step => {
                let at = o.points[0];
                let circle = gsk::PathBuilder::new();
                circle.add_circle(&point(at), size);
                let circle = circle.to_path();
                fill(&circle);
                let ring = gsk::Stroke::new(size * 0.12);
                let contrast = rgba(contrast(o.color), 1.);
                snapshot.append_stroke(&circle, &ring, &contrast);
                let number = Object {
                    text: o.number.to_string(),
                    size: o.size * if o.number < 10 { 1.2 } else { 0.95 },
                    ..o.clone()
                };
                let layout = self.layout(&number);
                let (ink, _) = layout.extents();
                let scale = f64::from(pango::SCALE);
                let middle = Point::new(
                    (f64::from(ink.x()) + f64::from(ink.width()) / 2.) / scale,
                    (f64::from(ink.y()) + f64::from(ink.height()) / 2.) / scale,
                );
                snapshot.save();
                snapshot.translate(&point(at.minus(middle)));
                snapshot.append_layout(&layout, &contrast);
                snapshot.restore();
            }
            Kind::Blur | Kind::Pixelate => {}
        }
    }

    fn words(&self, snapshot: &gtk::Snapshot, o: &Object) {
        let layout = self.layout(o);
        let (across, down) = padding(o);
        let at = o.points[0];
        let other = contrast(o.color);
        snapshot.save();
        if o.fill {
            let ground = Area::new(at.x, at.y, o.extent.0, o.extent.1);
            let round = gsk::RoundedRect::from_rect(rect(ground), (o.size * 0.3) as f32);
            snapshot.push_rounded_clip(&round);
            snapshot.append_color(&rgba(o.color, 1.), &rect(ground));
            snapshot.pop();
        }
        snapshot.translate(&point(at.plus(Point::new(across, down))));
        if o.fill {
            snapshot.append_layout(&layout, &rgba(other, 1.));
        } else {
            // A thin edge, so that it can be read on everything.
            let letters = gsk::PathBuilder::new();
            letters.add_layout(&layout);
            let edge = gsk::Stroke::builder((o.size * 0.14) as f32)
                .line_join(gsk::LineJoin::Round)
                .build();
            snapshot.append_stroke(&letters.to_path(), &edge, &rgba(other, 0.85));
            snapshot.append_layout(&layout, &rgba(o.color, 1.));
        }
        snapshot.restore();
    }
}

/// Around one line of large letters there is little else, so its blocks are larger.
fn block(size: f64, area: Area) -> f64 {
    size.max((area.w.min(area.h) / 2.).min(size * 1.8))
}

/// Of a text, beside and above it.
fn padding(o: &Object) -> (f64, f64) {
    if o.fill {
        (o.size * 0.45, o.size * 0.2)
    } else {
        (0., 0.)
    }
}

/// A smooth line through the middles between the points.
fn way(points: &[Point]) -> gsk::Path {
    let path = gsk::PathBuilder::new();
    let Some((first, rest)) = points.split_first() else {
        return path.to_path();
    };
    path.move_to(first.x as f32, first.y as f32);
    match rest {
        // A point has a length too, or there would be nothing.
        [] => path.line_to(first.x as f32 + 0.01, first.y as f32),
        [only] if *only == *first => path.line_to(first.x as f32 + 0.01, first.y as f32),
        [only] => path.line_to(only.x as f32, only.y as f32),
        [.., last] => {
            for w in rest.windows(2) {
                let middle = w[0].plus(w[1]).times(0.5);
                path.quad_to(
                    w[0].x as f32,
                    w[0].y as f32,
                    middle.x as f32,
                    middle.y as f32,
                );
            }
            path.line_to(last.x as f32, last.y as f32);
        }
    }
    path.to_path()
}

/// Where its line ends, and its head.
fn arrow(from: Point, to: Point, size: f64) -> (Point, gsk::Path) {
    let way = to.minus(from);
    let length = way.length().max(0.01);
    let along = way.times(1. / length);
    let beside = Point::new(-along.y, along.x);
    let head = head(size).min(length);
    let wide = head * 0.55;
    let back = to.minus(along.times(head));
    let path = gsk::PathBuilder::new();
    path.move_to(to.x as f32, to.y as f32);
    for p in [
        back.plus(beside.times(wide)),
        to.minus(along.times(head * 0.8)),
        back.minus(beside.times(wide)),
    ] {
        path.line_to(p.x as f32, p.y as f32);
    }
    path.close();
    (to.minus(along.times(head * 0.85)), path.to_path())
}

fn ellipse(path: &gsk::PathBuilder, a: Area) {
    let m = a.middle();
    let corner = |x: f64, y: f64| (x as f32, y as f32);
    path.move_to(a.right() as f32, m.y as f32);
    for ((cx, cy), (x, y)) in [
        (corner(a.right(), a.bottom()), corner(m.x, a.bottom())),
        (corner(a.x, a.bottom()), corner(a.x, m.y)),
        (corner(a.x, a.y), corner(m.x, a.y)),
        (corner(a.right(), a.y), corner(a.right(), m.y)),
    ] {
        path.conic_to(cx, cy, x, y, std::f32::consts::FRAC_1_SQRT_2);
    }
    path.close();
}

/// The pixels of this part. They are drawn without the graphics card, whose textures have a limit.
pub fn pixels(node: &gsk::RenderNode, area: Area) -> Result<Pixels> {
    let renderer = gsk::CairoRenderer::new();
    renderer.realize(gdk::Surface::NONE)?;
    let texture = renderer.render_texture(node, Some(&rect(area)));
    renderer.unrealize();
    Ok(Pixels::of(&texture))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{document::Document, pixels::tests::sample};

    const RED: Color = [220, 30, 40];

    fn object(id: u64, kind: Kind, points: &[(f64, f64)]) -> Object {
        let mut o = Object::new(id, kind, RED, 6., false);
        o.points = points.iter().map(|(x, y)| Point::new(*x, *y)).collect();
        o
    }

    fn white(w: usize, h: usize) -> Pixels {
        Pixels::new(w, h, vec![255; w * h * 4])
    }

    /// GTK works in one thread only, so this is one test.
    #[test]
    #[ignore = "needs a display: cargo test -- --ignored"]
    fn the_file_has_what_was_drawn() {
        gtk::init().unwrap();
        let fonts = gtk::Label::new(None).pango_context();
        let export = |base: Pixels, objects: Vec<Object>, crop: Option<Area>| {
            let mut d = Document::new(base);
            d.change(None, |s| {
                s.objects = objects;
                if let Some(crop) = crop {
                    s.crop = crop;
                }
            });
            // Each document has its own.
            let node = Painter::new(&fonts).picture(d.state()).unwrap();
            pixels(&node, d.state().crop).unwrap()
        };
        let near = |p: [u8; 4], c: Color| (0..3).all(|i| p[i].abs_diff(c[i]) <= 3);

        // Nothing is changed where nothing was drawn, and it has all its pixels.
        let old = sample(300, 200);
        let new = export(sample(300, 200), vec![], None);
        assert_eq!((new.w, new.h), (300, 200));
        assert!(new.data == old.data, "the same picture");
        let part = export(
            sample(300, 200),
            vec![],
            Some(Area::new(50., 40., 99., 77.)),
        );
        assert!(part.data == old.part(Area::new(50., 40., 99., 77.)).data);

        for (kind, on, off) in [
            (Kind::Pen, (100, 100), (100, 120)),
            (Kind::Line, (100, 100), (100, 120)),
            (Kind::Arrow, (80, 100), (80, 120)),
            (Kind::Rectangle, (20, 110), (100, 110)),
            (Kind::Ellipse, (20, 110), (22, 102)),
            (Kind::Cover, (100, 110), (100, 130)),
        ] {
            let points = if kind.is_area() {
                [(20., 100.), (180., 120.)]
            } else {
                [(20., 100.), (180., 100.)]
            };
            let new = export(white(200, 200), vec![object(1, kind, &points)], None);
            let color = new.at(on.0, on.1);
            assert!(near(color, RED), "{kind:?}: {color:?}");
            assert_eq!(new.at(off.0, off.1), [255; 4], "{kind:?}");
            assert_eq!(new.at(199, 0), [255; 4], "{kind:?}");
        }
        let mut full = object(1, Kind::Ellipse, &[(20., 20.), (180., 180.)]);
        full.fill = true;
        assert!(near(
            export(white(200, 200), vec![full], None).at(100, 100),
            RED
        ));

        // Ink of a marker leaves black as it is, whatever comes after it.
        let half = (0..200 * 50).flat_map(|i| {
            if i % 200 < 100 {
                [0, 0, 0, 255]
            } else {
                [255; 4]
            }
        });
        let mut marker = object(1, Kind::Highlight, &[(10., 25.), (190., 25.)]);
        (marker.color, marker.size) = ([250, 220, 40], 20.);
        let line = object(2, Kind::Line, &[(10., 45.), (190., 45.)]);
        let new = export(
            Pixels::new(200, 50, half.collect()),
            vec![marker, line],
            None,
        );
        assert!(near(new.at(50, 25), [0; 3]) && near(new.at(150, 25), [250, 220, 40]));
        assert!(near(new.at(150, 45), RED) && near(new.at(150, 5), [255; 3]));

        let step = object(1, Kind::Step, &[(50., 50.)]);
        let step = Object {
            size: 20.,
            number: 1,
            ..step
        };
        let new = export(white(100, 100), vec![step], None);
        assert!(near(new.at(37, 50), RED));
        assert!(
            new.data.chunks(4).filter(|p| p[1] > 200).count() > 8800,
            "a white number"
        );

        // Letters become blocks without letters, those that were drawn on it too.
        let text = Object {
            text: "secret 1234".into(),
            size: 18.,
            color: [0; 3],
            ..object(1, Kind::Text, &[(12., 10.)])
        };
        let spread = |p: &Pixels| {
            let mut values: Vec<_> = p.part(Area::new(4., 4., 112., 32.)).data;
            values = values.chunks(4).map(|p| p[1]).collect();
            values.sort_unstable();
            values[values.len() - 20] - values[20]
        };
        let plain = export(white(120, 40), vec![text.clone()], None);
        assert!(spread(&plain) > 240);
        for kind in [Kind::Blur, Kind::Pixelate] {
            let mut hide = object(2, kind, &[(0., 0.), (120., 40.)]);
            hide.size = 20.;
            let over = export(white(120, 40), vec![text.clone(), hide.clone()], None);
            let burnt = export(
                Pixels::new(120, 40, plain.data.clone()),
                vec![hide.clone()],
                None,
            );
            for new in [&over, &burnt] {
                assert!(spread(new) < 130, "{kind:?}: {}", spread(new));
                // Next to each other they are the same or flow: no edge of a letter is left.
                let edges = new.data.chunks(480).flat_map(|row| {
                    let row: Vec<_> = row.chunks(4).map(|p| p[1]).collect();
                    row.windows(2)
                        .map(|w| w[0].abs_diff(w[1]))
                        .collect::<Vec<_>>()
                });
                let edges = edges.filter(|e| *e > 12).count();
                let most = if kind == Kind::Blur { 0 } else { 6 * 40 };
                assert!(edges <= most, "{kind:?}: {edges}");
            }
            // A cover leaves nothing at all.
            let mut cover = hide;
            (cover.kind, cover.color) = (Kind::Cover, [0; 3]);
            let new = export(white(120, 40), vec![text.clone(), cover], None);
            assert!(new.data.chunks(4).all(|p| p == [0, 0, 0, 255]));
        }

        // As large as the largest displays.
        let new = export(
            white(6016, 3384),
            vec![object(1, Kind::Line, &[(9., 3380.), (6000., 3380.)])],
            None,
        );
        assert_eq!((new.w, new.h), (6016, 3384));
        assert!(near(new.at(3000, 3380), RED) && new.at(3000, 9) == [255; 4]);
    }
}
