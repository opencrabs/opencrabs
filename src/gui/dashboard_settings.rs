//! Settings modal state, writes, keyboard handling and row listeners (#2878).
//!
//! Part of the dashboard split (#2822): descriptors live in `settings_view`,
//! GPUI shells in `settings_modal`, and this impl owns the live dashboard state.

use super::*;
use opencrabs::ui_core::crab_source::CrabSource;

impl Dashboard {
    /// ctrl+comma: the settings modal (#2878), aimed at the crab on screen.
    /// It opens over the conversation, centred like the theme modal, and
    /// every change writes at once through the config file's own locked,
    /// revalidating path.
    pub(crate) fn toggle_settings(&mut self, cx: &mut Context<Self>) {
        if self.settings_open {
            self.close_settings(cx);
            return;
        }
        let crab = self.crab.clone();
        self.open_settings_on(crab, cx);
    }

    /// The crab menus' deep link (#3428): settings for the crab the menu
    /// belongs to, not for whichever crab the conversation holds right now.
    /// The home mark passes None and lands on this machine's own table; a
    /// badge passes its host and the paired table opens without the window
    /// switching conversations. Both land on Connect any crab, the section
    /// the rail's first row names; ctrl+comma keeps its General landing.
    pub(crate) fn open_settings_for(&mut self, host_id: Option<&str>, cx: &mut Context<Self>) {
        let target = match host_id {
            None => CrabSource::local(self.db_path.clone()),
            Some(host_id) => match self.instances.get(host_id) {
                Some(entry) => entry.crab(),
                None => return,
            },
        };
        // Re-aiming beats toggling: a menu row that says "settings for X"
        // while a modal for Y is up means X, not "close the modal".
        if self.settings_open {
            self.close_settings(cx);
        }
        self.open_settings_on(target, cx);
        self.settings_section = settings_view::SettingsSection::Connect;
        self.settings_cursor = self.settings_section_rows().first().copied().unwrap_or(0);
        self.settings_scroll.scroll_to_item(0);
        cx.notify();
    }

