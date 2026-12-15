//! Live Reader is a view of the current ASR hypothesis. Only the normal live
//! session owns the recorder, transcription jobs and saved transcript.
use super::{
    Click, Event, Hit, MouseButton, MouseEventKind, Screen, THEME_ACCENT, sat_u16, visual,
};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    widgets::{Clear, Paragraph},
};
use std::{
    cell::RefCell,
    sync::OnceLock,
    time::{Duration, Instant},
};

mod night;

const HOLD: Duration = Duration::from_millis(620);
struct Flight {
    start: Instant,
    duration: Duration,
    incoming: bool,
}

impl Flight {
    fn progress(&self, now: Instant) -> f32 {
        let t =
            (now.duration_since(self.start).as_secs_f32() / self.duration.as_secs_f32()).min(1.);
        t * t * (3. - 2. * t)
    }
}

#[derive(Default)]
pub(super) struct Hold(Option<(Instant, Rect)>);
impl Hold {
    pub fn ready(&mut self, now: Instant) -> bool {
        if self
            .0
            .is_some_and(|(start, _)| now.duration_since(start) >= HOLD)
        {
            self.0 = None;
            return true;
        }
        false
    }

    pub fn handle(
        &mut self,
        input: &Event,
        hits: &[Hit],
        now: Instant,
        state: &mut Screen,
        demo: bool,
    ) -> bool {
        let Event::Mouse(mouse) = input else {
            self.0 = None;
            return false;
        };
        if state.palette.is_some() || state.correction.is_some() {
            self.0 = None;
            return false;
        }
        let pos = (mouse.column, mouse.row).into();
        if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
            self.0 = hits
                .iter()
                .find(|h| h.action == Click::Live && h.area.contains(pos))
                .map(|hit| (now, hit.area));
            if self.0.is_some() {
                state.focus = None;
                state.hover = None;
                return true;
            }
        }
        if let Some((start, area)) = self.0 {
            if !area.contains(pos) {
                self.0 = None;
            } else if mouse.kind == MouseEventKind::Up(MouseButton::Left) {
                self.0 = None;
                if now.duration_since(start) >= HOLD {
                    toggle(state, demo)
                } else {
                    super::toggle_live(state, demo)
                }
                return true;
            }
        }
        false
    }
}

pub(super) fn toggle(state: &mut Screen, demo: bool) {
    if state.live.is_none() {
        super::start_live(state, demo);
    }
    if let Some(live) = state.live.as_mut() {
        if live.reader.take().is_none() {
            live.reader = Some(Reader::new(&live.display_text(), Instant::now()));
        }
        state.history.offset = 0;
        state.hover = None;
        state.focus = None;
    }
}

// Keep the unfinished line in logical order. Appending speech only reflows
// this line, so earlier RTL lines stay stable while the reader scrolls.
#[derive(Default)]
struct Paper {
    width: usize,
    count: usize,
    last: String,
    lines: Vec<String>,
    first: Option<usize>,
    rows: usize,
    rule_start: Option<Instant>,
}

impl Paper {
    fn layout(&mut self, words: &[String], width: usize, rows: usize) {
        self.rows = rows;
        if self.width != width || self.count > words.len() {
            self.lines.clear();
            self.last.clear();
            self.count = 0;
            self.width = width;
        }
        if self.count < words.len() {
            self.lines.pop();
            if !self.last.is_empty() {
                self.last.push(' ');
            }
            self.last.push_str(&words[self.count..].join(" "));
            let opts =
                textwrap::Options::new(width).wrap_algorithm(textwrap::WrapAlgorithm::FirstFit);
            let wrapped = textwrap::wrap(&self.last, opts);
            for line in &wrapped {
                self.lines.push(visual(line, width));
            }
            self.last = wrapped.last().map(|s| s.to_string()).unwrap_or_default();
            self.count = words.len();
        }
        if self.first.is_some_and(|i| i >= self.latest()) {
            self.first = None;
        }
    }

    fn latest(&self) -> usize {
        self.lines.len().saturating_sub(self.rows)
    }

    fn scroll(&mut self, up: bool, step: usize) {
        let at = self.first.unwrap_or_else(|| self.latest());
        let next = if up {
            at.saturating_sub(step)
        } else {
            at.saturating_add(step)
        };
        self.first = (next < self.latest()).then_some(next);
    }
}

