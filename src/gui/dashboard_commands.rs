//! Slash and text command dispatch, and the stop path they share. The
//! commands themselves live in `commands.rs`; this is the door the window
//! and the composer both come through.
//!
//! Part of the dashboard split (#2822): the same inherent impl, moved out of
//! `main.rs` so a rail change and an onboarding change stop sharing a file.

use super::*;

impl Dashboard {
    /// Refuse a local-only action while a paired crab is on screen (#3314).
    ///
    /// `/restart`, `/evolve`, `/whisper` and the daemon chip all reach for this
    /// machine's process, binary or service. With a remote crab in the panel
    /// that is the wrong machine, and doing it quietly is how a person "updates
    /// the remote" and finds their laptop restarted instead. One line names
    /// what is refused and where the window is pointed; `true` means nothing
    /// else should run.
    pub(crate) fn remote_blocks_local(&mut self, what: &str, cx: &mut Context<Self>) -> bool {
        let Some(remote) = self.crab.as_remote() else {
            return false;
        };
        let who = self
            .instances
            .selected_host_id()
            .and_then(|id| self.instances.get(id))
            .map(|entry| entry.label().to_string())
            .unwrap_or_else(|| remote.host_id.clone());
        self.turn.live.notices.push(format!(
            "{what} acts on this machine only, and the window is on {who}. \
             Switch to This crab to run it."
        ));
        cx.notify();
        true
    }

    /// Run a submitted command, or say why it does not run here.
    ///
    /// The reading is `commands::parse_command`, which is pure and unit
    /// tested; this only applies what it decided. Nothing in here may fall
    /// through to the agent: a command the window cannot run gets one line,
    /// because a model asked to answer `/usage` writes a paragraph about
    /// usage instead of opening the ledger (#2374).
    ///
    /// One exception, and it is not a screen command (#3198): a slash that
    /// names a skill or a user command IS a prompt, so it goes out as the
    /// turn those lists already send. `/usage` still never reaches the model.
    pub(crate) fn run_command(
        &mut self,
        outcome: commands::Outcome,
        session: Option<Uuid>,
        cx: &mut Context<Self>,
    ) {
        // The pair has to travel with the action: `/models openai/gpt-5` is a
        // switch, a bare `/models` is the picker, and dropping the argument
        // would silently turn one into the other.
        let (action, arg) = match outcome {
            commands::Outcome::Run(action) => (action, None),
            commands::Outcome::RunWith(action, arg) => (action, Some(arg)),
            // Skills and user commands are prompts, not screens (#3198): the
            // palette and the skills list already run both, so the same
            // slash typed here gets the same turn. The #2374 rule holds for
            // everything else: only a name that IS a prompt reaches the
            // agent, a screen command the window cannot run keeps its line.
            commands::Outcome::Unknown { typed, suggestion } => {
                if !self.run_prompt_command(&typed, cx) {
                    let outcome = commands::Outcome::Unknown { typed, suggestion };
                    if let Some(line) = commands::message(&outcome) {
                        self.turn.live.notices.push(line);
                        cx.notify();
                    }
                }
                return;
            }
            other => {
                if let Some(line) = commands::message(&other) {
                    self.turn.live.notices.push(line);
                    cx.notify();
                }
                return;
            }
        };
        match action {
            commands::GuiAction::OpenThemes => {
                // The toggle closes it, so ask first: `/theme` on the open
                // modal must not reopen it behind itself.
                if !self.themes_open {
                    self.toggle_themes(cx);
                }
            }
            // The modal is the crab's on a paired crab (`config/get`, #3310),
            // so the slash opens it there too (#3394) instead of refusing.
            commands::GuiAction::OpenSettings => {
                if !self.settings_open {
                    self.toggle_settings(cx);
                }
            }
            commands::GuiAction::OpenUsage => {
                if self.screen != Screen::Usage {
                    self.toggle_usage(cx);
                }
            }
            commands::GuiAction::OpenMissionControl => {
                if self.screen != Screen::MissionControl {
                    self.open_mission_control(cx);
                }
            }
            commands::GuiAction::ToggleHelp => self.toggle_help(cx),
            // `/new` follows the crab on screen: with a remote open it opens
            // the conversation there, not a local session the panel is not
            // drawing (#3133).
            commands::GuiAction::NewSession => self.new_conversation(cx),
            commands::GuiAction::StopTurn => self.stop_turn(cx),
            commands::GuiAction::OpenSessions => self.toggle_rail(cx),
            // `/models` follows the crab on screen: the picker reads the
            // host's catalogue over `models/list` (#3311), the same door the
            // footer chevron opens, so a paired crab gets its picker (#3366).
            commands::GuiAction::OpenModels => self.open_models(arg, session, cx),
            commands::GuiAction::OpenSkills => self.open_skills(cx),
            commands::GuiAction::OpenProjects => self.open_projects(cx),
            commands::GuiAction::OpenTasks => {
                // Nothing running has no list to open, and a command that
                // does nothing reads as a broken one: say so, as the
                // terminal does.
                match session.filter(|id| !self.task_rows(*id).is_empty()) {
                    Some(id) => self.focus_tasks(id, cx),
                    None => {
                        self.turn
                            .live
                            .notices
                            .push("No background tasks running.".to_string());
                        cx.notify();
                    }
                }
            }
            commands::GuiAction::OpenOnboard(name) => {
                if !self.remote_blocks_local(name, cx) {
                    self.open_onboard(name, arg, session, cx);
                }
            }
            commands::GuiAction::Text(command) => self.run_text_command(command, arg, session, cx),
            commands::GuiAction::Quit => cx.quit(),
            commands::GuiAction::Evolve => {
                if self.remote_blocks_local("/evolve", cx) {
                    return;
                }
                let session = self.chat_session.unwrap_or_else(Uuid::nil);
                self.turn
                    .live
                    .notices
                    .push("Checking for a new release...".to_string());
                agent_bridge::spawn_evolve(self.sink.clone(), session);
            }
        }
    }

