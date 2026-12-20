//! Standalone model browser. Onboarding keeps its own wizard layout.

use super::*;
use opencrabs::ui_core::card::concentric_radius;

/// The card and its two columns, measured from the live window and the live
/// rem instead of a desktop size. The scrim reserves `p_6` per side, 3rem
/// in total, the same margin the directory card uses.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ModelsCardBox {
    pub(crate) width: f32,
    pub(crate) body_height: f32,
    pub(crate) max_height: f32,
}

/// Chrome budget in rem: card padding, both column gaps, the two header
/// lines and the footer at its worst (count, fetching and error lines plus
/// a hint row wrapped to two). The body row must fit what the card has left
/// after this chrome at every zoom, because the shell shrinks the body
/// wrapper and clips whatever the row paints past it: a row taller than
/// that leftover hides the bottom of the provider scroll box, and the
/// custom action row with it, where no scroll offset can reach.
const CHROME_REM: f32 = 15.0;
const WIDTH_REM: f32 = 55.0;
const MAX_HEIGHT_REM: f32 = 38.75;
const BODY_CAP_REM: f32 = 27.5;

pub(crate) fn models_card_box(rem: f32, viewport_w: f32, viewport_h: f32) -> ModelsCardBox {
    let margin = 3.0 * rem;
    let width = (WIDTH_REM * rem).min((viewport_w - margin).max(0.0));
    let max_height = (MAX_HEIGHT_REM * rem).min((viewport_h - margin).max(0.0));
    let body_height = (BODY_CAP_REM * rem).min((max_height - CHROME_REM * rem).max(0.0));
    ModelsCardBox {
        width,
        body_height,
        max_height,
    }
}

