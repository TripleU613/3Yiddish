use super::{Click, Hit};
use crate::font::termux;
use ratatui::{
    Frame,
    layout::{Alignment, Rect},
    style::{Color, Modifier, Style},
    widgets::{Block, Paragraph},
};
use std::path::Path;
#[cfg(unix)]
use std::time::Duration;

/// Send stderr to state/app.log instead (Unix; on Windows the known sources are silenced).
pub(super) fn quiet_stderr() {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        if let Ok(log) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open("state/app.log")
        {
            // SAFETY: dup2 onto stderr's descriptor; `log` stays open for the process's life.
            unsafe {
                libc::dup2(log.as_raw_fd(), libc::STDERR_FILENO);
            }
            std::mem::forget(log);
        }
    }
}

pub(super) fn sat_u16(n: usize) -> u16 {
    u16::try_from(n).unwrap_or(u16::MAX)
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped to 0.0..=255.0 before converting to u8"
)]
pub(super) fn clamp_u8(value: f32) -> u8 {
    value.clamp(0.0, 255.0) as u8
}

/// The plain app takes its colors from the terminal theme (ANSI), so it matches the desktop.
pub(super) const THEME_ACCENT: Color = Color::Blue;
pub(super) const THEME_RECORD: Color = Color::Red;

pub(super) fn started() -> std::time::Instant {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    *START.get_or_init(std::time::Instant::now)
}

pub(super) fn noise(a: u64, b: u64) -> u64 {
    let mut x = a.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ b.wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    x ^= x >> 31;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^ (x >> 29)
}

/// Live background: Yiddish letters raining in two layers, a dim slow one far away and a
/// slightly brighter faster one up close, all very faint. The wallpaper shows between.
pub(super) fn draw_rain(frame: &mut Frame, area: Rect) {
    const LETTERS: [char; 22] = [
        'א', 'ב', 'ג', 'ד', 'ה', 'ח', 'ט', 'כ', 'ל', 'מ', 'נ', 'ס', 'ע', 'פ', 'צ', 'ק', 'ר', 'ש',
        'ת', 'ו', 'ז', 'י',
    ];
    // Termux stretches a letter narrower than its cell to fill it, which turns the three
    // slim ones (at the end of the list) into blobs with the phone's own font.
    let letters = if outline() { 19 } else { 22 };
    let t = started().elapsed().as_secs_f32();
    let (accent, _) = theme_rgb();
    let height = area.height as f32;
    if area.height == 0 {
        return;
    }
    let buffer = frame.buffer_mut();
    // (layer, one column in N, slowest speed, speed range, shortest trail, brightness)
    for (layer, every, slow, range, short, bright) in [
        (1u64, 5u64, 0.8f32, 2.0f32, 6u64, 0.30f32),
        (2, 12, 4.0, 5.0, 4, 0.38),
    ] {
        // Every other column, and each column in at most one layer, so drops never touch.
        for column in (0..area.width).step_by(2) {
            let seed = noise(column as u64, 101);
            let mine = if layer == 1 {
                seed.is_multiple_of(every)
            } else {
                !seed.is_multiple_of(5) && (seed / 7).is_multiple_of(every)
            };
            if !mine {
                continue;
            }
            let speed = slow + ((seed >> 8) % 100) as f32 / 100.0 * range;
            let trail = short + (seed >> 16) % 6;
            let span = height + trail as f32 + ((seed >> 24) % 40) as f32;
            let head = (t * speed + ((seed >> 32) % 1000) as f32) % span;
            for k in 0..trail {
                let row = head - k as f32;
                if row < 0.0 || row >= height {
                    continue;
                }
                // Letters flicker now and then, slower further up the trail.
                #[expect(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "elapsed seconds and grid row are non-negative and within screen height"
                )]
                let (tick, row_u64, row_u16) = ((t * 2.5) as u64 / (1 + k), row as u64, row as u16);
                let idx =
                    usize::try_from(noise(column as u64 * 977 + row_u64, tick + layer) % letters)
                        .unwrap_or(0);
                let letter = LETTERS[idx];
                // A narrow band of mid tones: never bright, never black, so the letters sit
                // quietly on light and dark wallpaper alike.
                let fade = bright * (0.8 + 0.2 * (1.0 - k as f32 / trail as f32));
                let color = if k == 0 {
                    // The head is only a little brighter than its trail.
                    let glow = |v: u8| clamp_u8(f32::from(v) * (bright + 0.06));
                    Color::Rgb(glow(accent[0]), glow(accent[1]), glow(accent[2]))
                } else {
                    let dim = |v: u8| clamp_u8(f32::from(v) * fade);
                    Color::Rgb(dim(accent[0]), dim(accent[1]), dim(accent[2]))
                };
                buffer[(area.x + column, area.y + row_u16)]
                    .set_char(letter)
                    .set_fg(color);
            }
        }
    }
}