    /// The commands that answer in text or compose a turn (#2469).
    ///
    /// `/compact` and `/goal` are dispatched here because they compose a turn,
    /// which only the window has. `send_command_turn` keeps that turn on the
    /// session that asked for it. Everything else runs on the bridge against
    /// the engine's own entry points, so the answer a window user reads is the
    /// one the terminal prints.
    pub(crate) fn run_text_command(
        &mut self,
        command: text_commands::TextCommand,
        arg: Option<String>,
        session: Option<Uuid>,
        cx: &mut Context<Self>,
    ) {
        if let Some(what) = text_commands::local_only(command) {
            // `/cd`, `/restart`, `/whisper` and `/profiles` all name this
            // machine (#3314). A window on a paired crab says so instead of
            // answering about a machine the panel is not drawing.
            if self.remote_blocks_local(what, cx) {
                return;
            }
        }
        use text_commands::TextCommand as C;
        let arg = arg.unwrap_or_default();
        match command {
            C::Compact => {
                let pct = match (self.turn.ctx_tokens, self.ctx_max) {
                    (Some(used), max) if max > 0 => f64::from(used) / f64::from(max) * 100.0,
                    _ => 0.0,
                };
                // Send first, then report (#1375): a notice printed before the
                // trigger claims a compaction that may never start.
                self.send_command_turn(
                    session,
                    "[SYSTEM: Compact context now. Summarize this conversation for continuity.]"
                        .to_string(),
                    Some("/compact".to_string()),
                    cx,
                );
                self.turn
                    .live
                    .notices
                    .push(opencrabs::tui::compact_notice::requested(pct));
                cx.notify();
            }
            C::Cowork => {
                // The scoped invite flow (#3450): the same picker the mark
                // menu opens, over this crab's sessions. The Telegram group
                // flow stays reachable by asking the agent for a workspace
                // in plain words.
                self.instance_cowork_begin(cx);
            }
            C::Goal => {
                if opencrabs::brain::goal::is_bare(&arg) {
                    // Bare `/goal` is denied with the usage line and never
                    // reaches the model, exactly as the terminal does.
                    self.turn
                        .live
                        .notices
                        .push(opencrabs::brain::goal::goal_usage_warning());
                    cx.notify();
                } else {
                    let shown = format!("/goal {arg}");
                    self.send_command_turn(
                        session,
                        opencrabs::brain::goal::goal_command_prompt(&arg),
                        Some(shown.trim_end().to_string()),
                        cx,
                    );
                }
            }
            C::Cd => {
                // The picker owns bare `/cd` (#2527): a screen, not a text
                // reply that also lights the thinking spinner. With a path
                // the change applies locally on the bridge service, the same
                // applier the terminal uses, with no turn and no spinner.
                if arg.is_empty() {
                    self.open_cd_picker(cx);
                } else {
                    let Some(session) = session else {
                        self.turn
                            .live
                            .notices
                            .push("No conversation is open. Type /new first.".to_string());
                        cx.notify();
                        return;
                    };
                    // A paired crab checks and applies on its own disk (#3312).
                    // The path is sent as typed and resolved there: `~` is the
                    // HOST's home, and this machine has no opinion about a
                    // directory that may not exist on its own disk at all.
                    if self.crab.host_id().is_some() {
                        self.apply_remote_cd(session, std::path::PathBuf::from(&arg), cx);
                        return;
                    }
                    let expanded = opencrabs::brain::tools::error::expand_tilde(&arg);
                    if !expanded.is_dir() {
                        self.turn
                            .live
                            .notices
                            .push(text_commands::cd_not_a_directory(&arg));
                        cx.notify();
                        return;
                    }
                    // The apply runs off the UI thread: its row write
                    // goes through `deadpool_sqlite`, which needs a Tokio
                    // reactor, and gpui's executor is not one. Awaiting it
                    // here aborted the window instead.
                    match agent_bridge::bridge() {
                        Some(b) => agent_bridge::spawn_apply_operator_cd(
                            b.service.clone(),
                            session,
                            expanded,
                            self.sink.clone(),
                        ),
                        None => self.push_session_notice(
                            session,
                            text_commands::cd_reply(&expanded.display().to_string()),
                            cx,
                        ),
                    }
                    cx.notify();
                }
            }
            C::Execute => {
                let Some(session) = session else {
                    self.turn
                        .live
                        .notices
                        .push("No conversation is open. Type /new first.".to_string());
                    cx.notify();
                    return;
                };
                // Approve and /execute are refused while a turn runs, the
                // terminal's rule (#3514): the seed turn an approve starts
                // must not land over a turn still streaming into the same
                // conversation. The same test the card's taps run.
                if self.running_here(session, cx) {
                    self.push_session_notice(
                        session,
                        "⛔ A turn is running. /execute and Approve are refused while \
                         busy; try again when the turn finishes."
                            .to_string(),
                        cx,
                    );
                    return;
                }
                agent_bridge::spawn_text_command(
                    self.db_path.clone(),
                    session,
                    text_commands::name(C::Execute).to_string(),
                    arg,
                    self.sink.clone(),
                );
                cx.notify();
            }
            C::Discard => {
                let Some(session) = session else {
                    self.turn
                        .live
                        .notices
                        .push("No conversation is open. Type /new first.".to_string());
                    cx.notify();
                    return;
                };
                // The plan being thrown away may be the one the running turn
                // is still working from, so the turn goes first (#3514).
                self.stop_turn_for_discard(session, cx);
                agent_bridge::spawn_text_command(
                    self.db_path.clone(),
                    session,
                    text_commands::name(C::Discard).to_string(),
                    arg,
                    self.sink.clone(),
                );
                cx.notify();
            }
            other => {
                let Some(session) = session else {
                    self.turn
                        .live
                        .notices
                        .push("No conversation is open. Type /new first.".to_string());
                    cx.notify();
                    return;
                };
                agent_bridge::spawn_text_command(
                    self.db_path.clone(),
                    session,
                    text_commands::name(other).to_string(),
                    arg,
                    self.sink.clone(),
                );
                cx.notify();
            }
        }
    }

