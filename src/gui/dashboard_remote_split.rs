//! A paired crab's conversations in split panes (#3402): the window side.
//!
//! The tree, the live pane and the parked state are `remote_split`'s plain
//! data. What lives here is everything that needs the window: the live slot
//! the remote panel already serves (`remote_transcript`, `remote_editor`, the
//! event stream that follows it), the swap that moves a pane in and out of
//! that slot, the menu door that splits a row, the file writes, and the walk
//! that lays the panes out.
//!
//! The walk lays panes out and nothing else. Every pane, live or parked, is
//! drawn by `remote_leaf_element`, the builder the single remote view uses, so
//! a remote pane has no painter of its own to drift from the one the reader
//! already knows. The layout is not its own either: the panes are handed to
//! the local split's walk, `pane_element`, so the slots, the dividers and
//! their drag are the ones a local split has (#3407).

use super::*;
use crate::composer_chrome::{remote_chrome_model, remote_chrome_place};
use crate::dashboard_instances::{RemoteNew, RemoteTranscript};
use crate::pane_chrome::drop_indicator;
use crate::pane_view::pane_drop_target;
use crate::remote_split::{self, Closed, RemoteSplit};
use crate::status::footer_parts;

/// A pane parked in a remote split: the conversation it was drawing and the
/// field it was typed in, kept whole until the caret comes back.
pub(crate) struct RemoteLeaf {
    pub(crate) transcript: RemoteTranscript,
    pub(crate) editor: Entity<editor::Editor>,
}

impl Dashboard {
    /// The remote conversation `session` draws from, live or parked.
    pub(crate) fn remote_leaf(&self, session: Uuid) -> Option<&RemoteTranscript> {
        if let Some(t) = self
            .remote_transcript
            .as_ref()
            .filter(|t| t.session_id == session)
        {
            return Some(t);
        }
        self.remote_split
            .as_ref()?
            .parked
            .get(&session)
            .map(|leaf| &leaf.transcript)
    }

    /// The same, to write into: a read, a send's answer or a fold lands on the
    /// pane that asked for it, wherever the caret has gone since.
    pub(crate) fn remote_leaf_mut(&mut self, session: Uuid) -> Option<&mut RemoteTranscript> {
        if self
            .remote_transcript
            .as_ref()
            .is_some_and(|t| t.session_id == session)
        {
            return self.remote_transcript.as_mut();
        }
        self.remote_split
            .as_mut()?
            .parked
            .get_mut(&session)
            .map(|leaf| &mut leaf.transcript)
    }

    /// The field the pane drawing `session` types into: a parked pane's own,
    /// or the live slot's.
    pub(crate) fn remote_field_of(&self, session: Option<Uuid>) -> Entity<editor::Editor> {
        session
            .and_then(|id| self.remote_split.as_ref()?.parked.get(&id))
            .map(|leaf| leaf.editor.clone())
            .unwrap_or_else(|| self.remote_editor.clone())
    }

    /// A remote field emitted a send. A parked pane's field can hold the
    /// caret for the frame before its pane takes the live slot, so the pane
    /// owning the field is focused first and the words go out from there. A
    /// field no pane owns any more gets its words back rather than losing them.
    pub(crate) fn remote_field_sent(
        &mut self,
        editor: &Entity<editor::Editor>,
        text: String,
        cx: &mut Context<Self>,
    ) {
        if editor.entity_id() != self.remote_editor.entity_id() {
            let owner = self.remote_split.as_ref().and_then(|split| {
                split.find_parked(|leaf| leaf.editor.entity_id() == editor.entity_id())
            });
            match owner {
                Some(id) => self.focus_remote_leaf(id, cx),
                None => {
                    editor.update(cx, |editor, cx| editor.restore_draft(text, cx));
                    return;
                }
            }
        }
        self.send_remote_text(text, cx);
    }

    /// A fresh remote field: the chat's own `Editor` on the window's shared
    /// history, its send routed like the panel's, its microphone on the crab
    /// on screen (#3322).
    fn new_remote_field(&mut self, cx: &mut Context<Self>) -> Entity<editor::Editor> {
        let field = cx.new({
            let history = self.history.clone();
            let history_path = composer::default_history_path();
            move |cx| editor::Editor::new_with_history(history, history_path, cx)
        });
        let voice_crab = self.crab.as_remote().map(|_| self.crab.clone());
        field.update(cx, |editor, _| editor.set_voice_crab(voice_crab));
        cx.subscribe(&field, |this, editor, event, cx| {
            if let editor::EditorEvent::Sent(text) = event {
                this.remote_field_sent(&editor, text.clone(), cx);
            }
        })
        .detach();
        field
    }

