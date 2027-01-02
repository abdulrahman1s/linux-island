//! Draws the island with Skia, on the GPU or into memory. The canvas has logical pixels with
//! x = 0 in the middle.

use crate::config::{ControlChoice, HudStyle, OutputDevice, ProgressStyle};
use crate::icons::Icon;
use crate::island::{Artwork, CONTROLS, Control, Hud, HudKind, Island, Media, Rect, Skip};
use crate::squeeze::Look;
use crate::waveform::{self, Shape};
use crate::{i18n, pods, tr};
use skia_safe::{
    BlendMode, BlurStyle, Canvas, ClipOp, Color, Color4f, ColorMatrix, Data, EncodedImageFormat,
    FontMgr, FourByteTag, Image, MaskFilter, Paint, PaintCap, Path, PathBuilder, Point, RRect,
    Rect as SkRect, TileMode,
    canvas::SaveLayerRec,
    color_filters,
    font_arguments::{FontArguments, VariationPosition, variation_position::Coordinate},
    font_style::{FontStyle, Slant, Weight, Width},
    gradient::{self, Colors, Gradient, Interpolation},
    image_filters,
    textlayout::{
        FontCollection, Paragraph, ParagraphBuilder, ParagraphStyle, PlaceholderAlignment,
        PlaceholderStyle, TextAlign, TextBaseline, TextDirection, TextStyle, TypefaceFontProvider,
    },
};
use std::{cell::RefCell, collections::HashMap, sync::Arc};
use texts::{Laid, Texts};

mod calendar;

static INTER: &[u8] = include_bytes!("../assets/fonts/InterVariable.ttf");

mod card;
mod live;
mod small;
mod texts;

/// Between title and artist.
/// It is drawn as a dot.
const SEPARATOR: &str = "\u{fffc}";
const DOT: f32 = 2.75;

const INTER_NAME: &str = "Inter";
/// Its letters are this much larger than Apple's.
const INTER_SIZE: f32 = 0.97;
const WHITE: Color = Color::WHITE;

pub const fn white(alpha: f64) -> Color {
    Color::from_argb((alpha * 255.) as u8, 255, 255, 255)
}

/// The grey of macOS in dark windows.
const fn gray(alpha: f64) -> Color {
    Color::from_argb((alpha * 255.) as u8, 152, 152, 157)
}

pub const INDIGO: [u8; 3] = [99, 102, 241];
pub const ROSE: [u8; 3] = [244, 63, 94];
pub const AMBER: [u8; 3] = [251, 195, 55];
pub const GREEN: [u8; 3] = [74, 222, 128];
const AMBER_LIGHT: [u8; 3] = [252, 211, 77];
const CHARGING: [u8; 3] = [141, 235, 146];
const LOW_LIGHT: [u8; 3] = [250, 99, 117];
const EMERALD: [u8; 3] = [16, 185, 129];
const CORAL: [u8; 3] = [242, 140, 97];
/// Of AirDrop.
const BLUE: [u8; 3] = [64, 156, 255];
const ACCENT: [u8; 3] = [45, 212, 191];

/// Phosphor's symbols leave some room in their square, unlike the sizes of the notes.
const SYMBOL: f64 = 1.25;

const fn opaque([r, g, b]: [u8; 3]) -> Color {
    Color::from_rgb(r, g, b)
}

const fn faint([r, g, b]: [u8; 3], alpha: f64) -> Color {
    Color::from_argb((alpha * 255.) as u8, r, g, b)
}

pub fn rect(r: Rect) -> SkRect {
    SkRect::from_xywh(r.x as f32, r.y as f32, r.w as f32, r.h as f32)
}

pub fn fill(color: Color) -> Paint {
    let mut p = Paint::default();
    p.set_anti_alias(true).set_color(color);
    p
}

/// Through these colours, at these parts of the way.
pub fn shade(
    p: &mut Paint,
    from: (f32, f32),
    to: (f32, f32),
    colors: &[Color],
    at: Option<&[f32]>,
) {
    let colors: Vec<_> = colors.iter().map(|&c| Color4f::from(c)).collect();
    let colors = match at {
        Some(at) => Colors::new(&colors, Some(at), TileMode::Clamp, None),
        None => Colors::new_evenly_spaced(&colors, TileMode::Clamp, None),
    };
    let g = Gradient::new(colors, Interpolation::default());
    p.set_shader(gradient::shaders::linear_gradient(
        (Point::from(from), Point::from(to)),
        &g,
        None,
    ));
}

pub fn mix(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

/// Everything in `draw` with this opacity and blur.
pub fn layer(canvas: &Canvas, opacity: f64, blur: f64, draw: impl FnOnce()) {
    layer_within(canvas, None, opacity, blur, draw);
}

/// For something that stays close to `r`: otherwise the GPU takes a picture of the whole island.
fn layer_at(canvas: &Canvas, r: Rect, opacity: f64, blur: f64, draw: impl FnOnce()) {
    // Letters reach below their line, and a button can be larger than its place for a moment.
    const ROOM: f64 = 10.;
    let room = Rect::new(r.x - ROOM, r.y - ROOM, r.w + 2. * ROOM, r.h + 2. * ROOM);
    layer_within(canvas, Some(rect(room)), opacity, blur, draw);
}

fn layer_within(
    canvas: &Canvas,
    bounds: Option<SkRect>,
    opacity: f64,
    blur: f64,
    draw: impl FnOnce(),
) {
    if opacity < 0.002 {
        return;
    }
    if opacity > 0.998 && blur < 0.05 {
        draw();
        return;
    }
    let mut paint = Paint::default();
    paint.set_alpha_f(opacity.min(1.) as f32);
    if blur >= 0.05 {
        let s = blur as f32;
        paint.set_image_filter(image_filters::blur((s, s), TileMode::Decal, None, None));
    }
    let mut how = SaveLayerRec::default().paint(&paint);
    if let Some(bounds) = &bounds {
        how = how.bounds(bounds);
    }
    canvas.save_layer(&how);
    draw();
    canvas.restore();
}

/// What SwiftUI calls blur replace: how something at `r` comes, from 0 to 1, or goes.
fn replaced(canvas: &Canvas, p: f64, r: Rect, draw: impl FnOnce()) {
    layer_at(canvas, r, p, 7. * (1. - p), || {
        let s = mix(0.9, 1., p);
        scaled(canvas, r.middle(), (s, s), draw);
    });
}

/// Everything in `draw` larger or smaller, while the point `at` stays.
pub fn scaled(canvas: &Canvas, at: (f64, f64), (x, y): (f64, f64), draw: impl FnOnce()) {
    canvas.save();
    canvas.translate((at.0 as f32, at.1 as f32));
    canvas.scale((x.max(1e-5) as f32, y.max(1e-5) as f32));
    canvas.translate((-at.0 as f32, -at.1 as f32));
    draw();
    canvas.restore();
}

struct Picture {
    image: Image,
    /// What the waveform is made of.
    wave: Image,
    /// Its two main colours, light enough for the progress bar.
    colors: [[u8; 3]; 2],
}

/// The shape of the island.
struct Outline {
    /// Whether it is a pill, and its sizes.
    of: (bool, [f64; 4]),
    path: Path,
    /// It was the same twice.
    stays: bool,
}

/// A text that moves if it is too long.
struct Ticker {
    text: String,
    since: f64,
}

#[derive(Clone, Copy)]
pub struct Style {
    pub size: f32,
    pub weight: Weight,
    pub color: Color,
    pub kerning: f32,
    pub align: TextAlign,
}

const LABEL: Style = Style {
    size: 12.,
    weight: Weight::MEDIUM,
    color: WHITE,
    kerning: 0.1,
    align: TextAlign::Start,
};

/// The places of texts that can move.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Line {
    Title,
    Artist,
    Peek,
}

pub struct Painter {
    fonts: FontCollection,
    family: String,
    pictures: HashMap<u64, Picture>,
    /// The one of the card, by its number.
    card_image: Option<(u64, Image)>,
    tickers: HashMap<Line, Ticker>,
    scrolls: bool,
    /// On the lock screen: no artwork in the waveform, and it does not get smaller on a pause.
    pub on_glass: bool,
    pods: pods::Model,
    texts: RefCell<Texts>,
    outline: Option<Outline>,
}

impl Painter {
    pub fn new(family: &str) -> Self {
        let mut fonts = FontCollection::new();
        let system = FontMgr::default();
        // Inter is not installed everywhere.
        let mut own = TypefaceFontProvider::new();
        if let Some(t) = system.new_from_data(Data::new_with_owner(INTER), None) {
            own.register_typeface(t, Some("Inter"));
        }
        fonts.set_asset_font_manager(Some(own.into()));
        fonts.set_default_font_manager(system, None);
        Self {
            fonts,
            family: family.into(),
            pictures: HashMap::new(),
            card_image: None,
            tickers: HashMap::new(),
            scrolls: false,
            on_glass: false,
            pods: pods::Model::default(),
            texts: RefCell::default(),
            outline: None,
        }
    }

    /// The canvas must be clear and have logical pixels, with the middle at x = 0.
    /// Returns whether a text moves, which needs all frames.
    pub fn draw(&mut self, canvas: &Canvas, island: &Island) -> bool {
        self.scrolls = false;
        let there = island.presence.get();
        let o = &island.options;
        if there < 0.002 && o.pill {
            return false;
        }
        canvas.save();
        canvas.translate((0., o.top() as f32));
        let high = island.size().1;
        live::draw(canvas, island);
        if o.pill {
            // It grows from the edge, and goes into its middle.
            let from = if island.leaves() { high / 2. } else { 0. };
            scaled(canvas, (0., from), (there, there), || {
                self.draw_island(canvas, island);
            });
        } else if there > 0.998 {
            self.draw_island(canvas, island);
        } else {
            // A notch that is not real slides out of the display.
            let away = 1. - there;
            canvas.translate((0., (-(high + 3.) * away) as f32));
            layer(canvas, mix(0.2, 1., there), 3. * away, || {
                self.draw_island(canvas, island);
            });
        }
        canvas.restore();
        self.scrolls
    }

