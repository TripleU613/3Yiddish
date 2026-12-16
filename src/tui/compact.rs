use super::*;
/// Narrow split panes use a single row of text controls.
pub(super) fn draw(f: &mut Frame, s: &Screen) -> Vec<Hit> {
    let area = f.area();
    let mut hits = vec![];
    let row = |y| Rect::new(0, y, area.width, 1);
    let width = usize::from(area.width);
    let mode = if s.chat {
        "Chat".to_owned()
    } else if !s.hub.hosted && s.hub.active_model_label().is_some() {
        three_yiddish_client::models::active_chip_label(
            false,
            s.hub.active_model_label(),
            "Transcribe",
            width < 46,
        )
    } else {
        "Transcribe".to_owned()
    };
    let title = if let Some(live) = &s.live {
        let label = live.status_label();
        if label.chars().count() + mode.len() + 9 <= width {
            format!("{mode} · {label}")
        } else if label.chars().count() + 6 <= width {
            label.to_owned()
        } else {
            "Audio skipped".to_owned()
        }
    } else if let Some(job) = &s.pending {
        format!(
            "Transcribing  {}",
            clock(job.started.elapsed().as_secs_f32())
        )
    } else if s.busy {
        format!("{mode} · working…")
    } else if s.history.offset > 0 {
        format!("{mode} · History")
    } else {
        mode.to_owned()
    };
    let color = if s
        .live
        .as_ref()
        .is_some_and(|l| l.pace == live::LivePace::Skipping)
    {
        THEME_RECORD
    } else {
        THEME_ACCENT
    };
    f.render_widget(
        Paragraph::new(title).style(Style::default().fg(color)),
        row(0),
    );
    if s.hub.hosted && !live_active(s) {
        if let Some(sec) = s.hub.elapsed() {
            f.render_widget(
                Paragraph::new(format!("{} {}", s.hub.status(), clock(sec)))
                    .style(Style::default().fg(THEME_ACCENT)),
                row(0),
            );
        } else {
            f.render_widget(ratatui::widgets::Clear, row(0));
            super::hub::header(f, s, &mut hits, row(0), 0);
        }
    }
    if (!s.hub.hosted || live_active(s) || s.notice.is_empty())
        && (crate::audio::LIVE_CAPTURE || live_active(s))
        && !s.busy
        && !recording(s)
        && s.correction.is_none()
    {
        let button = Rect::new(
            area.right() - 6,
            u16::from(s.hub.hosted && !live_active(s)),
            6,
            1,
        );
        let style = Style::default().fg(THEME_ACCENT);
        let style = if s.over(button) {
            style.add_modifier(Modifier::REVERSED)
        } else {
            style
        };
        f.render_widget(
            Paragraph::new(if live_active(s) { " Stop " } else { " Live " }).style(style),
            button,
        );
        hits.push(Hit {
            area: button,
            action: Click::Live,
        });
    }
    if !s.notice.is_empty() {
        f.render_widget(Paragraph::new(clean(&s.notice)), row(1));
    } else if !s.hub.hosted
        && !s.busy
        && !recording(s)
        && !live_active(s)
        && s.correction.is_none()
        && let Some((action, _)) = offer(s)
    {
        let label = match action {
            Click::UpdateModel if s.model_update.as_deref() == Some("first") => {
                "↓ Get speech model"
            }
            Click::UpdateModel => "↓ Update speech model",
            Click::UpdateApp => "↓ Update app",
            _ => "↓ Install font",
        };
        let rect = Rect::new(0, 1, sat_u16(label.chars().count()), 1);
        let mut style = Style::default().fg(THEME_ACCENT);
        if s.over(rect) {
            style = style.add_modifier(Modifier::REVERSED);
        }
        f.render_widget(Paragraph::new(label).style(style), rect);
        hits.push(Hit { area: rect, action });
    }
    let input = if s.correction.is_some() {
        Vec::new()
    } else if recording(s) || live_active(s) {
        vec![super::voice::meter(s, width)]
    } else if let Some(path) = &s.attachment {
        vec![super::draw::attachment_line(
            s,
            path,
            Rect::new(0, area.height - 2, 3, 1),
            &mut hits,
        )]
    } else {
        if s.input.is_empty() {
            vec![Line::styled(
                "▏Audio or text",
                Style::default().fg(Color::DarkGray),
            )]
        } else {
            s.editor.lines(&s.input, width - 1, 3)
        }
    };
    let mut y = area.height - 1 - sat_u16(input.len());
    f.render_widget(
        Paragraph::new(input).style(Style::default().bg(surface())),
        Rect::new(0, y, area.width, area.height - 1 - y),
    );
    if let Some(reader) = s.live.as_ref().and_then(|l| l.reader.as_ref()) {
        reader.draw(
            f,
            Rect::new(0, 2, area.width, y.saturating_sub(2)),
            !s.rain_off,
        );
        return hits;
    }
    if s.busy && s.history.offset == 0 && y > 2 {
        y -= 1;
        let text = visual(s.preview.visible(), width);
        let line = if text.is_empty() {
            Line::from(thinking::fallback())
        } else {
            Line::from(text.lines().last().unwrap_or_default().to_owned())
        };
        f.render_widget(
            Paragraph::new(line)
                .right_aligned()
                .style(Style::default().fg(THEME_ACCENT)),
            row(y),
        );
    }
    let mut skip = s.history.offset;
    let mut visible = 0;
    for (i, (mine, text)) in s.plain_log.iter().enumerate().rev() {
        if y <= 2 {
            break;
        }
        let mut layout = transcript::Layout::new(s, i, &clean(text), width - 4);
        let audio = s.voices.get(&i);
        if let Some(v) = audio {
            layout.lines = vec![Line::from(format!("▶ {}", clock(v.seconds)))];
        }
        let count = layout.lines.len().max(1);
        if skip >= count && i != 0 {
            skip -= count;
            continue;
        }
        if skip >= count {
            s.history.limit.set(s.history.offset - (skip - count + 1));
            skip = count - 1;
        }
        layout.lines.truncate(count - skip);
        skip = 0;
        let n = sat_u16(layout.lines.len()).min(y - 2);
        let first = layout.lines.len() - usize::from(n);
        y -= n;
        visible += usize::from(n);
        let rect = Rect::new(0, y, area.width, n);
        f.render_widget(
            Paragraph::new(layout.lines[first..].to_vec())
                .right_aligned()
                .block(Block::default().padding(ratatui::widgets::Padding::horizontal(2)))
                .style(Style::default().fg(if *mine { THEME_ACCENT } else { Color::Reset })),
            rect,
        );
        if audio.is_some() {
            if s.over(rect) {
                f.buffer_mut()
                    .set_style(rect, Style::default().add_modifier(Modifier::REVERSED));
            }
            hits.push(Hit {
                area: rect,
                action: Click::VoiceToggle(i),
            });
        } else if s.tracks.contains_key(&i) || s.edit_mode {
            layout.hits(&mut hits, i, rect, y, first, n);
        } else {
            hits.push(Hit {
                area: rect,
                action: Click::CopyAt(i),
            });
        }
    }
    if s.correction.is_none() {
        toolbar(f, s, &mut hits, row(area.bottom() - 1));
    }
    if let Some(edit) = &s.correction {
        edit.controls(f, &mut hits, area, area.bottom() - 1);
    }
    s.history.visible.set(visible.max(1));
    hits
}