pub(super) struct Graphics {
    pub(super) picker: ratatui_image::picker::Picker,
    pub(super) cache:
        std::collections::HashMap<(String, u16, u16), ratatui_image::protocol::Protocol>,
    pub(super) dark: [u8; 3],
    pub(super) exact: bool,
}

thread_local! {
    pub(super) static GRAPHICS: std::cell::RefCell<Option<Graphics>> = const { std::cell::RefCell::new(None) };
}

thread_local! {
    /// The theme's accent, red and surface color; known even where images are not.
    static THEME: std::cell::Cell<([u8; 3], [u8; 3], [u8; 3])> =
        const { std::cell::Cell::new(([107, 224, 211], [255, 119, 143], [29, 39, 52])) };
}

/// Ask the terminal for the theme's accent, red and background (so everything matches the
/// desktop), and whether it can draw images (Kitty, iTerm2 or Sixel). Without images the app
/// draws the same shapes from characters.
pub(super) fn init_graphics() {
    use ratatui_image::picker::{Picker, ProtocolType};
    // Termux tells its background but not its palette: its own blue and red stand in, so the
    // falling letters match the buttons.
    let (accent, record, dark) = theme_colors().unwrap_or(if termux() {
        ([92, 92, 255], [255, 0, 0], [29, 39, 52])
    } else {
        ([107, 224, 211], [255, 119, 143], [29, 39, 52])
    });
    THEME.with(|t| t.set((accent, record, dark)));
    PHONE_LOOK.with(|o| o.set(termux()));
    if termux() {
        // Termux draws no pictures, and it answers none of the picture questions.
        return;
    }
    let Ok(picker) = Picker::from_query_stdio() else {
        return;
    };
    if picker.protocol_type() == ProtocolType::Halfblocks {
        return;
    }
    // Sixel rounds every picture to bands of six pixels, so one-row pictures (bubble corners)
    // do not line up; those terminals get character corners instead.
    // Kitty pictures are placed with ordinary characters. Sixel and iTerm2 pictures are raw
    // escape codes that leave the text cursor somewhere else (see `settle_cursor`).
    let exact = picker.protocol_type() == ProtocolType::Kitty;
    GRAPHICS.with(|g| {
        *g.borrow_mut() = Some(Graphics {
            picker,
            cache: std::collections::HashMap::new(),
            dark,
            exact,
        })
    });
}

pub(super) fn theme_rgb() -> ([u8; 3], [u8; 3]) {
    let (accent, record, _) = THEME.with(|t| t.get());
    (accent, record)
}

/// The surface color for bubbles, buttons and the typing bar.
pub(super) fn surface() -> Color {
    let (_, _, s) = THEME.with(|t| t.get());
    Color::Rgb(s[0], s[1], s[2])
}

/// The terminal theme's blue and red (ANSI 4 and 1), and a surface color one step off its
/// background, asked over the terminal itself. The device-attributes request at the end is
/// answered by every terminal that ignores the color question, and the wait has a deadline
/// for one that answers nothing.
#[cfg(unix)]
fn theme_colors() -> Option<([u8; 3], [u8; 3], [u8; 3])> {
    use std::io::Write;
    let mut out = std::io::stdout();
    out.write_all(b"\x1b]4;4;?\x07\x1b]4;1;?\x07\x1b]11;?\x07\x1b[c")
        .ok()?;
    out.flush().ok()?;
    parse_theme(&read_reply(libc::STDIN_FILENO, Duration::from_secs(1))?)
}

