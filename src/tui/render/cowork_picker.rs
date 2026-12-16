//! Co-work picker: the terminal's session-scoped invite (#3450).
//!
//! `/cowork` opens this overlay instead of sending a prompt: mark the
//! sessions the other crab may read, Enter mints the `a2a:cowork` code and
//! lands the invite in the chat, Esc closes. Sessions with topics nest
//! their topics under them (#3452): the disclosure opens the fold, space on
//! the session marks the whole group, space on a topic marks it alone. The
//! desktop's picker over the same mark-menu flow is the mirror of this;
//! both mint through the same pairing store and both hand out the same
//! link format.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};

use crate::tui::app::App;
use crate::tui::app::cowork_picker::GroupMark;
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
    let total_count;

    match app.cowork_pick.as_ref() {
        Some(pick) => {
            picked_count = pick.picked.len();
            total_count = pick.total_ids();
            if pick.rows.is_empty() {
                lines.push(Line::from(Span::styled(
                    "No sessions on this crab yet: nothing to pick.",
                    dim,
                )));
            } else {
                lines.push(Line::from(Span::styled(
                    "read-only: the other crab sees the sessions and topics you pick",
                    dim,
                )));
                lines.push(Line::default());
                let tick_style = |marked: bool, on_cursor: bool| {
                    if marked || on_cursor {
                        cursor
                    } else {
                        Style::default()
                    }
                };
                for (v_idx, (row_index, topic_index)) in pick.visible().iter().enumerate() {
                    let row = &pick.rows[*row_index];
                    let on_cursor = v_idx == pick.cursor;
                    let mark = pick.group_mark(*row_index);
                    let tick = match mark {
                        GroupMark::Whole => "[x] ",
                        GroupMark::Mixed => "[~] ",
                        GroupMark::Zero => "[ ] ",
                    };
                    // The disclosure only names itself on a session with
                    // topics; a topicless row keeps the column blank so the
                    // ticks stay aligned.
                    let fold = if row.topics.is_empty() {
                        "  ".to_string()
                    } else if pick.expanded.contains(&row.id) {
                        "▾ ".to_string()
                    } else {
                        "▸ ".to_string()
                    };
                    let style = tick_style(mark != GroupMark::Zero, on_cursor);
                    lines.push(Line::from(vec![
                        Span::styled(format!("{fold}{tick}"), style),
                        Span::styled(row.title.clone(), style),
                    ]));
                    if let Some(t) = topic_index {
                        let (id, title) = &row.topics[*t];
                        let ticked = pick.picked.contains(id);
                        let t_style = tick_style(ticked, false);
                        lines.push(Line::from(vec![
                            Span::styled(
                                format!("    [{}] ", if ticked { "x" } else { " " }),
                                t_style,
                            ),
                            Span::styled(title.clone(), t_style),
                        ]));
                    }
                }
            }
        }
        // The mode is open with no pick behind it: nothing to render but
        // the frame is already cleared, so the dispatcher's close lands on
        // a clean screen.
        None => {
            picked_count = 0;
            total_count = 0;
        }
    }

    let title = Line::from(format!(
        " 🤝 Co-work · {picked_count} of {total_count} picked "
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
