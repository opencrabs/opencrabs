//! Compact `/cd` directory picker, drawn as a window-level modal (#3288).

use super::*;
use opencrabs::ui_core::card::concentric_radius;

/// The card and its list, measured from the live window rather than fixed to a
/// desktop size. The scrim reserves `p_6` on every side, or 3rem in total.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DirectoryCardBox {
    pub(crate) width: f32,
    pub(crate) body_height: f32,
    pub(crate) max_height: f32,
}

pub(crate) fn directory_card_box(rem: f32, viewport_w: f32, viewport_h: f32) -> DirectoryCardBox {
    let margin = 3.0 * rem;
    let width = (42.0 * rem).min((viewport_w - margin).max(0.0));
    let max_height = (36.0 * rem).min((viewport_h - margin).max(0.0));
    // Worst-case chrome: the two header lines, card padding, both gaps, the
    // position line and the key hints wrapped to three lines on a narrow or
    // zoomed card. Budgeting less lets the shell's shrinking wrapper clip the
    // bottom of the list's scroll box, and the last entry then sits where no
    // scroll offset can bring it on screen.
    let body_height = (24.0 * rem).min((max_height - 14.0 * rem).max(0.0));
    DirectoryCardBox {
        width,
        body_height,
        max_height,
    }
}

impl Dashboard {
    pub(crate) fn directory_modal(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let shown = palette::current();
        let viewport = window.viewport_size();
        let card = directory_card_box(
            self.rem,
            f32::from(viewport.width),
            f32::from(viewport.height),
        );
        let last = self.cd_entries.len().saturating_sub(1);
        let current = self.cd_selected.min(last);
        let cd_scroll = self.cd_scroll.clone();
        let mut list = div().flex().flex_col().gap_1().w_full();
        for (index, path) in self.cd_entries.iter().enumerate() {
            let parent = path.ends_with("..");
            let name = if parent {
                "..".to_string()
            } else {
                path.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("?")
                    .to_string()
            };
            let selected = index == current;
            let row = div()
                .id(SharedString::from(format!("cd-row-{index}")))
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .w_full()
                .px_3()
                .py_2()
                .rounded(px(concentric_radius(6.0)))
                .border_1()
                .border_color(rgb(if selected { shown.track } else { shown.bg }))
                .bg(rgb(if selected { shown.panel_hi } else { shown.bg }))
                .cursor_pointer()
                .hover(|d| d.bg(rgb(shown.panel_hi)).border_color(rgb(shown.track)))
                .on_click(cx.listener(move |this, _ev, _window, cx| {
                    this.cd_selected = index;
                    this.cd_descend(index, cx);
                }))
                .child(
                    div()
                        .flex_none()
                        .w(px(3.0))
                        .h(px(16.0))
                        .rounded(px(2.0))
                        .when(selected, |marker| marker.bg(rgb(shown.accent))),
                )
                .child(
                    text(name, Size::Sm, shown.text)
                        .flex_1()
                        .min_w_0()
                        .truncate(),
                )
                .child(text(
                    if parent { "up" } else { "open" },
                    Size::Xs,
                    shown.text_muted,
                ));
            list = list.child(row);
        }
        if self.cd_entries.is_empty() {
            // Three different emptinesses, kept apart (#3312): a read in
            // flight, the host's refusal, and a directory with nothing inside
            // it. Painting all three as "no subdirectories" is how a peer
            // ends up believing a host said yes.
            let (message, colour) = if self.cd_loading {
                (
                    match &self.cd_host {
                        Some(host) => format!("reading {host}'s folders..."),
                        None => "reading...".to_string(),
                    },
                    shown.text_muted,
                )
            } else if let Some(error) = &self.cd_error {
                (error.clone(), shown.red)
            } else {
                ("no subdirectories".to_string(), shown.text_muted)
            };
            list = list.child(div().p_3().child(text(message, Size::Sm, colour)));
        }

        let path_header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .w_full()
            .p_3()
            .border_b_1()
            .border_color(rgb(shown.track))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(text("Browsing", Size::Xs, shown.text_faint))
                    .child(
                        text(
                            SharedString::from(self.cd_dir.display().to_string()),
                            Size::Sm,
                            shown.text,
                        )
                        .max_w_full()
                        .truncate(),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .px_2()
                    .py_1()
                    .rounded(px(concentric_radius(6.0)))
                    .border_1()
                    .border_color(rgb(shown.track))
                    .child(text(
                        if self.cd_show_hidden {
                            "hidden on"
                        } else {
                            "hidden off"
                        },
                        Size::Xs,
                        shown.text_muted,
                    )),
            )
            // Whose tree this is (#3312). Without it a reader cannot tell a
            // host's folders from this machine's, which is the whole confusion
            // the remote arm exists to remove.
            .when(self.cd_host.is_some(), |header| {
                header.child(
                    div()
                        .flex_none()
                        .px_2()
                        .py_1()
                        .rounded(px(concentric_radius(6.0)))
                        .border_1()
                        .border_color(rgb(shown.track))
                        .child(text(
                            format!("{}'s folders", self.cd_host.clone().unwrap_or_default()),
                            Size::Xs,
                            shown.text_muted,
                        )),
                )
            });
        // The row list is the scroll box itself (#3342), the same shape the
        // models picker landed for #3341: the handle must track the div whose
        // direct children are the painted rows, or `scroll_to_item` only ever
        // sees the one wrapper child and cannot find any row. The id makes
        // the div stateful, which is what `overflow_y_scroll` and
        // `track_scroll` hang off; `h_full` gives the box a definite height
        // under the fixed-height body so it can clip.
        let list = list
            .id("cd-rows")
            .h_full()
            .overflow_y_scroll()
            .p_2()
            .track_scroll(&cd_scroll);
        let scroller = div().flex_1().min_h_0().overflow_hidden().child(list);
        let body = div()
            .flex()
            .flex_col()
            .w_full()
            .h(px(card.body_height))
            .min_h_0()
            .overflow_hidden()
            .rounded(px(concentric_radius(6.0)))
            .border_1()
            .border_color(rgb(shown.track))
            .bg(rgb(shown.bg))
            .child(path_header)
            .child(scroller);

        let hint = |chord: &'static str, label: &'static str| {
            div()
                .flex()
                .flex_none()
                .flex_row()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .px_1()
                        .rounded(px(4.0))
                        .border_1()
                        .border_color(rgb(shown.track))
                        .bg(rgb(shown.panel_hi))
                        .text_xs()
                        .text_color(rgb(shown.text_normal))
                        .child(SharedString::from(chord)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(shown.text_faint))
                        .child(SharedString::from(label)),
                )
        };
        let position = if self.cd_entries.is_empty() {
            "0/0".to_string()
        } else {
            format!("{}/{}", current + 1, self.cd_entries.len())
        };
        let footer = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap_3()
            .w_full()
            .child(text(position, Size::Xs, shown.text_muted))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_wrap()
                    .gap_3()
                    .child(hint("\u{2191}\u{2193}", "walk"))
                    .child(hint("enter", "open"))
                    .child(hint(".", "hidden"))
                    .child(hint("tab/space", "select here"))
                    .child(hint("esc", "back")),
            );

        let dismiss = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
            this.close_cd_picker(cx);
        });
        modal_shell::render(
            modal_shell::ModalView {
                id: "directory-modal",
                title: "Directory".to_string(),
                subtitle: "Working directory for this session".to_string(),
                actions: None,
                header_close: true,
                body: body.into_any_element(),
                footer: Some(footer.into_any_element()),
                width: card.width,
                max_height: card.max_height,
                fixed_height: None,
            },
            dismiss,
        )
        .into_any_element()
    }
}