pub(super) struct Reader {
    night: RefCell<night::Night>,
    paper: RefCell<Paper>,
    text: String,
    words: Vec<String>,
    settled: usize,
    shown: usize,
    since: Instant,
    flight: Option<Flight>,
    // Alternating caches keep both words shaped throughout a handoff.
    slots: [RefCell<Phrase>; 2],
}

impl Reader {
    fn new(text: &str, now: Instant) -> Self {
        let mut reader = Self {
            night: RefCell::default(),
            paper: RefCell::default(),
            text: String::new(),
            words: vec![],
            settled: 0,
            shown: 0,
            since: now,
            flight: None,
            slots: Default::default(),
        };
        reader.update(text, now);
        reader
    }

    pub fn update(&mut self, text: &str, now: Instant) {
        if text != self.text {
            // Reconcile revised previews in place, including a shortened final.
            let words: Vec<_> = super::clean(text)
                .split_whitespace()
                .map(str::to_owned)
                .collect();
            let common = words
                .iter()
                .zip(&self.words)
                .take_while(|(a, b)| a == b)
                .count();
            let paper = self.paper.get_mut();
            if common < paper.count {
                paper.width = 0;
            }
            if common < self.shown {
                self.shown = common;
                self.settled = self.settled.min(common);
                self.flight = None;
            }
            self.words = words;
            text.clone_into(&mut self.text);
            if self.shown == self.words.len() && self.flight.as_ref().is_some_and(|f| f.incoming) {
                self.flight = None;
            }
        }
        self.advance(now);
    }

    // [0, settled) is on paper. At most one word holds center stage.
    // A delayed frame can extend a beat but must never skip a word.
    pub fn advance(&mut self, now: Instant) {
        if let Some(flight) = &self.flight {
            if now.duration_since(flight.start) < flight.duration {
                return;
            }
            self.settled = self.shown;
            if flight.incoming && self.shown < self.words.len() {
                self.shown += 1;
            }
            self.since = now;
            self.flight = None;
            return;
        }
        let pending = self.words.len() - self.shown;
        let (hold, travel) = match pending {
            0 => (1150, 285),
            1..=3 => (260, 210),
            4..=10 => (190, 165),
            _ => (145, 130),
        };
        if self.shown == self.settled {
            if pending == 0 {
                return;
            }
        } else {
            let current = &self.words[self.settled];
            let pause = if current.ends_with(['.', '!', '?', '׃']) {
                90
            } else {
                0
            };
            let extra = current.chars().count().saturating_sub(6).min(8) as u64 * 12;
            if now.duration_since(self.since) < Duration::from_millis(hold + extra + pause) {
                return;
            }
        }
        self.flight = Some(Flight {
            start: now,
            duration: Duration::from_millis(travel),
            incoming: pending > 0,
        });
    }

    pub fn moving(&self) -> bool {
        self.flight.is_some()
            || self
                .paper
                .borrow()
                .rule_start
                .is_some_and(|t| t.elapsed().as_millis() < 260)
    }

    pub fn scroll(&mut self, up: bool) {
        self.paper.get_mut().scroll(up, 2);
    }

    pub fn navigate(&mut self, key: super::KeyCode) -> bool {
        use super::KeyCode::*;
        let paper = self.paper.get_mut();
        let step = match key {
            Home | End => usize::MAX,
            PageUp | PageDown => paper.rows.saturating_sub(1).max(1),
            Up | Down => 1,
            _ => return false,
        };
        paper.scroll(matches!(key, Home | PageUp | Up), step);
        true
    }

    pub fn draw(&self, frame: &mut Frame, area: Rect, landscape: bool) {
        self.draw_at(frame, area, landscape, Instant::now());
    }