    fn draw_island(&mut self, canvas: &Canvas, island: &Island) {
        let (w, _, x) = island.size();
        let scale = island.scale();
        let shape = self.outline(island);
        canvas.save();
        canvas.scale((scale.0 as f32, scale.1 as f32));
        canvas.save();
        // It grows to the side of the swipe, and the notch stays covered.
        canvas.translate((x as f32, 0.));
        shadow(canvas, island, &shape);
        canvas.draw_path(&shape, &fill(Color::BLACK));
        canvas.restore();

        canvas.translate((x as f32, 0.));
        canvas.clip_path(&shape, ClipOp::Intersect, true);
        canvas.translate((-x as f32, 0.));
        let open = island.expansion.get().clamp(0., 1.);
        let row = w - x.abs() * 2.;
        layer(canvas, 1. - open, 10. * open, || {
            self.playing_row(canvas, island, row);
            self.download_row(canvas, island, row);
            self.calendar_row(canvas, island, row);
            self.hud_row(canvas, island, row);
            self.cue(canvas, island, row);
        });
        // Only what is beside the notch is stretched, not what is below.
        canvas.scale((1. / scale.0 as f32, 1. / scale.1 as f32));
        self.peek(canvas, island);
        self.calendar_peek(canvas, island);

        // Swiped upwards it goes back into the notch.
        let up = if island.is_open() {
            (-island.way.1.get() / 40.).clamp(0., 1.)
        } else {
            0.
        };
        let zoom = island.zoom();
        layer(
            canvas,
            open * (1. - 0.15 * up),
            16. * (1. - open) + 3. * up,
            || {
                scaled(canvas, (0., 0.), (zoom, zoom), || {
                    if island.shows_card() {
                        self.card(canvas, island);
                    } else {
                        self.pages(canvas, island);
                    }
                    if up > 0. {
                        dusk(canvas, up);
                    }
                });
            },
        );
        canvas.restore();
    }

    /// Skia keeps the shadow of a path for as long as it is the same path. So one that stays is
    /// not made again, and one that changes is not kept: in an opening there are a hundred.
    fn outline(&mut self, island: &Island) -> Path {
        let (w, h, _) = island.size();
        let (top, bottom) = island.radii();
        let pill = island.options.pill;
        let wide = if pill {
            h + (w - h) * island.spread.get()
        } else {
            w - 48. * (1. - island.presence.get())
        };
        let of = (pill, [wide, h, top, bottom]);
        let stays = self.outline.as_ref().is_some_and(|o| o.of == of);
        if let Some(o) = self.outline.as_ref().filter(|o| stays && o.stays) {
            return o.path.clone();
        }
        let path = if pill {
            capsule(Rect::new(-wide / 2., 0., wide, h), bottom)
        } else {
            notch(wide, h, top, bottom)
        };
        let path = path.with_is_volatile(!stays);
        self.outline = Some(Outline {
            of,
            path: path.clone(),
            stays,
        });
        path
    }

    /// Artwork and waveform. They come out of the notch and go back there.
    fn playing_row(&mut self, canvas: &Canvas, island: &Island, width: f64) {
        let p = island.playing_row.get().clamp(0., 1.);
        let Some(media) = island.media.as_ref().filter(|_| p > 0.002) else {
            return;
        };
        // In the middle of the island as it grows, but not of what is below for a title.
        let o = &island.options;
        let more = island.size().1 - island.options.notch.1 - 32. * island.peek_text.get();
        let open = island.expansion.get().clamp(0., 1.);
        let middle = island.options.notch.1 / 2. + more.max(0.) / 2. * open.min(1.);
        // The bars stay where they are.
        let up_by = if o.real_notch || o.pill { 0. } else { 1. };
        let raised = mix(1., 1.075, island.raised.get());
        // Swiped upwards they begin to leave.
        let up = (-island.way.1.get() / 12.).clamp(0., 1.);
        let thin = mix(0.1, 1. - 0.15 * up, p);
        // Downwards they grow.
        let down = (island.way.1.get() / 12.).clamp(0., 1.);
        let rtl = i18n::language().right_to_left;
        let side = if rtl { -1. } else { 1. };
        let edge = side * width / 2.;

        layer(
            canvas,
            p * (1. - 0.5 * up),
            10. * (1. - p) + 1.5 * up,
            || {
                // The artwork, from the middle of its cell, 35 wide.
                scaled(canvas, (-edge + side * 17.5, middle), (thin, 1.), || {
                    let s = mix(1., 1.5, open) * (1. + 0.2375 * down);
                    scaled(canvas, (-edge, middle), (raised * s, s), || {
                        let size = o.or(20., 15.5);
                        let left = -edge + side * (o.or(7., 6.5) + size / 2.);
                        let at =
                            Rect::new(left - size / 2., middle - size / 2. - up_by, size, size);
                        let peek = mix(1., 1.2, island.peek_text.get());
                        let corner = (-edge, middle - 10.);
                        scaled(canvas, corner, (peek, peek), || {
                            let radius = o.or(5., 4.) + 0.5 * island.raised.get();
                            self.artwork(canvas, island, at, radius);
                        });
                    });
                });
                scaled(canvas, (edge, middle), (thin, 1.), || {
                    let s = mix(1., 1.15, open) * (1. + 0.15 * down);
                    scaled(canvas, (edge, middle), (raised * s, s), || {
                        let at = (edge - side * o.or(17.5, 16.5), middle);
                        self.waveform_button(canvas, island, media, at);
                    });
                });
            },
        );
    }

    /// A change: what it is on one side of the notch, and how much on the other.
    fn hud_row(&mut self, canvas: &Canvas, island: &Island, width: f64) {
        let p = island.hud_row.get().clamp(0., 1.);
        if p < 0.002 {
            return;
        }
        let kind = island.hud.kind;
        let o = &island.options;
        let middle = island.options.notch.1 / 2.;
        let side = if i18n::language().right_to_left {
            -1.
        } else {
            1.
        };
        let edge = side * width / 2.;
        let raised = mix(1., 1.075, island.raised.get());
        let thin = mix(0.1, 1., p);
        let mut stretched = island.stretched();
        if side < 0. {
            stretched.reverse();
        }
        // From the edge to the notch. The left side leaves into its middle.
        let inner = [width / 2. - island.options.notch.0 / 2., 79.5];
        let center = -edge + side * inner[0] / 2.;
        layer(canvas, p, 10. * (1. - p), || {
            scaled(canvas, (center, middle), (thin, 1.), || {
                let near = -edge + side * inner[0];
                scaled(canvas, (near, middle), (stretched[0], 1.), || {
                    scaled(canvas, (-edge, middle), (raised, 1.), || {
                        self.hud_name(canvas, island, -width / 2., middle);
                    });
                });
            });
            scaled(canvas, (edge, middle), (thin, 1.), || {
                let near = edge - side * inner[1];
                scaled(canvas, (near, middle), (stretched[1], 1.), || {
                    scaled(canvas, (edge, middle), (raised, 1.), || {
                        let end = width / 2.;
                        match kind {
                            HudKind::Headphones | HudKind::LowHeadphones => {
                                let x = end - o.or(10. + 7., 7.5 + 6.);
                                ring(canvas, island, side * x, middle);
                            }
                            k if k.is_level() => self.hud_bar(canvas, island, side, end, middle),
                            k if k.is_battery() => self.battery(canvas, island, end, middle),
                            k if k.is_small() => self.small_end(canvas, island, end, middle),
                            _ => self.hud_state(canvas, island, end, middle),
                        }
                    });
                });
            });
        });
    }

