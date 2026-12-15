//! Slint drawing adapter for the TUI pixel art, rain field and thinking ribbon.
#[allow(dead_code)]
#[path = "../../src/art.rs"]
mod art;
use super::{AppWindow, DropCell};
use image::{Rgba, RgbaImage};
use slint::{
    Color, ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel,
};
use std::f32::consts::{PI, TAU};

fn rgb(c: Color) -> [u8; 3] {
    [c.red(), c.green(), c.blue()]
}
fn image(buf: RgbaImage) -> Image {
    Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
        buf.as_raw(),
        buf.width(),
        buf.height(),
    ))
}
pub fn bind(ui: &AppWindow) -> impl FnMut(&AppWindow) + use<> {
    ui.global::<super::Terminal>()
        .set_desktop(!cfg!(target_os = "android"));
    ui.global::<super::Terminal>()
        .set_chat_available(super::CHAT_AVAILABLE);
    // Cover Hebrew marks, Yiddish ligatures and presentation forms even in mixed LTR text.
    ui.global::<super::Terminal>()
        .on_has_hebrew(|text| three_yiddish_client::has_hebrew(text.as_str()));
    ui.global::<super::Terminal>()
        .on_artwork(|name, ink, fill| {
            image(match name.as_str() {
                "logo" => art::logo(rgb(ink), rgb(fill)),
                _ => art::button(88, 132, &name, rgb(ink), rgb(fill)),
            })
        });
    ui.global::<super::Terminal>()
        .set_pixel_icons(cfg!(terminal_response_icons));
    ui.global::<super::Terminal>()
        .on_response(|name, ink, fill, fallback| {
            #[cfg(terminal_response_icons)]
            {
                use art::Icon::*;
                let icon = match name.as_str() {
                    "Copy" => Copy,
                    "Check" => Check,
                    "Correct" => Edit,
                    "Replay" => Play,
                    "Pause" => Pause,
                    "Retry" => Retry,
                    "Export" => Export,
                    _ => return fallback,
                };
                image(icon.render(66, 66, rgb(ink), rgb(fill)))
            }
            #[cfg(not(terminal_response_icons))]
            {
                let _ = (name, ink, fill);
                fallback
            }
        });
    ui.global::<super::Terminal>()
        .on_wave(|levels, bars, step, ink, fill| {
            let peaks: Vec<u8> = levels.iter().map(|level| level as u8).collect();
            let (ink, fill) = (rgb(ink), rgb(fill));
            let faded =
                [0, 1, 2].map(|i| ((u16::from(fill[i]) * 3 + u16::from(ink[i]) * 2) / 5) as u8);
            image(art::wave(
                bars.clamp(1, 1024) as u32 * 5,
                44,
                &peaks,
                step as f32 / bars.max(1) as f32,
                (ink, faded, fill),
            ))
        });
    ui.on_ribbon(|frame, fill, ink, secondary| {
        image(Ribbon::new(frame as u32).image(240, 72, rgb(fill), rgb(ink), rgb(secondary)))
    });
    let mut levels = Vec::new();
    let mut atlas = Atlas::default();
    let model = std::rc::Rc::new(VecModel::<DropCell>::default());
    ui.set_drops(model.clone().into());
    let start = std::time::Instant::now();
    let mut cells = Vec::new();
    let mut last_frame = None;
    let mut t = 0.;
    // Reuse the existing 20 Hz meter tick. Wall time keeps the wave moving
    // at the same pace after a resize or a slow frame.
    move |u| {
        if !u.get_rain() || u.get_live() {
            last_frame = None;
            return;
        }
        let (cols, rows) = (u.get_columns(), u.get_rows());
        let phone = u.get_phone_layout();
        let quiet = u.get_messages().row_count() > 0
            || u.get_has_outgoing()
            || u.global::<super::Takes>().get_active();
        let (base, ink, warm) = (u.get_page_color(), u.get_ink_color(), u.get_warm_color());
        let scale = u.window().scale_factor().clamp(1., 4.);
        let frame = (cols, rows, phone, quiet, base, ink, warm, scale);
        // Dialogs freeze motion, but a theme change or resize still needs
        // one repaint with the new colors and glyph geometry.
        if !u.get_panel().is_empty() && last_frame.is_some() {
            if last_frame == Some(frame) {
                return;
            }
        } else {
            t = start.elapsed().as_secs_f32();
            if u.get_recording() {
                levels.push(u.get_level());
                if levels.len() > 26 {
                    levels.remove(0);
                }
            } else {
                levels.clear();
            }
        }
        last_frame = Some(frame);
        cells.clear();
        let area = Rect {
            x: 0,
            y: 0,
            width: cols.clamp(1, 480) as u16,
            height: rows.clamp(1, 160) as u16,
        };
        Field::new(rgb(base), rgb(ink), rgb(warm))
            .paint(&mut cells, area, t, &levels, quiet, phone);
        if atlas.scale != scale {
            atlas = Atlas {
                scale,
                ..Default::default()
            };
        }
        let count = cells.len();
        for (index, c) in cells.iter().enumerate() {
            let item = DropCell {
                col: c.col,
                row: c.row,
                tint: c.tint,
                glyph: atlas.glyph(c.glyph.text(&mut [0; 4])),
            };
            if index < model.row_count() {
                model.set_row_data(index, item);
            } else {
                model.push(item);
            }
        }
        while model.row_count() > count {
            model.remove(model.row_count() - 1);
        }
    }
}