    fn draw_at(&self, frame: &mut Frame, area: Rect, landscape: bool, now: Instant) {
        if area.is_empty() {
            return;
        }
        frame.render_widget(Clear, area);
        if area.width < 7 {
            return;
        }
        let width = area.width;
        let x = area.x;
        let spacing = if area.height >= 14 { 2 } else { 1 };
        let rows = (area.height / (2 * spacing)).max(1);
        let top = area.y + rows * spacing;
        let paper_width = usize::from(width.saturating_sub(2));
        let progress = self.flight.as_ref().map_or(0., |f| f.progress(now));
        let count = self.settled;
        let mut paper = self.paper.borrow_mut();
        let previous_rows = paper.lines.len();
        paper.layout(&self.words[..count], paper_width, usize::from(rows));
        if paper.lines.len() != previous_rows {
            paper.rule_start =
                (now.duration_since(self.since) < Duration::from_millis(260)).then_some(self.since);
        }
        let first = paper.first.unwrap_or_else(|| paper.latest());
        let mut lines = paper.lines[first..].iter().take(usize::from(rows)).rev();
        if landscape {
            let mut free = vec![width; usize::from(area.height)];
            for (n, line) in lines.clone().enumerate() {
                let row = usize::from(top - area.y) - usize::from(spacing) * (n + 1);
                let ink = sat_u16(unicode_width::UnicodeWidthStr::width(line.as_str()));
                free[row] = width.saturating_sub(ink.saturating_add(4));
                if spacing == 2 {
                    free[row + 1] = 0;
                }
            }
            self.night.borrow_mut().paint(frame, area, top, &free);
        }
        for n in 0..rows {
            let y = top - spacing * (n + 1);
            let line = lines.next().map_or("", String::as_str);
            let ink = sat_u16(unicode_width::UnicodeWidthStr::width(line)).min(width - 2);
            if ink == 0 {
                continue;
            }
            frame.render_widget(
                Paragraph::new(line).right_aligned(),
                Rect::new(x + 1, y, width - 2, 1),
            );
            if spacing == 2 {
                let grow = if n != 0 || paper.first.is_some() {
                    1.
                } else {
                    paper.rule_start.map_or(1., |at| {
                        (now.duration_since(at).as_secs_f32() / 0.26).min(1.)
                    })
                };
                let len = extent(width, 1. - (1. - grow).powi(3));
                if len > 0 {
                    frame.render_widget(
                        Paragraph::new("─".repeat(usize::from(len))).style(
                            Style::default()
                                .fg(THEME_ACCENT)
                                .add_modifier(Modifier::DIM),
                        ),
                        Rect::new(area.right() - len, y + 1, len, 1),
                    );
                }
            }
        }
        let stage = Rect::new(area.x, top, area.width, area.bottom().saturating_sub(top));
        if stage.is_empty() {
            return;
        }
        if self.words.is_empty() {
            frame.render_widget(
                Paragraph::new("Listening…")
                    .centered()
                    .style(Style::default().fg(THEME_ACCENT)),
                Rect::new(stage.x, top + stage.height / 2, stage.width, 1),
            );
            return;
        }
        // Share a moving boundary. Even two long words never overlap or
        // squeeze one another during their full-size reading interval.
        let split = extent(stage.width, 1. - progress);
        let dots = super::outline() || stage.height < 7 || stage.width < 60;
        if self.settled < self.shown {
            let left = Rect::new(stage.x, stage.y, split, stage.height);
            self.paint_word(frame, self.settled, left, progress, dots);
        }
        if self.flight.as_ref().is_some_and(|f| f.incoming) {
            let right = Rect::new(stage.x + split, stage.y, stage.width - split, stage.height);
            self.paint_word(frame, self.shown, right, 1. - progress, dots);
        }
    }

    fn paint_word(&self, frame: &mut Frame, index: usize, stage: Rect, progress: f32, dots: bool) {
        if stage.width < 5 {
            return;
        }
        // Incoming words travel horizontally. Only the departing word rises.
        let lift = if index == self.shown { 0. } else { progress };
        let text = self.words[index].as_str();
        let mut phrase = self.slots[index % 2].borrow_mut();
        if phrase.text != text {
            phrase.shaped = shape(text);
            text.clone_into(&mut phrase.text);
            phrase.mask = None;
        }
        if !phrase.mask.as_ref().is_some_and(|m| {
            m.text == text && m.area == stage && m.progress == progress && m.dots == dots
        }) {
            phrase.mask = phrase
                .shaped
                .as_ref()
                .and_then(|shaped| raster(stage, text, progress, dots, shaped));
        }
        if let Some(mask) = phrase.mask.as_ref() {
            mask.paint(frame, lift);
        } else {
            let inner = usize::from(stage.width - 2);
            if progress > 0. && unicode_width::UnicodeWidthStr::width(text) > inner {
                return;
            }
            let v = visual(text, inner);
            let h = sat_u16(v.lines().count()).min(stage.height);
            let w = sat_u16(
                v.lines()
                    .map(unicode_width::UnicodeWidthStr::width)
                    .max()
                    .unwrap_or(1),
            )
            .min(stage.width);
            let (left, y) = position(stage, w, h, lift);
            clear_ink(frame, stage, Rect::new(left, y, w, h));
            frame.render_widget(
                Paragraph::new(v).centered().style(
                    Style::default()
                        .fg(THEME_ACCENT)
                        .add_modifier(Modifier::BOLD),
                ),
                Rect::new(left, y, w, h),
            );
        }
    }
}

