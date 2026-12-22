//! The screens the right pane swaps to: usage, mission control, themes,
//! fonts, the directory picker, help and the files list.
//!
//! Part of the dashboard split (#2822): the same inherent impl, moved out of
//! `main.rs` so a rail change and an onboarding change stop sharing a file.

use super::*;
use crate::help_view::{CommandLists, load_commands};
use crate::status::tilde_path;

impl Dashboard {
    /// ctrl+u: open the usage ledger, or return to the conversation. The panes
    /// never mix and the chat stays exactly where it was.
    pub(crate) fn toggle_usage(&mut self, cx: &mut Context<Self>) {
        match self.screen {
            Screen::Chat => self.screen = Screen::Usage,
            Screen::Usage => {
                self.screen = Screen::Chat;
                if let Some(id) = self.chat_session
                    && self.chat_state.transcript.turns.is_empty()
                    && self.chat_state.transcript.hidden == 0
                    && self.chat_state.transcript.error.is_none()
                {
                    self.open_session(id, cx);
                    return;
                }
            }
            Screen::Files => self.screen = Screen::Usage,
            Screen::MissionControl => self.screen = Screen::Usage,
            Screen::Models => self.screen = Screen::Usage,
            // Usage from the wizard: the screen closes first, so the ledger is
            // not left behind a half-filled form.
            Screen::Onboard => {
                self.onboard = None;
                self.screen = Screen::Usage;
            }
            // The skills list is a full screen too: ctrl+shift+u leaves it for
            // the ledger, the same as any other screen.
            Screen::Skills => self.screen = Screen::Usage,
            Screen::Projects => self.screen = Screen::Usage,
            // The picker is transient: the chord just closes it, the way Esc
            // does, instead of hopping to the ledger.
            Screen::DirectoryPicker => self.screen = Screen::Chat,
        }
        self.refocus_screen();
        cx.notify();
    }

