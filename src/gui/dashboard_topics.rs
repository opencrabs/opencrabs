//! Topics: the strip above a pane, drafts, group topics, the state a row
//! reads and the icon image it wears.
//!
//! Part of the dashboard split (#2822): the same inherent impl, moved out of
//! `main.rs` so a rail change and an onboarding change stop sharing a file.

use super::*;
use crate::dashboard_instances::RemoteState;
use opencrabs::ui_core::crab_source::CrabSource;

/// The click a chat menu row runs when its verb is allowed.
type MenuRun = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// The sentence a paired crab's image pick reports instead of copying a file
/// into this machine's store (#3333). A built-in icon travels to the host over
/// `session/icon` (#3376); a picture would name a file only this machine has.
const ICON_READ_ONLY_REMOTE: &str =
    "a paired crab reads pictures from its own store; pick one of the built-in icons";

/// Where a topic strip is drawn, which decides whose family it reads and
/// where a tab's click lands (#3408).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TopicSurface {
    /// The unsplit window's chat.
    Window,
    /// One leaf of a local split (#2686): the session that leaf draws.
    Pane(Uuid),
    /// A paired crab's panel: the host session it draws, and the parked pane
    /// of a remote split it is drawn in, `None` for the live slot (#3402).
    Remote { session: Uuid, leaf: Option<Uuid> },
}

/// What a topic strip reads before it draws (#3408).
pub(crate) struct TopicFamilyRead {
    /// The session on screen, whose tab is marked.
    pub(crate) open: Uuid,
    pub(crate) family: topic_bar::Family,
    /// The label each topic's tab prints, before the two-word cut (#2477).
    pub(crate) names: HashMap<Uuid, String>,
    /// A paired crab's sessions with work in flight, from its own roster.
    /// `None` on this machine, where the leaf drawing a topic knows.
    pub(crate) running: Option<HashMap<Uuid, SharedString>>,
}

/// The name prompt's submit (#3380): whether a create or rename is in flight,
/// and the refusal the last one came back with.
///
/// The refusal used to reach only the live notices, behind the prompt, and
/// nothing held a second Enter, so a refused create looked dead while each
/// press wrote another row on the host. The prompt now takes one submit at a
/// time and paints the refusal under its own field.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct TopicSubmit {
    pub(crate) pending: bool,
    pub(crate) error: Option<String>,
}

impl TopicSubmit {
    /// Claim the submit. `false` while one is already in flight: that Enter
    /// writes nothing.
    pub(crate) fn begin(&mut self) -> bool {
        if self.pending {
            return false;
        }
        self.pending = true;
        self.error = None;
        true
    }

    /// The submit came back refused: say why and free the next Enter.
    pub(crate) fn fail(&mut self, error: String) {
        self.pending = false;
        self.error = Some(error);
    }

    /// The human edited the name, so the old refusal no longer describes it.
    /// A create in flight stays in flight.
    pub(crate) fn edited(&mut self) {
        self.error = None;
    }

    /// The prompt opened, closed or finished.
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }
}