// Clear the counters and gaps inside moving letters, with a small margin.
fn clear_ink(frame: &mut Frame, stage: Rect, rect: Rect) {
    let left = rect.x.saturating_sub(2).max(stage.x);
    let top = rect.y.saturating_sub(1).max(stage.y);
    let right = rect.right().saturating_add(2).min(stage.right());
    let bottom = rect.bottom().saturating_add(1).min(stage.bottom());
    frame.render_widget(Clear, Rect::new(left, top, right - left, bottom - top));
}

struct Mask {
    area: Rect,
    text: String,
    progress: f32,
    dots: bool,
    dense: bool,
    width: usize,
    tiles: Vec<(u8, bool)>,
}

/// A visible fraction cannot extend past the last available cell.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped fraction of a u16, rounded to the nearest terminal cell"
)]
fn extent(cells: u16, fraction: f32) -> u16 {
    (f32::from(cells) * fraction.clamp(0., 1.)).round() as u16
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "interpolation stays inside the stage"
)]
fn position(area: Rect, w: u16, h: u16, progress: f32) -> (u16, u16) {
    let x = area.x + (area.width - w) / 2;
    let y = area.y + (f32::from(area.height - h) * 0.5 * (1. - progress)).round() as u16;
    (x, y)
}

const FONT: &[u8] = include_bytes!("../../assets/reader/LiberationSans-Bold.ttf");
#[derive(Default)]
struct Phrase {
    mask: Option<Mask>,
    text: String,
    shaped: Option<(Vec<Glyph>, f32)>,
}

struct Glyph {
    id: u16,
    x: f32,
    y: f32,
    accent: bool,
}