    /// Its symbol and name, from `x` on.
    fn hud_name(&mut self, canvas: &Canvas, island: &Island, x: f64, middle: f64) {
        let hud = island.hud;
        let o = &island.options;
        let config = &o.config;
        // The symbols of a pill are smaller.
        let small = o.or(0., 2.) * SYMBOL;
        let rtl = i18n::language().right_to_left;
        let place = |r: Rect| if rtl { r.mirrored() } else { r };
        let room = |from: f64| place(Rect::new(x + from, middle - 9., 84. - from, 18.));
        let symbol = |from: f64, width: f64, draw: &dyn Fn()| {
            let at = place(Rect::new(x + from, middle - 10., width, 20.)).middle();
            canvas.save();
            canvas.translate((at.0 as f32, at.1 as f32));
            draw();
            canvas.restore();
        };
        match hud.kind {
            HudKind::Volume | HudKind::Brightness | HudKind::Keyboard => {
                let device = match hud.kind {
                    HudKind::Volume if config.volume_output_device == OutputDevice::Symbol => None,
                    _ => hud.icon,
                };
                symbol(
                    o.or(7., 5.5),
                    o.or(20., 18.),
                    &|| match (device, hud.kind) {
                        (Some(icon), _) => {
                            canvas.translate((-1., 0.));
                            icon.draw(canvas, 13.5 * SYMBOL - small, WHITE);
                            if hud.kind == HudKind::Volume {
                                slash(canvas, island.muted.get());
                            }
                        }
                        (None, HudKind::Volume) => {
                            // The waves go towards the text.
                            let s = o.or(1., 11.5 / 13.5) as f32;
                            canvas.scale((if rtl { -s } else { s }, s));
                            let waves = [island.waves[0].get(), island.waves[1].get()];
                            speaker(canvas, waves, island.muted.get(), WHITE);
                        }
                        (None, HudKind::Brightness) => {
                            canvas.translate((0.5, -0.5));
                            let s = o.or(1., 0.9) as f32;
                            canvas.scale((s, s));
                            sun(canvas, island);
                        }
                        (None, _) => keyboard(canvas, island),
                    },
                );
                let name = match hud.kind {
                    HudKind::Volume => tr!("sound"),
                    HudKind::Brightness => tr!("display"),
                    _ => tr!("keyboard"),
                };
                let hidden = match hud.kind {
                    HudKind::Volume => config.hide_volume_label,
                    _ => config.hide_brightness_label,
                };
                if !hidden {
                    self.text(canvas, &name, room(o.or(34., 29.5)), LABEL);
                }
            }
            k if k.is_battery() && config.hide_battery_label => {}
            HudKind::Charging => self.text(canvas, &tr!("charging"), room(o.or(11., 9.5)), LABEL),
            HudKind::Unplugged => {
                self.text(canvas, &tr!("on-battery"), room(o.or(11., 9.5)), LABEL)
            }
            HudKind::LowBattery => {
                self.text(canvas, &tr!("low-battery"), room(o.or(11., 9.5)), LABEL)
            }
            HudKind::LowPower => self.text(canvas, &tr!("low-power"), room(o.or(11., 9.5)), LABEL),
            HudKind::Headphones | HudKind::LowHeadphones if hud.pods.is_some() => {
                let Some(model) = hud.pods else { return };
                let from = if model == pods::Pods::OverEars {
                    0.5
                } else {
                    3.5
                };
                let (size, up) = (o.or(32., 28.), o.or(0.5, 1.));
                let r = place(Rect::new(x + from, middle - up - size / 2., size, size));
                let tall = (2. * middle - o.or(1., 2.)).min(size);
                let seen = Rect::new(r.x, middle - up - tall / 2., r.w, tall);
                let p = island.pods.get();
                canvas.save();
                let radius = (tall / 2.).min(island.radii().1);
                canvas.clip_path(&squircle(seen, radius), None, true);
                layer(canvas, p, 0., || {
                    let s = mix(0.75, 1., p);
                    scaled(canvas, r.middle(), (s, s), || {
                        let since = island.now - island.hud_since;
                        self.pods.draw(canvas, model, r, since);
                    });
                });
                canvas.restore();
            }
            HudKind::Headphones | HudKind::LowHeadphones => {
                let icon = hud.icon.unwrap_or(Icon::Headphones);
                let size = 15. * SYMBOL - small;
                symbol(o.or(7., 5.5), size, &|| {
                    icon.draw(canvas, size, WHITE);
                });
            }
            k if k.is_small() => self.small_start(canvas, island, x, middle),
            _ => {
                let from = if hud.kind == HudKind::Focus {
                    o.or(8., 6.5)
                } else {
                    o.or(9., 7.5)
                };
                let size = 14. * SYMBOL - small;
                let icon = hud.icon.unwrap_or(Icon::Moon);
                symbol(from, size, &|| {
                    icon.draw(canvas, size, tint(hud));
                });
            }
        }
    }

    /// The level as a number and as a picture, which end at `end`.
    fn battery(&self, canvas: &Canvas, island: &Island, end: f64, middle: f64) {
        let o = &island.options;
        let size = (o.or(25., 24.), o.or(11.5, 10.5));
        let pad = o.or(10., 8.5);
        let hud = island.hud;
        let (first, second) = match hud {
            _ if hud.saving => (AMBER, AMBER_LIGHT),
            _ if hud.low => (ROSE, LOW_LIGHT),
            _ => (CHARGING, GREEN),
        };
        let rtl = i18n::language().right_to_left;
        let left = if rtl { pad - end } else { end - pad - size.0 };
        let top = middle - size.1 / 2. + 0.25;
        let wide = o.or(22., 21.4);
        let body = squircle(Rect::new(left, top, wide, size.1), o.or(5., 4.5));
        let mut tip = RRect::new();
        let (tip_wide, tip_tall) = (o.or(1.75, 1.5), o.or(5., 4.65));
        let tip_at = Rect::new(
            left + size.0 - tip_wide,
            middle + 0.25 - tip_tall / 2.,
            tip_wide,
            tip_tall,
        );
        let corner = |r: f32| Point::new(r, r);
        tip.set_rect_radii(
            rect(tip_at),
            &[corner(0.5), corner(2.), corner(2.), corner(0.5)],
        );
        let filled = Rect::new(
            left,
            top,
            size.0 * island.hud_value.get().clamp(0., 1.),
            size.1,
        );
        let mut gradient = fill(WHITE);
        shade(
            &mut gradient,
            (left as f32, 0.),
            (filled.right() as f32, 0.),
            &[opaque(first), opaque(second)],
            None,
        );
        let all = Rect::new(left, top, size.0, size.1);
        for clip_tip in [false, true] {
            canvas.save();
            if clip_tip {
                canvas.clip_rrect(tip, None, true);
            } else {
                canvas.clip_path(&body, None, true);
            }
            canvas.draw_rect(rect(all), &fill(faint(second, 0.3)));
            canvas.draw_rect(rect(filled), &gradient);
            canvas.restore();
        }

        let style = Style {
            color: opaque(first),
            align: TextAlign::Right,
            ..LABEL
        };
        if island.options.config.hide_battery_percentage {
            return;
        }
        // The number before its sign, which is smaller. Both stand on the same line.
        let number = format!("{:.0}", hud.value.clamp(0., 1.) * 100.);
        let sign = Style {
            size: 10.5,
            ..style
        };
        let right = if rtl {
            left + size.0 + 5. + 48.
        } else {
            left - 5.
        };
        let sign_width = self.wide("%", sign);
        let used = self.wide(&number, style);
        let right = if rtl {
            right - 48. + used + sign_width
        } else {
            right
        };
        let y = middle - 9.;
        self.text(canvas, "%", Rect::new(right - 20., y + 0.5, 20., 18.), sign);
        let r = Rect::new(right - sign_width - 40., y, 40., 18.);
        self.text(canvas, &number, r, style);
    }

    /// How loud or bright it is, with a number if the user wants it.
    fn hud_bar(&self, canvas: &Canvas, island: &Island, side: f64, end: f64, middle: f64) {
        let config = &island.options.config;
        let volume = island.hud.kind == HudKind::Volume;
        let (style, number) = if volume {
            (config.volume_progress_style, config.show_volume_percentage)
        } else {
            (
                config.brightness_progress_style,
                config.show_brightness_percentage,
            )
        };
        let mut bar = Rect::new(
            end - 68. - island.options.or(11.5, 10.),
            middle - 2.375,
            68.,
            4.75,
        );
        if number {
            let style = Style {
                weight: Weight::SEMI_BOLD,
                align: TextAlign::Right,
                ..LABEL
            };
            let text = format!("{:.0}", island.hud.filled().max(0.) * 100.);
            let w = self.wide(&text, style);
            let r = Rect::new(bar.right() - w, middle - 9., w, 18.);
            self.text(
                canvas,
                &text,
                if side < 0. { r.mirrored() } else { r },
                style,
            );
            bar.w -= w + 8.;
        }
        canvas.save();
        // It fills from the side of the notch.
        canvas.scale((side as f32, 1.));
        let value = island.hud_value.get().clamp(0., 1.);
        let (from, to) = ((bar.x as f32, 0.), (bar.right() as f32, 0.));
        let shaded = |colors: &[Color], to: (f32, f32)| {
            let mut p = fill(WHITE);
            shade(&mut p, from, to, colors, None);
            p
        };
        match style {
            HudStyle::White => level(canvas, bar, value, gray(0.4), &fill(WHITE), true),
            HudStyle::Accent => {
                let paint = fill(opaque(ACCENT));
                level(canvas, bar, value, faint(ACCENT, 0.3), &paint, true);
            }
            HudStyle::Stylized => {
                let (track, colors, strength) = if volume {
                    let color = match island.hud.value {
                        ..0.75 => EMERALD,
                        0.75..0.9 => CORAL,
                        _ => ROSE,
                    };
                    (faint(color, 0.25), [opaque(color); 2], 0.9)
                } else {
                    (gray(0.25), [gray(0.4), WHITE], value)
                };
                level(canvas, bar, value, track, &shaded(&colors, to), true);
                // It shines through its end.
                let lit = Rect::new(bar.x, bar.y, bar.w * value, bar.h);
                let soft = [colors[0].with_a(colors[0].a() / 2), colors[1]];
                let mut glow = shaded(&soft, (lit.right() as f32, 0.));
                glow.set_alpha_f(strength as f32);
                glow.set_mask_filter(MaskFilter::blur(BlurStyle::Normal, 5., None));
                canvas.translate((2.5, 0.));
                let radius = bar.h as f32 / 2.;
                canvas.draw_rrect(RRect::new_rect_xy(rect(lit), radius, radius), &glow);
            }
        }
        canvas.restore();
    }

    /// On or off, or how long the way is. It ends at `end`.
    fn hud_state(&self, canvas: &Canvas, island: &Island, end: f64, middle: f64) {
        let hud = island.hud;
        let text = match hud.kind {
            HudKind::Leave => crate::island::short_time(hud.value),
            HudKind::Focus if island.options.config.hide_label => return,
            _ if hud.off => tr!("off"),
            _ => tr!("on"),
        };
        let rtl = i18n::language().right_to_left;
        let r = Rect::new(
            end - island.options.or(9., 7.5) - 60.,
            middle - 9.,
            60.,
            18.,
        );
        let style = Style {
            color: tint(hud),
            align: if rtl {
                TextAlign::Left
            } else {
                TextAlign::Right
            },
            ..LABEL
        };
        self.text(canvas, &text, if rtl { r.mirrored() } else { r }, style);
    }

    /// At the end to which a swipe skips.
    fn cue(&self, canvas: &Canvas, island: &Island, width: f64) {
        let p = island.skipping();
        if island.is_open() || p.abs() < 0.01 {
            return;
        }
        let (way, p) = (p.signum(), p.abs());
        let x = way
            * (width / 2. + island.way.0.get().abs() * island.follows()
                - island.options.or(8. + 10., 6.5 + 9.));
        let y = island.options.notch.1 / 2.;
        let color = if p >= 0.9 { WHITE } else { gray(0.55) };
        layer(canvas, p, 10. - (10. * (p + 0.1)).min(10.), || {
            canvas.save();
            canvas.translate((x as f32, y as f32));
            canvas.scale(((way * p) as f32, 1.));
            to_end(canvas, color);
            canvas.restore();
        });
    }