// Only the static rain alphabet and word list enter this cache. Cache whole
// grapheme clusters so Yiddish marks retain their shaping and placement.
#[derive(Default)]
struct Atlas {
    scale: f32,
    images: std::collections::HashMap<String, Image>,
}
impl Atlas {
    fn glyph(&mut self, text: &str) -> Image {
        if let Some(img) = self.images.get(text) {
            return img.clone();
        }
        use swash::{
            FontRef,
            scale::{Render, ScaleContext, Source},
            shape::{Direction, ShapeContext},
            text::Script,
        };
        let font =
            FontRef::from_index(include_bytes!("../ui/fonts/Cousine-Regular.ttf"), 0).unwrap();
        let mut layout = ShapeContext::new();
        let mut shaper = layout
            .builder(font)
            .script(Script::Hebrew)
            .direction(Direction::RightToLeft)
            .size(17. * self.scale)
            .build();
        shaper.add_str(text);
        let mut ctx = ScaleContext::new();
        let mut scaler = ctx.builder(font).size(17. * self.scale).build();
        let mut canvas = RgbaImage::new(
            (11. * self.scale).round() as u32,
            (21. * self.scale).round() as u32,
        );
        let mut pen = 0.;
        shaper.shape_with(|cluster| {
            for g in cluster.glyphs {
                if let Some(mask) = Render::new(&[Source::Outline]).render(&mut scaler, g.id) {
                    let p = mask.placement;
                    let left = (pen + g.x).round() as i32 + p.left;
                    let top = (16. * self.scale - g.y).round() as i32 - p.top;
                    for y in 0..p.height {
                        for x in 0..p.width {
                            if let Some(pixel) = canvas.get_pixel_mut_checked(
                                (left + x as i32) as u32,
                                (top + y as i32) as u32,
                            ) {
                                let alpha = mask.data[(y * p.width + x) as usize];
                                *pixel = Rgba([255, 255, 255, pixel[3].max(alpha)]);
                            }
                        }
                    }
                }
                pen += g.advance;
            }
        });
        let img = image(canvas);
        self.images.insert(text.to_owned(), img.clone());
        img
    }
}

#[derive(Clone, Copy)]
struct Rect {
    x: u16,
    y: u16,
    width: u16,
    height: u16,
}
impl Rect {
    fn bottom(self) -> u16 {
        self.height
    }
}
fn clamp_u8(x: f32) -> u8 {
    x.round().clamp(0., 255.) as u8
}
enum Symbol {
    Letter(char),
    Cluster(&'static str),
}
impl Symbol {
    fn text<'a>(&self, buf: &'a mut [u8; 4]) -> &'a str {
        match self {
            Self::Letter(c) => c.encode_utf8(buf),
            Self::Cluster(s) => s,
        }
    }
}
struct Cell {
    col: i32,
    row: i32,
    glyph: Symbol,
    tint: Color,
}
fn cell(x: u16, y: u16, glyph: Symbol, tint: Color) -> Cell {
    Cell {
        col: x.into(),
        row: y.into(),
        glyph,
        tint,
    }
}
fn put_cell(buf: &mut Vec<Cell>, next: Cell) {
    if let Some(existing) = buf
        .iter_mut()
        .find(|c| c.col == next.col && c.row == next.row)
    {
        *existing = next;
    } else {
        buf.push(next);
    }
}
pub(super) fn noise(a: u64, b: u64) -> u64 {
    let mut x = a.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ b.wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    x ^= x >> 31;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^ (x >> 29)
}

