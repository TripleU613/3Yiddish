//! A transparent letter field. Time drives light, not glyph replacement:
//! a letter stays in its cell while a crest travels through it.
use super::{Screen, clamp_u8, noise, outline, started, surface, theme_rgb};
use ratatui::{Frame, buffer::Buffer, layout::Rect, style::Color};
use std::time::Duration;

/// Freeze idle background rain after this much inactivity so an untouched terminal drops to 0% GPU.
pub(super) const IDLE: Duration = Duration::from_secs(45);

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

pub(super) fn enabled(s: &Screen) -> bool {
    !s.rain_off && !s.pair_view && !s.live.as_ref().is_some_and(|l| l.reader.is_some())
}

/// Whether rain should advance its animation frame right now.
/// When false (unfocused or idle past `IDLE`), the wallpaper stays drawn statically with zero redraws.
pub(super) fn animating(s: &Screen, idle: Duration, active: bool) -> bool {
    enabled(s) && !s.unfocused && (active || idle < IDLE)
}

pub(super) fn draw(f: &mut Frame, s: &Screen, area: Rect) {
    if area.is_empty() {
        return;
    }
    let (accent, warm) = theme_rgb();
    let Color::Rgb(r, g, b) = surface() else {
        return;
    };
    let field = Field::new([r, g, b], accent, warm);
    let quiet = s.play.view
        || s.palette.is_some()
        || s.share_card.is_some()
        || s.correction.is_some()
        || s.model_card.is_some()
        || s.chat_card
        || s.history.offset > 0;
    let t = s
        .rain_paused_at
        .unwrap_or_else(|| started().elapsed().as_secs_f32());
    field.paint(
        f.buffer_mut(),
        area,
        t,
        if super::recording(s) || super::live_active(s) {
            &s.levels
        } else {
            &[]
        },
        quiet,
        outline(),
    );
}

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
        // Invert the terminal surface tint for the dim end of each trail.
        let light = surface.iter().map(|&v| u16::from(v)).sum::<u16>() > 384;
        let base = surface.map(|v| {
            clamp_u8(if light {
                f32::from(v) / 0.9
            } else {
                (f32::from(v) - 22.95) / 0.91
            })
        });
        let contrast = if light { [0; 3] } else { [255; 3] };
        Self {
            base,
            ink: blend(accent, contrast, 0.12),
            tip: blend(accent, contrast, 0.52),
            warm: blend(warm, contrast, 0.2),
        }
    }
    fn tint(&self, strength: f32, glint: f32, pulse: f32) -> Color {
        let ink = blend(blend(self.ink, self.tip, glint), self.warm, pulse);
        let [r, g, b] = blend(self.base, ink, strength);
        Color::Rgb(r, g, b)
    }

    fn paint(
        &self,
        buf: &mut Buffer,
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
        for lane in 0..area.width.div_ceil(5) {
            let seed = noise(u64::from(lane), 131);
            let x = lane * 5 + u16::try_from(seed % 4).unwrap_or_default();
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
                    * ((if near { 0.265 } else { 0.125 })
                        + swell * 0.075
                        + crest * 0.23
                        + pulse * 0.20);
                if strength < 0.055 {
                    continue;
                }
                // Keep the symbol fixed for this entire pass, including the
                // moment when the head wraps at a period boundary.
                let pass = ((position - row + 1.) / period).floor().to_bits();
                let id = noise(seed ^ u64::from(y), u64::from(pass));
                let ch = LETTERS[usize::try_from(id % count).unwrap_or_default()];
                buf[(area.x + x, area.y + y)]
                    .set_char(ch)
                    .set_fg(self.tint(strength, crest, pulse));
            }
        }
        if !quiet && area.width >= 20 && area.height >= 7 {
            self.words(buf, area, t);
        }
    }

    fn words(&self, buf: &mut Buffer, area: Rect, t: f32) {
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
            let word_len = super::sat_u16(word.graphemes(true).count());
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
                    buf[(x, row)].set_char(glyph).set_fg(color);
                }
            }
            for (i, letter) in word.graphemes(true).enumerate() {
                let i = super::sat_u16(i);
                let age = phase - f32::from(i) * 0.115;
                let strength = smooth(age / 0.5) * smooth((3.6 - age) / 1.2);
                if strength < 0.10 {
                    continue;
                }
                let glint = (1. - (age - 0.52).abs() * 2.).max(0.);
                buf[(right - i, y)].set_symbol(letter).set_fg(self.tint(
                    strength * (0.48 + glint * 0.20),
                    0.4 + glint * 0.6,
                    glint * 0.28,
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(t: f32, levels: &[f32], quiet: bool) -> Buffer {
        let mut buf = Buffer::empty(Rect::new(0, 0, 112, 32));
        Field::new([29, 39, 52], [107, 224, 211], [255, 119, 143]).paint(
            &mut buf,
            Rect::new(1, 1, 110, 30),
            t,
            levels,
            quiet,
            false,
        );
        buf
    }

    #[test]
    fn transparent_bounded_and_reactive() {
        let frame = render(0., &[], false);
        assert_eq!(frame, render(0., &[], false));
        assert_ne!(frame, render(0.1, &[], false));
        assert_ne!(frame, render(0., &[0.16; 30], false));
        let count = |b: &Buffer| b.content.iter().filter(|c| c.symbol() != " ").count();
        assert!(count(&frame) > 40 && count(&frame) < 400);
        assert!(count(&render(0., &[], true)) < count(&frame));
        for (i, c) in frame.content.iter().enumerate() {
            assert_eq!(c.bg, Color::Reset);
            if i % 112 == 0 || i % 112 == 111 || i / 112 == 0 || i / 112 == 31 {
                assert_eq!(c.symbol(), " ");
            }
        }
        let mut s = Screen::default();
        assert!(enabled(&s));
        s.rain_off = true;
        assert!(!enabled(&s));
        s.rain_off = false;
        s.pair_view = true;
        assert!(!enabled(&s));
    }

    #[test]
    fn words_read_right_to_left_and_keep_their_marks() {
        let frame = render(0., &[], false);
        let text = frame
            .content
            .chunks(112)
            .map(|line| line.iter().rev().map(|c| c.symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(WORDS.iter().any(|word| text.contains(word)));
    }

    #[test]
    fn pauses_on_unfocus_and_idle() {
        let mut s = Screen::default();
        assert!(animating(&s, Duration::ZERO, false));
        assert!(animating(&s, IDLE - Duration::from_secs(1), false));
        // Idle past timeout pauses animation while keeping wallpaper enabled.
        assert!(enabled(&s));
        assert!(!animating(&s, IDLE, false));
        // Active recording/busy keeps animating while focused.
        assert!(animating(&s, IDLE + Duration::from_secs(60), true));
        // Losing focus immediately stops background rain redraws.
        s.unfocused = true;
        assert!(enabled(&s));
        assert!(!animating(&s, Duration::ZERO, false));
        assert!(!animating(&s, Duration::ZERO, true));
    }
}