impl Dashboard {
    pub(crate) fn models_modal(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        // The add-custom dialog owns the card while it is open (#3294): the
        // picker behind waits, the same way the wizard's quick jumps own
        // their screen.
        if self.models_add_custom.is_some() {
            return self.add_custom_modal(cx);
        }
        let shown = palette::current();
        let viewport = window.viewport_size();
        let card = models_card_box(
            self.rem,
            f32::from(viewport.width),
            f32::from(viewport.height),
        );
        let visible = models::filtered_rows(&self.models_rows, self.models_query.text());
        // The selected provider keeps its tile while the filter runs (#3183):
        // the tiles are built from the filtered rows, so typing a query that
        // hides every model of the provider in scope made its tile vanish and
        // the selection look deselected. Rebuild it from the unfiltered
        // catalogue and append it, still highlighted, until the selection
        // changes. Its click stays meaningful too: picking it clears nothing,
        // the picker just keeps filtering by the query, and the count shown
        // is the catalogue count.
        let mut providers = models::providers(&visible);
        if let Some(selected) = self.models_provider.as_deref()
            && !providers.iter().any(|row| row.provider == selected)
            && let Some(pinned) = models::providers(&self.models_rows)
                .into_iter()
                .find(|row| row.provider == selected)
        {
            providers.push(pinned);
        }
        let remote_open = self.instance_remote_open();
        let remote_pair =
            remote_open.then(|| crate::composer_chrome::remote_models_pair(self.remote_facts()));
        let live =
            agent_bridge::bridge().map(|bridge| match self.models_session.or(self.chat_session) {
                Some(sid) => (
                    bridge.service.provider_name_for_session(sid),
                    bridge.service.provider_model_for_session(sid),
                ),
                None => (
                    bridge.service.provider_name(),
                    bridge.service.provider_model(),
                ),
            });
        let pair = live
            .as_ref()
            .map(|(provider, model)| format!("{provider} / {model}"))
            .unwrap_or_else(|| "Choose a model for this session".to_string());
        // On a paired crab the header names the host's pair, never this
        // machine's (#3366 follow-up): the list below is the host's catalogue.
        let pair = remote_pair.unwrap_or(pair);
        // The scope is spelled out here as well as on the chip (#3035): the
        // header is the one line that is always on screen, and a bulk write
        // the reader cannot see is the defect this fixes.
        let scope_all = self.models_scope_all;
        let subtitle = if scope_all {
            format!("{pair} · all sessions")
        } else {
            format!("{pair} · this session")
        };
        let active_provider = self.models_provider.as_deref().unwrap_or_else(|| {
            live.as_ref()
                .map(|(provider, _)| provider.as_str())
                .unwrap_or_default()
        });
        let selected_provider = self.models_provider.clone();
        let mut provider_list = div().flex().flex_col().gap_1().w_full();
        for row in providers {
            let id = row.provider.clone();
            let selected = selected_provider.as_deref() == Some(id.as_str());
            let single = models::single_model_pair(&visible, &row);
            let entry = div()
                .id(SharedString::from(format!("models-provider-{id}")))
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_3()
                .py_2()
                .rounded(px(concentric_radius(12.0)))
                .border_1()
                .border_color(rgb(if selected { shown.track } else { shown.bg }))
                .bg(rgb(if selected { shown.panel_hi } else { shown.bg }))
                .cursor_pointer()
                .hover(|d| d.bg(rgb(shown.panel_hi)).border_color(rgb(shown.track)))
                .child(
                    div()
                        .flex_none()
                        .w(px(3.0))
                        .h(px(16.0))
                        .rounded(px(2.0))
                        .when(selected, |marker| marker.bg(rgb(shown.accent))),
                )
                .child(
                    text(row.name.clone(), Size::Sm, shown.text)
                        .flex_1()
                        .min_w_0()
                        .truncate(),
                )
                .child(text(row.count.to_string(), Size::Xs, shown.text_muted));
            provider_list =
                provider_list.child(entry.on_click(cx.listener(move |this, _ev, _window, cx| {
                    this.models_provider = Some(id.clone());
                    this.models_index = 0;
                    this.scroll_models_to_selection();
                    if let Some(pair) = single.clone() {
                        this.pick_model(pair, cx);
                    }
                    cx.notify();
                })));
        }
        // The custom action row. The catalogue lists saved custom
        // instances, but creating one had no door here: the empty
        // sentinel owns no model rows, so rows_for_picker skips it on
        // purpose (#3294). The row is an action, not a catalogue entry:
        // it opens the add-custom dialog inside this card, which saves
        // through the wizard's write path without ever leaving the
        // picker. Painted after the loop so no filter ever hides it.
        let new_custom = div()
            .id("models-provider-new-custom")
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .rounded(px(concentric_radius(12.0)))
            .border_1()
            .border_color(rgb(shown.track))
            .bg(rgb(shown.bg))
            .cursor_pointer()
            .hover(|d| d.bg(rgb(shown.panel_hi)).border_color(rgb(shown.track)))
            .child(text("+ custom", Size::Sm, shown.text_muted))
            .on_click(cx.listener(|this, _ev: &ClickEvent, _window, cx| {
                this.open_add_custom(cx);
            }));
        provider_list = provider_list.child(new_custom);
        let model_rows = self.visible_model_rows();
        let picker = model_picker::render(
            cx,
            model_picker::ModelPickerView {
                rows: &model_rows,
                query: self.models_query.text(),
                field: Some(&self.models_query),
                selected: self.models_index,
                fetching: self.models_fetching,
                pending: self.models_pending.len(),
                error: self.models_fetch_error.as_deref(),
                active_provider,
                onboarding: false,
                models_scroll: &self.models_scroll,
                search_focused: true,
                // The fold window pages eight rows at a time, tuned for the
                // body the card box budgets at the default zoom, not for a
                // terminal's 24 rows. A taller body shows more rows than the
                // window holds; the scroll box still brings the selection
                // back into view (#2918), so the window sets the page
                // distance, never the visible cut.
                max_models: models::MAX_MODELS,
                row_layout: opencrabs::ui_core::model_layout::ModelRowLayout::Stacked,
                provider_label_width: 0.0,
                show_provider_labels: false,
            },
        );
        // The scope control (#3035, placement #3181): two states, this
        // session or all sessions. It lives in the footer beside the
        // "tab scope" hint, so the control, its hint and the apply action
        // read as one unit instead of header chrome. Tab flips it as well,
        // and the subtitle spells the state out either way.
        //
        // It is built above the body row on purpose: the body slice is what
        // the layout pin measures, and that slice is the two panels only.
        // A third radius inside it read as a third panel (#2921).
        let scope_chip = div()
            .id("models-scope")
            .flex()
            .flex_none()
            .flex_row()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .rounded(px(concentric_radius(6.0)))
            .border_1()
            .border_color(rgb(if scope_all { shown.accent } else { shown.track }))
            .cursor_pointer()
            .hover(|d| d.border_color(rgb(shown.accent)))
            .child(text(
                if scope_all {
                    "scope: all sessions"
                } else {
                    "scope: this session"
                },
                Size::Xs,
                if scope_all {
                    shown.accent
                } else {
                    shown.text_muted
                },
            ))
            .on_click(cx.listener(|this, _ev: &ClickEvent, _window, cx| {
                this.models_scope_all = !this.models_scope_all;
                cx.notify();
            }));
        let body = div()
            .flex()
            .flex_row()
            .gap_3()
            .w_full()
            .h(px(card.body_height))
            .min_h_0()
            // The row is sized by the card box and the picker is taller than
            // that on a long catalogue, so the row itself must clip (#2918).
            // Without this the list painted past the card's bottom edge and
            // across its footer.
            .overflow_hidden()
            .child(
                div()
                    .id("models-providers")
                    .w(px(11.25 * self.rem))
                    .flex_none()
                    .h_full()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_2()
                    .rounded(px(concentric_radius(6.0)))
                    .border_1()
                    .border_color(rgb(shown.track))
                    .bg(rgb(shown.bg))
                    .child(provider_list),
            )
            // A column flex parent, not a plain block: `picker.body` asks for
            // `flex_1`, and under a block parent that resolves against the
            // content instead of the 440, so the inner scroll container had no
            // height to scroll in (#2918).
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .h_full()
                    .overflow_hidden()
                    .p_3()
                    .rounded(px(concentric_radius(6.0)))
                    .border_1()
                    .border_color(rgb(shown.track))
                    .bg(rgb(shown.bg))
                    .child(picker.body),
            );
        // A pending all-sessions pick owns the footer (#3035): the count and
        // the second tap are the whole point, so the normal hint steps aside
        // until the reader answers.
        // The footer is a structured keycap row (#3181), matching the help
        // dialog's command row: every chord is its own bordered chip with the
        // action spelled beside it, not one dumped plain-text string.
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
        let footer = if let Some(prompt) = self.models_scope_prompt() {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(text(prompt, Size::Sm, shown.text))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_4()
                        .child(hint("enter", "apply to all"))
                        .child(hint("esc", "cancel")),
                )
        } else {
            // The chip sits on the hint row it belongs to (#3181).
            div().flex().flex_col().gap_1().child(picker.footer).child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_wrap()
                    .gap_4()
                    .child(scope_chip)
                    .child(hint("\u{2191}\u{2193}", "scroll"))
                    .child(hint("enter", "switch"))
                    .child(hint("tab", "scope"))
                    .child(hint("esc", "close")),
            )
        };

        let dismiss = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
            this.screen = Screen::Chat;
            this.refocus_screen();
            cx.notify();
        });
        modal_shell::render(
            modal_shell::ModalView {
                id: "models-modal",
                title: "Models".to_string(),
                subtitle,
                actions: None,
                header_close: true,
                body: body.into_any_element(),
                footer: Some(footer.into_any_element()),
                width: card.width,
                max_height: card.max_height,
            },
            dismiss,
        )
        .into_any_element()
    }
}