    /// Split | and Split _ on a paired crab's row (#3402): the pane on screen
    /// parks and the row opens beside it, live, through the panel's own open.
    pub(crate) fn split_remote_row(&mut self, id: Uuid, layout: Layout, cx: &mut Context<Self>) {
        let Some(host_id) = self.instance_remote.as_ref().map(|r| r.host_id.clone()) else {
            return;
        };
        // A New on its way owns the live slot until its session lands.
        if matches!(self.remote_new, Some(RemoteNew::Creating { .. })) {
            return;
        }
        // Nothing on screen to split from: the row opens in the panel itself,
        // the way a local split with no conversation open has nothing to grow
        // from either.
        let Some(live) = self.remote_transcript.as_ref().map(|t| t.session_id) else {
            self.open_remote_session_by_id(id, cx);
            return;
        };
        if live == id
            || self
                .remote_split
                .as_ref()
                .is_some_and(|split| split.tree.contains(id))
        {
            if let Some(t) = self.remote_transcript.as_mut() {
                t.notice = Some(SharedString::from(
                    "That session is already open in a pane.",
                ));
            }
            cx.notify();
            return;
        }
        // The pane being split keeps its field and its draft; the newcomer
        // gets a field of its own.
        let fresh = self.new_remote_field(cx);
        let outgoing_field = std::mem::replace(&mut self.remote_editor, fresh);
        let Some(outgoing) = self.remote_transcript.take() else {
            self.remote_editor = outgoing_field;
            return;
        };
        let split = self
            .remote_split
            .get_or_insert_with(|| RemoteSplit::new(host_id, live));
        if let Err(back) = split.split_live(
            layout,
            id,
            RemoteLeaf {
                transcript: outgoing,
                editor: outgoing_field,
            },
        ) {
            self.remote_transcript = Some(back.transcript);
            self.remote_editor = back.editor;
            if !self.remote_split_open() {
                self.remote_split = None;
            }
            return;
        }
        // The stream and the plan strip follow the live slot; the pump opens
        // the stream on the newcomer on its next tick.
        self.remote_watch = None;
        self.remote_watch_closed_at = None;
        self.plan.set_remote_document(None);
        self.plan_for = None;
        self.open_remote_session_by_id(id, cx);
        self.remote_editor.update(cx, |editor, _| {
            editor.focus_pending = true;
        });
        self.persist_remote_layout();
        cx.notify();
    }

    /// A rail or Seeker pick while the crab is split (#3402). A row some pane
    /// parks takes the caret there; any other row moves the live pane, the
    /// tree keeping its shape. `true` when the pick was answered here and the
    /// panel's open has nothing left to do.
    pub(crate) fn remote_pick_lands_in_split(
        &mut self,
        session: Uuid,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(split) = self.remote_split.as_mut() else {
            return false;
        };
        if split.parked.contains_key(&session) {
            self.focus_remote_leaf(session, cx);
            return true;
        }
        if split.rename_live(session) {
            self.persist_remote_layout();
        }
        false
    }

    /// Give the caret to the pane holding `session`: its parked state takes
    /// the live slot and the live pane parks (#3402).
    pub(crate) fn focus_remote_leaf(&mut self, session: Uuid, cx: &mut Context<Self>) {
        // The live slot is waiting on a New: the pane it lands in must still
        // be the live one when it does.
        if matches!(self.remote_new, Some(RemoteNew::Creating { .. })) {
            return;
        }
        let Some(split) = self.remote_split.as_mut() else {
            return;
        };
        if split.live == session || !split.parked.contains_key(&session) {
            return;
        }
        let outgoing = self.remote_transcript.take().map(|transcript| RemoteLeaf {
            transcript,
            editor: self.remote_editor.clone(),
        });
        match split.focus(session, outgoing) {
            Ok(incoming) => self.install_remote_live(incoming, cx),
            Err(back) => {
                self.remote_transcript = back.map(|leaf| leaf.transcript);
                return;
            }
        }
        self.persist_remote_layout();
        // A parked pane's turn can settle while another pane is live, and only
        // the live slot sends: what queued behind it goes out now (#3365).
        self.drain_remote_pending(session, cx);
        cx.notify();
    }

    /// Close the pane holding `session`, if a remote split holds one. The
    /// live pane hands its slot to the neighbour the tree names; down to one
    /// pane, the split ends and that pane is the single remote view again.
    pub(crate) fn close_remote_leaf(&mut self, session: Uuid, cx: &mut Context<Self>) {
        let Some(split) = self.remote_split.as_mut() else {
            return;
        };
        match split.close(session) {
            Closed::Absent => return,
            Closed::Parked(_) => {}
            Closed::Live { next, state } => {
                debug_assert_eq!(next, state.transcript.session_id);
                self.install_remote_live(state, cx);
            }
        }
        // A pick or a picker on the pane that closed leaves with its rows
        // (#3412), the way the chat's leave on a switch.
        if self.msg_select_leaf == Some(session) {
            self.msg_select_leaf = None;
            self.msg_select.cancel();
        }
        if self.forward_leaf == Some(session) {
            self.forward_pick = None;
            self.forward_leaf = None;
            self.forward_query.clear();
            self.forward_cursor = None;
        }
        if !self
            .remote_split
            .as_ref()
            .is_some_and(|split| split.is_split())
        {
            self.remote_split = None;
        }
        self.persist_remote_layout();
        cx.notify();
    }