    /// An idle Esc asks for the surface the caret is on to be read again
    /// (#3444).
    ///
    /// The settle is bounded (#3216). When its budget runs out the chat leaf
    /// keeps its stopped card and nothing in the settle reads the ledger
    /// again, so rows that land after it stay off the screen until something
    /// else reads the session. A read that failed is the same story: its
    /// error line stands in place of the conversation until a later read
    /// works (#2981). Esc is the key that says "show me this surface as it
    /// is", so an idle one asks for that one read and changes nothing else.
    ///
    /// Each card is read for what it is before anything is asked for. A
    /// running turn owns its card and a settle already waiting owns its
    /// reads, so both are left alone. A stopped card arms the stop's wait
    /// again and then reads, and the wait keeps the card up until its rows
    /// land. An empty card reads. A notice or a finished answer is nothing a
    /// read improves on, so it stays as it is.
    ///
    /// The leaf is resolved through the tree the way the pane stop is, and
    /// `None` is the chat leaf, so the window's own turn is only asked about
    /// while the caret is on it (#2616).
    pub(crate) fn refresh_focused_surface(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.split_focus() else {
            if self.turn.busy || self.turn.settle.expect.is_some() {
                return;
            }
            let Some(sid) = self.chat_session else {
                return;
            };
            if self.turn.live.stopped {
                self.turn
                    .settle
                    .begin_after_stop(self.chat_state.row_total());
            } else if !self.turn.live.is_empty() {
                return;
            }
            self.reload_transcript(sid, cx);
            return;
        };
        let Some(pane) = self.pane_view(id) else {
            return;
        };
        // The card is read into owned values first: both asks below hand `cx`
        // on, and a borrow held across them would not compile.
        let (running, waiting, stopped, empty) = {
            let pane = pane.read(cx);
            (
                pane.busy,
                pane.stop_settle.is_some(),
                pane.live.stopped,
                pane.live.is_empty(),
            )
        };
        if running || waiting {
            return;
        }
        if stopped {
            self.settle_stopped_pane(id, cx);
        } else if empty {
            self.reload_pane(id, cx);
        }
    }