const FRAMES: u32 = 60;
struct Ribbon {
    phase: f32,
    star: f32,
    crest: f32,
}

impl Ribbon {
    fn new(index: u32) -> Self {
        let phase = TAU * (index % FRAMES) as f32 / FRAMES as f32;
        Self {
            phase,
            star: 0.5 - 0.36 * phase.cos(),
            crest: 0.5 + 0.34 * phase.cos(),
        }
    }

    // Normalized height, tapered towards the two ends of the capsule.
    fn wave(&self, x: f32, offset: f32) -> f32 {
        let p = self.phase;
        let envelope = (PI * x).sin() * (0.17 + 0.055 * (TAU * x - p).cos());
        envelope
            * ((TAU * 1.65 * x - 2. * p + offset).sin() + 0.32 * (TAU * 2.8 * x + p + offset).sin())
    }

    fn image(
        &self,
        width: u32,
        height: u32,
        fill: [u8; 3],
        accent: [u8; 3],
        secondary: [u8; 3],
    ) -> RgbaImage {
        let (w, h) = (width as f32, height as f32);
        let mut image = RgbaImage::new(width, height);
        let size = h * 0.67;
        let span = (w - size).max(1.);
        let pulse = 0.5 + 0.5 * (self.phase * 3.).cos();
        let star_y = self.wave(self.star, 0.);
        let crest_y = self.wave(self.crest, PI);
        for col in 0..width {
            let px = col as f32 + 0.5;
            let x = ((px - size * 0.5) / span).clamp(0., 1.);
            let fade = (PI * x).sin().max(0.).sqrt();
            let waves = [self.wave(x, 0.), self.wave(x, PI), self.wave(x, 1.7) * 0.6];
            let sx = (px - size * 0.5 - self.star * span) / size;
            let cx = (px - size * 0.5 - self.crest * span) / size;
            let edge_x = (size * 0.5 - px.min(w - px)).max(0.);
            for row in 0..height {
                let py = row as f32 + 0.5 - h * 0.5;
                let edge = size * 0.5 - edge_x.hypot(py);
                if edge <= -0.5 {
                    continue;
                }
                let y = py / size;
                let sy = y - star_y;
                let cy = y - crest_y;
                let glow = |d: f32| 1. / (1. + d * d);
                let strand = |v: f32| {
                    let d = (y - v).abs() * size;
                    (1.25 - d).clamp(0., 1.) + 0.28 * glow(d / 2.5)
                };
                let light = glow(sx.hypot(sy) * 5.);
                let ember = glow(cx.hypot(cy) * 7.);
                let teal =
                    fade * (0.79 * strand(waves[0]) + 0.29 * strand(waves[2])) + 0.38 * light;
                let return_wave = fade * 0.61 * strand(waves[1]) + 0.43 * ember;
                // Concave four-point glint and a smaller bead on the return wave.
                let sparkle = (sx.abs().sqrt() + sy.abs().sqrt()).powi(2);
                let highlight = ((0.19 + 0.085 * pulse - sparkle) * size * 0.65 + 0.5)
                    .clamp(0., 1.)
                    + ((0.058 - cx.hypot(cy)) * size + 0.5).clamp(0., 1.);
                let channel = |i: usize| {
                    let base = f32::from(fill[i]);
                    let a = f32::from(accent[i]);
                    let b = f32::from(secondary[i]);
                    clamp_u8(
                        base + (a - base) * teal
                            + (b - base) * return_wave
                            + highlight * 165.,
                    )
                };
                image.put_pixel(
                    col,
                    row,
                    Rgba([
                        channel(0),
                        channel(1),
                        channel(2),
                        clamp_u8(255. * (edge + 0.5)),
                    ]),
                );
            }
        }
        image
    }
}