/// The terminal's answer up to the end of its device-attributes reply (ESC [ ? ... c), read
/// one byte at a time straight from the descriptor, so nothing after it is taken (the next
/// bytes are the user's keys). None when the answer does not come within `limit`: a terminal
/// that answers nothing must not hold up the start.
#[cfg(unix)]
pub(super) fn read_reply(fd: std::os::fd::RawFd, limit: Duration) -> Option<String> {
    let deadline = std::time::Instant::now() + limit;
    let mut reply = Vec::new();
    while reply.len() < 512 {
        let mut waiting = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let polled = loop {
            let rem = deadline.saturating_duration_since(std::time::Instant::now());
            let timeout = i32::try_from(rem.as_millis()).unwrap_or(i32::MAX);
            // SAFETY: one valid pollfd, for the time that is left.
            let rc = unsafe { libc::poll(&mut waiting, 1, timeout) };
            if rc < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                if std::time::Instant::now() >= deadline {
                    break 0;
                }
                continue;
            }
            break rc;
        };
        if polled <= 0 {
            return None;
        }
        let mut byte = 0u8;
        let got = loop {
            // SAFETY: reads at most one byte into `byte`.
            let rc = unsafe { libc::read(fd, (&raw mut byte).cast(), 1) };
            if rc < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                if std::time::Instant::now() >= deadline {
                    break -1;
                }
                continue;
            }
            break rc;
        };
        if got != 1 {
            return None;
        }
        reply.push(byte);
        if byte == b'c' {
            let text = String::from_utf8_lossy(&reply);
            if text.rfind("\x1b[?").is_some_and(|at| {
                !text[at + 3..text.len() - 1].contains(|c: char| c.is_alphabetic())
            }) {
                break;
            }
        }
    }
    Some(String::from_utf8_lossy(&reply).into_owned())
}

/// Accent, red and surface out of the terminal's answer. None unless it told all three.
#[cfg(unix)]
pub(super) fn parse_theme(text: &str) -> Option<([u8; 3], [u8; 3], [u8; 3])> {
    let color = |index: u8| -> Option<[u8; 3]> {
        let start = text.find(&format!("]4;{index};rgb:"))? + format!("]4;{index};rgb:").len();
        let mut parts = text[start..].split(|c: char| !c.is_ascii_hexdigit());
        let mut channel = || u8::from_str_radix(parts.next()?.get(..2)?, 16).ok();
        Some([channel()?, channel()?, channel()?])
    };
    // The window's own background (OSC 11), nudged a step toward the middle so bubbles and
    // buttons stand out from it on dark and light themes alike. The theme's "black" (ANSI 0)
    // is often the background itself, so it cannot be used.
    let start = text.find("]11;rgb:")? + "]11;rgb:".len();
    let mut parts = text[start..].split(|c: char| !c.is_ascii_hexdigit());
    let mut channel = || u8::from_str_radix(parts.next()?.get(..2)?, 16).ok();
    let background = [channel()?, channel()?, channel()?];
    let light = background.iter().map(|&c| c as u32).sum::<u32>() > 3 * 128;
    let surface = background.map(|c| {
        if light {
            clamp_u8(f32::from(c) * 0.9)
        } else {
            clamp_u8(f32::from(c) + (255.0 - f32::from(c)) * 0.09)
        }
    });
    Some((color(4)?, color(1)?, surface))
}

#[cfg(not(unix))]
fn theme_colors() -> Option<([u8; 3], [u8; 3], [u8; 3])> {
    None
}

/// How many columns a piece of art needs when it fills `rows` rows, scaled by a whole number.
pub(super) fn art_columns(width: u32, height: u32, rows: u16) -> Option<u16> {
    GRAPHICS.with(|g| {
        let g = g.borrow();
        let font = g.as_ref()?.picker.font_size();
        let scale = (rows as u32 * font.height as u32) / height;
        (scale > 0)
            .then(|| u16::try_from((width * scale).div_ceil(u32::from(font.width))).ok())
            .flatten()
    })
}