impl Dashboard {
    /// The chat's menu (#2480): what can be done to the conversation it
    /// belongs to. It opens from a right press on the conversation or on a
    /// topic tab; the header button that used to open it went with the title
    /// row (#2596).
    ///
    /// The card floats over the chat as a layer. The old menu was a column of
    /// rows laid *inside* the topic strip, so opening it grew the strip and
    /// pushed the conversation down; the owner read that as a bare element
    /// appearing, not a menu (#2480).
    ///
    /// A right press on a topic tab opens this same card for that tab's
    /// session, so the actions follow the row that asked for them.
    pub(crate) fn chat_menu(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let target = self.topic_menu?;
        let is_topic = self.sessions.parents.contains_key(&target);
        // A paired crab's strip opens this same card (#3408), and every verb
        // runs on the crab on screen: View info and Close topic too, over the
        // host's `session/topic-info` and `session/close` (#3410). A host
        // write this pairing lacks the scope for is drawn disabled with its
        // reason, never run on the local crab under the host's id.
        let remote = self.instance_remote_open();
        let manage = self.remote_may_manage();
        let mut items: Vec<Stateful<Div>> = Vec::new();
        let mut push = |kind: sessions::ChatMenuKind, label: &'static str, run: MenuRun| {
            match sessions::chat_menu_refusal(kind, remote, manage) {
                Some(reason) => items.push(menu::menu_item_refused(label, reason)),
                None => items.push(sessions::menu_item(label).on_click(run)),
            }
        };
        if self.topic_draft_parent().is_some() {
            let new_topic = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
                this.start_topic_draft(cx);
            });
            push(
                sessions::ChatMenuKind::NewTopic,
                "New topic",
                Box::new(new_topic),
            );
        }
        let (view_label, edit_label, delete_label) = if is_topic {
            ("View topic info", "Edit topic", "Delete topic")
        } else {
            ("View info", "Rename", "Delete conversation")
        };
        let view = cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
            this.topic_menu = None;
            this.open_topic_info(target, cx);
        });
        push(sessions::ChatMenuKind::ViewInfo, view_label, Box::new(view));
        let edit = cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
            this.topic_menu = None;
            this.start_rename(target, cx);
        });
        push(sessions::ChatMenuKind::Edit, edit_label, Box::new(edit));
        if is_topic {
            let close_label = if self.sessions.is_closed(target) {
                "Reopen topic"
            } else {
                "Close topic"
            };
            let close = cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
                this.topic_menu = None;
                this.toggle_closed_topic(target, cx);
            });
            push(
                sessions::ChatMenuKind::CloseTopic,
                close_label,
                Box::new(close),
            );
        }
        let delete = cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
            this.topic_menu = None;
            this.request_delete(target, cx);
        });
        push(
            sessions::ChatMenuKind::Delete,
            delete_label,
            Box::new(delete),
        );
        // Under the press that opened it (#2690), through the same popover the
        // rail uses. The card used to sit at the column's top corner, which is
        // where the header used to be: not where the user clicked, and in a
        // split not even the pane whose tab was pressed.
        let at = self
            .topic_menu_at
            .unwrap_or(gpui::point(gpui::px(0.0), gpui::px(0.0)));
        Some(sessions::menu_popover("chat-menu", items, at))
    }

    /// Whether one leaf draws a topic strip (#2686).
    ///
    /// Lifted out of `pane_topics` so the gate on the strip is one answer
    /// (#3097). The split pick's scrim reserves the band a top row occupies,
    /// and a band left bright over a row that is not drawn is a stripe across
    /// the chat.
    pub(crate) fn pane_carries_topics(&self, session: Uuid) -> bool {
        let leaves = self
            .panes
            .as_ref()
            .map(|tree| tree.leaves())
            .unwrap_or_default();
        let pane_root = self
            .sessions
            .parents
            .get(&session)
            .copied()
            .unwrap_or(session);
        // In a split the strip belongs to the pane that carries the family,
        // not to every topic inside it: a wall of topic panes repeated the
        // same bar once per pane (#2761).
        let carries_topics = leaves.len() == 1 || pane_root == session;
        // The flag is not enough (#2863): a family whose topics were all
        // archived or folded still carried it, and the strip painted a bar
        // whose only chip was `All`.
        carries_topics
            && self.sessions.is_topic_enabled(pane_root)
            && self.family_has_topics(pane_root)
    }

    /// One pane's topic strip (#2686, #2687), or none when that pane does not
    /// carry the family. A pane builds this in its own render through the
    /// window handle, and `panes_body` builds the chat leaf's through the same
    /// function, so both wear one strip.
    pub(crate) fn pane_topics(
        &mut self,
        session: Uuid,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.pane_carries_topics(session) {
            return None;
        }
        let pane_key = session.to_string();
        let (tabs, pill) = self.topic_tabs(TopicSurface::Pane(session), cx);
        let toggle_edge = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
            cx.stop_propagation();
            this.cycle_topic_edge(cx);
        });
        Some(
            topic_strip(
                &pane_key,
                topic_tabs::Edge::Top,
                toggle_edge,
                tabs,
                self.chat_topics_expanded,
                pill,
            )
            .into_any_element(),
        )
    }

    /// The tab strip for the open chat's topic family (#2400, #2480): `All`
    /// first, then each of its topics in list order. The open one is marked,
    /// and a click opens that session.
    ///
    /// The conversation's own name is not a chip. It used to lead the strip
    /// (`vec![root]`), which put the session in the row of its own topics and
    /// made it read as a sibling. The name belongs to the card above, and
    /// `All` is the way back to it.
    ///
    /// The expand or fold pill comes back beside the chips, not among them
    /// (#2949): the row draws it outside its scroller so the fold control
    /// stays put while a long family scrolls under the reader.
    ///
    /// `surface` names where the strip is drawn (#2686, #3408): the unsplit
    /// window, a local leaf, or a paired crab's panel. Every read and every
    /// click resolves against it, so a pane's strip shows that pane's family
    /// and a click moves that pane, and a crab's strip shows the host's family
    /// and a click opens the host's session.
    pub(crate) fn topic_tabs(
        &self,
        surface: TopicSurface,
        cx: &mut Context<Self>,
    ) -> (Vec<AnyElement>, Option<AnyElement>) {
        let Some(read) = self.topic_family(surface) else {
            return (Vec::new(), None);
        };
        let TopicFamilyRead {
            open,
            family: topic_bar::Family { root, topics },
            names,
            running,
        } = read;
        let name = |id: Uuid| names.get(&id).cloned().unwrap_or_default();
        // A horizontal bar leads with the icon, a rail stacks it above the name
        // (#2480). Both edges hug their content, so one chip can never fill the
        // rail the way it did before.
        let shape = topic_bar::chip_shape(self.topic_edge.is_vertical());
        let icon_rems = topic_tabs::style(self.topic_edge.is_vertical()).topic_icon_rems;
        // A wide family folds its tail into one pill, and the open topic keeps
        // its chip either way (#2762). Once the pill is pressed the row draws
        // the whole family, so `bar_limit` reports the count and nothing is
        // folded (#2949).
        let chips: Vec<topic_bar::TopicChip> = topics
            .iter()
            .map(|id| topic_bar::TopicChip {
                id: *id,
                // A crab's work in flight is the host's roster and the
                // pane that follows a turn there (#3408); a local topic's is
                // the leaf drawing it.
                activity: match &running {
                    Some(running) => {
                        running.contains_key(id)
                            || self.remote_leaf(*id).is_some_and(|t| t.following.is_some())
                    }
                    None => self.topic_is_busy(*id, cx),
                },
            })
            .collect();
        let limit = topic_bar::bar_limit(self.chat_topics_expanded, topics.len());
        let plan = topic_bar::bar_plan(root, open, &chips, limit);
        let mut cells: Vec<AnyElement> = Vec::with_capacity(plan.entries.len());
        // The pill is not a chip: the row draws it outside the scroller
        // (#2949), so it travels back beside the cells instead of inside them.
        let mut pill: Option<AnyElement> = None;
        for entry in plan.entries {
            let id = entry.session(root);
            let current = entry.is_open(root, open);
            let click = cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
                cx.stop_propagation();
                // A chip is a pick like any row: while a split waits for its
                // second session the press fills that pane instead of opening
                // the conversation in the chat leaf, which left the pick armed
                // on a pane nobody chose (#3097, the chat row's half of
                // #2760).
                // A crab's tab never answers it: the waiting pane holds this
                // machine's sessions, and the tab names one on the host.
                if this.split_pick.is_some() && !matches!(surface, TopicSurface::Remote { .. }) {
                    // The row was expanded to pick with, so the pick folds it
                    // back, the way a rail pick folds its card (#3020).
                    this.chat_topics_expanded = false;
                    this.choose_split(id, cx);
                    return;
                }
                match surface {
                    TopicSurface::Pane(leaf) => this.open_topic_in_pane(leaf, id, cx),
                    TopicSurface::Window => this.open_session(id, cx),
                    // A crab's tab names a session on the host (#3408): the
                    // pick is the remote open, never a local open of an id
                    // this window has never seen. A parked pane's tab takes
                    // the caret first, the way its send and stop do (#3402).
                    TopicSurface::Remote { leaf, .. } => {
                        if let Some(leaf) = leaf {
                            this.focus_remote_leaf(leaf, cx);
                        }
                        this.open_remote_session_by_id(id, cx);
                    }
                }
            });
            // A right press on a tab opens the same menu the `...` draws,
            // for the session that tab stands for (#2480). Before this it
            // opened nothing at all, and the only way to edit a topic was
            // to open it first and hunt the menu.
            let open_menu = cx.listener(move |this, ev: &MouseDownEvent, _window, cx| {
                cx.stop_propagation();
                this.topic_menu = Some(id);
                // The press point, so the card opens under the click rather
                // than at the column's top corner (#2690).
                this.topic_menu_at = Some(ev.position);
                cx.notify();
            });
            // A busy topic is marked with a dot, the same signal the rail uses
            // for work in flight.
            let activity = chips.iter().any(|chip| chip.id == id && chip.activity);
            // `All` has the same cell geometry as a topic, but its existing
            // depth artwork is smaller and follows the actual background.
            let (label, picture) = match entry {
                topic_bar::BarEntry::All => {
                    let bg = crate::palette::current().bg;
                    let dark = opencrabs::config::gui_theme::relative_luminance(bg) < 0.18;
                    (
                        "All".to_string(),
                        Some(topic_icons::all_icon(icon_rems, dark).into_any_element()),
                    )
                }
                topic_bar::BarEntry::Topic(id) => {
                    // The icon sits before the name and is not a word, so the
                    // two-word shortening (#2477) is applied to the name alone.
                    // A stored picture is drawn; a stored emoji stays text (#2478).
                    // A custom image resolves from the view's cache before the
                    // text fallback, so an img: reference never prints as a
                    // label (#2790).
                    let stored = self.sessions.topic_icons.get(&id).cloned();
                    let picture = stored.as_deref().and_then(|stored| {
                        topic_icons::tab_icon(stored, icon_rems)
                            .or_else(|| self.custom_icon_picture(stored, icon_rems))
                    });
                    let glyph = match (&picture, stored.as_deref()) {
                        (None, Some(icon)) if !icon.starts_with(topic_icons::IMG_PREFIX) => {
                            Some(topic_icons::tab_glyph(icon, icon_rems))
                        }
                        _ => None,
                    };
                    (topic_label(&name(id)), picture.or(glyph))
                }
            };
            cells.push(
                topic_tab(
                    id,
                    label,
                    picture,
                    shape,
                    current,
                    activity,
                    move |ev, window, app| click(ev, window, app),
                    move |ev, window, app| open_menu(ev, window, app),
                )
                .into_any_element(),
            );
        }
        if let Some(overflow) = plan.overflow {
            // The pill is the expand control (#2949). It used to be a label,
            // so the topics it counted could not be opened from the chat row
            // at all, and the rail was the only way in.
            let expand = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
                cx.stop_propagation();
                this.chat_topics_expanded = true;
                cx.notify();
            });
            pill = Some(overflow_chip(
                topic_bar::overflow_label(&overflow),
                shape,
                expand,
            ));
        } else if self.chat_topics_expanded && topics.len() > topic_bar::BAR_TOPICS_SHOWN {
            // Open, the same pill folds the row back, the way the rail's `-`
            // does, so the transcript gets its height back (#2949).
            let fold = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
                cx.stop_propagation();
                this.chat_topics_expanded = false;
                cx.notify();
            });
            pill = Some(overflow_chip("\u{2212}".to_string(), shape, fold));
        }
        (cells, pill)
    }

    /// The family a strip draws on `surface` (#3408): the session on screen,
    /// its root and topics by the shared `topic_bar::family` rule, and the
    /// name each topic's tab prints. `None` when nothing there carries topics.
    ///
    /// The window and a local leaf read this machine's ledger, gated on the
    /// root's topics flag as they always were. A paired crab's panel reads the
    /// host's list and the parent of every listed topic, the very rows its
    /// rail hangs chips from (#3393), so a family the rail shows is the family
    /// the panel's strip shows. An older host names no parent, and its panel
    /// draws no strip, the way its rail stays flat.
    pub(crate) fn topic_family(&self, surface: TopicSurface) -> Option<TopicFamilyRead> {
        let open = match surface {
            TopicSurface::Window => self.chat_session?,
            TopicSurface::Pane(id) => id,
            TopicSurface::Remote { session, .. } => {
                let RemoteState::Ready(rows, parents) = &self.instance_remote.as_ref()?.state
                else {
                    return None;
                };
                let family = topic_bar::family(session, rows.iter().map(|s| s.id), parents);
                if family.topics.is_empty() {
                    return None;
                }
                // The name the rail's chip prints for the same row (#3393).
                let names = rows
                    .iter()
                    .filter(|s| family.topics.contains(&s.id))
                    .map(|s| (s.id, rail::chip_name(s.title.as_deref(), None)))
                    .collect();
                return Some(TopicFamilyRead {
                    open: session,
                    family,
                    names,
                    running: Some(self.remote_rail_running()),
                });
            }
        };
        let family = topic_bar::family(
            open,
            self.sessions.items.iter().map(|s| s.id),
            &self.sessions.parents,
        );
        if !self.sessions.is_topic_enabled(family.root) {
            return None;
        }
        // The topic store outranks the stored session name (#2490): a rename
        // in Telegram reaches this label on the next refresh pass. With no live
        // name yet, the chip strips the row's platform prefix and channel key
        // instead of printing them (#2762).
        let names = family
            .topics
            .iter()
            .map(|id| {
                let stored = self
                    .sessions
                    .items
                    .iter()
                    .find(|s| s.id == *id)
                    .and_then(|s| s.title.as_deref());
                let name = rail::chip_name(
                    stored,
                    self.sessions.topic_titles.get(id).map(String::as_str),
                );
                (*id, name)
            })
            .collect();
        Some(TopicFamilyRead {
            open,
            family,
            names,
            running: None,
        })
    }

    /// Whether a turn is in flight in one topic (#2762).
    ///
    /// A leaf drawing that session knows outright. The window's own chat knows
    /// for the conversation it has open. For a topic nobody is drawing there is
    /// no signal: the store keeps no per-topic unread count, so the chip stays
    /// quiet rather than inventing one.
    pub(crate) fn topic_is_busy(&self, id: Uuid, cx: &App) -> bool {
        match self.pane_states.get(&id) {
            Some(pane) => pane.read(cx).busy,
            None => self.turn.busy && self.chat_session == Some(id),
        }
    }

    /// Open the name prompt for a new topic under the open session (#2303).
    /// Move the topic row to the next side and save the choice (#2402).
    pub(crate) fn cycle_topic_edge(&mut self, cx: &mut Context<Self>) {
        self.topic_edge = self.topic_edge.next();
        if let Err(e) = Config::write_key_string("gui", "topic_tabs", self.topic_edge.as_str()) {
            logging::error(&format!("topic tabs: could not save position: {e}"));
        }
        cx.notify();
    }

    pub(crate) fn start_topic_draft(&mut self, cx: &mut Context<Self>) {
        if self.topic_draft_parent().is_none() {
            // Nothing on screen can hold a topic. Say so and drop the menu in
            // the same breath: the old guard returned with the menu already
            // gone and no overlay owning the keys, so the typed name and its
            // Enter fell through to the composer and were sent as a message
            // (#2605). A prompt that cannot create anything never opens.
            logging::debug("topic draft: no conversation here can hold topics");
            self.topic_menu = None;
            self.turn
                .live
                .notices
                .push("topics are off for this conversation".to_string());
            self.refocus_screen();
            cx.notify();
            return;
        }
        self.topic_draft_icon = None;
        self.topic_menu = None;
        self.topic_draft = Some(TextField::new());
        self.topic_submit.reset();
        // The prompt is the field being typed into, so it takes the keyboard
        // while it is open; without this the name landed in the composer
        // behind it (#2665).
        self.refocus_overlay();
        cx.notify();
    }

    /// Apply one editing chord to the name prompt. The translation and the
    /// edit both live in `ui_core::text_field`, shared with the seeker and
    /// the composer, so a chord that works in the card works when renaming
    /// a topic or a conversation (#2892). This method only supplies the
    /// window's clipboard.
    pub(crate) fn apply_topic_edit(
        &mut self,
        edit: text_field::TextFieldEdit,
        cx: &mut Context<Self>,
    ) {
        let Some(draft) = self.topic_draft.as_mut() else {
            return;
        };
        self.topic_submit.edited();
        match text_field::apply(draft, edit) {
            Some(text_field::ClipboardRequest::Write(text)) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            Some(text_field::ClipboardRequest::Read) => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    draft.insert_text(&text);
                }
            }
            None => {}
        }
        cx.notify();
    }

    /// Create the named topic under the open session, then open it. An empty
    /// name is refused and the prompt stays open.
    pub(crate) fn submit_topic(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.topic_draft.as_ref().map(|d| d.trimmed().to_string()) else {
            return;
        };
        if name.is_empty() {
            self.topic_submit.error = Some("a topic needs a name".to_string());
            cx.notify();
            return;
        }
        // One submit at a time (#3380): a second Enter while the first is in
        // flight would write a second row.
        if !self.topic_submit.begin() {
            return;
        }
        // A rename prompt renames the topic in place and changes nothing else.
        if let Some(target) = self.topic_rename {
            let crab = self.crab();
            // The icon rides along with the rename (#2791): the draft was
            // seeded from the stored value, so only a real change writes.
            let stored_icon = self.sessions.topic_icons.get(&target).cloned();
            let draft_icon = self.topic_draft_icon.clone();
            cx.spawn(async move |this, cx| {
                match sessions::rename_session(crab.clone(), target, name).await {
                    Ok(()) => {
                        // It lands on the crab the title went to: this
                        // machine's ledger, or the host's over `session/icon`
                        // (#3376). A paired crab's picture cannot be in the
                        // draft: the pick refuses it before it is stored.
                        let icon_err = if sessions::icon_write_needed(
                            stored_icon.as_deref(),
                            draft_icon.as_deref(),
                        ) {
                            sessions::set_session_icon(crab, target, draft_icon)
                                .await
                                .err()
                        } else {
                            None
                        };
                        this.update(cx, |this, cx| {
                            if let Some(e) = icon_err {
                                logging::error(&format!("rename icon {target}: {e}"));
                                this.turn.live.notices.push(format!("rename icon: {e}"));
                            }
                            this.topic_draft = None;
                            this.topic_rename = None;
                            this.topic_draft_icon = None;
                            this.topic_submit.reset();
                            this.refresh_rail(cx);
                            // The stored icon may have changed, so the tabs
                            // and the rail read it back with the rest of the
                            // topic state, images included (#2791).
                            this.refresh_topic_state(cx);
                            // The prompt closed, so the caret goes back to the
                            // input the rename was asked from (#2665).
                            this.rail_focused = false;
                            this.refocus_screen();
                            cx.notify();
                        })
                        .ok();
                    }
                    Err(e) => {
                        logging::error(&format!("rename topic {target}: {e}"));
                        // The refusal shows in the prompt that asked (#3380).
                        this.update(cx, |this, cx| {
                            this.topic_submit.fail(format!("rename: {e}"));
                            cx.notify();
                        })
                        .ok();
                    }
                }
            })
            .detach();
            cx.notify();
            return;
        }
        let Some(parent) = self.topic_draft_parent() else {
            self.topic_submit.reset();
            return;
        };
        let db_path = self.db_path.clone();
        let crab = self.crab();
        let remote = crab.as_remote().is_some();
        let icon = self
            .topic_draft_icon
            .clone()
            .unwrap_or_else(|| DEFAULT_TOPIC_ICON.to_string());
        let title = name.clone();
        cx.spawn(async move |this, cx| {
            // A Telegram forum gets a real forum thread before anything local
            // happens (#2762). Only the Bot API can make a topic, and the
            // thread id it returns is the key the bridge looks the session up
            // by, so a row written without it is a topic the chat never sees.
            // `Ok(None)` keeps the ordinary local path; `Err` is reported,
            // never papered over with a local-only row.
            //
            // The forum lookup reads this machine's ledger, which never holds
            // a paired crab's parent: the host makes its topic directly
            // (#3376).
            let created = if remote {
                sessions::create_topic(crab.clone(), parent, name).await
            } else {
                match telegram_topics::create_forum_topic_if_forum(db_path, parent, name.clone())
                    .await
                {
                    Ok(Some(topic)) => Ok(topic),
                    Ok(None) => sessions::create_topic(crab.clone(), parent, name).await,
                    Err(e) => Err(e),
                }
            };
            match created {
                Ok(topic) => {
                    // The mark lands on the crab that made the topic: this
                    // machine's ledger, or the host's over `session/icon`
                    // (#3376).
                    let icon_note = sessions::set_session_icon(crab, topic, Some(icon))
                        .await
                        .err();
                    this.update(cx, |this, cx| {
                        if let Some(note) = icon_note {
                            this.turn.live.notices.push(format!("topic icon: {note}"));
                        }
                        this.topic_draft = None;
                        this.topic_draft_icon = None;
                        this.topic_submit.reset();
                        this.refresh_rail(cx);
                        this.refresh_topic_state(cx);
                        // A crab's new topic opens in the crab's panel, where
                        // its parent was open (#3376).
                        if remote {
                            this.open_remote_session(topic, title, cx);
                        } else {
                            this.open_session(topic, cx);
                        }
                    })
                    .ok();
                }
                Err(e) => {
                    logging::error(&format!("create topic under {parent}: {e}"));
                    // The refusal shows in the prompt, not behind it (#3380).
                    this.update(cx, |this, cx| {
                        this.topic_submit.fail(format!("topic: {e}"));
                        cx.notify();
                    })
                    .ok();
                }
            }
        })
        .detach();
        cx.notify();
    }

    /// Open the Group topics picker for `id`: load every other session as a
    /// candidate, drop the ones already in a topic tree, and show the multi
    /// select. The rail's own parent map is the source of truth, so a session
    /// that is already a parent or a child cannot be re-grouped by accident.
    pub(crate) fn start_group_topics(&mut self, id: Uuid, cx: &mut Context<Self>) {
        // Close the context menu the entry was clicked from.
        self.sessions.rail_menu = None;
        self.group_target = Some(id);
        self.group_candidates = Vec::new();
        self.group_selected.clear();
        self.group_cursor = 0;
        self.group_error = None;
        self.group_busy = false;
        self.group_warned = false;
        self.group_filter.clear();
        self.refocus_screen();
        let db_path = self.db_path.clone();
        // Taken rows: topics themselves, every child (a key) and every parent
        // (a value) already in the rail's tree. A session that carries the
        // topics flag is NOT taken: grouping it folds its topics into it
        // first, which is the only way a family becomes a topic at depth one
        // (#2864). It used to be seeded from `sessions.topics`, which is why
        // those rows were missing from the list with no reason given.
        let mut taken: std::collections::HashSet<Uuid> =
            self.sessions.parents.keys().copied().collect();
        taken.extend(self.sessions.parents.values().copied());
        // A paired crab's candidates are the host's rows the rail already
        // holds, never this machine's ledger (#3376).
        let remote_rows = self.remote_rows();
        cx.spawn(async move |this, cx| {
            let loaded = match remote_rows {
                Some(rows) => Ok(sessions::group_candidates_from(rows, id)),
                None => sessions::load_group_candidates(db_path, id).await,
            };
            match loaded {
                Ok(rows) => {
                    this.update(cx, |this, cx| {
                        // A stale open (target changed while loading) is dropped.
                        if this.group_target != Some(id) {
                            return;
                        }
                        this.group_candidates = rows
                            .into_iter()
                            .filter(|(sid, _, _)| !taken.contains(sid))
                            .collect();
                        cx.notify();
                    })
                    .ok();
                }
                Err(e) => {
                    this.update(cx, |this, cx| {
                        if this.group_target == Some(id) {
                            this.group_error = Some(e);
                            cx.notify();
                        }
                    })
                    .ok();
                }
            }
        })
        .detach();
        cx.notify();
    }

    /// The candidate rows the field lets through (#2864), in list order.
    ///
    /// Narrowing happens on the way out rather than by editing
    /// `group_candidates`, so the selection survives a filter change: a row
    /// checked under one search is still checked when the search is cleared.
    pub(crate) fn group_visible(&self) -> Vec<(Uuid, String, String)> {
        filter_group_candidates(&self.group_candidates, &self.group_filter)
    }

    /// Attach every checked candidate under the target, then close the picker
    /// and refresh the rail. A guard refusal stops the batch and shows its
    /// sentence instead of a raw constraint error.
    pub(crate) fn submit_group_topics(&mut self, cx: &mut Context<Self>) {
        let Some(parent) = self.group_target else {
            return;
        };
        if self.group_busy {
            return;
        }
        let children: Vec<Uuid> = self
            .group_candidates
            .iter()
            .map(|(id, _, _)| *id)
            .filter(|id| self.group_selected.contains(id))
            .collect();
        if children.is_empty() {
            self.close_group_topics();
            return;
        }
        // A selected family keeps topics of its own, and grouping it folds
        // them into it first (#2864). The owner asked for a refusal that can
        // be forced, so the first answer names the fold and writes nothing:
        // the second one goes ahead, and Esc leaves the family alone.
        let folds = selection_folds_topics(&children, &self.sessions.parents);
        if folds && !self.group_warned {
            self.group_warned = true;
            self.group_error = None;
            cx.notify();
            return;
        }
        self.group_busy = true;
        self.group_error = None;
        let crab = self.crab();
        cx.spawn(async move |this, cx| {
            for child in children {
                // Fold first when the candidate carries topics of its own:
                // the attach guard refuses a session that still has live
                // children, and after the fold it has none (#2864). The fold
                // is its own transaction, so a refusal below leaves a
                // session with no topics rather than half a family.
                if let Err(e) = sessions::merge_topics(crab.clone(), child).await {
                    this.update(cx, |this, cx| {
                        this.group_busy = false;
                        this.group_error = Some(e);
                        cx.notify();
                    })
                    .ok();
                    return;
                }
                if let Err(e) = sessions::attach_topic(crab.clone(), child, parent).await {
                    this.update(cx, |this, cx| {
                        this.group_busy = false;
                        this.group_error = Some(e);
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            }
            this.update(cx, |this, cx| {
                this.close_group_topics();
                this.refresh_rail(cx);
                this.refresh_topic_state(cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The rail menu's "Move to top level" (#3376): take a topic out of its
    /// group, transcript untouched, on the crab on screen. This machine's
    /// ledger, or the host's over `session/move` behind `a2a:manage`. A
    /// refusal lands in the notices; either way the rail and the topic state
    /// are read again, so the row shows where the crab says it sits.
    pub(crate) fn move_topic_to_top(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let crab = self.crab();
        cx.spawn(async move |this, cx| {
            let moved = sessions::move_to_top(crab, id).await;
            this.update(cx, |this, cx| {
                if let Err(e) = moved {
                    logging::error(&format!("move topic {id}: {e}"));
                    this.turn.live.notices.push(format!("move topic: {e}"));
                }
                this.refresh_rail(cx);
                this.refresh_topic_state(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Dismiss the picker and hand the keyboard back to whatever opened it.
    pub(crate) fn close_group_topics(&mut self) {
        self.group_target = None;
        self.group_candidates = Vec::new();
        self.group_selected.clear();
        self.group_cursor = 0;
        self.group_error = None;
        self.group_busy = false;
        self.group_warned = false;
        self.group_filter.clear();
        self.refocus_screen();
    }

    /// Re-read which sessions are topics and what each topic's parent is.
    pub(crate) fn refresh_topic_state(&mut self, cx: &mut Context<Self>) {
        // A paired crab serves its grouping over `session/topics` (#3315):
        // the same stores, read on the host, so its rows group like the
        // local ones instead of painting flat (#3250). The early return that
        // skipped all of it is gone.
        if let Some(remote) = self.crab.as_remote().cloned() {
            let epoch = self.crab_epoch;
            let crab = CrabSource::Remote(remote);
            cx.spawn(async move |this, cx| {
                let state = crab
                    .run("topic-state", move |crab| async move {
                        crab.topic_state().await
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    // Read for a crab the window has since left: dropped.
                    if this.crab_epoch != epoch {
                        return;
                    }
                    let Ok(state) = state else {
                        // The next swap or refresh retries; the stores stay
                        // empty, which paints flat rather than wrong.
                        return;
                    };
                    this.sessions.topics = state.topics.into_iter().collect();
                    this.sessions.parents = state.parents.into_iter().collect();
                    this.sessions.closed = state.closed.into_iter().collect();
                    this.sessions.topic_icons = state.icons.into_iter().collect();
                    // Custom images came with the answer, so no file read is
                    // possible here: decode straight into the cache. This is
                    // NOT `refresh_icon_images`, which would replace the map
                    // with reads of this machine's (missing) store.
                    let mut images = HashMap::new();
                    for image in state.images {
                        let Some(format) = topic_icons::image_format(&image.stored) else {
                            continue;
                        };
                        use base64::Engine as _;
                        match base64::engine::general_purpose::STANDARD.decode(&image.data_base64) {
                            Ok(bytes) => {
                                images.insert(
                                    image.stored,
                                    Arc::new(Image::from_bytes(format, bytes)),
                                );
                            }
                            Err(e) => {
                                logging::error(&format!(
                                    "remote icon {}: base64: {e}",
                                    image.stored
                                ));
                            }
                        }
                    }
                    this.icon_images = images;
                    // Every split pane draws the same store, so the refresh
                    // that just landed is theirs too (#2805).
                    this.notify_panes(cx);
                    cx.notify();
                });
            })
            .detach();
            return;
        }
        let epoch = self.crab_epoch;
        let db_path = self.db_path.clone();
        let crab = self.crab();
        cx.spawn(async move |this, cx| {
            let parents = sessions::load_topic_parents(db_path.clone()).await;
            let closed = sessions::load_closed(db_path.clone()).await;
            let icons = sessions::load_topic_icons(db_path.clone()).await;
            let topics = sessions::load_topics(crab).await;
            this.update(cx, |this, cx| {
                // Read for a crab the window has since left: dropped.
                if this.crab_epoch != epoch {
                    return;
                }
                match closed {
                    Ok(ids) => this.sessions.closed = ids.into_iter().collect(),
                    Err(e) => logging::error(&format!("closed refresh: {e}")),
                }
                match parents {
                    Ok(pairs) => this.sessions.parents = pairs.into_iter().collect(),
                    Err(e) => logging::error(&format!("topic parents refresh: {e}")),
                }
                match topics {
                    Ok(ids) => this.sessions.topics = ids.into_iter().collect(),
                    Err(e) => logging::error(&format!("topics refresh: {e}")),
                }
                match icons {
                    Ok(pairs) => this.sessions.topic_icons = pairs.into_iter().collect(),
                    Err(e) => logging::error(&format!("topic icons refresh: {e}")),
                }
                // The custom images follow the stored values, so a rename
                // that writes one reaches the rail without a restart (#2790).
                this.refresh_icon_images();
                // Every split pane draws the same store, so the refresh that
                // just landed is theirs too (#2805).
                this.notify_panes(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Re-read the custom icon images the rail and tabs draw (#2790). One
    /// file read per icon, at refresh time; the paint only clones an Arc.
    /// A missing or undecodable file logs and drops out, so the row falls
    /// back to its platform mark instead of drawing a blank box.
    pub(crate) fn refresh_icon_images(&mut self) {
        let mut images = HashMap::new();
        for stored in self.sessions.topic_icons.values() {
            let Some(path) = topic_icons::stored_image_path(stored) else {
                continue;
            };
            let Some(format) = topic_icons::image_format(stored) else {
                continue;
            };
            match std::fs::read(&path) {
                Ok(bytes) => {
                    images.insert(stored.clone(), Arc::new(Image::from_bytes(format, bytes)));
                }
                Err(e) => logging::error(&format!("icon image {stored}: {e}")),
            }
        }
        self.icon_images = images;
    }

    /// The cached picture for a stored `img:` value, or None for anything
    /// else (#2790). Never reads a file: the cache is filled at refresh
    /// time and when an image is picked.
    pub(crate) fn custom_icon_picture(&self, stored: &str, size: f32) -> Option<AnyElement> {
        let image = self.icon_images.get(stored)?;
        Some(topic_icons::cached_picture(image.clone(), size))
    }

    /// The stored icon of a rail card, resolved to the shape the rail paints
    /// (#2790, #2933).
    ///
    /// Same three resolvers the topic tab walks, in the same order and at the
    /// same size: an embedded mark, a custom image from this view's cache, or a
    /// legacy glyph. It answers with data rather than an element because the
    /// rail is a cached view: its frame has to compare equal from one repaint
    /// to the next, and an element cannot.
    pub(crate) fn rail_icon(&self, stored: &str) -> Option<rail_view::RailIcon> {
        if topic_icons::tab_icon(stored, sessions::RAIL_MARK_REMS).is_some() {
            Some(rail_view::RailIcon::Mark(stored.to_string()))
        } else if let Some(image) = self.icon_images.get(stored) {
            // The picture is drawn at the shared full-card size by the rail,
            // from this same handle: one decode, one size, both surfaces.
            Some(rail_view::RailIcon::Picture(image.clone()))
        } else if !stored.starts_with(topic_icons::IMG_PREFIX) {
            Some(rail_view::RailIcon::Glyph(stored.to_string()))
        } else {
            None
        }
    }

    /// The icon picker's "add image" cell: the platform's own file picker,
    /// then a validated copy into the icon store (#2790). A cancelled
    /// prompt changes nothing.
    pub(crate) fn pick_icon_image(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose an icon image".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else {
                return;
            };
            let Some(path) = paths.first().cloned() else {
                return;
            };
            this.update(cx, |this, cx| {
                this.attach_icon_image(path, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Validate one picked file and store it as the draft's icon (#2790).
    /// The copy gets a fresh uuid name, so two picks of the same file never
    /// fight over one slot and an old icon stays untouched until the rename
    /// is submitted. Failures land in the notices, never silent.
    pub(crate) fn attach_icon_image(&mut self, path: std::path::PathBuf, cx: &mut Context<Self>) {
        // #3333: a paired crab reads its own store, so a copy here would
        // never be painted and would leak a file into this machine's home.
        if self.crab.as_remote().is_some() {
            self.turn
                .live
                .notices
                .push(format!("icon image: {ICON_READ_ONLY_REMOTE}"));
            cx.notify();
            return;
        }
        let meta = match std::fs::metadata(&path) {
            Ok(meta) => meta,
            Err(e) => {
                self.turn.live.notices.push(format!("icon image: {e}"));
                cx.notify();
                return;
            }
        };
        if !topic_icons::image_pick_allowed(&path, meta.len()) {
            self.turn.live.notices.push(
                "icon image: pick a png, jpg, webp, gif, bmp, tiff or svg under 5MB".to_string(),
            );
            cx.notify();
            return;
        }
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) => {
                self.turn.live.notices.push(format!("icon image: {e}"));
                cx.notify();
                return;
            }
        };
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("png")
            .to_ascii_lowercase();
        let filename = format!("{}.{ext}", uuid::Uuid::new_v4());
        let dir = topic_icons::image_store_dir();
        if let Err(e) =
            std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(dir.join(&filename), &bytes))
        {
            self.turn.live.notices.push(format!("icon image: {e}"));
            cx.notify();
            return;
        }
        let stored = topic_icons::img_store_name(&filename);
        if let Some(format) = topic_icons::image_format(&filename) {
            self.icon_images
                .insert(stored.clone(), Arc::new(Image::from_bytes(format, bytes)));
        }
        self.topic_draft_icon = Some(stored);
        cx.notify();
    }
}

/// The group picker's rows after the field is applied (#2864).
///
/// Case-insensitive, title only: the date is not something anyone types to
/// find a conversation. A blank field returns the list unchanged, so clearing
/// the field brings every candidate back rather than rebuilding it.
pub(crate) fn filter_group_candidates(
    candidates: &[(Uuid, String, String)],
    needle: &str,
) -> Vec<(Uuid, String, String)> {
    let needle = needle.trim().to_lowercase();
    if needle.is_empty() {
        return candidates.to_vec();
    }
    candidates
        .iter()
        .filter(|(_, title, _)| title.to_lowercase().contains(&needle))
        .cloned()
        .collect()
}

/// Whether grouping this selection would fold a family on the way in
/// (#2864): a selected session that is itself a parent carries live topics.
pub(crate) fn selection_folds_topics(
    selected: &[Uuid],
    parents: &std::collections::HashMap<Uuid, Uuid>,
) -> bool {
    selected
        .iter()
        .any(|child| parents.values().any(|parent| parent == child))
}

#[cfg(test)]
mod group_filter_tests {
    use super::filter_group_candidates;
    use super::selection_folds_topics;
    use uuid::Uuid;

    fn rows() -> Vec<(Uuid, String, String)> {
        vec![
            (
                Uuid::from_u128(1),
                "Rust rewrite".into(),
                "11-01 10:00".into(),
            ),
            (
                Uuid::from_u128(2),
                "Telegram topics".into(),
                "11-02 11:00".into(),
            ),
            (
                Uuid::from_u128(3),
                "rustfmt sweep".into(),
                "11-03 12:00".into(),
            ),
        ]
    }

    /// The field narrows the list and clearing it brings everything back
    /// (#2864). It used to swallow every keystroke, so typing did nothing.
    #[test]
    fn the_field_narrows_the_candidates() {
        let narrowed = filter_group_candidates(&rows(), "rust");
        let titles: Vec<&str> = narrowed.iter().map(|(_, t, _)| t.as_str()).collect();
        assert_eq!(
            titles,
            vec!["Rust rewrite", "rustfmt sweep"],
            "matching is case-insensitive and keeps list order"
        );

        let all = filter_group_candidates(&rows(), "");
        assert_eq!(all.len(), 3, "a blank field shows every candidate");

        let spaced = filter_group_candidates(&rows(), "  rust  ");
        assert_eq!(spaced.len(), 2, "surrounding space is not part of the name");
    }

    /// A search that matches nothing yields nothing, and the picker says so
    /// with its own empty state instead of listing rows that do not match.
    #[test]
    fn a_search_that_matches_nothing_returns_no_rows() {
        assert!(filter_group_candidates(&rows(), "zzz").is_empty());
    }

    /// Grouping a session that has topics folds them first (#2864), so the
    /// picker asks before it writes. Only a selected row that is itself a
    /// parent triggers the question: a plain session has nothing to fold.
    #[test]
    fn only_a_selected_family_triggers_the_fold_warning() {
        use std::collections::HashMap;
        let mut parents = HashMap::new();
        parents.insert(Uuid::from_u128(7), Uuid::from_u128(1));
        parents.insert(Uuid::from_u128(8), Uuid::from_u128(1));

        assert!(
            !selection_folds_topics(&[Uuid::from_u128(2)], &parents),
            "a session with no topics of its own groups in one step"
        );
        assert!(
            selection_folds_topics(&[Uuid::from_u128(2), Uuid::from_u128(1)], &parents),
            "the family in the selection is what the fold warning is about"
        );
        assert!(
            !selection_folds_topics(&[], &parents),
            "nothing selected asks nothing"
        );
    }
}
