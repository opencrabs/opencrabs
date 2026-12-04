//! Standalone model browser. Onboarding keeps its own wizard layout.

use super::*;
use opencrabs::ui_core::card::concentric_radius;

impl Dashboard {
    pub(crate) fn models_modal(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let shown = palette::current();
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
                    if let Some(pair) = single.clone() {
                        this.pick_model(pair, cx);
                    }
                    cx.notify();
                })));
        }
        // The + New Custom Provider action row. The catalogue lists saved
        // custom instances, but creating one had no door here: the empty
        // sentinel owns no model rows, so rows_for_picker skips it on
        // purpose (#3294). The wizard owns the create form, so this row is
        // an action, not a catalogue entry: it jumps the wizard onto the
        // provider step, the same screen the terminal's bare /models deep
        // link opens. Painted after the loop so no filter ever hides it.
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
            .child(text("+ New Custom Provider", Size::Sm, shown.text_muted))
            .on_click(cx.listener(|this, _ev: &ClickEvent, _window, cx| {
                this.open_onboard_step(onboard::OnboardingStep::ProviderAuth, cx);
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
                search_focused: true,
                // Sized for the 440 body after the panel's padding, not for a
                // terminal's 24 rows. A row is about 40px and the search field
                // plus provider heading take the top of the panel, so eight
                // rows stay visible. A larger window makes the list taller
                // than its own body: the selection then walks off the visible
                // area while the scroll offset stays put (#2918). With the
                // window matched to the body, `visible_window` slides it.
                max_models: 8,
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
            .h(px(440.0))
            .min_h_0()
            // The row is a fixed 440 and the picker is taller than that on a
            // long catalogue, so the row itself must clip (#2918). Without
            // this the list painted past the card's bottom edge and across
            // its footer.
            .overflow_hidden()
            .child(
                div()
                    .id("models-providers")
                    .w(px(180.0))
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
                width: 880.0,
                max_height: 620.0,
            },
            dismiss,
        )
        .into_any_element()
    }
}