    /// Stop the turn the focused split leaf is running, if there is one.
    ///
    /// `/stop`, Esc and Ctrl+C share this so the three cannot drift about
    /// which turn they stop or what they leave behind (#2614, #2657). The
    /// window's turn is a separate question: a leaf runs with `pane.busy` set
    /// while the window's own flag stays clear, so a stop that looked only at
    /// that flag walked straight past a running pane and reported nothing to do.
    ///
    /// Returns true when a pane turn was actually cancelled. `why` is the name
    /// in the log line, so a stop can still be traced to the key that did it.
    ///
    /// `hand_back` is Esc's alone (#3444). A stop that beats the first token
    /// takes the question back to the pane's own field, the way the window's
    /// Esc does (#2635): the turn never reached the conversation, so the text
    /// belongs where it can be corrected and sent again. `/stop` and Ctrl+C
    /// pass false: a plain stop is what those keys were pressed for.
    ///
    /// The leaf is resolved through the tree, not read off `pane_focus`: that
    /// id is a cache, and a closed pane or a layout pruned at boot leaves it
    /// naming a session the window no longer draws (#2620). Read raw, the stop
    /// either missed the pane the user was on or reached one that was gone.
    pub(crate) fn cancel_focused_pane_turn(
        &mut self,
        why: &str,
        hand_back: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(id) = self.split_focus() else {
            return false;
        };
        let Some(pane) = self.pane_states.get(&id).cloned() else {
            return false;
        };
        // The pane's own field decides whether the question can come back, and
        // it is read before the card is touched: anything typed since the send
        // is the user's, and taking the question back must never cost it.
        let editor = pane.read(cx).editor.clone();
        let field_empty = editor.read(cx).content.trim().is_empty();
        let mut returned: Option<String> = None;
        // The stop has to reach the leaf's own card, so the pane is asked to
        // clear itself rather than the window reaching into it (#2805).
        let cancelled = pane.update(cx, |pane, cx| {
            let Some(cancel) = pane.cancel.take() else {
                return false;
            };
            cancel.cancel();
            pane.busy = false;
            pane.live.thinking = false;
            // The window's rule, on the pane's card (#2635, #3444): a turn the
            // model has not touched is handed back instead of stopped. The card
            // is cleared here, so no stop glyph is drawn over a question that
            // is already back in its field.
            if hand_back
                && field_empty
                && pane.live.untouched()
                && let Some(text) = pane.live.user.take()
            {
                pane.live.clear();
                returned = Some(text);
                cx.notify();
                return true;
            }
            // The card ends here, not when the service's event lands (#2811): the
            // user asked for the stop and the pane must stop claiming a turn is
            // running before the cancellation unwinds.
            pane.live.stop();
            pane.live.notices.push("Operation cancelled.".to_string());
            cx.notify();
            true
        });
        if !cancelled {
            return false;
        }
        if let Some(text) = returned {
            editor.update(cx, |editor, cx| {
                editor.restore_draft(text, cx);
                editor.show_returned(cx);
            });
            // The turn opened its question row and an empty answer row before
            // the provider was asked. Cut the pair, or the next read redraws
            // the bubble the user just took back (#2635).
            if let Some(bridge) = agent_bridge::bridge() {
                agent_bridge::spawn_undo_last_turn(bridge.service.clone(), id, self.sink.clone());
            }
            logging::info(&format!("pane question handed back by {why}: session {id}"));
            // Same wording as the window's (#2631). The field already says the
            // question came back, so only the queue is news here.
            let waiting = agent_bridge::queue_snapshot(id).len();
            if waiting > 0 {
                pane.update(cx, |pane, cx| {
                    pane.live.notices.push(format!(
                        "Operation cancelled. Sending the {waiting} queued."
                    ));
                    cx.notify();
                });
            }
            cx.notify();
            return true;
        }
        // The stop names its session and what is still waiting, so the flush
        // that lands with the cancellation event can be paired to it (#2695).
        logging::info(&format!(
            "pane turn cancelled by {why}: session {id}, {} still queued",
            agent_bridge::queue_snapshot(id).len()
        ));
        cx.notify();
        true
    }

