use super::{Click, Hit, Screen};
use ratatui::{
    Frame,
    style::{Modifier, Style},
};

fn controls(hits: &[Hit]) -> impl Iterator<Item = Click> + '_ {
    hits.iter()
        .map(|h| h.action)
        .filter(|a| !matches!(a, Click::VoiceSeek(..)))
}
pub(super) fn advance(state: &mut Screen, hits: &[Hit], reverse: bool) {
    let mut actions: Vec<_> = controls(hits).collect();
    // The service icon and its optional language and privacy badges share one tab stop.
    actions.dedup();
    let current = actions.iter().position(|a| Some(*a) == state.focus);
    let next = if reverse {
        current.unwrap_or(actions.len()).checked_sub(1)
    } else {
        Some(current.map_or(0, |i| i + 1))
    };
    state.focus = next.and_then(|i| actions.get(i)).copied();
}
pub(super) fn highlight(frame: &mut Frame, state: &Screen, hits: &[Hit]) {
    tooltip(frame, state, hits);
    if let Some(hit) = hits.iter().find(|h| Some(h.action) == state.focus) {
        frame
            .buffer_mut()
            .set_style(hit.area, Style::default().add_modifier(Modifier::REVERSED));
    }
}
fn tooltip(frame: &mut Frame, state: &Screen, hits: &[Hit]) {
    use super::{Click::*, KeyCode, PlayClick, messages::Hover};
    use ratatui::{layout::Rect, widgets::Paragraph};
    if state.palette.is_some() {
        return;
    }
    let target = match state.focus {
        Some(action @ (Account | Service | SwitchModel)) => {
            hits.iter().find(|h| h.action == action)
        }
        _ => match state.hover {
            Some(Hover::Pointer { x, y, since, .. }) if since.elapsed().as_millis() >= 400 => {
                hits.iter().find(|h| h.area.contains((x, y).into()))
            }
            _ => None,
        },
    };
    let Some(hit) = target else { return };
    let account;
    let label = match hit.action {
        Account => {
            account = state.hub.summary();
            account.as_str()
        }
        Service => {
            let audio = state.attachment.is_some() || state.input.trim().is_empty();
            let privacy = if audio && state.hub.is_private() {
                " · Private Note"
            } else {
                ""
            };
            let route = if !state.hub.hosted
                && let Some(label) = state.hub.active_model_label()
            {
                format!("Local · {label}")
            } else {
                state.hub.route(audio, &state.input).to_owned()
            };
            account = format!("{route}{privacy} · Service and modes");
            &account
        }
        CancelTranscription if state.hub.batching() => "Stop after this file · Esc",
        CancelTranscription => "Cancel transcription · Esc",
        Commands => "Commands · Ctrl+K",
        Key(KeyCode::Esc) => "Close",
        Key(KeyCode::Char('r')) => "Refresh",
        Key(KeyCode::Enter) if hit.area.height == 3 => "Send",
        Live if super::live_active(state) => "Stop live transcription",
        Live => "Live · hold for reader",
        Record if super::recording(state) => "Stop recording",
        Record => "Record audio",
        Attach => "Attach audio",
        RemoveAttachment => "Remove attachment",
        Pair => "Pair phone",
        SwitchModel => {
            account = format!(
                "{} · Switch model",
                state.model_switch.as_deref().unwrap_or("Local")
            );
            &account
        }
        Mode if state.chat => "Switch to transcription",
        Mode => "Switch to chat",
        Compute => "Switch CPU / GPU",
        UpdateApp => "Update app",
        UpdateModel => "Download model",
        GetFont => "Install font",
        Play(PlayClick::Toggle) if state.play.view => "Back to conversation",
        Play(PlayClick::Toggle) => "Playground",
        Edit(_) => "Edit",
        Retry(_) => "Retry",
        Export(_) => "Export",
        CopyAt(_) if hit.area.width == 3 => "Copy",
        VoiceToggle(i)
            if state
                .voice_play
                .as_ref()
                .is_some_and(|p| p.index == i && !p.paused) =>
        {
            "Pause"
        }
        VoiceToggle(_) => "Play",
        _ => return,
    };
    let screen = frame.area();
    let w = super::sat_u16(label.chars().count() + 2).min(screen.width);
    let centered = (hit.area.x + hit.area.width / 2)
        .saturating_sub(w / 2)
        .min(screen.right() - w);
    let (left, row) = if hit.area.y <= 2 {
        let notice_rows = u16::from(!state.notice.is_empty());
        (centered, hit.area.bottom() + 1 + notice_rows)
    } else if hit.area.bottom() >= screen.bottom().saturating_sub(3) {
        (centered, hit.area.y.saturating_sub(1))
    } else {
        // Place the name beside the action strip, never over the transcript.
        let same_row = hits.iter().filter(|h| h.area.y == hit.area.y);
        let right = same_row
            .clone()
            .map(|h| h.area.right())
            .max()
            .unwrap_or_default();
        let left = same_row.map(|h| h.area.x).min().unwrap_or_default();
        let x = if screen.right().saturating_sub(right) > w {
            right + 1
        } else if left > w {
            left - w - 1
        } else {
            return;
        };
        (x, hit.area.y + hit.area.height / 2)
    };
    let rect = Rect::new(left, row, w, 1);
    if row >= screen.bottom() || hits.iter().any(|h| h.area.intersects(rect)) {
        return;
    }
    frame.render_widget(
        Paragraph::new(format!(" {label} ")).style(
            Style::default()
                .fg(super::THEME_ACCENT)
                .bg(super::surface()),
        ),
        rect,
    );
}
pub(super) fn active(state: &Screen, hits: &[Hit]) -> Option<Click> {
    state.focus.filter(|&a| controls(hits).any(|b| a == b))
}

#[cfg(test)]
mod tests {
    use super::super::KeyCode;
    use super::*;
    #[test]
    fn focus_cycles_past_seek_cells_and_ignores_stale_buttons() {
        let mut state = Screen::default();
        let hits = [
            Click::Attach,
            Click::VoiceSeek(1, 200),
            Click::Key(KeyCode::Enter),
        ]
        .map(|action| Hit {
            action,
            area: Default::default(),
        });
        advance(&mut state, &hits, false);
        assert_eq!(active(&state, &hits), Some(Click::Attach));
        assert_eq!(active(&state, &hits[1..]), None);
        advance(&mut state, &hits, false);
        assert_eq!(active(&state, &hits), Some(Click::Key(KeyCode::Enter)));
        advance(&mut state, &hits, false);
        assert_eq!(state.focus, None);
        advance(&mut state, &hits, true);
        assert_eq!(active(&state, &hits), Some(Click::Key(KeyCode::Enter)));
    }
}
