//! Draws the window into memory, without the graphics card.

use std::time::Duration;

use ab_glyph::{Font, FontRef, PxScale, ScaleFont, VariableFont, point};

use crate::kill::Ending;
use crate::load::{ROWS, Sample};

pub const WIDTH: u32 = 540;
/// The meters and the captions of the columns.
const HEADER: f32 = 136.0;
const ROW: f32 = 44.0;
pub const HEIGHT: u32 = HEADER as u32 + ROWS as u32 * ROW as u32 + 34;

const PADDING: f32 = 20.0;
/// Between two meters.
const GAP: f32 = 16.0;
const RADIUS: f32 = 14.0;
/// Right edges of the two columns of numbers.
const CPU: f32 = WIDTH as f32 - 116.0;
const MEMORY: f32 = WIDTH as f32 - PADDING;

type Color = [u8; 3];
const SURFACE: Color = [0x13, 0x13, 0x13];
const BAR: Color = [0x2a, 0x2a, 0x2a];
const TRACK: Color = [0x33, 0x33, 0x33];
const TEXT: Color = [0xe2, 0xe2, 0xe2];
const DIM: Color = [0x8e, 0x8e, 0x8e];
const ALERT: Color = [0xff, 0xb4, 0xab];

const GB: f64 = 1_073_741_824.0;

pub struct Painter {
    regular: FontRef<'static>,
    bold: FontRef<'static>,
}

struct Canvas<'a> {
    pixels: &'a mut [u8],
    width: usize,
    scale: f32,
}

impl Painter {
    pub fn new() -> Self {
        let font = || FontRef::try_from_slice(include_bytes!(env!("FONT"))).expect("a font");
        let mut bold = font();
        bold.set_variation(b"wght", 600.0);
        Self {
            regular: font(),
            bold,
        }
    }