    /// Put a parked pane into the live slot: its transcript, its field, and
    /// the stream, the plan strip and the keyboard that follow the slot.
    fn install_remote_live(&mut self, leaf: RemoteLeaf, cx: &mut Context<Self>) {
        let session = leaf.transcript.session_id;
        self.remote_transcript = Some(leaf.transcript);
        self.remote_editor = leaf.editor;
        self.remote_editor.update(cx, |editor, _| {
            editor.focus_pending = true;
        });
        self.remote_watch = None;
        self.remote_watch_closed_at = None;
        self.remote_approval_painted = None;
        self.plan.set_remote_document(None);
        self.plan_for = None;
        // The pane kept its rows while it was parked. What the crab wrote
        // since lands now, and the read brings the plan and the facts back.
        self.reload_remote_tail(session, cx);
    }

    /// Write the open crab's split to the file, or forget it when the crab is
    /// down to one pane.
    pub(crate) fn persist_remote_layout(&mut self) {
        let host = self
            .remote_split
            .as_ref()
            .map(|split| split.host_id.clone())
            .or_else(|| self.instance_remote.as_ref().map(|r| r.host_id.clone()));
        let Some(host) = host else {
            return;
        };
        let saved = self.remote_split.as_ref().and_then(|split| split.saved());
        self.remote_layouts.put(&host, saved);
        remote_split::save(&remote_split::path(), &self.remote_layouts);
    }

    /// A forgotten crab takes its saved panes with it.
    pub(crate) fn forget_remote_layout(&mut self, host: &str) {
        self.remote_layouts.put(host, None);
        remote_split::save(&remote_split::path(), &self.remote_layouts);
    }

    /// Put back the panes the last visit to `host` left (#3402). Nothing when
    /// the crab is no longer paired or the file holds no split for it: the
    /// crab opens on its single view, as it always has. A pane whose session
    /// the host has since lost says so in its own notice when its read fails.
    pub(crate) fn restore_remote_split(&mut self, host: &str, cx: &mut Context<Self>) {
        let paired = self.instances.get(host).is_some();
        let Some(saved) = remote_split::restorable(&self.remote_layouts, host, paired) else {
            return;
        };
        let Some(live) = saved.focus else {
            return;
        };
        let split = RemoteSplit::restore(host.to_string(), saved, |id| RemoteLeaf {
            transcript: RemoteTranscript::opening(id, String::new()),
            editor: self.new_remote_field(cx),
        });
        let parked: Vec<Uuid> = split.parked.keys().copied().collect();
        self.remote_split = Some(split);
        // The live pane opens through the panel's own door; every parked pane
        // reads its tail through the same read a follow tick takes.
        self.open_remote_session(live, String::new(), cx);
        for id in parked.iter().copied() {
            self.reload_remote_tail(id, cx);
        }
        logging::info(&format!(
            "gui remote layout: restored {} panes on {host}",
            parked.len() + 1
        ));
        cx.notify();
    }

