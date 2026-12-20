//! The wizard's provider step as a window-level card (#3294).
//!
//! The step used to paint fourteen provider rows, a key field and the custom
//! fields in one scrolling wizard column, so on a custom provider the fields
//! sat below the fold and the step read as dead. It now paints the way the
//! model picker does: two panels of one card, the providers on the left, the
//! fields this provider asks for on the right, both scrolling on their own.
//! The keyboard is the screen's (`onboard_key`), untouched; this card only
//! owns the paint and the clicks.

use super::*;
use opencrabs::ui_core::card::concentric_radius;

impl Dashboard {
    pub(crate) fn onboard_provider_modal(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(ob) = self.onboard.as_mut() else {
            return div().into_any_element();
        };
        // The mirror seeds for whatever field the keyboard moved to since the
        // last frame, so a click or a Tab always paints the caret on the
        // field's own text, never a stale mirror from the field before it.
        ob.sync_mirror_public();
        let shown = palette::current();
        let (number, total) = ob.progress();
        // The step counter stays off a quick jump: the user opened one step
        // on purpose, there is no flow to place it in (#3258 rule).
        let subtitle = if ob.wizard.quick_jump {
            format!("{} · {}", ob.provider_id(), ob.model())
        } else {
            format!(
                "{} · {} · step {} of {}",
                ob.provider_id(),
                ob.model(),
                number,
                total
            )
        };

        // Left panel: the full provider list, scrolled. No windowing and no
        // "more below" counters: the panel scrolls, so every row is a real
        // click instead of a promise the arrows keep.
        let selected = ob.wizard.ps.selected_provider;
        let mut tiles = div().flex().flex_col().gap_1().w_full();
        for (index, provider_name) in ob.providers() {
            let here = index == selected;
            let mut row = div()
                .id(SharedString::from(format!("onboard-provider-{index}")))
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_3()
                .py_2()
                .rounded(px(6.0))
                .child(text(
                    if here { "\u{25cf}" } else { " " },
                    Size::Sm,
                    if here { shown.amber } else { shown.text_muted },
                ))
                .child(text(
                    provider_name,
                    Size::Sm,
                    if here { shown.text_strong } else { shown.text },
                ));
            if here {
                row = row.bg(rgb(shown.panel_hi));
            }
            tiles = tiles.child(row.on_click(cx.listener(move |this, _ev, _window, cx| {
                if let Some(ob) = this.onboard.as_mut() {
                    ob.select_provider(index);
                    ob.wizard.ps.model_filter.clear();
                }
                this.models_query.clear();
                this.models_index = 0;
                this.refresh_onboard_models();
                cx.notify();
            })));
        }
        let providers_panel = div()
            .id("onboard-providers")
            .w(px(240.0))
            .flex_none()
            .h_full()
            .min_h_0()
            .overflow_y_scroll()
            .p_2()
            .rounded(px(concentric_radius(6.0)))
            .border_1()
            .border_color(rgb(shown.track))
            .bg(rgb(shown.bg))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(text("provider", Size::Xs, shown.text_faint))
                    .child(tiles),
            );