    fn peek(&mut self, canvas: &Canvas, island: &Island) {
        let p = island.peek_text.get().clamp(0., 1.);
        let Some(media) = island.media.as_ref().filter(|_| p > 0.002) else {
            return;
        };
        let text = if media.artist.is_empty() {
            media.title.clone()
        } else {
            format!("{}{SEPARATOR}{}", media.title, media.artist)
        };
        let w = island.options.notch.0 + 74. - 16. - 8.;
        let y = island.options.notch.1 + 14.;
        let side = if i18n::language().right_to_left {
            -1.
        } else {
            1.
        };
        let room = Rect::new(-w / 2. + 15., y - 0.5, w - 30., 15.);
        let style = Style {
            size: 13.,
            weight: Weight::SEMI_BOLD,
            color: white(0.675),
            kerning: 0.05,
            align: TextAlign::Center,
        };
        layer(canvas, p, 10. * (1. - p), || {
            canvas.save();
            canvas.translate((0., (-6. * (1. - p)) as f32));
            scaled(canvas, (0., y), (mix(0.75, 1., p), p), || {
                // The note and the text are in the middle together.
                let w = self.wide(&text, style);
                let middle = if w + 15. < room.w { -7.25 * side } else { 0. };
                let room = Rect::new(room.x - middle, room.y, room.w, room.h);
                let used = self.moving(canvas, island, Line::Peek, &text, room, style, 0.);
                let x = -side * (used.min(room.w) / 2. + 6.5 + 4.) - middle;
                canvas.save();
                canvas.translate((x as f32, (y + 7.5) as f32));
                music_note(canvas, gray(0.55));
                canvas.restore();
            });
            canvas.restore();
        });
    }

    pub fn now_playing(&mut self, canvas: &Canvas, island: &Island) {
        let Some(media) = &island.media else {
            let (w, h) = island.expanded_size();
            self.text(
                canvas,
                &tr!("nothing-playing"),
                Rect::new(-w / 2., h / 2. - 4., w, 22.),
                Style {
                    size: 13.5,
                    weight: Weight::SEMI_BOLD,
                    color: gray(0.55),
                    kerning: 0.05,
                    align: TextAlign::Center,
                },
            );
            return;
        };
        let rtl = i18n::language().right_to_left;
        let place = |r: Rect| if rtl { r.mirrored() } else { r };
        self.artwork(canvas, island, place(island.artwork_at()), 12.);
        self.waveform(
            canvas,
            island,
            media,
            place(island.waveform_at()).middle(),
            waveform::EXPANDED,
        );
        self.titles(canvas, island, media, island.titles_at().map(place));
        self.progress(canvas, island);
        for c in CONTROLS {
            self.button(canvas, island, c);
        }
        volume_row(canvas, island);
    }

    /// One that changes fades into the new one.
    fn titles(&mut self, canvas: &Canvas, island: &Island, media: &Media, at: [Rect; 2]) {
        let title = Style {
            size: 13.5,
            weight: Weight::SEMI_BOLD,
            color: WHITE,
            kerning: 0.05,
            align: start(),
        };
        let artist = Style {
            size: 13.,
            weight: Weight::MEDIUM,
            color: gray(0.85),
            ..title
        };
        let p = island.titles.change.get().clamp(0., 1.);
        let before = &island.titles.before;
        let lines = [
            (Line::Title, &before.0, &media.title, title),
            (Line::Artist, &before.1, &media.artist, artist),
        ];
        // Both start over together.
        let longest = lines
            .iter()
            .map(|(_, _, text, style)| self.wide(text, *style))
            .filter(|w| w + 4.5 > at[0].w)
            .fold(0., f64::max);
        for ((line, old, new, style), r) in lines.into_iter().zip(at) {
            let p = if old == new { 1. } else { p };
            if p < 0.998 {
                replaced(canvas, 1. - p, r, || {
                    canvas.save();
                    canvas.clip_rect(rect(Rect::new(r.x, r.y - 4., r.w, r.h + 8.)), None, true);
                    let r = Rect::new(r.x + 4.5, r.y, r.w - 9., r.h);
                    self.text(canvas, old, r, style);
                    canvas.restore();
                });
            }
            replaced(canvas, p, r, || {
                self.moving(canvas, island, line, new, r, style, longest);
            });
        }
    }

    fn progress(&mut self, canvas: &Canvas, island: &Island) {
        let all = island.progress_at();
        let track = island.track();
        let drag = island.bar.get().clamp(0., 1.);
        // From grey to white as it is held.
        let tone = |v: f64| mix(v * 0.8, 255., drag) as u8;
        let color = Color::from_rgb(tone(152.), tone(152.), tone(157.));
        let thick = mix(6., 9., island.bar.get());
        let bar = Rect::new(track.x, track.middle().1 - thick / 2., track.w, thick);
        let (texts, part) = island.progress();
        let mut paint = fill(color);
        let style = island.options.config.progress_style;
        if let (Some(media), true) = (&island.media, style != ProgressStyle::Mono) {
            let colors = self.picture(island, media.artwork.id).colors;
            // A little lighter while it is held.
            let colors = colors.map(|c| {
                Color::from_rgb(
                    mix(f64::from(c[0]), 255., 0.25 * drag) as u8,
                    mix(f64::from(c[1]), 255., 0.25 * drag) as u8,
                    mix(f64::from(c[2]), 255., 0.25 * drag) as u8,
                )
            });
            if style == ProgressStyle::Color {
                paint.set_color(colors[0]);
            } else {
                let ends = ((bar.x as f32, 0.), (bar.right() as f32, 0.));
                shade(&mut paint, ends.0, ends.1, &colors, None);
            }
        }
        level(canvas, bar, part, gray(0.25), &paint, false);
        for (text, align) in texts.iter().zip([TextAlign::Left, TextAlign::Right]) {
            self.text(
                canvas,
                text,
                Rect::new(all.x, all.y + 0.35, all.w, all.h),
                Style {
                    size: 10.,
                    weight: Weight::MEDIUM,
                    color,
                    kerning: 0.,
                    align,
                },
            );
        }
    }

    fn button(&self, canvas: &Canvas, island: &Island, c: Control) {
        let button = &island.buttons[c as usize];
        let cell = island.control(c);
        let (x, y) = cell.middle();
        let s = button.scale.get();
        let strength = match c {
            Control::Action => island.action_works.get(),
            _ if island.works(c) => 1.,
            _ => 0.5,
        };
        let draw = || {
            let hover = button.hover.get().clamp(0., 1.);
            if hover > 0.01 && !self.on_glass {
                canvas.draw_path(&squircle(cell, 16.), &fill(gray(hover * 0.165)));
            }
            canvas.save();
            canvas.translate((x as f32, y as f32));
            let p = island.skipping();
            match c {
                Control::Action => match island.options.config.control_choice {
                    ControlChoice::Shuffle => {
                        below(canvas, island.action_on.get(), (-2., 4., 9.5), 2.5);
                        shuffle(canvas, gray(0.8));
                    }
                    ControlChoice::Repeat => {
                        below(canvas, island.action_on.get(), (-0.5, 4.5, 10.), 3.);
                        repeat(canvas, gray(0.8), island.repeat_one.get());
                    }
                    ControlChoice::CopyLink => link(canvas, island),
                    ControlChoice::Like => {}
                },
                Control::Output => {
                    let icon = island.sound.icon.unwrap_or(Icon::Laptop);
                    icon.draw(canvas, 18. * SYMBOL, gray(0.8));
                }
                Control::Previous => {
                    canvas.scale((-1., 1.));
                    canvas.translate((0.35, 0.));
                    skip(canvas, &island.skips[0], (-p).max(0.));
                }
                Control::Next => {
                    canvas.translate((1.15, 0.));
                    skip(canvas, &island.skips[1], p.max(0.));
                }
                Control::PlayPause => {
                    glyph(canvas, island.play_glyph.get(), WHITE, play);
                    glyph(canvas, island.pause_glyph.get(), WHITE, pause);
                }
            }
            canvas.restore();
        };
        layer_at(canvas, cell, strength, 0., || {
            scaled(canvas, (x, y), (s, s), draw)
        });
    }

    /// It is squeezed to change, and smaller while nothing plays.
    pub fn artwork(&mut self, canvas: &Canvas, island: &Island, r: Rect, radius: f64) {
        let (&id, look) = island.artwork.shown(island.now);
        let Look {
            width, blur, light, ..
        } = look;
        let playing = if self.on_glass {
            1.
        } else {
            island.playing.get()
        };
        let size = mix(0.85, 1., playing);
        let image = self.picture(island, id).image.clone();
        let shape = squircle(r, radius);
        layer_at(canvas, r, mix(0.6, 1., playing).clamp(0., 1.), 0., || {
            scaled(canvas, r.middle(), (size * width, size), || {
                canvas.save();
                canvas.clip_path(&shape, None, true);
                let sampling =
                    skia_safe::SamplingOptions::from(skia_safe::CubicResampler::mitchell());
                let mut paint = fill(WHITE);
                if blur > 0.15 {
                    let s = blur as f32;
                    paint.set_image_filter(image_filters::blur(
                        (s, s),
                        TileMode::Clamp,
                        None,
                        None,
                    ));
                }
                canvas.draw_image_rect_with_sampling_options(
                    image,
                    None,
                    rect(r),
                    sampling,
                    &paint,
                );
                if light > 0.002 {
                    canvas.draw_rect(rect(r), &fill(white(light)));
                }
                canvas.restore();
            });
        });
    }

