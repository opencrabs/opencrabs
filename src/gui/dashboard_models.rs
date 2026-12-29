//! The model picker, onboarding and the skills the window can run. Every
//! write here goes through the same brain files the TUI uses, so a pair
//! chosen in the window reads back in the terminal.
//!
//! Part of the dashboard split (#2822): the same inherent impl, moved out of
//! `main.rs` so a rail change and an onboarding change stop sharing a file.

use super::*;
use crate::dashboard_state::SetupConfirmation;

impl Dashboard {
    /// Standalone provider selection filters both pointer and keyboard rows.
    /// Onboarding keeps its wizard-wide catalogue.
    pub(crate) fn visible_model_rows(&self) -> Vec<models::Row> {
        let mut rows = models::filtered_rows(&self.models_rows, self.models_query.text());
        if self.screen == Screen::Models
            && let Some(provider) = self.models_provider.as_deref()
        {
            rows.retain(|row| row.provider == provider);
        }
        rows
    }

    /// Bring the list's scroll box back in step with the selection (#3341).
    /// The arrows, the fold rows and a click all move
    /// [`Self::models_index`], and the painted list holds more children than
    /// the viewport once provider headers and the fold rows join the window,
    /// so the highlight could sit below the clip line with nothing scrolling
    /// it back. The helper cuts the same pure panel the renderer paints and
    /// asks the tracked handle for the child the highlight stands on; gpui
    /// scrolls the minimum on the next prepaint. Reads the same inputs the
    /// standalone screen feeds the renderer, so the position matches the
    /// frame that lands.
    pub(crate) fn scroll_models_to_selection(&mut self) {
        if self.screen != Screen::Models {
            return;
        }
        let visible = self.visible_model_rows();
        let query = self.models_query.text().to_string();
        let provider = self.models_provider.clone().or_else(|| {
            let target = self.models_session.or(self.chat_session);
            agent_bridge::bridge().map(|bridge| match target {
                Some(sid) => bridge.service.provider_name_for_session(sid),
                None => bridge.service.provider_name(),
            })
        });
        let custom_row =
            models::manual_pair(&query, provider.as_deref().unwrap_or_default()).is_some();
        let panel = models::panel(
            &visible,
            &query,
            self.models_index,
            models::MAX_MODELS,
            custom_row,
        );
        if let Some(child) = panel.selected_child {
            self.models_scroll.scroll_to_item(child);
        }
    }

    /// `/models` with no argument opens the picker. With an argument it is the
    /// switch the terminal performs, and no screen opens: the reply is the
    /// answer, exactly like the terminal's.
    pub(crate) fn open_models(
        &mut self,
        arg: Option<String>,
        session: Option<Uuid>,
        cx: &mut Context<Self>,
    ) {
        let target = session.or_else(|| self.focused_pane());
        self.models_session = target;
        // Every opening starts on this session (#3035). All-sessions is an
        // explicit act each time, never a setting that survives the picker.
        self.models_scope_all = false;
        self.models_apply_confirm = None;
        // #3311: with a paired crab on screen the catalogue is that crab's.
        // Reading this machine's `agent_bridge` here listed THIS box's
        // providers and marked THIS box's pair, so the picker offered pairs
        // the host did not have and hid the ones it did. The host answers
        // `models/list`, so the rows land a beat after the screen opens;
        // until then the list stays empty rather than painting another
        // machine's catalogue.
        if self.crab.host_id().is_some() {
            self.open_remote_models(arg, target, cx);
            return;
        }
        // The catalogue is read once, here, so a frame never walks it. A pane
        // carries its own pair, so the picker marks that pair rather than the
        // window's when the command came from a split.
        let current = agent_bridge::bridge().map(|b| match target {
            Some(sid) => (
                b.service.provider_name_for_session(sid),
                b.service.provider_model_for_session(sid),
            ),
            None => (b.service.provider_name(), b.service.provider_model()),
        });
        self.reset_model_picker(current, None);
        if let Some(arg) = arg {
            // The typed command answers in the conversation and no screen
            // opens. But a trailing ` all` is a scope-all write (#3168), and
            // a bulk write never runs unannounced: the typed argument is
            // parsed the way the engine parses it (#468) and a scope-all
            // takes the same count-then-confirm the picker takes, only with
            // the ask landing in the conversation instead of a footer.
            let (pair_arg, scope_all) = match arg.trim().strip_suffix(" all") {
                Some(rest) if !rest.trim().is_empty() => (rest.trim(), true),
                _ => (arg.trim(), false),
            };
            let pair = match models::find(&self.models_rows, pair_arg) {
                Some(row) => row.pair(),
                None => pair_arg.to_string(),
            };
            if scope_all {
                self.begin_scope_all(pair, cx);
            } else {
                self.switch_model(pair, cx);
            }
            return;
        }
        self.models_query.clear();
        self.screen = Screen::Models;
        // The list opens on the provider answering right now, so the marked
        // row and the picker's cursor agree from the first frame.
        self.models_provider = self
            .models_rows
            .iter()
            .find(|row| row.current)
            .map(|row| row.provider.clone());
        self.models_index = self
            .visible_model_rows()
            .iter()
            .position(|row| row.current)
            .unwrap_or(0);
        self.scroll_models_to_selection();
        self.sessions.rail_menu = None;
        self.start_models_fetch();
        self.refocus_screen();
        cx.notify();
    }