    /// `pixels` are ARGB, `size(scale)` of them. `age` is set for figures that are out of date.
    pub fn paint(
        &self,
        pixels: &mut [u8],
        scale: f64,
        sample: Option<&Sample>,
        ending: &Ending,
        age: Option<Duration>,
    ) {
        let (width, _) = size(scale);
        let mut canvas = Canvas {
            pixels,
            width: width as usize,
            scale: scale as f32,
        };
        canvas.background();

        let foot = HEIGHT as f32 - 14.0;
        let note = ending.note();
        let color = if note.alert { ALERT } else { DIM };
        canvas.text_within(
            &self.regular,
            11.5,
            PADDING,
            foot,
            WIDTH as f32 - 130.0,
            color,
            &note.text,
        );
        if let Some(age) = age {
            let late = format!("{} s old", age.as_secs());
            canvas.text_right(&self.regular, 11.5, MEMORY, foot, ALERT, &late);
        }
        let Some(sample) = sample else {
            return;
        };

        let of = |part: u64, all: u64| {
            if all == 0 {
                0.0
            } else {
                part as f64 / all as f64
            }
        };
        let rate = |rate: f64| format!("{}/s", bytes(rate as u64));
        let sizes = |part, all: u64| format!("{} of {:.0}", bytes(part), all as f64 / GB);
        let meters = [
            (
                "CPU",
                Some(sample.cpu),
                format!("load {:.1}", sample.waiting),
            ),
            (
                "RAM",
                Some(of(sample.memory, sample.total)),
                sizes(sample.memory, sample.total),
            ),
            (
                "Swap",
                Some(of(sample.swap, sample.swap_total)),
                sizes(sample.swap, sample.swap_total),
            ),
            ("Disk", Some(sample.disk), rate(sample.disk_rate)),
            ("Network", None, format!("{} up", rate(sample.sent))),
        ];
        let step = (WIDTH as f32 - 2.0 * PADDING + GAP) / meters.len() as f32;
        for (index, (label, share, detail)) in meters.iter().enumerate() {
            let left = PADDING + index as f32 * step;
            canvas.text(&self.regular, 12.0, left, 30.0, DIM, label);
            let color = if share.is_some_and(|share| share >= 0.9) {
                ALERT
            } else {
                TEXT
            };
            match share {
                Some(share) => {
                    canvas.text(
                        &self.bold,
                        20.0,
                        left,
                        54.0,
                        color,
                        &format!("{:.0}%", share * 100.0),
                    );
                    canvas.rectangle(left, 62.0, step - GAP, 3.0, TRACK);
                    canvas.rectangle(left, 62.0, (step - GAP) * share.min(1.0) as f32, 3.0, color);
                }
                None => {
                    canvas.text(&self.bold, 15.0, left, 54.0, color, &rate(sample.received));
                }
            }
            canvas.text(&self.regular, 11.5, left, 82.0, DIM, detail);
        }

        canvas.text(&self.bold, 13.0, PADDING, 122.0, TEXT, "Using the most");
        canvas.text_right(&self.regular, 12.0, CPU, 122.0, DIM, "CPU");
        canvas.text_right(&self.regular, 12.0, MEMORY, 122.0, DIM, "RAM");

        for (index, program) in sample.top.iter().enumerate() {
            let top = HEADER + index as f32 * ROW;
            let memory = program.memory as f64 / sample.total as f64;
            let by_memory = sample.is_memory(program);
            let length =
                (WIDTH as f32 - 2.0 * (PADDING - 8.0)) * program.cpu.max(memory).min(1.0) as f32;
            canvas.rectangle(PADDING - 8.0, top + 2.0, length, ROW - 4.0, BAR);

            if ending.chosen().is_some_and(|chosen| chosen.is(program)) {
                canvas.frame(
                    PADDING - 8.0,
                    top + 2.0,
                    WIDTH as f32 - 2.0 * (PADDING - 8.0),
                    ROW - 4.0,
                    TEXT,
                );
            }

            let base = top + 27.0;
            let number = |main| {
                if main {
                    (&self.bold, TEXT)
                } else {
                    (&self.regular, DIM)
                }
            };
            let (font, color) = number(!by_memory);
            let cpu = format!(
                "{:.*}%",
                usize::from(program.cpu < 0.0995),
                program.cpu * 100.0
            );
            canvas.text_right(font, 14.0, CPU, base, color, &cpu);
            let (font, color) = number(by_memory);
            canvas.text_right(font, 14.0, MEMORY, base, color, &bytes(program.memory));

            let room = CPU - 62.0;
            let end =
                canvas.text_within(&self.bold, 14.0, PADDING, base, room, TEXT, &program.name);
            let count = match program.members.len() {
                0 | 1 => String::new(),
                count => format!("{count} processes"),
            };
            let detail = match (program.place.as_str(), count.as_str()) {
                ("", "") => program.pid.to_string(),
                ("", only) | (only, "") => only.to_owned(),
                (place, count) => format!("{place} · {count}"),
            };
            canvas.text_within(&self.regular, 12.0, end + 8.0, base, room, DIM, &detail);
        }
    }
}

/// In pixels of the monitor.
pub fn size(scale: f64) -> (u32, u32) {
    let pixels = |length: u32| (f64::from(length) * scale).round() as u32;
    (pixels(WIDTH), pixels(HEIGHT))
}

fn bytes(count: u64) -> String {
    match count as f64 / 1024.0 {
        kib if kib < 1000.0 => format!("{kib:.0} KB"),
        kib if kib < 1000.0 * 1024.0 => format!("{:.0} MB", kib / 1024.0),
        kib => format!("{:.1} GB", kib / 1024.0 / 1024.0),
    }
}