    /// The open path every entry shares: reset the page, then read the
    /// target crab's table, over the wire for a paired crab and from this
    /// machine's file for home. Values are read fresh on open, so a hand
    /// edit between opens shows up.
    fn open_settings_on(&mut self, target: CrabSource, cx: &mut Context<Self>) {
        self.settings_section = settings_view::SettingsSection::General;
        self.settings_cursor = 0;
        self.settings_scroll.scroll_to_item(0);
        self.settings_secret = None;
        self.settings_edit = None;
        // #3310: with a paired crab on screen the table is that crab's, not
        // this machine's. The rows come over `config/get`, so they land a
        // beat after the modal opens; until then the table stays empty rather
        // than painting this machine's values, which is exactly the lie the
        // issue is about.
        if target.host_id().is_some() {
            let crab = target;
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
                    // A late answer paints the table it was opened for
                    // (#3428): if the modal closed, or the window moved to
                    // another crab or home while the read was in flight,
                    // the answer is dropped rather than repainting a table
                    // it does not belong to.
                    if !this.settings_open || this.settings_crab.as_ref() != Some(&crab) {
                        return;
                    }
                    match read {
                        Ok(settings) => {
                            this.settings_values = settings_view::values_from_json(&settings);
                            // The identity rows are the local pairing
                            // record's (#3428): a paired crab's name and
                            // mark live in KnownInstance, not in any config
                            // the wire carries, and the table paints them
                            // through the same disabled rows the home
                            // identity uses.
                            if let Some(host_id) = crab.host_id() {
                                if let Some(entry) = this.instances.get(host_id) {
                                    let identity = [
                                        ("home_name", entry.label().to_string()),
                                        ("home_glyph", entry.glyph()),
                                    ];
                                    for (key, value) in identity {
                                        if let Some(index) = settings_view::SPECS
                                            .iter()
                                            .position(|spec| spec.key == key)
                                        {
                                            if let Some(row) = this.settings_values.get_mut(index) {
                                                *row = settings_view::RowValue::Text(value);
                                            }
                                        }
                                    }
                                }
                            }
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
        self.settings_edit = None;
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
                if matches!(spec.kind, settings_view::SettingKind::MaskedKey) {
                    // Clear the a2a key everywhere it may live: the
                    // backward-compatible `[a2a] api_key` in config.toml,
                    // and the keys.toml `[a2a]` entry the modal writes.
                    // The loader merges keys.toml over the config value,
                    // so removing only one store would leave the row
                    // lying after a restart.
                    Config::remove_key(spec.section, spec.key)
                        .and_then(|()| {
                            Config::remove_secret_section(&format!("{}.{}", spec.section, spec.key))
                        })
                        .map(|()| String::new())
                } else {
                    Config::remove_key(spec.section, spec.key).map(|()| String::new())
                }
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
            // A paired crab's Connect rows are read-only (#3428): click,
            // enter and space all refuse, whichever path reached here.
            if !settings_view::row_editable(spec, self.settings_crab.is_some()) {
                return;
            }
            match spec.kind {
                // Typed rows do not advance: enter arms the editor instead.
                // Re-arming the row that is already being edited would
                // silently drop the typed buffer, so a click there is a
                // no-op, exactly like the credential rows.
                kind @ (settings_view::SettingKind::Text
                | settings_view::SettingKind::Port
                | settings_view::SettingKind::List
                | settings_view::SettingKind::MaskedKey) => {
                    if self
                        .settings_edit
                        .as_ref()
                        .is_some_and(|(armed, _)| *armed == index)
                    {
                        return;
                    }
                    self.settings_edit = Some((index, String::new()));
                    self.settings_status =
                        Some(if matches!(kind, settings_view::SettingKind::MaskedKey) {
                            "type the key, enter saves, esc cancels; it stays masked".to_string()
                        } else {
                            "type the value, enter saves, esc cancels".to_string()
                        });
                    cx.notify();
                    return;
                }
                _ => {}
            }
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
        // Left/right only steers the step buttons' own rows: a typed row
        // edits through its buffer (#3428), and a paired crab's Connect
        // rows refuse everything (#3310 never stepped, but the guard is
        // what makes the read-only claim true).
        if !matches!(spec.kind, settings_view::SettingKind::Number { .. })
            || !settings_view::row_editable(spec, self.settings_crab.is_some())
        {
            return;
        }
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

    /// Save the armed typed-settings edit (#3428). A port that is not a
    /// whole number in range keeps the editor armed with the reason on the
    /// status line; an empty text writes nothing. The masked-key row
    /// commits through the config file's own string write, never the
    /// provider credential store, and an empty buffer writes nothing:
    /// the clear action is the removal path.
    fn settings_commit_edit(&mut self, cx: &mut Context<Self>) {
        let Some((row, buffer)) = self.settings_edit.take() else {
            return;
        };
        let Some(spec) = settings_view::SPECS.get(row) else {
            return;
        };
        let typed = buffer.trim().to_string();
        match spec.kind {
            settings_view::SettingKind::Port => match settings_view::parse_port(&typed) {
                Some(port) => self.settings_write(row, settings_view::RowValue::Number(port), cx),
                None => {
                    self.settings_edit = Some((row, buffer));
                    self.settings_status =
                        Some("port is a whole number from 1 to 65535".to_string());
                }
            },
            settings_view::SettingKind::List => {
                let items: Vec<String> = typed
                    .split(',')
                    .map(str::trim)
                    .filter(|item| !item.is_empty())
                    .map(str::to_string)
                    .collect();
                self.settings_write(row, settings_view::RowValue::List(items), cx);
            }
            settings_view::SettingKind::Text => {
                if typed.is_empty() {
                    self.settings_status = Some("nothing typed".to_string());
                } else {
                    self.settings_write(row, settings_view::RowValue::Text(typed), cx);
                }
            }
            settings_view::SettingKind::MaskedKey => {
                if typed.is_empty() {
                    self.settings_status =
                        Some("empty key not written; clear removes it".to_string());
                    cx.notify();
                    return;
                }
                // The a2a key is a secret, so its home is keys.toml, like
                // every other api key: the loader merges `[a2a] api_key`
                // from keys.toml over the config value on start, so
                // writing config.toml instead would be silently clobbered
                // the next time the process loads. The listener reads the
                // merged value, hence the restart chip.
                match Config::write_keys_key(spec.section, spec.key, &typed) {
                    Ok(()) => {
                        // The status names the key and never the value.
                        self.settings_status = Some(format!(
                            "saved {}.{}; restart the window to apply",
                            spec.section, spec.key
                        ));
                        if let Some(slot) = self.settings_values.get_mut(row) {
                            *slot = settings_view::RowValue::Masked(true);
                        }
                    }
                    Err(e) => {
                        self.settings_status = Some(format!("write failed: {e}"));
                    }
                }
            }
            _ => {}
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
        // An armed typed-settings edit takes the keyboard the same way
        // (#3428): text, port and origins buffers paint in the open, the
        // masked-key buffer stays bullets, and the commit path is
        // settings_commit_edit.
        if self.settings_edit.is_some() {
            match ks.key.as_str() {
                "escape" => {
                    self.settings_edit = None;
                    self.settings_status = None;
                }
                "enter" => self.settings_commit_edit(cx),
                "backspace" => {
                    if let Some((_, buffer)) = self.settings_edit.as_mut() {
                        buffer.pop();
                    }
                }
                "v" if ks.modifiers.platform || ks.modifiers.control => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text())
                        && let Some((_, buffer)) = self.settings_edit.as_mut()
                    {
                        buffer.push_str(&sanitize_paste(&text));
                    }
                }
                _ => {
                    if let Some(typed) = ks.key_char.as_deref()
                        && !typed.chars().any(|c| c.is_control())
                        && let Some((_, buffer)) = self.settings_edit.as_mut()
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
                &self.settings_values,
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
            &self.settings_values,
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
        // user can no longer see. The typed rows (#3428) get the same rule,
        // scoped to their own row's section.
        if section != settings_view::SettingsSection::Credentials {
            self.settings_secret = None;
        }
        if let Some((row, _)) = self.settings_edit.as_ref()
            && let Some(spec) = settings_view::SPECS.get(*row)
            && spec.group != section
        {
            self.settings_edit = None;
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
        let rows = settings_view::section_rows(active, &self.settings_values, cred_count);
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
                let editable = settings_view::row_editable(spec, self.settings_crab.is_some());
                let editing = self
                    .settings_edit
                    .as_ref()
                    .is_some_and(|(armed, _)| *armed == index);
                let control = if !editable {
                    // A paired crab's Connect rows are a read-only mirror
                    // (#3428): the row paints its value faint beside a chip
                    // instead of a control, and the row gets no listener,
                    // so a click has nothing to reach.
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(text(
                            settings_view::value_label(&value),
                            Size::Sm,
                            shown.text_faint,
                        ))
                        .child(text("read only", Size::Xs, shown.text_faint))
                } else if editing {
                    // The armed editor: the masked-key buffer paints as
                    // bullets, the typed rows paint in the open.
                    let shown_buffer = match self.settings_edit.as_ref() {
                        Some((_, buffer))
                            if matches!(spec.kind, settings_view::SettingKind::MaskedKey) =>
                        {
                            "\u{2022}".repeat(buffer.chars().count().max(1))
                        }
                        Some((_, buffer)) => buffer.clone(),
                        None => String::new(),
                    };
                    div().child(text(
                        format!("{shown_buffer} (enter saves, esc cancels)"),
                        Size::Sm,
                        shown.accent,
                    ))
                } else if matches!(spec.kind, settings_view::SettingKind::Number { .. }) {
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
                } else if matches!(spec.kind, settings_view::SettingKind::MaskedKey) {
                    // The key itself is never in a row (#3428): configured
                    // says yes, and a configured row offers clear, which is
                    // the removal path through write_op -> Config::remove_key.
                    let configured = matches!(value, settings_view::RowValue::Masked(true));
                    let shell = div().flex().flex_row().items_center().gap_2().child(text(
                        settings_view::value_label(&value),
                        Size::Sm,
                        if configured {
                            shown.text_muted
                        } else {
                            shown.text_faint
                        },
                    ));
                    if !configured {
                        shell
                    } else {
                        let clear = cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
                            // The row's own click arms the editor; the button
                            // must not bubble into it or one press would do
                            // both.
                            cx.stop_propagation();
                            this.settings_write(index, settings_view::RowValue::Masked(false), cx);
                        });
                        shell.child(
                            div()
                                .id(SharedString::from(format!("settings-clear-{index}")))
                                .cursor_pointer()
                                .px_1()
                                .on_click(clear)
                                .child(text("clear", Size::Sm, shown.amber)),
                        )
                    }
                } else {
                    div().child(text(
                        settings_view::value_label(&value),
                        Size::Sm,
                        shown.accent,
                    ))
                };
                // The bind row speaks for the startup gate (#3428): the
                // server refuses a non-loopback bind with no api key, so
                // the row carries that consequence instead of looking
                // silently safe.
                let warning = if spec.key == "bind" {
                    settings_view::bind_warning(&self.settings_values)
                } else {
                    None
                };
                let row = settings_modal::row_shell(
                    SharedString::from(format!("settings-row-{index}")),
                    self.settings_cursor == index,
                    spec.label,
                    spec.blurb,
                    spec.restart,
                    warning,
                    control,
                );
                if !editable {
                    body.push(row.into_any_element());
                } else {
                    let pick = cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
                        this.settings_cursor = index;
                        this.settings_advance(index, cx);
                    });
                    body.push(row.on_click(pick).into_any_element());
                }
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
                None,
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
            "tab sections · up/down move · enter changes or edits · left/right adjust · keys stay masked",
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