const LETTERS: [char; 22] = [
    'א', 'ב', 'ג', 'ד', 'ה', 'ח', 'ט', 'כ', 'ל', 'מ', 'נ', 'ס', 'ע', 'פ', 'צ', 'ק', 'ר', 'ש', 'ת',
    'ו', 'ז', 'י',
];
// Store logical text. The terminal receives individual cells from right to left.
const WORDS: [&str; 12] = [
    "ווערטער",
    "ליכט",
    "שטימע",
    "קלאַנג",
    "חלום",
    "שפּראַך",
    "אותיות",
    "האַרץ",
    "ניגון",
    "רעדן",
    "שרייבן",
    "צוהערן",
];

fn blend(a: [u8; 3], b: [u8; 3], mix: f32) -> [u8; 3] {
    std::array::from_fn(|i| clamp_u8(f32::from(a[i]) * (1. - mix) + f32::from(b[i]) * mix))
}

fn smooth(x: f32) -> f32 {
    let x = x.clamp(0., 1.);
    x * x * (3. - 2. * x)
}

struct Field {
    base: [u8; 3],
    ink: [u8; 3],
    tip: [u8; 3],
    warm: [u8; 3],
}
impl Field {
    fn new(surface: [u8; 3], accent: [u8; 3], warm: [u8; 3]) -> Self {
        // Slint paints directly on the page without a terminal surface tint.
        let light = surface.iter().map(|&v| u16::from(v)).sum::<u16>() > 384;
        let contrast = if light { [0; 3] } else { [255; 3] };
        Self {
            base: surface,
            ink: blend(accent, contrast, 0.12),
            tip: blend(accent, contrast, 0.52),
            warm: blend(warm, contrast, 0.2),
        }
    }
    fn tint(&self, strength: f32, glint: f32, pulse: f32) -> Color {
        let ink = blend(blend(self.ink, self.tip, glint), self.warm, pulse);
        let [r, g, b] = blend(self.base, ink, strength);
        Color::from_rgb_u8(r, g, b)
    }

    fn paint(
        &self,
        buf: &mut Vec<Cell>,
        area: Rect,
        t: f32,
        levels: &[f32],
        quiet: bool,
        phone: bool,
    ) {
        let height = f32::from(area.height);
        let width = f32::from(area.width);
        let gain = if quiet { 0.44 } else { 1. };
        // Each group owns a lane with a one-cell gutter. Independent phases and
        // periods keep the distribution even on both narrow and ultrawide panes.
        let step: u16 = if area.width < 48 { 4 } else { 5 };
        for lane in 0..area.width.div_ceil(step) {
            let seed = noise(u64::from(lane), 131);
            let x = lane * step + u16::try_from(seed % u64::from(step - 1)).unwrap_or_default();
            if x >= area.width {
                continue;
            }
            let near = lane % 3 == 1;
            let speed = if near { 3.2 } else { 1.25 } + ((seed >> 8) % 100) as f32 * 0.014;
            let tail = if near { 7. } else { 4. } + ((seed >> 16) % 4) as f32;
            let period = tail + 10. + ((seed >> 24) % 12) as f32;
            let position = t * speed + ((seed >> 32) % 1000) as f32 * period / 1000.;
            let head = position % period;
            let phase = f32::from(x) / width;
            // A slow diagonal swell crosses the screen from the reading edge.
            let swell = (t * 0.84 + phase * 7.5).sin() * 0.5 + 0.5;
            // Samples arrive at 20 Hz. The recent envelope moves left from the mic.
            let delay = usize::from(area.width - 1 - x) * 22 / usize::from(area.width);
            let pulse = if levels.is_empty() {
                0.
            } else {
                let end = levels.len().saturating_sub(delay);
                let peak = levels[end.saturating_sub(4)..end]
                    .iter()
                    .copied()
                    .fold(0., f32::max);
                (peak * 4.).sqrt().min(1.)
            };
            let count = if phone { 19 } else { 22 };
            for y in 0..area.height {
                let row = f32::from(y);
                let age = (head - row + 1.).rem_euclid(period) - 1.;
                if age >= tail {
                    continue;
                }
                let crest = (1. - age.abs() * 0.8).max(0.);
                let fade = smooth(age + 1.) * smooth(1. - age.max(0.) / tail);
                let edge = ((row + 1.).min(height - row) * 0.36).min(1.);
                let strength = gain
                    * edge
                    * fade
                    * ((if near { 0.32 } else { 0.15 })
                        + swell * 0.08
                        + crest * 0.28
                        + pulse * 0.22);
                if strength < 0.055 {
                    continue;
                }
                // Keep the symbol fixed for this entire pass, including the
                // moment when the head wraps at a period boundary.
                let pass = ((position - row + 1.) / period).floor().to_bits();
                let id = noise(seed ^ u64::from(y), u64::from(pass));
                let ch = LETTERS[usize::try_from(id % count).unwrap_or_default()];
                buf.push(cell(
                    x,
                    y,
                    Symbol::Letter(ch),
                    self.tint(strength, crest, pulse),
                ));
            }
        }
        if !quiet && area.width >= 20 && area.height >= 7 {
            self.words(buf, area, t);
        }
    }