    /// Under the pointer it steps back behind a button.
    fn waveform_button(
        &mut self,
        canvas: &Canvas,
        island: &Island,
        media: &Media,
        (x, y): (f64, f64),
    ) {
        let over = island.over_waveform.get();
        let p = over.clamp(0., 1.);
        let mark = island.focus_mark.get().clamp(0., 1.);
        if mark > 0.002 {
            let around = Rect::new(x - 10., y - 10., 20., 20.);
            replaced(canvas, mark, around, || {
                canvas.save();
                canvas.translate((x as f32, y as f32));
                Icon::Moon.draw(canvas, 14. * SYMBOL, opaque(INDIGO));
                canvas.restore();
            });
            return;
        }
        if island.options.config.disable_waveform {
            canvas.save();
            canvas.translate((x as f32, y as f32));
            canvas.scale((0.5, 0.5));
            let tone = Color::from_rgb(
                mix(152. * 0.55, 255., p) as u8,
                mix(152. * 0.55, 255., p) as u8,
                mix(157. * 0.55, 255., p) as u8,
            );
            glyph(canvas, island.play_glyph.get(), tone, play);
            glyph(canvas, island.pause_glyph.get(), tone, pause);
            canvas.restore();
            return;
        }
        if p < 0.002 {
            self.waveform(canvas, island, media, (x, y), waveform::COMPACT);
            return;
        }
        let mut paint = Paint::default();
        paint.set_alpha_f(mix(1., 0.75, p) as f32);
        let mut colors = ColorMatrix::default();
        colors.set_saturation(mix(1., 1.5, p) as f32);
        let mut light = ColorMatrix::default();
        let more = (0.3 * p) as f32;
        light.post_translate(more, more, more, 0.);
        colors.post_concat(&light);
        let s = (3.5 * p) as f32;
        paint.set_image_filter(image_filters::blur(
            (s, s),
            TileMode::Decal,
            image_filters::color_filter(color_filters::matrix(&colors, None), None, None),
            None,
        ));
        canvas.save_layer(&SaveLayerRec::default().paint(&paint));
        let size = mix(1., 1.25, over);
        scaled(canvas, (x, y), (size, size), || {
            self.waveform(canvas, island, media, (x, y), waveform::COMPACT);
        });
        canvas.restore();

        layer(canvas, 0.85 * p, 2. * (1. - p), || {
            canvas.save();
            canvas.translate((x as f32, y as f32));
            // 20 high, where the large ones of the player are 29.
            let s = (mix(0.5, 1., over) * 0.5) as f32;
            canvas.scale((s, s));
            glyph(canvas, island.play_glyph.get(), WHITE, play);
            glyph(canvas, island.pause_glyph.get(), WHITE, pause);
            canvas.restore();
        });
    }

    /// The bars are cut out of the blurred artwork.
    fn waveform(
        &mut self,
        canvas: &Canvas,
        island: &Island,
        media: &Media,
        (x, y): (f64, f64),
        shape: Shape,
    ) {
        let Shape {
            bars: count,
            thick,
            gap,
            fill: side,
            ..
        } = shape;
        let w = count as f64 * (thick + gap) - gap;
        let heights = island.waveform.heights(island.now, island.song, shape);
        let mut bars = PathBuilder::new();
        for (i, h) in heights.into_iter().take(count).enumerate() {
            let bar = Rect::new(x - w / 2. + i as f64 * (thick + gap), y - h / 2., thick, h);
            let radius = thick as f32 / 2.;
            bars.add_rrect(RRect::new_rect_xy(rect(bar), radius, radius), None, None);
        }
        if self.on_glass {
            canvas.draw_path(&bars.detach(), &fill(gray(0.65)));
            return;
        }
        let wave = self.picture(island, media.artwork.id).wave.clone();
        canvas.save();
        canvas.clip_path(&bars.detach(), None, true);
        let at = Rect::new(x - side / 2., y - side / 2., side, side);
        canvas.draw_image_rect(wave, None, rect(at), &fill(WHITE));
        canvas.restore();
    }

    fn picture(&mut self, island: &Island, id: u64) -> &Picture {
        if self.pictures.len() > 8 && !self.pictures.contains_key(&id) {
            self.pictures.clear();
        }
        self.pictures.entry(id).or_insert_with(|| {
            let known = island.artworks.iter().find(|a| a.id == id);
            let image = known
                .and_then(|a: &Artwork| a.bytes.as_ref())
                .and_then(|b| Image::from_encoded(Data::new_copy(b)))
                .and_then(|i| shrink(&i))
                .or_else(placeholder)
                .expect("memory for a small picture");
            let wave = wave_fill(&image).unwrap_or_else(|| image.clone());
            let colors = main_colors(&image).map(readable);
            Picture {
                image,
                wave,
                colors,
            }
        })
    }

    /// Whoever draws it gives it a width first.
    pub fn paragraph(&self, text: &str, s: Style) -> Laid {
        self.texts.borrow_mut().get(text, s, 0, || {
            self.build(text, s, ParagraphStyle::new().set_max_lines(1))
        })
    }

    /// In one line.
    pub fn wide(&self, text: &str, s: Style) -> f64 {
        self.paragraph(text, s)
            .borrow()
            .max_intrinsic_width()
            .into()
    }

    /// Several, with an ellipsis at the end of the last one.
    fn lines(&self, text: &str, s: Style, most: usize) -> Laid {
        self.texts.borrow_mut().get(text, s, most, || {
            let mut style = ParagraphStyle::new();
            style.set_max_lines(most).set_ellipsis("…");
            if is_arabic(text) {
                style.set_text_direction(TextDirection::RTL);
            }
            self.build(text, s, &mut style)
        })
    }

    fn build(&self, text: &str, s: Style, style: &mut ParagraphStyle) -> Paragraph {
        style.set_text_align(s.align);
        let mut t = TextStyle::new();
        let arabic = is_arabic(text);
        let inter = self.family == INTER_NAME && !arabic;
        // Skia does not choose the weight of a variable font by itself, and makes its own bold.
        let weight = if inter { Weight::NORMAL } else { s.weight };
        t.set_font_families(&[self.family.as_str(), INTER_NAME, "sans-serif"])
            .set_font_size(if inter { s.size * INTER_SIZE } else { s.size })
            .set_font_style(FontStyle::new(weight, Width::NORMAL, Slant::Upright))
            .set_color(s.color);
        if inter {
            let coordinates = [Coordinate {
                axis: FourByteTag::from_chars('w', 'g', 'h', 't'),
                value: *s.weight as f32,
            }];
            let position = VariationPosition {
                coordinates: &coordinates,
            };
            let arguments = FontArguments::new().set_variation_design_position(position);
            t.set_font_arguments(&arguments);
        }
        // Joined letters must stay joined.
        if !arabic {
            let more = if inter { tracking(s) } else { 0. };
            t.set_letter_spacing(s.kerning + more);
        }
        // So that the time does not shake.
        t.add_font_feature("tnum", 1);
        if !arabic {
            t.add_font_feature("liga", 0);
        }
        let mut b = ParagraphBuilder::new(style, self.fonts.clone());
        b.push_style(&t);
        for (i, part) in text.split(SEPARATOR).enumerate() {
            if i > 0 {
                b.add_placeholder(&PlaceholderStyle::new(
                    6.8 + DOT + 7.4,
                    1.,
                    PlaceholderAlignment::Baseline,
                    TextBaseline::Alphabetic,
                    0.,
                ));
            }
            b.add_text(part);
        }
        let mut p = b.build();
        p.layout(f32::MAX);
        p
    }

    pub fn text(&self, canvas: &Canvas, text: &str, r: Rect, style: Style) {
        let p = self.paragraph(text, style);
        let mut p = p.borrow_mut();
        let w = p.max_intrinsic_width();
        p.layout((r.w as f32).max(w + 1.));
        let over = (f64::from(w) + 1. - r.w).max(0.);
        // One that does not fit ends outside on the far side.
        let x = match style.align {
            TextAlign::Right => r.x - over,
            TextAlign::Center => r.x - over / 2.,
            _ => r.x,
        };
        let y = r.y + (r.h - f64::from(p.height())) / 2.;
        paint(canvas, &p, x, y);
    }

    /// In the middle, or with its end to be seen if it does not fit. Nothing of it is kept for the
    /// next time. Returns its width, and whether it goes to the left.
    pub fn secret(&self, canvas: &Canvas, text: &str, r: Rect, style: Style) -> (f64, bool) {
        let mut fonts = self.fonts.clone();
        fonts.paragraph_cache_mut().turn_on(false);
        let mut p = self.build(text, style, ParagraphStyle::new().set_max_lines(1));
        let w = f64::from(p.max_intrinsic_width());
        p.layout(w as f32 + 1.);
        fonts.paragraph_cache_mut().turn_on(true);
        let left = is_arabic(text);
        let x = match (w <= r.w, left) {
            (true, _) => r.x + (r.w - w) / 2.,
            (false, true) => r.x,
            (false, false) => r.x + r.w - w,
        };
        canvas.save();
        canvas.clip_rect(rect(r), None, true);
        paint(canvas, &p, x, r.y + (r.h - f64::from(p.height())) / 2.);
        canvas.restore();
        (w.min(r.w), left)
    }