    /// `/stop`: abort the turn in flight, the same effect as Esc and the
    /// same wording, short of one thing: Esc alone hands an untouched question
    /// back (#3444). The pane stops claiming a turn is running the moment the
    /// user asks, and the service's own failure event lands afterwards.
    pub(crate) fn stop_turn(&mut self, cx: &mut Context<Self>) {
        // A stop ends the offer too (#2708): the turn that made the buttons is
        // gone, so they can only send a follow-up nobody asked for. That offer
        // belongs to the session the stop can reach, and only that one: a caret
        // on a pane leaves the chat leaf's offer alone (#2885).
        if let Some(sid) = self.split_focus().or(self.chat_session) {
            agent_bridge::options_take(sid);
        }
        // The keyboard goes with it: a ring standing on a card that just left
        // the screen would hold the keys for nothing (#3101).
        self.options_focus = None;
        // A split leaf runs its own turn, so `/stop` reaches the pane the
        // keyboard is on before it reports nothing to stop (#2614).
        if self.cancel_focused_pane_turn("/stop", false, cx) {
            return;
        }
        // The window's turn is the chat leaf's, so a caret on a pane leaves it
        // running: the pane stop above was the only turn this command could
        // reach (#2885).
        let cancel = if self.split_focus().is_some() {
            None
        } else {
            self.turn.cancel.take()
        };
        let Some(cancel) = cancel else {
            self.turn
                .live
                .notices
                .push("Nothing is running.".to_string());
            cx.notify();
            return;
        };
        cancel.cancel();
        self.turn.busy = false;
        self.turn.live.thinking = false;
        self.turn.live.stop();
        self.turn
            .live
            .notices
            .push("Operation cancelled.".to_string());
        logging::info("turn cancelled by /stop");
        cx.notify();
    }

    /// `/discard` stops the turn still working from the plan it throws away
    /// (#3514). The same two doors the edit stop takes: the window's turn
    /// when it shows this conversation, and a split leaf running it either
    /// way, because a row it appends would land under a plan that is gone.
    fn stop_turn_for_discard(&mut self, session: Uuid, cx: &mut Context<Self>) {
        let mut stopped = false;
        if self.chat_state.session() == Some(session) && self.turn.busy {
            if let Some(cancel) = self.turn.cancel.take() {
                cancel.cancel();
            }
            self.turn.busy = false;
            self.turn.live.thinking = false;
            self.turn.live.stop();
            stopped = true;
        }
        if let Some(pane) = self.pane_states.get(&session).cloned() {
            let pane_stopped = pane.update(cx, |pane, cx| {
                let Some(cancel) = pane.cancel.take() else {
                    return false;
                };
                cancel.cancel();
                pane.busy = false;
                pane.live.thinking = false;
                pane.live.stop();
                cx.notify();
                true
            });
            stopped |= pane_stopped;
        }
        if stopped {
            logging::info(&format!("turn stopped for /discard in session {session}"));
            self.push_session_notice(session, "⏹️ Cancelled the running turn.".to_string(), cx);
        }
    }

    /// A slash that names a prompt runs as that prompt (#3198).
    ///
    /// A skill resolves exactly as the skills list does: `skills_view::prompt`,
    /// so a `review_gate` skill carries its reminder into the turn, with the
    /// same "Running" line. A user command from `commands.toml` resolves the
    /// way the command palette does: the slash line itself goes out and the
    /// agent answers it. Returns false when neither list knows the name, so
    /// the caller can fall back to the miss line.
    fn run_prompt_command(&mut self, typed: &str, cx: &mut Context<Self>) -> bool {
        if let Some(prompt) = skill_prompt(typed) {
            self.turn.live.notices.push(format!("Running {typed}"));
            self.send_message(prompt, cx);
            return true;
        }
        if user_command_exists(typed) {
            self.send_message(typed.to_string(), cx);
            return true;
        }
        false
    }
}

/// The prompt behind a slash that names a skill, or `None`.
///
/// Pure and disk-backed, so the parity test walks every skill the home holds
/// and the composer cannot drift from the skills list (#3198).
pub(crate) fn skill_prompt(typed: &str) -> Option<String> {
    opencrabs::brain::skills::load_all_skills()
        .into_iter()
        .find(|skill| skill.slash_name == typed)
        .map(|skill| skills_view::prompt(&skill))
}

/// Whether `commands.toml` holds a command this slash names.
///
/// Pure lookup, same registry the palette and the `/help` reference read.
pub(crate) fn user_command_exists(typed: &str) -> bool {
    let brain_path = opencrabs::brain::BrainLoader::resolve_path();
    opencrabs::brain::CommandLoader::from_brain_path(&brain_path)
        .load()
        .iter()
        .any(|command| command.name == typed)
}