fn toolbar(f: &mut Frame, s: &Screen, hits: &mut Vec<Hit>, row: Rect) {
    let mut button = |x, text: &str, action, color| {
        let area = Rect::new(x, row.y, sat_u16(text.chars().count()), 1);
        let mut style = Style::default().fg(color);
        if s.over(area) {
            style = style.add_modifier(Modifier::REVERSED);
        }
        f.render_widget(Paragraph::new(text).style(style), area);
        hits.push(Hit { area, action });
    };
    button(0, " Menu ", Click::Commands, THEME_ACCENT);
    if s.pending.is_some() || s.hub.submitting() {
        button(
            row.right() - 10,
            " ■ Cancel ",
            Click::CancelTranscription,
            THEME_RECORD,
        );
    } else if recording(s) {
        button(row.right() - 8, " ■ Stop ", Click::Record, THEME_RECORD);
    } else if !s.busy && !live_active(s) {
        button(7, " + File ", Click::Attach, THEME_ACCENT);
        if s.attachment.is_some() || !s.input.trim().is_empty() {
            button(
                row.right() - 8,
                " Send ➤ ",
                Click::Key(KeyCode::Enter),
                THEME_ACCENT,
            );
        } else {
            button(row.right() - 8, " ● Rec  ", Click::Record, THEME_RECORD);
        }
    }
}