    /// A text that goes round and round if it does not fit. Returns its width.
    #[expect(clippy::too_many_arguments)]
    fn moving(
        &mut self,
        canvas: &Canvas,
        island: &Island,
        line: Line,
        text: &str,
        r: Rect,
        style: Style,
        longest: f64,
    ) -> f64 {
        const SPEED: f64 = 30.;
        const REST: f64 = 1.25;
        const GAP: f64 = 24.;
        const PAD: f64 = 4.5;
        let now = island.now;
        let t = self.tickers.entry(line).or_insert_with(|| Ticker {
            text: text.into(),
            since: now,
        });
        if t.text != text {
            (t.text, t.since) = (text.into(), now);
        }
        let since = t.since;
        let style_left = Style {
            align: TextAlign::Left,
            ..style
        };
        let w = self.wide(text, style_left);
        if w + PAD <= r.w {
            let r = match style.align {
                TextAlign::Center => r,
                _ => Rect::new(r.x + PAD, r.y, r.w - 2. * PAD, r.h),
            };
            self.text(canvas, text, r, style);
            return w;
        }
        let cycle = w.max(longest) / SPEED + REST;
        let t = (now - since) % cycle - REST;
        let part = (t * SPEED / w).clamp(0., 1.);
        self.scrolls = true;

        let p = self.paragraph(text, style_left);
        let mut p = p.borrow_mut();
        p.layout((w + 1.) as f32);
        let y = r.y + (r.h - f64::from(p.height())) / 2.;
        // Arabic is read from the right, so it moves to the right.
        let rtl = is_arabic(text);
        // Letters reach below the line.
        let room = Rect::new(r.x, r.y - 4., r.w, r.h + 8.);
        canvas.save_layer(&SaveLayerRec::default().bounds(&rect(room)));
        canvas.clip_rect(rect(room), None, true);
        // The second one ends where the first one began.
        for way in [mix(PAD, PAD - w - GAP, part), mix(w + GAP, PAD, part)] {
            let x = if rtl { r.right() - way - w } else { r.x + way };
            paint(canvas, &p, x, y);
        }
        let mut edges = Paint::default();
        edges.set_blend_mode(BlendMode::DstIn);
        shade(
            &mut edges,
            (r.x as f32, 0.),
            (r.right() as f32, 0.),
            &[
                Color::TRANSPARENT,
                Color::BLACK,
                Color::BLACK,
                Color::TRANSPARENT,
            ],
            Some(&[0., 0.03, 0.97, 1.]),
        );
        canvas.draw_rect(rect(room), &edges);
        canvas.restore();
        w
    }
}

/// A text and the dots between its parts.
fn paint(canvas: &Canvas, p: &Paragraph, x: f64, y: f64) {
    p.paint(canvas, (x as f32, y as f32));
    for gap in p.get_rects_for_placeholders() {
        let at = (
            x as f32 + gap.rect.left + 6.8 + DOT / 2.,
            y as f32 + p.alphabetic_baseline() - 3.7,
        );
        canvas.draw_circle(at, DOT / 2., &fill(gray(0.55)));
    }
}

/// Inter is narrower than Apple's font at these weights. Measured.
fn tracking(s: Style) -> f32 {
    match (*s.weight, s.size) {
        (..=449, _) => 0.087,
        (450..=549, ..=11.) => 0.34,
        (450..=549, ..=12.5) => 0.31,
        (450..=549, _) => 0.21,
        (_, ..=13.2) => 0.055,
        _ => 0.2,
    }
}

/// Where lines begin in the language of the user, whatever the text is in.
fn start() -> TextAlign {
    if i18n::language().right_to_left {
        TextAlign::Right
    } else {
        TextAlign::Left
    }
}

/// Or another script from right to left: the first letter says it.
fn is_arabic(text: &str) -> bool {
    text.chars()
        .find(|c| c.is_alphabetic())
        .is_some_and(|c| matches!(c, '\u{590}'..='\u{8FF}' | '\u{FB1D}'..='\u{FEFC}'))
}

fn shadow(canvas: &Canvas, island: &Island, shape: &Path) {
    let closed = island.raised.get().clamp(0., 1.);
    let open = island.expansion.get().clamp(0., 1.);
    let down = if island.is_open() {
        0.
    } else {
        (island.way.1.get() / 12.).clamp(0., 1.)
    };
    let alpha = mix((0.4 + 0.125 * down) * closed, 0.6, open);
    if alpha < 0.005 {
        return;
    }
    let mut p = fill(Color::from_argb((alpha * 255.) as u8, 0, 0, 0));
    let radius = mix(16. + 4. * down, 20., open) as f32;
    p.set_mask_filter(MaskFilter::blur(BlurStyle::Normal, radius, None));
    canvas.save();
    canvas.translate((0., mix(2. + 0.5 * down, 6., open) as f32));
    canvas.draw_path(shape, &p);
    canvas.restore();
}

/// Darker towards the notch.
fn dusk(canvas: &Canvas, part: f64) {
    const RADIUS: f32 = 90.;
    let black = Color4f::new(0., 0., 0., part as f32);
    let none = Color4f::new(0., 0., 0., 0.);
    let colors = [black, black, none];
    let gradient = Gradient::new(
        Colors::new(&colors, Some(&[0., 0.625, 1.]), TileMode::Clamp, None),
        Interpolation::default(),
    );
    let mut p = Paint::default();
    p.set_shader(gradient::shaders::radial_gradient(
        ((0., 0.), RADIUS),
        &gradient,
        None,
    ));
    canvas.draw_rect(SkRect::new(-RADIUS, 0., RADIUS, RADIUS), &p);
}

/// Corners that bend little by little, as Apple's do. A corner begins at 1.53 of its radius.
const LONG: f32 = 1.528_665;

/// A corner at `(x, y)`, from the side `(ax, ay)` points to, to the side of `(bx, by)`.
fn corner(
    p: &mut PathBuilder,
    (x, y): (f32, f32),
    (ax, ay): (f32, f32),
    (bx, by): (f32, f32),
    r: f32,
) {
    let at = |a: f32, b: f32| (x + (ax * a + bx * b) * r, y + (ay * a + by * b) * r);
    p.line_to(at(LONG, 0.));
    p.cubic_to(
        at(1.088_493, 0.),
        at(0.868_407, 0.),
        at(0.631_494, 0.074_911),
    );
    p.cubic_to(
        at(0.372_824, 0.169_06),
        at(0.169_06, 0.372_824),
        at(0.074_911, 0.631_494),
    );
    p.cubic_to(at(0., 0.868_407), at(0., 1.088_493), at(0., LONG));
}

pub fn squircle(r: Rect, radius: f64) -> Path {
    let (l, t, r2, b) = (r.x as f32, r.y as f32, r.right() as f32, (r.y + r.h) as f32);
    let radius = (radius as f32).min((r.w.min(r.h) as f32) / 2. / LONG);
    let mut p = PathBuilder::new();
    p.move_to(((l + r2) / 2., t));
    corner(&mut p, (r2, t), (-1., 0.), (0., 1.), radius);
    corner(&mut p, (r2, b), (0., -1.), (-1., 0.), radius);
    corner(&mut p, (l, b), (1., 0.), (0., -1.), radius);
    corner(&mut p, (l, t), (0., 1.), (1., 0.), radius);
    p.close();
    p.detach()
}

/// One that stays round where it is not high enough for corners that bend little by little.
fn capsule(r: Rect, radius: f64) -> Path {
    let side = r.w.min(r.h) / 2.;
    if side >= radius * f64::from(LONG) {
        return squircle(r, radius);
    }
    let radius = radius.min(side) as f32;
    Path::rrect(RRect::new_rect_xy(rect(r), radius, radius), None)
}

/// The outline: it bends outwards at the edge of the display and has round corners below.
pub fn notch(w: f64, h: f64, top: f64, bottom: f64) -> Path {
    let (w, h) = (w as f32 / 2., h as f32);
    let t = (top as f32).clamp(0., 24.).min(h);
    let b = (bottom as f32).min((h - t).min(w) / LONG).max(0.);
    let mut p = PathBuilder::new();
    p.move_to((-w - t, -1.));
    p.line_to((w + t, -1.));
    p.line_to((w + t, 0.));
    p.cubic_to((w + t * 0.448, 0.), (w, t * 0.448), (w, t));
    corner(&mut p, (w, h), (0., -1.), (-1., 0.), b);
    corner(&mut p, (-w, h), (1., 0.), (0., -1.), b);
    p.line_to((-w, t));
    p.cubic_to((-w, t * 0.448), (-w - t * 0.448, 0.), (-w - t, 0.));
    p.close();
    p.detach()
}

/// The colour of a focus or a way, or grey if it is off.
const fn tint(hud: Hud) -> Color {
    if hud.off {
        gray(0.6)
    } else {
        opaque(hud.color)
    }
}

/// The battery of headphones, around `(x, y)`.
fn ring(canvas: &Canvas, island: &Island, x: f64, y: f64) {
    if !island.hud.known {
        return;
    }
    let color = if island.hud.low { ROSE } else { GREEN };
    let thick = island.options.or(2.5, 2.) as f32;
    let radius = island.options.or(7., 6.) as f32 - thick / 2.;
    canvas.draw_circle(
        (x as f32, y as f32),
        radius,
        &stroke(faint(color, 0.3), thick),
    );
    let oval = SkRect::from_xywh(
        x as f32 - radius,
        y as f32 - radius,
        2. * radius,
        2. * radius,
    );
    let part = island.hud_value.get().clamp(0., 1.) as f32;
    canvas.draw_arc(
        oval,
        -90.,
        360. * part,
        false,
        &stroke(opaque(color), thick),
    );
}

fn level(canvas: &Canvas, r: Rect, part: f64, track: Color, paint: &Paint, round: bool) {
    let radius = r.h as f32 / 2.;
    let all = RRect::new_rect_xy(rect(r), radius, radius);
    canvas.draw_rrect(all, &fill(track));
    canvas.save();
    canvas.clip_rrect(all, None, true);
    let part = Rect::new(r.x, r.y, r.w * part.clamp(0., 1.), r.h);
    let radius = if round { radius } else { 0. };
    canvas.draw_rrect(RRect::new_rect_xy(rect(part), radius, radius), paint);
    canvas.restore();
}

// Pictures

