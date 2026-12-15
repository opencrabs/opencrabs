//! Co-work picker: the terminal's session-scoped invite (#3450).
//!
//! `/cowork` opens this overlay instead of sending a prompt: mark the
//! sessions the other crab may read, Enter mints the `a2a:cowork` code and
//! lands the invite in the chat, Esc closes. The desktop's picker over the
//! same mark-menu flow is the mirror of this; both mint through the same
//! pairing store and both hand out the same link format.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};

use crate::tui::app::App;
use crate::tui::app::dialog_keys::{DialogScope, dialog_keys};
use crate::tui::render::theme::{self, Role};

pub(super) fn render_cowork_picker(f: &mut Frame, app: &App, area: Rect) {
    f.render_widget(Clear, area);

    let dim = Style::default().fg(theme::role(Role::GrayDim));
    let cursor = Style::default()
        .fg(theme::role(Role::Warning))
        .add_modifier(Modifier::BOLD);

    let mut lines: Vec<Line<'static>> = Vec::new();
    let picked_count;
    let rows_count;

    match app.cowork_pick.as_ref() {
        Some(pick) => {
            picked_count = pick.picked.len();
            rows_count = pick.rows.len();
            if pick.rows.is_empty() {
                lines.push(Line::from(Span::styled(
                    "No sessions on this crab yet: nothing to pick.",
                    dim,
                )));
            } else {
                lines.push(Line::from(Span::styled(
                    "read-only: the other crab sees the sessions you pick",
                    dim,
                )));
                lines.push(Line::default());
                for (i, (id, title)) in pick.rows.iter().enumerate() {
                    let (marker, style) = if i == pick.cursor {
                        ("▸ ", cursor)
                    } else {
                        ("  ", Style::default())
                    };
                    let tick = if pick.picked.contains(id) {
                        "[x] "
                    } else {
                        "[ ] "
                    };
                    let style = if pick.picked.contains(id) {
                        cursor
                    } else {
                        Style::default()
                    };
                    lines.push(Line::from(vec![
                        Span::styled(format!("{marker}{tick}"), style),
                        Span::styled(title.clone(), style),
                    ]));
                }
            }
        }
        // The mode is open with no pick behind it: nothing to render but
        // the frame is already cleared, so the dispatcher's close lands on
        // a clean screen.
        None => {
            picked_count = 0;
            rows_count = 0;
        }
    }

    let title = Line::from(format!(
        " 🤝 Co-work · {picked_count} of {rows_count} picked "
    ));
    let mut footer =
        crate::tui::render::hints::footer_line(" ", dialog_keys(DialogScope::CoworkPicker));
    footer.spans.push(Span::raw(" "));

    let block = Block::default()
        .borders(Borders::ALL)
        .title(title)
        .title_bottom(footer);
    f.render_widget(Paragraph::new(lines).block(block), area);
}