/// Draw pixel art in `area`, scaled by a whole number so every pixel stays square and crisp.
/// False when the terminal cannot draw images or the art does not fit.
pub(super) fn pixel_art(
    frame: &mut Frame,
    area: Rect,
    key: &str,
    centered: bool,
    art: impl FnOnce() -> image::RgbaImage,
) -> bool {
    GRAPHICS.with(|g| {
        let mut g = g.borrow_mut();
        let Some(g) = g.as_mut() else { return false };
        let id = (key.to_owned(), area.width, area.height);
        if !g.cache.contains_key(&id) {
            let font = g.picker.font_size();
            let (w, h) = (
                area.width as u32 * font.width as u32,
                area.height as u32 * font.height as u32,
            );
            let art = art();
            let scale = (w / art.width()).min(h / art.height());
            if scale == 0 {
                return false;
            }
            let scaled = image::imageops::resize(
                &art,
                art.width() * scale,
                art.height() * scale,
                image::imageops::FilterType::Nearest,
            );
            let mut canvas = image::RgbaImage::new(w, h);
            let x = if centered {
                (w - scaled.width()) / 2
            } else {
                0
            };
            image::imageops::overlay(
                &mut canvas,
                &scaled,
                x as i64,
                ((h - scaled.height()) / 2) as i64,
            );
            let Ok(protocol) = g.picker.new_protocol(
                image::DynamicImage::ImageRgba8(canvas),
                area.as_size(),
                ratatui_image::Resize::Fit(None),
            ) else {
                return false;
            };
            g.cache.insert(id.clone(), protocol);
        }
        frame.render_widget(ratatui_image::Image::new(&g.cache[&id]), area);
        if !g.exact {
            settle_cursor(frame, area);
        }
        true
    })
}

/// How wide a round button is, in columns: as wide as two rows are tall.
pub(super) fn button_columns() -> u16 {
    GRAPHICS.with(|g| {
        g.borrow().as_ref().map_or(5, |g| {
            let font = g.picker.font_size();
            (font.height * 2).div_ceil(font.width.max(1))
        })
    })
}

/// After a Sixel/iTerm2 picture the terminal's cursor is wherever the picture left it, but the
/// screen writer assumes it moved one cell right, so the next neighbouring cell would be
/// printed in the wrong place. Put the cursor where it is expected.
fn settle_cursor(frame: &mut Frame, area: Rect) {
    let cell = &mut frame.buffer_mut()[(area.x, area.y)];
    let symbol = format!("{}\x1b[{};{}H", cell.symbol(), area.y + 1, area.x + 2);
    cell.set_symbol(&symbol);
}

/// One corner cell of a bubble or bar: drawn as a smooth picture where the terminal places
/// small pictures exactly, otherwise as a quarter/half block character in the same color.
pub(super) fn corner(frame: &mut Frame, cell: Rect, rgb: [u8; 3], left: bool, kind: Corner) {
    if picture_fits(1) {
        let key = format!("corner-{left}-{kind:?}-{rgb:?}");
        let drawn = pixel_cell(frame, cell, &key, |cw, ch| match kind {
            Corner::Top => crate::art::half_cap(cw, ch, rgb, left, true),
            Corner::Bottom => crate::art::half_cap(cw, ch, rgb, left, false),
            Corner::Side { top, bottom } => crate::art::cap(cw, ch, rgb, left, top, bottom),
        });
        if drawn {
            return;
        }
    }
    let glyph = match (kind, left) {
        (Corner::Top, true) => "▗",
        (Corner::Top, false) => "▖",
        (Corner::Bottom, true) => "▝",
        (Corner::Bottom, false) => "▘",
        (Corner::Side { .. }, true) => "▐",
        (Corner::Side { .. }, false) => "▌",
    };
    frame.render_widget(
        Paragraph::new(glyph).style(Style::default().fg(Color::Rgb(rgb[0], rgb[1], rgb[2]))),
        cell,
    );
}

/// Can a picture `rows` tall be placed exactly? Kitty and iTerm2: always. Sixel draws in
/// bands of six pixels, so only heights that are a multiple of six line up.
fn picture_fits(rows: u16) -> bool {
    GRAPHICS.with(|g| {
        g.borrow().as_ref().is_some_and(|g| {
            // One-row pictures on Sixel spill a couple of pixels into the next row (it draws
            // in bands of six); taller ones are fine.
            g.exact
                || rows >= 3
                || (rows as u32 * g.picker.font_size().height as u32).is_multiple_of(6)
        })
    })
}