    /// `/models` against a paired crab (#3311).
    ///
    /// The screen opens on an empty list and the host's catalogue arrives
    /// over `models/list`: a frame never waits on the wire, and the list is
    /// never this machine's. A typed `/models <pair>` answers in the
    /// conversation and opens no screen, the same as the local path.
    fn open_remote_models(
        &mut self,
        arg: Option<String>,
        target: Option<Uuid>,
        cx: &mut Context<Self>,
    ) {
        let crab = self.crab.clone();
        let host = crab.host_id().unwrap_or("this crab").to_string();
        if let Some(arg) = arg {
            let (pair_arg, scope_all) = match arg.trim().strip_suffix(" all") {
                Some(rest) if !rest.trim().is_empty() => (rest.trim(), true),
                _ => (arg.trim(), false),
            };
            if scope_all {
                // An all-sessions write asks how many sessions it changes
                // before it changes them (#3035), and that count is this
                // machine's agent's business. Over the wire there is no count
                // to show, so the bulk write is refused rather than done
                // blind.
                self.turn.live.notices.push(
                    "An all-sessions switch needs a count of what it changes, and a paired crab cannot report one. Switch one session at a time.".to_string(),
                );
                cx.notify();
                return;
            }
            self.switch_model(pair_arg.to_string(), cx);
            return;
        }
        self.models_query.clear();
        self.models_rows = Vec::new();
        self.models_fetch_error = None;
        self.models_fetching = true;
        self.screen = Screen::Models;
        self.models_provider = None;
        self.models_index = 0;
        self.sessions.rail_menu = None;
        self.refocus_screen();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let read = crab
                .clone()
                .run("models-list", move |crab| async move {
                    crab.models(target, None).await
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.models_fetching = false;
                match read {
                    Ok(remote) => {
                        this.models_rows = remote
                            .rows
                            .into_iter()
                            .map(|row| models::Row {
                                provider: row.provider,
                                provider_name: row.provider_name,
                                model: row.model,
                                current: row.current,
                            })
                            .collect();
                        this.models_fetch_error = None;
                        // The list opens on the pair answering on the host, so
                        // the marked row and the cursor agree from the first
                        // painted frame.
                        this.models_provider = this
                            .models_rows
                            .iter()
                            .find(|row| row.current)
                            .map(|row| row.provider.clone());
                        this.models_index = this
                            .visible_model_rows()
                            .iter()
                            .position(|row| row.current)
                            .unwrap_or(0);
                    }
                    Err(e) => {
                        this.models_fetch_error =
                            Some(format!("could not read {host}'s models: {e}"));
                    }
                }
                cx.notify();
            });
            // The picker discovers on open, and discovery over the wire is the
            // host's own fetch: its keys, its endpoints (#3311). The host
            // answers what each provider said, and the rows are merged with
            // the same `replace_provider` the local lane uses, so a fetched
            // list cannot be shaped differently because it came from afar.
            let discovered = crab
                .clone()
                .run("models-discover", move |crab| async move {
                    crab.models_discover(target).await
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.models_fetching = false;
                match discovered {
                    Ok((_, outcomes)) => {
                        let current = this
                            .models_rows
                            .iter()
                            .find(|row| row.current)
                            .map(|row| (row.provider.clone(), row.model.clone()));
                        let current = current
                            .as_ref()
                            .map(|(provider, model)| (provider.as_str(), model.as_str()));
                        for outcome in outcomes {
                            if !outcome.models.is_empty() {
                                models::replace_provider(
                                    &mut this.models_rows,
                                    &outcome.provider,
                                    &outcome.provider_name,
                                    &outcome.models,
                                    current,
                                );
                            }
                            if let Some(error) = outcome.error {
                                let error = format!("{}: {error}", outcome.provider_name);
                                this.models_fetch_error =
                                    Some(match this.models_fetch_error.take() {
                                        Some(previous) => format!("{previous}; {error}"),
                                        None => error,
                                    });
                            }
                        }
                        this.models_provider = this
                            .models_rows
                            .iter()
                            .find(|row| row.current)
                            .map(|row| row.provider.clone());
                        this.models_index = this
                            .visible_model_rows()
                            .iter()
                            .position(|row| row.current)
                            .unwrap_or(this.models_index);
                    }
                    Err(e) => {
                        // A crab too old to discover still answers the saved
                        // catalogue, so the failure is a line beside the list,
                        // not a reason to empty it.
                        this.models_fetch_error =
                            Some(format!("could not refresh {host}'s models: {e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Reset the one picker catalogue used by `/models` and Brain Fuel. The
    /// optional wizard selector contributes its unsaved provider settings.
    pub(crate) fn reset_model_picker(
        &mut self,
        current: Option<(String, String)>,
        edited: Option<&ProviderSelectorState>,
    ) {
        self.models_rows = models::rows_for_picker(
            current
                .as_ref()
                .map(|(provider, model)| (provider.as_str(), model.as_str())),
            edited,
        );
        let mut catalogue = ProviderSelectorState::default();
        catalogue.load_custom_names();
        let active_provider = current
            .as_ref()
            .map(|(provider, _)| provider.as_str())
            .or_else(|| edited.map(|selector| selector.current_provider().id))
            .unwrap_or_default();
        self.models_pending = opencrabs::ui_core::model_selector::discovery_requests(
            &catalogue,
            active_provider,
            edited,
        );
        self.models_fetch = None;
        self.models_fetch_lifecycle.invalidate();
        self.models_fetch_error = None;
        self.models_fetching = false;
        self.models_index = self
            .models_rows
            .iter()
            .position(|row| row.current)
            .unwrap_or(0);
    }

    /// Restart discovery after an onboarding provider or credential edit.
    pub(crate) fn refresh_onboard_models(&mut self) {
        let Some(ob) = self
            .onboard
            .as_ref()
            .filter(|ob| ob.wizard.step == onboard::OnboardingStep::ProviderAuth)
        else {
            return;
        };
        let edited = ob.wizard.ps.clone();
        let provider = if edited.is_custom() {
            edited.custom_name.clone()
        } else {
            edited.current_provider().id.to_string()
        };
        let current = Some((provider, ob.model()));
        self.reset_model_picker(current, Some(&edited));
        self.start_models_fetch();
    }

    /// Refresh every provider with a saved key, not only the active one.
    /// Requests run one at a time; generation and provider identity are both
    /// checked before a response can alter the visible catalogue.
    pub(crate) fn start_models_fetch(&mut self) {
        if self.models_fetch.is_some() {
            return;
        }
        self.models_fetch_lifecycle.invalidate();
        if let Some(request) = self.models_pending.first().cloned() {
            let generation = self.models_fetch_lifecycle.begin(&request);
            self.models_fetch = Some(model_fetch::spawn(generation, request));
            self.models_fetching = true;
        } else {
            self.models_fetching = false;
        }
    }

    /// Drain the shared model-fetch consumer. True means a visible state
    /// changed and the poll tick must repaint even when no agent event arrived.
    pub(crate) fn poll_model_fetches(&mut self) -> bool {
        let outcome = self
            .models_fetch
            .as_ref()
            .and_then(|receiver| receiver.try_recv().ok());
        let Some((generation, outcome)) = outcome else {
            return false;
        };
        self.models_fetch = None;
        self.models_pending
            .retain(|pending| pending.provider_index != outcome.provider_index);
        let provider_index = outcome.provider_index;
        let Some(outcome) = self
            .models_fetch_lifecycle
            .finish(generation, provider_index, outcome)
        else {
            self.models_fetching = false;
            return true;
        };
        if matches!(self.screen, Screen::Models | Screen::Onboard) {
            if let Some(error) = outcome.error.as_deref() {
                let error = format!("{}: {error}", outcome.provider_name);
                self.models_fetch_error = Some(match self.models_fetch_error.take() {
                    Some(previous) => format!("{previous}; {error}"),
                    None => error,
                });
            }
            if !outcome.models.is_empty() {
                // A fetched row can only be picked once it is on screen, and a
                // pick holds only when the file lists the model, so the save
                // comes first. This machine's own picker only: the wizard
                // saves its own list, and a paired crab's catalogue belongs to
                // that machine (#3353).
                if self.screen == Screen::Models && self.crab.host_id().is_none() {
                    opencrabs::ui_core::model_selector::persist_discovered_models(&outcome);
                }
                let selected = models::filtered_rows(&self.models_rows, self.models_query.text())
                    .get(self.models_index)
                    .map(models::Row::pair);
                let current = if let Some(ob) = self.onboard.as_ref()
                    && ob.wizard.step == onboard::OnboardingStep::ProviderAuth
                {
                    let provider = if ob.wizard.ps.is_custom() {
                        ob.wizard.ps.custom_name.clone()
                    } else {
                        ob.provider_id().to_string()
                    };
                    Some((provider, ob.model()))
                } else {
                    agent_bridge::bridge().map(|bridge| {
                        (
                            bridge.service.provider_name(),
                            bridge.service.provider_model(),
                        )
                    })
                };
                models::replace_provider(
                    &mut self.models_rows,
                    &outcome.provider_id,
                    &outcome.provider_name,
                    &outcome.models,
                    current
                        .as_ref()
                        .map(|(provider, model)| (provider.as_str(), model.as_str())),
                );
                let visible = models::filtered_rows(&self.models_rows, self.models_query.text());
                self.models_index = visible
                    .iter()
                    .position(|row| Some(row.pair()) == selected)
                    .or_else(|| visible.iter().position(|row| row.current))
                    .unwrap_or_else(|| self.models_index.min(visible.len().saturating_sub(1)));
                self.scroll_models_to_selection();
            }
        }
        self.start_models_fetch();
        true
    }

    /// `/skills` opens the list the terminal's own dialog shows: every skill
    /// the loader returns, built-ins first, from the same three places. Enter
    /// runs the one under the highlight by submitting its prompt body, which
    /// is exactly what the slash does in the TUI (#2466).
    ///
    /// The list is the crab on screen's (#3399): this machine's skills for
    /// this crab, the host's own loader over `skills/list` for a paired one.
    /// It used to read this machine's directories whatever the panel showed.
    pub(crate) fn open_skills(&mut self, cx: &mut Context<Self>) {
        self.skills_all = Vec::new();
        self.skills_err = None;
        self.skills_query.clear();
        self.refresh_skills();
        self.skills_index = 0;
        self.screen = Screen::Skills;
        self.sessions.rail_menu = None;
        self.refocus_screen();
        let crab = self.crab.clone();
        let epoch = self.crab_epoch;
        cx.spawn(async move |this, cx| {
            let result = skills_view::load(crab).await;
            this.update(cx, |this, cx| {
                // Read for a crab the window has since left: its skills must
                // not fill the list of the crab on screen now.
                if this.crab_epoch != epoch {
                    return;
                }
                match result {
                    Ok(rows) => {
                        this.skills_all = rows;
                        this.skills_err = None;
                    }
                    // Printed as-is: the line is already a sentence
                    // (`crab_source::refusal_line`).
                    Err(e) => {
                        this.skills_all = Vec::new();
                        this.skills_err = Some(e);
                    }
                }
                this.refresh_skills();
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Narrow the visible rows to `skills_query`, the same filter the
    /// terminal's dialog applies on every keystroke. The selection restarts at
    /// the top because the row that was highlighted may no longer exist.
    pub(crate) fn refresh_skills(&mut self) {
        self.skills_rows = skills_view::matching(&self.skills_all, &self.skills_query)
            .into_iter()
            .cloned()
            .collect();
        let last = self.skills_rows.len().saturating_sub(1);
        self.skills_index = self.skills_index.min(last);
    }

    /// Run the skill at `index`: back to the conversation, then the same
    /// prompt the terminal would have sent. `prompt`, not the raw body, so a
    /// `review_gate` skill carries its reminder into the turn.
    pub(crate) fn run_skill(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(skill) = self.skills_rows.get(index) else {
            return;
        };
        let prompt = skills_view::prompt(skill);
        let slash = skill.slash_name.clone();
        self.screen = Screen::Chat;
        self.sessions.rail_menu = None;
        self.refocus_screen();
        // The list on screen is a paired crab's (#3399): its prompt is the
        // host's and the turn is the crab's, so it leaves through the crab's
        // send, never this machine's agent.
        if self.crab.as_remote().is_some() {
            self.send_remote_text(prompt, cx);
            return;
        }
        self.turn.live.notices.push(format!("Running {slash}"));
        self.send_message(prompt, cx);
    }

    /// The one model-picker keyboard path. Onboarding Enter selects and then
    /// falls through to the wizard's normal confirm; standalone Enter switches.
    pub(crate) fn shared_models_key(
        &mut self,
        ev: &KeyDownEvent,
        onboarding: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        // A scope-all pick waits here for its second tap (#3035). The keys are
        // consumed before the list can move, so Enter cannot both confirm a
        // bulk write and switch a row.
        if !onboarding && let Some((pair, _)) = self.models_apply_confirm.clone() {
            match ev.keystroke.key.as_str() {
                "enter" | "y" => {
                    self.models_apply_confirm = None;
                    self.switch_model(format!("{pair} all"), cx);
                }
                "escape" | "n" => {
                    self.models_apply_confirm = None;
                    cx.notify();
                }
                _ => {}
            }
            return true;
        }
        let visible = self.visible_model_rows();
        let last = visible.len().saturating_sub(1);
        // The typed id is one step past the last catalogue row (#3180), so
        // Down walks into it and Enter fires it. The wizard keeps its own
        // zero-match-only row and never gains the extra step.
        let custom_pair = if onboarding {
            // The wizard resolves its typed id against the provider it is
            // editing (custom name or picked provider), as before.
            let provider = self.onboard.as_ref().map(|ob| {
                if ob.wizard.ps.is_custom() {
                    ob.wizard.ps.custom_name.clone()
                } else {
                    ob.provider_id().to_string()
                }
            });
            models::manual_pair(
                self.models_query.text(),
                provider.as_deref().unwrap_or_default(),
            )
        } else {
            let provider = self.models_provider.clone().or_else(|| {
                let target = self.models_session.or(self.chat_session);
                agent_bridge::bridge().map(|bridge| match target {
                    Some(sid) => bridge.service.provider_name_for_session(sid),
                    None => bridge.service.provider_name(),
                })
            });
            models::manual_pair(
                self.models_query.text(),
                provider.as_deref().unwrap_or_default(),
            )
        };
        // Only the standalone picker gains the extra step; the wizard's
        // Down stays clamped to its catalogue exactly as before.
        let walk_last = if !onboarding && custom_pair.is_some() {
            last + 1
        } else {
            last
        };
        let mut query_changed = false;
        match ev.keystroke.key.as_str() {
            "up" => {
                self.models_index = self.models_index.saturating_sub(1);
                self.scroll_models_to_selection();
            }
            "down" => {
                self.models_index = (self.models_index + 1).min(walk_last);
                self.scroll_models_to_selection();
            }
            "enter" => {
                let pair = if custom_pair.is_some() && self.models_index > last {
                    custom_pair.clone()
                } else {
                    visible
                        .get(self.models_index.min(last))
                        .map(models::Row::pair)
                        .or_else(|| custom_pair.clone())
                };
                if let Some(pair) = pair {
                    if onboarding {
                        self.select_onboard_pair(&pair);
                        return false;
                    }
                    self.pick_model(pair, cx);
                }
                return !onboarding;
            }
            "escape" if !onboarding => {
                if self.models_query.is_empty() {
                    self.screen = Screen::Chat;
                    self.refocus_screen();
                } else {
                    self.models_query.clear();
                    self.models_index = 0;
                    self.scroll_models_to_selection();
                }
                return true;
            }
            // The scope control's keystroke (#3035). Tab is free in the
            // standalone picker and the wizard keeps it for field walking.
            "tab" if !onboarding => {
                self.models_scope_all = !self.models_scope_all;
                cx.notify();
                return true;
            }
            "tab" | "escape" if onboarding => return false,
            // Every editing chord the composer answers (#3186). The field is
            // the same `TextField` engine the composer and the name prompts
            // use, so alt+backspace and ctrl+w remove a word, ctrl+u clears
            // to the start, ctrl+a selects all, arrows walk by character or
            // word, shift extends the selection, and copy/cut/paste act on
            // it. The chords used to be rejected outright here, which left
            // the field append-only: the caret could not move and a wrong
            // model id had to be erased one backspace at a time.
            key => {
                if let Some(edit) = text_field::editing_chord(
                    key,
                    ev.keystroke.modifiers.control,
                    ev.keystroke.modifiers.platform,
                    ev.keystroke.modifiers.alt,
                    ev.keystroke.modifiers.shift,
                ) {
                    let before = self.models_query.text().to_string();
                    match text_field::apply(&mut self.models_query, edit) {
                        Some(text_field::ClipboardRequest::Write(text)) => {
                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                        }
                        Some(text_field::ClipboardRequest::Read) => {
                            if let Some(text) =
                                cx.read_from_clipboard().and_then(|item| item.text())
                            {
                                // One line only: a pasted newline is invisible
                                // in the field and can never be part of an id.
                                let flat: String = text
                                    .chars()
                                    .map(|ch| if ch.is_control() { ' ' } else { ch })
                                    .collect();
                                self.models_query.insert_text(flat.trim());
                            }
                        }
                        None => {}
                    }
                    if self.models_query.text() != before {
                        self.models_index = 0;
                        // The wizard keeps its own filter in sync. This path
                        // returns before the shared tail below, so the sync
                        // happens here instead of through `query_changed`.
                        if onboarding && let Some(ob) = self.onboard.as_mut() {
                            ob.wizard.ps.model_filter = self.models_query.text().to_string();
                            ob.wizard.ps.selected_model = 0;
                        }
                    }
                    return true;
                }
                if ev.keystroke.modifiers.control
                    || ev.keystroke.modifiers.alt
                    || ev.keystroke.modifiers.platform
                {
                    return false;
                }
                let Some(ch) = ev
                    .keystroke
                    .key_char
                    .as_ref()
                    .and_then(|s| s.chars().next())
                    .filter(|ch| !ch.is_control())
                else {
                    return false;
                };
                self.models_query.type_char(ch);
                self.models_index = 0;
                self.scroll_models_to_selection();
                query_changed = true;
            }
        }
        if query_changed
            && onboarding
            && let Some(ob) = self.onboard.as_mut()
        {
            ob.wizard.ps.model_filter = self.models_query.text().to_string();
            ob.wizard.ps.selected_model = 0;
        }
        true
    }

    pub(crate) fn select_onboard_pair(&mut self, pair: &str) -> bool {
        let Some((provider, model)) = pair.split_once('/') else {
            return false;
        };
        if self
            .onboard
            .as_mut()
            .is_some_and(|ob| ob.select_pair(provider, model))
        {
            self.models_query.clear();
            self.models_index = models::ensure_pair(&mut self.models_rows, provider, model);
            return true;
        }
        false
    }

    pub(crate) fn activate_model_pair(
        &mut self,
        pair: String,
        onboarding: bool,
        cx: &mut Context<Self>,
    ) {
        if !onboarding {
            self.switch_model(pair, cx);
            return;
        }
        let provider = pair.split_once('/').map(|(provider, _)| provider);
        let provider_changed = self.onboard.as_ref().is_some_and(|ob| {
            let current = if ob.wizard.ps.is_custom() {
                ob.wizard.ps.custom_name.as_str()
            } else {
                ob.provider_id()
            };
            Some(current) != provider
        });
        if self.select_onboard_pair(&pair) && provider_changed {
            self.refresh_onboard_models();
        }
        cx.notify();
    }

    /// The wizard owns the keyboard while its screen is open: Tab and the
    /// arrows walk rows, typed characters land in the focused field, Enter
    /// confirms the step and closes when there is nothing after it.
    pub(crate) fn onboard_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        if self.onboard.is_none() {
            self.screen = Screen::Chat;
            cx.notify();
            return;
        }
        let m = &ev.keystroke.modifiers;
        let plain = !m.control && !m.platform && !m.alt;
        let key = ev.keystroke.key.clone();
        let typed = if plain {
            ev.keystroke
                .key_char
                .as_ref()
                .and_then(|s| s.chars().next())
                .filter(|ch| !ch.is_control())
        } else {
            None
        };
        // The save review is modal: Enter confirms the write, Esc backs out,
        // and every other key stops here so the wizard underneath cannot
        // move while a save is pending (#3432). It sits ahead of the voice
        // pick dialog because the review is what the final Enter opens.
        if self.save_confirm.is_some() {
            match key.as_str() {
                "enter" => {
                    self.save_confirm = None;
                    self.finish_onboard(cx);
                }
                "escape" => {
                    self.save_confirm = None;
                    self.refocus_screen();
                    cx.notify();
                }
                _ => {}
            }
            return;
        }
        // The voice pick dialog is modal: it answers Enter and Esc, and every
        // other key stops here so the wizard underneath cannot move while a
        // pick is waiting to be confirmed (#3262).
        if self
            .onboard
            .as_ref()
            .is_some_and(|ob| ob.voice_confirm.is_some())
        {
            match key.as_str() {
                "enter" => self.confirm_onboard_voice_pick(cx),
                "escape" => {
                    if let Some(ob) = self.onboard.as_mut() {
                        ob.cancel_voice_confirm();
                    }
                    self.refocus_screen();
                    cx.notify();
                }
                _ => {}
            }
            return;
        }
        let (
            before_provider,
            before_field,
            before_key_field,
            before_endpoint_field,
            completing_input,
        ) = {
            let ob = self.onboard.as_ref().expect("checked above");
            (
                ob.wizard.ps.selected_provider,
                ob.field,
                ob.key_field(),
                ob.custom_base_url_field(),
                key == "enter"
                    && (ob.key_field() == Some(ob.field)
                        || ob.custom_base_url_field() == Some(ob.field)),
            )
        };
        if self.onboard.as_ref().is_some_and(|ob| {
            ob.step() == onboard::OnboardingStep::ProviderAuth && ob.field == ob.search_field()
        }) && self.shared_models_key(ev, true, cx)
        {
            cx.notify();
            return;
        }
        if completing_input {
            // Enter on the key or custom endpoint completes that field, as in
            // the terminal; it does not skip the list by confirming the step.
            let ob = self.onboard.as_mut().expect("checked above");
            ob.field = ob.search_field();
            self.refresh_onboard_models();
            cx.notify();
            return;
        }
        let mut confirm = false;
        let mut refresh_models = false;
        // A key press can ask for the Whisper download. The wizard is borrowed
        // inside the block, so the ask is taken there and read once below.
        let stt_download_requested;
        {
            let ob = self.onboard.as_mut().expect("checked above");
            match key.as_str() {
                // Shift walks back, the way every other modal reads it (#3510).
                "tab" if ev.keystroke.modifiers.shift => ob.focus_prev(),
                "tab" => ob.focus_next(),
                "enter" => {
                    // On the voice step Enter walks section by section and a
                    // voice pick opens the confirm, so the key never saves a
                    // pick on the spot or jumps the user to chat (#3262).
                    // On the channel list Enter flips the row it stands on,
                    // the same as the terminal; anywhere else it confirms the
                    // step.
                    if ob.step() == onboard::OnboardingStep::VoiceSetup {
                        if ob.voice_enter() {
                            confirm = true;
                        }
                    } else if ob.focused_channel().is_some() {
                        ob.toggle_focused_channel();
                    } else {
                        confirm = true;
                    }
                }
                "space" => {
                    // Space is the terminal's flip for every row that has one: a
                    // channel, a voice engine, an image switch, the daemon switch.
                    // On a text field it is an ordinary character and still types
                    // one there (#2432).
                    if !ob.activate_focused_row()
                        && let Some(ch) = typed
                    {
                        ob.type_char(ch);
                    }
                }
                "up" => ob.walk(-1),
                "down" => ob.walk(1),
                "backspace" if m.control || m.alt => {
                    // alt/ctrl+backspace deletes the word before the caret,
                    // the composer's chord, through the mirror field.
                    ob.mirror_edit(text_field::TextFieldEdit::Backspace { word: true });
                }
                "backspace" => {
                    if !ob.backspace() {
                        ob.focus_prev();
                    }
                }
                _ => {
                    // A chord the composer answers (arrows with alt or ctrl for
                    // words, home/end, shift selection, cmd-a/c/x/v, ctrl-u/w)
                    // goes through the mirror field, the same engine the
                    // Seeker and the name prompts use (#2892). What comes back
                    // is a clipboard request the window satisfies itself.
                    if let Some(edit) =
                        text_field::editing_chord(&key, m.control, m.platform, m.alt, m.shift)
                    {
                        let (changed, request) = ob.mirror_edit(edit);
                        match request {
                            Some(text_field::ClipboardRequest::Write(text)) => {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                            }
                            Some(text_field::ClipboardRequest::Read) => {
                                if let Some(text) =
                                    cx.read_from_clipboard().and_then(|item| item.text())
                                {
                                    ob.paste_text(&text);
                                }
                            }
                            None => {}
                        }
                        if changed {
                            refresh_models = ob.step() == onboard::OnboardingStep::ProviderAuth;
                        }
                    } else if let Some(ch) = typed {
                        ob.type_char(ch);
                    }
                }
            }
            stt_download_requested = ob.take_stt_download_request();
            let provider_changed = ob.wizard.ps.selected_provider != before_provider;
            let completed_input_with_tab = key == "tab"
                && (before_key_field == Some(before_field)
                    || before_endpoint_field == Some(before_field));
            if provider_changed || completed_input_with_tab {
                refresh_models = true;
            }
        }
        if stt_download_requested {
            self.stt_download_confirm = true;
            self.refocus_screen();
            cx.notify();
            return;
        }
        self.drain_voice_action_requests(cx);
        if confirm {
            match self.onboard.as_mut().map(|ob| ob.advance()) {
                Some(onboard::Advance::Done) => {
                    // The final Enter opens the review instead of writing
                    // right away: the voice sweep rewrites every engine's
                    // flags from wizard state, so the write waits for an
                    // explicit confirm (#3432). Nothing is consumed here; the
                    // wizard stays exactly as it was, and Esc can back out.
                    self.save_confirm = self.onboard.as_ref().map(|ob| ob.save_summary());
                    self.refocus_screen();
                    cx.notify();
                    return;
                }
                Some(onboard::Advance::GenerateBrain) => {
                    self.write_brain(cx);
                }
                Some(onboard::Advance::Blocked) => {
                    // The reason is on the wizard and the pane draws it above
                    // the footer, so the step stays put and nothing is lost.
                }
                Some(onboard::Advance::Moved)
                    if self
                        .onboard
                        .as_ref()
                        .is_some_and(|ob| ob.step() == onboard::OnboardingStep::ProviderAuth) =>
                {
                    refresh_models = true;
                }
                Some(onboard::Advance::Moved) | None => {}
            }
        }
        if refresh_models {
            self.refresh_onboard_models();
        }
        cx.notify();
    }

    /// Start the brain writer on the prose the user typed into the brain step.
    /// The step stays up until the thread reports back, so the window never
    /// claims the files exist before they do.
    pub(crate) fn write_brain(&mut self, cx: &mut Context<Self>) {
        let picked = self
            .onboard
            .as_mut()
            .and_then(|ob| ob.brain_prompt().map(|prompt| (prompt, ob.workspace())));
        let Some((prompt, workspace)) = picked else {
            return;
        };
        let Some(bridge) = agent_bridge::bridge() else {
            // No service to write with: the step still finishes, its prose is
            // handed to the writer on save instead of silently dropped.
            if let Some(ob) = self.onboard.as_mut() {
                ob.mark_brain_failed("the agent is offline".to_string());
            }
            return;
        };
        if let Some(ob) = self.onboard.as_mut() {
            ob.mark_brain_generating();
        }
        self.turn
            .live
            .notices
            .push("writing your brain files".to_string());
        agent_bridge::spawn_brain_generation(
            bridge.service.clone(),
            prompt,
            workspace,
            self.sink.clone(),
        );
        cx.notify();
    }

    /// The flow is over: write what the wizard collected and close it. A
    /// failure keeps the wizard on screen with the reason, because nothing was
    /// saved (#914).
    pub(crate) fn finish_onboard(&mut self, cx: &mut Context<Self>) {
        let finished = self.onboard.as_mut().map(|ob| {
            // The pair the wizard is about to write, read before `finish`
            // consumes the step, so the chat says what the window now answers
            // with. The terminal prints the same line (#3262).
            let pair = format!("{} | {}", ob.provider_id(), ob.model());
            // The flow the user actually finished decides which prompt greets
            // them, and it has to be read here for the same reason (#3270).
            let mode = ob.mode();
            // A quick jump is a settings save on a finished install, not a
            // first run, so the greeting decision needs it before `finish`
            // consumes the step (#3433).
            let quick_jump = ob.wizard.quick_jump;
            // The pane that opened the dialog, read before `finish` consumes
            // the step, so the receipt can report back to it (#3572).
            let origin = ob.origin_session;
            (ob.finish(), ob.workspace(), pair, mode, quick_jump, origin)
        });
        match finished {
            Some((onboard::Finish::Failed(e), _, _, _, _, _)) => {
                logging::error(&format!("onboarding save: {e}"));
                self.turn
                    .live
                    .notices
                    .push(format!("setup did not save: {e}"));
            }
            Some((
                onboard::Finish::Saved { brain_prompt },
                workspace,
                pair,
                mode,
                quick_jump,
                origin,
            )) => {
                self.onboard = None;
                self.screen = Screen::Chat;
                self.refocus_screen();
                self.reload_agent(cx, Some("setup saved"));
                self.turn
                    .live
                    .notices
                    .push(format!("Setup complete! Provider: {pair}"));
                // A finished setup is a first run: the agent introduces
                // itself instead of leaving an empty chat (#3270). The reload
                // above has already dropped `agent_ready`, so this waits for
                // the bridge to come back on the settings just written, and
                // names the pair it landed on rather than the old one. A
                // quick jump on an already-welcomed install is not a first
                // run: the voice receipt below is the only thing its save
                // adds to the chat (#3433).
                if opencrabs::tui::onboarding::state::OnboardingState::should_greet_on_finish(
                    quick_jump,
                ) {
                    self.welcome_pending = Some(mode);
                }
                // The receipt belongs to the pane that opened the dialog, not
                // the window's chat leaf (#3572). A first run has no origin
                // pane, so it falls back to the chat leaf exactly as before.
                let receipt_session = origin.or_else(|| self.chat_state.session());
                self.setup_confirmation = Some(
                    match opencrabs::config::Config::load_with_status() {
                        Ok((config, status)) if !status.autofixed && !status.recovered => {
                            SetupConfirmation::pending(
                                opencrabs::tui::onboarding::voice_summary::active_voice_summary(
                                    &config,
                                ),
                                receipt_session,
                            )
                        }
                        Ok((_, status)) => SetupConfirmation::failed(
                            format!(
                                "Voice settings were saved, but active STT/TTS could not be confirmed from a clean read: {}. Reopen /voice to check them.",
                                status.recovery_reason.unwrap_or_else(|| {
                                    "the config needed recovery or repair".to_string()
                                })
                            ),
                            "the saved settings could not be read back cleanly".to_string(),
                        ),
                        Err(e) => SetupConfirmation::failed(
                            format!(
                                "Voice settings were saved, but active STT/TTS could not be confirmed: {e}. Reopen /voice to check them."
                            ),
                            "the saved settings could not be read back".to_string(),
                        ),
                    },
                );
                self.send_gui_welcome(cx);
                if let Some(prompt) = brain_prompt {
                    self.turn
                        .live
                        .notices
                        .push("generating personalized brain files".to_string());
                    if let Some(bridge) = agent_bridge::bridge() {
                        agent_bridge::spawn_brain_generation(
                            bridge.service.clone(),
                            prompt,
                            workspace,
                            self.sink.clone(),
                        );
                    }
                }
            }
            None => {}
        }
        cx.notify();
    }

    /// Esc: one step back, or out of the wizard. Nothing is discarded that a
    /// confirmed step already wrote.
    pub(crate) fn onboard_escape(&mut self, cx: &mut Context<Self>) {
        if self
            .onboard
            .as_ref()
            .is_some_and(|ob| ob.step() == onboard::OnboardingStep::ProviderAuth)
            && !self.models_query.is_empty()
        {
            self.models_query.clear();
            self.models_index = 0;
            if let Some(ob) = self.onboard.as_mut() {
                ob.wizard.ps.model_filter.clear();
                ob.wizard.ps.selected_model = 0;
            }
            cx.notify();
            return;
        }
        let stayed = self.onboard.as_mut().map(|ob| ob.escape()).unwrap_or(false);
        if stayed {
            cx.notify();
        } else {
            self.close_onboard(cx);
        }
    }

    pub(crate) fn close_onboard(&mut self, cx: &mut Context<Self>) {
        self.screen = Screen::Chat;
        self.onboard = None;
        self.refocus_screen();
        cx.notify();
    }

    /// Bring the provider stack up on the config as it is on disk now.
    ///
    /// Saving the wizard is not enough by itself: a fresh install launches on
    /// the placeholder provider, and the brain files are the system prompt, so
    /// the stack has to be rebuilt on the settings that were just written. The
    /// terminal does the same thing with `rebuild_agent_service`.
    pub(crate) fn reload_agent(&mut self, cx: &mut Context<Self>, saved: Option<&str>) {
        let config = match Config::load() {
            Ok(config) => config,
            Err(e) => {
                self.turn
                    .live
                    .notices
                    .push(format!("saved, but the settings would not load: {e}"));
                cx.notify();
                return;
            }
        };
        self.agent_ready = false;
        if let Some(line) = saved {
            self.turn.live.notices.push(line.to_string());
        }
        agent_bridge::spawn_bootstrap(config, self.sink.clone());
        cx.notify();
    }

    /// `/onboard` and the step commands. The wizard opens on the step the
    /// command named, carrying the live config, so the screen shows what is
    /// configured today rather than a blank form.
    pub(crate) fn open_onboard(
        &mut self,
        command: &'static str,
        arg: Option<String>,
        session: Option<Uuid>,
        cx: &mut Context<Self>,
    ) {
        let Some(step) = onboard::step_for_command(command) else {
            // Every door in `GUI_SUPPORTED` names a step; if a future edit
            // adds one without a step, say so instead of opening at random.
            self.turn
                .live
                .notices
                .push(format!("{command} has no onboarding step wired yet."));
            cx.notify();
            return;
        };
        // A bare `/onboard` is the full run, resumed where the user stopped, so
        // finishing it records the steps as done. A command that names one step
        // is a quick jump: it must not mark the run complete (#2060).
        let mut wizard = if command == "/onboard" {
            onboard::Onboard::open()
        } else {
            onboard::Onboard::open_at(step)
        };
        // `/channels whatsapp` opens that dialog, not the menu: the terminal
        // reads the same word off the line (#271). An unknown channel leaves
        // the menu up, which is what `open_channel` reports.
        if let Some(channel) = arg.as_deref() {
            wizard.open_channel(channel);
        }
        // The pane that asked for this dialog owns its save receipt (#3572).
        // A first run has no asking pane, so it keeps the chat leaf.
        wizard.origin_session = session;
        self.install_onboard_wizard(wizard, step, cx);
    }

    /// Open the add-custom dialog in the picker itself (#3294). The old door
    /// jumped into the wizard screen, a different layout for a short form;
    /// the dialog keeps the reader in the picker and saves through the same
    /// write path the wizard uses.
    pub(crate) fn open_add_custom(&mut self, cx: &mut Context<Self>) {
        self.models_add_custom = Some(models::AddCustomDialog::new());
        cx.notify();
    }

    /// Keys inside the add-custom dialog: Enter saves, Esc closes without
    /// writing, Tab walks the fields, and everything else edits the focused
    /// field through the same chords the picker's search answers (#3186).
    pub(crate) fn add_custom_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let key = ev.keystroke.key.as_str();
        if key == "enter" {
            self.save_add_custom(cx);
            return;
        }
        if key == "escape" {
            self.models_add_custom = None;
            cx.notify();
            return;
        }
        let Some(dialog) = self.models_add_custom.as_mut() else {
            return;
        };
        if key == "tab" {
            dialog.advance_field();
            cx.notify();
            return;
        }
        let field = dialog.focused_mut();
        if let Some(edit) = text_field::editing_chord(
            key,
            ev.keystroke.modifiers.control,
            ev.keystroke.modifiers.platform,
            ev.keystroke.modifiers.alt,
            ev.keystroke.modifiers.shift,
        ) {
            match text_field::apply(field, edit) {
                Some(text_field::ClipboardRequest::Write(text)) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
                Some(text_field::ClipboardRequest::Read) => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        // One line only: a pasted newline is invisible in the
                        // field and can never be part of an id.
                        let flat: String = text
                            .chars()
                            .map(|ch| if ch.is_control() { ' ' } else { ch })
                            .collect();
                        field.insert_text(flat.trim());
                    }
                }
                None => {}
            }
        } else if !ev.keystroke.modifiers.control
            && !ev.keystroke.modifiers.alt
            && !ev.keystroke.modifiers.platform
            && let Some(ch) = ev
                .keystroke
                .key_char
                .as_ref()
                .and_then(|s| s.chars().next())
                .filter(|ch| !ch.is_control())
        {
            field.type_char(ch);
        }
        cx.notify();
    }

    /// Write the dialog through the wizard's own custom-provider save path
    /// (#3294). A quick-jump wizard pre-fills from the config on disk, the
    /// dialog's fields overwrite the provider ones, and the wizard's write
    /// step does the rest: provider section, endpoint, default model when
    /// one was typed, and the key into the secrets file when one was pasted.
    /// After a save the stack reloads on the new config and the picker
    /// refetches the endpoint's live model list.
    pub(crate) fn save_add_custom(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.models_add_custom.as_mut() else {
            return;
        };
        let (name, api_key, base_url, model) = match dialog.validate() {
            Ok(fields) => fields,
            Err(()) => {
                cx.notify();
                return;
            }
        };
        // The read side folds case and separators (custom_by_name), so a
        // name that already exists must update the one section and say so,
        // never write a silent duplicate (#3569).
        let already_exists = Config::load()
            .map(|cfg| cfg.providers.custom_by_name(&name).is_some())
            .unwrap_or(false);
        let mut wizard = onboard::Onboard::open_at(onboard::OnboardingStep::ProviderAuth);
        wizard.wizard.ps.selected_provider =
            opencrabs::ui_core::model_selector::CUSTOM_PROVIDER_IDX;
        wizard.wizard.ps.custom_name = name.clone();
        wizard.wizard.ps.api_key_input = api_key;
        wizard.wizard.ps.base_url = base_url;
        wizard.wizard.ps.custom_model = model;
        if let Err(e) = wizard
            .wizard
            .apply_step_config(onboard::OnboardingStep::ProviderAuth)
        {
            if let Some(dialog) = self.models_add_custom.as_mut() {
                dialog.error = Some(e);
            }
            cx.notify();
            return;
        }
        self.models_add_custom = None;
        let notice = if already_exists {
            format!("{name} already exists, updated it")
        } else {
            format!("{name} saved")
        };
        self.reload_agent(cx, Some(&notice));
        let current =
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
        self.reset_model_picker(current, None);
        self.models_provider = Some(name);
        self.models_index = 0;
        self.start_models_fetch();
        cx.notify();
    }

    /// Put a built wizard on screen: seed the provider step with the pair the
    /// session answers on (#2060), focus the first field on the provider
    /// step, swap off the picker and refresh discovery. Both doors share
    /// this tail so the two entries cannot drift.
    fn install_onboard_wizard(
        &mut self,
        mut wizard: onboard::Onboard,
        step: onboard::OnboardingStep,
        cx: &mut Context<Self>,
    ) {
        // On a machine that already answers, the provider step starts on the
        // pair the session is using instead of the first row of the catalogue
        // (#2060). A first run keeps the built-in preselection from `open_at`.
        if step != onboard::OnboardingStep::HealthCheck
            && let Some(bridge) = agent_bridge::bridge()
        {
            wizard.seed_session_pair(
                &bridge.service.provider_name(),
                &bridge.service.provider_model(),
            );
        }
        self.onboard = Some(wizard);
        if self
            .onboard
            .as_ref()
            .is_some_and(|ob| ob.step() == onboard::OnboardingStep::ProviderAuth)
            && let Some(ob) = self.onboard.as_mut()
        {
            ob.field = 0;
        }
        self.models_query.clear();
        self.screen = Screen::Onboard;
        self.refresh_onboard_models();
        self.sessions.rail_menu = None;
        self.refocus_screen();
        cx.notify();
    }

    /// Put a one-line answer in the conversation that owns it, so a pane never
    /// reads a switch receipt meant for the window chat.
    ///
    /// The receipt is never allowed to go missing (#3036). A `/cd` from the
    /// picker applies off the UI thread and answers here, and the reader saw
    /// nothing at all: the line was pushed below the fold of a transcript they
    /// had scrolled, and a conversation that had been parked by a switch had
    /// its receipt painted on the chat the reader had moved to instead.
    pub(crate) fn push_session_notice(
        &mut self,
        session: Uuid,
        line: String,
        cx: &mut Context<Self>,
    ) {
        if self.chat_session == Some(session) {
            self.turn.live.notices.push(line);
            // The line lands at the bottom of the conversation, so the follow
            // is re-armed and the transcript lands on it. A reader parked in
            // history would otherwise never learn the command answered.
            self.rearm_transcript_follow();
        } else if let Some(pane) = self.pane_states.get(&session).cloned() {
            pane.update(cx, |pane, cx| {
                pane.live.notices.push(line);
                cx.notify();
            });
            self.rearm_pane_follow(session, cx);
        } else {
            // Neither on screen nor in a pane: park the line with the turn the
            // switch took out of the window, so it is waiting when that
            // conversation comes back. Painting it on the open chat answered a
            // question the reader had not asked there.
            self.stashed
                .entry(session)
                .or_default()
                .live
                .notices
                .push(line);
        }
    }

    /// Ask the service to switch. The answer arrives as an event on the UI
    /// thread, because a switch can do network work per candidate.
    pub(crate) fn switch_model(&mut self, arg: String, cx: &mut Context<Self>) {
        // A bare model id is allowed, the same as the terminal: the row it
        // names is resolved before the ask goes out.
        let pair = match models::find(&self.models_rows, &arg) {
            Some(row) => row.pair(),
            None => arg,
        };
        let Some(session) = self.models_session.or_else(|| self.focused_pane()) else {
            self.turn.live.notices.push(
                "No conversation is open, so there is nothing to switch. Type /new first."
                    .to_string(),
            );
            cx.notify();
            return;
        };
        // One pick, one switch. Enter can repeat faster than the provider
        // handshake, and every repeat used to persist another confirmation.
        if self.models_switching.is_some() {
            logging::debug("model switch already in flight");
            return;
        }
        // #3311: a paired crab's pair is switched ON THAT CRAB, over
        // `models/switch`. The local path below would have switched this
        // machine's session while the window showed the other one, and its
        // answer would have come from this machine's agent.
        if self.crab.host_id().is_some() {
            self.switch_remote_model(pair, session, cx);
            return;
        }
        let Some(bridge) = agent_bridge::bridge() else {
            self.push_session_notice(
                session,
                "The agent is still starting. Try again in a moment.".to_string(),
                cx,
            );
            cx.notify();
            return;
        };
        self.models_switching = Some(session);
        agent_bridge::spawn_switch_model(bridge.service.clone(), session, pair, self.sink.clone());
        cx.notify();
    }

    /// Switch a paired crab's session to one pair, over the wire (#3311).
    ///
    /// The host answers with the pair IT now reports, and the picker repaints
    /// from that answer rather than from its own guess: a host that repaired
    /// the catalogue spelling (#2289) or fell back to another provider would
    /// otherwise be painted as if it had obeyed.
    fn switch_remote_model(&mut self, pair: String, session: Uuid, cx: &mut Context<Self>) {
        let (provider, model) = match self.models_rows.iter().find(|row| row.pair() == pair) {
            Some(row) => (row.provider.clone(), row.model.clone()),
            // A typed pair that is not in the list still names a provider and
            // a model; the host refuses it if it does not know the provider.
            None => match pair.split_once('/') {
                Some((provider, model)) => (provider.to_string(), model.to_string()),
                None => {
                    self.turn
                        .live
                        .notices
                        .push("Name the pair as provider/model.".to_string());
                    cx.notify();
                    return;
                }
            },
        };
        let crab = self.crab.clone();
        let host = crab.host_id().unwrap_or("this crab").to_string();
        let pair_label = format!("{provider}/{model}");
        let call_provider = provider.clone();
        let call_model = model.clone();
        self.models_switching = Some(session);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let switched = crab
                .clone()
                .run("models-switch", move |crab| async move {
                    crab.models_switch(session, &call_provider, &call_model, false)
                        .await
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.models_switching = None;
                match switched {
                    Ok(answer) => {
                        this.mark_current_pair(&answer.provider, &answer.model);
                    }
                    Err(e) => {
                        this.turn
                            .live
                            .notices
                            .push(format!("{host} refused the switch to {pair_label}: {e}"));
                    }
                }
                cx.notify();
            });
            // The footer chip and the context gauge read the host's facts, and
            // a switch moves both (#3313). Reloading the tail is what
            // refreshes them.
            let _ = this.update(cx, |this, cx| {
                this.reload_remote_tail(session, cx);
            });
        })
        .detach();
    }

    /// Mark the pair the host reports as answering, in the list the picker
    /// paints (#3311). The row that held the pair keeps its place; only the
    /// marks move, because the host's catalogue does not change on a switch.
    fn mark_current_pair(&mut self, provider: &str, model: &str) {
        for row in self.models_rows.iter_mut() {
            row.current = row.provider == provider && row.model == model;
        }
        self.models_provider = self
            .models_rows
            .iter()
            .find(|row| row.current)
            .map(|row| row.provider.clone());
        self.models_index = self
            .visible_model_rows()
            .iter()
            .position(|row| row.current)
            .unwrap_or(self.models_index);
    }

    /// One pick, routed by the picker's scope (#3035).
    ///
    /// This-session switches immediately, as it always has. All-sessions is a
    /// bulk write across every non-archived session, so it is counted first
    /// and applied only on a second tap: the same count-then-confirm the chat
    /// channels have had since #2042, which the window never had.
    pub(crate) fn pick_model(&mut self, pair: String, cx: &mut Context<Self>) {
        if self.models_scope_all {
            self.begin_scope_all(pair, cx);
        } else {
            self.switch_model(pair, cx);
        }
    }

    /// Count what an all-sessions pick would change, off the UI thread.
    ///
    /// The answer comes back as `ModelScopeCounted`, and only then does the
    /// window ask. A prompt that cannot say how many sessions it changes is a
    /// prompt nobody can answer.
    fn begin_scope_all(&mut self, pair: String, cx: &mut Context<Self>) {
        // #3311: the all-sessions write counts what it changes before it
        // changes them (#3035), and the count comes from this machine's
        // agent. Over the wire there is no count to show, so the scope is
        // refused and reset rather than applied blind.
        if self.crab.host_id().is_some() {
            self.models_scope_all = false;
            self.turn.live.notices.push(
                "A paired crab cannot report how many sessions an all-sessions switch would change, so the bulk switch is off. Switch one session at a time.".to_string(),
            );
            cx.notify();
            return;
        }
        let Some(session) = self.models_session.or_else(|| self.focused_pane()) else {
            self.turn.live.notices.push(
                "No conversation is open, so there is nothing to switch. Type /new first."
                    .to_string(),
            );
            cx.notify();
            return;
        };
        if self.models_switching.is_some() {
            logging::debug("model switch already in flight");
            return;
        }
        let Some(bridge) = agent_bridge::bridge() else {
            self.push_session_notice(
                session,
                "The agent is still starting. Try again in a moment.".to_string(),
                cx,
            );
            cx.notify();
            return;
        };
        self.models_switching = Some(session);
        agent_bridge::spawn_scope_count(bridge.service.clone(), session, pair, self.sink.clone());
        cx.notify();
    }

    /// The confirmation line a scope-all pick shows before it writes (#3035).
    /// Built from the same text the chat channels use, so the window and
    /// Telegram cannot describe the same write differently.
    pub(crate) fn models_scope_prompt(&self) -> Option<String> {
        let (pair, count) = self.models_apply_confirm.as_ref()?;
        let (provider, model) = pair.split_once('/').unwrap_or((pair.as_str(), ""));
        Some(opencrabs::channels::commands::apply_all_prompt_text(
            provider, model, *count,
        ))
    }
}