/// Shape directional runs before rasterizing, so Hebrew marks stay attached
/// to the right letter and numbers keep their original order.
fn shape(text: &str) -> Option<(Vec<Glyph>, f32)> {
    let face = rustybuzz::Face::from_slice(FONT, 0)?;
    let unit = face.units_per_em() as f32;
    let bidi = unicode_bidi::BidiInfo::new(text, None);
    let para = bidi.paragraphs.first()?;
    let (levels, runs) = bidi.visual_runs(para, para.range.clone());
    let last = text.rfind(' ').map_or(0, |i| i + 1);
    let mut pen = 0.;
    let mut result = Vec::new();
    for run in runs {
        let mut buf = rustybuzz::UnicodeBuffer::new();
        buf.push_str(&text[run.clone()]);
        buf.set_direction(if levels[run.start].is_rtl() {
            rustybuzz::Direction::RightToLeft
        } else {
            rustybuzz::Direction::LeftToRight
        });
        buf.guess_segment_properties();
        let glyphs = rustybuzz::shape(&face, &[], buf);
        for (info, pos) in glyphs.glyph_infos().iter().zip(glyphs.glyph_positions()) {
            if info.glyph_id == 0 {
                return None;
            }
            result.push(Glyph {
                id: u16::try_from(info.glyph_id).ok()?,
                x: pen + pos.x_offset as f32 / unit,
                y: pos.y_offset as f32 / unit,
                accent: run.start + info.cluster as usize >= last,
            });
            pen += pos.x_advance as f32 / unit;
        }
    }
    Some((result, pen))
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "pixel coordinates are bounded by the terminal rectangle"
)]
fn raster(
    area: Rect,
    text: &str,
    progress: f32,
    dots: bool,
    shaped: &(Vec<Glyph>, f32),
) -> Option<Mask> {
    static FONT_CACHE: OnceLock<fontdue::Font> = OnceLock::new();
    let (glyphs, em) = shaped;
    let font = FONT_CACHE.get_or_init(|| {
        fontdue::Font::from_bytes(FONT, fontdue::FontSettings::default())
            .expect("embedded reader font")
    });

    let max_px = (f32::from(area.width - 4) / (em + 0.2))
        .min(f32::from(area.height) * 1.78)
        .min(48.);
    // A narrow lane still has four vertical pixels per cell in braille.
    let height = max_px * (1. - progress) + 3. * progress;
    let dense = dots || height < 8.;
    let density = if dense { 2 } else { 1 };
    let size = height * density as f32;
    if size < 7. || progress > 0.85 {
        return None;
    }
    let mut masks = Vec::new();
    let (mut left, mut right, mut upper, mut lower) = (i32::MAX, i32::MIN, i32::MAX, i32::MIN);
    for glyph in glyphs {
        let (m, alpha) = font.rasterize_indexed(glyph.id, size);
        if m.width == 0 || m.height == 0 {
            continue;
        }
        let x = (glyph.x * size).round() as i32 + m.xmin;
        let y = -(glyph.y * size).round() as i32 - m.ymin - i32::try_from(m.height).ok()?;
        left = left.min(x);
        right = right.max(x + i32::try_from(m.width).ok()?);
        upper = upper.min(y);
        lower = lower.max(y + i32::try_from(m.height).ok()?);
        masks.push((x, y, m.width, alpha, glyph.accent));
    }
    if masks.is_empty() {
        return None;
    }
    let w = ((right - left) as usize).div_ceil(density);
    let h = ((lower - upper) as usize).div_ceil(2 * density);
    if w > usize::from(area.width) || h > usize::from(area.height) {
        return None;
    }
    let mut tiles = vec![(0u8, false); w * h];
    for (x, y, stride, alpha, accent) in masks {
        for (i, value) in alpha.into_iter().enumerate() {
            if value < 95 {
                continue;
            }
            let px = (x - left) as usize + i % stride;
            let py = (y - upper) as usize + i / stride;
            let tile = &mut tiles[py / (density * 2) * w + px / density];
            tile.0 |= if dense {
                [[1, 2, 4, 64], [8, 16, 32, 128]][px % 2][py % 4]
            } else {
                1 << (py % 2)
            };
            tile.1 |= accent;
        }
    }
    Some(Mask {
        area,
        text: text.into(),
        progress,
        dots,
        dense,
        width: w,
        tiles,
    })
}
impl Mask {
    fn paint(&self, frame: &mut Frame, lift: f32) {
        let w = self.width;
        let (x, y) = position(self.area, sat_u16(w), sat_u16(self.tiles.len() / w), lift);
        clear_ink(
            frame,
            self.area,
            Rect::new(x, y, sat_u16(w), sat_u16(self.tiles.len() / w)),
        );
        for (i, &(bits, accent)) in self.tiles.iter().enumerate() {
            if bits == 0 {
                continue;
            }
            let c = if self.dense {
                char::from_u32(0x2800 + u32::from(bits)).unwrap_or(' ')
            } else {
                [' ', '▀', '▄', '█'][bits as usize]
            };
            frame.buffer_mut()[(x + sat_u16(i % w), y + sat_u16(i / w))]
                .set_char(c)
                .set_fg(if accent { THEME_ACCENT } else { Color::Reset });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyModifiers, MouseEvent};
    use ratatui::{Terminal, backend::TestBackend};

    #[test]
    fn click_and_hold_do_not_toggle_twice() {
        let mut s = Screen::default();
        let mut hold = Hold::default();
        let hits = [Hit {
            area: Rect::new(5, 2, 5, 3),
            action: Click::Live,
        }];
        let event = |kind| {
            Event::Mouse(MouseEvent {
                kind,
                row: 3,
                column: 7,
                modifiers: KeyModifiers::NONE,
            })
        };
        let down = event(MouseEventKind::Down(MouseButton::Left));
        let up = event(MouseEventKind::Up(MouseButton::Left));
        let t = Instant::now();
        assert!(hold.handle(&down, &hits, t, &mut s, true));
        assert!(!hold.ready(t + Duration::from_millis(100)));
        assert!(hold.handle(&up, &hits, t + Duration::from_millis(150), &mut s, true));
        assert!(s.live.as_ref().unwrap().reader.is_none());
        let generation = s.live_generation;
        assert!(hold.handle(&down, &hits, t, &mut s, true));
        assert!(hold.ready(t + HOLD));
        toggle(&mut s, true);
        assert!(!hold.handle(&up, &hits, t + HOLD, &mut s, true));
        assert!(s.live.as_ref().unwrap().reader.is_some());
        assert_eq!(s.live_generation, generation);
        s.live.as_mut().unwrap().push_demo_text("א גוטן");
        super::super::sync_live_bubble(&mut s);
        toggle(&mut s, true);
        assert!(s.live.as_ref().unwrap().reader.is_none());
        s.live.as_mut().unwrap().push_demo_text("טאג");
        toggle(&mut s, true);
        super::super::stop_live(&mut s);
        assert_eq!(s.plain_log, vec![(false, "א גוטן טאג".to_owned())]);
        assert!(s.live.is_none());
        hold.handle(&down, &hits, t, &mut s, true);
        hold.handle(&Event::FocusLost, &hits, t, &mut s, true);
        assert!(!hold.ready(t + HOLD));
    }

    #[test]
    fn marked_text_and_mixed_numbers_fit_during_flight() {
        let mut term = Terminal::new(TestBackend::new(80, 18)).unwrap();
        for text in ["ייִדיש", "נו, 123 ווערטער", "hello world", "א גרויסער שלום"]
        {
            for dots in [false, true] {
                let stage = Rect::new(2, 1, 76, 16);
                let shaped = shape(text).unwrap();
                let mask = raster(stage, text, 0., dots, &shaped).unwrap();
                assert!(
                    mask.tiles
                        .iter()
                        .any(|(bits, accent)| *bits != 0 && *accent)
                );
                for progress in [0., 0.25, 0.5, 0.75] {
                    if let Some(m) = raster(stage, text, progress, dots, &shaped) {
                        term.draw(|f| m.paint(f, progress)).unwrap();
                        assert!(!super::super::tests::rendered_text(&term).trim().is_empty());
                    }
                }
            }
        }
    }

    #[test]
    fn wide_paper_tracks_speech_until_scrolled() {
        let mut reader = Reader::new("", Instant::now());
        let words = (0..500).map(|i| format!("word{i}.")).collect::<Vec<_>>();
        let p = reader.paper.get_mut();
        p.layout(&words[..300], 180, 8);
        assert!(p.lines[0].len() > 150);
        assert!(p.latest() > 0);
        assert!(reader.navigate(super::super::KeyCode::PageUp));
        let p = reader.paper.get_mut();
        let first = p.first.unwrap();
        let visible = p.lines[first..first + 8].to_vec();
        p.layout(&words, 180, 8);
        assert_eq!(p.first, Some(first));
        assert_eq!(p.lines[first..first + 8], visible);
        reader.navigate(super::super::KeyCode::Home);
        assert_eq!(reader.paper.get_mut().first, Some(0));
        reader.scroll(false);
        assert_eq!(reader.paper.get_mut().first, Some(2));
        reader.navigate(super::super::KeyCode::End);
        assert_eq!(reader.paper.get_mut().first, None);
        let p = reader.paper.get_mut();
        p.layout(&words[..2], 40, 2);
        assert_eq!(p.lines, ["word0. word1."]);
    }

    #[test]
    fn night_scene_yields_to_the_caption_and_resizes() {
        let mut r = Reader::new("", Instant::now());
        for (w, h) in [(24, 6), (64, 14), (110, 26), (200, 46)] {
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            term.draw(|f| r.draw(f, f.area(), true)).unwrap();
            let sky = super::super::tests::rendered_text(&term);
            assert_eq!(sky.contains('⠻'), w >= 64);
            assert!(sky.contains("Listening…"));
        }
        let mut term = Terminal::new(TestBackend::new(110, 26)).unwrap();
        let text = "א גוטן טאג ".repeat(100);
        r.update(&text, Instant::now());
        r.shown = r.words.len();
        r.settled = r.shown;
        term.draw(|f| r.draw(f, f.area(), true)).unwrap();
        let sky = super::super::tests::rendered_text(&term);
        assert!(!sky.contains('⠻'));
        term.draw(|f| r.draw(f, f.area(), false)).unwrap();
        let plain = super::super::tests::rendered_text(&term);
        assert_eq!(
            sky.lines().take(10).collect::<Vec<_>>(),
            plain.lines().take(10).collect::<Vec<_>>()
        );
    }

    #[test]
    fn rules_only_under_written_words() {
        let mut term = Terminal::new(TestBackend::new(80, 20)).unwrap();
        let mut r = Reader::new("", Instant::now());
        term.draw(|f| r.draw(f, f.area(), true)).unwrap();
        let screen = super::super::tests::rendered_text(&term);
        assert!(!screen.contains('─'));
        assert!(screen.contains('·'));
        r.update("שלום", Instant::now());
        r.shown = r.words.len();
        r.settled = r.shown;
        r.flight = None;
        r.since = Instant::now() - Duration::from_secs(1);
        term.draw(|f| r.draw(f, f.area(), false)).unwrap();
        let screen = super::super::tests::rendered_text(&term);
        assert_eq!(screen.matches('─').count(), 80);
    }

    #[test]
    fn right_to_left_handoff_keeps_both_words_clear_of_scenery() {
        let mut term = Terminal::new(TestBackend::new(110, 26)).unwrap();
        let now = Instant::now();
        let mut r = Reader::new("שלום עליכם", now);
        r.advance(now + Duration::from_millis(220));
        r.advance(now + Duration::from_millis(510));
        let mut last = 111;
        for ms in [580, 615, 650] {
            term.draw(|f| r.draw_at(f, f.area(), true, now + Duration::from_millis(ms)))
                .unwrap();
            let out = r.slots[0].borrow();
            let entering = r.slots[1].borrow();
            let left = out.mask.as_ref().unwrap();
            let right = entering.mask.as_ref().unwrap();
            assert_eq!(left.area.right(), right.area.x);
            assert!(right.area.x < last);
            last = right.area.x;
            assert_eq!(left.text, "שלום");
            assert_eq!(right.text, "עליכם");
        }
    }

    #[test]
    fn burst_of_three_paragraphs_gives_every_word_the_stage() {
        let mut now = Instant::now();
        let mut r = Reader::new("", now);
        let text = (0..3)
            .map(|i| {
                (0..80)
                    .map(|n| format!("ווארט{i}{n}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        r.update(&text, now);
        let mut seen = Vec::new();
        let mut term = Terminal::new(TestBackend::new(100, 28)).unwrap();
        for _ in 0..600 {
            now += Duration::from_secs(2);
            r.advance(now);
            if r.flight.is_none() && r.shown > r.settled {
                assert_eq!(r.shown, r.settled + 1);
                term.draw(|f| r.draw(f, f.area(), false)).unwrap();
                let slot = r.slots[r.settled % 2].borrow();
                let mask = slot.mask.as_ref().expect("full-size word");
                assert_eq!(mask.progress, 0.);
                assert!(mask.tiles.iter().any(|(bits, _)| *bits != 0));
                seen.push(mask.text.clone());
            }
        }
        assert_eq!(seen, text.split_whitespace().collect::<Vec<_>>());
        assert_eq!(r.settled, 240);
    }

    #[test]
    fn revisions_land_once_and_stay_readable() {
        let now = Instant::now();
        let mut r = Reader::new("א גוטן טאג", now);
        r.advance(now + Duration::from_millis(250));
        r.advance(now + Duration::from_millis(550));
        r.advance(now + Duration::from_millis(800));
        assert_eq!((r.settled, r.shown), (1, 2));
        r.update("א גוטן אוונט", now + Duration::from_millis(1100));
        r.advance(now + Duration::from_millis(1350));
        assert_eq!((r.settled, r.shown), (2, 3));
        assert_eq!(r.words[r.settled], "אוונט");
        for (w, h) in [(24, 6), (40, 5), (80, 14), (120, 25), (275, 52)] {
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            term.draw(|f| r.draw(f, f.area(), true)).unwrap();
            let rendered = super::super::tests::rendered_text(&term);
            assert!(!rendered.trim().is_empty());
        }
        r.advance(now + Duration::from_secs(3));
        r.advance(now + Duration::from_secs(4));
        assert_eq!(r.settled, 3);
        r.update("שלום", now + Duration::from_secs(5));
        r.advance(now + Duration::from_secs(6));
        assert_eq!((r.shown, r.settled), (1, 0));
    }
}