    /// The visible period switcher is another door into the same period
    /// loader as the terminal's t/w/m/a keys, not a second filter path.
    pub(crate) fn usage_period_switcher(&self, cx: &mut Context<Self>) -> Div {
        let mut bar = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(text("Period", Size::Xs, palette::current().text_muted));
        for (period, label, id) in [
            (Period::Today, "Today", "usage-period-today"),
            (Period::Week, "Week", "usage-period-week"),
            (Period::Month, "Month", "usage-period-month"),
            (Period::AllTime, "All time", "usage-period-all-time"),
        ] {
            let active = self.dash.period == period;
            bar = bar.child(
                usage_view::period_tab(label, active)
                    .id(id)
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.set_usage_period(period, cx);
                    })),
            );
        }
        bar
    }

    pub(crate) fn set_usage_period(&mut self, period: Period, cx: &mut Context<Self>) {
        if !self.dash.set_period(period) {
            return;
        }
        // #3339, #3394: the tabs are the other way into the ledger
        // `reload_usage` reads, so they read the same crab. They used to open
        // this machine's path whatever the panel showed, which under a paired crab
        // replaced its ledger with this machine's spend.
        logging::info(&format!("period -> {period:?}: fetching"));
        self.pending += 1;
        let pending = self.pending;
        let crab = self.crab.clone();
        cx.spawn(async move |this, cx| {
            // The fetch runs on its own big-stack thread (see `load_view`):
            // gpui's background workers are dispatch-queue threads with tiny
            // stacks. The previous view stays visible until the result lands.
            let state = load_view(crab, period).await;
            this.update(cx, |this, cx| {
                if pending == this.pending {
                    this.state = state;
                    logging::info("period fetch applied");
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// `/mission-control`: the window's copy of the terminal's screen. The
    /// panels are drawn from the same services the terminal reads, so the
    /// screen answers with live data rather than a mock row (#2426).
    pub(crate) fn open_mission_control(&mut self, cx: &mut Context<Self>) {
        self.onboard = None;
        self.screen = Screen::MissionControl;
        // A new visit starts on the grid, with the selected card clamped to
        // the snapshot that is on hand.
        self.mc_nav = mission_control::Nav::default();
        self.mc_nav.clamp(self.mc.as_ref());
        // A decision's message belongs to the visit that made it.
        self.mc_notice = None;
        // The four services are read once, on entry, exactly as the terminal
        // does on open. A frame never waits on SQLite.
        self.fetch_mission_control(cx);
        // The root takes the keyboard, as on the ledger: the panel keys are
        // not the composer's, and a stale editor focus would send a message.
        self.refocus_screen();
        cx.notify();
    }

    /// Open Mission Control on a named panel (#3338). The rail's Schedules card
    /// lands on the schedule list, not on Inbox: the card names the Schedule
    /// panel, and a door that opens somewhere else is a door that lies.
    ///
    /// The common entry path resets a new visit to the grid first; the named
    /// panel is then selected at panel depth. The fetch, clamp and focus
    /// handoff still stay in that one entry path.
    pub(crate) fn open_mission_control_panel(
        &mut self,
        panel: crate::mission_control::Panel,
        cx: &mut Context<Self>,
    ) {
        self.open_mission_control(cx);
        self.mc_nav.panel = panel;
        self.mc_nav.depth = mission_control::Depth::Panel;
        cx.notify();
    }

    /// Read the Mission Control snapshot on the bridge's DB thread and apply
    /// it only if the screen is still asking for that same window; a stale
    /// read paints nothing.
    pub(crate) fn fetch_mission_control(&mut self, cx: &mut Context<Self>) {
        if self.mc_loading {
            return;
        }
        // The snapshot is read from the crab on screen (#3394): this
        // machine's ledger for this crab, the host's own loader over
        // `mission/snapshot` for a paired one. It used to read this machine's path
        // whatever the panel showed, and then refused under a paired crab
        // (#3336) rather than paint the wrong box.
        self.mc_loading = true;
        self.mc_err = None;
        let crab = self.crab.clone();
        let window = self.mc_window;
        let epoch = self.crab_epoch;
        cx.spawn(async move |this, cx| {
            let result = mission_control::load(crab, window).await;
            this.update(cx, |this, cx| {
                // Read for a crab the window has since left: dropped, and the
                // slot stays held by the read that crab started, so this
                // answer cannot paint the new crab's panels (#3316).
                if this.crab_epoch != epoch {
                    return;
                }
                this.mc_loading = false;
                if this.mc_window == window {
                    match result {
                        Ok(snapshot) => {
                            this.mc = Some(snapshot);
                            this.mc_err = None;
                        }
                        // The view prints this verbatim (#3336). The line is
                        // already a sentence (`crab_source::refusal_line`), so
                        // a host's refusal reads as one, not as a broken read.
                        Err(e) => this.mc_err = Some(e.into()),
                    }
                    // A fresh read can be shorter than the last one; the
                    // selection follows it instead of pointing past the end.
                    this.mc_nav.clamp(this.mc.as_ref());
                } else {
                    // The window moved while this read was in flight, so this
                    // answer is for a window nobody is looking at: read the
                    // one that is showing now.
                    this.fetch_mission_control(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Esc, or `/usage` reached from here: back to the conversation, landing
    /// on its newest row. It used to promise "exactly where it was left",
    /// which is the wrong promise twice over: rows land while a panel is
    /// open, and a reader who stepped away did not ask to be parked in
    /// history when they come back (#2698).
    pub(crate) fn close_mission_control(&mut self, cx: &mut Context<Self>) {
        self.screen = Screen::Chat;
        self.refocus_screen();
        cx.notify();
    }

    /// Mission Control's bare keys, the terminal's own bindings: Tab and `l`
    /// walk the panels, `h` and Shift-Tab walk them back, `j`/`k` and the
    /// arrows move the row, `g`/`G` jump to the ends, Enter opens the record.
    pub(crate) fn mission_control_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let ks = &ev.keystroke;
        // Chords belong to the window (zoom, the screen doors), never to a
        // panel: swallowing them would break the keys that leave the screen.
        if ks.modifiers.control || ks.modifiers.platform || ks.modifiers.alt {
            return;
        }
        // The log viewer takes every key while it is open, the terminal's own
        // rule: a stray keystroke must not move a selection nobody can see.
        if self.mc_logs.is_some() {
            let key = ks.key.clone();
            let shift = ks.modifiers.shift;
            let close = self
                .mc_logs
                .as_mut()
                .is_some_and(|viewer| mission_control::log_key(viewer, &key, shift));
            if close {
                self.mc_logs = None;
            }
            cx.notify();
            return;
        }
        // Uppercase L opens the log viewer, because lowercase `l` cycles the
        // panels, exactly as the terminal binds it (#1528).
        if ks.modifiers.shift && ks.key == "l" {
            // The log viewer reads this machine's log file. With a paired crab
            // on screen the window says so instead of opening the wrong tail
            // (#3314).
            if self.remote_blocks_local("The log viewer", cx) {
                return;
            }
            let mut viewer = LogViewerState::open();
            // Land on the newest entries: the thing just reproduced is at the
            // end of the file, not the start of the window.
            viewer.scroll_to_end();
            self.mc_logs = Some(viewer);
            self.mc_nav.detail = false;
            cx.notify();
            return;
        }
        // The window filter the footer advertises: D/W/M/A, the terminal's
        // capitals, so the bare letters stay free for apply and reject. A new
        // window is a new read: the numbers are the services' to produce,
        // never arithmetic done in the frame. Asking again for the window
        // already on screen is not a read at all (#2426).
        if ks.modifiers.shift {
            match mission_control::window_key(self.mc_window, &ks.key) {
                mission_control::WindowKey::Switch(window) => {
                    self.mc_window = window;
                    self.fetch_mission_control(cx);
                    return;
                }
                // The window is already the one asked for: the capital is
                // still the filter's, so it is swallowed rather than falling
                // through to the inbox, where `a` applies a proposal.
                mission_control::WindowKey::Same => return,
                mission_control::WindowKey::Pass => {}
            }
        }
        // Decide a proposal: `a` installs it, `r` archives it, the terminal's
        // own letters. Lowercase on purpose: the capitals are already the
        // analytics window filter, so `A` re-windows and `a` applies.
        let decision = match ks.key.as_str() {
            "a" => Some(mission_control::Decision::Apply),
            "r" => Some(mission_control::Decision::Reject),
            _ => None,
        };
        if let Some(decision) = decision {
            self.decide_selected(decision, cx);
            return;
        }
        match ks.key.as_str() {
            // Shift+tab arrives as `tab` with the shift modifier on macOS
            // (#3510); `backtab` stays for a platform that spells it so.
            "tab" if ks.modifiers.shift => self.mc_nav.focus_prev(self.mc.as_ref()),
            "tab" | "l" => self.mc_nav.focus_next(self.mc.as_ref()),
            "backtab" | "h" => self.mc_nav.focus_prev(self.mc.as_ref()),
            "up" | "k" => self.mc_nav.move_selection(self.mc.as_ref(), -1),
            "down" | "j" => self.mc_nav.move_selection(self.mc.as_ref(), 1),
            "home" => self.mc_nav.home(),
            "end" => self.mc_nav.end(self.mc.as_ref()),
            "g" if ks.modifiers.shift => self.mc_nav.end(self.mc.as_ref()),
            "g" => self.mc_nav.home(),
            "enter" => {
                if !self.mc_nav.detail {
                    self.mc_nav.open_detail(self.mc.as_ref());
                }
            }
            _ => return,
        }
        self.mc_nav.clamp(self.mc.as_ref());
        cx.notify();
    }

    /// `a` / `r`: apply or reject the selected proposal through the same
    /// `RsiProposalsTool` the terminal and the agent use, so an applied
    /// proposal is byte-identical whichever client asked (#2426).
    ///
    /// Both keys are the inbox's, as in the terminal: the other panels hold
    /// no proposal to decide.
    pub(crate) fn decide_selected(
        &mut self,
        decision: mission_control::Decision,
        cx: &mut Context<Self>,
    ) {
        if self.mc_nav.panel != mission_control::Panel::Inbox {
            return;
        }
        let Some(item) = self
            .mc
            .as_ref()
            .and_then(|snapshot| snapshot.inbox.get(self.mc_nav.selected))
            .cloned()
        else {
            return;
        };
        let verb = match decision {
            mission_control::Decision::Apply => "Apply",
            mission_control::Decision::Reject => "Reject",
        };
        // The decision runs on the crab whose inbox is on screen (#3401): this
        // machine's files with the running agent's registry, or the host's
        // own over `mission/decide`. #3394 refused it under a paired crab,
        // because it used to run this machine's `RsiProposalsTool` on a
        // proposal id from the host's inbox.
        let crab = self.crab.clone();
        let registry = agent_bridge::bridge().map(|bridge| bridge.service.tool_registry().clone());
        if crab.as_remote().is_none() && registry.is_none() {
            self.mc_notice = Some(mission_control::Notice {
                text: format!("{verb} failed: the agent is not running"),
                ok: false,
            });
            cx.notify();
            return;
        }
        let epoch = self.crab_epoch;
        cx.spawn(async move |this, cx| {
            let result =
                mission_control::decide(crab, registry, item.id, item.kind, decision).await;
            this.update(cx, |this, cx| {
                // Decided on a crab the window has since left: its notice
                // must not land on the new crab's panels, which the swap
                // already reads afresh.
                if this.crab_epoch != epoch {
                    return;
                }
                this.mc_notice = Some(match result {
                    Ok(text) => mission_control::Notice { text, ok: true },
                    Err(e) => mission_control::Notice {
                        text: format!("{verb} failed: {e}"),
                        ok: false,
                    },
                });
                // A decided record must not leave its popup describing the
                // row that took its place: the overlay closes, and the list
                // plus the notice say what happened.
                this.mc_nav.back();
                // The inbox is one row shorter now, so every panel is read
                // again: the selection follows the list the row left behind.
                this.mc_loading = false;
                this.fetch_mission_control(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// ctrl+shift+t: the theme modal (#2619). It opens over the conversation,
    /// centred, so the choice is made against real content. Picking a card
    /// saves it at once, the way Telegram's theme picker does; there is no
    /// draft to keep or discard.
    pub(crate) fn toggle_themes(&mut self, cx: &mut Context<Self>) {
        if self.themes_open {
            self.close_themes(cx);
            return;
        }
        // The wheel opens on the accent in force, so a second visit starts
        // where the first left off.
        let accent = palette::saved_mode()
            .1
            .as_deref()
            .and_then(gui_theme::parse_accent)
            .unwrap_or(gui_theme::DEFAULT_ACCENT);
        let (hue, sat, val) = gui_theme::rgb_to_hsv(accent);
        self.themes_hue = hue;
        self.themes_sat = sat.max(0.25);
        self.themes_val = val.max(0.35);
        self.themes_card = match palette::saved_mode().0 {
            GuiTheme::Orgn => 0,
            GuiTheme::Light => 1,
            GuiTheme::Custom => 2,
            GuiTheme::Auto => 3,
        };
        if let Ok(config) = Config::load() {
            self.window_transparency =
                gui_theme::clamp_window_transparency(config.gui.transparency);
        }
        self.themes_drag = None;
        self.themes_transparency_drag = false;
        self.themes_open = true;
        // The window's root takes the keyboard, not the composer: the modal
        // owns the arrows and Enter, so a stale editor focus would send a
        // message instead.
        self.refocus_overlay();
        cx.notify();
    }

    /// Leave the theme modal. A pick was already saved, so closing only puts
    /// the screen back; a card the arrows merely previewed is undone here, so
    /// the window never keeps a theme the config does not hold.
    pub(crate) fn close_themes(&mut self, cx: &mut Context<Self>) {
        self.themes_drag = None;
        self.themes_transparency_drag = false;
        // A release has already persisted the value. A close during a drag
        // has not, so the saved config is the correct preview rollback (#2922).
        if let Ok(config) = Config::load() {
            self.window_transparency =
                gui_theme::clamp_window_transparency(config.gui.transparency);
        }
        self.themes_open = false;
        self.fonts_open = false;
        palette::adopt(palette::saved());
        self.refocus_overlay();
        cx.notify();
    }

    /// The accent the wheel is painting right now.
    pub(crate) fn themes_accent(&self) -> u32 {
        gui_theme::hsv_to_rgb(self.themes_hue, self.themes_sat, self.themes_val)
    }

    /// Start a whole-window transparency drag (#2922). The value paints live,
    /// but the config is untouched until release.
    pub(crate) fn transparency_press_at(&mut self, x: f32, y: f32) -> bool {
        self.themes_transparency_drag = false;
        let Some(bounds) = *self.themes_transparency_track.borrow() else {
            return false;
        };
        if !accent::inside(bounds, x, y, accent::SLACK) {
            return false;
        }
        let position = accent::slider_value(bounds, x);
        self.window_transparency = gui_theme::transparency_from_slider(position);
        self.themes_transparency_drag = true;
        self.themes_drag = None;
        true
    }

    /// Follow a transparency drag even after the pointer leaves the track.
    pub(crate) fn transparency_drag_to(&mut self, x: f32) -> bool {
        if !self.themes_transparency_drag {
            return false;
        }
        if let Some(bounds) = *self.themes_transparency_track.borrow() {
            let position = accent::slider_value(bounds, x);
            self.window_transparency = gui_theme::transparency_from_slider(position);
        }
        true
    }

    /// Persist the transparency a drag settled on (#2922).
    pub(crate) fn keep_transparency(&mut self, cx: &mut Context<Self>) {
        if !self.themes_transparency_drag {
            return;
        }
        self.themes_transparency_drag = false;
        let value = self.window_transparency;
        match Config::write_key("gui", "transparency", &value.to_string()) {
            Ok(_) => logging::info(&format!(
                "themes: kept whole-window transparency at {value}%"
            )),
            Err(e) => logging::error(&format!(
                "themes: could not save whole-window transparency {value}%: {e}"
            )),
        }
        cx.notify();
    }

    /// The modal's own keys. The arrows walk the four cards without writing
    /// anything, so the window repaints in the card under the keyboard and the
    /// choice is made by looking. Enter saves the card it stands on; Escape
    /// closes and leaves the saved theme alone. Every other key is swallowed,
    /// because the window behind the modal is not listening (#2619).
    pub(crate) fn theme_modal_key(&mut self, ks: &gpui::Keystroke, cx: &mut Context<Self>) {
        const CARDS: [GuiTheme; 4] = [
            GuiTheme::Orgn,
            GuiTheme::Light,
            GuiTheme::Custom,
            GuiTheme::Auto,
        ];
        match ks.key.as_str() {
            "escape" => {
                // The font list is the innermost surface, so Escape closes it
                // before the modal (#2786).
                if self.fonts_open {
                    self.fonts_open = false;
                    cx.notify();
                } else {
                    self.close_themes(cx);
                }
            }
            "left" | "up" => {
                self.themes_card = (self.themes_card + 3) % 4;
                let card = CARDS[self.themes_card];
                self.preview_card(card, cx);
            }
            "tab" => {
                // Shift steps back the way left and up do (#3510).
                let step = if ks.modifiers.shift { 3 } else { 1 };
                self.themes_card = (self.themes_card + step) % 4;
                let card = CARDS[self.themes_card];
                self.preview_card(card, cx);
            }
            "right" | "down" => {
                self.themes_card = (self.themes_card + 1) % 4;
                let card = CARDS[self.themes_card];
                self.preview_card(card, cx);
            }
            "enter" => {
                let card = CARDS[self.themes_card.min(3)];
                self.pick_theme(card, cx);
                // Custom is the only card with something left to do under it:
                // the wheel edits the accent, so picking it keeps the modal.
                if card != GuiTheme::Custom {
                    self.close_themes(cx);
                } else {
                    cx.notify();
                }
            }
            _ => {}
        }
    }

    /// Repaint the window in a card's theme without saving it. The arrows walk
    /// the four cards this way, so the choice is made by looking; nothing is
    /// written until a pick, and closing puts the saved theme back.
    pub(crate) fn preview_card(&mut self, mode: GuiTheme, cx: &mut Context<Self>) {
        let accent = if mode == GuiTheme::Custom {
            Some(gui_theme::format_accent(self.themes_accent()))
        } else {
            palette::saved_mode().1
        };
        palette::adopt(gui_theme::resolve(
            mode,
            palette::system_is_dark(),
            accent.as_deref(),
            palette::saved_base(),
        ));
        cx.notify();
    }

    /// Turn a point in window coordinates into the accent control under it and
    /// start dragging it. A press that lands on none of them is ignored, so a
    /// click on the card's padding does not move the colour.
    pub(crate) fn themes_press_at(&mut self, x: f32, y: f32) -> bool {
        let boxed = |area: &std::rc::Rc<std::cell::RefCell<Option<[f32; 4]>>>| *area.borrow();
        if let Some(bounds) = boxed(&self.themes_wheel)
            && let Some(hit) = accent::wheel_hit(bounds, x, y)
        {
            self.themes_hue = hit.hue;
            // Past the rim the drag pins to full saturation instead of
            // wrapping, so a fast flick outward keeps the colour it had.
            self.themes_sat = hit.saturation;
            self.themes_drag = Some(accent::Drag::Wheel);
            return true;
        }
        if let Some(bounds) = boxed(&self.themes_sat_track)
            && accent::inside(bounds, x, y, accent::SLACK)
        {
            self.themes_sat = accent::slider_value(bounds, x);
            self.themes_drag = Some(accent::Drag::Saturation);
            return true;
        }
        if let Some(bounds) = boxed(&self.themes_val_track)
            && accent::inside(bounds, x, y, accent::SLACK)
        {
            self.themes_val = accent::slider_value(bounds, x);
            self.themes_drag = Some(accent::Drag::Value);
            return true;
        }
        false
    }

    /// Move the control a drag already holds. The pointer is followed even
    /// once it leaves the painted box, the way a slider normally behaves, so a
    /// fast drag cannot drop the value halfway.
    pub(crate) fn themes_drag_to(&mut self, x: f32, y: f32) -> bool {
        let drag = match self.themes_drag {
            Some(drag) => drag,
            None => return false,
        };
        match drag {
            accent::Drag::Wheel => {
                // A wheel is polar, so a drag reads the angle from wherever the
                // pointer went and pins the saturation at the rim.
                if let Some(hit) = (*self.themes_wheel.borrow())
                    .and_then(|bounds| accent::wheel_drag(bounds, x, y))
                {
                    self.themes_hue = hit.hue;
                    self.themes_sat = hit.saturation;
                }
                true
            }
            accent::Drag::Saturation => {
                if let Some(bounds) = *self.themes_sat_track.borrow() {
                    self.themes_sat = accent::slider_value(bounds, x);
                }
                true
            }
            accent::Drag::Value => {
                if let Some(bounds) = *self.themes_val_track.borrow() {
                    self.themes_val = accent::slider_value(bounds, x);
                }
                true
            }
        }
    }

    /// Pick a card: apply the theme and save it in one step (#2619).
    pub(crate) fn pick_theme(&mut self, mode: GuiTheme, cx: &mut Context<Self>) {
        let hex = gui_theme::format_accent(self.themes_accent());
        let name = match mode {
            GuiTheme::Orgn => "orgn",
            GuiTheme::Light => "light",
            GuiTheme::Custom => "custom",
            GuiTheme::Auto => "auto",
        };
        match Config::write_key_string("gui", "theme", name) {
            Ok(()) => logging::info(&format!("themes: kept '{name}' as [gui] theme")),
            Err(e) => logging::error(&format!("themes: could not save '{name}': {e}")),
        }
        // Only `custom` carries an accent; the other three keep whatever was
        // saved, so switching away and back does not lose the wheel's colour.
        let accent = if mode == GuiTheme::Custom {
            match Config::write_key_string("gui", "custom_accent", &hex) {
                Ok(()) => logging::info(&format!("themes: kept accent {hex}")),
                Err(e) => logging::error(&format!("themes: could not save accent {hex}: {e}")),
            }
            Some(hex)
        } else {
            palette::saved_mode().1
        };
        palette::remember_mode(mode, accent.clone());
        palette::adopt(gui_theme::resolve(
            mode,
            palette::system_is_dark(),
            accent.as_deref(),
            palette::saved_base(),
        ));
        cx.notify();
    }

    /// Keep a background from the base picker (#2746).
    ///
    /// The base belongs to `custom`, so a pick switches the window to it and
    /// saves both halves of the pair: the canvas, and the accent the wheel
    /// holds. Everything else in the palette is derived, so nothing else has
    /// to be stored.
    pub(crate) fn pick_base(&mut self, bg: u32, cx: &mut Context<Self>) {
        let base = gui_theme::format_accent(bg);
        match Config::write_key_string("gui", "base", &base) {
            Ok(()) => logging::info(&format!("themes: kept base {base}")),
            Err(e) => logging::error(&format!("themes: could not save base {base}: {e}")),
        }
        let accent = gui_theme::format_accent(self.themes_accent());
        match Config::write_key_string("gui", "custom_accent", &accent) {
            Ok(()) => logging::info(&format!("themes: kept accent {accent}")),
            Err(e) => logging::error(&format!("themes: could not save accent {accent}: {e}")),
        }
        match Config::write_key_string("gui", "theme", "custom") {
            Ok(()) => logging::info("themes: kept 'custom' as [gui] theme"),
            Err(e) => logging::error(&format!("themes: could not save 'custom': {e}")),
        }
        palette::remember_base(Some(bg));
        palette::remember_mode(GuiTheme::Custom, Some(accent.clone()));
        palette::adopt(gui_theme::resolve(
            GuiTheme::Custom,
            palette::system_is_dark(),
            Some(&accent),
            Some(bg),
        ));
        self.themes_card = 2;
        cx.notify();
    }

    /// Repaint the window with the accent the wheel is showing, without
    /// saving it: a drag paints live, and the save lands on release.
    pub(crate) fn preview_accent(&mut self, cx: &mut Context<Self>) {
        let hex = gui_theme::format_accent(self.themes_accent());
        palette::preview(GuiTheme::Custom, Some(&hex));
        cx.notify();
    }

    /// Save the accent a drag settled on (#2619). A release with no drag under
    /// it is not a save: it is a click that missed every control.
    pub(crate) fn keep_accent(&mut self, cx: &mut Context<Self>) {
        if self.themes_drag.is_none() {
            return;
        }
        self.themes_drag = None;
        let hex = gui_theme::format_accent(self.themes_accent());
        match Config::write_key_string("gui", "custom_accent", &hex) {
            Ok(()) => logging::info(&format!("themes: kept accent {hex}")),
            Err(e) => logging::error(&format!("themes: could not save accent {hex}: {e}")),
        }
        // The wheel only shows under `custom`, so the mode in force is the one
        // to keep; the accent rides along with it.
        palette::remember_mode(palette::saved_mode().0, Some(hex));
        cx.notify();
    }

    /// The theme modal itself: a centred card over the window, the shape of
    /// Telegram's picker. A card applies and saves on the click, so there is no
    /// Keep button; Escape and a click on the scrim close it. Custom keeps the
    /// modal open, because the wheel beneath the cards is the point of picking
    /// it (#2619).
    ///
    /// It is attached last in the root's paint order, so while it is open it is
    /// the surface the user is looking at and the only one the pointer reaches.
    pub(crate) fn themes_modal(&self, cx: &mut Context<Self>) -> AnyElement {
        let saved = palette::saved_mode().0;
        let shown = palette::current();
        let accent = shown.accent;
        let base = palette::saved_base();
        let dark = palette::system_is_dark();
        let mut cards: Vec<Stateful<Div>> = Vec::with_capacity(themes_view::CARDS.len());
        for (index, &(mode, label, hint)) in themes_view::CARDS.iter().enumerate() {
            let pick = cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
                this.themes_card = index;
                this.pick_theme(mode, cx);
                // Custom needs the wheel, so its click leaves the modal
                // standing; the other three are complete on their own.
                if mode != GuiTheme::Custom {
                    this.close_themes(cx);
                }
            });
            // A card is a miniature of the window it would paint, so it is
            // resolved here, where the chosen base and the wheel's accent are
            // both known, instead of asking the system inside the card
            // (#2746).
            let card_accent =
                (mode == GuiTheme::Custom).then(|| gui_theme::format_accent(self.themes_accent()));
            let shown = gui_theme::resolve(mode, dark, card_accent.as_deref(), base);
            cards.push(
                themes_view::card(mode, label, hint, self.themes_card == index, accent, shown)
                    .on_click(pick),
            );
        }
        // The base picker (#2746): six canvases, each a background and nothing
        // else, because every other token is derived from it. The rows are
        // minted here for the same reason the font rows are: only this `cx`
        // can make a click listener.
        let base_picks: Vec<Stateful<Div>> = gui_theme::BASES
            .iter()
            .map(|&(bg, name)| {
                let selected = base == Some(bg);
                let pick = cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
                    this.pick_base(bg, cx);
                });
                themes_view::swatch(bg, name, selected, shown).on_click(pick)
            })
            .collect();
        let base_row = themes_view::base_row(base, base_picks, shown);
        // Whole-window transparency has its own track and save lifecycle, so
        // it never pretends to be part of the custom accent (#2922).
        let transparency_press = cx.listener(|this, ev: &MouseDownEvent, _window, cx| {
            let x = f32::from(ev.position.x);
            let y = f32::from(ev.position.y);
            if this.transparency_press_at(x, y) {
                cx.notify();
            }
        });
        let transparency_slide = cx.listener(|this, ev: &MouseMoveEvent, _window, cx| {
            if this.transparency_drag_to(f32::from(ev.position.x)) {
                cx.notify();
            }
        });
        let transparency_release = cx.listener(|this, _ev: &MouseUpEvent, _window, cx| {
            this.keep_transparency(cx);
        });
        let transparency_release_out = cx.listener(|this, _ev: &MouseUpEvent, _window, cx| {
            this.keep_transparency(cx);
        });
        let transparency_row = div()
            .id("theme-transparency-row")
            .on_mouse_down(MouseButton::Left, transparency_press)
            .on_mouse_move(transparency_slide)
            .on_mouse_up(MouseButton::Left, transparency_release)
            .on_mouse_up_out(MouseButton::Left, transparency_release_out)
            .child(themes_view::transparency_row(
                self.window_transparency,
                shown,
                self.themes_transparency_track.clone(),
            ));
        // The accent wheel follows the same live-preview and release-to-save
        // lifecycle as transparency, so a drag never writes once per frame.
        let press = cx.listener(|this, ev: &MouseDownEvent, _window, cx| {
            let x = f32::from(ev.position.x);
            let y = f32::from(ev.position.y);
            if this.themes_press_at(x, y) {
                this.preview_accent(cx);
            }
        });
        let slide = cx.listener(|this, ev: &MouseMoveEvent, _window, cx| {
            let x = f32::from(ev.position.x);
            let y = f32::from(ev.position.y);
            if this.themes_drag_to(x, y) {
                this.preview_accent(cx);
            }
        });
        let release = cx.listener(|this, _ev: &MouseUpEvent, _window, cx| {
            this.keep_accent(cx);
        });
        // A drag that ends outside the row still saves: `keep_accent` ignores a
        // release with no drag under it.
        let release_out = cx.listener(|this, _ev: &MouseUpEvent, _window, cx| {
            this.keep_accent(cx);
        });
        let accent_row = (saved == GuiTheme::Custom).then(|| {
            let areas = themes_view::AccentAreas {
                wheel: self.themes_wheel.clone(),
                saturation: self.themes_sat_track.clone(),
                value: self.themes_val_track.clone(),
            };
            let hex = gui_theme::format_accent(self.themes_accent());
            let shown = palette::current();
            div()
                .id("theme-accent-row")
                .on_mouse_down(MouseButton::Left, press)
                .on_mouse_move(slide)
                .on_mouse_up(MouseButton::Left, release)
                .on_mouse_up_out(MouseButton::Left, release_out)
                .child(themes_view::accent_row(
                    self.themes_hue,
                    self.themes_sat,
                    self.themes_val,
                    &hex,
                    shown,
                    areas,
                ))
                .into_any_element()
        });
        // The font row (#2786): the family in force, and the machine's
        // families under it once the row is opened. The rows are built here
        // because only this `cx` can mint a click listener, and only while the
        // list is open: the catalog is the whole machine, so a closed row must
        // not build three hundred elements on every frame.
        let current_font = fonts::current_ui();
        let font_picks: Vec<Stateful<Div>> = if self.fonts_open {
            fonts::picker_rows()
                .into_iter()
                .map(|family| {
                    let selected = family.eq_ignore_ascii_case(&current_font);
                    // The id and the label are read before the family moves
                    // into the listener, which is the only thing that needs it
                    // after the row is built.
                    let id = SharedString::from(format!("theme-font-{family}"));
                    let label = SharedString::from(gui_font::row_label(&family));
                    let pick = cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
                        this.pick_font(&family, cx);
                    });
                    div()
                        .id(id)
                        .flex()
                        .flex_row()
                        .items_center()
                        .w_full()
                        .px_2()
                        .py_1()
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .hover(|d| d.bg(rgb(shown.panel_hi)))
                        .text_xs()
                        .text_color(rgb(if selected {
                            shown.accent
                        } else {
                            shown.text_normal
                        }))
                        .child(label)
                        .on_click(pick)
                })
                .collect()
        } else {
            Vec::new()
        };
        let font_toggle = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
            this.toggle_fonts(cx);
        });
        let font_row =
            themes_view::font_row(&current_font, self.fonts_open, font_toggle, font_picks);
        let dismiss = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
            this.close_themes(cx);
        });
        themes_view::modal(
            cards,
            base_row,
            transparency_row,
            accent_row,
            font_row,
            "A click saves the card at once; the arrows walk them and Enter picks.",
            dismiss,
        )
        .into_any_element()
    }

    /// Open or close the font list under the theme cards (#2786).
    pub(crate) fn toggle_fonts(&mut self, cx: &mut Context<Self>) {
        self.fonts_open = !self.fonts_open;
        cx.notify();
    }

    /// Keep a family from the font list (#2786). A pick saves at once, the way
    /// a theme card does, and closes the list so the modal stays the size it
    /// was. The whole window repaints in the new family on the next frame.
    pub(crate) fn pick_font(&mut self, family: &str, cx: &mut Context<Self>) {
        match fonts::keep_ui(family) {
            Ok(()) => logging::info(&format!(
                "fonts: kept '{}' as [gui] font",
                fonts::current_ui()
            )),
            Err(e) => logging::error(&format!("fonts: could not save '{family}': {e}")),
        }
        self.fonts_open = false;
        cx.notify();
    }

    /// `/cd` with no argument: the directory picker screen (#2527). The
    /// terminal opens its dialog on the session's working directory; the
    /// window opens the same screen on the same seed, so both surfaces
    /// answer the same key with the same screen. Needs an open conversation
    /// like every other session-bound command here.
    pub(crate) fn open_cd_picker(&mut self, cx: &mut Context<Self>) {
        // The leaf the reader is looking at, not the window's chat leaf. In a
        // split those are different sessions, and reading `chat_session` here
        // opened the picker seeded with somebody else's directory (#3036).
        // A paired crab's conversation is the remote transcript's (#3374):
        // with a crab on screen the window holds no local leaf, so the folder
        // chip under its composer wrote "no conversation" into a notice the
        // remote panel does not draw, and opened nothing.
        let target = match self.remote_transcript.as_ref() {
            Some(remote) if self.instance_remote_open() => Some(remote.session_id),
            _ => self.focused_pane(),
        };
        let Some(session) = target else {
            // The log says why (#3395): under a crab this notice is not drawn,
            // and a refused open left nothing to tell it from a dead click.
            logging::warn("cd picker: no conversation to open it for");
            self.turn
                .live
                .notices
                .push("No conversation is open. Type /new first.".to_string());
            cx.notify();
            return;
        };
        // The seed is the session's own directory, read from the crab that owns
        // the session (#3312). Over the wire it is asked for rather than
        // guessed: the host resolves `sessionId` to the directory it has on
        // disk, and this window has no idea what that path is. An empty seed
        // means exactly that, "ask the host", and `cd_refresh` fills it in.
        let remote = self.crab.host_id().is_some();
        logging::info(&format!(
            "cd picker: open for {session} on {}",
            self.crab.host_id().unwrap_or("this crab")
        ));
        if remote {
            self.cd_dir = std::path::PathBuf::new();
        } else {
            self.cd_dir = opencrabs::utils::cwd::sanitize_launch_cwd(
                agent_bridge::bridge()
                    .map(|b| b.service.get_working_directory_for_session(session))
                    .unwrap_or_else(opencrabs::utils::cwd::launch_cwd),
            );
        }
        self.cd_show_hidden = false;
        self.cd_selected = 0;
        self.cd_session = Some(session);
        self.cd_refresh(cx);
        // The keyboard's row stays in view on every re-list (#3342). The
        // remote arm fills the rows later, so it follows again on arrival.
        self.cd_follow_selection();
        self.screen = Screen::DirectoryPicker;
        // The screen takes the keyboard, the same rule as Themes: on this
        // screen the arrows walk the list, so a stale editor focus would
        // send a message instead.
        self.refocus_screen();
        cx.notify();
    }

    /// Leave the picker: nothing is applied, the conversation comes back.
    pub(crate) fn close_cd_picker(&mut self, cx: &mut Context<Self>) {
        self.cd_session = None;
        self.screen = Screen::Chat;
        self.refocus_screen();
        cx.notify();
    }

    /// Tab/Space on a row: make it the session's working directory. The
    /// conversation comes back FIRST and the apply follows off the UI thread,
    /// the ordering the terminal's picker was just fixed to use (#2526): a
    /// slow persistence write must never hold the screen open.
    ///
    /// The apply is handed to `spawn_apply_operator_cd` rather than awaited
    /// in a `cx.spawn` here: the row write goes through
    /// `deadpool_sqlite`, which needs a Tokio reactor, and gpui's executor is
    /// not one. Awaiting it in place aborted the window on every pick.
    pub(crate) fn cd_select_here(&mut self, cx: &mut Context<Self>) {
        // The session the picker was opened for, never whatever the window
        // holds now: a switch made while the screen was open used to move the
        // target, and the pick landed on a conversation the reader had left
        // (#3036).
        let Some(session) = self.cd_session.or_else(|| self.focused_pane()) else {
            self.close_cd_picker(cx);
            return;
        };
        self.cd_session = None;
        let dir = self.cd_dir.clone();
        self.screen = Screen::Chat;
        self.refocus_screen();
        cx.notify();
        // A paired crab applies on its own disk, through the same
        // `apply_operator_cd` the host's `/cd` uses (#3312). The window cannot
        // do it here: `dir` names a directory that may not exist on this
        // machine at all, and the row that has to move lives in the host's DB.
        if self.crab.host_id().is_some() {
            self.apply_remote_cd(session, dir, cx);
            return;
        }
        match agent_bridge::bridge() {
            Some(b) => agent_bridge::spawn_apply_operator_cd(
                b.service.clone(),
                session,
                dir,
                self.sink.clone(),
            ),
            None => self
                .turn
                .live
                .notices
                .push(text_commands::cd_reply(&dir.display().to_string())),
        }
        cx.notify();
    }

    /// Enter on a row: descend into it. `..` climbs back up one level.
    /// Reads are synchronous and local, the way the terminal's dialog does
    /// them, so the row list can never drift from what the screen shows.
    pub(crate) fn cd_descend(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(next) = self.cd_entries.get(index).cloned() else {
            return;
        };
        // The first row is the climb when the host says there is a level above
        // (#3312). It is walked with `parent()` rather than by handing the host
        // a path with dots in it, so the header never accumulates `../..` and
        // the request names a real directory on the first try.
        self.cd_dir = if index == 0 && self.cd_parent {
            self.cd_dir
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or(next)
        } else {
            next
        };
        self.cd_selected = 0;
        self.cd_refresh(cx);
        self.cd_follow_selection();
        cx.notify();
    }

    /// `.` in the picker: show or hide the dotfile directories, the same
    /// toggle the terminal's dialog binds.
    pub(crate) fn cd_toggle_hidden(&mut self, cx: &mut Context<Self>) {
        self.cd_show_hidden = !self.cd_show_hidden;
        self.cd_selected = 0;
        self.cd_refresh(cx);
        self.cd_follow_selection();
        cx.notify();
    }

    /// Read the directory on screen from the crab that owns it (#3312), and
    /// leave the screen usable while the answer is in flight.
    ///
    /// The local arm stays synchronous, exactly as the picker always was: this
    /// machine's disk answers in microseconds and a spinner would be theatre.
    /// The remote arm is the reason this function exists: it must not block a
    /// frame on a socket, so it paints "reading" and fills the rows when the
    /// host answers. Both arms end with the same state, so the painter, the
    /// keys and the `..` row need no second path.
    pub(crate) fn cd_refresh(&mut self, cx: &mut Context<Self>) {
        if self.crab.host_id().is_none() {
            self.cd_host = None;
            self.cd_loading = false;
            self.cd_error = None;
            self.cd_parent = self.cd_dir.parent().is_some();
            self.cd_entries = cd_entries_for(&self.cd_dir, self.cd_show_hidden);
            return;
        }
        let crab = self.crab.clone();
        let host = crab.host_id().unwrap_or("the paired crab").to_string();
        let dir = self.cd_dir.clone();
        let hidden = self.cd_show_hidden;
        let session = self.cd_session;
        self.cd_host = Some(host.clone());
        self.cd_loading = true;
        self.cd_error = None;
        cx.spawn(async move |this, cx| {
            let read = crab
                .run("cwd-list", move |crab| async move {
                    let seed = (!dir.as_os_str().is_empty()).then_some(dir.as_path());
                    crab.cwd_list(seed, hidden, session).await
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.cd_loading = false;
                match read {
                    Ok(listing) => {
                        this.cd_dir = std::path::PathBuf::from(&listing.dir);
                        let mut rows = Vec::new();
                        if listing.parent {
                            rows.push(this.cd_dir.join(".."));
                        }
                        rows.extend(
                            listing
                                .entries
                                .into_iter()
                                .map(|entry| std::path::PathBuf::from(entry.path)),
                        );
                        this.cd_entries = rows;
                        this.cd_parent = listing.parent;
                        this.cd_selected = 0;
                        this.cd_follow_selection();
                        this.cd_error = None;
                    }
                    Err(e) => {
                        // The rows are dropped rather than left stale: a list
                        // from the previous directory reads as if the host had
                        // said yes to this one.
                        this.cd_entries = Vec::new();
                        this.cd_parent = false;
                        this.cd_error = Some(format!("could not read {host}'s folders: {e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Apply a `/cd` on the crab that owns the session (#3312).
    ///
    /// The path is the host's: it is sent as text and resolved there, so `~`
    /// means the host's home and a Windows peer's `C:\...` arrives intact. The
    /// notice names the directory the host actually settled on, not the one we
    /// asked for, because `apply_operator_cd` canonicalizes.
    pub(crate) fn apply_remote_cd(
        &mut self,
        session: uuid::Uuid,
        dir: std::path::PathBuf,
        cx: &mut Context<Self>,
    ) {
        let crab = self.crab.clone();
        let sink = self.sink.clone();
        let shown = dir.clone();
        cx.spawn(async move |this, cx| {
            let applied = crab
                .run("cwd-set", move |crab| async move {
                    crab.cwd_set(session, &dir).await
                })
                .await;
            // The receipt rides the same `CommandReply` lane the local apply
            // uses, so the notice strip paints both surfaces' answers with the
            // one rule it already has (#2469).
            let text = match &applied {
                Ok(working_directory) => text_commands::cd_reply(working_directory),
                Err(e) => format!("/cd {}: {e}", shown.display()),
            };
            let _ = sink.send(crate::agent_bridge::TurnEvent::CommandReply {
                session: Some(session),
                text,
            });
            let _ = this.update(cx, |this, cx| {
                // A crab whose transcript is on screen also has a footer that
                // reads its facts, and the directory it just moved is one of
                // them (#3313). Refresh rather than let the footer keep naming
                // a path the human has left.
                if applied.is_ok()
                    && this
                        .remote_transcript
                        .as_ref()
                        .is_some_and(|t| t.session_id == session)
                {
                    this.reload_remote_tail(session, cx);
                }
            });
        })
        .detach();
    }

    /// Keep the keyboard's row in view (#3342): the handle tracks the row
    /// list itself, so gpui measures the selected child and scrolls the
    /// minimum that brings it fully inside. Every re-list lands here too:
    /// open, descend and the hidden toggle reset the selection to the top,
    /// and a handle keeps its offset across all three, so without this the
    /// next directory would open already scrolled, sometimes past its end.
    pub(crate) fn cd_follow_selection(&mut self) {
        let last = self.cd_entries.len().saturating_sub(1);
        let current = self.cd_selected.min(last);
        self.cd_scroll.scroll_to_item(current);
    }

    /// Arm the Help Center's search: the one door both the `/` key and a
    /// click on the search box go through (#3511). Arming twice is a no-op,
    /// so a click on an already armed box keeps the query.
    pub(crate) fn arm_help_filter(&mut self, cx: &mut Context<Self>) {
        if self.help_filter.is_none() {
            self.help_filter = Some(String::new());
            cx.notify();
        }
    }

    /// ctrl+h, or Cmd+? on a Mac: the key reference, the window's door to the
    /// rows the terminal prints via `/help` (#2320). It is read-only, so it
    /// can sit above every other affordance: closing it leaves the screen
    /// exactly as it was.
    pub(crate) fn toggle_help(&mut self, cx: &mut Context<Self>) {
        self.help_open = !self.help_open;
        if self.help_open {
            // The commands are read once, on the way in: the slash table is
            // static but skills and the user's own commands come from disk, and
            // a reference that walked the disk on every repaint would stutter
            // while the reader scrolls (#3044).
            self.help_commands = load_commands();
        } else {
            self.help_commands = CommandLists::empty();
            // Closing the reference is a return to the conversation, so the
            // caret goes back where typing is expected.
            self.refocus_screen();
        }
        cx.notify();
    }

    /// The conversation the Files card lists (#3367): the host's session
    /// while a paired crab is on screen, this machine's chat otherwise. Under
    /// a paired crab it never falls back to the local chat, whose files are
    /// this machine's.
    pub(crate) fn files_session(&self) -> Option<Uuid> {
        if self.instance_remote_open() {
            return self.remote_transcript.as_ref().map(|t| t.session_id);
        }
        self.chat_session
    }

    /// ctrl+g: the open conversation's tracked files, or back to the chat. A
    /// no-op without an open conversation, because a files browser for no
    /// session is a lie. The TUI reaches the same list with `f` on the
    /// sessions browser (`AppMode::SessionFiles`). A paired crab's
    /// conversation lists the host's files (#3367).
    pub(crate) fn toggle_files(&mut self, cx: &mut Context<Self>) {
        if self.screen != Screen::Chat {
            self.screen = Screen::Chat;
            self.refocus_screen();
            cx.notify();
            return;
        }
        let Some(sid) = self.files_session() else {
            logging::info("ctrl-g ignored: no open conversation");
            return;
        };
        self.screen = Screen::Files;
        self.files.clear();
        self.files_err = None;
        self.files_for = Some(sid);
        self.fetch_files(sid, cx);
        self.refocus_screen();
        cx.notify();
    }

    /// Fetch the session's tracked files from the crab on screen (#3367) and
    /// apply them only if the user still sits on the files screen of the same
    /// session on the same crab; a stale fetch paints nothing. It used to
    /// read this machine's ledger whatever crab held the window.
    pub(crate) fn fetch_files(&mut self, sid: Uuid, cx: &mut Context<Self>) {
        let crab = self.crab.clone();
        let epoch = self.crab_epoch;
        cx.spawn(async move |this, cx| {
            let result = agent_bridge::load_files(crab, sid).await;
            this.update(cx, |this, cx| {
                // Read for a crab the window has since left: dropped (#3316).
                if this.crab_epoch != epoch {
                    return;
                }
                if this.files_for == Some(sid) && this.screen == Screen::Files {
                    match result {
                        Ok(files) => this.files = files,
                        Err(e) => this.files_err = Some(e.into()),
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Put the rail's find field in front of the keyboard (#2812).
    ///
    /// The row the keyboard stands on is armed, so Enter has a target, and the
    /// overlay takes the keys so the composer's Enter and arrows stop answering
    /// while the field says it is listening (#2454). `ctrl+f` and the first
    /// typed character both come through here, so the two ways into the field
    /// cannot drift apart.
    pub(crate) fn arm_rail_filter(&mut self, cx: &mut Context<Self>) {
        self.sessions.filter_active = true;
        if self.sessions.cursor.is_none() || !self.sessions.cursor_visible() {
            self.sessions.cursor = self.sessions.cursor_step(None, 1);
        }
        self.refocus_overlay();
        cx.notify();
    }

    /// Leave the rail filter. The query is a transient find aid, so every
    /// exit clears it: the rail returns to the full list and never hides a
    /// filter behind a closed field.
    pub(crate) fn close_rail_filter(&mut self, cx: &mut Context<Self>) {
        self.sessions.filter.clear();
        self.sessions.filter_active = false;
        // The deep hits clear with the field, and the generation bumps so a
        // query still in flight for the old text bows out instead of landing
        // on an empty rail (#2720).
        self.sessions.content_matches.clear();
        self.rail_find_gen = self.rail_find_gen.wrapping_add(1);
        self.refocus_screen();
        cx.notify();
    }

    /// Drop the rail cursor when the row it points at is no longer shown,
    /// so the keyboard never arms a ghost (#2351). Clearing the filter only
    /// ever adds rows back, so it needs no call here.
    pub(crate) fn normalize_cursor(&mut self) {
        if !self.sessions.cursor_visible() {
            self.sessions.cursor = None;
        }
    }

    /// The session-files browser body: one row per tracked file, name on the
    /// left, tilde path and size on the right. Real rows from
    /// `FileService::list_files_for_session`, never placeholders.
    pub(crate) fn files_view(&self) -> Div {
        let mut body = div().flex().flex_col().gap(rems(0.75));
        if let Some(err) = &self.files_err {
            return body.child(
                div()
                    .text_sm()
                    .text_color(rgb(palette::current().text_muted))
                    .child(err.clone()),
            );
        }
        if self.files.is_empty() {
            return body.child(
                div()
                    .text_sm()
                    .text_color(rgb(palette::current().text_faint))
                    .child("no files tracked yet"),
            );
        }
        // A paired crab's paths are the host's (#3367): folding one under `~`
        // would use this machine's home, a local fact dressed as the host's.
        let host = self.instance_remote_open();
        for f in &self.files {
            let name = f
                .path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| f.path.display().to_string());
            let mut meta = if host {
                f.path.display().to_string()
            } else {
                tilde_path(&f.path)
            };
            if let Some(size) = f.size {
                meta.push_str(&format!(" · {}", human_size(size.max(0) as usize)));
            }
            body = body.child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(rems(1.0))
                    .child(
                        div()
                            .truncate()
                            .text_sm()
                            .text_color(rgb(palette::current().text_normal))
                            .child(name),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .truncate()
                            .text_xs()
                            .text_color(rgb(palette::current().text_muted))
                            .child(SharedString::from(meta)),
                    ),
            );
        }
        body
    }

    /// A file drag is over the window right now. The drag-move listener
    /// arms the flag, and gpui holds the drag until the pointer leaves the
    /// window or the drop lands. macOS only sends a move while the pointer
    /// moves, so a timer would drop the overlay under a hand that paused
    /// over the window; the live drag is the truth. An internal pane drag
    /// never arms the flag, so it never lights this.
    pub(crate) fn file_drag_active(&self, cx: &App) -> bool {
        self.drag_seen && cx.has_active_drag()
    }

    /// Send typed text as an agent turn (or queue it behind the running
    /// one). Called from the editor's Sent subscription.
    /// A message typed in a pane's own composer (#2530). The window runs one
    /// turn at a time and that turn follows the open conversation, so the pane
    /// hands its session to the window and sends there, the same repair the
    /// terminal makes on a split send. The pane's session becomes the chat, so
    /// the pane closes with it: one session never sits in two leaves (#2472).
    /// Whether the window draws more than one pane (#2530). Window-level
    /// chrome steps aside for the per-pane copies only then, so an unsplit
    /// window keeps the layout it has always had.
    pub(crate) fn window_is_split(&self) -> bool {
        self.panes
            .as_ref()
            .is_some_and(|tree| tree.leaves().len() > 1)
    }
}