        // Right panel: the fields the chosen provider asks for, then the
        // model picker, then the provider's own help lines.
        let mut fields = div().flex().flex_col().gap_3().w_full();
        if let Some(key_field) = ob.key_field() {
            let focused = ob.field == key_field;
            let saved =
                ob.wizard.ps.api_key_input == opencrabs::tui::onboarding::EXISTING_KEY_SENTINEL;
            let value = if ob.wizard.ps.api_key_input.is_empty() {
                "paste the key".to_string()
            } else if saved {
                "a key is already saved \u{2014} type to replace it".to_string()
            } else {
                ob.wizard.ps.api_key_input.clone()
            };
            let mut row = div()
                .id("onboard-key")
                .flex()
                .flex_row()
                .items_center()
                .px_3()
                .py_2()
                .rounded(px(6.0))
                .bg(rgb(if focused { shown.panel_hi } else { shown.panel }))
                .border_1()
                .border_color(rgb(if focused { shown.focus } else { shown.track }));
            if focused && !saved {
                let (before, selected, after) = ob.mirror.render_spans();
                row = row
                    .child(SharedString::from(before.to_string()))
                    .when(!selected.is_empty(), |d| {
                        d.child(
                            div()
                                .bg(rgb(shown.selection))
                                .child(SharedString::from(selected.to_string())),
                        )
                    })
                    .child(
                        div()
                            .flex_none()
                            .w(px(1.5))
                            .h(rems(1.1))
                            .bg(rgb(shown.accent)),
                    )
                    .child(SharedString::from(after.to_string()));
            } else {
                row = row
                    .child(text(
                        value,
                        Size::Sm,
                        if ob.wizard.ps.api_key_input.is_empty() || saved {
                            shown.text_faint
                        } else {
                            shown.text
                        },
                    ))
                    .child(text(
                        if focused { "\u{258f}" } else { "" },
                        Size::Sm,
                        shown.amber,
                    ));
            }
            fields = fields.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(text(ob.key_label().to_string(), Size::Xs, shown.text_faint))
                    .child(row.on_click(cx.listener(move |this, _ev, _window, cx| {
                        if let Some(ob) = this.onboard.as_mut() {
                            ob.field = key_field;
                        }
                        cx.notify();
                    }))),
            );
        }

        if ob.wizard.ps.is_custom() {
            let base = 2 + usize::from(ob.key_needed());
            let rows = [
                ("name", ob.wizard.ps.custom_name.clone(), base),
                ("base url", ob.wizard.ps.base_url.clone(), base + 1),
                ("model", ob.wizard.ps.custom_model.clone(), base + 2),
            ];
            for (label, value, field) in rows {
                let focused = ob.field == field;
                let mut row = div()
                    .id(SharedString::from(format!("onboard-custom-{field}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .px_3()
                    .py_2()
                    .rounded(px(6.0))
                    .bg(rgb(if focused { shown.panel_hi } else { shown.panel }))
                    .border_1()
                    .border_color(rgb(if focused { shown.focus } else { shown.track }));
                if focused {
                    let (before, selected, after) = ob.mirror.render_spans();
                    row = row
                        .child(SharedString::from(before.to_string()))
                        .when(!selected.is_empty(), |d| {
                            d.child(
                                div()
                                    .bg(rgb(shown.selection))
                                    .child(SharedString::from(selected.to_string())),
                            )
                        })
                        .child(
                            div()
                                .flex_none()
                                .w(px(1.5))
                                .h(rems(1.1))
                                .bg(rgb(shown.accent)),
                        )
                        .child(SharedString::from(after.to_string()));
                } else {
                    row = row
                        .child(text(
                            if value.is_empty() {
                                "\u{2014}".to_string()
                            } else {
                                value
                            },
                            Size::Sm,
                            shown.text_normal,
                        ))
                        .child(text(
                            if focused { "\u{258f}" } else { "" },
                            Size::Sm,
                            shown.amber,
                        ));
                }
                fields = fields.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(text(label, Size::Xs, shown.text_faint))
                        .child(row.on_click(cx.listener(move |this, _ev, _window, cx| {
                            if let Some(ob) = this.onboard.as_mut() {
                                ob.field = field;
                            }
                            cx.notify();
                        }))),
                );
            }
        }
        let active_provider = if ob.wizard.ps.is_custom() {
            ob.wizard.ps.custom_name.clone()
        } else {
            ob.provider_id().to_string()
        };
        let rendered = model_picker::render(
            cx,
            model_picker::ModelPickerView {
                rows: &self.models_rows,
                query: self.models_query.text(),
                field: (ob.field == ob.search_field()).then_some(&self.models_query),
                selected: self.models_index,
                fetching: self.models_fetching,
                pending: self.models_pending.len(),
                error: self.models_fetch_error.as_deref(),
                active_provider: &active_provider,
                onboarding: true,
                models_scroll: &self.models_scroll,
                search_focused: ob.field == ob.search_field(),
                // Sized for the 440 body after padding, not a terminal's 24
                // rows: eight rows stay visible, and a longer list scrolls.
                max_models: models::MAX_MODELS,
                row_layout: opencrabs::ui_core::model_layout::ModelRowLayout::Stacked,
                provider_label_width: 0.0,
                show_provider_labels: false,
            },
        );

        let mut help = div().flex().flex_col().gap_1();
        for line in ob.help_lines() {
            help = help.child(text(*line, Size::Xs, shown.text_muted));
        }

        let fields_panel = div()
            .id("onboard-fields")
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .overflow_y_scroll()
            .gap_3()
            .p_3()
            .rounded(px(concentric_radius(6.0)))
            .border_1()
            .border_color(rgb(shown.track))
            .bg(rgb(shown.bg))
            .child(fields)
            .child(rendered.body)
            .child(help);

        let body = div()
            .flex()
            .flex_row()
            .gap_3()
            .w_full()
            .h(px(440.0))
            .min_h_0()
            // The row is a fixed 440 and both panels scroll inside it, so the
            // row itself must clip: a panel painting past the card's bottom
            // edge and across its footer is the defect this avoids (#2918).
            .overflow_hidden()
            .child(providers_panel)
            .child(fields_panel);

        // The footer is a structured keycap row (#3181), the picker's count
        // line above the chords.
        let hint = |chord: &'static str, label: &'static str| {
            div()
                .flex()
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
        let hints = div()
            .flex()
            .flex_row()
            .items_center()
            .flex_wrap()
            .gap_4()
            .child(hint("\u{2191}\u{2193}", "walk"))
            .child(hint("tab", "next field"))
            .child(hint("enter", "continue"))
            .child(hint("esc", "back"));
        let footer = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(rendered.footer.into_any_element())
            .child(hints);

        // Dismiss runs the screen's own Esc rule: a step that has somewhere
        // to go back to goes back, the first step closes the wizard.
        let dismiss = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
            let stayed = this.onboard.as_mut().map(|ob| ob.escape()).unwrap_or(false);
            if stayed {
                cx.notify();
            } else {
                this.close_onboard(cx);
            }
        });
        modal_shell::render(
            modal_shell::ModalView {
                id: "onboard-modal",
                title: "Provider".to_string(),
                subtitle,
                actions: None,
                header_close: true,
                body: body.into_any_element(),
                footer: Some(footer.into_any_element()),
                width: 880.0,
                max_height: 620.0,
                fixed_height: None,
            },
            dismiss,
        )
        .into_any_element()
    }
}
