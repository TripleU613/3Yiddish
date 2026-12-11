use super::{
    Click, Hit, Screen, THEME_ACCENT, THEME_RECORD, outline_controls, pill_caps, sat_u16,
    slim_round,
};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::Line,
    widgets::Paragraph,
};

/// Pair phone is offered on computers; on a phone the app is already on the phone.
pub(super) fn phone_button() -> bool {
    cfg!(not(target_os = "android"))
}

/// Is a phone's page being served right now?
pub(super) fn paired(state: &Screen) -> bool {
    state.pair.as_ref().is_some_and(|p| p["active"] == true)
}

/// The modules of the QR code for `text`, light border included: `true` is a dark module.
/// The text is sent in capitals: a code of capitals and digits is small enough for a
/// terminal (web addresses do not mind).
pub(super) fn qr_modules(text: &str) -> Option<Vec<Vec<bool>>> {
    use qrcode::{Color as Module, EcLevel, QrCode};
    let text = text.to_uppercase();
    let small = QrCode::with_error_correction_level(&text, EcLevel::L).ok()?;
    // The sturdier code when it is no bigger.
    let code = QrCode::with_error_correction_level(&text, EcLevel::M)
        .ok()
        .filter(|code| code.width() == small.width())
        .unwrap_or(small);
    const QUIET: usize = 2;
    let (n, modules) = (code.width(), code.to_colors());
    let size = n + 2 * QUIET;
    Some(
        (0..size)
            .map(|y| {
                (0..size)
                    .map(|x| {
                        (QUIET..n + QUIET).contains(&x)
                            && (QUIET..n + QUIET).contains(&y)
                            && modules[(y - QUIET) * n + (x - QUIET)] == Module::Dark
                    })
                    .collect()
            })
            .collect(),
    )
}

/// A QR code as rows of half blocks (two modules per row), see-through: only the light
/// modules are drawn, in gray, and the dark ones are left empty, so the terminal's own
/// background (the wallpaper) is the code's dark. No box is filled in behind it.
pub(super) fn qr_lines(text: &str) -> Option<Vec<Line<'static>>> {
    let modules = qr_modules(text)?;
    let light = |x: usize, y: usize| !modules.get(y).is_some_and(|row| row[x]);
    let style = Style::default().fg(Color::Gray).bg(Color::Reset);
    Some(
        (0..modules.len())
            .step_by(2)
            .map(|y| {
                let row: String = (0..modules.len())
                    .map(|x| match (light(x, y), light(x, y + 1)) {
                        (true, true) => '█',
                        (true, false) => '▀',
                        (false, true) => '▄',
                        (false, false) => ' ',
                    })
                    .collect();
                Line::styled(row, style)
            })
            .collect(),
    )
}