    fn words(&self, buf: &mut Vec<Cell>, area: Rect, t: f32) {
        use unicode_segmentation::UnicodeSegmentation;
        // A passing wave gathers a handful of letters into a word, then releases
        // them back into the rain. Stagger across panes wider than 120 columns.
        let lanes = (area.width / 64).clamp(1, 3);
        let span = area.width / lanes;
        let reach = (span / 2).clamp(10, 32);
        let reach_f = f32::from(reach);
        for lane in 0..lanes {
            let time = t + 1.6 + f32::from(lane) * 2.15;
            let phase = time % 6.4;
            if phase > 4.6 {
                continue;
            }
            let seed = noise(
                u64::from((time / 6.4).floor().to_bits()),
                u64::from(lane) + 37,
            );
            let word = WORDS[usize::try_from(seed % WORDS.len() as u64).unwrap_or_default()];
            let word_len = word.graphemes(true).count() as u16;
            let min_right = word_len + 2;
            let max_right = span.saturating_sub(3).max(min_right);
            let right = area.x
                + lane * span
                + min_right
                + u16::try_from((seed >> 10) % u64::from(max_right - min_right + 1))
                    .unwrap_or_default();
            let y = area.y
                + 2
                + u16::try_from((seed >> 22) % u64::from(area.height - 4)).unwrap_or_default();
            let left = right + 1 - word_len;
            let start = area.x + lane * span;
            let amplitude = (f32::from(area.height) * 0.13).min(3.5);
            // The two wings of the wave use the same advancing phase. Cross-fade
            // across adjacent rows so a slow wave never snaps by a full cell.
            for x in start..start + span {
                let distance = x.abs_diff(x.clamp(left, right));
                if !(2..=reach).contains(&distance) {
                    continue;
                }
                let d = f32::from(distance);
                let side = if x < left { -1. } else { 1. };
                let travel = phase + side * d * 0.046;
                let glow = smooth(phase / 0.6)
                    * smooth((4.6 - phase) / 0.8)
                    * smooth((travel + 0.2) / 1.2)
                    * smooth((4.5 - travel) / 1.7)
                    * smooth((reach_f - d) / (reach_f * 0.72));
                if glow < 0.08 {
                    continue;
                }
                let angle = side * d * 0.39 + phase * 2.35;
                let wave = angle.sin() * 0.76 + (angle * 1.9 + phase).sin() * 0.24;
                let center = f32::from(y) + wave * amplitude * smooth(d / 9.);
                let grain = noise(seed, u64::from(x));
                let letter = LETTERS[usize::try_from(grain % 22).unwrap_or_default()];
                let crest = (travel * 3.4).cos() * 0.5 + 0.5;
                for row in
                    y.saturating_sub(5).max(area.y)..=y.saturating_add(5).min(area.bottom() - 1)
                {
                    let delta = (f32::from(row) - center).abs();
                    let intensity = glow * smooth(1. - delta / 1.42);
                    if intensity < 0.17 {
                        continue;
                    }
                    let glyph = if distance.is_multiple_of(4) {
                        letter
                    } else if intensity > 0.68 {
                        '•'
                    } else {
                        '·'
                    };
                    let color = self.tint(intensity * (0.24 + 0.23 * crest), crest, 0.36 * crest);
                    put_cell(buf, cell(x, row, Symbol::Letter(glyph), color));
                }
            }
            for (i, letter) in word.graphemes(true).enumerate() {
                let i = i as u16;
                let age = phase - f32::from(i) * 0.115;
                let strength = smooth(age / 0.5) * smooth((3.6 - age) / 1.2);
                if strength < 0.10 {
                    continue;
                }
                let glint = (1. - (age - 0.52).abs() * 2.).max(0.);
                put_cell(
                    buf,
                    cell(
                        right - i,
                        y,
                        Symbol::Cluster(letter),
                        self.tint(
                            strength * (0.48 + glint * 0.20),
                            0.4 + glint * 0.6,
                            glint * 0.28,
                        ),
                    ),
                );
            }
        }
    }
}