/// Large enough for the expanded view on any display.
pub fn shrink(image: &Image) -> Option<Image> {
    let mut s = skia_safe::surfaces::raster_n32_premul((192, 192))?;
    let (w, h) = (image.width() as f32, image.height() as f32);
    let side = w.min(h);
    let from = SkRect::from_xywh((w - side) / 2., (h - side) / 2., side, side);
    let sampling = skia_safe::SamplingOptions::new(
        skia_safe::FilterMode::Linear,
        skia_safe::MipmapMode::Linear,
    );
    s.canvas().draw_image_rect_with_sampling_options(
        image,
        Some((&from, skia_safe::canvas::SrcRectConstraint::Fast)),
        SkRect::from_wh(192., 192.),
        sampling,
        &Paint::default(),
    );
    Some(s.image_snapshot())
}

/// For `--demo`.
pub fn sample_picture(id: u64) -> Option<Arc<[u8]>> {
    let hue = (id.wrapping_mul(47) % 360) as f32;
    let hsv = |h: f32, s, v| skia_safe::HSV::from((h % 360., s, v)).to_color(255);
    let mut s = skia_safe::surfaces::raster_n32_premul((192, 192))?;
    let c = s.canvas();
    let mut p = Paint::default();
    let colors = [hsv(hue, 0.55, 1.), hsv(hue + 50., 0.85, 0.65)];
    shade(&mut p, (0., 0.), (192., 192.), &colors, None);
    c.draw_paint(&p);
    c.draw_circle((132., 74.), 52., &fill(hsv(hue + 25., 0.3, 1.)));
    let png = s
        .image_snapshot()
        .encode(None, EncodedImageFormat::PNG, None)?;
    Some(png.as_bytes().into())
}

/// For music without a picture.
fn placeholder() -> Option<Image> {
    let mut s = skia_safe::surfaces::raster_n32_premul((192, 192))?;
    let c = s.canvas();
    c.clear(Color::from_rgb(58, 58, 62));
    c.translate((94., 98.));
    c.scale((9., 9.));
    music_note(c, Color::from_rgb(150, 150, 156));
    Some(s.image_snapshot())
}

/// The colour that most of it has, and the most frequent one that is clearly another one.
fn main_colors(image: &Image) -> [[u8; 3]; 2] {
    const NONE: [[u8; 3]; 2] = [[152, 152, 157]; 2];
    let Some(mut s) = skia_safe::surfaces::raster_n32_premul((48, 48)) else {
        return NONE;
    };
    let sampling = skia_safe::SamplingOptions::new(
        skia_safe::FilterMode::Linear,
        skia_safe::MipmapMode::Linear,
    );
    s.canvas().draw_image_rect_with_sampling_options(
        image,
        None,
        SkRect::from_wh(48., 48.),
        sampling,
        &Paint::default(),
    );
    let small = s.image_snapshot();
    let Some(pixels) = small.peek_pixels() else {
        return NONE;
    };
    // Similar colours count together.
    let mut groups: HashMap<[u8; 3], (u32, [u32; 3])> = HashMap::new();
    for y in 0..48 {
        for x in 0..48 {
            let c = pixels.get_color((x, y));
            let c = [c.r(), c.g(), c.b()];
            let group = groups.entry(c.map(|v| v / 43)).or_default();
            group.0 += 1;
            for (sum, v) in group.1.iter_mut().zip(c) {
                *sum += u32::from(v);
            }
        }
    }
    let mut found: Vec<_> = groups
        .into_values()
        .map(|(n, sum)| (n, sum.map(|v| (v / n) as u8)))
        // White says nothing.
        .filter(|(_, c)| luminance(*c) < 0.98)
        .collect();
    found.sort_by_key(|(n, c)| (std::cmp::Reverse(*n), *c));
    let Some(&(_, first)) = found.first() else {
        return NONE;
    };
    let far = |c: [u8; 3]| {
        let d = |i: usize| f64::from(c[i]) - f64::from(first[i]);
        d(0).hypot(d(1)).hypot(d(2)) > 70.
    };
    let second = found.iter().map(|(_, c)| *c).find(|c| far(*c));
    [first, second.unwrap_or(first)]
}