/// Both ends of a fat bar (three rows: half a row of padding, the text row, half a row):
/// truly round where a three-row picture fits, block-character corners otherwise.
pub(super) fn bar_ends(frame: &mut Frame, x: u16, right: u16, text_row: u16, rgb: [u8; 3]) {
    for left in [true, false] {
        let column = if left { x } else { right };
        // Three-row pictures place fine everywhere (the round buttons are the same size).
        if pixel_cell(
            frame,
            Rect::new(column, text_row - 1, 1, 3),
            &format!("bar-end-{left}-{rgb:?}"),
            |cw, ch| crate::art::bar_end(cw, ch, rgb, left),
        ) {
            continue;
        }
        corner(
            frame,
            Rect::new(column, text_row - 1, 1, 1),
            rgb,
            left,
            Corner::Top,
        );
        corner(
            frame,
            Rect::new(column, text_row + 1, 1, 1),
            rgb,
            left,
            Corner::Bottom,
        );
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Corner {
    /// The half row above a bar (filled in its lower half).
    Top,
    /// The half row below a bar.
    Bottom,
    /// The end of a text row; `top`/`bottom` round that end of the bubble.
    Side { top: bool, bottom: bool },
}

pub(super) fn surface_rgb() -> [u8; 3] {
    THEME.with(|t| t.get()).2
}

/// A block of screen cells drawn as one image of exactly its size. False without image support.
pub(super) fn pixel_cell(
    frame: &mut Frame,
    cell: Rect,
    key: &str,
    make: impl FnOnce(u32, u32) -> image::RgbaImage,
) -> bool {
    GRAPHICS.with(|g| {
        let mut g = g.borrow_mut();
        let Some(g) = g.as_mut() else { return false };
        let id = (key.to_owned(), cell.width, cell.height);
        let font = g.picker.font_size();
        // Sixel draws in bands of six pixels: a picture whose height is not a multiple of six
        // runs a few (clear) pixels into the row below, so it is given that row as well.
        let spill = !g.exact && !(font.height as u32 * cell.height as u32).is_multiple_of(6);
        let area = Rect::new(cell.x, cell.y, cell.width, cell.height + u16::from(spill));
        if area.bottom() > frame.area().bottom() {
            return false;
        }
        if !g.cache.contains_key(&id) {
            let image = make(
                font.width as u32 * cell.width as u32,
                font.height as u32 * cell.height as u32,
            );
            let Ok(protocol) = g.picker.new_protocol(
                image::DynamicImage::ImageRgba8(image),
                area.as_size(),
                ratatui_image::Resize::Fit(None),
            ) else {
                return false;
            };
            g.cache.insert(id.clone(), protocol);
        }
        frame.render_widget(ratatui_image::Image::new(&g.cache[&id]), area);
        if spill {
            // The extra row still belongs to whatever is drawn there.
            for x in cell.x..cell.right() {
                frame.buffer_mut()[(x, cell.bottom())]
                    .set_diff_option(ratatui::buffer::CellDiffOption::None);
            }
        }
        if !g.exact {
            settle_cursor(frame, cell);
        }
        true
    })
}

/// The theme's dark tone, when the terminal draws images (so bubbles get truly round ends).
pub(super) fn round_theme() -> Option<[u8; 3]> {
    GRAPHICS.with(|g| g.borrow().as_ref().map(|g| g.dark))
}

/// Text-only terminal with a Nerd Font: shapes are one line tall with true half-circle ends
/// (the font's round caps are exactly one line high), instead of fat stepped ones.
pub(super) fn slim_round() -> bool {
    round_theme().is_none() && nerd_font()
}

/// A one-line pill: half-circle, filled middle, half-circle.
pub(super) fn pill_caps(frame: &mut Frame, x: u16, right: u16, row: u16, fill: Color) {
    let cap = Style::default().fg(fill).bg(Color::Reset);
    frame.render_widget(
        Paragraph::new("\u{e0b6}").style(cap),
        Rect::new(x, row, 1, 1),
    );
    frame.render_widget(
        Paragraph::new("\u{e0b4}").style(cap),
        Rect::new(right, row, 1, 1),
    );
}

/// Is the system's monospace font a Nerd Font (so its icon glyphs can be used)? Asked once
/// from fontconfig; anywhere that cannot be told, plain Unicode symbols are used.
pub(super) fn nerd_font() -> bool {
    use std::sync::atomic::Ordering;
    if let Some(told) = NERD_FOR_TEST.with(|n| n.get()) {
        return told;
    }
    match NERD.load(Ordering::Relaxed) {
        0 => {
            let nerd = if termux() {
                // Termux has no fontconfig: its font is the file in ~/.termux (the one "Get
                // font" puts there is a Nerd Font), or the phone's own when there is none.
                std::env::var_os("HOME")
                    .and_then(|home| std::fs::read(Path::new(&home).join(".termux/font.ttf")).ok())
                    .is_some_and(|font| names_nerd_font(&font))
            } else {
                std::process::Command::new("fc-match")
                    .arg("monospace")
                    .output()
                    .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("Nerd"))
            };
            NERD.store(if nerd { 2 } else { 1 }, Ordering::Relaxed);
            nerd
        }
        known => known == 2,
    }
}

/// What `nerd_font` found: 0 not asked yet, 1 no, 2 yes. Set back to 0 when the font changes
/// under the app (the download arrow), so the next frame asks again.
pub(super) static NERD: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
thread_local! {
    /// Tests draw each look whatever font this machine has.
    pub(super) static NERD_FOR_TEST: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Does this font file call itself a Nerd Font? Its name is stored as plain bytes or as
/// two-byte characters, depending on the font.
pub(super) fn names_nerd_font(font: &[u8]) -> bool {
    let wide: Vec<u8> = "Nerd Font".bytes().flat_map(|b| [0, b]).collect();
    font.windows(9).any(|w| w == b"Nerd Font") || font.windows(wide.len()).any(|w| w == wide)
}

thread_local! {
    /// In Termux, shapes are drawn as round outlines (see `outline`).
    pub(super) static PHONE_LOOK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The phone look. Termux draws block characters from the font, and they do not fill their
/// cells there, so filled shapes built from half blocks come out as bricks. Line characters
/// with round corners join cleanly, so every shape is a round outline.
pub(super) fn outline() -> bool {
    PHONE_LOOK.with(|o| o.get())
}

/// Buttons and the typing bar as outlines too: with the phone's own font. With a Nerd Font
/// they are one-line pills with true half-circle ends, which Termux draws cleanly.
pub(super) fn outline_controls() -> bool {
    outline() && !nerd_font()
}

/// A round outline around `area` (at least 2 by 2).
pub(super) fn outline_box(frame: &mut Frame, area: Rect, color: Color) {
    if area.width < 2 || area.height < 2 {
        return;
    }
    let style = Style::default().fg(color).bg(Color::Reset);
    let middle = "─".repeat(area.width as usize - 2);
    frame.render_widget(
        Paragraph::new(format!("╭{middle}╮")).style(style),
        Rect::new(area.x, area.y, area.width, 1),
    );
    frame.render_widget(
        Paragraph::new(format!("╰{middle}╯")).style(style),
        Rect::new(area.x, area.bottom() - 1, area.width, 1),
    );
    for row in area.y + 1..area.bottom() - 1 {
        for column in [area.x, area.right() - 1] {
            frame.render_widget(
                Paragraph::new("│").style(style),
                Rect::new(column, row, 1, 1),
            );
        }
    }
}

/// A square button with a drawn icon.
#[allow(clippy::too_many_arguments)]
pub(super) fn square(
    frame: &mut Frame,
    hits: &mut Vec<Hit>,
    area: Rect,
    (art, icon): (&str, &[&str]),
    color: Color,
    action: Click,
    enabled: bool,
) {
    let color = if enabled { color } else { Color::DarkGray };
    if outline_controls() && area.height >= 3 {
        // The phone look: a round outline with the icon inside. Only characters the phone's
        // own font has, and none that Android would swap for a color picture.
        let symbol = match art {
            "plus" => "✚",
            "close" => "✕",
            "refresh" => "↻",
            "phone" => "▯",
            "check" => "✓",
            "heart" | "heart-open" => "♡",
            "mic" => "●",
            "live" => "◎",
            "stop" => "■",
            "send" => "➤",
            _ => icon[0],
        };
        // The record button is the one that matters: its outline is in its own color.
        let edge = if matches!(art, "mic" | "stop") {
            color
        } else {
            Color::DarkGray
        };
        outline_box(frame, area, edge);
        frame.render_widget(
            Paragraph::new(symbol)
                .alignment(Alignment::Center)
                .style(Style::default().fg(color).add_modifier(Modifier::BOLD)),
            Rect::new(area.x + 1, area.y + 1, area.width - 2, 1),
        );
        if enabled {
            hits.push(Hit { area, action });
        }
        return;
    }
    // Real pixel art when the terminal can draw images; characters otherwise.
    let (accent, record) = theme_rgb();
    let rgb = match color {
        THEME_ACCENT => accent,
        THEME_RECORD => record,
        _ => [110, 118, 140],
    };
    if area.height >= 3
        && let Some(dark) = round_theme()
    {
        let key = format!("button-{art}-{rgb:?}");
        if pixel_cell(frame, area, &key, |w, h| {
            crate::art::button(w, h, art, rgb, dark)
        }) {
            if enabled {
                hits.push(Hit { area, action });
            }
            return;
        }
    }
    let key = format!("{art}-{rgb:?}");
    // As much air between box and icon as the row height allows.
    let size = GRAPHICS.with(|g| {
        g.borrow().as_ref().map_or(16, |g| {
            u32::from(g.picker.font_size().height).clamp(16, 20) / 2 * 2
        })
    });
    if pixel_art(frame, area, &key, true, || crate::art::tile(art, rgb, size)) {
        if enabled {
            hits.push(Hit { area, action });
        }
        return;
    }
    if area.height < 3 {
        frame.render_widget(
            Paragraph::new(format!("[{}]", icon[0]))
                .alignment(Alignment::Center)
                .style(Style::default().fg(color).add_modifier(Modifier::BOLD)),
            area,
        );
        if enabled {
            hits.push(Hit { area, action });
        }
        return;
    }
    // The largest clean single characters: the box-drawing cross and diagonals span the
    // whole cell.
    let symbol = if nerd_font() {
        // Real icons from the Nerd Font the terminal is using.
        match art {
            "plus" => "\u{f067}",
            "close" => "\u{f00d}",
            "refresh" => "\u{f021}",
            "download" => "\u{f019}",
            "phone" => "\u{f10b}",
            "check" => "\u{f00c}",
            "mic" => "\u{f130}",
            "live" => "\u{f192}",
            "stop" => "\u{f04d}",
            "send" => "\u{f1d8}",
            _ => icon[0],
        }
    } else {
        match art {
            "plus" => "╋",
            "close" => "╳",
            "refresh" => "↻",
            "phone" => "▯",
            "check" => "✓",
            "mic" => "⬤",
            "live" => "◎",
            "stop" => "■",
            "send" => "➤",
            _ => icon[0],
        }
    };
    text_plate(frame, area, symbol, color);
    if enabled {
        hits.push(Hit { area, action });
    }
}

/// A filled shape out of characters, three rows tall with `text` on its middle row: a
/// one-line pill with a Nerd Font, otherwise half blocks above and below (half a row of
/// padding either side), the same shape as the typing bar.
pub(super) fn text_plate(frame: &mut Frame, area: Rect, text: &str, color: Color) {
    let fill = surface();
    let inner = area.width.saturating_sub(2) as usize;
    let slim = slim_round();
    if !slim {
        frame.render_widget(
            Paragraph::new(format!("▗{}▖", "▄".repeat(inner))).style(Style::default().fg(fill)),
            Rect::new(area.x, area.y, area.width, 1),
        );
    }
    frame.render_widget(
        Paragraph::new(text).alignment(Alignment::Center).style(
            Style::default()
                .fg(color)
                .bg(fill)
                .add_modifier(Modifier::BOLD),
        ),
        Rect::new(area.x, area.y + 1, area.width, 1),
    );
    if slim {
        pill_caps(frame, area.x, area.right() - 1, area.y + 1, fill);
    } else {
        frame.render_widget(
            Paragraph::new(format!("▝{}▘", "▀".repeat(inner))).style(Style::default().fg(fill)),
            Rect::new(area.x, area.y + 2, area.width, 1),
        );
    }
}

/// The picture and the character for what the app is doing: a speech bubble for chat, a
/// written page for transcribing.
pub(super) fn mode_icon(chat: bool) -> (&'static str, &'static [&'static str]) {
    if chat {
        ("chat", &["❝"])
    } else {
        ("page", &["¶"])
    }
}

/// The picture and the character that stand for a model on its button.
pub(super) fn model_icon(label: &str) -> (&'static str, &'static [&'static str]) {
    match label {
        "Whisper" => ("whisper", &["W"]),
        "Omnilingual" => ("omni", &["Ω"]),
        _ => ("model", &["≡"]),
    }
}

/// The shape behind a bubble or card of `rect.height` text rows: truly round ends where the
/// terminal draws pictures, a round outline in the phone look, a pill with a Nerd Font for one
/// row, half blocks otherwise. All but the first need half a row above and below. Whatever
/// the background drew there is wiped first, so no letters show through. Returns where the
/// text goes (one column in from each end), the style to write it in, and all it covers.
pub(super) fn plate(frame: &mut Frame, rect: Rect, colors: (Color, Color)) -> (Rect, Style, Rect) {
    plate_ends(frame, rect, colors, 1)
}

/// `plate` whose round ends are `ends` columns wide where the terminal draws pictures: two
/// columns give a tall card or button corners as round as the typing bar's. The text then
/// starts that many columns in.
pub(super) fn plate_ends(
    frame: &mut Frame,
    rect: Rect,
    (fg, bg): (Color, Color),
    ends: u16,
) -> (Rect, Style, Rect) {
    let Rect {
        x,
        y,
        width: w,
        height: h,
    } = rect;
    let text = Rect::new(x + 1, y, w.saturating_sub(2), h);
    if let Some(dark) = round_theme() {
        let ends = ends.clamp(1, (w / 2).max(1));
        let text = Rect::new(x + ends, y, w.saturating_sub(2 * ends), h);
        frame.render_widget(ratatui::widgets::Clear, rect);
        let rgb = match bg {
            THEME_ACCENT => theme_rgb().0,
            THEME_RECORD => theme_rgb().1,
            _ => dark,
        };
        let fill = Color::Rgb(rgb[0], rgb[1], rgb[2]);
        let style = Style::default().fg(fg).bg(fill);
        frame.render_widget(Block::default().style(style), text);
        // Each end is one picture the height of the bubble, round at top and bottom.
        for left in [true, false] {
            let column = if left { x } else { x + w - ends };
            let drawn = pixel_cell(
                frame,
                Rect::new(column, y, ends, h),
                &format!("bubble-end-{left}-{rgb:?}"),
                |cw, ch| crate::art::cap(cw, ch, rgb, left, true, true),
            );
            if !drawn {
                let column = if left { x } else { x + w - 1 };
                if ends > 1 {
                    let inner = if left { x + 1 } else { x + w - ends };
                    frame.render_widget(
                        Block::default().style(style),
                        Rect::new(inner, y, ends - 1, h),
                    );
                }
                for row in 0..h {
                    let kind = Corner::Side {
                        top: row == 0,
                        bottom: row + 1 == h,
                    };
                    corner(frame, Rect::new(column, y + row, 1, 1), rgb, left, kind);
                }
            }
        }
        return (text, style, rect);
    }
    let outer = Rect::new(x, y - 1, w, h + 2);
    frame.render_widget(ratatui::widgets::Clear, outer);
    if outline() {
        // The phone look: a round outline, in the accent color for what you sent (and for a
        // reply that was just copied).
        let edge = if bg == THEME_ACCENT || fg == THEME_ACCENT {
            THEME_ACCENT
        } else {
            Color::DarkGray
        };
        outline_box(frame, outer, edge);
        return (text, Style::default().fg(Color::Reset), outer);
    }
    let style = Style::default().fg(fg).bg(bg);
    frame.render_widget(Block::default().style(style), text);
    if h == 1 && nerd_font() {
        // One line: a true pill.
        pill_caps(frame, x, x + w - 1, y, bg);
        return (text, style, outer);
    }
    let cap = Style::default().fg(bg);
    for row in y..y + h {
        frame.render_widget(Paragraph::new("▐").style(cap), Rect::new(x, row, 1, 1));
        frame.render_widget(
            Paragraph::new("▌").style(cap),
            Rect::new(x + w - 1, row, 1, 1),
        );
    }
    // Half a row of padding above and below.
    let edge = w.saturating_sub(2) as usize;
    frame.render_widget(
        Paragraph::new("▄".repeat(edge)).style(cap),
        Rect::new(x + 1, y - 1, w.saturating_sub(2), 1),
    );
    frame.render_widget(
        Paragraph::new("▀".repeat(edge)).style(cap),
        Rect::new(x + 1, y + h, w.saturating_sub(2), 1),
    );
    (text, style, outer)
}
