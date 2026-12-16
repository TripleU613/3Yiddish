use super::*;
use ratatui::{
    layout::Position,
    widgets::{BorderType, Clear, Wrap},
};

struct Choice {
    label: String,
    model: Option<client::models::PickerRow>,
    action: Action,
}

#[derive(Default)]
pub(super) struct Panel {
    title: String,
    pub body: String,
    choices: Vec<Choice>,
    selected: usize,
    scroll: u16,
    field: Option<(String, editor::Editor)>,
    pub confirm: Option<Action>,
    targets: Vec<(Rect, Action)>,
    bounds: Rect,
    max_scroll: u16,
}
impl Panel {
    pub fn confirming(mut self, a: Action) -> Self {
        self.confirm = Some(a);
        self
    }
    pub fn new(title: &str, body: &str) -> Self {
        Self {
            title: title.into(),
            body: body.into(),
            ..Self::default()
        }
    }
    pub fn info(title: &str, body: &str) -> Self {
        let mut p = Self::new(title, body);
        p.add("Account", Account);
        p
    }
    pub fn form(title: &str, body: &str, value: String, label: &str, action: Action) -> Self {
        let mut p = Self::new(title, body);
        p.field = Some((value, Default::default()));
        p.add(label, action);
        p
    }
    pub fn value(&self) -> String {
        self.field
            .as_ref()
            .map(|f| f.0.trim().to_owned())
            .unwrap_or_default()
    }
    pub fn add(&mut self, label: &str, action: Action) {
        self.choices.push(Choice {
            label: label.to_owned(),
            model: None,
            action,
        });
    }
    pub fn add_model(&mut self, row: client::models::PickerRow, action: Action) {
        self.choices.push(Choice {
            label: row.name.clone(),
            model: Some(row),
            action,
        });
    }
    pub fn toggle(&mut self, label: &str, on: bool, action: Action) {
        self.add(
            &format!("{}  ·  {}", label, if on { "On" } else { "Off" }),
            action,
        )
    }
    fn step(&mut self, down: bool) {
        if self.max_scroll > 0 && self.choices.len() <= 1 {
            self.scroll = if down {
                self.scroll.saturating_add(1).min(self.max_scroll)
            } else {
                self.scroll.saturating_sub(1)
            };
        } else {
            self.selected = if down {
                (self.selected + 1).min(self.choices.len().saturating_sub(1))
            } else {
                self.selected.saturating_sub(1)
            };
        }
    }
    pub fn input(&mut self, event: Event) -> Option<Action> {
        match event {
            Event::Key(k) if k.kind != KeyEventKind::Release => match k.code {
                KeyCode::Esc => return Some(Close),
                KeyCode::Char('v') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                    if let Some((text, editor)) = &mut self.field
                        && let Some(v) = clipboard_text()
                    {
                        editor.insert(text, &v)
                    }
                }
                KeyCode::Enter => return self.choices.get(self.selected).map(|r| r.action),
                KeyCode::Tab | KeyCode::Down => self.step(true),
                KeyCode::BackTab | KeyCode::Up => self.step(false),
                KeyCode::PageDown => {
                    self.scroll = self.scroll.saturating_add(4).min(self.max_scroll)
                }
                KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(4),
                _ => {
                    if let Some((text, editor)) = &mut self.field {
                        editor.key(text, k);
                    }
                }
            },
            Event::Paste(v) => {
                if let Some((text, editor)) = &mut self.field {
                    // tmux can use CR for pasted line separators.
                    let normalized = v.replace("\r\n", "\n").replace('\r', "\n");
                    editor.insert(text, &normalized);
                }
            }
            Event::Mouse(m) => {
                let pos = Position::new(m.column, m.row);
                match m.kind {
                    MouseEventKind::ScrollDown => self.step(true),
                    MouseEventKind::ScrollUp => self.step(false),
                    MouseEventKind::Down(MouseButton::Left) if !self.bounds.contains(pos) => {
                        return Some(Close);
                    }
                    MouseEventKind::Down(MouseButton::Left) | MouseEventKind::Moved => {
                        if let Some((_, a)) = self.targets.iter().find(|(r, _)| r.contains(pos)) {
                            if m.kind != MouseEventKind::Moved {
                                return Some(*a);
                            }
                            if let Some(i) = self.choices.iter().position(|r| r.action == *a) {
                                self.selected = i
                            }
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        None
    }
    pub fn draw(&mut self, f: &mut Frame, dismissible: bool) {
        let area = f.area();
        f.render_widget(Clear, area);
        self.targets.clear();
        if area.width < 20 || area.height < 9 {
            f.render_widget(Paragraph::new("Expand window"), area);
            return;
        }
        let w = area.width.min(64);
        let inner = w - 4;
        let details = clean(&self.body);
        let rows: Vec<String> = details
            .lines()
            .flat_map(|l| {
                textwrap::wrap(l, usize::from(inner))
                    .into_iter()
                    .map(|v| v.into_owned())
            })
            .collect();
        let field = if self.field.is_some() {
            if area.height >= 15 { 3 } else { 1 }
        } else {
            0
        };
        let available = area.height.saturating_sub(3 + field);
        let max_lines = sat_u16(rows.len()).min(12);
        let gap = u16::from(max_lines > 0);
        let buttons = sat_u16(self.choices.len()).min(available.saturating_sub(gap));
        let lines = max_lines.min(available.saturating_sub(gap + buttons));
        self.max_scroll = sat_u16(rows.len()).saturating_sub(lines);
        self.scroll = self.scroll.min(self.max_scroll);
        let height = (3 + gap + lines + field + buttons).min(area.height);
        let r = Rect::new((area.width - w) / 2, (area.height - height) / 2, w, height);
        self.bounds = r;
        let bg = Style::default().bg(surface());
        let accent = bg.fg(THEME_ACCENT);
        f.render_widget(
            Block::bordered()
                .border_type(BorderType::Rounded)
                .style(bg)
                .border_style(accent),
            r,
        );
        let row = |dy| Rect::new(r.x + 2, r.y + dy, inner, 1);
        f.render_widget(
            Paragraph::new(clean(&self.title)).style(accent.add_modifier(Modifier::BOLD)),
            Rect::new(r.x + 2, r.y + 1, inner - 3, 1),
        );
        if dismissible {
            let close = Rect::new(r.right() - 4, r.y + 1, 3, 1);
            f.render_widget(Paragraph::new(" × ").style(accent), close);
            self.targets.push((close, Close));
        }
        let body = rows
            .iter()
            .skip(self.scroll.into())
            .take(lines.into())
            .cloned()
            .collect::<Vec<_>>()
            .join("\n");
        f.render_widget(
            Paragraph::new(visual(&body, inner.into()))
                .style(bg)
                .wrap(Wrap { trim: false }),
            Rect::new(r.x + 2, r.y + 2, inner, lines),
        );
        if self.max_scroll > 0 {
            f.render_widget(
                Paragraph::new("↕").style(accent),
                Rect::new(r.right() - 2, r.y + 2, 1, 1),
            );
        }
        if let Some((text, editor)) = &self.field {
            f.render_widget(
                Paragraph::new(editor.lines(text, (inner - 1).into(), field.into()))
                    .style(Style::default().bg(Color::Reset)),
                Rect::new(r.x + 2, r.y + 2 + lines, inner, field),
            );
        }
        if usize::from(buttons) < self.choices.len() {
            f.render_widget(
                Paragraph::new("↕").style(accent),
                Rect::new(r.right() - 1, r.bottom() - 2, 1, 1),
            );
        }
        let first = (self.selected + 1).saturating_sub(buttons.into());
        let muted = bg.add_modifier(Modifier::DIM);
        for (i, choice) in self
            .choices
            .iter()
            .enumerate()
            .skip(first)
            .take(buttons.into())
        {
            let rect = row(2 + gap + lines + field + sat_u16(i - first));
            let is_sel = i == self.selected;
            let (prefix, style) = if is_sel {
                (
                    " › ",
                    accent.add_modifier(Modifier::BOLD | Modifier::REVERSED),
                )
            } else {
                ("   ", bg)
            };
            f.render_widget(Block::default().style(style), rect);
            if let Some(model) = &choice.model {
                let cols = usize::from(inner.saturating_sub(3));
                let (left, right) = client::models::format_tui_row(model, cols);
                let rw = sat_u16(right.chars().count());
                let lw = rect.width.saturating_sub(if rw > 0 { rw + 1 } else { 0 });
                f.render_widget(
                    Paragraph::new(format!("{prefix}{left}")).style(if !is_sel && model.active {
                        accent.add_modifier(Modifier::BOLD)
                    } else {
                        style
                    }),
                    Rect::new(rect.x, rect.y, lw, 1),
                );
                if rw > 0 {
                    let rstyle = if is_sel {
                        style
                    } else if model.active {
                        accent.add_modifier(Modifier::BOLD)
                    } else {
                        muted
                    };
                    f.render_widget(
                        Paragraph::new(right).right_aligned().style(rstyle),
                        Rect::new(rect.right().saturating_sub(rw), rect.y, rw, 1),
                    );
                }
            } else {
                f.render_widget(
                    Paragraph::new(format!("{prefix}{}", clean(&choice.label))).style(style),
                    rect,
                );
            }
            self.targets.push((rect, choice.action));
        }
    }
}