fn luminance(c: [u8; 3]) -> f64 {
    let [r, g, b] = c.map(|v| {
        let v = f64::from(v) / 255.;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// With as much white as it takes to be seen on the track, which is grey on black.
fn readable(color: [u8; 3]) -> [u8; 3] {
    let track = luminance([38, 38, 39]);
    let lighter = |part: f64| color.map(|v| mix(f64::from(v), 255., part).round() as u8);
    let enough = |part: f64| {
        let l = luminance(lighter(part));
        (l.max(track) + 0.05) / (l.min(track) + 0.05) >= 3.
    };
    if enough(0.) {
        return color;
    }
    let (mut low, mut high) = (0., 1.);
    for _ in 0..12 {
        let middle = f64::midpoint(low, high);
        if enough(middle) {
            high = middle;
        } else {
            low = middle;
        }
    }
    lighter(high)
}

/// The artwork blurred and with strong colours, neither too dark for black nor too bright.
fn wave_fill(image: &Image) -> Option<Image> {
    const SIDE: f32 = 24.;
    let small = |source: &Image, paint: &Paint| {
        let mut s = skia_safe::surfaces::raster_n32_premul((SIDE as i32, SIDE as i32))?;
        let sampling = skia_safe::SamplingOptions::new(
            skia_safe::FilterMode::Linear,
            skia_safe::MipmapMode::Linear,
        );
        let all = SkRect::from_wh(SIDE, SIDE);
        s.canvas()
            .draw_image_rect_with_sampling_options(source, None, all, sampling, paint);
        Some((s.image_snapshot(), s))
    };
    let (plain, _) = small(image, &Paint::default())?;
    let pixels = plain.peek_pixels()?;
    let mut luma = 0.;
    for y in 0..SIDE as i32 {
        for x in 0..SIDE as i32 {
            let c = Color4f::from(pixels.get_color((x, y)));
            luma += 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
        }
    }
    luma /= SIDE * SIDE;

    let mut paint = Paint::default();
    let mut matrix = ColorMatrix::default();
    matrix.set_saturation(1.25 + 4. * (0.4 - luma).max(0.));
    paint.set_color_filter(color_filters::matrix(&matrix, None));
    paint.set_image_filter(image_filters::blur((6., 6.), TileMode::Clamp, None, None));
    let (_, mut s) = small(&plain, &paint)?;
    if luma < 0.4 {
        s.canvas().draw_paint(&fill(white(f64::from(0.4 - luma))));
    } else if luma > 0.5 {
        let dim = ((luma - 0.5) * 255.) as u8;
        s.canvas().draw_paint(&fill(Color::from_argb(dim, 0, 0, 0)));
    }
    Some(s.image_snapshot())
}

// Icons, around (0, 0)

pub fn stroke(color: Color, width: f32) -> Paint {
    let mut p = fill(color);
    p.set_style(skia_safe::PaintStyle::Stroke)
        .set_stroke_width(width)
        .set_stroke_cap(PaintCap::Round)
        .set_stroke_join(skia_safe::PaintJoin::Round);
    p
}

/// A filled shape with soft corners, in one piece, so that it can fade.
pub fn soft(canvas: &Canvas, points: &[(f32, f32)], radius: f32, color: Color) {
    let mut b = PathBuilder::new();
    b.move_to(points[0]);
    for p in &points[1..] {
        b.line_to(*p);
    }
    b.close();
    let mut p = stroke(color, radius * 2.);
    p.set_style(skia_safe::PaintStyle::StrokeAndFill);
    canvas.draw_path(&b.detach(), &p);
}

/// It comes from a quarter of its size.
fn glyph(canvas: &Canvas, shown: f64, color: Color, draw: fn(&Canvas, Color)) {
    let a = shown.clamp(0., 1.);
    if a > 0.01 {
        let s = mix(0.25, 1., shown);
        let color = color.with_a((f64::from(color.a()) * a) as u8);
        scaled(canvas, (0., 0.), (s, s), || draw(canvas, color));
    }
}

fn play(canvas: &Canvas, color: Color) {
    soft(
        canvas,
        &[(-7.65, -10.3), (10.25, 0.1), (-7.65, 10.5)],
        2.15,
        color,
    );
}

fn pause(canvas: &Canvas, color: Color) {
    for x in [-5.35, 5.35] {
        let bar = SkRect::from_xywh(x - 3.7, -11.85, 7.4, 24.2);
        canvas.draw_rrect(RRect::new_rect_xy(bar, 1.95, 1.95), &fill(color));
    }
}

/// 12.6 wide and 14.55 tall, to the right.
fn triangle(canvas: &Canvas, x: f64, color: Color) {
    let x = x as f32;
    soft(
        canvas,
        &[(x - 4.7, -5.825), (x + 4.7, -0.15), (x - 4.7, 5.525)],
        1.6,
        color,
    );
}

/// To the next track: a triangle and a line.
fn to_end(canvas: &Canvas, color: Color) {
    soft(canvas, &[(-4., -3.6), (1.6, 0.), (-4., 3.6)], 0.8, color);
    let line = SkRect::from_xywh(3.1, -4.4, 1.6, 8.8);
    canvas.draw_rrect(RRect::new_rect_xy(line, 0.8, 0.8), &fill(color));
}

/// Forwards: one triangle comes from behind, and the first one goes. `pull` is the swipe.
fn skip(canvas: &Canvas, skip: &Skip, pull: f64) {
    let (p, q) = (skip.way.get(), skip.leaves.get());
    canvas.save();
    canvas.translate(((3.5 * pull) as f32, 0.));
    let apart = 1.5 * pull;
    let x = mix(-17., -6.25, p);
    if p > 0.01 {
        scaled(canvas, (x - 7., 0.), (p, p), || {
            triangle(canvas, x, white(p.clamp(0., 1.)));
        });
    }
    triangle(canvas, mix(-6.25, 6.25, p) + apart * p, WHITE);
    let gone = 1. - q;
    if gone > 0.01 {
        let x = mix(6.25, 7.75, q) + apart;
        scaled(canvas, (x + 7., 0.), (gone, gone), || {
            triangle(canvas, x, white(gone.clamp(0., 1.)));
        });
    }
    canvas.restore();
}

fn shuffle(canvas: &Canvas, color: Color) {
    let p = stroke(color, 1.9);
    let mut b = PathBuilder::new();
    b.move_to((-9., -4.5));
    b.cubic_to((-1., -4.5), (-1., 4.5), (7., 4.5));
    b.move_to((-9., 4.5));
    b.cubic_to((-1., 4.5), (-1., -4.5), (7., -4.5));
    for y in [-4.5, 4.5] {
        b.move_to((5.5, y - 2.8));
        b.line_to((8.8, y));
        b.line_to((5.5, y + 2.8));
    }
    canvas.draw_path(&b.detach(), &p);
}

/// The line above makes room for a 1 when only one track repeats.
fn repeat(canvas: &Canvas, color: Color, one: f64) {
    let p = stroke(color, 1.9);
    let mut b = PathBuilder::new();
    let end = mix(7., 1.5, one) as f32;
    b.move_to((-9., -0.5));
    b.cubic_to((-9., -4.5), (-7., -5.), (-4.5, -5.));
    b.line_to((end, -5.));
    b.move_to((9., 0.5));
    b.cubic_to((9., 4.5), (7., 5.), (4.5, 5.));
    b.line_to((-7., 5.));
    if one > 0.01 {
        let a = one.clamp(0., 1.);
        let paint = stroke(color.with_a((f64::from(color.a()) * a) as u8), 1.7);
        let s = mix(0.75, 1., one);
        scaled(canvas, (7.6, -5.), (s, s), || {
            canvas.draw_line((6.4, -7.), (7.9, -8.), &paint);
            canvas.draw_line((7.9, -8.), (7.9, -2.), &paint);
        });
    }
    for (x, y, d) in [(end + 0.5, -5., -1.), (-7.5, 5., 1.)] {
        b.move_to((x + 2.8 * d, y - 2.8));
        b.line_to((x, y));
        b.line_to((x + 2.8 * d, y + 2.8));
    }
    canvas.draw_path(&b.detach(), &p);
}

/// 8 wide and 13 tall.
fn music_note(canvas: &Canvas, color: Color) {
    // In one piece, or a colour that is seen through would be seen twice where they meet.
    let mut head = PathBuilder::new();
    head.add_oval(SkRect::from_xywh(-2.25, -1.75, 4.5, 3.5), None, None);
    let mut place = skia_safe::Matrix::rotate_deg(-18.);
    place.post_translate((-1.75, 4.6));
    let head = head.detach().with_transform(&place);
    let mut b = PathBuilder::new();
    b.move_to((-0.85, 4.4));
    b.line_to((-0.85, -4.5));
    b.cubic_to((-0.85, -5.), (-0.5, -5.3), (-0.1, -5.4));
    b.line_to((3.3, -6.3));
    b.cubic_to((3.7, -6.4), (4., -6.2), (4., -5.8));
    b.line_to((4., -4.1));
    b.cubic_to((4., -3.7), (3.8, -3.5), (3.4, -3.4));
    b.line_to((0.45, -2.6));
    b.line_to((0.45, 4.4));
    b.close();
    let stem = b.detach();
    let all = stem.op(&head, skia_safe::PathOp::Union).unwrap_or(stem);
    canvas.draw_path(&all, &fill(color));
}

/// A dot below a symbol says that it is on, and the symbol makes room for it.
fn below(canvas: &Canvas, on: f64, (x, from, to): (f64, f64, f64), up: f64) {
    let p = on.clamp(0., 1.);
    if p > 0.01 {
        let (y, s) = (mix(from, to, on), mix(0.75, 1., on));
        let color = gray(0.8 * p);
        canvas.draw_circle((x as f32, y as f32), (1.75 * s) as f32, &fill(color));
    }
    canvas.translate((0., (-up * on) as f32));
}

/// Two halves of a chain, which move apart and back when it is copied.
fn link(canvas: &Canvas, island: &Island) {
    canvas.save();
    canvas.rotate(-45., None);
    let p = stroke(gray(0.8), 1.9);
    for (half, way) in island.copied.iter().zip([-1f32, 1.]) {
        let apart = 2. * (half.get().clamp(0., 1.) * std::f64::consts::PI).sin() as f32;
        canvas.save();
        canvas.scale((way, 1.));
        canvas.translate((apart, 0.));
        let mut b = PathBuilder::new();
        b.move_to((1.8, -3.9));
        b.line_to((4.6, -3.9));
        b.arc_to(SkRect::from_xywh(0.7, -3.9, 7.8, 7.8), -90., 180., false);
        b.line_to((1.8, 3.9));
        canvas.draw_path(&b.detach(), &p);
        canvas.restore();
    }
    canvas.draw_line((-3.4, 0.), (3.4, 0.), &p);
    canvas.restore();
}

/// Below the buttons: less, how loud it is, and more.
fn volume_row(canvas: &Canvas, island: &Island) {
    let p = island.output.get();
    let shown = p.clamp(0., 1.) * if island.sound.known { 1. } else { 0.5 };
    if shown < 0.002 {
        return;
    }
    let [low, bar, high] = island.volume_at();
    let top = (0., low.y);
    layer(canvas, shown, 8. * (1. - p).max(0.), || {
        canvas.save();
        canvas.translate((0., (-12. * (1. - p)) as f32));
        let size = (mix(0.875, 1., p), mix(0.95, 1., p));
        scaled(canvas, top, size, || {
            let held = island.volume_bar.get();
            let thick = mix(6., 9., held);
            let r = Rect::new(bar.x, bar.middle().1 - thick / 2., bar.w, thick);
            let tone = |v: f64, to: f64| mix(v * 0.8, 255., to.clamp(0., 1.)) as u8;
            let color = Color::from_rgb(tone(152., held), tone(152., held), tone(157., held));
            level(
                canvas,
                r,
                island.volume.get(),
                gray(0.25),
                &fill(color),
                false,
            );
            for (i, (at, waves)) in [(low, [0., 0.]), (high, [1., 1.])].into_iter().enumerate() {
                let lit = island.volume_ends[i].get().clamp(0., 1.);
                let tone = |v: f64| mix(v * 0.6, 255., lit) as u8;
                let color = Color::from_rgb(tone(152.), tone(152.), tone(157.));
                let (x, y) = at.middle();
                canvas.save();
                canvas.translate((x as f32, y as f32));
                let s = 12.5 / 13.5;
                canvas.scale((s, s));
                let silent = i == 0 && (island.sound.muted || island.sound.volume <= 0.);
                speaker(canvas, waves, f64::from(u8::from(silent)), color);
                canvas.restore();
            }
        });
        canvas.restore();
    });
}

/// Its waves come as the volume reaches them, and a line goes through it when it is muted.
fn speaker(canvas: &Canvas, waves: [f64; 2], muted: f64, color: Color) {
    canvas.save();
    // It stays in the middle without them.
    let x = -1. + 1.5 * (1. - waves[0]) + 1.5 * (1. - waves[1]);
    canvas.translate((x as f32, 0.));
    let shape = [
        (-4.24, -1.9),
        (-2., -1.9),
        (2., -4.9),
        (2., 5.1),
        (-2., 2.1),
        (-4.24, 2.1),
    ];
    soft(canvas, &shape, 0.8, color);
    for (on, (radius, angle)) in waves.into_iter().zip([(4.58f32, 29.4f32), (7.5, 34.)]) {
        let a = on.clamp(0., 1.);
        if a < 0.01 {
            continue;
        }
        const CENTER: f32 = 2.33;
        let s = mix(0.5, 1., on);
        scaled(canvas, (f64::from(CENTER + radius), 0.1), (s, s), || {
            let oval = SkRect::from_xywh(CENTER - radius, 0.1 - radius, radius * 2., radius * 2.);
            canvas.draw_arc(
                oval,
                -angle,
                2. * angle,
                false,
                &stroke(color.with_a((a * 255.) as u8), 1.3),
            );
        });
    }
    canvas.translate((-1., 0.));
    slash(canvas, muted);
    canvas.restore();
}

/// A line through a symbol whose sound is off. `part` of it is drawn.
fn slash(canvas: &Canvas, part: f64) {
    let part = part.clamp(0., 1.);
    if part > 0.01 {
        canvas.save();
        canvas.rotate(45., None);
        canvas.translate((-8.75, 0.));
        canvas.scale((part as f32, 1.));
        for (w, h, color) in [
            (18.5, 2.4, Color::BLACK),
            (17.5, 1.4, Color::from_rgb(170, 170, 170)),
        ] {
            let bar = SkRect::from_xywh(8.75 - w / 2., -h / 2., w, h);
            canvas.draw_rrect(RRect::new_rect_xy(bar, h / 2., h / 2.), &fill(color));
        }
        canvas.restore();
    }
}

/// Its rays are longer the brighter it is.
fn sun(canvas: &Canvas, island: &Island) {
    canvas.draw_circle((0., 0.), 3.25, &fill(WHITE));
    let long = (2.5 * mix(0.6, 1., island.hud_symbol.get().clamp(0., 1.))) as f32;
    for i in 0..8 {
        canvas.save();
        canvas.rotate(i as f32 * 45., None);
        let ray = SkRect::from_xywh(-0.75, -4.25 - long, 1.5, long);
        canvas.draw_rrect(RRect::new_rect_xy(ray, 0.75, 0.75), &fill(WHITE));
        canvas.restore();
    }
}

fn keyboard(canvas: &Canvas, _: &Island) {
    let r = SkRect::from_xywh(-8., -5.2, 16., 10.4);
    canvas.draw_rrect(RRect::new_rect_xy(r, 2.5, 2.5), &stroke(WHITE, 1.4));
    for x in [-4.8, -1.6, 1.6, 4.8] {
        canvas.draw_circle((x, -1.9), 0.85, &fill(WHITE));
    }
    canvas.draw_line((-3.6, 2.1), (3.6, 2.1), &stroke(WHITE, 1.4));
}