impl Canvas<'_> {
    fn background(&mut self) {
        let height = self.pixels.len() / 4 / self.width;
        let radius = RADIUS * self.scale;
        // How far a pixel is inside the straight part, along one side.
        let into = |at: usize, length: usize| {
            let at = at as f32 + 0.5;
            (radius - at).max(at - (length as f32 - radius)).max(0.0)
        };
        for (index, pixel) in self.pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = (
                into(index % self.width, self.width),
                into(index / self.width, height),
            );
            let cover = (radius + 0.5 - x.hypot(y)).clamp(0.0, 1.0);
            let part = |value: u8| (f32::from(value) * cover) as u8;
            let [red, green, blue] = SURFACE;
            pixel.copy_from_slice(&[part(blue), part(green), part(red), (255.0 * cover) as u8]);
        }
    }

    fn blend(&mut self, x: i32, y: i32, color: Color, cover: f32) {
        if x < 0 || y < 0 || x as usize >= self.width {
            return;
        }
        let at = (y as usize * self.width + x as usize) * 4;
        let Some(pixel) = self.pixels.get_mut(at..at + 3) else {
            return;
        };
        for (old, new) in pixel.iter_mut().zip(color.iter().rev()) {
            *old = (f32::from(*old) + (f32::from(*new) - f32::from(*old)) * cover.min(1.0)) as u8;
        }
    }

    fn rectangle(&mut self, x: f32, y: f32, width: f32, height: f32, color: Color) {
        let scale = self.scale;
        let side = |at: f32| (at * scale).round() as i32;
        for row in side(y)..side(y + height) {
            for column in side(x)..side(x + width) {
                self.blend(column, row, color, 1.0);
            }
        }
    }

    fn frame(&mut self, x: f32, y: f32, width: f32, height: f32, color: Color) {
        self.rectangle(x, y, width, 1.0, color);
        self.rectangle(x, y + height - 1.0, width, 1.0, color);
        self.rectangle(x, y, 1.0, height, color);
        self.rectangle(x + width - 1.0, y, 1.0, height, color);
    }

    /// Returns where the text ends.
    fn text(
        &mut self,
        font: &FontRef,
        size: f32,
        x: f32,
        base: f32,
        color: Color,
        text: &str,
    ) -> f32 {
        let size = em(font, size * self.scale);
        let scaled = font.as_scaled(size);
        let mut pen = x * self.scale;
        for letter in text.chars() {
            let id = scaled.glyph_id(letter);
            let glyph = id.with_scale_and_position(size, point(pen, (base * self.scale).round()));
            if let Some(shape) = font.outline_glyph(glyph) {
                let corner = shape.px_bounds().min;
                shape.draw(|column, row, cover| {
                    let (x, y) = (
                        corner.x as i32 + column as i32,
                        corner.y as i32 + row as i32,
                    );
                    self.blend(x, y, color, cover);
                });
            }
            pen += scaled.h_advance(id);
        }
        pen / self.scale
    }

    /// Returns where the text starts.
    fn text_right(
        &mut self,
        font: &FontRef,
        size: f32,
        right: f32,
        base: f32,
        color: Color,
        text: &str,
    ) -> f32 {
        let start = right - measure(font, size, text);
        self.text(font, size, start, base, color, text);
        start
    }

    /// Shortened so that it ends before `end`.
    #[allow(clippy::too_many_arguments)]
    fn text_within(
        &mut self,
        font: &FontRef,
        size: f32,
        x: f32,
        base: f32,
        end: f32,
        color: Color,
        text: &str,
    ) -> f32 {
        if x + measure(font, size, text) <= end {
            return self.text(font, size, x, base, color, text);
        }
        let mut short = text.to_owned();
        while short.pop().is_some() {
            let shown = format!("{short}…");
            if x + measure(font, size, &shown) <= end {
                return self.text(font, size, x, base, color, &shown);
            }
        }
        x
    }
}

fn measure(font: &FontRef, size: f32, text: &str) -> f32 {
    let font = font.as_scaled(em(font, size));
    text.chars()
        .map(|letter| font.h_advance(font.glyph_id(letter)))
        .sum()
}

/// ab_glyph measures from ascender to descender, designers in em.
fn em(font: &FontRef, size: f32) -> PxScale {
    let height = font.height_unscaled() / font.units_per_em().unwrap_or(1000.0);
    PxScale::from(size * height)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(size(1.0), (WIDTH, HEIGHT));
        assert_eq!(size(2.0), (WIDTH * 2, HEIGHT * 2));
        assert_eq!(bytes(20 << 10), "20 KB");
        assert_eq!(bytes(512 << 20), "512 MB");
        assert_eq!(bytes(3 << 30), "3.0 GB");
        assert_eq!(bytes(1020 << 20), "1.0 GB");
    }
}