/// Match tui/voice.rs. Use the real 20 Hz input envelope and retain elapsed
/// time across live chunk boundaries. Dots use Slint primitives on Android,
/// where the default typeface may lack Braille glyphs.
#[derive(Default)]
pub struct Meter {
    start: Option<std::time::Instant>,
    recent: std::collections::VecDeque<f32>,
}
impl Meter {
    pub fn update(&mut self, ui: &AppWindow, start: std::time::Instant, level: f32) {
        if self.start != Some(start) {
            self.start = Some(start);
            self.recent.clear();
        }
        self.recent.push_back(level);
        if self.recent.len() > 480 {
            self.recent.pop_front();
        }
        let seconds = start.elapsed().as_secs();
        let prefix = if ui.get_live() { "" } else { "● " };
        ui.set_clock(format!("{prefix}{}:{:02}", seconds / 60, seconds % 60).into());
        let values = self
            .recent
            .iter()
            .enumerate()
            .map(|(i, &v)| {
                let sample = |j| self.recent.get(j).copied().unwrap_or_default();
                let peak = v
                    .max(sample(i.wrapping_sub(1)) * 0.36)
                    .max(sample(i + 1) * 0.36);
                ((peak.clamp(0., 1.) * 4.).sqrt().min(1.) * 7.).round() as i32
            })
            .collect::<Vec<_>>();
        ui.set_levels(ModelRc::new(VecModel::from(values)));
    }
}

#[test]
fn rain_preserves_yiddish_marks_at_desktop_and_phone_scales() {
    for scale in [1., 2.625] {
        let mut atlas = Atlas {
            scale,
            ..Default::default()
        };
        let plain = atlas.glyph("א").to_rgba8().unwrap();
        let vowel = atlas.glyph("אַ").to_rgba8().unwrap();
        let count =
            |buf: &SharedPixelBuffer<Rgba8Pixel>| buf.as_slice().iter().filter(|p| p.a > 0).count();
        assert!(count(&plain) > 0 && count(&vowel) > count(&plain));
        assert_eq!(
            vowel.as_slice(),
            atlas.glyph("אַ").to_rgba8().unwrap().as_slice()
        );
        assert_eq!(atlas.images.len(), 2);
        let field = Field::new([14, 16, 24], [126, 166, 255], [250, 120, 151]);
        for (width, height, phone) in [(80, 24, false), (35, 30, true), (20, 10, true)] {
            let mut cells = Vec::new();
            field.paint(
                &mut cells,
                Rect {
                    x: 0,
                    y: 0,
                    width,
                    height,
                },
                1.5,
                &[],
                false,
                phone,
            );
            let mut seen = std::collections::HashSet::new();
            assert!(cells.iter().all(|c| seen.insert((c.col, c.row))));
            assert!(cells.iter().any(|c| matches!(c.glyph, Symbol::Cluster(_))));
        }
    }
}

/// Reveal only newly arrived graphemes over a few redraws. The final answer
/// replaces this view immediately and is always stored in full.
#[derive(Default)]
pub(super) struct Preview {
    text: String,
    first: usize,
    since: Option<std::time::Instant>,
}
impl Preview {
    pub fn push(&mut self, text: String) {
        let shown = self.visible();
        self.first = if text.starts_with(shown) {
            shown.len()
        } else {
            0
        };
        self.text = text;
        self.since = Some(std::time::Instant::now());
    }
    pub fn visible(&self) -> &str {
        use unicode_segmentation::UnicodeSegmentation;
        let Some(start) = self.since else {
            return &self.text;
        };
        let step = start.elapsed().as_millis() / 50 + 1;
        if step >= 4 {
            return &self.text;
        }
        let added = &self.text[self.first..];
        let count = added.graphemes(true).count();
        let shown = (count * usize::try_from(step).unwrap_or(4)).div_ceil(4);
        let end = added
            .grapheme_indices(true)
            .nth(shown)
            .map_or(self.text.len(), |(i, _)| self.first + i);
        &self.text[..end]
    }
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}
