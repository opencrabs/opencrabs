//! Message selection, the forward picker, and the transcript reload that
//! runs after a turn lands.
//!
//! Part of the dashboard split (#2822): the same inherent impl, moved out of
//! `main.rs` so a rail change and an onboarding change stop sharing a file.

use super::*;

impl Dashboard {
    /// The bar that stands where the composer stands in select mode (#2613):
    /// how many rows are picked, Forward, and Cancel. It borrows the
    /// composer's box so the swap reads as one surface changing state, not a
    /// second panel appearing.
    pub(crate) fn select_bar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let palette = palette::current();
        let count = self.msg_select.count();
        let cancel = cx.listener(|this, _ev, _window, cx| {
            cx.stop_propagation();
            this.msg_select_cancel(cx);
        });
        let forward = cx.listener(|this, _ev, _window, cx| {
            cx.stop_propagation();
            // A count of zero forwards nothing, so the click is refused where
            // it happens rather than opening an empty picker.
            if this.msg_select.is_empty() {
                return;
            }
            this.msg_forward_begin(cx);
        });
        // Copy applies to the same set Forward would take (#2613): the bar is
        // the bulk-action surface, so it carries both bulk actions.
        let copy = cx.listener(|this, _ev, _window, cx| {
            cx.stop_propagation();
            if this.msg_select.is_empty() {
                return;
            }
            this.msg_copy_picks(cx);
        });
        // Reply quotes the same set into the composer (#2827): the picks
        // become context for the next message instead of a message of their
        // own, which is the one thing Forward could not do in this session.
        let reply = cx.listener(|this, _ev, _window, cx| {
            cx.stop_propagation();
            if this.msg_select.is_empty() {
                return;
            }
            this.msg_reply_begin(cx);
        });
        let armed = count > 0;
        div()
            .id("message-select-bar")
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .w_full()
            .px_3()
            .py_2()
            .rounded_lg()
            .border_1()
            .border_color(rgb(palette.panel_hi))
            .bg(rgb(palette.panel))
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(palette.text_normal))
                    .child(SharedString::from(if count == 1 {
                        "1 message selected".to_string()
                    } else {
                        format!("{count} messages selected")
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("message-select-copy")
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .text_sm()
                            .when(armed, |d| {
                                d.cursor_pointer()
                                    .bg(rgb(palette.panel_hi))
                                    .text_color(rgb(palette.text_normal))
                                    .hover(|d| d.bg(rgb(palette.track)))
                            })
                            .when(!armed, |d| d.text_color(rgb(palette.text_faint)))
                            .child(SharedString::from("Copy"))
                            .on_click(copy),
                    )
                    .child(
                        div()
                            .id("message-select-cancel")
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .cursor_pointer()
                            .text_sm()
                            .text_color(rgb(palette.text_muted))
                            .hover(|d| d.bg(rgb(palette.panel_hi)))
                            .child(SharedString::from("Cancel"))
                            .on_click(cancel),
                    )
                    .child(
                        div()
                            .id("message-select-reply")
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .text_sm()
                            .when(armed, |d| {
                                d.cursor_pointer()
                                    .bg(rgb(palette.panel_hi))
                                    .text_color(rgb(palette.text_normal))
                                    .hover(|d| d.bg(rgb(palette.track)))
                            })
                            .when(!armed, |d| d.text_color(rgb(palette.text_faint)))
                            .child(SharedString::from("Reply"))
                            .on_click(reply),
                    )
                    .child(
                        div()
                            .id("message-select-forward")
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .text_sm()
                            .when(armed, |d| {
                                d.cursor_pointer()
                                    .bg(rgb(palette.teal))
                                    .text_color(rgb(palette.bg))
                                    .hover(|d| d.opacity(0.9))
                            })
                            .when(!armed, |d| {
                                d.bg(rgb(palette.track)).text_color(rgb(palette.text_faint))
                            })
                            .child(SharedString::from("Forward"))
                            .on_click(forward),
                    ),
            )
            .into_any_element()
    }

    /// The destination picker (#2608): the rows that will be forwarded, the
    /// query field, and the sessions a forward can land in. It replaces the
    /// composer so the choice is made where a message would have been typed.
    ///
    /// With paired crabs the sessions come grouped by crab (#3413), this
    /// machine first, each group under its crab's name. A crab with nothing
    /// to offer right now (down, refused, still answering) keeps its header,
    /// greyed, with the reason and no rows. With no crab paired there is one
    /// group and no header: the list reads as it always has.
    pub(crate) fn forward_picker(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let palette = palette::current();
        let count = self.forward_pick.as_ref().map_or(0, Vec::len);
        let groups = self.forward_groups();
        let targets = forward_flat(&groups);
        let headed = groups.len() > 1;
        let cancel = cx.listener(|this, _ev, _window, cx| {
            cx.stop_propagation();
            this.forward_cancel(cx);
        });
        let mut rows: Vec<AnyElement> = Vec::new();
        for group in &groups {
            if headed {
                let key = group.host.clone().unwrap_or_default();
                let offline = group.notice.is_some();
                rows.push(
                    div()
                        .id(SharedString::from(format!("forward-group-{key}")))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .pt_1()
                        .text_xs()
                        .text_color(rgb(if offline {
                            palette.text_faint
                        } else {
                            palette.text_muted
                        }))
                        .child(group.label.clone())
                        .children(group.notice.clone())
                        .into_any_element(),
                );
            }
            // Each crab shows the head of its own match (#3413), so a long
            // list on this machine cannot push a paired crab off the bar. The
            // head was cut by `forward_narrow`, the list the cursor walks too.
            for (id, label) in group.rows.iter() {
                let target = *id;
                let picked = self.forward_cursor == Some(target);
                let pick = cx.listener(move |this, _ev, _window, cx| {
                    cx.stop_propagation();
                    this.forward_into(target, cx);
                });
                rows.push(
                    div()
                        .id(SharedString::from(format!("forward-to-{id}")))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .w_full()
                        .px_3()
                        .py_1()
                        .rounded_md()
                        .cursor_pointer()
                        .text_sm()
                        .when(picked, |d| d.bg(rgb(palette.selection)))
                        .hover(|d| d.bg(rgb(palette.panel_hi)))
                        .child(SharedString::from(label.clone()))
                        .child(div().text_xs().text_color(rgb(palette.text_faint)).child(
                            SharedString::from(
                                target.to_string().chars().take(8).collect::<String>(),
                            ),
                        ))
                        .on_click(pick)
                        .into_any_element(),
                );
            }
        }
        let empty = if targets.is_empty() {
            Some(
                div()
                    .text_sm()
                    .text_color(rgb(palette.text_faint))
                    .child(SharedString::from("No session to forward to")),
            )
        } else {
            None
        };
        div()
            .id("message-forward-picker")
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .px_3()
            .py_2()
            .rounded_lg()
            .border_1()
            .border_color(rgb(palette.panel_hi))
            .bg(rgb(palette.panel))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(div().text_sm().text_color(rgb(palette.text_normal)).child(
                        SharedString::from(match count {
                            1 => "Forward 1 message to".to_string(),
                            n => format!("Forward {n} messages to"),
                        }),
                    ))
                    .child(
                        div()
                            .id("message-forward-cancel")
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .cursor_pointer()
                            .text_sm()
                            .text_color(rgb(palette.text_muted))
                            .hover(|d| d.bg(rgb(palette.panel_hi)))
                            .child(SharedString::from("Cancel"))
                            .on_click(cancel),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .bg(rgb(palette.track))
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(if self.forward_query.is_empty() {
                                palette.text_faint
                            } else {
                                palette.text
                            }))
                            .child(SharedString::from(if self.forward_query.is_empty() {
                                "Type to filter sessions".to_string()
                            } else {
                                self.forward_query.clone()
                            })),
                    ),
            )
            .children(empty)
            .children(rows)
            .into_any_element()
    }

    /// The rail's own label for a session (#2608): the topic name outranks the
    /// stored one, resolved by the same helper the rail paints with, so a
    /// forward names the source the way the user sees it.
    pub(crate) fn session_label(&self, id: Uuid) -> String {
        let stored = self
            .sessions
            .items
            .iter()
            .find(|s| s.id == id)
            .and_then(|s| s.title.as_deref());
        rail::rail_title(
            stored,
            self.sessions.topic_titles.get(&id).map(String::as_str),
        )
    }

    /// The session the rows being forwarded came from (#2608).
    pub(crate) fn forward_source(&self) -> Option<Uuid> {
        self.forward_pick
            .as_ref()
            .and_then(|rows| rows.first())
            .map(|m| m.session_id)
    }

    /// The groups the picker draws (#3413): every crab's destinations, each
    /// narrowed by the picker's query. The query runs across all of them, so
    /// a name typed once finds the session on whichever crab holds it.
    pub(crate) fn forward_groups(&self) -> Vec<ForwardGroup> {
        let groups = self
            .forward_source()
            .map(|source| self.forward_groups_from(source))
            .unwrap_or_default();
        forward_narrow(groups, &self.forward_query)
    }

    /// The sessions a forward can land in, in the picker's order: this
    /// machine's in the rail's order, then each paired crab's (#3413), minus
    /// the source and closed sessions that refuse turns, narrowed by the
    /// picker's query. What the cursor walks and Enter takes.
    pub(crate) fn forward_destinations(&self) -> Vec<(Uuid, String)> {
        forward_flat(&self.forward_groups())
    }

    /// Every session a row from `source` could be forwarded into (#2608),
    /// across every crab (#3413). Used by the menu to decide whether Forward
    /// has anywhere to go at all.
    fn forward_destinations_from(&self, source: Uuid) -> Vec<(Uuid, String)> {
        forward_flat(&self.forward_groups_from(source))
    }

    /// Every crab's group a row from `source` could be forwarded into (#3413),
    /// this machine first, then each paired crab in the store's order, the
    /// rail's own card order (#3411).
    ///
    /// This machine's rows are its rail's: its own list while it holds the
    /// window, the still the rail keeps while a paired crab does. A paired
    /// crab's rows are the ones its rail card shows, built by the card's own
    /// call over the list the card reads, so a held crab's list is the one the
    /// switch fetched (#3412). The row's own conversation is never offered: a
    /// forward into the chat it came from is not a forward.
    fn forward_groups_from(&self, source: Uuid) -> Vec<ForwardGroup> {
        let label = SharedString::from(settings_view::home_display_name(&Config::current()));
        let local = if self.crab.host_id().is_none() {
            ForwardGroup {
                host: None,
                label,
                notice: None,
                rows: self
                    .sessions
                    .ordered()
                    .map(|s| (s.id, self.session_label(s.id)))
                    .collect(),
            }
        } else {
            match self.local_rail_snapshot.clone() {
                Some(still) => ForwardGroup {
                    host: None,
                    label,
                    notice: None,
                    rows: forward_rail_targets(still),
                },
                // The rail's own words for a home card it holds no still of.
                None => ForwardGroup {
                    host: None,
                    label,
                    notice: Some(SharedString::from("switch back to load its sessions")),
                    rows: Vec::new(),
                },
            }
        };
        let paired = self
            .instances
            .entries()
            .iter()
            .filter(|entry| self.forward_lists_crab(entry.host_id()))
            .filter_map(|entry| {
                let host = entry.host_id().to_string();
                paired_forward_group(
                    host.clone(),
                    SharedString::from(entry.label().to_string()),
                    entry.known.may_send(),
                    matches!(entry.health, crate::instances::Health::Down { .. }),
                    self.remote_group_state(&host),
                    |sessions, parents| self.remote_group_card_rows(&host, sessions, parents),
                )
            });
        std::iter::once(local)
            .chain(paired)
            .map(|mut group| {
                group
                    .rows
                    .retain(|(id, _)| *id != source && !self.sessions.is_closed(*id));
                group
            })
            .collect()
    }

    /// Whether the picker lists this paired crab (#3413): every paired crab
    /// while the grouped rail is on, the crab the window holds always, so a
    /// row on that crab still forwards between its sessions (#3412).
    fn forward_lists_crab(&self, host: &str) -> bool {
        self.instance_rail || self.crab.host_id() == Some(host)
    }

    /// Ask each paired crab the picker lists for its sessions (#3413): the
    /// fetch an unfolded rail card makes, which keeps the answer and never
    /// asks twice. Nothing repeats it; a crab's group fills when its answer
    /// lands. A crab the probe found down, or a pairing that may not send, is
    /// not asked: the first draws greyed, the second not at all.
    fn forward_fetch_groups(&mut self, cx: &mut Context<Self>) {
        let hosts: Vec<String> = self
            .instances
            .entries()
            .iter()
            .filter(|entry| {
                self.forward_lists_crab(entry.host_id())
                    && entry.known.may_send()
                    && !matches!(entry.health, crate::instances::Health::Down { .. })
            })
            .map(|entry| entry.host_id().to_string())
            .collect();
        for host in hosts {
            self.remote_group_ensure_fetch(&host, cx);
        }
    }

    /// Close the message menu or its reaction picker after an outside press or
    /// expiry (#2862). The press itself keeps travelling to what was clicked.
    pub(crate) fn msg_menu_close(&mut self, cx: &mut Context<Self>) {
        self.msg_menu = None;
        self.msg_menu_row = None;
        self.msg_menu_leaf = None;
        self.msg_menu_at = None;
        self.msg_menu_live = false;
        self.react_menu = None;
        self.react_menu_at = None;
        self.msg_menu_generation = self.msg_menu_generation.wrapping_add(1);
        cx.notify();
    }

    /// Expire the current message menu after five seconds. A new menu or a
    /// manual close bumps the generation, so an older timer cannot close it.
    fn msg_menu_arm_timeout(&mut self, cx: &mut Context<Self>) {
        self.msg_menu_generation = self.msg_menu_generation.wrapping_add(1);
        let generation = self.msg_menu_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(MSG_MENU_TTL).await;
            let _ = this.update(cx, |this, cx| {
                let open = this.msg_menu.is_some() || this.react_menu.is_some();
                if msg_menu_expiry_due(open, this.msg_menu_generation, generation) {
                    this.msg_menu_close(cx);
                }
            });
        })
        .detach();
    }

    /// Open the message menu on a stored row (#2613), at the press that
    /// asked for it (#2690).
    ///
    /// The row travels with the press (#2827): a right press in a split leaf
    /// opens the same menu as one in the window's chat, and the actions read
    /// the row that was pressed rather than looking it up in the window's own
    /// transcript, where a pane's rows never were.
    pub(crate) fn msg_menu_open(
        &mut self,
        row: Message,
        leaf: Option<Uuid>,
        at: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        // One menu at a time: the rail's open menu closes, and so does any
        // other row's.
        self.sessions.close_rail_menu();
        // Forward is offered when some crab has a session to take it (#3413),
        // so the paired crabs are asked for their lists as the menu opens.
        self.forward_fetch_groups(cx);
        self.msg_menu = Some(row.id);
        self.msg_menu_row = Some(row);
        self.msg_menu_leaf = leaf;
        self.msg_menu_at = Some(at);
        self.msg_menu_live = false;
        // And the crab pack closes too (#2825): it belongs to the row whose
        // menu was open, so a new press on another row ends it.
        self.react_menu = None;
        self.react_menu_at = None;
        self.msg_menu_arm_timeout(cx);
        cx.notify();
    }

    /// Open the same action surface for one exact, unsaved live entry (#2925).
    /// The flag gates actions that require a persisted transcript identity.
    pub(crate) fn live_menu_open(
        &mut self,
        row: Message,
        leaf: Option<Uuid>,
        at: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.msg_menu_open(row, leaf, at, cx);
        self.msg_menu_live = true;
    }

    /// Open the crab pack for one row (#2825), at the point the row's own menu
    /// already opened at. One card at a time: the menu that carried the React
    /// item closes as the picker takes its place.
    pub(crate) fn msg_react_open(&mut self, id: Uuid, cx: &mut Context<Self>) {
        self.msg_menu = None;
        self.react_menu = Some(id);
        self.react_menu_at = self.msg_menu_at;
        self.msg_menu_arm_timeout(cx);
        cx.notify();
    }

    /// The picker's cells: every crab in the pack, one click each (#2825).
    /// Empty unless a picker is open, so a closed picker mints nothing.
    pub(crate) fn react_cells(
        &self,
        cx: &mut Context<Self>,
    ) -> Vec<(String, transcript::ClickHandler)> {
        let Some(id) = self.react_menu else {
            return Vec::new();
        };
        crate::topic_icons::CRAB_ICONS
            .iter()
            .map(|(name, _)| {
                let name = (*name).to_string();
                let picked = name.clone();
                let pick = cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
                    cx.stop_propagation();
                    this.msg_react_pick(id, picked.clone(), cx);
                });
                (name, Rc::new(pick) as transcript::ClickHandler)
            })
            .collect()
    }

    /// Put one picture on one row, or take it back (#2825). The write runs off
    /// the frame; the chip follows the answer, so a write that failed leaves
    /// the row as it was instead of showing a reaction nobody stored.
    ///
    /// The write goes through the crab switch (#3367): a paired crab's row is
    /// toggled on the host, behind `message/react`, and a row of this
    /// machine's on its own ledger, by the same `toggle_reaction` either way.
    pub(crate) fn msg_react_pick(&mut self, id: Uuid, name: String, cx: &mut Context<Self>) {
        self.react_menu = None;
        self.react_menu_at = None;
        // The row the pack was opened on may live in a split leaf (#2827): its
        // chips belong to that leaf's transcript, not the window's, or a react
        // picked there would paint on a row that is not on screen.
        let leaf = self.msg_menu_leaf.take();
        self.msg_menu_row = None;
        // Or in a paired crab's pane (#3367), whose rows live on the host.
        let remote = leaf.filter(|session| self.remote_leaf(*session).is_some());
        let crab = match remote {
            Some(_) => match self.remote_crab() {
                Some(crab) => crab,
                None => return,
            },
            None => opencrabs::ui_core::crab_source::CrabSource::local(self.db_path.clone()),
        };
        cx.spawn(async move |this, cx| {
            let picked = name.clone();
            let result = crab
                .run("message-reaction", move |crab| async move {
                    crab.toggle_reaction(id, &picked).await
                })
                .await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(reacted) => {
                        let apply = |state: &mut transcript::TranscriptState| {
                            let list = state.reactions.entry(id).or_default();
                            if reacted {
                                if !list.iter().any(|(known, _)| *known == name) {
                                    list.push((name.clone(), 1));
                                }
                            } else {
                                list.retain(|(known, _)| *known != name);
                            }
                            if list.is_empty() {
                                state.reactions.remove(&id);
                            }
                        };
                        if let Some(session) = remote {
                            if let Some(t) = this.remote_leaf_mut(session) {
                                apply(&mut t.state);
                            }
                        } else {
                            match leaf.and_then(|session| this.pane_states.get(&session).cloned()) {
                                Some(pane) => {
                                    pane.update(cx, |pane, cx| {
                                        apply(&mut pane.transcript);
                                        cx.notify();
                                    });
                                }
                                None => apply(&mut this.chat_state.transcript),
                            }
                        }
                    }
                    Err(e) => {
                        logging::info(&format!("reaction toggle failed: {e:#}"));
                        // A paired crab's refusal is said on its pane: the
                        // host may run a build without `message/react`, or
                        // the pairing may lack `send`.
                        if let Some(t) = remote.and_then(|session| this.remote_leaf_mut(session)) {
                            t.notice = Some(SharedString::from(format!(
                                "the reaction did not land on the crab: {e:#}"
                            )));
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The field a rewrite opens inside its own row (#2826).
    ///
    /// It walks the same shared history as every other composer, so a message
    /// sent from a card is recalled the way one sent from the composer is.
    fn new_inline_editor(&self, text: String, cx: &mut Context<Self>) -> Entity<editor::Editor> {
        let editor = cx.new({
            let history = self.history.clone();
            let history_path = composer::default_history_path();
            move |cx| editor::Editor::new_with_history(history, history_path, cx)
        });
        editor.update(cx, |editor, cx| {
            editor.restore_draft(text, cx);
            // The row's field takes the keyboard: the pencil was clicked to
            // type, so the next keystroke is the reader's. The request waits
            // for a frame that holds a window (#2665).
            editor.focus_pending = true;
        });
        editor
    }

    /// Open one stored user row for a rewrite, inside its own card (#2826).
    ///
    /// The field is drawn in the row itself: the reader edits the message
    /// where it stands, and nothing is copied into the composer or armed on
    /// it. Enter in the field, or the check under it, truncates after the row
    /// and sends the new text; the cross closes it and changes nothing.
    pub(crate) fn msg_edit_begin(&mut self, id: Uuid, sequence: i32, cx: &mut Context<Self>) {
        let Some(session) = self.chat_state.session() else {
            return;
        };
        let Some(text) = self
            .chat_state
            .transcript
            .rows
            .iter()
            .find(|m| m.id == id)
            .map(|m| m.content.clone())
        else {
            return;
        };
        let editor = self.new_inline_editor(text, cx);
        // Enter in the row's field is the same confirm as the check under it.
        cx.subscribe(&editor, move |this, _editor, event, cx| {
            if let editor::EditorEvent::Sent(text) = event {
                this.msg_edit_confirm(text.clone(), cx);
            }
        })
        .detach();
        self.edit_row = Some(chat_leaf::InlineEdit {
            target: chat_leaf::EditTarget {
                id,
                session,
                sequence: Some(sequence),
            },
            editor,
        });
        logging::info(&format!("editing row {id} at sequence {sequence} in place"));
        cx.notify();
    }

    /// Open one of the reader's own live rows for a rewrite (#2925).
    ///
    /// The row is painted from the live turn, not from `rows`, so its text
    /// travels with the click instead of being looked up by id. The confirm
    /// stops the turn and sends the rewrite, cutting the stored copy when the
    /// store already holds one.
    pub(crate) fn msg_edit_begin_live(
        &mut self,
        slot: transcript::LiveSlot,
        text: String,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.chat_state.session() else {
            return;
        };
        let id = transcript::live_edit_id(slot);
        // The row is painted from the turn, but the store may already hold the
        // copy it stands for: the question is written while the turn runs. When
        // it does, the rewrite cuts it like any other row; when it does not,
        // there is nothing to cut and the stop is the whole of the edit.
        let sequence =
            transcript::live_slot_sequence(&self.turn.live, &self.chat_state.transcript.rows, slot);
        let editor = self.new_inline_editor(text, cx);
        cx.subscribe(&editor, move |this, _editor, event, cx| {
            if let editor::EditorEvent::Sent(text) = event {
                this.msg_edit_confirm(text.clone(), cx);
            }
        })
        .detach();
        self.edit_row = Some(chat_leaf::InlineEdit {
            target: chat_leaf::EditTarget {
                id,
                session,
                sequence,
            },
            editor,
        });
        logging::info(&format!("editing live row {slot:?} in place"));
        cx.notify();
    }

    /// Send the rewrite open in the window's chat (#2826). An empty field
    /// sends nothing: the row stays as it was and the field simply closes.
    pub(crate) fn msg_edit_confirm(&mut self, text: String, cx: &mut Context<Self>) {
        let Some(open) = self.edit_row.take() else {
            return;
        };
        let text = text.trim().to_string();
        if text.is_empty() {
            cx.notify();
            return;
        }
        self.send_edited(open.target, text, cx);
    }

    /// Close the rewrite without sending it (#2826).
    pub(crate) fn msg_edit_cancel(&mut self, cx: &mut Context<Self>) {
        if self.edit_row.take().is_some() {
            cx.notify();
        }
    }

    /// The hooks the window's transcript needs to draw the open rewrite
    /// (#2826): the row it belongs to, the field, and the two clicks that end
    /// it. `None` when no row is being rewritten.
    pub(crate) fn inline_edit_hooks(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<transcript::InlineEditView> {
        let open = self.edit_row.as_ref()?;
        let confirm = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
            cx.stop_propagation();
            let text = this
                .edit_row
                .as_ref()
                .map(|open| open.editor.read(cx).draft().text);
            if let Some(text) = text {
                this.msg_edit_confirm(text, cx);
            }
        });
        let cancel = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
            cx.stop_propagation();
            this.msg_edit_cancel(cx);
        });
        Some(transcript::InlineEditView {
            id: open.target.id,
            editor: open.editor.clone(),
            confirm: Rc::new(confirm),
            cancel: Rc::new(cancel),
        })
    }

    /// Open one stored user row for a rewrite in a split leaf (#2826).
    ///
    /// The field belongs to the leaf that owns the row, so it is held on that
    /// pane rather than on the window: a pane's transcript is the only place
    /// the field is drawn, and the confirm sends through that leaf.
    pub(crate) fn pane_edit_begin(
        &mut self,
        session: Uuid,
        id: Uuid,
        sequence: i32,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.pane_states.get(&session).cloned() else {
            return;
        };
        // The row is read from the leaf's own transcript: that is the state it
        // drew, so the field opens with the text under the pencil.
        let text = pane
            .read(cx)
            .transcript
            .rows
            .iter()
            .find(|m| m.id == id)
            .map(|m| m.content.clone());
        let Some(text) = text else {
            return;
        };
        let editor = self.new_inline_editor(text, cx);
        cx.subscribe(&editor, move |this, _editor, event, cx| {
            if let editor::EditorEvent::Sent(text) = event {
                this.pane_edit_confirm(session, text.clone(), cx);
            }
        })
        .detach();
        pane.update(cx, |pane, cx| {
            pane.edit = Some(chat_leaf::InlineEdit {
                target: chat_leaf::EditTarget {
                    id,
                    session,
                    sequence: Some(sequence),
                },
                editor,
            });
            cx.notify();
        });
        // The leaf owns the keyboard while its row is open: the field asks for
        // the caret itself on its next frame, so the pane's own composer is
        // deliberately not refocused here.
        self.pane_focus = Some(session);
        self.sync_composer_session(cx);
        logging::info(&format!(
            "pane edit: row {id} at sequence {sequence} in {session}, in place"
        ));
        cx.notify();
    }

    /// Open one of the reader's own live rows in a split leaf (#2925).
    ///
    /// The leaf draws the turn it is running, so the row it paints is not in
    /// its `rows` yet and the text travels with the click. Everything after the
    /// field opens is the stored path: the confirm stops the turn and sends the
    /// rewrite through the leaf, cutting the stored copy when there is one.
    pub(crate) fn pane_edit_begin_live(
        &mut self,
        session: Uuid,
        slot: transcript::LiveSlot,
        text: String,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.pane_states.get(&session).cloned() else {
            return;
        };
        let id = transcript::live_edit_id(slot);
        // The leaf's own turn and rows: the stored copy it may already hold is
        // the one this rewrite has to cut, not the window's.
        let sequence = {
            let pane = pane.read(cx);
            transcript::live_slot_sequence(&pane.live, &pane.transcript.rows, slot)
        };
        let editor = self.new_inline_editor(text, cx);
        cx.subscribe(&editor, move |this, _editor, event, cx| {
            if let editor::EditorEvent::Sent(text) = event {
                this.pane_edit_confirm(session, text.clone(), cx);
            }
        })
        .detach();
        pane.update(cx, |pane, cx| {
            pane.edit = Some(chat_leaf::InlineEdit {
                target: chat_leaf::EditTarget {
                    id,
                    session,
                    sequence,
                },
                editor,
            });
            cx.notify();
        });
        // The leaf owns the keyboard while its row is open, the same as a
        // stored row: the field asks for the caret on its next frame.
        self.pane_focus = Some(session);
        self.sync_composer_session(cx);
        logging::info(&format!(
            "pane edit: live row {slot:?} in {session}, in place"
        ));
        cx.notify();
    }

    /// Send the rewrite open in a split leaf (#2826).
    pub(crate) fn pane_edit_confirm(
        &mut self,
        session: Uuid,
        text: String,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.pane_states.get(&session).cloned() else {
            return;
        };
        let target = pane.update(cx, |pane, cx| {
            let target = pane.edit.take().map(|open| open.target);
            cx.notify();
            target
        });
        let Some(target) = target else {
            return;
        };
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        self.send_edited_in_pane(session, target, text, cx);
    }

    /// Close a split leaf's rewrite without sending it (#2826).
    pub(crate) fn pane_edit_cancel(&mut self, session: Uuid, cx: &mut Context<Self>) {
        let Some(pane) = self.pane_states.get(&session).cloned() else {
            return;
        };
        pane.update(cx, |pane, cx| {
            if pane.edit.take().is_some() {
                cx.notify();
            }
        });
        cx.notify();
    }

    /// Open one of the reader's rows on a paired crab for a rewrite (#3367).
    ///
    /// The chat's own field, opened in the row the pencil is on (#2826): the
    /// pane holds it, because the pane draws it, and the confirm runs the
    /// local edit's order on the crab.
    pub(crate) fn remote_edit_begin(&mut self, session: Uuid, id: Uuid, cx: &mut Context<Self>) {
        let Some(text) = self.remote_leaf(session).and_then(|t| {
            t.state
                .rows
                .iter()
                .find(|m| m.id == id)
                .map(|m| m.content.clone())
        }) else {
            return;
        };
        let editor = self.new_inline_editor(text, cx);
        cx.subscribe(&editor, move |this, _editor, event, cx| {
            if let editor::EditorEvent::Sent(text) = event {
                this.remote_edit_confirm(session, text.clone(), cx);
            }
        })
        .detach();
        if let Some(t) = self.remote_leaf_mut(session) {
            t.edit = Some(chat_leaf::InlineEdit {
                target: chat_leaf::EditTarget {
                    id,
                    session,
                    // The host's own sequence is the host's: the cut names
                    // the row by id, and the host reads its sequence there.
                    sequence: None,
                },
                editor,
            });
        }
        logging::info(&format!("remote edit: row {id} in {session}, in place"));
        cx.notify();
    }

    /// The open rewrite's field on a paired crab's row, with the two clicks
    /// that end it (#3367). An associated function, so the pane builder can
    /// mint it while it holds the pane's rows.
    pub(crate) fn remote_inline_edit(
        open: &chat_leaf::InlineEdit,
        session: Uuid,
        cx: &mut Context<Self>,
    ) -> transcript::InlineEditView {
        let confirm = cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
            cx.stop_propagation();
            let text = this
                .remote_leaf(session)
                .and_then(|t| t.edit.as_ref())
                .map(|open| open.editor.read(cx).draft().text);
            if let Some(text) = text {
                this.remote_edit_confirm(session, text, cx);
            }
        });
        let cancel = cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
            cx.stop_propagation();
            this.remote_edit_cancel(session, cx);
        });
        transcript::InlineEditView {
            id: open.target.id,
            editor: open.editor.clone(),
            confirm: Rc::new(confirm),
            cancel: Rc::new(cancel),
        }
    }

    /// Send the rewrite open on a paired crab's row (#3367), in the local
    /// edit's order (#2826): stop the turn the crab is running, cut every row
    /// after the edited one on the host, then send the new words as the next
    /// message through the remote composer's own send. The stop and the cut
    /// run in that order on one thread, so a row the stopped turn was still
    /// writing cannot land under the cut. An empty field sends nothing.
    pub(crate) fn remote_edit_confirm(
        &mut self,
        session: Uuid,
        text: String,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.remote_leaf_mut(session).and_then(|t| t.edit.take()) else {
            return;
        };
        let text = text.trim().to_string();
        if text.is_empty() {
            cx.notify();
            return;
        }
        // The rewrite goes out from this pane, so it takes the caret first.
        self.focus_remote_leaf(session, cx);
        let Some(crab) = self.remote_crab() else {
            return;
        };
        let running = self.remote_leaf(session).and_then(|t| t.following.clone());
        let id = open.target.id;
        cx.spawn(async move |this, cx| {
            let cut = crab
                .run("remote-edit", move |crab| async move {
                    if let Some(task) = running {
                        // A turn that already ended answers that it cannot
                        // be stopped, which is what a stop wants anyway.
                        let _ = crab.require_remote()?.stop_turn(&task).await;
                    }
                    crab.truncate_after(session, id).await
                })
                .await;
            this.update(cx, |this, cx| {
                match cut {
                    Ok(deleted) => {
                        logging::info(&format!(
                            "remote edit: the crab dropped {deleted} row(s) after {id} in {session}"
                        ));
                        this.reload_remote_tail(session, cx);
                        // The pane may have lost the caret while the host
                        // answered: the words go out only from this
                        // conversation, never into another one.
                        let live = this
                            .remote_transcript
                            .as_ref()
                            .is_some_and(|t| t.session_id == session);
                        if live {
                            this.send_remote_text(text, cx);
                        } else if let Some(t) = this.remote_leaf_mut(session) {
                            t.notice = Some(SharedString::from(
                                "the crab cut the conversation; send the rewrite from its pane",
                            ));
                        }
                    }
                    Err(e) => {
                        if let Some(t) = this.remote_leaf_mut(session) {
                            t.notice = Some(SharedString::from(
                                opencrabs::ui_core::crab_source::refusal_line("the edit", &e),
                            ));
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Close a paired crab's rewrite without sending it (#3367).
    pub(crate) fn remote_edit_cancel(&mut self, session: Uuid, cx: &mut Context<Self>) {
        if self
            .remote_leaf_mut(session)
            .is_some_and(|t| t.edit.take().is_some())
        {
            cx.notify();
        }
    }

    /// Whether the field of a rewrite open on a paired crab's row holds the
    /// caret (#3414), in the live pane or a parked one. The row's field is the
    /// chat's own (#2826), which keeps the keyboard until it is sent or
    /// closed; the crab's key gate asks this before it hands the caret to the
    /// composer under the row.
    pub(crate) fn remote_edit_focused(&self, window: &Window, cx: &App) -> bool {
        let parked = self
            .remote_split
            .iter()
            .flat_map(|split| split.parked.values().map(|leaf| &leaf.transcript));
        self.remote_transcript
            .iter()
            .chain(parked)
            .filter_map(|t| t.edit.as_ref())
            .any(|open| open.editor.read(cx).focus_handle.is_focused(window))
    }

    /// Copy the row the menu captured (#2613/#2925). Stored rows remain
    /// selection-aware; an unsaved live entry always wins over stale picks.
    pub(crate) fn msg_copy_row(&mut self, cx: &mut Context<Self>) {
        let id = self.msg_menu_row.as_ref().map(|m| m.id);
        let live = self.msg_menu_live;
        let texts: Vec<String> = if live || self.msg_select.is_empty() {
            self.msg_menu_row
                .iter()
                .map(|m| m.content.clone())
                .collect()
        } else {
            self.msg_picked_rows()
                .into_iter()
                .map(|m| m.content)
                .collect()
        };
        self.copy_texts(&texts, cx);
        self.msg_menu = None;
        self.msg_menu_row = None;
        self.msg_menu_leaf = None;
        self.msg_menu_live = false;
        // Only a persisted row has a copy icon to confirm the action (#2750).
        if !live && let Some(id) = id {
            self.mark_copied(id, cx);
        }
        cx.notify();
    }

    /// Put one row's stored markdown on the clipboard and light its icon
    /// (#2750). The content travels with the call because a split leaf's row
    /// is not in the window's transcript, so an id alone could not find it.
    pub(crate) fn msg_copy_markdown(&mut self, id: Uuid, content: String, cx: &mut Context<Self>) {
        self.copy_texts(&[content], cx);
        self.mark_copied(id, cx);
    }

    /// Show the check on one row's copy icon for a moment (#2750). The
    /// generation is what stops an older timer from clearing a newer mark, the
    /// same rule the message menu's expiry follows.
    fn mark_copied(&mut self, id: Uuid, cx: &mut Context<Self>) {
        self.copied_row = Some(id);
        self.copied_generation = self.copied_generation.wrapping_add(1);
        let generation = self.copied_generation;
        cx.notify();
        // A split leaf draws the check on its own row from this one mark
        // (#2750), and a cached pane (#2805) only redraws when it is told the
        // mark moved.
        self.notify_panes(cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPIED_ICON_TTL).await;
            let _ = this.update(cx, |this, cx| {
                if this.copied_generation == generation && this.copied_row.is_some() {
                    this.copied_row = None;
                    cx.notify();
                    this.notify_panes(cx);
                }
            });
        })
        .detach();
    }

    /// The row whose copy icon is showing a check (#2750). A split leaf reads
    /// this from the window, because the mark is one per copy, not one per
    /// pane.
    pub(crate) fn copied_row(&self) -> Option<Uuid> {
        self.copied_row
    }

    /// Join rows the way the drag selector joins them and put the result on the
    /// clipboard, so a copied selection and a copied drag read the same (#2613).
    pub(crate) fn copy_texts(&mut self, texts: &[String], cx: &mut Context<Self>) {
        if texts.is_empty() {
            return;
        }
        if let Some(text) = opencrabs::ui_core::copy_select::copied_text(texts, 0, texts.len() - 1)
        {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// The selection bar's Copy (#2613): every picked row, transcript order.
    pub(crate) fn msg_copy_picks(&mut self, cx: &mut Context<Self>) {
        let texts: Vec<String> = self
            .msg_picked_rows()
            .into_iter()
            .map(|m| m.content)
            .collect();
        self.copy_texts(&texts, cx);
    }

    /// The items a row's menu shows (#2613), resolved once per frame. Stored
    /// rows keep every working action. Exact live entries expose Copy, Reply
    /// and Forward only: React and Select need a persisted row id (#2925).
    pub(crate) fn msg_menu_items(
        &self,
        cx: &mut Context<Self>,
    ) -> Vec<(String, transcript::ClickHandler)> {
        let Some(row) = self.msg_menu_row.clone() else {
            return Vec::new();
        };
        let id = row.id;
        let mut items: Vec<(String, transcript::ClickHandler)> = Vec::new();
        let copy = cx.listener(move |this, _ev, _window, cx| {
            cx.stop_propagation();
            this.msg_copy_row(cx);
        });
        items.push((
            MessageAction::CopyMarkdown.label().to_string(),
            Rc::new(copy),
        ));
        if !self.msg_menu_live {
            // React opens the pack where the stored row's menu opened (#2825).
            let react = cx.listener(move |this, _ev, _window, cx| {
                cx.stop_propagation();
                this.msg_react_open(id, cx);
            });
            items.push((MessageAction::React.label().to_string(), Rc::new(react)));
        }
        let reply = cx.listener(move |this, _ev, _window, cx| {
            cx.stop_propagation();
            this.msg_reply_row(cx);
        });
        items.push((MessageAction::Reply.label().to_string(), Rc::new(reply)));
        // Forward needs somewhere to go: with no other session on any crab
        // the item would open an empty picker, so it is left out instead. A
        // paired crab's row is offered the same crabs a local row is (#3412,
        // #3413): the picker lists every crab's rail, so one test holds.
        let remote_row = self
            .msg_menu_leaf
            .is_some_and(|session| self.remote_leaf(session).is_some());
        if !self.forward_destinations_from(row.session_id).is_empty() {
            let forward = cx.listener(move |this, _ev, _window, cx| {
                cx.stop_propagation();
                this.msg_forward_row(cx);
            });
            items.push((MessageAction::Forward.label().to_string(), Rc::new(forward)));
        }
        // Select needs a stored row in a transcript the mode can count: the
        // window's chat, or a paired crab's pane, whose rows are the host's
        // (#3412). Local split rows and unsaved live entries cannot be counted
        // by that mode (#2827/#2925).
        if !self.msg_menu_live && (self.msg_menu_leaf.is_none() || remote_row) {
            let leaf = self.msg_menu_leaf;
            let select = cx.listener(move |this, _ev, _window, cx| {
                cx.stop_propagation();
                this.msg_select_row(id, leaf, cx);
            });
            items.push((MessageAction::Select.label().to_string(), Rc::new(select)));
        }
        items
    }

    /// Toggle one row in select mode (#2613). A shift-click extends from the
    /// anchor instead, the same gesture the transcript's text selection uses
    /// for a run of rows.
    pub(crate) fn msg_toggle(&mut self, id: Uuid, shift: bool, cx: &mut Context<Self>) {
        if !self.msg_select.is_active() {
            self.msg_select.begin();
        }
        let order: Vec<Uuid> = self.msg_select_state().message_ids();
        if shift {
            self.msg_select.extend(&order, &id);
        } else {
            self.msg_select.toggle(id);
        }
        self.msg_menu = None;
        cx.notify();
    }

    /// "Select" from a row's menu: enter select mode with that row picked, so
    /// a run of rows starts at the one the user pointed at. `leaf` is the
    /// surface the row was pressed on: `None` for the window's chat, or the
    /// paired crab's pane, whose rows the mode then counts (#3412).
    pub(crate) fn msg_select_row(&mut self, id: Uuid, leaf: Option<Uuid>, cx: &mut Context<Self>) {
        self.msg_select_leaf = leaf.filter(|session| self.remote_leaf(*session).is_some());
        self.msg_select.begin();
        self.msg_select.toggle(id);
        self.msg_menu = None;
        cx.notify();
    }

    /// Leave select mode and drop the picks (#2613).
    pub(crate) fn msg_select_cancel(&mut self, cx: &mut Context<Self>) {
        self.msg_select.cancel();
        self.msg_menu = None;
        cx.notify();
    }

    /// Answer `rows` from the composer (#2827). The bar quotes the picks and a
    /// row's menu quotes the one message it was opened on; both land here so
    /// the chip, the caret and the log line cannot drift apart.
    ///
    /// The quote rides as a chip above the field, the way Telegram draws a
    /// reply: a teal bar, "Reply to" and the author, one line of the message
    /// and a cross that drops it. The field is left alone, so whatever was
    /// already typed is still there and only the reply itself needs writing.
    /// On send the quote goes out ahead of the message, which keeps the model
    /// reading the same words the reader saw quoted.
    fn reply_rows(&mut self, rows: Vec<Message>, leaf: Option<Uuid>, cx: &mut Context<Self>) {
        if rows.is_empty() {
            return;
        }
        let quote = transcript::quote_prefix(&rows);
        let (author, preview) = reply_label(&rows);
        let editor = self.composer_for(leaf, cx);
        editor.update(cx, |editor, cx| {
            editor.attach_reply(author, preview, quote, cx);
        });
        self.msg_menu = None;
        self.msg_menu_row = None;
        self.msg_menu_leaf = None;
        self.msg_menu_live = false;
        // The caret goes to the field the reply will be sent from: the user
        // asked to reply, so the next keystroke is the reply. In a split leaf
        // that is the leaf's own composer, never the window's; on a paired
        // crab it is the pane the row is in (#3367).
        if let Some(session) = leaf {
            if self.remote_leaf(session).is_some() {
                self.focus_remote_leaf(session, cx);
            } else {
                self.pane_focus = Some(session);
                self.sync_composer_session(cx);
            }
        }
        self.refocus_screen();
        logging::info(&format!("reply quoting {} row(s)", rows.len()));
        cx.notify();
    }

    /// The composer a reply chip belongs on: the pressed row's own surface
    /// (#2827). A row in a split leaf is answered from that leaf's field, and
    /// a row in the window's chat from the window's.
    fn composer_for(&self, leaf: Option<Uuid>, cx: &Context<Self>) -> Entity<editor::Editor> {
        // A paired crab's row is answered from the field that sends to that
        // crab (#3367): the quote rides the remote composer's own send.
        if let Some(session) = leaf
            && self.remote_leaf(session).is_some()
        {
            return self.remote_field_of(Some(session));
        }
        leaf.and_then(|session| {
            self.pane_states
                .get(&session)
                .map(|pane| pane.read(cx).editor.clone())
        })
        .unwrap_or_else(|| self.composer.editor.clone())
    }

    /// Quote the picked rows into the composer (#2827): the selection bar's
    /// Reply, which spends the picks once they are quoted.
    pub(crate) fn msg_reply_begin(&mut self, cx: &mut Context<Self>) {
        let rows = self.msg_picked_rows();
        if rows.is_empty() {
            return;
        }
        // The picks' own surface answers them: a paired crab's pane quotes
        // into that pane's field (#3412), the chat into the chat's.
        let leaf = self.msg_select_leaf;
        self.msg_select.cancel();
        self.reply_rows(rows, leaf, cx);
    }

    /// Answer the row the menu was opened on (#2827), whichever role it has.
    /// Select mode is left alone here, because this press came from the menu
    /// and not from a pick the bar is counting.
    pub(crate) fn msg_reply_row(&mut self, cx: &mut Context<Self>) {
        let leaf = self.msg_menu_leaf;
        let rows: Vec<Message> = self.msg_menu_row.iter().cloned().collect();
        self.reply_rows(rows, leaf, cx);
    }

    /// The rows the current picks stand for, in transcript order (#2608).
    /// Order matters: the destination reads them the way the source showed
    /// them, not the order they happened to be clicked.
    pub(crate) fn msg_picked_rows(&self) -> Vec<Message> {
        let state = self.msg_select_state();
        let order: Vec<Uuid> = state.message_ids();
        self.msg_select
            .picked_in_order(&order)
            .into_iter()
            .filter_map(|id| state.rows.iter().find(|m| m.id == id).cloned())
            .collect()
    }

    /// The transcript select mode counts in: the window's chat, or the paired
    /// crab's pane the mode was started on (#3412), whose rows are the host's.
    pub(crate) fn msg_select_state(&self) -> &transcript::TranscriptState {
        self.msg_select_leaf
            .and_then(|session| self.remote_leaf(session))
            .map_or(&self.chat_state.transcript, |t| &t.state)
    }

    /// "Forward" on the row the menu was opened on: pick it and go straight
    /// to the destination picker, so one message does not need select mode
    /// first (#2613). Offered on every row, the reader's included (#2827).
    pub(crate) fn msg_forward_row(&mut self, cx: &mut Context<Self>) {
        // A single-row forward never enters select mode: there is nothing to
        // count, so the bar would be a step with one option.
        let rows: Vec<Message> = self.msg_menu_row.iter().cloned().collect();
        let leaf = self.msg_menu_leaf;
        self.msg_menu = None;
        self.msg_menu_row = None;
        self.msg_menu_leaf = None;
        self.msg_menu_live = false;
        self.forward_open(rows, leaf, cx);
    }

    /// Forward the picks: open the destination picker, or say why it cannot
    /// open (#2608).
    pub(crate) fn msg_forward_begin(&mut self, cx: &mut Context<Self>) {
        let rows = self.msg_picked_rows();
        // A paired crab's picks open the picker in that crab's pane (#3412).
        let leaf = self.msg_select_leaf;
        self.forward_open(rows, leaf, cx);
    }

    /// Hand the rows to the picker. The source leaf's composer is swapped for
    /// it, so the destination is chosen beside the message being forwarded.
    pub(crate) fn forward_open(
        &mut self,
        rows: Vec<Message>,
        leaf: Option<Uuid>,
        cx: &mut Context<Self>,
    ) {
        if rows.is_empty() {
            return;
        }
        self.forward_pick = Some(rows);
        self.forward_leaf = leaf;
        self.forward_query.clear();
        // The paired crabs' groups fill as their lists land (#3413).
        self.forward_fetch_groups(cx);
        self.forward_cursor = self.forward_destinations().first().map(|(id, _)| *id);
        self.msg_menu = None;
        if let Some(session) = leaf {
            // A paired crab's pane takes the caret the way a split leaf
            // does (#3412), so the picker draws where its field stands.
            if self.remote_leaf(session).is_some() {
                self.focus_remote_leaf(session, cx);
            } else {
                self.pane_focus = Some(session);
                self.sync_composer_session(cx);
            }
            self.refocus_screen();
        }
        cx.notify();
    }

    /// Back out of the picker, keeping the picks: the user who opened it by
    /// mistake lands back in select mode with the same rows still chosen.
    pub(crate) fn forward_cancel(&mut self, cx: &mut Context<Self>) {
        self.forward_pick = None;
        self.forward_leaf = None;
        self.forward_query.clear();
        self.forward_cursor = None;
        cx.notify();
    }

    /// Walk the destination list (#2608), wrapping nowhere: the ends clamp,
    /// like the rail's cursor.
    pub(crate) fn forward_step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let targets: Vec<Uuid> = self
            .forward_destinations()
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        if targets.is_empty() {
            self.forward_cursor = None;
            cx.notify();
            return;
        }
        let at = self
            .forward_cursor
            .and_then(|id| targets.iter().position(|t| *t == id));
        let next = match (at, delta.signum()) {
            (Some(ix), 1) => (ix + 1).min(targets.len() - 1),
            (Some(ix), -1) => ix.saturating_sub(1),
            (None, 1) => 0,
            _ => targets.len() - 1,
        };
        self.forward_cursor = Some(targets[next]);
        cx.notify();
    }

    /// Stage the rows in the destination's composer (#2924): a click on a row,
    /// or Enter on the picker's cursor.
    pub(crate) fn forward_commit(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self
            .forward_cursor
            .or_else(|| self.forward_destinations().first().map(|(id, _)| *id))
        else {
            return;
        };
        self.forward_into(target, cx);
    }

    /// Open `target` and quote the picked rows in its composer (#2924).
    /// Forwarding is a draft, not a database write: the user reviews the quote,
    /// adds any message they want, and explicitly sends it from that session.
    pub(crate) fn forward_into(&mut self, target: Uuid, cx: &mut Context<Self>) {
        let Some(rows) = self.forward_pick.clone() else {
            return;
        };
        let Some(source) = self.forward_source() else {
            return;
        };
        if target == source {
            return;
        }
        // The crab the destination lives on (#3413): a session no group lists
        // is not a destination, so a stale pick forwards nowhere.
        let Some(host) = forward_host_of(&self.forward_groups_from(source), target) else {
            return;
        };
        // A session on another crab: the window takes that crab first, the
        // move a pick on that crab's rail card makes (#3411). The switch ends
        // the source crab's picker; its rows were taken above. A switch the
        // window refused (the pairing went away) forwards nowhere.
        self.crab_switch(host.as_deref(), cx);
        if self.crab.host_id() != host.as_deref() {
            return;
        }
        // A paired crab's session (#3412, #3413): the destination opens on the
        // host through the panel's own door, and the quote is staged in the
        // field that sends there. Nothing is written here or on the host until
        // the user sends it, like a local forward.
        if host.is_some() {
            self.forward_into_remote(target, rows, cx);
            return;
        }

        let in_chat = self.chat_session == Some(target);
        let already_open = in_chat
            || self
                .panes
                .as_ref()
                .is_some_and(|tree| tree.contains(target));
        if already_open {
            if in_chat {
                self.pane_focus = None;
            } else {
                // Focusing an existing destination must not rebuild its view or
                // discard its composer. Only a parked leaf needs restoring.
                if !self.pane_states.contains_key(&target) {
                    self.open_pane_state(target, cx);
                }
                self.pane_focus = Some(target);
            }
            self.screen = Screen::Chat;
            self.rail_focused = false;
            self.mark_rail_seen(target);
            self.sync_composer_session(cx);
            self.request_composer_caret(cx);
            self.refocus_screen();
            self.persist_layout();
        } else if !self.open_picked_in_focused_pane(target, true, cx) {
            return;
        }

        let leaf = (self.chat_session != Some(target)).then_some(target);
        self.forward_pick = None;
        self.forward_leaf = None;
        self.forward_query.clear();
        self.forward_cursor = None;
        self.msg_select.cancel();
        self.msg_menu = None;
        self.reply_rows(rows, leaf, cx);
        logging::info(&format!("forward staged for review in {target}"));
    }

    /// The paired crab's half of `forward_into` (#3412). The target is one of
    /// the held crab's sessions, taken first when the rows came from another
    /// crab (#3413): a pane that already holds it takes the caret, any
    /// other opens in the live pane through `open_remote_session_by_id`, the
    /// door a rail pick walks. The quote then rides `reply_rows`, the local
    /// forward's own staging, into the field that sends to the crab.
    fn forward_into_remote(&mut self, target: Uuid, rows: Vec<Message>, cx: &mut Context<Self>) {
        let live = self
            .remote_transcript
            .as_ref()
            .is_some_and(|t| t.session_id == target);
        if !live {
            self.open_remote_session_by_id(target, cx);
        }
        // The open is refused while the crab is unreachable: the picks stay
        // with the picker rather than land in a field that sends elsewhere.
        if self.remote_leaf(target).is_none() {
            return;
        }
        self.forward_pick = None;
        self.forward_leaf = None;
        self.forward_query.clear();
        self.forward_cursor = None;
        self.msg_select.cancel();
        self.msg_menu = None;
        self.reply_rows(rows, Some(target), cx);
        logging::info(&format!("forward staged for review in remote {target}"));
    }

    /// Refetch the turn's session transcript from the DB, and drop the live
    /// turn only once the persisted rows are actually there.
    ///
    /// Clearing first was the bug behind an "empty session after the turn":
    /// the live copy vanished, the reload had not landed yet (or the rows
    /// were not written yet), and the pane showed nothing at all. The live
    /// turn is the only thing keeping a silent or slow turn visible, so it
    /// stays until the fetch returns a transcript that includes it.
    pub(crate) fn reload_transcript(&mut self, sid: Uuid, cx: &mut Context<Self>) {
        let db_path = self.db_path.clone();
        // The turn that just finished should add at least one row to the
        // session. A reload that comes back short is a write that has not
        // landed yet. The count is the session's own row total, so a
        // conversation past the display window settles like any other (#2705).
        let expect = self.turn.settle.expect;
        // The budget starts at the first read that found the rows short, not
        // when the question was sent: it measures the write, which only exists
        // once the turn has ended. `Settle::short` reads it from the settle
        // itself and keeps it armed across the retries (#3579).
        self.turn
            .settle
            .deadline
            .get_or_insert_with(|| std::time::Instant::now() + SETTLE_BUDGET);
        cx.spawn(async move |this, cx| {
            let result = transcript::load_recent(db_path, sid).await;
            this.update(cx, |this, cx| {
                if this.chat_state.session() != Some(sid) {
                    return;
                }
                match result {
                    Ok(loaded) => {
                        // A read that worked is the end of the last failure
                        // (#2981). Nothing else cleared this, so one transient
                        // error stayed on the transcript for the rest of the
                        // session, and the frame it drew was that one line in
                        // place of the whole conversation.
                        this.chat_state.transcript.error = None;
                        let (hidden, mut turns) = transcript::turns_with_origins(
                            &loaded.rows,
                            loaded.total,
                            &this.metrics.by_anchor,
                            &loaded.origins,
                        );
                        let landed = settle_landed(expect, loaded.total);
                        // Taken before `rows` is moved out below: every retry
                        // log names the row total it was comparing against.
                        let total = loaded.total;
                        // #2981: a chat that paints as an empty surface has no
                        // line of its own in this log, so an occurrence cannot
                        // be told apart from a read that came back with
                        // nothing. One line per reload names the counts the
                        // frame was drawn from: rows in the session, turns the
                        // rows produced, and how many the window folded away.
                        logging::info(&format!(
                            "transcript reload: rows {total} turns {} hidden {hidden} landed {landed}",
                            turns.len(),
                        ));
                        this.chat_state.transcript.hidden = hidden;
                        // #3334: a stop-flush's kept exchange either lands here
                        // (the rows hold it, the stopgap retires) or stays, and
                        // the rows' own partial copy steps aside so the question
                        // cannot draw twice.
                        transcript::apply_pending_stopped(
                            &mut turns,
                            &mut this.chat_state.transcript.pending_stopped,
                            Some(sid),
                            &loaded.rows,
                        );
                        this.chat_state.transcript.turns = turns;
                        // The rows now carry the question the card opened the
                        // turn with, so this exchange has been identified
                        // against the DB once. Record it, because the
                        // persisted turn is skipped while the card draws it:
                        // dropping the card's own question here would leave
                        // the prompt on neither side of the seam (#2705).
                        let question_landed = this
                            .chat_state.transcript
                            .turns
                            .last()
                            .is_some_and(|turn| transcript::newest_live_turn_matches(turn, &this.turn.live));
                        if question_landed {
                            this.turn.live.landed = true;
                        }
                        // A turn that is still running owns the live card.
                        // Reading the conversation under it (a boot resume, or
                        // opening a session mid-turn) must not wipe the card
                        // the work is painting into (#2627).
                        let in_flight = this.turn.busy;
                        // The ordered ids the selection resolves its ranges and
                        // its copy order against, which the visible turns alone
                        // cannot answer once they are folded (#2613).
                        this.chat_state.transcript.rows = loaded.rows;
                        this.chat_state.transcript.reactions = loaded.reactions;
                        if landed {
                            // The rows are in: the newest turn is the one
                            // that just answered, so it can claim the metrics
                            // recorded at `Done` (#2324).
                            if !in_flight {
                                this.attach_pending_metrics(sid);
                                this.turn.live.clear();
                            }
                            this.turn.settle.expect = None;
                            this.turn.settle.retries = 0;
                            this.turn.settle.deadline = None;
                            this.turn.settle.rechecks = 0;
                        } else {
                            // Short of the count. Which way it goes is
                            // `Settle::short`'s to say (#3579): the branches
                            // used to live here, and the retry one counted
                            // its reads in a `u8` that overflowed.
                            match this.turn.settle.short(std::time::Instant::now(), in_flight) {
                                chat_leaf::Short::Dropped => {}
                                chat_leaf::Short::Retry => {
                                    // The row is still in flight: retry a
                                    // tick from now, and the live turn keeps
                                    // the answer on screen meanwhile. The row
                                    // total travels with the attempt so the
                                    // next incident is diagnosable from the
                                    // log alone. `short` has already counted
                                    // this read, so the number it stored is
                                    // the number printed.
                                    logging::info(&format!(
                                        "transcript short of the finished turn, retry {} (rows {total}, want {})",
                                        this.turn.settle.retries,
                                        expect.map_or("?".to_string(), |n| n.to_string()),
                                    ));
                                    this.reread_transcript(sid, cx);
                                }
                                chat_leaf::Short::Recheck => {
                                    // The budget ran out, but the payload is
                                    // usually written by now and only this
                                    // read missed it. One more look after a
                                    // pause turns a permanently pinned live
                                    // card into a bounded delay (the
                                    // 2026-11-08 incident sat there until the
                                    // session was reopened). `short` has
                                    // cleared the deadline, so the recheck's
                                    // read arms a fresh one, exactly as the
                                    // old branch did.
                                    logging::info(&format!(
                                        "transcript short after {SETTLE_BUDGET:?}; recheck {} (rows {total}, want {})",
                                        this.turn.settle.rechecks,
                                        expect.map_or("?".to_string(), |n| n.to_string()),
                                    ));
                                    let view = cx.entity().downgrade();
                                    cx.spawn(async move |_, cx| {
                                        cx.background_executor().timer(SETTLE_RECHECK).await;
                                        view.update(cx, |this, cx| {
                                            if this.chat_state.session() == Some(sid) {
                                                this.reload_transcript(sid, cx);
                                            }
                                        })
                                        .ok();
                                    })
                                    .detach();
                                }
                                chat_leaf::Short::Keep => {
                                    // Bounded: the live turn keeps the answer,
                                    // so the pane is never empty even if the
                                    // write never lands.
                                    logging::info(&format!(
                                        "transcript never caught up; keeping the live turn (rows {total}, want {})",
                                        expect.map_or("?".to_string(), |n| n.to_string()),
                                    ));
                                }
                            }
                        }
                    }
                    Err(e) => this.chat_state.transcript.error = Some(e.into()),
                }
                // The turn has landed: follow it only if the reader is still
                // at the bottom, the terminal's own rule (#2685, #2698).
                this.follow_chat();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Read a finished turn's rows again one tick from now (#3579).
    ///
    /// The retry used to be a plain `reload_transcript` from inside the last
    /// read's own update, so the ledger was re-read the instant the previous
    /// read returned: no pause, around six milliseconds a read, and a stuck
    /// turn burned through its whole budget in SQLite calls. One tick between
    /// reads makes the budget the bound it was meant to be. The tick is
    /// skipped only when the read finds the rows, and that is the common
    /// case, so a write that lands on the first read settles in the same
    /// frame it always did.
    ///
    /// The chain stops on its own when the read lands, the budget runs out or
    /// the window has moved to another session: the next read runs the same
    /// gate and finds nothing left to wait for.
    fn reread_transcript(&mut self, sid: Uuid, cx: &mut Context<Self>) {
        let view = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            cx.background_executor().timer(SETTLE_TICK).await;
            view.update(cx, |this, cx| {
                if this.chat_state.session() == Some(sid) && this.turn.settle.expect.is_some() {
                    this.reload_transcript(sid, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Key the just-settled turn's metrics by the anchor its persisted rows
    /// produced, now that they exist. Only called once a reload proves the
    /// turn landed, so the newest turn on screen IS the one that answered;
    /// the map is what carries the numbers onto a later reload of the same
    /// conversation.
    pub(crate) fn attach_pending_metrics(&mut self, sid: Uuid) {
        let Some(metrics) = self.metrics.pending.remove(&sid) else {
            return;
        };
        let Some(turn) = self.chat_state.transcript.turns.last_mut() else {
            return;
        };
        turn.metrics = Some(metrics);
        // The persisted row can carry no ledger at all, and the card must not
        // claim the turn did nothing (#2632).
        turn.summary.tool_calls = turn.summary.tool_calls.max(metrics.tool_calls);
        let anchor = turn.anchor.clone();
        self.metrics.by_anchor.insert(anchor, metrics);
        // The card settles folded, like every other turn (#2951). The count
        // above is what keeps #2632 honest: a row that lost its ledger still
        // reports the calls the user watched, and the chevron opens the rows.
        // Opening them here moved the reader on every completion and buried
        // the answer under the ledger, without the reader asking for it.
    }

    /// Give a freshly loaded pane the numbers its turn recorded at settle: the
    /// last turn of those rows is the one that just answered, and the anchor it
    /// landed under is what keeps the numbers on a later reload (#2632).
    pub(crate) fn claim_pane_metrics(
        &mut self,
        session: Uuid,
        mut turns: Vec<transcript::Turn>,
    ) -> Vec<transcript::Turn> {
        let Some(metrics) = self.metrics.pending.remove(&session) else {
            return turns;
        };
        if let Some(turn) = turns.last_mut() {
            turn.metrics = Some(metrics);
            turn.summary.tool_calls = turn.summary.tool_calls.max(metrics.tool_calls);
            self.metrics.by_anchor.insert(turn.anchor.clone(), metrics);
        }
        turns
    }
}

/// The chip's "Reply to {author}" and its one-line preview (#2827).
///
/// One row names its author the way the transcript does; a run of rows says
/// how many there are, because quoting three messages under one author's name
/// would misread who said the rest.
fn reply_label(rows: &[Message]) -> (String, String) {
    let Some(row) = rows.first() else {
        return (String::new(), String::new());
    };
    let author = if row.role == "user" { "You" } else { "Crab" }.to_string();
    if rows.len() > 1 {
        return (author, format!("{} messages", rows.len()));
    }
    let preview = transcript::reply_preview(row);
    (author, preview)
}

/// How many destinations the forward picker lists at once (#2608). The rail
/// can hold hundreds of sessions; the picker is a bar, not a list, so it shows
/// the head of the match and the query narrows from there.
pub(crate) const FORWARD_PICKER_ROWS: usize = 6;

/// One crab's group in the forward picker (#3413): this machine's sessions,
/// or one paired crab's.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ForwardGroup {
    /// `None` is this machine; `Some(host_id)` a paired crab, the key a pick
    /// routes on, like `RailRow::host` (#3411).
    pub(crate) host: Option<String>,
    /// The crab's name, as its rail card says it.
    pub(crate) label: SharedString,
    /// Why the crab offers no rows right now (down, refused, still answering).
    /// `Some` draws the group greyed, with no rows to pick.
    pub(crate) notice: Option<SharedString>,
    /// The sessions it offers, in its rail's order.
    pub(crate) rows: Vec<(Uuid, String)>,
}

/// A crab's rail rows as forward destinations (#3412): every card the crab
/// has not closed and the topic chips it carries, in the rail's order. The
/// held crab's rows, a paired crab's card and this machine's still all read
/// through here (#3413).
pub(crate) fn forward_rail_targets(rows: Vec<rail_view::RailRow>) -> Vec<(Uuid, String)> {
    rows.into_iter()
        .filter(|row| !row.flags.closed)
        .flat_map(|row| {
            let card = (
                row.card.id,
                rail::rail_title(row.card.title.as_deref(), None),
            );
            let kids: Vec<(Uuid, String)> = row
                .chips
                .iter()
                .flat_map(|chips| chips.kids.iter())
                .map(|kid| (kid.id, kid.title.to_string()))
                .collect();
            std::iter::once(card).chain(kids)
        })
        .collect()
}

/// One paired crab's group (#3413), or `None` when the pairing may not send:
/// the quote is staged in a field that sends there, so a read-only crab is
/// not a destination at all.
///
/// A crab the probe found down, or whose list was refused, is "offline"; one
/// not answered yet is on its way. Either keeps its group with that notice
/// and no rows, and `rows` (the rail card's own builder) only runs over a
/// list the crab answered.
pub(crate) fn paired_forward_group(
    host: String,
    label: SharedString,
    may_send: bool,
    down: bool,
    state: Option<dashboard_instances::RemoteState>,
    rows: impl FnOnce(
        &[opencrabs::db::models::Session],
        &HashMap<Uuid, Uuid>,
    ) -> Vec<rail_view::RailRow>,
) -> Option<ForwardGroup> {
    if !may_send {
        return None;
    }
    let (notice, rows) = match state {
        _ if down => (Some("offline"), Vec::new()),
        Some(dashboard_instances::RemoteState::Ready(sessions, parents)) => (
            None,
            forward_rail_targets(rows(sessions.as_slice(), &parents)),
        ),
        Some(dashboard_instances::RemoteState::Failed(_)) => (Some("offline"), Vec::new()),
        _ => (Some("talking to the crab…"), Vec::new()),
    };
    Some(ForwardGroup {
        host: Some(host),
        label,
        notice: notice.map(SharedString::from),
        rows,
    })
}

/// Narrow every group to the rows the query names, by title or id prefix
/// (#2608), across all crabs at once (#3413), and cut each to the head the
/// picker draws, `FORWARD_PICKER_ROWS`. Every group stays, in order, so a
/// crab with no match still shows where it stands.
///
/// The cut is here, once, rather than in the painter: the picker draws these
/// rows and the cursor walks them (`forward_destinations`), so the arrows,
/// Enter and the first pick can only land on a row that is on screen, on
/// this machine's group and a paired crab's alike.
pub(crate) fn forward_narrow(groups: Vec<ForwardGroup>, query: &str) -> Vec<ForwardGroup> {
    let query = query.trim().to_lowercase();
    groups
        .into_iter()
        .map(|mut group| {
            if !query.is_empty() {
                group.rows.retain(|(id, label)| {
                    label.to_lowercase().contains(&query) || id.to_string().starts_with(&query)
                });
            }
            group.rows.truncate(FORWARD_PICKER_ROWS);
            group
        })
        .collect()
}

/// The groups' rows as one list, in the picker's order (#3413): what the
/// cursor walks and Enter takes.
pub(crate) fn forward_flat(groups: &[ForwardGroup]) -> Vec<(Uuid, String)> {
    groups
        .iter()
        .flat_map(|group| group.rows.iter().cloned())
        .collect()
}

/// The crab a destination lives on (#3413): `Some(None)` this machine,
/// `Some(Some(host_id))` a paired crab, `None` a session no group offers.
pub(crate) fn forward_host_of(groups: &[ForwardGroup], target: Uuid) -> Option<Option<String>> {
    groups
        .iter()
        .find(|group| group.rows.iter().any(|(id, _)| *id == target))
        .map(|group| group.host.clone())
}

/// A message actions menu never stays parked over history (#2862).
pub(crate) const MSG_MENU_TTL: std::time::Duration = std::time::Duration::from_secs(5);

/// How long a row's copy icon shows a check before it goes back to the copy
/// mark (#2750). Short enough to be a receipt, long enough to be seen.
pub(crate) const COPIED_ICON_TTL: std::time::Duration = std::time::Duration::from_millis(1200);

/// Only the timer belonging to the menu still on screen may close it.
pub(crate) fn msg_menu_expiry_due(
    open: bool,
    current_generation: u64,
    timer_generation: u64,
) -> bool {
    open && current_generation == timer_generation
}
