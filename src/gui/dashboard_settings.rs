//! Settings modal state, writes, keyboard handling and row listeners (#2878).
//!
//! Part of the dashboard split (#2822): descriptors live in `settings_view`,
//! GPUI shells in `settings_modal`, and this impl owns the live dashboard state.

use super::*;

impl Dashboard {
    /// ctrl+comma: the settings modal (#2878). It opens over the conversation,
    /// centred like the theme modal, and every change writes at once through
    /// the config file's own locked, revalidating path. Values are read fresh
    /// on open, so a hand edit between opens shows up.
    pub(crate) fn toggle_settings(&mut self, cx: &mut Context<Self>) {
        if self.settings_open {
            self.close_settings(cx);
            return;
        }
        self.settings_section = settings_view::SettingsSection::General;
        self.settings_cursor = 0;
        self.settings_scroll.scroll_to_item(0);
        self.settings_secret = None;
        // #3310: with a paired crab on screen the table is that crab's, not
        // this machine's. The rows come over `config/get`, so they land a
        // beat after the modal opens; until then the table stays empty rather
        // than painting this machine's values, which is exactly the lie the
        // issue is about.
        if self.crab.host_id().is_some() {
            let crab = self.crab.clone();
            let host = crab.host_id().unwrap_or("this crab").to_string();
            self.settings_crab = Some(crab.clone());
            self.settings_values = Vec::new();
            self.settings_creds = Vec::new();
            self.settings_status = Some(format!("reading {host}'s config\u{2026}"));
            self.settings_open = true;
            self.refocus_overlay();
            cx.notify();
            cx.spawn(async move |this, cx| {
                let read = crab
                    .clone()
                    .run("settings-config", move |crab| async move {
                        crab.settings().await
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    match read {
                        Ok(settings) => {
                            this.settings_values = settings_view::values_from_json(&settings);
                            this.settings_status = None;
                        }
                        // A write surface we can talk to but a config we
                        // cannot read: say so and leave the table empty. A
                        // fallback to local rows would flip the very setting
                        // the modal claims to show.
                        Err(e) => {
                            this.settings_values = Vec::new();
                            this.settings_status =
                                Some(format!("could not read {host}'s config: {e}"));
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }
        self.settings_crab = None;
        self.settings_status = match Config::load() {
            Ok(config) => {
                self.settings_values = settings_view::current_values(&config);
                self.settings_creds = settings_view::credential_rows(&config);
                None
            }
            Err(e) => {
                self.settings_values = Vec::new();
                self.settings_creds = Vec::new();
                Some(format!("config load failed: {e}"))
            }
        };
        self.settings_open = true;
        // The modal owns the arrows and Enter, so the root takes the keyboard
        // rather than a stale editor focus (#2619's rule).
        self.refocus_overlay();
        cx.notify();
    }

    pub(crate) fn close_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_open = false;
        self.settings_secret = None;
        // A closed modal owns no crab: the next open decides again whose
        // table it shows (#3310).
        self.settings_crab = None;
        self.refocus_overlay();
        cx.notify();
    }

    /// The flat row list the cursor walks: every setting, then every
    /// credential. Section headers are not rows.
    fn settings_row_count(&self) -> usize {
        self.settings_values.len() + self.settings_creds.len()
    }

    /// Execute one row's write and repaint the row with what the file now
    /// holds. The status line names the key, and for a credential never the
    /// value.
    fn settings_write(
        &mut self,
        index: usize,
        value: settings_view::RowValue,
        cx: &mut Context<Self>,
    ) {
        let Some(spec) = settings_view::SPECS.get(index) else {
            return;
        };
        // #3310: a paired crab's row is written on that crab, over
        // `config/set`/`config/remove`. The write lands in the host's file
        // and the host answers with what the file now holds, which is what
        // the row repaints with: the modal never shows its own guess.
        if let Some(crab) = self.settings_crab.clone() {
            let Some(wire) = settings_view::wire_write(spec, &value) else {
                return;
            };
            let section = spec.section;
            let key = spec.key;
            self.settings_status = Some(format!("saving {section}.{key}\u{2026}"));
            cx.notify();
            cx.spawn(async move |this, cx| {
                let written = crab
                    .clone()
                    .run("settings-write", move |crab| async move {
                        match wire {
                            settings_view::WireWrite::Set { value, string_mode } => {
                                crab.settings_set(section, key, &value, string_mode).await
                            }
                            settings_view::WireWrite::Remove => {
                                crab.settings_remove(section, key).await
                            }
                        }
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    let Some(spec) = settings_view::SPECS.get(index) else {
                        return;
                    };
                    match written {
                        Ok(raw) => {
                            let shown = settings_view::value_from_json(spec, Some(&raw));
                            let text = settings_view::value_label(&shown);
                            this.settings_status = Some(match spec.restart {
                                true => format!(
                                    "saved {}.{} = {text}; restart that crab to apply",
                                    spec.section, spec.key
                                ),
                                false => format!("saved {}.{} = {text}", spec.section, spec.key),
                            });
                            if let Some(slot) = this.settings_values.get_mut(index) {
                                *slot = shown;
                            }
                        }
                        Err(e) => {
                            this.settings_status = Some(format!("write failed: {e}"));
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }
        // The local crab's own file: the same locked, revalidating write the
        // modal has always made.
        let Some(op) = settings_view::write_op(spec, &value) else {
            return;
        };
        let result = match op {
            settings_view::WriteOp::SetScalar(v) => Config::write_key(spec.section, spec.key, &v),
            settings_view::WriteOp::SetString(v) => {
                Config::write_key_string(spec.section, spec.key, &v).map(|()| String::new())
            }
            settings_view::WriteOp::Remove => {
                Config::remove_key(spec.section, spec.key).map(|()| String::new())
            }
        };
        match result {
            Ok(_) => {
                let shown = settings_view::value_label(&value);
                self.settings_status = Some(match spec.restart {
                    true => format!(
                        "saved {}.{} = {shown}; restart the window to apply",
                        spec.section, spec.key
                    ),
                    false => format!("saved {}.{} = {shown}", spec.section, spec.key),
                });
                if let Some(slot) = self.settings_values.get_mut(index) {
                    *slot = value;
                }
            }
            Err(e) => {
                self.settings_status = Some(format!("write failed: {e}"));
            }
        }
        cx.notify();
    }

    /// Enter, space, or a row click: flip a toggle, cycle a choice, arm a
    /// credential edit. A number row's click steps up; left/right is the
    /// precise control.
    fn settings_advance(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.settings_values.len() {
            let Some(spec) = settings_view::SPECS.get(index) else {
                return;
            };
            let Some(current) = self.settings_values.get(index).cloned() else {
                return;
            };
            if let Some(next) = settings_view::advance(spec, &current) {
                self.settings_write(index, next, cx);
            }
            return;
        }
        let cred = index - self.settings_values.len();
        if cred < self.settings_creds.len() {
            // Re-arming the row that is already being edited would silently
            // drop the typed buffer, so a click there is a no-op.
            if self
                .settings_secret
                .as_ref()
                .is_some_and(|(armed, _)| *armed == cred)
            {
                return;
            }
            self.settings_secret = Some((cred, String::new()));
            self.settings_status =
                Some("type the key, enter saves, esc cancels; it stays masked".to_string());
            cx.notify();
        }
    }

    fn settings_step(&mut self, index: usize, dir: i32, cx: &mut Context<Self>) {
        let Some(spec) = settings_view::SPECS.get(index) else {
            return;
        };
        let Some(settings_view::RowValue::Number(current)) = self.settings_values.get(index) else {
            return;
        };
        let next = settings_view::step_number(spec, *current, dir);
        self.settings_write(index, settings_view::RowValue::Number(next), cx);
    }

    /// Save the armed credential edit. An empty buffer writes nothing: an
    /// empty api_key is how a provider looks configured but is not, so the
    /// modal refuses to create one.
    fn settings_commit_secret(&mut self, cx: &mut Context<Self>) {
        let Some((row, buffer)) = self.settings_secret.take() else {
            return;
        };
        let Some(cred) = self.settings_creds.get(row) else {
            return;
        };
        let typed = buffer.trim();
        if typed.is_empty() {
            self.settings_status = Some("empty key not written".to_string());
            cx.notify();
            return;
        }
        match Config::write_keys_key(&cred.section, "api_key", typed) {
            Ok(()) => {
                self.settings_status = Some(format!("saved {}.api_key", cred.section));
                if let Some(cred) = self.settings_creds.get_mut(row) {
                    cred.configured = true;
                }
            }
            Err(e) => {
                self.settings_status = Some(format!("write failed: {e}"));
            }
        }
        cx.notify();
    }

    /// The modal owns every key while it is open (#2878), exactly the theme
    /// modal's rule: nothing under it may answer, the composer included.
    pub(crate) fn settings_modal_key(&mut self, ks: &gpui::Keystroke, cx: &mut Context<Self>) {
        // An armed credential edit takes the whole keyboard: typed characters
        // extend the masked buffer and nothing else in the window listens.
        if self.settings_secret.is_some() {
            match ks.key.as_str() {
                "escape" => {
                    self.settings_secret = None;
                    self.settings_status = None;
                }
                "enter" => self.settings_commit_secret(cx),
                "backspace" => {
                    if let Some((_, buffer)) = self.settings_secret.as_mut() {
                        buffer.pop();
                    }
                }
                "v" if ks.modifiers.platform || ks.modifiers.control => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text())
                        && let Some((_, buffer)) = self.settings_secret.as_mut()
                    {
                        buffer.push_str(&sanitize_paste(&text));
                    }
                }
                _ => {
                    if let Some(typed) = ks.key_char.as_deref()
                        && !typed.chars().any(|c| c.is_control())
                        && let Some((_, buffer)) = self.settings_secret.as_mut()
                    {
                        buffer.push_str(typed);
                    }
                }
            }
            cx.notify();
            return;
        }
        match ks.key.as_str() {
            "escape" => self.close_settings(cx),
            "up" => self.settings_move(-1),
            "down" => self.settings_move(1),
            "tab" => {
                let dir = if ks.modifiers.shift { -1 } else { 1 };
                let next = self.settings_section.step(dir);
                self.settings_select_section(next, cx);
            }
            "left" => self.settings_step(self.settings_cursor, -1, cx),
            "right" => self.settings_step(self.settings_cursor, 1, cx),
            "enter" | "space" => self.settings_advance(self.settings_cursor, cx),
            _ => {}
        }
        if matches!(ks.key.as_str(), "up" | "down") {
            let item = settings_view::pane_index(
                self.settings_section,
                self.settings_cursor,
                self.settings_values.len(),
                self.settings_creds.len(),
            );
            self.settings_scroll.scroll_to_item(item);
        }
        cx.notify();
    }

    /// The active section's rows, in paint order.
    fn settings_section_rows(&self) -> Vec<usize> {
        settings_view::section_rows(
            self.settings_section,
            self.settings_values.len(),
            self.settings_creds.len(),
        )
    }

    /// Move the cursor inside the active section, wrapping at both ends so a
    /// two-row section still reaches both rows with one arrow key.
    fn settings_move(&mut self, dir: i32) {
        let rows = self.settings_section_rows();
        let Some(at) = rows.iter().position(|row| *row == self.settings_cursor) else {
            self.settings_cursor = rows.first().copied().unwrap_or(0);
            return;
        };
        let next = if dir < 0 {
            (at + rows.len() - 1) % rows.len()
        } else {
            (at + 1) % rows.len()
        };
        self.settings_cursor = rows[next];
    }

    /// Switch the rail. The cursor lands on the section's first row, so the
    /// keyboard never points at a row the pane does not paint.
    pub(crate) fn settings_select_section(
        &mut self,
        section: settings_view::SettingsSection,
        cx: &mut Context<Self>,
    ) {
        self.settings_section = section;
        // An armed key edit owns the whole keyboard, so leaving its pane must
        // disarm it: otherwise typing into another section feeds a buffer the
        // user can no longer see.
        if section != settings_view::SettingsSection::Credentials {
            self.settings_secret = None;
        }
        self.settings_cursor = self.settings_section_rows().first().copied().unwrap_or(0);
        self.settings_scroll.scroll_to_item(0);
        cx.notify();
    }

    /// The modal: the rail on the left, the active section on the right, the
    /// status line under both. Listeners live here, shells in `settings_modal`.
    pub(crate) fn settings_modal(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let shown = palette::current();
        let active = self.settings_section;
        let setting_count = self.settings_values.len();
        let cred_count = self.settings_creds.len();

        let mut rail: Vec<AnyElement> = Vec::new();
        for section in settings_view::SettingsSection::ALL {
            let item = settings_modal::rail_item(
                SharedString::from(format!("settings-rail-{}", section.position())),
                section.label(),
                section.hint(),
                section == active,
            );
            let select = cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
                this.settings_select_section(section, cx);
            });
            rail.push(item.on_click(select).into_any_element());
        }

        let mut body: Vec<AnyElement> = Vec::new();
        // #3310: a paired crab's table says whose it is. Without the line
        // the rows look like this machine's, which is the confusion the
        // issue is about.
        if let Some(host) = self.settings_crab.as_ref().and_then(|crab| crab.host_id()) {
            body.push(
                text(format!("settings of {host}"), Size::Sm, shown.text_muted).into_any_element(),
            );
            if active == settings_view::SettingsSection::Credentials {
                // No key crosses the wire: the host answers `config/get`
                // with the settings, never with the secrets, and there is no
                // method to write one either.
                body.push(
                    text(
                        "api keys stay on that host; they never cross the wire",
                        Size::Sm,
                        shown.text_faint,
                    )
                    .into_any_element(),
                );
            }
        }
        let rows = settings_view::section_rows(active, setting_count, cred_count);
        if rows.is_empty() {
            body.push(
                text(
                    if self.settings_row_count() == 0 {
                        "The config could not be read; the error is below."
                    } else {
                        "Nothing in this section."
                    },
                    Size::Sm,
                    shown.text_muted,
                )
                .into_any_element(),
            );
        }
        for index in rows {
            if index < setting_count {
                let Some(spec) = settings_view::SPECS.get(index) else {
                    continue;
                };
                let Some(value) = self.settings_values.get(index).cloned() else {
                    continue;
                };
                let control = if matches!(spec.kind, settings_view::SettingKind::Number { .. }) {
                    let minus = cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
                        // The row's own click steps up; the buttons must not
                        // bubble into it or one press would step twice.
                        cx.stop_propagation();
                        this.settings_step(index, -1, cx);
                    });
                    let plus = cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
                        cx.stop_propagation();
                        this.settings_step(index, 1, cx);
                    });
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .id(SharedString::from(format!("settings-minus-{index}")))
                                .cursor_pointer()
                                .px_1()
                                .on_click(minus)
                                .child(text("-", Size::Sm, shown.text_muted)),
                        )
                        .child(text(
                            settings_view::value_label(&value),
                            Size::Sm,
                            shown.text_strong,
                        ))
                        .child(
                            div()
                                .id(SharedString::from(format!("settings-plus-{index}")))
                                .cursor_pointer()
                                .px_1()
                                .on_click(plus)
                                .child(text("+", Size::Sm, shown.text_muted)),
                        )
                } else {
                    div().child(text(
                        settings_view::value_label(&value),
                        Size::Sm,
                        shown.accent,
                    ))
                };
                let row = settings_modal::row_shell(
                    SharedString::from(format!("settings-row-{index}")),
                    self.settings_cursor == index,
                    spec.label,
                    spec.blurb,
                    spec.restart,
                    control,
                );
                let pick = cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
                    this.settings_cursor = index;
                    this.settings_advance(index, cx);
                });
                body.push(row.on_click(pick).into_any_element());
                continue;
            }
            let cred_row = index - setting_count;
            let Some(cred) = self.settings_creds.get(cred_row) else {
                continue;
            };
            let editing = self
                .settings_secret
                .as_ref()
                .is_some_and(|(armed, _)| *armed == cred_row);
            let control = if editing {
                let len = self
                    .settings_secret
                    .as_ref()
                    .map(|(_, buffer)| buffer.chars().count())
                    .unwrap_or(0);
                div().child(text(
                    format!(
                        "{} (enter saves, esc cancels)",
                        "\u{2022}".repeat(len.max(1))
                    ),
                    Size::Sm,
                    shown.accent,
                ))
            } else {
                div().child(text(
                    if cred.configured {
                        "\u{2022}".repeat(8)
                    } else {
                        "not set".to_string()
                    },
                    Size::Sm,
                    if cred.configured {
                        shown.text_muted
                    } else {
                        shown.text_faint
                    },
                ))
            };
            let shell = settings_modal::row_shell(
                SharedString::from(format!("settings-cred-{cred_row}")),
                self.settings_cursor == index,
                &cred.label,
                "api key; enter to replace",
                false,
                control,
            );
            let arm = cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
                this.settings_cursor = index;
                this.settings_advance(index, cx);
            });
            body.push(shell.on_click(arm).into_any_element());
        }
        if let Some(status) = &self.settings_status {
            body.push(text(status.clone(), Size::Xs, shown.amber).into_any_element());
        }
        let dismiss = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
            this.close_settings(cx);
        });
        settings_modal::modal(
            rail,
            body,
            "tab sections · up/down move · enter changes · left/right adjust · keys stay masked",
            &self.settings_scroll,
            dismiss,
        )
        .into_any_element()
    }
}

/// What a paste is allowed to add to the masked credential buffer (#2878).
///
/// Control characters from a copied terminal line or a multiline key would
/// enter the buffer invisibly: the field paints one bullet per char, so a
/// newline shows as nothing and a later commit would write a key the config
/// reader then trims or rejects. Everything printable passes through.
pub(crate) fn sanitize_paste(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}
