//! The picture itself, and what changes its pixels.

use super::geometry::Area;
use gtk::{gdk, glib, prelude::*};
use std::cell::OnceCell;

/// Red, green, blue and alpha, which the others are multiplied with.
pub struct Pixels {
    pub w: usize,
    pub h: usize,
    pub data: Vec<u8>,
    texture: OnceCell<gdk::Texture>,
}

impl std::fmt::Debug for Pixels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}x{}", self.w, self.h)
    }
}

const FORMAT: gdk::MemoryFormat = gdk::MemoryFormat::R8g8b8a8Premultiplied;

/// For each pixel of the new line: where it begins in the old one, and how much of each it gets.
fn weights(from: usize, to: usize) -> Vec<(usize, Vec<f32>)> {
    let step = from as f64 / to as f64;
    // Each old pixel has its part in a smaller picture, and a larger one is smooth.
    let reach = step.max(1.);
    (0..to)
        .map(|i| {
            let middle = (i as f64 + 0.5) * step - 0.5;
            let first = (middle - reach).ceil().max(0.) as usize;
            let last = ((middle + reach).floor().max(0.) as usize).min(from - 1);
            let first = first.min(last);
            let mut parts: Vec<f32> = (first..=last)
                .map(|at| (1. - (at as f64 - middle).abs() / reach).max(0.) as f32)
                .collect();
            let sum: f32 = parts.iter().sum();
            if sum > 0. {
                parts.iter_mut().for_each(|p| *p /= sum);
            } else {
                let even = 1. / parts.len() as f32;
                parts.fill(even);
            }
            (first, parts)
        })
        .collect()
}

impl Pixels {
    pub fn new(w: usize, h: usize, data: Vec<u8>) -> Self {
        assert_eq!(data.len(), w * h * 4);
        Self {
            w,
            h,
            data,
            texture: OnceCell::new(),
        }
    }

    pub fn of(texture: &gdk::Texture) -> Self {
        let mut downloader = gdk::TextureDownloader::new(texture);
        downloader.set_format(FORMAT);
        let (w, h) = (texture.width() as usize, texture.height() as usize);
        let (bytes, stride) = downloader.download_bytes();
        let rows = bytes.chunks(stride).take(h).flat_map(|row| &row[..w * 4]);
        let data = rows.copied().collect();
        Self::new(w, h, data)
    }

    pub fn texture(&self) -> &gdk::Texture {
        self.texture.get_or_init(|| {
            let bytes = glib::Bytes::from(&self.data);
            gdk::MemoryTexture::new(self.w as i32, self.h as i32, FORMAT, &bytes, self.w * 4)
                .upcast()
        })
    }

    pub const fn area(&self) -> Area {
        Area::new(0., 0., self.w as f64, self.h as f64)
    }

    pub fn at(&self, x: usize, y: usize) -> [u8; 4] {
        let i = (y.min(self.h - 1) * self.w + x.min(self.w - 1)) * 4;
        [0, 1, 2, 3].map(|c| self.data[i + c])
    }

    /// `area` is whole, and within the picture.
    pub fn part(&self, area: Area) -> Self {
        let [x, y, w, h] = [area.x, area.y, area.w, area.h].map(|v| v as usize);
        let rows = (y..y + h).flat_map(|y| &self.data[(y * self.w + x) * 4..][..w * 4]);
        Self::new(w, h, rows.copied().collect())
    }

    pub fn resized(&self, w: usize, h: usize) -> Self {
        // First each row, then each column.
        let (across, down) = (weights(self.w, w), weights(self.h, h));
        let mut narrow = vec![0f32; w * self.h * 4];
        for (row, new) in self
            .data
            .chunks_exact(self.w * 4)
            .zip(narrow.chunks_exact_mut(w * 4))
        {
            for ((first, parts), pixel) in across.iter().zip(new.as_chunks_mut::<4>().0) {
                for (old, part) in row[first * 4..].as_chunks::<4>().0.iter().zip(parts) {
                    for c in 0..4 {
                        pixel[c] += f32::from(old[c]) * part;
                    }
                }
            }
        }
        let mut data = vec![0u8; w * h * 4];
        let mut line = vec![0f32; w * 4];
        for ((first, parts), new) in down.iter().zip(data.chunks_exact_mut(w * 4)) {
            line.fill(0.);
            for (old, part) in narrow[first * w * 4..].chunks_exact(w * 4).zip(parts) {
                for (sum, value) in line.iter_mut().zip(old) {
                    *sum += value * part;
                }
            }
            for (new, sum) in new.iter_mut().zip(&line) {
                *new = (sum + 0.5) as u8;
            }
        }
        Self::new(w, h, data)
    }

