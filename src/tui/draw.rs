use super::{
    Click, Control, Hit, PEAKS, Page, PlayClick, Screen, THEME_ACCENT, THEME_RECORD, VOICE_WIDTH,
    art_columns, bar, bar_ends, button_columns, chat_offered, clean, clock, compute, draw_pair,
    draw_rain, draw_voice, live::LivePace, live_active, mode_icon, model_icon, nerd_font, offer,
    outline, outline_box, outline_controls, paired, phone_button, pill_caps, pixel_art, pixel_cell,
    plate, playground, progress_bar, recording, round_theme, sat_u16, slim_round, square, surface,
    surface_rgb, theme_rgb, thinking, visual, voice_spans,
};
use crossterm::event::KeyCode;
use ratatui::{
    Frame,
    layout::{Alignment, Rect},
    style::{Color, Style},
    text::{Line, Span},
    widgets::{Block, Paragraph},
};

pub(super) fn draw_plain(frame: &mut Frame, state: &Screen) -> Vec<Hit> {
    let mut hits = Vec::new();
    let screen = frame.area();
    frame.render_widget(
        Block::default().style(Style::default().fg(Color::Reset).bg(Color::Reset)),
        screen,
    );
    if screen.width < 40 || screen.height < 16 {
        let how = if outline() {
            // On a phone the keyboard takes most of a sideways screen.
            "3Yiddish\nNot enough room: hide the keyboard (Back)."
        } else {
            "3Yiddish\nMake the window bigger."
        };
        frame.render_widget(
            Paragraph::new(how).wrap(ratatui::widgets::Wrap { trim: true }),
            screen,
        );
        return hits;
    }
    let margin = if screen.width >= 80 { 2 } else { 1 };
    let area = Rect::new(
        screen.x + margin,
        screen.y + 1,
        screen.width - margin * 2,
        // One spare row at the bottom: Sixel terminals round images up to whole pixel bands,
        // and a picture spilling past the last row scrolls the screen.
        screen.height - 3,
    );
    // The top bar is three rows (its content sits on the middle one), like the typing bar.
    let head = area.y + 1;
    let active = recording(state);
    let live_on = live_active(state);
    let busy_mic = active || live_on;
    let side_w = button_columns();
    // The typing bar: its text row, with half a row of padding above and below.
    let bar_y = area.bottom() - 2;
    // The playground's Review and List have no typing bar: they reach to the bottom.
    let play = state.play.view && !state.pair_view;
    let typing_bar = !play || state.play.page == Page::Record;
    // The rain stays between the top bar and the typing bar (the pairing view has none: a
    // QR code wants a quiet background).
    if !state.pair_view {
        draw_rain(
            frame,
            Rect::new(
                screen.x,
                area.y + 5,
                screen.width,
                if typing_bar {
                    // A clear row above the bar's line: some terminals let a letter's glyph
                    // spill into the row below it and nick the line.
                    bar_y.saturating_sub(area.y + 8)
                } else {
                    area.bottom().saturating_sub(area.y + 5)
                },
            ),
        );
    }
    // One slim row: logo on the left; updates, refresh and quit on the right.
    let (accent, record) = theme_rgb();
    let big = art_columns(86, 14, 2).filter(|w| area.width >= w + 2 * side_w + 6);
    if let Some(w) = big {
        // A bit smaller than the buttons, centered on the bar's three rows.
        pixel_cell(
            frame,
            Rect::new(area.x, area.y, w, 3),
            "logo-big",
            |cw, ch| {
                let art = crate::art::logo(accent, record);
                let scale = ((ch * 4 / 9) / art.height()).max(1);
                let scaled = image::imageops::resize(
                    &art,
                    art.width() * scale,
                    art.height() * scale,
                    image::imageops::FilterType::Nearest,
                );
                let mut canvas = image::RgbaImage::new(cw, ch);
                image::imageops::overlay(
                    &mut canvas,
                    &scaled,
                    0,
                    (ch.saturating_sub(scaled.height()) / 2) as i64,
                );
                canvas
            },
        );
    }
    match art_columns(86, 14, 1).filter(|w| big.is_none() && area.width >= w + 16) {
        _ if big.is_some() => {}
        Some(w) => {
            pixel_art(frame, Rect::new(area.x, head, w, 1), "logo", false, || {
                crate::art::logo(accent, record)
            });
        }
        None => frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    "3",
                    Style::default()
                        .fg(THEME_RECORD)
                        .add_modifier(ratatui::style::Modifier::BOLD),
                ),
                Span::styled(
                    "YIDDISH",
                    Style::default()
                        .fg(THEME_ACCENT)
                        .add_modifier(ratatui::style::Modifier::BOLD),
                ),
            ])),
            Rect::new(area.x, head, 10, 1),
        ),
    }
    // Where the logo ends, so alerts never write over it.
    // (The big logo is drawn at two thirds of the room kept for it.)
    let logo_end = area.x
        + big
            .map(|w| w * 2 / 3 + 1)
            .or_else(|| art_columns(86, 14, 1))
            .unwrap_or(8)
        + 2;
    let mut tools: Vec<Control> = Vec::new();
    if let Some(label) = &state.model_switch {
        tools.insert(
            0,
            (
                label.as_str(),
                Click::SwitchModel,
                !state.upgrading && !state.busy && !busy_mic,
            ),
        );
    }
    if chat_offered(state) {
        tools.insert(0, ("mode", Click::Mode, !state.busy && !busy_mic));
    }
    let mut x = area.right();
    for (icon, color, action, enabled) in [
        (("close", "✕"), THEME_RECORD, Click::Key(KeyCode::Esc), true),
        // Something to get (a new version, a model, the font): the refresh button becomes
        // the way to get it, and the bar says what a click will do.
        match offer(state) {
            Some((action, _)) => (("download", "↓"), THEME_ACCENT, action, !busy_mic),
            None => (
                ("refresh", "↻"),
                THEME_ACCENT,
                Click::Key(KeyCode::Char('r')),
                !state.busy && !busy_mic,
            ),
        },
    ] {
        x -= side_w;
        square(
            frame,
            &mut hits,
            Rect::new(x, area.y, side_w, 3),
            (icon.0, &[icon.1]),
            color,
            action,
            enabled,
        );
        x -= 1;
    }
    // The engine button is the first to go when the bar is crowded: the
    // status (room is kept for it, so the button does not come and go with every recording)
    // and an alert all come before it.
    // A chip's columns and the gap after it.
    let tool_columns = |(label, action, _): &Control| {
        if matches!(action, Click::SwitchModel | Click::Mode) {
            side_w + 1
        } else {
            sat_u16(label.chars().count()) + 3
        }
    };
    let chips: u16 = tools.iter().map(tool_columns).sum();
    let others = chips
        + 16
        // On the phone look an alert has its own row under the bar.
        + if state.notice.is_empty() || outline() { 0 } else { 9 };
    if let Some((gpu, available)) = compute(state)
        && x >= logo_end + side_w + 1 + others
    {
        // A bolt for the graphics card, a chip for the processor; a click switches.
        x -= side_w;
        square(
            frame,
            &mut hits,
            Rect::new(x, area.y, side_w, 3),
            if gpu {
                ("gpu", &["▦"])
            } else {
                ("cpu", &["▣"])
            },
            if gpu { THEME_ACCENT } else { Color::Gray },
            Click::Compute,
            available && state.compute_switch.is_none() && !state.busy && !busy_mic,
        );
        x -= 1;
    }
    // Contribute: in the accent color while the playground (or its explanation) shows.
    let lit = play || state.play.consent;
    if x >= logo_end + side_w && (lit || x >= logo_end + side_w + 1 + chips + 16) {
        // The buttons to its left come first on a narrow screen, but never the way back to the chat.
        x -= side_w;
        square(
            frame,
            &mut hits,
            Rect::new(x, area.y, side_w, 3),
            // A full heart while sharing is on, an open one otherwise; the way to stop
            // sharing is inside Contribute.
            if state.sharing {
                ("heart", &["♥"])
            } else {
                ("heart-open", &["♡"])
            },
            if lit { THEME_ACCENT } else { Color::Gray },
            Click::Play(PlayClick::Toggle),
            !busy_mic && !state.play.thinking,
        );
        x = x.saturating_sub(1);
    }
    for (label, action, enabled) in tools.iter().rev() {
        if matches!(action, Click::SwitchModel | Click::Mode) {
            // The model in use, and chat or transcribe, as buttons like the ones beside
            // them; a click moves to the next one and the bar says its name.
            if x < logo_end + side_w {
                break;
            }
            x -= side_w;
            square(
                frame,
                &mut hits,
                Rect::new(x, area.y, side_w, 3),
                if *action == Click::Mode {
                    mode_icon(state.chat)
                } else {
                    model_icon(label)
                },
                THEME_ACCENT,
                *action,
                *enabled,
            );
            x = x.saturating_sub(1);
            continue;
        }
        let text = format!(" {label} ");
        let w = sat_u16(text.chars().count());
        // On a narrow screen the chips furthest from the buttons give way to the logo.
        if x < logo_end + w {
            break;
        }
        x -= w;
        let chip = Rect::new(x, head, w, 1);
        if outline_controls() {
            // The phone look: the same round outline as the buttons, in the accent color.
            let color = if *enabled {
                THEME_ACCENT
            } else {
                Color::DarkGray
            };
            let chip = Rect::new(x, area.y, w, 3);
            outline_box(frame, chip, color);
            frame.render_widget(
                Paragraph::new(*label).style(Style::default().fg(color)),
                Rect::new(x + 1, head, w - 2, 1),
            );
            if *enabled {
                hits.push(Hit {
                    area: chip,
                    action: *action,
                });
            }
            x = x.saturating_sub(1);
            continue;
        }
        frame.render_widget(
            Paragraph::new(text).style(
                Style::default()
                    .fg(if *enabled {
                        Color::Black
                    } else {
                        Color::DarkGray
                    })
                    .bg(THEME_ACCENT),
            ),
            chip,
        );
        if slim_round() {
            // A pill like the buttons: half-circle ends in place of the two side spaces.
            pill_caps(frame, x, x + w - 1, head, THEME_ACCENT);
        }
        if *enabled {
            hits.push(Hit {
                area: chip,
                action: *action,
            });
        }
        x = x.saturating_sub(1);
    }
    let (status, status_color) = if active {
        ("● Recording", THEME_RECORD)
    } else if let Some(live) = &state.live {
        let color = match live.pace {
            LivePace::KeepingUp => THEME_RECORD,
            LivePace::Lagging | LivePace::Skipping => Color::Yellow,
        };
        (live.status_label(), color)
    } else if state.busy {
        if state.chat {
            ("◌ Thinking", Color::DarkGray)
        } else {
            ("◌ Transcribing", Color::DarkGray)
        }
    } else {
        ("", Color::DarkGray)
    };
    // The lines around the two bars. The phone look has none: eighth-of-a-cell lines come out
    // dashed there, and the shapes frame the bars by themselves.
    let lines = !outline();
    let mut status_w = sat_u16(status.chars().count());
    // On a narrow screen the status would run into the logo; the typing bar and the
    // thinking bubble say the same there.
    if x.saturating_sub(status_w + 1) + 2 < logo_end {
        status_w = 0;
    } else {
        frame.render_widget(
            Paragraph::new(status).style(Style::default().fg(status_color)),
            Rect::new(x.saturating_sub(status_w + 1), head, status_w, 1),
        );
    }
    // Alerts live in the top bar, between the logo and the buttons. One that does not fit
    // there whole (a narrow window, a phone) gets the row under the bar to itself.
    // With nothing else to say, the bar says what the download button is offering.
    let hint = offer(state)
        .filter(|_| state.notice.is_empty() && !busy_mic && !state.busy)
        .map(|(_, words)| words.to_owned());
    // A model on its way: a bar, filling as it comes, in place of any other words.
    let hint = state
        .progress
        .as_ref()
        .map(|(label, done, total)| progress_bar(label, *done, *total))
        .or(hint);
    if !state.notice.is_empty() || hint.is_some() {
        let left = logo_end;
        let right = x.saturating_sub(status_w + 2);
        let notice = match &hint {
            Some(words) => words.clone(),
            None => clean(&state.notice).replace('\n', " "),
        };
        let length = sat_u16(notice.chars().count());
        if right > left && length <= right - left {
            // Centered on the window itself; nudged only if it would touch the logo or buttons.
            let start = (area.x + area.width.saturating_sub(length) / 2)
                .min(right - length)
                .max(left);
            frame.render_widget(
                Paragraph::new(notice).style(Style::default().fg(THEME_ACCENT)),
                Rect::new(start, head, length, 1),
            );
        } else if hint.is_none() {
            let mut text: String = notice.chars().take(area.width as usize).collect();
            if length > area.width {
                text.pop();
                text.push('…');
            }
            let width = sat_u16(text.chars().count());
            frame.render_widget(
                Paragraph::new(text).style(Style::default().fg(THEME_ACCENT)),
                Rect::new(
                    area.x + (area.width - width) / 2,
                    area.y + if lines { 4 } else { 3 },
                    width,
                    1,
                ),
            );
        }
    }
    if lines {
        frame.render_widget(
            Paragraph::new("▔".repeat(area.width as usize))
                .style(Style::default().fg(Color::DarkGray)),
            Rect::new(area.x, area.y + 3, area.width, 1),
        );
        // And one above the bar; both hug it (drawn on the near edge of their rows).
        frame.render_widget(
            Paragraph::new("▁".repeat(area.width as usize))
                .style(Style::default().fg(Color::DarkGray)),
            Rect::new(area.x, area.y - 1, area.width, 1),
        );
    }
    if let Some(card) = state.share_card {
        let top = area.y + 4;
        playground::draw_share(
            frame,
            card,
            Rect::new(
                area.x,
                top,
                area.width,
                screen.height.saturating_sub(top + 1),
            ),
            &mut hits,
        );
        return hits;
    }
    if state.chat_card {
        let top = area.y + 4;
        playground::draw_chat_card(
            frame,
            state.chat_size.unwrap_or(0),
            Rect::new(
                area.x,
                top,
                area.width,
                screen.height.saturating_sub(top + 1),
            ),
            &mut hits,
        );
        return hits;
    }
    if let Some(model) = state
        .model_card
        .and_then(|i| state.catalog.get(i).map(|m| (i, m)))
    {
        let top = area.y + 4;
        let first = !state.catalog.iter().any(|m| m.installed);
        playground::draw_model_card(
            frame,
            model,
            first,
            Rect::new(
                area.x,
                top,
                area.width,
                screen.height.saturating_sub(top + 1),
            ),
            &mut hits,
        );
        return hits;
    }
    if state.play.consent && !state.pair_view {
        let top = area.y + 4;
        playground::draw_consent(
            frame,
            Rect::new(
                area.x,
                top,
                area.width,
                screen.height.saturating_sub(top + 1),
            ),
            &mut hits,
        );
        return hits;
    }
    if state.pair_view {
        // Everything under the top bar: a QR code needs the rows the typing bar would take.
        let top = area.y + 4;
        draw_pair(
            frame,
            state,
            Rect::new(
                area.x,
                top,
                area.width,
                screen.height.saturating_sub(top + 1),
            ),
            &mut hits,
        );
        return hits;
    }
    if !typing_bar {
        let top = area.y + 5;
        playground::draw(
            frame,
            state,
            Rect::new(area.x, top, area.width, area.bottom().saturating_sub(top)),
            &mut hits,
        );
        return hits;
    }
    // Bottom: one slim row, edge to edge: plus, the typing line, mic/send. The playground's
    // Record screen has the line and the record button only (nothing is typed or attached).
    let typed = !play && !state.input.trim().is_empty();
    let busy = if play {
        state.play.thinking
    } else {
        state.busy
    };
    if !play {
        square(
            frame,
            &mut hits,
            Rect::new(area.x, bar_y - 1, side_w, 3),
            ("plus", &["+"]),
            THEME_ACCENT,
            Click::Attach,
            !busy_mic && !state.busy,
        );
    } else if phone_button() {
        // Pair a phone to record and review there: in the accent color while one is paired.
        square(
            frame,
            &mut hits,
            Rect::new(area.x, bar_y - 1, side_w, 3),
            ("phone", &["▯"]),
            if paired(state) {
                THEME_ACCENT
            } else {
                Color::Gray
            },
            Click::Pair,
            !busy_mic && !busy,
        );
    }
    let show_live = !play && !state.chat && (crate::audio::LIVE_CAPTURE || live_on);
    if show_live {
        square(
            frame,
            &mut hits,
            Rect::new(area.right() - 2 * side_w - 1, bar_y - 1, side_w, 3),
            if live_on {
                ("stop", &["■"])
            } else {
                ("live", &["◎"])
            },
            if live_on { THEME_RECORD } else { THEME_ACCENT },
            Click::Live,
            live_on || (!active && !state.busy && !typed),
        );
    }
    let (icon, color, action, enabled): ((&str, &[&str]), Color, Click, bool) = if active {
        (("stop", &["■"]), THEME_RECORD, Click::Record, true)
    } else if typed {
        (
            ("send", &["➤"]),
            THEME_ACCENT,
            Click::Key(KeyCode::Enter),
            !state.busy && !live_on,
        )
    } else {
        (
            ("mic", &["●"]),
            THEME_RECORD,
            Click::Record,
            !busy && !live_on,
        )
    };
    square(
        frame,
        &mut hits,
        Rect::new(area.right() - side_w, bar_y - 1, side_w, 3),
        icon,
        color,
        action,
        enabled,
    );
    let box_area = if play && !phone_button() {
        Rect::new(area.x, bar_y, area.width.saturating_sub(side_w + 1), 1)
    } else if show_live {
        Rect::new(
            area.x + side_w + 1,
            bar_y,
            area.width.saturating_sub(3 * side_w + 3),
            1,
        )
    } else {
        Rect::new(
            area.x + side_w + 1,
            bar_y,
            area.width.saturating_sub(2 * side_w + 2),
            1,
        )
    };
    let inner = box_area.width.saturating_sub(2) as usize;
    // The longest of these that fits the bar.
    let fitting = |choices: &[&'static str]| -> &'static str {
        choices
            .iter()
            .find(|text| text.chars().count() <= inner)
            .or(choices.last())
            .copied()
            .unwrap_or_default()
    };
    let line = if busy_mic && !crate::audio::LIVE_LEVEL {
        // A phone's recorder gives no live level, so there is no wave to draw: the timer
        // and what to do next.
        let timer = format!(
            " {} ",
            clock(
                state
                    .rec_started
                    .map_or(0.0, |at| at.elapsed().as_secs_f32())
            )
        );
        Line::from(vec![
            Span::styled(timer, Style::default().fg(THEME_RECORD)),
            Span::raw(if nerd_font() {
                fitting(&[
                    " Recording. Tap \u{f04d} to send it.",
                    " Tap \u{f04d} to send",
                    "",
                ])
            } else {
                fitting(&[" Recording. Tap ■ to send it.", " Tap ■ to send", ""])
            }),
        ])
    } else if busy_mic {
        // Recording or Live: the bar is the live voice, newest on the right, with a timer.
        const LEVELS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
        let timer = format!(
            " {} ",
            clock(
                state
                    .rec_started
                    .map_or(0.0, |at| at.elapsed().as_secs_f32())
            )
        );
        let room = inner.saturating_sub(timer.chars().count() + 1);
        let recent = &state.levels[state.levels.len().saturating_sub(room)..];
        let wave: String = std::iter::repeat_n('▁', room - recent.len())
            .chain(recent.iter().map(|l| {
                // The phone look: dots like the voice note's wave (blocks leave gaps there).
                if outline() {
                    ['⠂', '⠆', '⠇', '⡇'][bar(*l) as usize / 2]
                } else {
                    LEVELS[bar(*l) as usize]
                }
            }))
            .collect();
        Line::from(vec![
            Span::styled(timer, Style::default().fg(THEME_RECORD)),
            Span::styled(wave, Style::default().fg(THEME_RECORD)),
        ])
    } else if typed {
        let chars: Vec<char> = state.input.chars().collect();
        Line::from(format!(
            " {}▏",
            chars[chars.len().saturating_sub(inner.saturating_sub(1))..]
                .iter()
                .collect::<String>()
        ))
    } else if play {
        let hint = match (outline(), nerd_font()) {
            (true, true) => fitting(&[
                " Tap \u{f130}, and say it in your own words",
                " Tap \u{f130} to talk",
                "",
            ]),
            (true, false) => {
                fitting(&[" Tap ●, and say it in your own words", " Tap ● to talk", ""])
            }
            _ => fitting(&[
                " Hold Space, and say it in your own words",
                " Hold Space to talk",
                "",
            ]),
        };
        Line::from(Span::styled(hint, Style::default().fg(Color::DarkGray)))
    } else {
        let hint = if outline() {
            // The same symbol as on the record button (an icon with a Nerd Font).
            if nerd_font() {
                fitting(&[
                    " Tap \u{f130} to talk, or + for a recording",
                    " Tap \u{f130} to talk",
                    "",
                ])
            } else {
                fitting(&[" Tap ● to talk, or + for a recording", " Tap ● to talk", ""])
            }
        } else {
            fitting(&[
                " Hold Space to talk, Ctrl+L for live, or drop a recording",
                " Hold Space to talk, or Ctrl+L for live",
                " Hold Space to talk",
                "",
            ])
        };
        Line::from(Span::styled(hint, Style::default().fg(Color::DarkGray)))
    };
    // The typing bar is a fat rounded bubble: the text row plus half a row above and below,
    // with corners drawn as real pixels when the terminal can.
    let fill = surface();
    if outline_controls() {
        // The phone look: a round outline, red while recording.
        outline_box(
            frame,
            Rect::new(box_area.x, bar_y - 1, box_area.width, 3),
            if busy_mic {
                THEME_RECORD
            } else {
                Color::DarkGray
            },
        );
        frame.render_widget(
            Paragraph::new(line),
            Rect::new(box_area.x + 1, bar_y, box_area.width.saturating_sub(2), 1),
        );
    } else {
        frame.render_widget(
            Paragraph::new(line).style(Style::default().bg(fill)),
            box_area,
        );
    }
    if outline_controls() {
        // Drawn above.
    } else if slim_round() && box_area.width > 4 {
        pill_caps(frame, box_area.x, box_area.right() - 1, bar_y, fill);
    } else if box_area.width > 4 {
        let edge = (box_area.width - 2) as usize;
        for (row, half, top) in [(bar_y - 1, "▄", true), (bar_y + 1, "▀", false)] {
            frame.render_widget(
                Paragraph::new(half.repeat(edge)).style(Style::default().fg(fill)),
                Rect::new(box_area.x + 1, row, box_area.width - 2, 1),
            );
            let _ = top;
        }
        bar_ends(
            frame,
            box_area.x,
            box_area.right() - 1,
            bar_y,
            surface_rgb(),
        );
    }
    if lines {
        frame.render_widget(
            Paragraph::new("▁".repeat(area.width as usize))
                .style(Style::default().fg(Color::DarkGray)),
            Rect::new(area.x, bar_y - 2, area.width, 1),
        );
        frame.render_widget(
            Paragraph::new("▔".repeat(area.width as usize))
                .style(Style::default().fg(Color::DarkGray)),
            Rect::new(area.x, bar_y + 2, area.width, 1),
        );
    }
    if play {
        let top = area.y + 5;
        playground::draw(
            frame,
            state,
            Rect::new(
                area.x,
                top,
                area.width,
                bar_y.saturating_sub(2).saturating_sub(top),
            ),
            &mut hits,
        );
        return hits;
    }
    // Messages, newest at the bottom, sized to their text. What you sent is on the right in
    // the accent color; transcripts come in on the left. Clicking a transcript copies it.
    let banner = state.live.as_ref().and_then(|live| live.lag_banner());
    let top = area.y + 5;
    let mut y = if banner.is_some() {
        bar_y.saturating_sub(5)
    } else {
        bar_y.saturating_sub(4)
    };
    let top = top + 1;
    if let Some((wide, narrow)) = banner {
        let banner_y = if lines {
            bar_y.saturating_sub(3)
        } else {
            bar_y.saturating_sub(2)
        };
        let max_w = area.width as usize;
        let raw = if wide.chars().count() <= max_w {
            wide
        } else {
            narrow
        };
        let text = if raw.chars().count() > max_w {
            let mut s: String = raw.chars().take(max_w.saturating_sub(1)).collect();
            s.push('…');
            s
        } else {
            raw.to_owned()
        };
        let row = Rect::new(area.x, banner_y, area.width, 1);
        frame.render_widget(ratatui::widgets::Clear, row);
        frame.render_widget(
            Paragraph::new(text).alignment(Alignment::Center).style(
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(ratatui::style::Modifier::BOLD),
            ),
            row,
        );
    }
    let text_width = (area.width as usize * 3 / 4).clamp(20, 76);
    // A bubble. With image support its ends are truly round (drawn pixel by pixel) and it is
    // exactly as tall as its text; otherwise half-blocks soften the edges.
    let round = round_theme();
    let (accent, _) = theme_rgb();
    let bubble = |frame: &mut Frame,
                  y: u16,
                  lines: Vec<Line<'static>>,
                  inner: u16,
                  colors: (Color, Color),
                  right: bool| {
        let h = sat_u16(lines.len());
        let w = (inner + 4).min(area.width);
        let x = if right { area.right() - w } else { area.x };
        let (text, style, outer) = plate(frame, Rect::new(x, y, w, h), colors);
        frame.render_widget(
            Paragraph::new(lines)
                .alignment(Alignment::Right)
                .style(style)
                .block(Block::default().padding(ratatui::widgets::Padding::horizontal(1))),
            text,
        );
        outer
    };
    // Round bubbles sit one row apart; the half-block kind needs its padding rows too.
    let gap = if round.is_some() { 1 } else { 2 };
    if round.is_some() {
        y += 1;
    }
    if state.busy {
        y = y.saturating_sub(1);
        bubble(
            frame,
            y,
            vec![Line::from(thinking())],
            14,
            (Color::Reset, surface()),
            false,
        );
        y = y.saturating_sub(gap);
    }
    for (index, (mine, text)) in state.plain_log.iter().enumerate().rev() {
        let body = visual(&clean(text), text_width);
        let mut lines: Vec<Line> = body.lines().map(|l| Line::from(l.to_owned())).collect();
        let mut inner = sat_u16(body.lines().map(|l| l.chars().count()).max().unwrap_or(1));
        let voice = state.voices.get(&index);
        if let (Some(dark), Some(voice)) = (round, voice) {
            // Drawn with pixels: a fat, short bubble (see `draw_voice`).
            if y < top + 3 {
                break;
            }
            y -= 3;
            let w = VOICE_WIDTH.min(area.width);
            draw_voice(
                frame,
                &mut hits,
                state,
                (index, voice),
                Rect::new(area.right() - w, y, w, 3),
                (accent, dark),
            );
            y = y.saturating_sub(gap);
            continue;
        }
        // Without image support: play/pause, the wave in characters, and the time.
        if let Some(voice) = voice {
            if text.is_empty() {
                lines.clear();
            }
            lines.push(Line::from(voice_spans(state, index, voice)));
            inner = inner.max(sat_u16(PEAKS) + 8);
        }
        let h = sat_u16(lines.len().max(1));
        if y < top + h {
            break;
        }
        y -= h;
        let copied = state
            .copied
            .is_some_and(|(i, at)| i == index && at.elapsed().as_millis() < 1200);
        let colors = if *mine {
            (Color::Black, THEME_ACCENT)
        } else if copied {
            (THEME_ACCENT, surface())
        } else {
            (Color::Reset, surface())
        };
        let rect = bubble(frame, y, lines, inner, colors, *mine);
        if voice.is_some() {
            // The player is the bubble's last row: text starts two columns in.
            let row = rect.bottom() - if round.is_some() { 1 } else { 2 };
            let start = rect.right().saturating_sub(2 + sat_u16(PEAKS) + 8);
            hits.push(Hit {
                area: Rect::new(start, row, 3, 1),
                action: Click::VoiceToggle(index),
            });
            let peak_cols = sat_u16(PEAKS);
            for i in 0..peak_cols {
                hits.push(Hit {
                    area: Rect::new(start + 3 + i, row, 1, 1),
                    action: Click::VoiceSeek(index, i * 1000 / peak_cols),
                });
            }
        }
        if !*mine {
            hits.push(Hit {
                area: rect,
                action: Click::CopyAt(index),
            });
        }
        y = y.saturating_sub(gap);
    }
    hits
}