    /// A parked pane's identity row: the session, the crab's model and its
    /// place, read from that pane's own facts. Text only: the chips act on the
    /// conversation holding the caret, and the first press on this pane gives
    /// it the caret and the live row with its doors.
    pub(crate) fn remote_parked_identity(&self, session: Option<Uuid>) -> AnyElement {
        let t = session.and_then(|id| self.remote_leaf(id));
        let title = t
            .map(|t| t.title.to_string())
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| "chat".to_string());
        let facts = t.and_then(|t| t.facts.as_ref());
        let model = remote_chrome_model(facts);
        let (cwd, branch) = remote_chrome_place(facts);
        let line = footer_parts(&title, &model, &cwd, &branch)
            .into_iter()
            .map(|part| part.text)
            .collect::<Vec<_>>()
            .join(" · ");
        div()
            .flex()
            .flex_row()
            .items_center()
            .w_full()
            .px(transcript::card_row_inset())
            .py_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .px(transcript::hover_pill_inset())
                    .text_xs()
                    .text_color(rgb(palette::current().text_faint))
                    .child(SharedString::from(line)),
            )
            .into_any_element()
    }

    /// Whether the open crab's conversations are split across panes.
    pub(crate) fn remote_split_open(&self) -> bool {
        self.remote_split
            .as_ref()
            .is_some_and(|split| split.is_split())
    }

    /// The open crab's split, laid out across the conversation column by the
    /// walk the local split draws with (#3407). A walk of its own drifted
    /// from that one: its nested column sat at content height over a dead
    /// band, and it drew no divider to drag. Here the panes are built and
    /// handed to `pane_element`, which owns the geometry, the slots, the
    /// measured areas and the dividers for both trees.
    pub(crate) fn remote_split_element(
        &mut self,
        width: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // The shares are clamped to the pixel floor against the area the last
        // frame painted, the same clamp `panes_body` runs on the local tree.
        let root_area = self.remote_split_areas.borrow().get(&Vec::new()).copied();
        if let Some([x0, y0, x1, y1]) = root_area
            && let Some(tree) = self
                .remote_split
                .as_mut()
                .filter(|split| split.is_split())
                .map(|split| &mut split.tree)
        {
            let span = match tree {
                PaneTree::Split { layout, .. } => {
                    if layout.is_stacked() {
                        y1 - y0
                    } else {
                        x1 - x0
                    }
                }
                PaneTree::Leaf { .. } => 0.0,
            };
            tree.normalize(span);
        }
        let Some((tree, live)) = self
            .remote_split
            .as_ref()
            .filter(|split| split.is_split())
            .map(|split| (split.tree.clone(), split.live))
        else {
            return div().into_any_element();
        };
        // Every pane is built before the walk, because the walk borrows the
        // window's state and a pane's builder needs it whole.
        let mut leaves: HashMap<Uuid, AnyElement> = HashMap::new();
        for session in tree.leaves() {
            let share = tree.leaf_width_share(session).unwrap_or(1.0);
            let span = if share < 1.0 {
                split_pane_width(width, false, share)
            } else {
                width
            };
            let pane = self.remote_pane_leaf(session, live, span, window, cx);
            leaves.insert(session, pane);
        }
        // The remote panes hold no `PaneView` and no window chrome: every
        // slot the local leaves read is empty, and each leaf comes from
        // `leaves`.
        let states = HashMap::new();
        let footers = HashMap::new();
        let mut chrome = HashMap::new();
        let mut tops = HashMap::new();
        let mut ctx = PanesCtx {
            chat: None,
            chat_session: None,
            chat_title: SharedString::from(""),
            states: &states,
            focus: None,
            areas: &self.remote_split_areas,
            entity: cx.entity().downgrade(),
            interactive: true,
            footers: &footers,
            chrome: &mut chrome,
            tops: &mut tops,
            drop: None,
            tree: SplitTree::Remote,
            leaves,
        };
        let mut path = Vec::new();
        let body = pane_element(&tree, &mut ctx, &mut path);
        // The column a local split sits in: it fills the conversation's slot
        // top to bottom and keeps the gutter a focus ring needs.
        div()
            .flex()
            .flex_col()
            .flex_1()
            .h_full()
            .min_w_0()
            .min_h_0()
            .px_4()
            .pt_3()
            .pb_4()
            .child(body)
            .into_any_element()
    }

    /// One pane of the remote split, drawn by the leaf builder the single
    /// remote view uses, in the frame a local pane wears: it takes the slack
    /// of the slot the walk gives it, and its ring says which pane is live.
    fn remote_pane_leaf(
        &mut self,
        id: Uuid,
        live: Uuid,
        width: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let leaf = (id != live).then_some(id);
        // A split pane takes its own span, never the single pane's centred
        // measure (#2586).
        let measure = chat_measure(width, true, None);
        let body = self.remote_leaf_element(leaf, measure, false, window, cx);
        let p = palette::current();
        // Where a dragged pane would land on this one, read here because the
        // band is drawn by the pane it covers (#2683, #3416).
        let landing = self
            .pane_drop
            .filter(|(target, _)| *target == id)
            .map(|(_, half)| half);
        let node = div()
            .id(SharedString::from(format!("remote-pane-{id}")))
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .rounded(px(transcript::MESSAGE_RADIUS))
            .border_1()
            .border_color(rgb(if leaf.is_none() { p.accent } else { p.panel_hi }))
            .overflow_hidden()
            // A press anywhere in a parked pane gives it the caret: its field,
            // its buttons and its follow all run from the live slot.
            .when_some(leaf, |d, id| {
                d.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _ev: &MouseDownEvent, _window, cx| {
                        this.focus_remote_leaf(id, cx);
                    }),
                )
            })
            .child(body)
            // Painted last, so the band covers the pane's rows (#2683).
            .when_some(landing, |d, half| d.child(drop_indicator(half)));
        // The local pane's drop target, on the remote tree (#3416): the move
        // goes through `drop_pane` and is written to the remote layout file.
        pane_drop_target(node, id, SplitTree::Remote, cx.entity().downgrade()).into_any_element()
    }
}