/// The pairing view, in place of the chat: the QR code to scan, the address in words, whether
/// the phone is there, and Back / Unpair. Beside each other on a wide window, stacked on a
/// tall one; where the code cannot be shown whole it is left out (a cut code cannot be
/// scanned) and the address stays.
pub(super) fn draw_pair(frame: &mut Frame, state: &Screen, area: Rect, hits: &mut Vec<Hit>) {
    let pair = state.pair.as_ref();
    let field = |name: &str| pair.and_then(|p| p[name].as_str()).unwrap_or_default();
    let active = paired(state);
    let url = field("url");
    let qr = if active { qr_lines(url) } else { None };
    let (qr_w, qr_h) = qr.as_ref().map_or((0, 0), |lines| {
        (sat_u16(lines[0].width()), sat_u16(lines.len()))
    });
    // Beside the code when both fit; else under it; else the words alone.
    let beside = qr_w > 0 && area.width >= qr_w + 3 + 30 && area.height >= qr_h;
    let text_w = if beside {
        (area.width - qr_w - 3).min(46)
    } else {
        area.width.min(56)
    } as usize;
    // Gray, not the darker one: these words sit on the bare wallpaper.
    let dim = Style::default().fg(Color::Gray);
    let accent = Style::default().fg(THEME_ACCENT);
    // The words, each with how much it matters (0: always shown). On a small window the
    // least needed go first: blank rows, the count, the kind of link, advice, the note.
    let mut text: Vec<(u8, Line)> = vec![(
        0,
        Line::styled("Pair phone", Style::default().add_modifier(Modifier::BOLD)),
    )];
    let wrapped = |text: &mut Vec<(u8, Line)>, rank: u8, words: &str, style: Style| {
        for line in textwrap::wrap(words, text_w.max(8)) {
            text.push((rank, Line::styled(line.into_owned(), style)));
        }
    };
    if !active {
        wrapped(
            &mut text,
            0,
            if state.pair_busy || pair.is_none() {
                "Opening a link for the phone…"
            } else {
                "No phone is paired."
            },
            dim,
        );
    } else {
        if pair.is_some_and(|p| p["connected"] == true) {
            wrapped(&mut text, 0, "● Phone connected", accent);
        } else {
            wrapped(
                &mut text,
                0,
                "○ Waiting for the phone: scan the code",
                Style::default(),
            );
        }
        let (takes, goal) = (
            pair.and_then(|p| p["takes"].as_u64()).unwrap_or(0),
            pair.and_then(|p| p["goal"].as_u64()).unwrap_or(100),
        );
        // A contributor's count has no goal.
        let count = match (goal, takes) {
            (0, 1) => "1 take done".to_owned(),
            (0, _) => format!("{takes} takes done"),
            _ => format!("{takes} of {goal} takes done"),
        };
        wrapped(&mut text, 5, &count, dim);
        text.push((6, Line::raw("")));
        wrapped(
            &mut text,
            4,
            match field("transport") {
                "tailscale-https" => "Secure link over Tailscale.",
                "tailscale-http" => {
                    "Plain link over Tailscale: the phone records with its own recorder."
                }
                _ => "Plain link on this network: the phone records with its own recorder.",
            },
            dim,
        );
        for line in field("hint").lines() {
            wrapped(&mut text, 3, line, Style::default().fg(THEME_RECORD));
        }
        text.push((6, Line::raw("")));
        // The address in words; too long for one row, it breaks before the code.
        match url.trim_end_matches('/').rsplit_once('/') {
            Some((origin, code)) if url.chars().count() > text_w => {
                wrapped(&mut text, 0, &format!("{origin}/"), Style::default());
                wrapped(&mut text, 0, &format!("{code}/"), Style::default());
            }
            _ => wrapped(&mut text, 0, url, Style::default()),
        }
    }
    let stacked = !beside && qr_w > 0 && area.width >= qr_w && {
        let needed = qr_h + 1 + sat_u16(text.len()) + 2;
        area.height >= needed
    };
    if !beside && !stacked && qr_w > 0 {
        text.push((6, Line::raw("")));
        wrapped(
            &mut text,
            2,
            "Make the window bigger to see the QR code.",
            dim,
        );
    }
    // Two rows are kept for the buttons.
    let room = area.height.saturating_sub(2) as usize;
    while text.len() > room {
        let Some(least) = text.iter().map(|(rank, _)| *rank).max().filter(|r| *r > 0) else {
            break;
        };
        text.retain(|(rank, _)| *rank != least);
    }
    let text: Vec<Line> = text.into_iter().map(|(_, line)| line).collect();
    // The buttons sit under the words, one row.
    let buttons: &[(&str, Click)] = if active {
        &[("Back", Click::PairBack), ("Unpair", Click::Unpair)]
    } else {
        &[("Back", Click::PairBack)]
    };
    let text_h = sat_u16(text.len()).saturating_add(2).min(area.height);
    let text_block_w = sat_u16(text.iter().map(|l| l.width()).max().unwrap_or(0).max(16));
    let (text_x, text_y) = if beside {
        let total = qr_w + 3 + text_block_w;
        let x = area.x + area.width.saturating_sub(total) / 2;
        let qr_y = area.y + (area.height - qr_h) / 2;
        frame.render_widget(
            Paragraph::new(qr.clone().unwrap_or_default()),
            Rect::new(x, qr_y, qr_w, qr_h),
        );
        (
            x + qr_w + 3,
            area.y + area.height.saturating_sub(text_h) / 2,
        )
    } else if stacked {
        let total = qr_h + 1 + text_h;
        let y = area.y + (area.height - total) / 2;
        frame.render_widget(
            Paragraph::new(qr.clone().unwrap_or_default()),
            Rect::new(area.x + (area.width - qr_w) / 2, y, qr_w, qr_h),
        );
        (
            area.x + area.width.saturating_sub(text_block_w) / 2,
            y + qr_h + 1,
        )
    } else {
        (
            area.x + area.width.saturating_sub(text_block_w) / 2,
            area.y + area.height.saturating_sub(text_h) / 2,
        )
    };
    let rows = text_h.saturating_sub(2);
    frame.render_widget(
        Paragraph::new(text.into_iter().take(rows as usize).collect::<Vec<_>>()),
        Rect::new(
            text_x,
            text_y,
            text_block_w.min(area.right().saturating_sub(text_x)),
            rows,
        ),
    );
    let mut x = text_x;
    let y = text_y + rows + 1;
    if y >= area.bottom() {
        return;
    }
    for (label, action) in buttons {
        let chip = format!(" {label} ");
        let w = sat_u16(chip.chars().count());
        if x + w > area.right() {
            break;
        }
        let rect = Rect::new(x, y, w, 1);
        let fill = if *action == Click::Unpair {
            THEME_RECORD
        } else {
            THEME_ACCENT
        };
        if outline_controls() {
            // The phone look has no filled shapes: the label in its color, in brackets.
            frame.render_widget(
                Paragraph::new(format!("[{label}]")).style(Style::default().fg(fill)),
                rect,
            );
        } else {
            frame.render_widget(
                Paragraph::new(chip).style(Style::default().fg(Color::Black).bg(fill)),
                rect,
            );
            if slim_round() {
                pill_caps(frame, x, x + w - 1, y, fill);
            }
        }
        hits.push(Hit {
            area: rect,
            action: *action,
        });
        x += w + 2;
    }
}