    /// Each new pixel is the old one at `from`.
    fn rearranged(
        &self,
        w: usize,
        h: usize,
        from: impl Fn(usize, usize) -> (usize, usize),
    ) -> Self {
        let mut data = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            for x in 0..w {
                let (x, y) = from(x, y);
                let i = (y * self.w + x) * 4;
                data.extend_from_slice(&self.data[i..i + 4]);
            }
        }
        Self::new(w, h, data)
    }

    pub fn turned(&self, clockwise: bool) -> Self {
        let (w, h) = (self.w, self.h);
        self.rearranged(h, w, |x, y| {
            if clockwise {
                (y, h - 1 - x)
            } else {
                (w - 1 - y, x)
            }
        })
    }

    pub fn mirrored(&self, sideways: bool) -> Self {
        let (w, h) = (self.w, self.h);
        self.rearranged(w, h, |x, y| {
            if sideways {
                (w - 1 - x, y)
            } else {
                (x, h - 1 - y)
            }
        })
    }

    /// One pixel for each block of about `block` pixels, and nothing else of what was there. Each
    /// is a little wrong, differently for each `seed`: who knows the font could otherwise try all
    /// letters until the blocks are the same.
    pub fn blocks(&self, block: f64, seed: u64) -> Self {
        const WRONG: i32 = 10;
        // Never smaller than asked for.
        let count = |size: usize| ((size as f64 / block) as usize).max(1);
        let (w, h) = (count(self.w), count(self.h));
        let mut random = seed | 1;
        let mut data = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            for x in 0..w {
                let (left, right) = (x * self.w / w, (x + 1) * self.w / w);
                let (top, bottom) = (y * self.h / h, (y + 1) * self.h / h);
                let mut sum = [0u64; 4];
                for row in top..bottom {
                    let pixels = &self.data[(row * self.w + left) * 4..(row * self.w + right) * 4];
                    for pixel in pixels.as_chunks::<4>().0 {
                        for c in 0..4 {
                            sum[c] += u64::from(pixel[c]);
                        }
                    }
                }
                let n = ((right - left) * (bottom - top)) as u64;
                let [r, g, b, a] = sum.map(|s| (s / n) as i32);
                random ^= random << 13;
                random ^= random >> 7;
                random ^= random << 17;
                let by = (random % (2 * WRONG as u64 + 1)) as i32 - WRONG;
                data.extend([r, g, b].map(|v| (v + by).clamp(0, a) as u8));
                data.push(a as u8);
            }
        }
        Self::new(w, h, data)
    }

    /// The blocks flow into each other. It has no more in it than they have.
    pub fn smooth(&self) -> Self {
        const MORE: usize = 8;
        // A curve through four of them (a B-spline), which has no corners.
        let curve = |from: usize| -> Vec<[(usize, f32); 4]> {
            (0..from * MORE)
                .map(|i| {
                    let at = (i as f32 + 0.5) / MORE as f32 - 0.5;
                    let t = at - at.floor();
                    let parts = [
                        (1. - t).powi(3),
                        3. * t.powi(3) - 6. * t * t + 4.,
                        -3. * t.powi(3) + 3. * t * t + 3. * t + 1.,
                        t.powi(3),
                    ];
                    let mut k = -1;
                    parts.map(|part| {
                        let place = (at.floor() as isize + k).clamp(0, from as isize - 1);
                        k += 1;
                        (place as usize, part / 6.)
                    })
                })
                .collect()
        };
        let (across, down) = (curve(self.w), curve(self.h));
        let mut data = Vec::with_capacity(across.len() * down.len() * 4);
        for rows in &down {
            for columns in &across {
                let mut sum = [0f32; 4];
                for (y, b) in rows {
                    for (x, a) in columns {
                        let pixel = self.at(*x, *y);
                        for c in 0..4 {
                            sum[c] += f32::from(pixel[c]) * a * b;
                        }
                    }
                }
                data.extend(sum.map(|s| (s + 0.5) as u8));
            }
        }
        Self::new(across.len(), down.len(), data)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Something that is different everywhere.
    pub fn sample(w: usize, h: usize) -> Pixels {
        let pixel = |i: usize| {
            let (x, y) = (i % w, i / w);
            [(x * 7) as u8, (y * 11) as u8, (x * y) as u8, 255]
        };
        Pixels::new(w, h, (0..w * h).flat_map(pixel).collect())
    }

    #[test]
    fn turns_and_mirrors_back() {
        let old = sample(31, 17);
        let turned = old.turned(true);
        assert_eq!((turned.w, turned.h), (17, 31));
        assert_eq!(turned.at(16, 0), old.at(0, 0));
        assert_eq!(turned.turned(false).data, old.data);
        for sideways in [true, false] {
            let other = old.mirrored(sideways);
            assert_ne!(other.data, old.data);
            assert_eq!(other.mirrored(sideways).data, old.data);
        }
    }

    #[test]
    fn resizes_without_a_change_of_colour() {
        let plain = Pixels::new(40, 30, [90, 120, 200, 255].repeat(1200));
        for (w, h) in [(13, 7), (80, 61), (1, 1), (40, 30)] {
            let new = plain.resized(w, h);
            assert_eq!((new.w, new.h), (w, h));
            assert!(new.data.chunks(4).all(|p| p == [90, 120, 200, 255]));
        }
        let old = sample(40, 30);
        assert_eq!(old.resized(40, 30).data, old.data, "the same size");
    }

    #[test]
    fn a_part_has_the_same_pixels() {
        let old = sample(40, 30);
        let part = old.part(Area::new(5., 6., 10., 4.));
        assert_eq!((part.w, part.h), (10, 4));
        assert_eq!(part.at(9, 3), old.at(14, 9));
    }

    #[test]
    fn blocks_keep_nothing_but_their_mean() {
        // Lines that are narrower than a block, as those of letters.
        let lines: Vec<u8> = (0..120 * 60)
            .flat_map(|i| {
                if i % 120 % 4 < 2 {
                    [0, 0, 0, 255]
                } else {
                    [255; 4]
                }
            })
            .collect();
        let old = Pixels::new(120, 60, lines);
        let blocks = old.blocks(12., 99);
        assert_eq!((blocks.w, blocks.h), (10, 5));
        for pixel in blocks.data.chunks(4) {
            assert!((127 - 11..=127 + 11).contains(&pixel[0]), "{pixel:?}");
        }
        assert_ne!(blocks.data, old.blocks(12., 7).data, "not the same twice");
        assert_eq!(blocks.data, old.blocks(12., 99).data);
        let smooth = blocks.smooth();
        assert_eq!(smooth.w, 80);
        assert!(smooth.data.chunks(4).all(|p| (110..=145).contains(&p[0])));
        // Small places are one block, never smaller ones.
        assert_eq!(sample(20, 5).blocks(12., 1).w, 1);
    }
}