impl Dashboard {
    /// The add-custom dialog, painted in the picker's own card while it is
    /// open (#3294). The field rows carry the wizard's own styling: a
    /// focused row paints the mirror text field, caret and selection
    /// included, an unfocused one paints its value or a placeholder. Enter
    /// saves through the wizard's write path, Esc closes, Tab walks.
    fn add_custom_modal(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let shown = palette::current();
        let Some(dialog) = self.models_add_custom.as_ref() else {
            return div().into_any_element();
        };
        let fields = [
            (
                models::AddCustomField::Name,
                "name",
                "my provider",
                &dialog.name,
            ),
            (
                models::AddCustomField::ApiKey,
                "api key (optional)",
                "empty for local endpoints",
                &dialog.api_key,
            ),
            (
                models::AddCustomField::BaseUrl,
                "base url",
                "http://localhost:1234/v1",
                &dialog.base_url,
            ),
            (
                models::AddCustomField::Model,
                "model (optional)",
                "default model id",
                &dialog.model,
            ),
        ];
        let mut form = div().flex().flex_col().gap_3().w_full();
        for (field, label, placeholder, input) in fields {
            let focused = dialog.field == field;
            let mut row = div()
                .id(SharedString::from(format!("models-add-custom-{}", label)))
                .flex()
                .flex_row()
                .items_center()
                .px_3()
                .py_2()
                .rounded(px(concentric_radius(12.0)))
                .bg(rgb(if focused { shown.panel_hi } else { shown.panel }))
                .border_1()
                .border_color(rgb(if focused { shown.focus } else { shown.track }));
            if focused {
                let (before, selected, after) = input.render_spans();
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
                let empty = input.is_empty();
                row = row.child(text(
                    if empty {
                        placeholder.to_string()
                    } else {
                        input.text().to_string()
                    },
                    Size::Sm,
                    if empty {
                        shown.text_faint
                    } else {
                        shown.text_normal
                    },
                ));
            }
            form = form.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(text(label, Size::Xs, shown.text_faint))
                    .child(row.on_click(cx.listener(move |this, _ev, _window, cx| {
                        if let Some(dialog) = this.models_add_custom.as_mut() {
                            dialog.field = field;
                        }
                        cx.notify();
                    }))),
            );
        }
        if let Some(error) = dialog.error.clone() {
            form = form.child(text(error, Size::Sm, shown.amber));
        }
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .child(text(
                "saving fetches the endpoint's model list live",
                Size::Xs,
                shown.text_faint,
            ))
            .child(form);
        let dismiss = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
            this.models_add_custom = None;
            cx.notify();
        });
        modal_shell::render(
            modal_shell::ModalView {
                id: "models-add-custom",
                title: "Add custom provider".to_string(),
                subtitle: "your own endpoint, local or remote".to_string(),
                actions: None,
                header_close: true,
                body: body.into_any_element(),
                footer: None,
                width: 560.0,
                max_height: 520.0,
            },
            dismiss,
        )
        .into_any_element()
    }
}
