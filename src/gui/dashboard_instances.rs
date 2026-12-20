//! Wiring for the instance strip: where the credentials are read, where a pick
//! lands, and the health probe loop.
//!
//! Kept out of `dashboard_rail.rs` because it answers a different question. The
//! rail lists the sessions of *this* crab; the strip decides which crab that is,
//! so the two only meet at the render pass, and mixing their state would make
//! "the rail is closed" and "the remote is offline" share a file.
//!
//! Two rules here:
//!
//! - **The disk is read on the UI thread exactly once**, when the window opens
//!   or after a pairing. `state/remote/instances.json` is a small file, but a
//!   read on every frame is how a rail refresh turns into a stall.
//! - **Probes run on the background executor and only the result comes back.**
//!   A remote that accepts the connection and then never answers must not be
//!   able to freeze a window, so every probe carries
//!   [`instance_client::PROBE_TIMEOUT`].

use super::*;
use crate::dashboard_topics::TopicSurface;
use crate::instance_strip::StripFrame;
use crate::instances::{GLYPH_MAX_CHARS, Health, Instances, glyph_is_picture, normalise_glyph};
use crate::menu;
use crate::remote_panel::{self, RemotePanelFrame};
use crate::topic_icons;
use crate::transcript;
use gpui::ScrollHandle;
use opencrabs::config::Config;
use opencrabs::db::models::Session;
use opencrabs::remote::events::Event as RemoteEvent;
use opencrabs::remote::instance_client::{self, Target};
use opencrabs::remote::instance_store::{InstanceStore, KnownInstance, now};
use opencrabs::remote::pairing::{CODE_TTL_SECS, PairingStore, Selection, TOKEN_TTL_SECS};
use opencrabs::remote::scopes::SCOPE_COWORK;
use opencrabs::ui_core::card::concentric_radius;
// The share facts moved to the library (#3450): the terminal picker mints
// invites from the same fns the card renders.
use opencrabs::remote::share::{
    HostAddrs, is_loopback_bind, pair_link, share_target, this_host_label,
};
use opencrabs::remote::tunnel;
use opencrabs::ui_core::crab_source::{CrabSource, NEW_SESSION_TITLE, RailPage};
use opencrabs::ui_core::palette::CrabPick;
use opencrabs::ui_core::scroll::{Follow, scrolled_from_top};
use std::collections::HashSet;

/// How often the probe loop wakes. Five seconds is the same cadence the
/// channel chip already pays, and it is the only clock the strip has: the
/// paint never asks for a probe, it only draws what the last one recorded.
const PROBE_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);

/// How many of a remote crab's sessions its rail lists.
const REMOTE_RAIL_ROWS: usize = 50;

/// How many rows of a remote conversation one read brings: the newest page.
const REMOTE_TAIL_ROWS: usize = 40;

/// How long a closed event stream waits before it is opened again: a host that
/// drops the socket at once must not be asked again twenty times a second.
const REMOTE_WATCH_RETRY: std::time::Duration = std::time::Duration::from_secs(3);

/// Drop the chat's own leaf when a crab swap closes the chat (#3361).
///
/// With no split the tree is just `Leaf(chat)`, kept so the next split has a
/// leaf to grow from. Left behind after the chat closed, it named a session no
/// pane draws, and the pick of that row read as a duplicate. A real split is
/// left alone: its other panes are views the human arranged.
pub(crate) fn release_chat_leaf(panes: &mut Option<PaneTree>, chat: uuid::Uuid) {
    if panes.as_ref().is_some_and(|tree| tree.leaves() == [chat]) {
        *panes = None;
    }
}

/// Which conversation a crab swap reopens on this machine (#3404).
///
/// A swap away from this crab closes the chat and parks its turn and draft
/// under the session, but the way back opened nothing: with a split up, the
/// chat's leaf still named the conversation and its pane came back empty. So
/// the session the chat held when this crab was left is filed in `parked`,
/// and the swap that lands on this crab again takes it back to reopen.
///
/// Only a swap that leaves THIS crab files anything: a paired crab's session
/// id means nothing in the local database, so a remote to remote swap keeps
/// the local one filed and reopens nothing. `leaving_local` and `to_local`
/// are never both true, the swap to the crab already on screen returns early.
pub(crate) fn swap_return_session(
    parked: &mut Option<uuid::Uuid>,
    leaving_local: bool,
    chat: Option<uuid::Uuid>,
    to_local: bool,
) -> Option<uuid::Uuid> {
    if leaving_local {
        *parked = chat;
    }
    if to_local { parked.take() } else { None }
}

/// Whether this poll tick repaints the window for the remote stream (#3308).
///
/// A streamed step only grows the live card, so it waits for the tick the
/// local spinner paints on (`busy_repaint_due`): every repaint walks the whole
/// window, and at one per 50 ms tick the composer had no frames left to echo
/// a keystroke. Anything that changes what the panel holds (an ended turn, a
/// tail reload, an approval card) is `urgent` and paints on the tick it came.
pub(crate) fn remote_stream_repaint_due(pending: bool, urgent: bool, tick: u64) -> bool {
    urgent || (pending && crate::busy_repaint_due(tick))
}

/// Whether the send follow loop re-reads the tail on this tick (#3308).
///
/// With an event stream open on the session, the stream already draws the
/// turn in the live card and asks for the tail itself when the turn ends. A
/// re-read every 3 s on top of it replaced the whole transcript state under a
/// live answer and forced a full relayout for rows that had not changed. With
/// no stream (an older crab, a socket that dropped) the re-read is still what
/// puts the answer on screen, every other tick as before.
pub(crate) fn follow_reads_tail(tick: u32, streamed: bool) -> bool {
    !streamed && tick.is_multiple_of(2)
}

/// Run one remote call on the shared runtime.
///
/// `reqwest` panics with *"there is no reactor running, must be called from the
/// context of a Tokio 1.x runtime"* when it is built outside one, and gpui's
/// background executor is not a Tokio runtime. It only looked fine because
/// nothing had paired yet: the panic fires on the first `pair`, and it
/// took the window down with it (2026-11-20 23:46Z).
///
/// This used to build a fresh current-thread runtime per call, and a fresh
/// `reqwest::Client` with it. Both were paid on every probe of every crab every
/// five seconds, and the client again on every fetch, which is why the strip
/// felt slow before any network latency was involved. The runtime now lives in
/// `remote::instance_client` and the client is the process-wide one, so the
/// cost is paid once (measured 21 Nov, P4 in `perf-switch.md`).
///
/// The call still runs off the UI thread: it is the background executor that
/// awaits this future, and `block_on` only drives it to completion.
fn on_remote_runtime<T, F>(call: F) -> anyhow::Result<T>
where
    F: std::future::Future<Output = anyhow::Result<T>>,
{
    instance_client::block_on(call)
}

impl Dashboard {
    /// Read `state/remote/instances.json` into the window's model.
    ///
    /// A missing file is an empty strip, not an error: a fresh install has no
    /// remotes and must not open with a red banner. A corrupt file is an
    /// error, and it is said out loud, because silently showing an empty strip
    /// when the owner paired three crabs is how a bug hides for a week.
    pub(crate) fn load_instances(&mut self, cx: &mut Context<Self>) {
        let store = InstanceStore::default_path();
        let store = InstanceStore::new(store);
        match store.load() {
            Ok(file) => {
                self.instances = Instances::from_file(&file);
                self.instance_error = None;
            }
            Err(e) => {
                logging::info(&format!("instances: could not read the store: {e:#}"));
                self.instances = Instances::default();
                self.instance_error = Some(SharedString::from(format!(
                    "instances: could not read the file ({e})"
                )));
            }
        }
        cx.notify();
    }

    /// Open a crab whether or not it is already the selection.
    ///
    /// The menu's "open" means open, not toggle: picking the crab you are
    /// already reading from a menu must not close it, which is the one thing a
    /// badge click does differently.
    pub(crate) fn instance_open(&mut self, host_id: &str, cx: &mut Context<Self>) {
        self.crab_switch(Some(host_id), cx);
    }

    /// Back to the local crab: the "this crab" row under the logo.
    pub(crate) fn instance_clear(&mut self, cx: &mut Context<Self>) {
        self.crab_switch(None, cx);
    }

    /// Take another crab, or this machine's own (`None`), and reread every
    /// per-crab store the window holds (#3250).
    ///
    /// The order is the point. The conversation on screen is left while the
    /// window still holds its crab, so a running turn is parked under its own
    /// session and the draft is filed there. Then the crab moves and the epoch
    /// with it, so a read still in flight for the old crab is dropped when it
    /// lands. Then every store the window read at boot is dropped and read
    /// again from the new crab: rows, pins, topics, parents, the closed set,
    /// icons and the usage view. A store the swap skipped would draw the old
    /// crab's grouping under the new crab's rows.
    ///
    /// A paired crab serves its sessions over A2A and nothing else yet, so on
    /// a remote the topic stores stay empty rather than keep this machine's,
    /// and the usage view says it is not on the wire.
    pub(crate) fn crab_switch(&mut self, to: Option<&str>, cx: &mut Context<Self>) {
        let target = match to {
            None => CrabSource::local(self.db_path.clone()),
            Some(host_id) => match self.instances.get(host_id) {
                Some(entry) => entry.crab(),
                None => return,
            },
        };
        if self.crab.host_id() == target.host_id() {
            return;
        }
        // The settings table is one machine's config (#3310), so a swap
        // leaves the rows on screen describing a crab the window no longer
        // holds. Close the modal rather than aim it at the new crab: its
        // rows were read from the old one, and a toggle would write the
        // new crab's config from them (#3370).
        if self.settings_open {
            self.close_settings(cx);
        }
        // Read before the leave closes the chat: the conversation on this crab
        // comes back when the window does (#3404).
        let reopen = swap_return_session(
            &mut self.swap_parked,
            self.crab.as_remote().is_none(),
            self.chat_state.session(),
            to.is_none(),
        );
        self.leave_conversation_for_swap(cx);
        // #3411: the grouped rail keeps every crab's card, so the switch carries
        // two small handovers between the crab being left and the one picked.
        // Leaving THIS machine for a paired crab: keep a still of the local
        // rail. The stores below are parked with the switch, and without the
        // still this crab's card would blank while a remote is open. The still
        // is sanitized, so no live mark claims activity the window cannot see.
        if self.crab.host_id().is_none() && target.host_id().is_some() && self.instance_rail {
            let frame = self.rail_frame(cx);
            if let Some(home) = frame.groups.as_ref().and_then(|g| g.first()) {
                let slice = &frame.rows[home.row_start..home.row_start + home.row_len];
                // A folded home card paints no rows: keep the last still then,
                // rather than replace a good list with an empty one. An empty
                // first sight is not a still either (#3496): storing it painted
                // the home card as `this crab 0` with no rows and hid the
                // switch-back notice.
                self.local_rail_snapshot = still_after_swap(self.local_rail_snapshot.take(), slice);
            }
        }
        // Leaving a paired crab: its freshly fetched list seeds the group
        // cache, so its card keeps the sessions the switch just read. The
        // host's pins ride with it (#3409), read from the store the switch
        // filled, so a pin does not leave the card with the window.
        if let Some(old) = self.instance_remote.take()
            && let RemoteState::Ready(sessions, parents) = old.state
        {
            let pins = self.sessions.favorites.clone();
            self.remote_group_pins.insert(old.host_id.clone(), pins);
            self.remote_group_sessions
                .insert(old.host_id, RemoteState::Ready(sessions, parents));
        }
        self.crab = target;
        // The crab the window holds always has its card unfolded: its sessions
        // are the ones on screen, and a folded card for the held crab would
        // hide the conversation the user just opened.
        let held_card = self.crab.host_id().map(str::to_string);
        self.crab_fold_set(held_card, false);
        // The remote field's microphone follows the crab on screen (#3322):
        // the STT chain that hears a take is assembled from the HOST's
        // `providers.stt`, so the field is told which machine it is sending
        // to. Set on the swap rather than when the field is built, because a
        // pair can be chosen after the field exists and swapped under it.
        let voice_crab = self.crab.as_remote().map(|_| self.crab.clone());
        self.remote_editor
            .update(cx, |editor, _| editor.set_voice_crab(voice_crab));
        self.crab_epoch = self.crab_epoch.wrapping_add(1);
        // Select mode and a forward picker opened on the crab being left count
        // its rows (#3412): neither may stay up over the next crab's panel.
        if self.msg_select_leaf.take().is_some() {
            self.msg_select.cancel();
        }
        if self
            .forward_source()
            .is_some_and(|source| self.remote_leaf(source).is_some())
        {
            self.forward_pick = None;
            self.forward_leaf = None;
            self.forward_query.clear();
            self.forward_cursor = None;
        }
        self.remote_transcript = None;
        // The split's panes are the crab being left's conversations (#3402).
        // The file still holds them, so coming back to that crab puts them
        // back; nothing parked here may be drawn under the next crab.
        self.remote_split = None;
        // The stream belonged to a conversation on the crab being left, and
        // so did every tool it was waiting on a yes for: an answer from here
        // would go to the new crab, which never asked.
        self.remote_watch = None;
        self.remote_watch_closed_at = None;
        self.remote_approvals.clear();
        self.remote_approval_painted = None;
        self.clear_crab_stores();
        match to {
            None => {
                self.instances.clear_selection();
                self.instance_remote = None;
                // Half-typed words belong to the crab they were typed for.
                // Keeping them would let Enter, pressed after coming back and
                // opening another crab, send one crab's draft to a different
                // machine.
                self.reset_remote_field(cx);
                // The conversation the swap away closed opens again through the
                // window's own door (#3404), which brings back the turn and the
                // draft parked under it and puts the chat on the leaf that still
                // names it, so a split comes back as it was arranged. The
                // caret and the screen stay where the human left them.
                if let Some(id) = reopen {
                    let screen = self.screen;
                    self.open_session_handing_back(id, false, cx);
                    self.screen = screen;
                    self.refocus_screen();
                }
                // And the keyboard goes back to this window's own composer:
                // the remote field is about to leave the tree. The focused
                // pane's field, not necessarily the window's: a split draws
                // one composer per leaf (#2610).
                let back = self.composer_entity(cx);
                back.update(cx, |editor, _| {
                    editor.focus_pending = true;
                });
            }
            Some(host_id) => {
                self.instances.select(host_id);
                self.instance_fetch_remote(host_id.to_string(), cx);
                // No still of this crab (the rail was closed, or the window
                // never held it): read its list off the local ledger, so its
                // card lists the sessions a click takes the window home to.
                if self.local_rail_snapshot.is_none() {
                    self.local_still_fetch(cx);
                }
                // The panes the last visit to this crab left, if it is still
                // paired and they still make a split (#3402).
                self.restore_remote_split(host_id, cx);
            }
        }
        self.refresh_rail(cx);
        self.refresh_topic_state(cx);
        self.reload_usage(cx);
        // Only when its screen is up: the panels are read on entry, and a
        // hidden screen reads again when the human opens it. What must not
        // happen is the panel keeping the snapshot of the crab just left.
        if self.screen == Screen::MissionControl {
            self.fetch_mission_control(cx);
        }
        // Likewise the skills screen (#3399): the new crab's list.
        if self.screen == Screen::Skills {
            self.open_skills(cx);
        }
        // And the organizer, back on its list (#3400): a detail or a picker
        // named a project or a session of the crab just left.
        if self.screen == Screen::Projects {
            self.open_projects(cx);
        }
        logging::info(&format!(
            "instances: swapped to {}",
            self.crab.host_id().unwrap_or("this crab")
        ));
        cx.notify();
    }

    /// Drop every per-crab store, so nothing the old crab said survives into
    /// the new crab's paint while its reads are in flight.
    fn clear_crab_stores(&mut self) {
        self.sessions.items.clear();
        self.sessions.favorites.clear();
        self.sessions.topics.clear();
        self.sessions.parents.clear();
        self.sessions.closed.clear();
        self.sessions.topic_icons.clear();
        self.sessions.topic_titles.clear();
        self.sessions.previews.clear();
        self.sessions.content_matches.clear();
        self.sessions.plan_progress.clear();
        self.sessions.selected = None;
        self.sessions.cursor = None;
        self.sessions.rail_menu = None;
        self.sessions.error = None;
        // The chip and the mission-control snapshot describe a MACHINE, not a
        // conversation: the old crab's line and its jobs stayed on screen
        // after a swap (#3316). Read again below when their screen is up.
        self.channel_chip = None;
        self.mc = None;
        self.mc_err = None;
        self.mc_loading = false;
        self.mc_notice = None;
        self.mc_nav.clamp(None);
        // The plan strip is a conversation's, and the conversation that left is
        // the other crab's (#3321). `plan_for` goes back to unknown so the next
        // frame resolves the strip against the crab now on screen instead of
        // keeping the document of the one just left.
        self.plan.set_remote_document(None);
        self.plan_for = None;
        // The roster of detached commands belongs to the crab that left too
        // (#3323): a build the other machine was running stayed on the strip
        // of this one after the pick, which is the same lie the chip told.
        self.remote_tasks.clear();
        self.remote_tasks_at = None;
        self.remote_tasks_error = None;
        self.remote_task_tails.clear();
        // The skills list is the crab's too (#3399): a pick from the old
        // crab's rows would send its prompt to the crab now on screen.
        self.skills_all.clear();
        self.skills_rows.clear();
        self.skills_err = None;
        // So is the project organizer (#3400): its ids are the old crab's
        // ledger, and an answer still in flight from it is turned away by
        // the generation.
        self.projects.next_generation();
        self.projects.loading = false;
        self.projects.rows.clear();
        self.projects.sessions.clear();
        self.projects.unassigned.clear();
        self.projects.assignable.clear();
        self.projects.selected_sessions.clear();
        self.projects.error = None;
        self.projects.notice = None;
        // And the Files card's list (#3367): it is the old crab's
        // conversation, which left with it, so an open Files screen goes back
        // to the chat rather than list a session the new crab never had.
        self.files.clear();
        self.files_for = None;
        self.files_err = None;
        if self.screen == Screen::Files {
            self.screen = Screen::Chat;
        }
        self.refresh_icon_images();
    }

    /// Close the conversation on screen before the window takes another crab.
    ///
    /// The transcript, the turn card and the draft all belong to the crab
    /// being left: keeping them up drew this machine's chat under a remote
    /// crab's name, and a send from that composer named a session the new crab
    /// has never seen. A turn still running is parked under its session, the
    /// way a conversation switch parks it, and the draft is filed under it
    /// too, so going back to this crab and that row returns both.
    fn leave_conversation_for_swap(&mut self, cx: &mut Context<Self>) {
        self.edit_row = None;
        let Some(from) = self.chat_state.session() else {
            return;
        };
        if self.turn.busy || !self.turn.live.is_empty() {
            self.stashed.insert(from, std::mem::take(&mut self.turn));
        } else {
            self.turn = Default::default();
        }
        self.metrics.pending.remove(&from);
        let draft = self.composer.editor.update(cx, |ed, cx| ed.take_draft(cx));
        self.composer.drafts.store(from, draft);
        self.composer
            .editor
            .update(cx, |ed, cx| ed.begin_conversation(cx));
        self.set_chat_session(None);
        // The chat's leaf leaves with the chat (#3361): a one-leaf tree still
        // naming `from` made the pick of that same row, back on this crab,
        // read as "already open in another pane" and open nothing. The swap
        // back reopens `from` (#3404), which grows the leaf again.
        release_chat_leaf(&mut self.panes, from);
        self.sync_composer_session(cx);
        self.chat_state.transcript.error = None;
        self.chat_state.transcript.turns = Vec::new();
        self.chat_state.transcript.rows = Vec::new();
        self.chat_state.transcript.hidden = 0;
        self.msg_menu = None;
        self.msg_menu_row = None;
        self.msg_menu_leaf = None;
        self.msg_select.cancel();
        self.forward_pick = None;
        self.forward_leaf = None;
        self.forward_query.clear();
        self.forward_cursor = None;
        logging::info(&format!("instances: left session {from} on a crab swap"));
    }

    /// Read the usage view again for the crab the window holds.
    ///
    /// The usage ledger is this machine's database; a paired crab does not
    /// serve its own over A2A yet, so on a remote the view says so instead of
    /// showing this machine's spend under another crab's name. The `pending`
    /// counter drops a read that a later one overtook.
    pub(crate) fn reload_usage(&mut self, cx: &mut Context<Self>) {
        self.pending += 1;
        // The ledger of the crab on screen (#3394): the host's own view for a
        // paired crab, where this used to refuse rather than read this
        // machine's spend.
        let pending = self.pending;
        let crab = self.crab.clone();
        let period = self.dash.period;
        cx.spawn(async move |this, cx| {
            let state = load_view(crab, period).await;
            this.update(cx, |this, cx| {
                if pending == this.pending {
                    this.state = state;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Close the remote view and keep the pairing.
    ///
    /// The panel's "desligar" is the one control a user reaches for when the
    /// other machine is off or slow, and it used to delete the stored crab: the
    /// next look needed a new code, minted on the far side, from a crab that
    /// might be the reason it did not answer. Closing the view and forgetting
    /// the crab are two different acts, so they are two different controls.
    pub(crate) fn instance_disconnect(&mut self, cx: &mut Context<Self>) {
        // Closing the view is going back to this machine's crab: the draft
        // goes with it, the pairing stays in the store.
        self.crab_switch(None, cx);
    }

    /// Open the badge's mark editor for one crab.
    pub(crate) fn instance_glyph_begin(
        &mut self,
        host_id: &str,
        label: &str,
        cx: &mut Context<Self>,
    ) {
        let current = self
            .instances
            .get(host_id)
            .and_then(|e| e.known.glyph.clone());
        self.instance_glyph = Some(GlyphForm::new(
            host_id.to_string(),
            label.to_string(),
            current,
        ));
        cx.notify();
    }

    /// Write the mark into the store, then into the strip.
    ///
    /// An empty field is not an error: it means "derive it again", and the
    /// record goes back to `None` so the initial follows the label the way it
    /// did before anyone typed anything.
    pub(crate) fn instance_glyph_submit(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.instance_glyph.clone() else {
            return;
        };
        let glyph = normalise_glyph(form.field.text());
        self.instance_glyph_write(&form.host_id, glyph, cx);
    }

    /// Apply one picture from the grid as the crab's mark.
    ///
    /// A pick is the whole act, the way it is in the topic prompt: the owner
    /// clicks a picture and the badge wears it. A grid that only moved the
    /// preview and waited for a second click is the two-step that made this
    /// feel unlike the topics (#3133).
    pub(crate) fn instance_glyph_pick(&mut self, stored: String, cx: &mut Context<Self>) {
        let Some(form) = self.instance_glyph.clone() else {
            return;
        };
        self.instance_glyph_write(&form.host_id, Some(stored), cx);
    }

    /// The one write both paths take: store first, then the strip's model, and
    /// the modal only closes once the disk took it.
    fn instance_glyph_write(
        &mut self,
        host_id: &str,
        glyph: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let store = InstanceStore::new(InstanceStore::default_path());
        match store.find(host_id) {
            Ok(Some(mut known)) => {
                known.glyph = glyph;
                if let Err(e) = store.upsert(known.clone()) {
                    self.instance_error = Some(SharedString::from(format!("icon: {e:#}")));
                    cx.notify();
                    return;
                }
                self.instances.upsert(known);
                self.instance_error = None;
                self.instance_glyph = None;
            }
            Ok(None) => {
                // The crab was forgotten from another window while the editor
                // was open. Saying so beats writing a mark nobody will see.
                self.instance_error =
                    Some(SharedString::from("that crab is no longer in the list"));
            }
            Err(e) => {
                self.instance_error = Some(SharedString::from(format!("icon: {e:#}")));
            }
        }
        cx.notify();
    }

    /// The mark editor's keyboard: Esc closes, Enter saves, everything else is
    /// text. No Tab, because there is one field and nothing to walk to.
    pub(crate) fn glyph_key(&mut self, ks: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        match ks.key.as_str() {
            "escape" => {
                self.instance_glyph = None;
                self.instance_error = None;
                cx.notify();
            }
            "enter" => self.instance_glyph_submit(cx),
            _ => {
                if let Some(edit) = text_field::editing_chord(
                    ks.key.as_str(),
                    ks.modifiers.control,
                    ks.modifiers.platform,
                    ks.modifiers.alt,
                    ks.modifiers.shift,
                ) {
                    self.apply_glyph_edit(edit, cx);
                    return true;
                }
                // `key_char` and not `key`: the latter is the key's name, so a
                // space would have inserted an "s". A space is whitespace and
                // the mark never keeps one, so it is dropped whole.
                let typed = if ks.key == "space" {
                    None
                } else {
                    ks.key_char.as_ref().and_then(|s| s.chars().next())
                };
                if let Some(ch) = typed.filter(|c| !c.is_control()) {
                    // A picture mark is a stored name, not characters. Typing
                    // over one starts a fresh mark instead of appending to the
                    // name, which would store a string that is neither a mark
                    // nor a picture.
                    let starts_fresh = self
                        .instance_glyph
                        .as_ref()
                        .is_some_and(|f| glyph_is_picture(f.field.text()));
                    if starts_fresh && let Some(form) = self.instance_glyph.as_mut() {
                        form.field = text_field::TextField::new();
                    }
                    // The cap is the field's, so a third character is simply
                    // not accepted: no message, nothing typed that will be cut.
                    let room = self
                        .instance_glyph
                        .as_ref()
                        .is_some_and(|f| f.field.text().chars().count() < GLYPH_MAX_CHARS);
                    if room && let Some(form) = self.instance_glyph.as_mut() {
                        form.field.insert_text(&ch.to_string());
                        cx.notify();
                    }
                }
            }
        }
        true
    }

    /// One editing chord in the mark field, clipboard included.
    fn apply_glyph_edit(&mut self, edit: text_field::TextFieldEdit, cx: &mut Context<Self>) {
        let Some(form) = self.instance_glyph.as_mut() else {
            return;
        };
        // The field can hold a whole picture name (`topic:crab_cli`), fourteen
        // characters in a field capped at two. Typing over one starts fresh
        // (see `glyph_key`); an editing chord that writes has to do the same,
        // or one backspace leaves `topic:crab_cl`, a name that resolves to no
        // icon and would be stored and painted raw. Movement, select-all and
        // copy keep the name on screen because none of them write.
        let writes = matches!(
            edit,
            text_field::TextFieldEdit::Backspace { .. }
                | text_field::TextFieldEdit::Delete { .. }
                | text_field::TextFieldEdit::DeleteToLineStart
                | text_field::TextFieldEdit::Cut
                | text_field::TextFieldEdit::Paste
        );
        if writes && glyph_is_picture(form.field.text()) {
            form.field = text_field::TextField::new();
        }
        match text_field::apply(&mut form.field, edit) {
            Some(text_field::ClipboardRequest::Write(text)) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            Some(text_field::ClipboardRequest::Read) => {
                if let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) {
                    let cut: String = text
                        .trim()
                        .chars()
                        .filter(|c| !c.is_whitespace() && !c.is_control())
                        .take(GLYPH_MAX_CHARS)
                        .collect();
                    form.field.insert_text(&cut);
                }
            }
            None => {}
        }
        cx.notify();
    }

    /// The crab the window holds, as the switch every sessions call goes
    /// through (#3245, #3250).
    pub(crate) fn crab(&self) -> CrabSource {
        self.crab.clone()
    }

    /// The crab the remote view is open on, as the switch its calls go
    /// through (#3245). `None` when no remote is open, or when the crab it
    /// names has since been forgotten.
    pub(crate) fn remote_crab(&self) -> Option<CrabSource> {
        let remote = self.instance_remote.as_ref()?;
        Some(self.instances.get(&remote.host_id)?.crab())
    }

    /// Whether the window is showing a remote crab rather than its own.
    pub(crate) fn instance_remote_open(&self) -> bool {
        self.instance_remote.is_some()
    }

    /// The open remote session's facts, when a crab's conversation is the one
    /// on screen (#3313). `None` for a local conversation, and while the crab
    /// is still answering: the footer then falls back to the local read, which
    /// is right for a window with no remote in front of it.
    pub(crate) fn remote_facts(&self) -> Option<&instance_client::RemoteFacts> {
        if !self.instance_remote_open() {
            return None;
        }
        self.remote_transcript.as_ref()?.facts.as_ref()
    }

    /// Whether the open crab's pairing may run the host's ledger writes
    /// (#3376). A pairing stored before the window kept its grant answers yes:
    /// the host is the gate, and its refusal is reported where it was pressed.
    pub(crate) fn remote_may_manage(&self) -> bool {
        self.instance_remote
            .as_ref()
            .and_then(|view| self.instances.get(&view.host_id))
            .is_none_or(|entry| entry.known.may_manage())
    }

    /// The open crab's rows as its rail holds them, or `None` when no crab is
    /// open (#3376). A crab still loading or that refused answers no rows.
    pub(crate) fn remote_rows(&self) -> Option<Vec<Session>> {
        match &self.instance_remote.as_ref()?.state {
            RemoteState::Ready(sessions, _) => Some(sessions.clone()),
            _ => Some(Vec::new()),
        }
    }

    /// The title a remote row is showing, when it has one (#3376).
    pub(crate) fn remote_row_title(&self, id: uuid::Uuid) -> Option<String> {
        match &self.instance_remote.as_ref()?.state {
            RemoteState::Ready(sessions, _) => sessions
                .iter()
                .find(|s| s.id == id)
                .and_then(|s| s.title.clone())
                .filter(|t| !t.is_empty()),
            _ => None,
        }
    }

    /// The selected crab's sessions as rail rows.
    ///
    /// `None` means "not looking at a remote", which leaves the local rail
    /// alone. `Some(rows)` may be empty, and an empty rail beside a crab that
    /// answered is the honest picture of a crab with no sessions.
    pub(crate) fn remote_rail_rows(&self) -> Option<Vec<rail_view::RailRow>> {
        let remote = self.instance_remote.as_ref()?;
        let (sessions, parents) = match &remote.state {
            RemoteState::Ready(sessions, parents) => (sessions, parents),
            // Loading and failed both leave the rail empty: a stale list beside
            // a crab that just refused the call would be a lie the paint cannot
            // take back.
            _ => return Some(Vec::new()),
        };
        let selected = self.remote_transcript.as_ref().map(|t| t.session_id);
        // The badge (#3323): what the crab's own roster says it is running, one
        // formatter with the strip and the terminal's footer so a build cannot
        // read three ways depending on which surface names it.
        let running = self.remote_rail_running();
        let mut rows = remote_rail_rows_of(
            sessions,
            parents,
            // The host's pins, read with its rows (#3409).
            &self.sessions.favorites,
            // The host's closed set, read back after a close (#3410).
            &self.sessions.closed,
            selected,
            &running,
            &self.rail_chips_expanded,
        );
        // Each row names the crab it came from (#3411).
        for row in &mut rows {
            row.host = Some(remote.host_id.clone());
        }
        Some(rows)
    }

    /// A crab card's fold in the grouped rail (#3411). This machine's card
    /// defaults to unfolded; a paired crab starts folded, so a freshly paired
    /// rail stays quiet until its card is asked for.
    pub(crate) fn crab_group_folded(&self, host: Option<&str>) -> bool {
        group_fold(&self.crab_folds, host)
    }

    /// Record one card's fold (#3411). Only a fold that differs from the
    /// card's default is kept: this machine unfolded, a paired crab folded.
    /// The layout file then holds the reader's choices, not an entry per crab.
    fn crab_fold_set(&mut self, host: Option<String>, folded: bool) {
        group_fold_store(&mut self.crab_folds, host, folded);
    }

    /// A card header was clicked: fold or unfold that crab's card (#3411).
    ///
    /// Unfolding a paired crab is what asks for its sessions. Nothing is
    /// fetched for a folded card, so a rail full of paired crabs costs no
    /// calls until the reader opens one.
    pub(crate) fn crab_group_toggle(&mut self, host: Option<String>, cx: &mut Context<Self>) {
        let folded = !self.crab_group_folded(host.as_deref());
        self.crab_fold_set(host.clone(), folded);
        if !folded {
            match host {
                Some(host_id) => self.remote_group_ensure_fetch(&host_id, cx),
                // Unfolding this crab's card while a paired one holds the
                // window reads its list fresh (#3496): the still was taken at
                // the switch, and sessions keep arriving here meanwhile.
                None if self.crab.host_id().is_some() => self.local_still_fetch(cx),
                None => {}
            }
        }
        self.persist_layout();
        cx.notify();
    }

    /// Read this machine's rail page while a paired crab holds the window
    /// (#3496), and keep it as the home card's still. Its rows are this
    /// crab's sessions, so a click on one is the way home: the pick of a
    /// local row under a remote switches back first. Off the UI thread, over
    /// the same `list_rail` the paired cards read. A failed read keeps the
    /// still there was; an answer that lands after the window came home is
    /// dropped, because the live list paints the card then.
    pub(crate) fn local_still_fetch(&mut self, cx: &mut Context<Self>) {
        let crab = CrabSource::local(self.db_path.clone());
        cx.spawn(async move |this, cx| {
            let result = crab
                .run("local-still", |crab| async move {
                    crab.list_rail(REMOTE_RAIL_ROWS).await
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.crab.host_id().is_none() {
                    return;
                }
                match result {
                    Ok(page) => {
                        let rows = local_still_of(&page);
                        let kept = this.local_rail_snapshot.take();
                        this.local_rail_snapshot = still_after_swap(kept, &rows);
                        cx.notify();
                    }
                    Err(e) => logging::info(&format!("instances: local still read failed: {e:#}")),
                }
            });
        })
        .detach();
    }

    /// What the grouped rail knows of one paired crab's sessions (#3411).
    ///
    /// The selected remote's own view overlays the cache: it is the list the
    /// switch just fetched, fresher than anything the group cache holds.
    pub(crate) fn remote_group_state(&self, host_id: &str) -> Option<RemoteState> {
        if let Some(remote) = self.instance_remote.as_ref()
            && remote.host_id == host_id
        {
            return Some(remote.state.clone());
        }
        self.remote_group_sessions.get(host_id).cloned()
    }

    /// One paired crab's sessions as rail rows, for its unfolded card (#3411).
    ///
    /// `selected` is the open remote conversation when this crab is the one
    /// the window holds, and `running` its roster's read (#3323). Both stay
    /// empty for any other crab: only the held crab paints live signals, and
    /// a card with no activity glyphs never claims work it cannot see.
    // The host's closed set (#3410) is the eighth, read beside its pins.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn remote_group_rows(
        &self,
        host_id: &str,
        sessions: &[Session],
        parents: &std::collections::HashMap<uuid::Uuid, uuid::Uuid>,
        pinned: &std::collections::HashSet<uuid::Uuid>,
        closed: &std::collections::HashSet<uuid::Uuid>,
        selected: Option<uuid::Uuid>,
        running: std::collections::HashMap<uuid::Uuid, SharedString>,
    ) -> Vec<rail_view::RailRow> {
        // A chip strip opens by a click (#3020), and only the held crab's rows
        // take one: any other card paints its chips folded.
        let folded = std::collections::HashMap::new();
        let expanded = if self.crab.host_id() == Some(host_id) {
            &self.rail_chips_expanded
        } else {
            &folded
        };
        remote_rail_rows_of(
            sessions, parents, pinned, closed, selected, &running, expanded,
        )
        .into_iter()
        .map(|mut row| {
            row.host = Some(host_id.to_string());
            row
        })
        .collect()
    }

    /// One paired crab's card rows, as its unfolded rail card paints them
    /// (#3411) and as the forward picker lists them (#3413): one builder, so
    /// the picker offers exactly the rows the card shows.
    ///
    /// The held crab's card reads the live signals and the stores the switch
    /// filled: its roster (#3323), the open conversation, its pins (#3409) and
    /// its closed set (#3410). Any other crab's card has no roster on the wire,
    /// selects nothing, reads the pins its own fetch brought and dims none.
    pub(crate) fn remote_group_card_rows(
        &self,
        host: &str,
        sessions: &[Session],
        parents: &std::collections::HashMap<uuid::Uuid, uuid::Uuid>,
    ) -> Vec<rail_view::RailRow> {
        let held = self.crab.host_id() == Some(host);
        let running = if held {
            self.remote_rail_running()
        } else {
            std::collections::HashMap::new()
        };
        let selected = if held {
            self.remote_transcript.as_ref().map(|t| t.session_id)
        } else {
            None
        };
        let pinned = if held {
            self.sessions.favorites.clone()
        } else {
            self.remote_group_pins
                .get(host)
                .cloned()
                .unwrap_or_default()
        };
        let closed = if held {
            self.sessions.closed.clone()
        } else {
            HashSet::new()
        };
        self.remote_group_rows(host, sessions, parents, &pinned, &closed, selected, running)
    }

    /// The title a paired crab's rail row carries, for the pick and the menu
    /// (#3411). Reads the same overlay the card paints, so opening from the
    /// menu lands on the conversation the row named.
    pub(crate) fn remote_group_title(&self, host_id: &str, id: uuid::Uuid) -> Option<String> {
        match self.remote_group_state(host_id)? {
            RemoteState::Ready(sessions, _) => sessions
                .iter()
                .find(|s| s.id == id)
                .and_then(|s| s.title.clone())
                .filter(|t| !t.is_empty()),
            _ => None,
        }
    }

    /// Which paired crab's list holds this session id, if any (#3411). The
    /// swipe gesture opens a row's menu without the row's host, so the menu
    /// resolves it here; a right-click already knows and never asks.
    pub(crate) fn remote_group_host_for(&self, id: uuid::Uuid) -> Option<String> {
        let holds = |state: &RemoteState| match state {
            RemoteState::Ready(sessions, _) => sessions.iter().any(|s| s.id == id),
            _ => false,
        };
        if let Some(remote) = self.instance_remote.as_ref()
            && holds(&remote.state)
        {
            return Some(remote.host_id.clone());
        }
        self.remote_group_sessions
            .iter()
            .find(|(_, state)| holds(state))
            .map(|(host_id, _)| host_id.clone())
    }

    /// Ask one paired crab for its sessions, for its unfolded card (#3411).
    ///
    /// Off the UI thread, like every remote call. The crab the window holds
    /// is skipped: its selected view is already fresher. A cached list, or a
    /// fetch already in flight, is not asked again, so an unfold never
    /// doubles a call. A crab that refused IS asked again when its card is
    /// reopened: the retry belongs to a deliberate click, not to the probe
    /// cadence. A first failure is kept and shown, never swallowed.
    pub(crate) fn remote_group_ensure_fetch(&mut self, host_id: &str, cx: &mut Context<Self>) {
        if matches!(
            self.remote_group_sessions.get(host_id),
            Some(RemoteState::Loading | RemoteState::Ready(..))
        ) {
            return;
        }
        if self.instance_remote.as_ref().map(|r| r.host_id.as_str()) == Some(host_id) {
            return;
        }
        self.remote_group_fetch(host_id.to_string(), true, cx);
    }

    /// One paired crab's session fetch (#3411). `mark_loading` is the first
    /// ask: the card says the list is in flight. A background refresh leaves
    /// the rows it already has on screen, and a failed refresh keeps that last
    /// answer rather than swap a good list for an error on every interval;
    /// only the first ask has nothing to fall back on, so its failure shows.
    fn remote_group_fetch(&mut self, host_id: String, mark_loading: bool, cx: &mut Context<Self>) {
        let Some(entry) = self.instances.get(&host_id) else {
            return;
        };
        let crab = entry.crab();
        if mark_loading {
            self.remote_group_sessions
                .insert(host_id.clone(), RemoteState::Loading);
        }
        cx.spawn(async move |this, cx| {
            let result = crab
                .run("remote-sessions", |crab| async move {
                    crab.list_rail(REMOTE_RAIL_ROWS).await
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                // A crab forgotten while the call was in flight has no card to
                // answer to: its entry goes away rather than paint a ghost.
                if this.instances.get(&host_id).is_none() {
                    this.remote_group_sessions.remove(&host_id);
                    this.remote_group_pins.remove(&host_id);
                    return;
                }
                match result {
                    Ok(page) => {
                        // The rail's page, the read the held crab's own list
                        // takes: a topic hangs off its parent as a chip (#3393)
                        // and the host's pins lead its card (#3409).
                        this.remote_group_pins.insert(host_id.clone(), page.pinned);
                        this.remote_group_sessions.insert(
                            host_id.clone(),
                            RemoteState::Ready(page.sessions, page.parents),
                        );
                        cx.notify();
                    }
                    Err(e) => {
                        let keep = !mark_loading
                            && matches!(
                                this.remote_group_sessions.get(&host_id),
                                Some(RemoteState::Ready(..))
                            );
                        if !keep {
                            this.remote_group_sessions
                                .insert(host_id.clone(), RemoteState::Failed(format!("{e:#}")));
                            cx.notify();
                        }
                    }
                }
            });
        })
        .detach();
    }

    /// "New conversation", wherever the window asks for it (#3133).
    ///
    /// With a crab open the conversation on screen is the other machine's, so a
    /// new one has to be there too. `/new` and Ctrl+N used to call the local
    /// `new_session` while the panel was drawing the remote, which created a
    /// session on this machine that nobody could see, left the panel exactly as
    /// it was, and read as a key that did nothing. The owner's words: "nao
    /// parece deixar criar novas sessoes".
    pub(crate) fn new_conversation(&mut self, cx: &mut Context<Self>) {
        if self.instance_remote_open() {
            self.instance_new_remote(cx);
            return;
        }
        self.new_session(cx);
    }

    /// A fresh conversation on the open crab (#3396).
    ///
    /// The local New, on the host: the session is created there first, with
    /// `session/create`, and then opened like any picked row, so the panel
    /// shows a real, empty session and every chip under it (folder, model,
    /// New topic, approvals) reads that session's id. The first send names it
    /// and lands in it.
    ///
    /// This used to only empty the panel and let the first send open a
    /// session on the host. The host did, but the window never learned which,
    /// so the panel stayed blank and the message never showed.
    pub(crate) fn instance_new_remote(&mut self, cx: &mut Context<Self>) {
        if !self.instance_remote_open() {
            return;
        }
        // A second New while one is on its way is the same New: the host
        // must not be left with two empty rows for one press repeated.
        if matches!(self.remote_new, Some(RemoteNew::Creating { .. })) {
            return;
        }
        self.reset_remote_field(cx);
        self.remote_new_then_send(Vec::new(), cx);
    }

    /// Create a session on the open crab, open it, then send `held` into it.
    ///
    /// The one door both a New and a send with no conversation on screen walk
    /// (#3396), the way the local composer queues a message and opens a
    /// session when none is open. The call runs on the crab's own runtime
    /// through [`CrabSource::run`] (#3378), never on this executor.
    ///
    /// While the create is in flight nothing can be sent anywhere else: the
    /// panel holds no transcript, and a send typed meanwhile joins `held`
    /// instead of going out with no session. A refusal is said in the panel,
    /// and the held words go back into the field.
    fn remote_new_then_send(&mut self, held: Vec<String>, cx: &mut Context<Self>) {
        if let Some(RemoteNew::Creating { held: waiting }) = self.remote_new.as_mut() {
            waiting.extend(held);
            return;
        }
        let Some(crab) = self.remote_crab() else {
            return;
        };
        let Some(host_id) = self.instance_remote.as_ref().map(|r| r.host_id.clone()) else {
            return;
        };
        let epoch = self.crab_epoch;
        self.remote_transcript = None;
        self.remote_new = Some(RemoteNew::Creating { held });
        self.remote_editor.update(cx, |editor, _| {
            editor.focus_pending = true;
        });
        cx.notify();

        cx.spawn(async move |this, cx| {
            let created = crab
                .run("remote-new", |crab| async move {
                    crab.create_session(None).await
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                // Landed for a crab the window has since left, or after the
                // reader picked a row: the empty session stays on the host,
                // a row the rail shows like any other, and the panel is not
                // pulled away from what the reader chose.
                let current = this.crab_epoch == epoch
                    && this
                        .instance_remote
                        .as_ref()
                        .is_some_and(|r| r.host_id == host_id);
                let held = match this.remote_new.take() {
                    Some(RemoteNew::Creating { held }) if current => held,
                    other => {
                        this.remote_new = other;
                        if current && created.is_ok() {
                            this.refresh_remote_rail(cx);
                        }
                        return;
                    }
                };
                match created {
                    Ok(id) => {
                        this.open_remote_session(id, NEW_SESSION_TITLE.to_string(), cx);
                        this.refresh_remote_rail(cx);
                        if !held.is_empty() {
                            this.send_remote_text(held.join("\n\n"), cx);
                        }
                    }
                    Err(e) => {
                        this.remote_new = Some(RemoteNew::Failed(SharedString::from(format!(
                            "could not open a new conversation: {e:#}"
                        ))));
                        this.give_back_held(held, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Put words a New was holding back into the remote field, after what
    /// the reader may have typed since: a typed message is never lost.
    fn give_back_held(&mut self, held: Vec<String>, cx: &mut Context<Self>) {
        if held.is_empty() {
            return;
        }
        let editor = self.remote_editor.clone();
        editor.update(cx, |editor, cx| {
            let mut text = held.join("\n\n");
            if !editor.content.trim().is_empty() {
                text.push_str("\n\n");
                text.push_str(&editor.content);
            }
            editor.restore_draft(text, cx);
            editor.focus_pending = true;
        });
    }

    /// Open one of the remote's sessions: fetch its transcript.
    pub(crate) fn open_remote_session(
        &mut self,
        session_id: uuid::Uuid,
        title: String,
        cx: &mut Context<Self>,
    ) {
        let Some(crab) = self.remote_crab() else {
            return;
        };
        // A pick while a New is on its way wins (#3396): the New lands as a
        // row on the rail, and words it was holding come back to the field.
        if let Some(RemoteNew::Creating { held }) = self.remote_new.take() {
            self.give_back_held(held, cx);
        }
        // With the crab's conversations split (#3402), a row some pane already
        // holds takes the caret there, and any other row moves the live pane,
        // the way a rail pick moves the local chat leaf.
        if self.remote_pick_lands_in_split(session_id, cx) {
            return;
        }
        // A pick or a forward belongs to the rows on screen (#2613, #3412):
        // the live pane's select mode and picker leave with its conversation,
        // the way the chat's do on a switch.
        let leaving = self.remote_transcript.as_ref().map(|t| t.session_id);
        if leaving.is_some() && self.msg_select_leaf == leaving {
            self.msg_select_leaf = None;
            self.msg_select.cancel();
        }
        if leaving.is_some() && self.forward_leaf == leaving {
            self.forward_pick = None;
            self.forward_leaf = None;
            self.forward_query.clear();
            self.forward_cursor = None;
        }
        self.remote_transcript = Some(RemoteTranscript::opening(session_id, title));
        cx.notify();

        cx.spawn(async move |this, cx| {
            // The turns are built here, on the background executor, not inside
            // `this.update` below. Building them parses markdown for every row
            // of the session, and a 216 KB session is tens of thousands of
            // blocks: doing that on the UI thread froze the window for the
            // whole parse, which is what "the switch takes ages" actually was
            // (measured 21 Nov, P4 in perf-switch.md). `TranscriptState` is
            // plain data with no `Rc` in it, so it crosses the executor
            // boundary intact.
            //
            // #3313: the facts travel with the rows, on the crab that owns the
            // session. A host that does not know `session/facts` fails only
            // this read: the transcript is what the reader came for, so its
            // error must not take the conversation down with it.
            let facts = crab
                .clone()
                .run("remote-facts", move |crab| async move {
                    crab.facts(session_id).await
                })
                .await
                .ok();
            // #3321: the plan strip follows the conversation on screen, and
            // over a paired crab that conversation's plan file sits in a path
            // only the host can derive. The document travels instead, read by
            // the host's own loader, so the strip here draws exactly what the
            // host's strip would.
            let plan_key = format!("{}:{session_id}", crab.host_id().unwrap_or_default());
            let plan = crab
                .clone()
                .run("remote-plan", move |crab| async move {
                    crab.plan_document(session_id).await
                })
                .await
                .ok()
                .flatten();
            let fetch = crab.run("remote-transcript", move |crab| async move {
                crab.transcript(session_id, REMOTE_TAIL_ROWS).await
            });
            let result = cx
                .background_executor()
                .spawn(async move {
                    let read = fetch.await?;
                    let title = read.title.unwrap_or_default();
                    let state = remote_panel::state_for(session_id, read.messages, read.reactions);
                    let has_rows = state.turns.iter().any(|t| !t.blocks.is_empty());
                    // The context rides with the rows: a send that does not
                    // carry it opens a new session on the far side, and the
                    // reply lands in a conversation this panel is not drawing
                    // (#3133).
                    Ok::<_, anyhow::Error>((title, read.context_id, state, has_rows))
                })
                .await;

            let _ = this.update(cx, |this, cx| {
                // The read lands on the pane that asked for it (#3402): the
                // live slot, or the pane it parked in when the caret moved to
                // another pane of the split before the host answered. The
                // plan strip draws the live pane's plan only.
                let live = this
                    .remote_transcript
                    .as_ref()
                    .is_some_and(|t| t.session_id == session_id);
                if live {
                    this.plan.set_remote_document(Some((plan_key, plan)));
                }
                match result {
                    Ok((title, context_id, state, has_rows)) => {
                        if let Some(transcript) = this.remote_leaf_mut(session_id) {
                            // The facts feed the remote panel's own gauge and
                            // the footer, never `self.ctx_max`: that field is
                            // the denominator for the LOCAL transcript, which
                            // stays on screen beside the crab's panel. Writing
                            // the crab's window into it would have rescaled a
                            // different conversation's gauge.
                            transcript.facts = facts.clone();
                            transcript.context_id = context_id;
                            // The host's title wins over the rail's: the list
                            // may be a minute old, and a rename in between is
                            // exactly what the banner would get wrong.
                            if !title.is_empty() {
                                transcript.title = SharedString::from(title);
                            }
                            // The whole remote session went through the
                            // transcript's own rules on the executor (see the
                            // spawn above): a seed and a compaction marker are
                            // not conversation, reasoning folds, a 40 KB answer
                            // is capped. This only installs the finished state,
                            // so the UI thread does no parsing at all.
                            transcript.state = state;
                            transcript.has_rows = has_rows;
                            transcript.notice = None;
                            // Opening a conversation lands on the newest row,
                            // like the local transcript does: a session that
                            // opened at the top read as a stale copy (#2698).
                            transcript.scroll.scroll_to_bottom();
                        }
                        this.fetch_remote_pictures(cx);
                    }
                    Err(e) => {
                        if let Some(transcript) = this.remote_leaf_mut(session_id) {
                            transcript.notice =
                                Some(SharedString::from(format!("could not read: {e:#}")));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Open one of the remote's sessions by id, under the title its row shows.
    ///
    /// The one door a picked row walks, whether it was picked in the rail or
    /// in the Seeker (#3377): the id names a session on the crab on screen, so
    /// the pick is a fetch there, never a local open of an id this window has
    /// never seen.
    pub(crate) fn open_remote_session_by_id(&mut self, id: uuid::Uuid, cx: &mut Context<Self>) {
        let title = self
            .instance_remote
            .as_ref()
            .and_then(|r| match &r.state {
                RemoteState::Ready(list, _) => list
                    .iter()
                    .find(|s| s.id == id)
                    .and_then(|s| s.title.clone()),
                _ => None,
            })
            .unwrap_or_default();
        self.open_remote_session(id, title, cx);
    }

    /// Re-read the remote session's tail and install it in place.
    ///
    /// The same read `open_remote_session` does, without rebuilding the panel:
    /// the scroll the reader holds and the context the next send needs both
    /// survive, so a follow tick does not yank the view to the top or fork the
    /// conversation (#3133). The follow loop is the only way a reply becomes
    /// visible at all, because A2A answers a send with a task id rather than
    /// with the words.
    pub(crate) fn reload_remote_tail(&mut self, session_id: uuid::Uuid, cx: &mut Context<Self>) {
        let Some(crab) = self.remote_crab() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            // #3313: the tail reload is also what refreshes the crab's facts.
            // A send can switch the pair (a fallback, a `/model` on the far
            // side) and moves the token count, so a gauge that only read the
            // facts on open froze at the numbers of the previous turn.
            let facts = crab
                .clone()
                .run("remote-facts", move |crab| async move {
                    crab.facts(session_id).await
                })
                .await
                .ok();
            // #3321: a plan the host just rewrote redraws on the next tail
            // read, the same way a local rewrite redraws on the next frame's
            // mtime check. The document arrives already parsed by the host's
            // own loader, and the value itself is the strip's cache key, so an
            // unchanged plan costs one parse and no repaint.
            let plan_key = format!("{}:{session_id}", crab.host_id().unwrap_or_default());
            let plan = crab
                .clone()
                .run("remote-plan", move |crab| async move {
                    crab.plan_document(session_id).await
                })
                .await
                .ok()
                .flatten();
            let fetch = crab.run("remote-transcript", move |crab| async move {
                crab.transcript(session_id, REMOTE_TAIL_ROWS).await
            });
            let result = cx
                .background_executor()
                .spawn(async move {
                    let read = fetch.await?;
                    let title = read.title.unwrap_or_default();
                    let state = remote_panel::state_for(session_id, read.messages, read.reactions);
                    let has_rows = state.turns.iter().any(|t| !t.blocks.is_empty());
                    Ok::<_, anyhow::Error>((title, read.context_id, state, has_rows))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                // The plan strip draws one conversation's plan: the live
                // pane's. A parked pane's read only refreshes its own rows.
                let live = this
                    .remote_transcript
                    .as_ref()
                    .is_some_and(|t| t.session_id == session_id);
                if live {
                    this.plan.set_remote_document(Some((plan_key, plan)));
                }
                // A spoken answer is asked for outside the borrow below, once
                // the rows are in: `speak_remote_answer` needs `this` whole.
                let mut speak_now = false;
                // The pane that asked, live or parked in a split (#3402).
                // Gone means the reader moved on: the read is dropped.
                let Some(transcript) = this.remote_leaf_mut(session_id) else {
                    return;
                };
                match result {
                    Ok((title, context_id, state, has_rows)) => {
                        // A failed facts read keeps what the window already
                        // knows: an older host that never had them stays
                        // without them rather than losing a good read.
                        if facts.is_some() {
                            transcript.facts = facts.clone();
                        }
                        // Judged from where the reader is, before the new rows
                        // land: content that grows moves the max offset and
                        // leaves the offset alone, so the follow survives
                        // growth and dies only when the reader scrolled up by
                        // hand (#2685).
                        let offset = scrolled_from_top(f32::from(transcript.scroll.offset().y));
                        let max = f32::from(transcript.scroll.max_offset().height);
                        let snap = transcript.follow.update(offset, max);
                        // The fresh rows go in under the reader's folds
                        // (#3381): a tail read every other follow tick used to
                        // replace the whole state and close the card the reader
                        // had just opened on the tool rows.
                        remote_panel::install(&mut transcript.state, state);
                        transcript.has_rows = has_rows;
                        // The rows of an ended turn are in: the live card
                        // steps aside so the answer is not drawn twice. Its
                        // fold and its gauge reading go with it, the way a
                        // local card's do: the next turn opens folded, and
                        // the newest answer's own prompt size takes the gauge.
                        let ended = transcript.live_done;
                        if ended {
                            transcript.live = transcript::LiveTurn::default();
                            transcript.live_done = false;
                            transcript.live_ctx = None;
                            transcript.state.live_expanded = false;
                        }
                        // #3322: the question was spoken and the turn has just
                        // ended, so the answer is read aloud now. Asked for
                        // here instead of on every tail read because a tail is
                        // re-read while the far side is still writing: speaking
                        // a half-written answer would read the first paragraph
                        // and stop.
                        if ended && transcript.spoken_wanted && !transcript.speaking {
                            transcript.spoken_wanted = false;
                            speak_now = true;
                        }
                        if snap {
                            transcript.scroll.scroll_to_bottom();
                        }
                        if !title.is_empty() {
                            transcript.title = SharedString::from(title);
                        }
                        // Only fill a context that was never known: the one a
                        // send adopted is the one the conversation lives in.
                        if transcript.context_id.is_none() {
                            transcript.context_id = context_id;
                        }
                        cx.notify();
                    }
                    Err(e) => {
                        transcript.notice =
                            Some(SharedString::from(format!("could not read: {e:#}")));
                        cx.notify();
                    }
                }
                this.fetch_remote_pictures(cx);
                if speak_now {
                    this.speak_remote_answer(session_id, cx);
                }
            });
        })
        .detach();
    }

    /// Bring over every picture the crab's rows on screen name and this window
    /// holds no copy of (#3403).
    ///
    /// A remote row names a file on the host, so its tile had nothing to paint
    /// and drew an empty picture glyph. `blob/fetch` hands over exactly the
    /// files the session's rows name; the copy lands under
    /// `remote_cache/<host>/` and is registered for the tile, which paints it
    /// through the same `thumbs::picture` a local attachment goes through.
    /// Each path is asked for once per host: a tail read runs every other
    /// follow tick, and a refusal ("not named", "too large", "gone") does not
    /// change between ticks.
    fn fetch_remote_pictures(&mut self, cx: &mut Context<Self>) {
        let Some(crab) = self.remote_crab() else {
            return;
        };
        let Some(host) = crab.host_id().map(str::to_string) else {
            return;
        };
        let Some(transcript) = self.remote_transcript.as_ref() else {
            return;
        };
        let session = transcript.session_id;
        let wanted: Vec<std::path::PathBuf> =
            transcript::attachment_paths_with_live(&transcript.state, &transcript.live)
                .into_iter()
                .map(std::path::PathBuf::from)
                .filter(|path| crate::editor::Attachment::for_display(path.clone()).is_image())
                .filter(|path| crate::thumbs::claim_remote_fetch(&host, path))
                .collect();
        if wanted.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            for source in wanted {
                let path = source.clone();
                let fetched = crab
                    .clone()
                    .run("remote-fetch", move |crab| async move {
                        crab.fetch_attachment(session, &path).await
                    })
                    .await;
                match fetched {
                    Ok(copy) => {
                        crate::thumbs::remember_remote_copy(&host, source, copy);
                        let _ = this.update(cx, |_, cx| cx.notify());
                    }
                    // The glyph stays and the reason goes to the log: a
                    // tile is not the place for "this session never named
                    // that file".
                    Err(e) => logging::info(&format!(
                        "remote picture: {} did not come over: {e:#}",
                        source.display()
                    )),
                }
            }
        })
        .detach();
    }

    /// Have the crab on screen read the answer it just wrote aloud (#3322).
    ///
    /// The host synthesizes with the voices it is configured with, keeps the
    /// clip beside its own rows and appends the marker to the answer, so the
    /// transcript carries a player across restarts. What arrives here is the
    /// bytes plus that path; they are cached under `remote_cache/<host>/`, the
    /// same store a fetched preview lands in, and played from the copy because
    /// the player needs a path this machine can open.
    ///
    /// A refusal is shown, not swallowed: no TTS on the crab, no scopes, a
    /// failed synthesis. The local window treats silence as normal (a text
    /// answer is still an answer), but a peer asked for this explicitly, and a
    /// take that got no voice back is something the reader has to be told.
    fn speak_remote_answer(&mut self, session_id: uuid::Uuid, cx: &mut Context<Self>) {
        let Some(crab) = self.remote_crab() else {
            return;
        };
        if let Some(t) = self.remote_leaf_mut(session_id) {
            t.speaking = true;
            cx.notify();
        }
        cx.spawn(async move |this, cx| {
            let answer = crab
                .run("remote-speak", move |crab| async move {
                    crab.speak_answer(session_id).await
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(t) = this.remote_leaf_mut(session_id) {
                    t.speaking = false;
                    if let Err(e) = &answer {
                        t.notice = Some(SharedString::from(format!("did not speak: {e:#}")));
                    }
                }
                if let Ok(path) = answer {
                    // The host appended the marker to its own answer, so a
                    // re-read is what puts the player under it here: without
                    // one the voice arrives and the transcript never shows a
                    // clip, which reads as the clip having failed.
                    this.reload_remote_tail(session_id, cx);
                    // And one playback, played once. The card's notice is left
                    // alone: it already says the crab spoke.
                    if let Err(e) = crate::voice_play::autoplay(&path) {
                        logging::info(&format!("remote voice reply: {e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Keep exactly one event stream open on the remote conversation on
    /// screen, and fold what it brought (#3250). Called once per poll tick.
    ///
    /// The stream is what makes a remote turn reason on screen: a step of the
    /// turn is folded into the panel's live card the way a local step is, and
    /// the end of the turn, a stop or a change the card cannot patch reads the
    /// tail again. A stream that closed is opened again after a pause, never in
    /// a loop, and leaving the conversation or the crab closes it.
    pub(crate) fn pump_remote_events(&mut self, cx: &mut Context<Self>) {
        // What the crab is running (#3323), read before the stream so the strip
        // above the remote composer is filled on the same frame the panel is.
        self.poll_remote_tasks(cx);
        let want = self.remote_transcript.as_ref().map(|t| t.session_id);
        let open_on = self.remote_watch.as_ref().map(|w| w.session_id());
        if open_on != want {
            self.remote_watch = None;
            let retry_due = self
                .remote_watch_closed_at
                .is_none_or(|at| at.elapsed() >= REMOTE_WATCH_RETRY);
            if let (Some(session), Some(remote), true) = (want, self.crab.as_remote(), retry_due) {
                self.remote_watch = Some(remote.watch(session));
                self.remote_watch_closed_at = None;
            }
        }
        let Some(watch) = self.remote_watch.as_ref() else {
            self.paint_remote_stream(false, cx);
            return;
        };
        let (events, open) = watch.drain();
        if !open {
            self.remote_watch = None;
            self.remote_watch_closed_at = Some(std::time::Instant::now());
        }
        // The approval card counts down (#3251): one repaint when the second
        // it shows changes, none while nothing waits.
        self.tick_remote_approval(cx);
        if events.is_empty() {
            self.paint_remote_stream(false, cx);
            return;
        }
        let Some(transcript) = self.remote_transcript.as_mut() else {
            logging::warn(&format!(
                "instances: {} event(s) arrived with no remote conversation open; not shown",
                events.len()
            ));
            return;
        };
        let session = transcript.session_id;
        let at = std::time::Instant::now();
        let mut reload = false;
        let mut urgent = false;
        let mut folded = false;
        for event in events {
            // A watch is opened for one session and the crab filters by it,
            // so another session's event is a crab misbehaving: said in the
            // log, never dropped without a word (#3251).
            if event.session_id() != session {
                logging::warn(&format!(
                    "instances: an event for session {} arrived on the watch of {session}; not shown",
                    event.session_id()
                ));
                continue;
            }
            match event {
                // The host's prompt size for the call that just answered, the
                // reading the local gauge takes from the same event (#3381).
                // `fold_live` has no gauge to put it on, so it lands here.
                RemoteEvent::Turn {
                    progress: opencrabs::brain::agent::ProgressEvent::TokenCount(count),
                    ..
                } => {
                    transcript.live_ctx = Some(u32::try_from(count).unwrap_or(u32::MAX));
                    folded = true;
                }
                // The host's follow-up offer (#3367) goes where the local
                // turn's goes (#2708): the per-session store the strip under
                // the last turn reads. The live card has no row for it, so
                // folding it there dropped it.
                RemoteEvent::Turn {
                    progress: opencrabs::brain::agent::ProgressEvent::SuggestedOptions(items),
                    ..
                } => {
                    agent_bridge::set_options(session, items);
                    urgent = true;
                }
                RemoteEvent::Turn { progress, .. } => {
                    crate::live_fold::fold_live(&mut transcript.live, progress, at);
                    folded = true;
                }
                // A turn that ended takes its approval cards with it: the
                // crab stopped waiting on them when the turn settled.
                RemoteEvent::TurnDone { .. } | RemoteEvent::TurnCancelled { .. } => {
                    transcript.live_done = true;
                    self.remote_approvals.turn_ended(session);
                    reload = true;
                }
                RemoteEvent::TurnFailed { message, .. } => {
                    transcript.live.notices.push(message);
                    transcript.live_done = true;
                    self.remote_approvals.turn_ended(session);
                    reload = true;
                }
                RemoteEvent::TranscriptChanged { .. } => reload = true,
                // A tool waits on a yes (#3251): the card in the panel asks,
                // and its answer goes back as `session/approval-answer`.
                event @ RemoteEvent::ApprovalRequested { .. } => {
                    if let Some((on, approval)) = opencrabs::ui_core::remote_approval::from_event(
                        &event,
                        std::time::Instant::now(),
                    ) {
                        let tool = approval.tool_name.clone();
                        urgent = true;
                        if self.remote_approvals.ask(on, approval) {
                            logging::info(&format!("instances: {tool} waits for an approval"));
                        }
                    }
                }
            }
        }
        if reload {
            self.reload_remote_tail(session, cx);
        }
        self.remote_paint_pending |= folded;
        self.paint_remote_stream(urgent || reload, cx);
    }

    /// Repaint for the remote stream when `remote_stream_repaint_due` says
    /// so (#3308). Called on every tick, events or not, because a step folded
    /// on an off tick must still reach the screen on the next due one.
    fn paint_remote_stream(&mut self, urgent: bool, cx: &mut Context<Self>) {
        if remote_stream_repaint_due(self.remote_paint_pending, urgent, self.poll_tick) {
            self.remote_paint_pending = false;
            cx.notify();
        }
    }

    /// Repaint the approval card when the second its countdown shows moved,
    /// and only then: a card that waits is the one thing on the panel that
    /// changes with no event behind it. A card whose wait ran out goes in the
    /// same pass, because the crab already denied that tool.
    fn tick_remote_approval(&mut self, cx: &mut Context<Self>) {
        let session = self.remote_transcript.as_ref().map(|t| t.session_id);
        let now = std::time::Instant::now();
        let shown = session.and_then(|session| {
            self.remote_approvals
                .shown(session, now)
                .map(|(card, _)| card.seconds_left(now))
        });
        if shown != self.remote_approval_painted {
            self.remote_approval_painted = shown;
            cx.notify();
        }
    }

    /// Stop the turn the remote panel follows: `tasks/cancel` on its task.
    /// The stream (or the follow loop) brings the end of the turn back.
    pub(crate) fn stop_remote_turn(&mut self, cx: &mut Context<Self>) {
        // A stop ends the offer too, the local stop's rule (#2708, #3367).
        if let Some(session) = self.remote_transcript.as_ref().map(|t| t.session_id) {
            agent_bridge::options_take(session);
            self.options_focus = None;
        }
        let Some(task_id) = self
            .remote_transcript
            .as_ref()
            .and_then(|t| t.following.clone())
        else {
            return;
        };
        let Some(crab) = self.remote_crab() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let result = crab
                .run("remote-stop", move |crab| async move {
                    crab.require_remote()?.stop_turn(&task_id).await
                })
                .await;
            if let Err(e) = result {
                let _ = this.update(cx, |this, cx| {
                    if let Some(t) = this.remote_transcript.as_mut() {
                        t.notice = Some(SharedString::from(format!("did not stop: {e:#}")));
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// The keys the remote panel still answers itself.
    ///
    /// The field is the chat's own `Editor` (#3133), so typing, editing chords,
    /// history, the emoji list and Enter all belong to it, and a send reaches
    /// the panel through its `Sent` event exactly as it reaches the chat. What
    /// is left here is the one key the field has no opinion about: Esc leaves
    /// the crab and goes back to this window's rail.
    ///
    /// This used to be a whole second keyboard: a `TextField`, a chord table
    /// and a character feed, re-deciding what the local composer already did.
    /// That is the shape of the owner's report: "parece quase que tu
    /// re-escreveste em vez de reutilizar o que ja existe".
    pub(crate) fn remote_key(&mut self, ks: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        if ks.key == "escape" {
            // Esc leaves the crab and goes back to this window's own rail.
            self.instance_clear(cx);
            return true;
        }
        false
    }

    /// Empty the remote field without touching the conversation.
    ///
    /// The field is an entity shared with the subscription `main` makes, so it
    /// is emptied in place rather than replaced: a fresh `Editor` would be a
    /// field the window's own listener is no longer subscribed to, and Enter in
    /// it would type into nothing.
    fn reset_remote_field(&mut self, cx: &mut Context<Self>) {
        self.remote_editor
            .update(cx, |editor, cx| editor.restore_draft(String::new(), cx));
    }

    /// The pairing form's keyboard: three fields, Tab between them, Enter to
    /// submit, Esc to give up. Returns whether the key was consumed.
    pub(crate) fn pair_key(&mut self, ks: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        let Some(busy) = self.instance_pairing.as_ref().map(|form| form.busy) else {
            return false;
        };
        if busy {
            // A submit in flight owns nothing: the answer comes back in the
            // form itself, and typing into a request already sent would lie.
            return true;
        }
        match ks.key.as_str() {
            "escape" => {
                self.instance_pairing = None;
                self.instance_error = None;
                cx.notify();
            }
            "enter" => self.instance_pair_submit(cx),
            "tab" => {
                if let Some(form) = self.instance_pairing.as_mut() {
                    let back = ks.modifiers.shift;
                    form.field = if back {
                        (form.field + 2) % 3
                    } else {
                        (form.field + 1) % 3
                    };
                }
                cx.notify();
            }
            _ => {
                if let Some(edit) = text_field::editing_chord(
                    ks.key.as_str(),
                    ks.modifiers.control,
                    ks.modifiers.platform,
                    ks.modifiers.alt,
                    ks.modifiers.shift,
                ) {
                    self.apply_pair_edit(edit, cx);
                    return true;
                }
                if ks.modifiers.control || ks.modifiers.platform || ks.modifiers.alt {
                    // A chord this field does not implement belongs to nobody
                    // here: swallowing it would eat a window shortcut.
                    return true;
                }
                let typed = if ks.key == "space" {
                    Some(' ')
                } else {
                    ks.key_char.as_ref().and_then(|s| s.chars().next())
                };
                if let Some(ch) = typed {
                    if let Some(form) = self.instance_pairing.as_mut() {
                        form.focused().insert_text(&ch.to_string());
                    }
                    cx.notify();
                }
            }
        }
        true
    }

    /// Apply one editing chord to the focused pairing field, clipboard
    /// included, exactly as the composer does.
    fn apply_pair_edit(&mut self, edit: text_field::TextFieldEdit, cx: &mut Context<Self>) {
        let Some(form) = self.instance_pairing.as_mut() else {
            return;
        };
        let in_url = form.field == 0;
        match text_field::apply(form.focused(), edit) {
            Some(text_field::ClipboardRequest::Write(text)) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            Some(text_field::ClipboardRequest::Read) => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    // A pasted pairing link fills both fields at once, which is
                    // the whole reason the other crab prints one.
                    if in_url && form.absorb_link(&text) {
                        cx.notify();
                        return;
                    }
                    form.focused().insert_text(&text);
                }
            }
            None => {}
        }
        cx.notify();
    }

    /// The pairing modal: the URL the other crab announces, the code it printed
    /// and a name for the strip. Nothing touches the network until Enter.
    pub(crate) fn instance_pair_modal(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(form) = self.instance_pairing.clone() else {
            return div().into_any_element();
        };
        let shown = palette::current();
        let mut body: Vec<AnyElement> = Vec::new();
        for (index, (label, field)) in form.fields().iter().enumerate() {
            let here = form.field == index;
            // The same span split the composer and the topic prompt use: the
            // window never slices a string, the core does.
            let (before, selected, after) = field.render_spans();
            // A field that only Tab can reach is a field half the owners never
            // find: the form printed three boxes that looked editable and
            // ignored the mouse entirely (2026-11-21, Daniel: "no ecra de
            // adicionar crab nao consigo carregar com o rato noutros inputs").
            // Clicking a row now moves the caret there, exactly like Tab.
            let focus_here = cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
                if let Some(form) = this.instance_pairing.as_mut() {
                    form.field = index;
                }
                cx.notify();
            });
            body.push(
                div()
                    .id(SharedString::from(format!("instance-pair-field-{index}")))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .cursor_pointer()
                    .on_click(focus_here)
                    .child(
                        div()
                            .text_size(rems(0.6875))
                            .text_color(rgb(if here {
                                shown.text_normal
                            } else {
                                shown.text_faint
                            }))
                            .child(SharedString::from(*label)),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            // A pasted tunnel URL is longer than the card is
                            // wide. The field is one line, clipped at its own
                            // border: a flex row with no clip drew the tail
                            // past the border and over the card's edge (#3251).
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .flex()
                            .flex_row()
                            .items_center()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .bg(rgb(shown.panel))
                            .border_1()
                            .border_color(rgb(if here { shown.accent } else { shown.track }))
                            .text_size(rems(0.8125))
                            .text_color(rgb(if field.is_empty() {
                                shown.text_faint
                            } else {
                                shown.text
                            }))
                            // A field with nothing in it and no caret on it is
                            // a hole in the form, so it says what it wants.
                            .when(field.is_empty() && !here, |d| {
                                d.child(SharedString::from(match index {
                                    0 => "https://… or the opencrabs://pair link",
                                    1 => "8 characters",
                                    _ => "the other crab's name",
                                }))
                            })
                            .child(SharedString::from(before.to_string()))
                            .when(!selected.is_empty(), |d| {
                                d.child(
                                    div()
                                        .bg(rgb(shown.selection))
                                        .child(SharedString::from(selected.to_string())),
                                )
                            })
                            .when(here, |d| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .w(px(1.5))
                                        .h(rems(1.0))
                                        .bg(rgb(shown.accent)),
                                )
                            })
                            .child(SharedString::from(after.to_string())),
                    )
                    .into_any_element(),
            );
        }
        if let Some(err) = &self.instance_error {
            body.push(
                div()
                    .text_size(rems(0.75))
                    .text_color(rgb(shown.warn))
                    .child(err.clone())
                    .into_any_element(),
            );
        }
        let submit = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
            this.instance_pair_submit(cx);
        });
        body.push(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .when(form.busy, |d| d.opacity(0.6))
                .child(
                    div()
                        .id("instance-pair-submit")
                        .px_3()
                        .py_1()
                        .rounded_md()
                        .when(!form.busy, |d| d.cursor_pointer())
                        .bg(rgb(shown.accent))
                        .text_size(rems(0.75))
                        .text_color(rgb(shown.bg))
                        .child(SharedString::from(if form.busy {
                            "pairing…"
                        } else {
                            "pair"
                        }))
                        .on_click(submit),
                )
                .into_any_element(),
        );

        let dismiss = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
            this.instance_pairing = None;
            this.instance_error = None;
            cx.notify();
        });
        modal_shell::render(
            modal_shell::ModalView {
                id: "instance-pair-modal",
                title: "Pair a crab".to_string(),
                subtitle: "the other crab shows the URL and a one-time code".to_string(),
                actions: None,
                header_close: true,
                body: div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(body)
                    .into_any_element(),
                footer: Some(
                    modal_shell::footer("tab fields · enter pairs · esc closes".to_string())
                        .into_any_element(),
                ),
                width: 26.0 * self.rem,
                max_height: 26.0 * self.rem,
            },
            dismiss,
        )
        .into_any_element()
    }

    /// Open a paired crab's card for its new address.
    pub(crate) fn instance_repoint_begin(&mut self, host_id: &str, cx: &mut Context<Self>) {
        let Some(entry) = self.instances.get(host_id) else {
            return;
        };
        self.instance_error = None;
        self.instance_repoint = Some(RepointForm {
            host_id: host_id.to_string(),
            label: entry.label().to_string(),
            field: TextField::from_text(entry.url()),
            busy: false,
        });
        cx.notify();
    }

    /// The new-address field's keys: Enter checks, Esc closes, the rest edits.
    pub(crate) fn repoint_key(&mut self, ks: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        let Some(busy) = self.instance_repoint.as_ref().map(|form| form.busy) else {
            return false;
        };
        if busy {
            // The check is in flight; its answer comes back in the card.
            return true;
        }
        match ks.key.as_str() {
            "escape" => {
                self.instance_repoint = None;
                self.instance_error = None;
                cx.notify();
            }
            "enter" => self.instance_repoint_submit(cx),
            _ => {
                if let Some(edit) = text_field::editing_chord(
                    ks.key.as_str(),
                    ks.modifiers.control,
                    ks.modifiers.platform,
                    ks.modifiers.alt,
                    ks.modifiers.shift,
                ) {
                    let Some(form) = self.instance_repoint.as_mut() else {
                        return true;
                    };
                    match text_field::apply(&mut form.field, edit) {
                        Some(text_field::ClipboardRequest::Write(text)) => {
                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                        }
                        Some(text_field::ClipboardRequest::Read) => {
                            if let Some(text) =
                                cx.read_from_clipboard().and_then(|item| item.text())
                            {
                                form.field.insert_text(text.trim());
                            }
                        }
                        None => {}
                    }
                    cx.notify();
                    return true;
                }
                if ks.modifiers.control || ks.modifiers.platform || ks.modifiers.alt {
                    return true;
                }
                // An address has no spaces, so the space key types nothing.
                let typed = if ks.key == "space" {
                    None
                } else {
                    ks.key_char.as_ref().and_then(|s| s.chars().next())
                };
                if let Some(ch) = typed.filter(|c| !c.is_control())
                    && let Some(form) = self.instance_repoint.as_mut()
                {
                    form.field.insert_text(&ch.to_string());
                    cx.notify();
                }
            }
        }
        true
    }

    /// Check the new address off the UI thread and keep it only when the crab
    /// there answers this crab's credential with this crab's host id.
    pub(crate) fn instance_repoint_submit(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.instance_repoint.as_mut() else {
            return;
        };
        if form.busy {
            return;
        }
        let url = form.field.trimmed().to_string();
        let Some(known) = self
            .instances
            .get(&form.host_id)
            .map(|entry| entry.known.clone())
        else {
            return;
        };
        form.busy = true;
        self.instance_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    on_remote_runtime(async {
                        opencrabs::remote::instance_store::repoint(&known, &url).await
                    })
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(moved) => {
                        let store = InstanceStore::new(InstanceStore::default_path());
                        if let Err(e) = store.replace_confirmed(moved.clone()) {
                            this.instance_error = Some(SharedString::from(format!(
                                "new address: could not save: {e:#}"
                            )));
                            if let Some(form) = this.instance_repoint.as_mut() {
                                form.busy = false;
                            }
                            cx.notify();
                            return;
                        }
                        let host_id = moved.host_id.clone();
                        this.instances.upsert(moved);
                        this.instance_repoint = None;
                        // The crab the window holds moved: its calls go to the
                        // new address from here on, and the list is read there.
                        if this.crab.host_id() == Some(host_id.as_str())
                            && let Some(entry) = this.instances.get(&host_id)
                        {
                            this.crab = entry.crab();
                            this.instance_fetch_remote(host_id, cx);
                        }
                    }
                    Err(e) => {
                        this.instance_error =
                            Some(SharedString::from(format!("new address: {e:#}")));
                        if let Some(form) = this.instance_repoint.as_mut() {
                            form.busy = false;
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// A paired crab's card for its new address: one field, one check.
    pub(crate) fn instance_repoint_modal(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(form) = self.instance_repoint.clone() else {
            return div().into_any_element();
        };
        let shown = palette::current();
        let (before, selected, after) = form.field.render_spans();
        let submit = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
            this.instance_repoint_submit(cx);
        });
        let dismiss = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
            this.instance_repoint = None;
            this.instance_error = None;
            cx.notify();
        });
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_size(rems(0.6875))
                    .text_color(rgb(shown.text_faint))
                    .child(SharedString::from(
                        "the new address must accept this crab's credential and respond as that crab",
                    )),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .flex_row()
                    .items_center()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(rgb(shown.panel))
                    .border_1()
                    .border_color(rgb(shown.accent))
                    .text_size(rems(0.8125))
                    .text_color(rgb(shown.text))
                    .when(form.field.is_empty(), |d| {
                        d.child(
                            div()
                                .text_color(rgb(shown.text_faint))
                                .child(SharedString::from("https://…")),
                        )
                    })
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
                            .h(rems(1.0))
                            .bg(rgb(shown.accent)),
                    )
                    .child(SharedString::from(after.to_string())),
            )
            .when_some(self.instance_error.clone(), |d, err| {
                d.child(
                    div()
                        .text_size(rems(0.75))
                        .text_color(rgb(shown.warn))
                        .child(err),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .when(form.busy, |d| d.opacity(0.6))
                    .child(
                        div()
                            .id("instance-repoint-submit")
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .when(!form.busy, |d| d.cursor_pointer())
                            .bg(rgb(shown.accent))
                            .text_size(rems(0.75))
                            .text_color(rgb(shown.bg))
                            .child(SharedString::from(if form.busy {
                                "confirming…"
                            } else {
                                "change"
                            }))
                            .on_click(submit),
                    ),
            )
            .into_any_element();
        modal_shell::render(
            modal_shell::ModalView {
                id: "instance-repoint-modal",
                title: "New address".to_string(),
                subtitle: form.label.clone(),
                actions: None,
                header_close: true,
                body,
                footer: Some(
                    modal_shell::footer("enter confirms · esc closes".to_string())
                        .into_any_element(),
                ),
                width: 26.0 * self.rem,
                max_height: 16.0 * self.rem,
            },
            dismiss,
        )
        .into_any_element()
    }

    /// The badge's mark editor: one field, one save.
    ///
    /// A modal and not a menu of preset letters: the whole point is that the
    /// owner picks the mark, and "the first letter of my other crab's name" is
    /// exactly the collision this exists to fix.
    pub(crate) fn instance_glyph_modal(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(form) = self.instance_glyph.clone() else {
            return div().into_any_element();
        };
        let shown = palette::current();
        let (before, selected, after) = form.field.render_spans();
        let typed = form.field.text().chars().count();
        // The badge previews what the field holds: a picture when the mark is
        // one, the characters otherwise.
        let preview: AnyElement = match normalise_glyph(form.field.text()) {
            Some(mark) => match topic_icons::tab_icon(&mark, 1.5) {
                Some(picture) => picture,
                None => div()
                    .text_size(rems(0.875))
                    .text_color(rgb(shown.text_title))
                    .child(SharedString::from(mark))
                    .into_any_element(),
            },
            None => div()
                .text_size(rems(0.875))
                .text_color(rgb(shown.text_title))
                .child(SharedString::from("?"))
                .into_any_element(),
        };
        // The same pack the topic prompt shows (#3133): a crab's badge and a
        // topic's tab wear one set, so picking here is picking there. A pick
        // applies at once, which is what "igual aos topics" means.
        let families: Vec<(&'static str, Vec<Stateful<Div>>)> = topic_icons::TOPIC_FAMILIES
            .iter()
            .map(|&(caption, prefix)| {
                let cells: Vec<Stateful<Div>> = topic_icons::family_icons(prefix)
                    .map(|(name, bytes)| {
                        let pick = cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
                            this.instance_glyph_pick(topic_icons::store_name(name), cx);
                        });
                        div()
                            .id(SharedString::from(format!("instance-glyph-icon-{name}")))
                            .p_1()
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .hover(|d| d.bg(rgb(palette::current().panel_hi)))
                            .on_click(pick)
                            .child(topic_icons::picture(bytes, 3.0))
                    })
                    .collect();
                (caption, cells)
            })
            .collect();
        let submit = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
            this.instance_glyph_submit(cx);
        });
        let dismiss = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
            this.instance_glyph = None;
            this.instance_error = None;
            cx.notify();
        });
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_size(rems(0.6875))
                    .text_color(rgb(shown.text_faint))
                    .child(SharedString::from(format!(
                        "the icon of {} in the left column: a letter (up to {GLYPH_MAX_CHARS} characters, empty goes back to the initial) or an image below",
                        form.label
                    ))),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .w(rems(2.0))
                            .h(rems(2.0))
                            .rounded_md()
                            .bg(rgb(shown.panel_hi))
                            .border_1()
                            .border_color(rgb(shown.accent))
                            .child(preview),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .bg(rgb(shown.panel))
                            .border_1()
                            .border_color(rgb(shown.accent))
                            .text_size(rems(0.8125))
                            .text_color(rgb(shown.text))
                            .when(form.field.is_empty(), |d| {
                                d.child(
                                    div()
                                        .text_color(rgb(shown.text_faint))
                                        .child(SharedString::from("ex.: L, 7, 🇵🇹")),
                                )
                            })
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
                                    .h(rems(1.0))
                                    .bg(rgb(shown.accent)),
                            )
                            .child(SharedString::from(after.to_string())),
                    ),
            )
            // The pack, the same one the topic prompt shows (#3133). A pick
            // applies at once: the modal closes with the mark written, which
            // is what picking an icon in the topic prompt does.
            .child(
                div()
                    .text_size(rems(0.6875))
                    .text_color(rgb(shown.text_faint))
                    .child(SharedString::from("or pick an image")),
            )
            .child(
                div()
                    .id("instance-glyph-grid")
                    .max_h(rems(11.0))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(families.into_iter().map(|(caption, cells)| {
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(rems(0.625))
                                    .text_color(rgb(shown.text_faint))
                                    .child(SharedString::from(caption)),
                            )
                            .child(div().flex().flex_row().flex_wrap().gap_1().children(cells))
                    })),
            )
            .when(typed >= GLYPH_MAX_CHARS, |d| {
                d.child(
                    div()
                        .text_size(rems(0.6875))
                        .text_color(rgb(shown.text_faint))
                        .child(SharedString::from("full: remove a letter to change it")),
                )
            })
            .when_some(self.instance_error.clone(), |d, err| {
                d.child(
                    div()
                        .text_size(rems(0.75))
                        .text_color(rgb(shown.warn))
                        .child(err),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("instance-glyph-save")
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(rgb(shown.accent))
                            .text_size(rems(0.75))
                            .text_color(rgb(shown.bg))
                            .child(SharedString::from("save"))
                            .on_click(submit),
                    )
                    .child(
                        div()
                            .text_size(rems(0.6875))
                            .text_color(rgb(shown.text_faint))
                            .child(SharedString::from(
                                "enter saves · esc closes · empty goes back to the initial",
                            )),
                    ),
            )
            .into_any_element();
        modal_shell::render(
            modal_shell::ModalView {
                id: "instance-glyph-modal",
                title: "Badge icon".to_string(),
                subtitle: form.label.clone(),
                actions: None,
                header_close: true,
                body,
                footer: None,
                width: 22.0 * self.rem,
                // Tall enough for the two families the pack ships and the
                // field above them; the grid scrolls past that (#3133).
                max_height: 30.0 * self.rem,
            },
            dismiss,
        )
        .into_any_element()
    }

    /// The panel column: the banner, the transcript and the remote composer.
    ///
    /// The single remote view is the live pane of [`Self::remote_leaf_element`]
    /// (#3402): one builder draws it and every pane of a remote split.
    pub(crate) fn remote_panel_element(
        &mut self,
        measure: f32,
        centred: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.remote_leaf_element(None, measure, centred, window, cx)
    }

    /// One remote pane: the banner, the transcript and the remote composer.
    ///
    /// `leaf` is `None` for the live slot (the conversation the panel's own
    /// transcript, field, stream and follow serve) and `Some(id)` for a pane
    /// parked in a remote split (#3402). Both go through this one builder and
    /// the same `remote_panel::view`, so a parked pane is the same product as
    /// the live one; the caret moving onto it swaps it into the live slot.
    ///
    /// `centred` is the same fact the local conversation is laid out by
    /// (`chat_measure_px < primary_width`): a single pane draws at a readable
    /// measure and centres it, a split pane keeps its own span. Without it the
    /// remote stretched across the whole pane while the local chat sat on a
    /// 760 px column, so the two screens had different axes and the remote read
    /// as a different product. The owner's words: "nao parece estar centrado
    /// como o chat normal".
    pub(crate) fn remote_leaf_element(
        &mut self,
        leaf: Option<uuid::Uuid>,
        measure: f32,
        centred: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.instance_remote.is_none() {
            return div().into_any_element();
        }
        let live = leaf.is_none();
        // The conversation this pane draws: the live slot's, or the one the
        // pane parked.
        let session = match leaf {
            Some(id) => Some(id),
            None => self.remote_transcript.as_ref().map(|t| t.session_id),
        };
        // The pane a close takes out of a split: this one, even while its live
        // slot waits on a New and names no session yet.
        let pane = leaf.or_else(|| {
            self.remote_split
                .as_ref()
                .filter(|split| split.is_split())
                .map(|split| split.live)
        });
        // Re-arm the follow on every pass, the way a split leaf does in
        // `PaneView::snap_if_following`. One snap at the moment the state is
        // installed is not enough: the layout that follows can leave the newest
        // row a few pixels past the box, and the reader then sits one row short
        // of the bottom for the rest of the conversation. Only the reader's own
        // scroll up releases it, so a reader parked in history keeps their place
        // (#2698).
        if let Some(t) = session.and_then(|id| self.remote_leaf_mut(id)) {
            let offset = scrolled_from_top(f32::from(t.scroll.offset().y));
            let max = f32::from(t.scroll.max_offset().height);
            if t.follow.update(offset, max) {
                t.scroll.scroll_to_bottom();
            }
        }
        // What only the live pane carries: the approval card, the popup over
        // its field, the identity row whose chips act on the conversation the
        // caret is in, and the plan strip, which draws one plan. A parked pane
        // names its own identity without the doors; its first click makes it
        // the live pane and gives them back.
        // A tool the far side waits on a yes for (#3251), between the
        // conversation and the composer, where the reader already looks.
        let approval = if live {
            self.remote_approval_row(cx)
        } else {
            None
        };
        // The composer chrome the chat draws, from the same builders (#3365).
        // Each input already follows the crab on screen: the identity row
        // reads its facts and its chips act on it (#3311, #3312, #3313), and
        // the plan document is the host's own, installed by the tail read.
        let popup = if live {
            composer_chrome::popup(self.remote_editor.read(cx), self.topic_draft.is_none())
        } else {
            None
        };
        // The messages waiting on this pane's conversation, drawn by the strip
        // every local composer draws (#3365).
        let expanded = self.composer.queue_expanded;
        let queue = session.and_then(|id| {
            composer_chrome::queue_card(
                &agent_bridge::queue_snapshot(id),
                expanded,
                SharedString::from(format!("queue-strip-remote-{id}")),
                false,
                cx.listener(|this: &mut Self, _: &MouseDownEvent, _, cx| {
                    this.composer.queue_expanded = !this.composer.queue_expanded;
                    cx.notify();
                }),
            )
        });
        let identity = if live {
            self.identity_footer(cx)
        } else {
            self.remote_parked_identity(session)
        };
        // The offer waiting on a click comes first, then the plan, the order
        // the chat draws them in (#3139). The offer is the chat's own strip,
        // built by the same `offers_row`, and its pick goes back to the host
        // (#3367). The plan card is read-only on purpose: the approve and
        // discard taps send `/execute` through the local turn path, which
        // would answer on this machine.
        let mut trailing: Vec<AnyElement> = Vec::new();
        if live {
            if let Some(sid) = session
                && let Some(offer) = self.offers_row(sid, cx)
            {
                trailing.push(offer);
            }
            trailing.extend(self.plan.view(window).map(|card| card.into_any_element()));
        }
        // The topic strip the chat draws, from the same builders (#3408): the
        // host family the rail hangs its chips from (#3393), on the edge the
        // chat's strip is saved on, its tabs opening the host's sessions. A
        // split keeps the local split's rule: every pane's strip sits on top,
        // and only the pane carrying the family draws one (#2687, #2761).
        let topics = session.and_then(|sid| {
            let read = self.topic_family(TopicSurface::Remote { session: sid, leaf })?;
            if pane.is_some() && read.family.root != sid {
                return None;
            }
            let edge = if pane.is_some() {
                topic_tabs::Edge::Top
            } else {
                self.topic_edge
            };
            let (tabs, pill) = self.topic_tabs(TopicSurface::Remote { session: sid, leaf }, cx);
            let toggle_edge = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
                cx.stop_propagation();
                this.cycle_topic_edge(cx);
            });
            // Keyed per conversation, never "window": two remote panes must
            // not share a control's hover or a scroller's state.
            let strip = topic_strip(
                &format!("remote-{sid}"),
                edge,
                toggle_edge,
                tabs,
                self.chat_topics_expanded,
                pill,
            );
            Some((edge, strip.into_any_element()))
        });
        // The field this pane draws: the live slot's, or the one it parked.
        // It names the conversation it types into, the way a split leaf's
        // field does: Up off its top asks for that session's offer (#3367).
        let editor = self.remote_field_of(session);
        editor.update(cx, |field, _| field.set_session(session));
        // The chat's forward picker and selection bar, on the pane they were
        // opened from (#3412). Built before the reads below borrow the pane:
        // both builders take the window. The picker outranks the bar, the
        // chat's own order (#2608).
        let standin = match session {
            Some(sid) if self.forward_pick.is_some() && self.forward_leaf == Some(sid) => {
                Some(self.forward_picker(cx))
            }
            Some(sid) if self.msg_select.is_active() && self.msg_select_leaf == Some(sid) => {
                Some(self.select_bar(cx))
            }
            _ => None,
        };
        let Some(remote) = self.instance_remote.as_ref() else {
            return div().into_any_element();
        };
        let entry = self.instances.get(&remote.host_id);
        let transcript = session.and_then(|id| self.remote_leaf(id));
        let notice = match (&remote.state, transcript) {
            (RemoteState::Loading, _) => Some(SharedString::from("talking to the crab…")),
            (RemoteState::Failed(e), _) => Some(SharedString::from(e.clone())),
            (_, Some(t)) => t.notice.clone(),
            // A New on its way, or refused, says so instead of asking for a
            // pick the reader has already made (#3396).
            (_, None) => Some(match &self.remote_new {
                Some(RemoteNew::Creating { .. }) => {
                    SharedString::from("opening a new conversation on the crab…")
                }
                Some(RemoteNew::Failed(e)) => e.clone(),
                None => SharedString::from("pick a session on the rail to read the conversation"),
            }),
        };
        let frame = RemotePanelFrame {
            // `label()` borrows the entry; `SharedString` only takes `'static`, so
            // the copy happens here and the frame owns its own bytes.
            label: match entry {
                Some(e) => SharedString::from(e.label().to_string()),
                None => SharedString::from("crab"),
            },
            url: SharedString::from(remote.url.clone()),
            health: entry.map(|e| e.health),
            session_title: transcript.map(|t| t.title.clone()),
            has_rows: transcript.is_some_and(|t| t.has_rows),
            notice,
            sending: transcript.is_some_and(|t| t.sending),
            running: transcript.is_some_and(|t| t.following.is_some()),
            live: transcript.is_some_and(|t| !t.live.is_empty()),
            following: transcript.is_some_and(|t| t.follow.is_following()),
            // #3322: the crab is reading its answer aloud. The card that says
            // one is coming was hardcoded off, so a spoken question looked
            // like one the far side had answered in text only.
            speaking: transcript.is_some_and(|t| t.speaking),
            copied: self.copied_row(),
            // #3313: the gauge reads the crab's facts, never this machine's:
            // this pane's own, so two panes of a split each read their own.
            ctx_max: transcript
                .and_then(|t| t.facts.as_ref())
                .and_then(|f| f.context_window)
                .unwrap_or(0),
            // #3381: the host's prompt size, live from its stream or stamped
            // on its newest answer. The facts' count is the session's
            // cumulative spend, which is why this read 396K/200K 198%.
            ctx_used: transcript.and_then(|t| remote_panel::ctx_used(&t.state.rows, t.live_ctx)),
            // In a split the banner's button closes this pane (#3402); alone,
            // it leaves the crab.
            closes_pane: pane.is_some(),
            // In a split the banner is the pane's grip, the local header's own
            // (#3416); the single view has nowhere to move to.
            grip: pane,
        };
        // One fold click per turn anchor, minted here because only this `cx`
        // can build one and only this view owns the state the click mutates.
        // The click finds its pane by session, live or parked (#3402).
        let mut handlers: std::collections::HashMap<String, transcript::ClickHandler> =
            std::collections::HashMap::new();
        if let Some(t) = transcript {
            let sid = t.session_id;
            for anchor in t.state.anchors() {
                let key = anchor.clone();
                handlers.insert(
                    anchor,
                    std::rc::Rc::new(cx.listener(move |this, _ev, _window, cx| {
                        if let Some(t) = this.remote_leaf_mut(sid) {
                            t.state.toggle_turn(&key);
                        }
                        cx.notify();
                    })),
                );
            }
        }
        // The live card's own click (#3381), the one the local chat mints: the
        // card that is on screen is the one a click folds. A release that ended
        // a drag is a copy, not a fold (#2678).
        let live_click: transcript::ClickHandler =
            std::rc::Rc::new(cx.listener(move |this, ev: &ClickEvent, _window, cx| {
                if let ClickEvent::Mouse(click) = ev
                    && (click.up.position - click.down.position).magnitude() > 2.0
                {
                    return;
                }
                if let Some(t) = session.and_then(|id| this.remote_leaf_mut(id)) {
                    t.state.live_expanded = !t.state.live_expanded;
                }
                cx.notify();
            }));
        // One copy handler per answer, minted here for the same reason the fold
        // clicks are: the clipboard and the "copied" tick belong to this window.
        // `msg_copy_markdown` copies the string it is handed and never reads the
        // row back out of SQLite, so it works on a message this database has
        // never stored, which every remote row is.
        let mut copy: std::collections::HashMap<uuid::Uuid, transcript::ClickHandler> =
            std::collections::HashMap::new();
        if let Some(t) = transcript {
            let sid = t.session_id;
            for row in t.state.rows.iter().filter(|r| r.role == "assistant") {
                let id = row.id;
                // The text is read at the click, not copied here: this runs
                // on every paint, and cloning every answer's bytes per frame
                // was a cost the stream paid twenty times a second (#3308).
                copy.insert(
                    id,
                    std::rc::Rc::new(cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
                        cx.stop_propagation();
                        let content = this.remote_leaf(sid).and_then(|t| {
                            t.state
                                .rows
                                .iter()
                                .find(|r| r.id == id)
                                .map(|r| r.content.clone())
                        });
                        if let Some(content) = content {
                            this.msg_copy_markdown(id, content, cx);
                        }
                    })),
                );
            }
        }
        // The chat's row menu and chips on every stored row (#3367). The menu
        // is the one the chat opens, with this pane's session as the row's
        // surface, so its React writes on the host and its Reply quotes into
        // this pane's field. The row is read at the press, like the copy's
        // text, so a paint clones nothing.
        let rows = match transcript {
            Some(t) => {
                let sid = t.session_id;
                let mut press: std::collections::HashMap<uuid::Uuid, transcript::PressHandler> =
                    std::collections::HashMap::new();
                for id in t.state.rows.iter().map(|r| r.id) {
                    let open = cx.listener(move |this, ev: &gpui::MouseDownEvent, _window, cx| {
                        cx.stop_propagation();
                        let row = this
                            .remote_leaf(sid)
                            .and_then(|t| t.state.rows.iter().find(|r| r.id == id).cloned());
                        if let Some(row) = row {
                            this.msg_menu_open(row, Some(sid), ev.position, cx);
                        }
                    });
                    press.insert(id, std::rc::Rc::new(open));
                }
                let dismiss = cx.listener(|this, _ev: &gpui::MouseDownEvent, _window, cx| {
                    if this.msg_menu.is_some() || this.react_menu.is_some() {
                        this.msg_menu_close(cx);
                    }
                });
                // The pencil on the rows the reader wrote (#2826): the field
                // opens in the row, and the confirm cuts and resends on the
                // host.
                let mut edit: std::collections::HashMap<uuid::Uuid, transcript::ClickHandler> =
                    std::collections::HashMap::new();
                let mine = t.state.rows.iter().filter(|r| r.role == "user");
                for id in mine.map(|r| r.id) {
                    let begin = cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
                        cx.stop_propagation();
                        this.remote_edit_begin(sid, id, cx);
                    });
                    edit.insert(id, std::rc::Rc::new(begin));
                }
                let edit_row = t
                    .edit
                    .as_ref()
                    .map(|open| Self::remote_inline_edit(open, sid, cx));
                // Select mode on this pane (#3412): the chat's pick boxes and
                // its toggle on every stored row, the way the chat mints them.
                let selecting = self.msg_select.is_active() && self.msg_select_leaf == Some(sid);
                let selection = selecting.then(|| {
                    t.state
                        .rows
                        .iter()
                        .map(|r| r.id)
                        .filter(|id| self.msg_select.contains(id))
                        .collect::<std::collections::HashSet<uuid::Uuid>>()
                });
                let mut click: std::collections::HashMap<uuid::Uuid, transcript::ClickHandler> =
                    std::collections::HashMap::new();
                if selecting {
                    for id in t.state.rows.iter().map(|r| r.id) {
                        let toggle = cx.listener(move |this, ev: &ClickEvent, _window, cx| {
                            this.msg_toggle(id, ev.modifiers().shift, cx);
                        });
                        click.insert(id, std::rc::Rc::new(toggle));
                    }
                }
                remote_panel::RowActions {
                    press,
                    menu_dismiss: Some(std::rc::Rc::new(dismiss)),
                    reactions: t.state.reactions.clone(),
                    reaction_click: Self::reaction_clicks(&t.state.reactions, Some(sid), cx),
                    edit,
                    edit_row,
                    selection,
                    click,
                }
            }
            None => remote_panel::RowActions::default(),
        };
        // A parked pane's buttons act on it, so it takes the caret first: the
        // send, the stop and the follow all run from the live slot.
        let send = cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
            if let Some(id) = leaf {
                this.focus_remote_leaf(id, cx);
            }
            this.send_remote(cx);
        });
        // "desligar" closes the view; it does not touch the store. Forgetting a
        // crab is its badge's right-click menu, because that costs the pairing
        // and a fresh code is a round trip to the other machine. In a split it
        // closes this pane and leaves the crab open (#3402).
        let close = cx.listener(move |this, _ev: &ClickEvent, _window, cx| match pane {
            Some(id) => this.close_remote_leaf(id, cx),
            None => this.instance_disconnect(cx),
        });
        // The way home from a split (#3496): leaving the crab is one click,
        // not one per pane. The split is already persisted per host, so the
        // next visit restores it.
        let home = cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
            this.instance_disconnect(cx);
        });
        // Borrowed after the frame is built: `state` is not `Clone`, and cloning
        // 200 KB of rows per paint to satisfy a frame field would be a worse bug
        // than the divergence this panel is fixing. `None` when no session is
        // open, which is exactly when there is no body to paint.
        let stop = cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
            if let Some(id) = leaf {
                this.focus_remote_leaf(id, cx);
            }
            this.stop_remote_turn(cx);
        });
        let body = transcript.map(|t| (&t.state, &t.scroll, &t.live));
        let panel = remote_panel::view(
            &frame,
            body,
            measure,
            self.rem,
            handlers,
            Some(live_click),
            copy,
            rows,
            editor,
            move |ev, window, app| send(ev, window, app),
            move |ev, window, app| close(ev, window, app),
            move |ev, window, app| home(ev, window, app),
            move |ev, window, app| stop(ev, window, app),
            approval,
            queue,
            popup,
            identity,
            trailing,
            topics,
            standin,
        );
        // The measure and the centre, the way the local conversation gets them
        // (#2586): the transcript caps itself, and the column it sits in is
        // what has to be capped and centred here, because this panel is a
        // sibling of the chat's column rather than a child of it.
        if !centred {
            return panel;
        }
        div()
            .flex()
            .flex_row()
            .flex_1()
            .min_w_0()
            .h_full()
            .justify_center()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .h_full()
                    .min_h_0()
                    .min_w_0()
                    .w(px(measure))
                    .child(panel),
            )
            .into_any_element()
    }

    /// Send the composer's text to the selected crab as a task.
    ///
    /// This is `message/send`, the same call the A2A tool makes, so a remote
    /// crab treats it exactly as any other peer's task. The task id comes back
    /// and the follow loop below turns it into the answer.
    ///
    /// The field is the chat's own `Editor` (#3133), so this is reached two
    /// ways that are really one: Enter in the field, and the "enviar" button,
    /// which submits the same field rather than reading it from a second place.
    pub(crate) fn send_remote(&mut self, cx: &mut Context<Self>) {
        let editor = self.remote_editor.clone();
        editor.update(cx, |editor, cx| editor.submit(cx));
    }

    /// Put one payload on the wire, and follow the task it creates.
    ///
    /// `text` is what the field emitted, already carrying whatever the editor
    /// adds to a send (a quoted reply, attachment markers). The field has
    /// emptied itself by the time this runs, which is the local composer's
    /// behaviour too: a send that fails hands the words back below.
    pub(crate) fn send_remote_text(&mut self, text: String, cx: &mut Context<Self>) {
        if text.trim().is_empty() {
            return;
        }
        let Some(crab) = self.remote_crab() else {
            return;
        };
        // A slash is read before it leaves (#3365), the way the chat's own
        // field reads one. It used to go out as prose, so `/models` was
        // answered by the far side's model instead of opening the crab's
        // picker. What the window already aims at the crab runs here; the
        // rest travels as typed and the crab answers it (#3366).
        if let Some(outcome) = commands::parse_command(&text) {
            match commands::remote_route(&outcome) {
                commands::RemoteRoute::Window => {
                    let session = self.remote_transcript.as_ref().map(|t| t.session_id);
                    self.run_command(outcome, session, cx);
                    return;
                }
                commands::RemoteRoute::Stop => {
                    self.stop_remote_turn(cx);
                    return;
                }
                commands::RemoteRoute::Host => {}
            }
        }
        // A topic closed on the host refuses new turns, through the chat's
        // own gate and after the same command read (#3410): a command is not
        // a turn. The closed set is the host's, read back by
        // `refresh_topic_state` after the close. Without this the panel kept
        // sending into a topic the host had closed.
        let on_screen = self.remote_transcript.as_ref().map(|t| t.session_id);
        if let Some(refusal) = self.sessions.closed_send_refusal(on_screen) {
            if let Some(t) = self.remote_transcript.as_mut() {
                t.notice = Some(SharedString::from(refusal));
            }
            cx.notify();
            return;
        }
        // No conversation on screen means no session to send into (#3396).
        // A send with none used to go out bare: the host opened a session the
        // window never learned, and the words vanished. Now one is opened on
        // the host first and the words go into it, the way the local composer
        // opens a session for a message typed with none open.
        if self.remote_transcript.is_none() {
            self.remote_new_then_send(vec![text], cx);
            return;
        }
        // One turn at a time, and nothing typed is lost to it (#3365). While a
        // send is in flight or the crab is still answering, the words join the
        // session's queue, the local composer's own store, and the strip over
        // the field shows them. They used to be dropped here, after the field
        // had already emptied itself. The settled turn flushes the queue
        // (`drain_remote_pending`); an idle send carries whatever still waits
        // ahead of its own words.
        if let Some(t) = self.remote_transcript.as_ref()
            && (t.sending || t.following.is_some())
        {
            agent_bridge::queue_push(t.session_id, agent_bridge::PendingMessage::plain(text));
            cx.notify();
            return;
        }
        let text = match self.remote_transcript.as_ref() {
            Some(t) => composer_chrome::queued_then(agent_bridge::queue_take(t.session_id), text),
            None => text,
        };
        // A send ends the offer, the local composer's rule (#2708, #3367):
        // the buttons belonged to the turn that made them, and the keyboard's
        // ring goes with them (#3101).
        if let Some(session) = self.remote_transcript.as_ref().map(|t| t.session_id) {
            agent_bridge::options_take(session);
            if self.options_focus.map(|(focused, _)| focused) == Some(session) {
                self.options_focus = None;
            }
        }
        // The conversation this send belongs to. A transcript read carries the
        // host's context; a send without it makes the host open a new session,
        // which is what made the composer look like it sent nothing at all
        // (#3133).
        // A take in the payload is a spoken question (#3322): the answer owes
        // a spoken half, and the flag is set before the body is rewritten
        // because the rewrite can drop markers. Read here rather than in the
        // spawn: the flag belongs to the send, not to the network.
        let heard = text.contains("<<AUD:");
        let context_id = self
            .remote_transcript
            .as_ref()
            .and_then(|t| t.context_id.clone());
        let session_id = self.remote_transcript.as_ref().map(|t| t.session_id);
        if let Some(transcript) = self.remote_transcript.as_mut() {
            transcript.sending = true;
        }
        cx.notify();

        // Cloned before the spawn takes `crab`: the follow loop needs its own
        // copy, and an `async move` closure takes every name it touches.
        let follow_crab = crab.clone();
        // The host the uploads land on, which keys the copies the sent bubble
        // paints from (#3403).
        let host = crab.host_id().map(str::to_string);

        cx.spawn(async move |this, cx| {
            // The bytes before the words (#3319). A marker on this box names a
            // path the host cannot open, so every attachment is handed over
            // first and the body is rewritten to the path the HOST wrote. A file
            // that cannot travel (over the ceiling, unreadable, refused) has its
            // marker dropped and is named to the human: leaving the local path
            // in place would burn the host's turn on a file it can never read.
            let mut body = text.clone();
            let mut untravelled: Vec<String> = Vec::new();
            let found = opencrabs::ui_core::attachments::markers(&text);
            if !found.is_empty() {
                let mut swaps = Vec::with_capacity(found.len());
                for marker in found {
                    // A marker whose file is not on this machine is already
                    // over there: a take heard by the crab names the path IT
                    // wrote (#3322), and those bytes never lived here. Reading
                    // it would fail and drop the marker, which is the audio.
                    if !marker.path.exists() {
                        continue;
                    }
                    match crab.upload_attachment(&marker.path).await {
                        Ok(path) => {
                            // The original this window just read is the
                            // picture behind the host's path (#3403): the sent
                            // bubble and the row that replaces it both name
                            // the host's file, and both paint from this copy
                            // without a round trip for bytes that never left.
                            if let Some(host) = host.as_deref() {
                                crate::thumbs::remember_remote_copy(
                                    host,
                                    path.clone(),
                                    marker.path.clone(),
                                );
                            }
                            swaps.push((marker, Some(path.display().to_string())));
                        }
                        Err(e) => {
                            untravelled.push(format!("{} ({e:#})", marker.path.display()));
                            swaps.push((marker, None));
                        }
                    }
                }
                body = opencrabs::ui_core::attachments::rewrite_markers(&text, &swaps);
            }
            // The echo carries the host's paths, the ones the stored row will
            // name, so the bubble's tiles find the same copies before and
            // after the row lands (#3403).
            let echo = body.clone();
            let ctx = context_id.clone();
            // The session on screen, for a host session that has no context
            // yet: the host binds one to it instead of opening a new session
            // (#3375). With a context, the client leaves it out.
            let sid = session_id.map(|s| s.to_string());
            let result = crab
                .run("remote-send", move |crab| async move {
                    crab.require_remote()?
                        .send_turn(&body, ctx.as_deref(), sid.as_deref())
                        .await
                })
                .await;
            let sent_task = result.as_ref().ok().map(|t| t.id.clone());

            let _ = this.update(cx, |this, cx| {
                // The pane the words were sent from, even if the caret has
                // moved to another pane of the split since (#3402).
                let sent_from = session_id.and_then(|id| this.remote_leaf_mut(id));
                if let Some(transcript) = sent_from {
                    transcript.sending = false;
                    match &result {
                        Ok(task) => {
                            // Adopt the host's context. The first send to a
                            // session that never spoke A2A opens one, and the
                            // next send has to reuse it or fork again.
                            if transcript.context_id.is_none() {
                                transcript.context_id = task.context_id.clone();
                            }
                            // The reply is not in this answer: A2A hands back
                            // a task id, and the words land in the host's own
                            // session a moment later. The follow loop below is
                            // what makes them visible.
                            transcript.following = Some(task.id.clone());
                            transcript.notice = (!untravelled.is_empty()).then(|| {
                                SharedString::from(format!(
                                    "did not travel: {}",
                                    untravelled.join("; ")
                                ))
                            });
                            // The question shows at once, the way a local
                            // send echoes it, and the stream fills the rest.
                            transcript.live = transcript::LiveTurn::default();
                            transcript.live.begin(echo.clone());
                            transcript.live_done = false;
                            // #3322: a take was sent, so the answer is owed a
                            // voice. The turn's own end is what spends this.
                            transcript.spoken_wanted = heard;
                        }
                        Err(e) => {
                            transcript.notice =
                                Some(SharedString::from(format!("did not send: {e:#}")));
                        }
                    }
                }
                if result.is_err() {
                    // Give the words back: losing a typed message to a network
                    // error is the one thing a composer must never do. The
                    // field is an entity, so the words go back into it rather
                    // than into a copy the paint would have to notice.
                    let editor = this.remote_field_of(session_id);
                    editor.update(cx, |editor, cx| {
                        editor.restore_draft(text.clone(), cx);
                        editor.focus_pending = true;
                    });
                }
                this.sync_composer_hint(cx);
                cx.notify();
            });

            let (Some(task_id), Some(session_id)) = (sent_task, session_id) else {
                return;
            };
            // Follow the task to its answer.
            //
            // A2A answers a send with a task id, not with the words: the reply
            // is written into the host's own session, and the only way to see
            // it is to read that session again. This panel used to wait 700 ms,
            // read once and stop, so any answer slower than that never appeared
            // and the owner had to leave the session and come back ("o A2A
            // parece funcionar super mal", 22 Nov). The task poll is one small
            // JSON and says when the far side has stopped; the tail re-read is
            // what puts the rows on screen. Both run until the task settles.
            let follow_session = session_id;
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20 * 60);
            let mut tick: u32 = 0;
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(1500))
                    .await;
                // Stop the moment the panel moved on, or another send
                // claimed the follow slot: this loop must never write into
                // a conversation the reader is no longer looking at.
                let (alive, streamed) = this
                    .update(cx, |this, _| {
                        // A pane parked in a split keeps its follow (#3402):
                        // the answer lands in it while another has the caret.
                        let alive = this
                            .remote_leaf(follow_session)
                            .is_some_and(|t| t.following.as_deref() == Some(task_id.as_str()));
                        let streamed = this
                            .remote_watch
                            .as_ref()
                            .is_some_and(|w| w.session_id() == follow_session);
                        (alive, streamed)
                    })
                    .unwrap_or((false, false));
                if !alive {
                    return;
                }
                if std::time::Instant::now() > deadline {
                    let _ = this.update(cx, |this, cx| {
                        if let Some(t) = this.remote_leaf_mut(follow_session)
                            && t.following.as_deref() == Some(task_id.as_str())
                        {
                            t.following = None;
                            t.notice = Some(SharedString::from(
                                "the task keeps running on the other crab; reopen the session",
                            ));
                        }
                        this.sync_composer_hint(cx);
                        cx.notify();
                    });
                    return;
                }
                // The rows, every other tick: often enough to watch the
                // answer being written, rare enough not to re-parse a long
                // session three times a second. Not at all while the event
                // stream follows the session (#3308).
                if follow_reads_tail(tick, streamed) {
                    let _ = this.update(cx, |this, cx| {
                        this.reload_remote_tail(follow_session, cx);
                    });
                }
                tick += 1;
                let probe = {
                    let id = task_id.clone();
                    follow_crab
                        .clone()
                        .run("remote-task", move |crab| async move {
                            crab.require_remote()?.turn_state(&id).await
                        })
                        .await
                };
                match probe {
                    Ok(snapshot) if snapshot.settled() => {
                        let _ = this.update(cx, |this, cx| {
                            if let Some(t) = this.remote_leaf_mut(follow_session)
                                && t.following.as_deref() == Some(task_id.as_str())
                            {
                                t.following = None;
                                t.live_done = true;
                            }
                            this.reload_remote_tail(follow_session, cx);
                            // What was typed while the crab worked goes out
                            // now, the way the local queue drains when its
                            // turn ends (#3365).
                            this.drain_remote_pending(follow_session, cx);
                            this.sync_composer_hint(cx);
                            cx.notify();
                        });
                        return;
                    }
                    // Still working: the next tick reads the rows again.
                    Ok(_) => {}
                    // A dropped poll is not a lost reply: the tail keeps
                    // re-reading, so this only costs one tick.
                    Err(e) => logging::info(&format!("a2a follow: {e:#}")),
                }
            }
        })
        .detach();
    }

    /// Send what queued behind a remote turn, once that turn has ended: the
    /// remote half of `drain_pending`, over the same store (#3365).
    ///
    /// Only the live slot sends, because `send_remote_text` writes into the
    /// conversation on screen. A pane parked in a split keeps its queue until
    /// it takes the caret, and its next send carries it.
    pub(crate) fn drain_remote_pending(&mut self, session: uuid::Uuid, cx: &mut Context<Self>) {
        let idle = self
            .remote_transcript
            .as_ref()
            .is_some_and(|t| t.session_id == session && !t.sending && t.following.is_none());
        if !idle {
            return;
        }
        let msgs = agent_bridge::queue_take(session);
        let Some(joined) = agent_bridge::PendingMessage::join(&msgs) else {
            return;
        };
        logging::info(&format!(
            "remote queue flush: session {session}, sending {} queued as one turn",
            msgs.len()
        ));
        self.send_remote_text(joined.context_text, cx);
    }

    /// The `+` chip was clicked. It opens the pairing form; it does not touch
    /// the network until the form is submitted with a URL and a code.
    pub(crate) fn instance_add_clicked(&mut self, cx: &mut Context<Self>) {
        // Every way in is drawn behind `[gui] instance_rail`; the card itself
        // checks too, so a path added later cannot open it with the gate off.
        if !self.instance_rail {
            return;
        }
        self.instance_pairing = Some(PairingForm::default());
        cx.notify();
    }

    /// The crabs under the rail's logo, as the rail's frame carries them
    /// (#3250). `None` with `[gui] instance_rail` off: then the brand row is
    /// the bare logo and nothing about the crabs is drawn or read.
    pub(crate) fn crab_list_frame(&self) -> Option<StripFrame> {
        if !self.instance_rail {
            return None;
        }
        Some(StripFrame::from_model(
            &self.instances,
            now(),
            self.crab.host_id(),
            self.instance_pairing.is_some(),
            self.crab_list_open,
        ))
    }

    /// The logo or its arrow was clicked: fold or unfold the crabs.
    pub(crate) fn toggle_crab_list(&mut self, cx: &mut Context<Self>) {
        self.crab_list_open = !self.crab_list_open;
        cx.notify();
    }

    /// A Seeker row for the crabs (`instance_strip::seeker_items`): the same
    /// handler the rail's list walks for that job (#3250). Nothing happens with
    /// `[gui] instance_rail` off, the same gate the rows are listed behind.
    pub(crate) fn run_crab_pick(&mut self, pick: CrabPick, cx: &mut Context<Self>) {
        if !self.instance_rail {
            return;
        }
        match pick {
            CrabPick::Switch(to) => self.crab_list_pick(to, cx),
            CrabPick::Pair => self.instance_add_clicked(cx),
            CrabPick::Forget(host_id) => self.instance_remove(&host_id, cx),
            CrabPick::Repoint(host_id) => self.instance_repoint_begin(&host_id, cx),
        }
    }

    /// A row of the list was picked: take that crab (`None` is this
    /// machine's) and fold the list, the picker did its job.
    pub(crate) fn crab_list_pick(&mut self, to: Option<String>, cx: &mut Context<Self>) {
        self.crab_list_open = false;
        self.crab_switch(to.as_deref(), cx);
        cx.notify();
    }

    /// Mount the rail and start its probe loop, once (#3318).
    ///
    /// Boot and a config reload both come through here, so the probe is
    /// started by the first caller and never duplicated: two loops would
    /// probe every crab twice per interval.
    ///
    /// The store is read on every mount, not only the first: a drop empties
    /// the crabs (#3369), and a rail that came back without them would look
    /// like a lost pairing.
    pub(crate) fn enable_instance_rail(&mut self, cx: &mut Context<Self>) {
        self.instance_rail = true;
        self.load_instances(cx);
        // Cards the reader left unfolded (#3411) are asked for their sessions
        // right away, so a relaunch paints the lists it had instead of a rail
        // of placeholders waiting for a click.
        let expanded: Vec<String> = self
            .instances
            .entries()
            .iter()
            .map(|entry| entry.host_id().to_string())
            .filter(|host_id| !self.crab_group_folded(Some(host_id)))
            .collect();
        for host_id in expanded {
            self.remote_group_ensure_fetch(&host_id, cx);
        }
        if self.instance_probe_spawned {
            return;
        }
        self.instance_probe_spawned = true;
        Self::spawn_instance_probe(cx);
        cx.notify();
    }

    /// Drop the rail, its crabs and the crab it was showing, on a reload
    /// (#3318).
    ///
    /// Leaving a remote crab selected would keep the window pointed at a
    /// machine the rail no longer offers, so the swap back to this one is part
    /// of turning the feature off. The crabs go after the swap home: left in
    /// the model they kept the probe pinging and let the crabs chord open a
    /// machine the rail had dropped (#3369). An empty model is what a boot
    /// with the rail off starts with. The loop notices it and parks itself;
    /// it is not killed, so turning the rail back on reuses it.
    pub(crate) fn disable_instance_rail(&mut self, cx: &mut Context<Self>) {
        self.instance_rail = false;
        self.crab_list_open = false;
        if self.crab.host_id().is_some() {
            self.crab_switch(None, cx);
        }
        self.instances = Instances::default();
        // With no cards to paint, no cached card data is kept (#3411). The
        // folds survive in the layout, so re-enabling restores the reader's
        // own arrangement.
        self.remote_group_sessions.clear();
        self.local_rail_snapshot = None;
        cx.notify();
    }

    pub(crate) fn spawn_instance_probe(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(PROBE_INTERVAL).await;
                // Snapshot the targets on the UI thread: the model is not
                // shared state and the worker must not read it.
                let targets = match this.update(cx, |this, _cx| {
                    this.instances
                        .entries()
                        .iter()
                        .map(|entry| {
                            (
                                entry.host_id().to_string(),
                                entry.url().to_string(),
                                entry.known.token.clone(),
                            )
                        })
                        .collect::<Vec<_>>()
                }) {
                    Ok(list) => list,
                    Err(_) => break,
                };
                if targets.is_empty() {
                    continue;
                }

                let results = match cx
                    .background_executor()
                    .spawn(async move {
                        on_remote_runtime(async move {
                            let probes =
                                targets.into_iter().map(|(host_id, url, token)| async move {
                                    let target = Target::new(&url, Some(&token));
                                    let result = instance_client::probe(&target).await;
                                    (host_id, result)
                                });
                            Ok::<_, anyhow::Error>(futures::future::join_all(probes).await)
                        })
                    })
                    .await
                {
                    Ok(results) => results,
                    Err(e) => {
                        logging::info(&format!("instances: probe round failed: {e:#}"));
                        continue;
                    }
                };

                let at = now();
                if this
                    .update(cx, |this, cx| {
                        let mut changed = false;
                        for (host_id, result) in results {
                            let before = this.instances.get(&host_id).map(|e| e.health);
                            this.instances
                                .record_probe(&host_id, result.map_err(|_| ()), at);
                            let after = this.instances.get(&host_id).map(|e| e.health);
                            changed |= before != after;
                            // A crab that answered is a crab whose token still
                            // works, which is worth remembering across restarts.
                            if matches!(after, Some(Health::Up { .. })) && before != after {
                                let store = InstanceStore::new(InstanceStore::default_path());
                                if let Err(e) = store.record_ok(&host_id, at) {
                                    logging::info(&format!(
                                        "instances: could not stamp {host_id}: {e:#}"
                                    ));
                                }
                            }
                        }
                        if changed {
                            cx.notify();
                        }
                        // Expanded cards of crabs the window is not holding
                        // ride the same cadence (#3411): a list the reader
                        // opened stays fresh without a click. Only a card
                        // that answered before is re-asked: a folded card
                        // costs nothing, and a crab that refused is not
                        // hammered every interval.
                        let refresh: Vec<String> = this
                            .instances
                            .entries()
                            .iter()
                            .map(|entry| entry.host_id().to_string())
                            .filter(|host_id| {
                                !this.crab_group_folded(Some(host_id))
                                    && this.instance_remote.as_ref().map(|r| &r.host_id)
                                        != Some(host_id)
                                    && matches!(
                                        this.remote_group_sessions.get(host_id),
                                        Some(RemoteState::Ready(..))
                                    )
                            })
                            .collect();
                        for host_id in refresh {
                            this.remote_group_fetch(host_id, false, cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    /// Fetch one remote's session list, off the UI thread.
    ///
    /// A failure is stored and shown, never swallowed: "did not answer" and
    /// "has no sessions" are different things to tell the owner, and the panel draws
    /// them differently.
    pub(crate) fn instance_fetch_remote(&mut self, host_id: String, cx: &mut Context<Self>) {
        let Some(entry) = self.instances.get(&host_id) else {
            return;
        };
        // Copy the connection details while `entry` holds the immutable
        // borrow: the resets below take `&mut self`, so reading through
        // `entry` after them no longer compiles.
        let url = entry.url().to_string();
        let crab = entry.crab();
        // Every way into a crab lands here: the badge, the pairing form, and
        // the Ctrl+Alt+Up/Down switch. The draft is per crab, so it is dropped
        // at the one door they all use.
        self.reset_remote_field(cx);
        // A crab opened afresh holds no New: one on its way for the crab left
        // behind lands as a row there, and its held words go with that crab's
        // draft, dropped just above.
        self.remote_new = None;
        // And the field takes the keyboard, the way a freshly opened chat puts
        // the caret in its composer: a remote you have to click before typing
        // reads as broken, and the local composer is not on screen to hold
        // focus instead.
        self.remote_editor.update(cx, |editor, _| {
            editor.focus_pending = true;
        });
        self.instance_remote = Some(RemoteView::loading(host_id.clone()));

        cx.spawn(async move |this, cx| {
            let result = crab
                .run("remote-sessions", |crab| async move {
                    crab.list_rail(REMOTE_RAIL_ROWS).await
                })
                .await;

            let _ = this.update(cx, |this, cx| {
                // The pick may have moved on while this was in flight: a result
                // for a crab that is no longer selected is dropped, not painted.
                if this.instances.selected_host_id() != Some(host_id.as_str()) {
                    return;
                }
                this.instance_remote = Some(match result {
                    Ok(page) => {
                        // The host's pins ride its rows (#3409): the rail's
                        // pinned set is the crab's, cleared by the swap.
                        this.sessions.favorites = page.pinned;
                        RemoteView::ready(host_id.clone(), url.clone(), page.sessions, page.parents)
                    }
                    Err(e) => RemoteView::failed(host_id.clone(), url.clone(), format!("{e:#}")),
                });
                cx.notify();
            });
        })
        .detach();
    }

    /// Re-read the open crab's rows after a write landed there (#3376).
    ///
    /// The rail's own refresh reads this machine's ledger, so a rename, a
    /// delete or a fold made on the host from this window used to leave the
    /// row exactly as it was until the crab was opened again. This is the
    /// same list call [`Self::instance_fetch_remote`] makes, without what
    /// that door also does on the way in: the draft, the focus and the
    /// loading state stay as they are, and a failed read keeps the rows on
    /// screen rather than blanking a rail that was right a moment ago.
    ///
    /// A list still in flight is left alone: the swap that started it is
    /// about to paint the same answer.
    pub(crate) fn refresh_remote_rail(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.instance_remote.as_ref() else {
            return;
        };
        if matches!(view.state, RemoteState::Loading) {
            return;
        }
        let host_id = view.host_id.clone();
        let Some(crab) = self.remote_crab() else {
            return;
        };
        let epoch = self.crab_epoch;
        cx.spawn(async move |this, cx| {
            let result = crab
                .run("remote-sessions", |crab| async move {
                    crab.list_rail(REMOTE_RAIL_ROWS).await
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                // Read for a crab the window has since left: dropped.
                if this.crab_epoch != epoch {
                    return;
                }
                let Some(view) = this.instance_remote.as_mut() else {
                    return;
                };
                if view.host_id != host_id {
                    return;
                }
                match result {
                    Ok(page) => {
                        view.state = RemoteState::Ready(page.sessions, page.parents);
                        // The host's pins, read back with its rows (#3409),
                        // so a pin made from here shows once the host has it.
                        this.sessions.favorites = page.pinned;
                    }
                    Err(e) => logging::error(&format!("remote rail refresh: {e:#}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Pair a new crab: POST the code, store the token, select it.
    pub(crate) fn instance_pair_submit(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.instance_pairing.clone() else {
            return;
        };
        let url = form.url.trimmed().to_string();
        let code = form.code.trimmed().to_string();
        let label = form.label.trimmed().to_string();
        if url.is_empty() || code.is_empty() {
            self.instance_error = Some(SharedString::from(
                "pairing needs the URL and the code".to_string(),
            ));
            cx.notify();
            return;
        }
        self.instance_pairing = Some(form.busy());
        self.instance_error = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let pair_url = url.clone();
            let pair_code = code.clone();
            let pair_label = label.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    on_remote_runtime(async {
                        opencrabs::remote::instance_store::pair(
                            &pair_url,
                            &pair_code,
                            if pair_label.is_empty() {
                                &pair_url
                            } else {
                                &pair_label
                            },
                        )
                        .await
                    })
                })
                .await;

            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(paired) => {
                        let store = InstanceStore::new(InstanceStore::default_path());
                        let known = KnownInstance {
                            host_id: paired.host_id.clone(),
                            label: paired.label.clone(),
                            url: paired.url.clone(),
                            token: paired.token.clone(),
                            added_at: now(),
                            last_ok: 0,
                            glyph: None,
                            // What the host granted, so the menus draw a verb
                            // this pairing cannot run as disabled (#3376).
                            scopes: paired.scopes.clone(),
                        };
                        if let Err(e) = store.upsert(known.clone()) {
                            this.instance_error = Some(SharedString::from(format!(
                                "paired, but could not save: {e:#}"
                            )));
                        }
                        this.instances.upsert(known);
                        this.instance_pairing = None;
                        this.crab_switch(Some(&paired.host_id), cx);
                    }
                    Err(e) => {
                        this.instance_error = Some(SharedString::from(format!("pairing: {e:#}")));
                        this.instance_pairing = Some(PairingForm {
                            url: TextField::from_text(&url),
                            code: TextField::new(),
                            label: TextField::from_text(&label),
                            busy: false,
                            field: 0,
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Remove a crab from the strip and the store.
    pub(crate) fn instance_remove(&mut self, host_id: &str, cx: &mut Context<Self>) {
        // Forgetting the crab the window holds goes home first: the swap
        // parks and clears what belonged to it while its credentials are still
        // known, and the window never holds a crab it no longer has.
        if self.crab.host_id() == Some(host_id) {
            self.crab_switch(None, cx);
        }
        let store = InstanceStore::new(InstanceStore::default_path());
        match store.remove(host_id) {
            Ok(true) => {
                self.instances.remove(host_id);
                // Its panes name sessions no pairing can read any more.
                self.forget_remote_layout(host_id);
                if self
                    .instance_remote
                    .as_ref()
                    .is_some_and(|r| r.host_id == host_id)
                {
                    self.instance_remote = None;
                }
                // A forgotten crab leaves no card behind (#3411): its cached
                // sessions and its fold go with it, so a re-pair starts clean
                // instead of showing the old crab's list under the new one.
                self.remote_group_sessions.remove(host_id);
                self.crab_folds.remove(host_id);
                self.instance_error = None;
            }
            Ok(false) => {}
            Err(e) => {
                self.instance_error = Some(SharedString::from(format!("remover: {e:#}")));
            }
        }
        cx.notify();
    }

    /// The workspace mark was right-clicked: open its menu at the press point.
    pub(crate) fn instance_mark_menu(
        &mut self,
        at: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.instance_menu_at = Some(at);
        self.instance_menu_for = None;
        cx.notify();
    }

    /// A badge was right-clicked: open *its* menu at the press point.
    ///
    /// The same card as the mark's, told apart by `instance_menu_for`. The
    /// badge is the pick, so the destructive row cannot live on it: this menu
    /// is opened on purpose, with a right-click, and that is the confirmation
    /// a left-click would never get.
    pub(crate) fn instance_badge_menu(
        &mut self,
        host_id: &str,
        at: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.instance_menu_at = Some(at);
        self.instance_menu_for = Some(host_id.to_string());
        cx.notify();
    }

    /// Whatever the open card is, wired. The mark's menu has three rows,
    /// because the head of the column can hand a code out, take one in, or
    /// open this machine's settings on the Connect section; a badge's rows
    /// are its settings, the ways to fix its card, and the one row that
    /// forgets it.
    pub(crate) fn instance_mark_menu_items(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::Stateful<gpui::Div>> {
        if let Some(host_id) = self.instance_menu_for.clone() {
            return self.instance_badge_menu_items(&host_id, cx);
        }
        let share = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
            this.instance_share_begin(cx);
        });
        let cowork = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
            this.instance_cowork_begin(cx);
        });
        let pair = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
            this.instance_menu_at = None;
            this.instance_add_clicked(cx);
        });
        let settings = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
            this.instance_menu_at = None;
            this.open_settings_for(None, cx);
        });
        vec![
            menu::menu_item("generate remote access code").on_click(share),
            menu::menu_item("co-work code (pick sessions and topics)").on_click(cowork),
            menu::menu_item("pair a crab").on_click(pair),
            menu::menu_item("settings for this machine").on_click(settings),
        ]
    }

    /// A badge's menu: open it, open its settings, fix its card, or forget
    /// it.
    ///
    /// "open" is the left-click's job, repeated here because a menu whose
    /// last row is destructive is a trap: the pointer lands on it and a slip
    /// of the hand costs the pairing. Forgetting keeps the name in the row
    /// so nobody deletes the wrong crab. The settings row opens the modal
    /// aimed at this crab without moving the conversation (#3428).
    fn instance_badge_menu_items(
        &mut self,
        host_id: &str,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::Stateful<gpui::Div>> {
        let label = self
            .instances
            .get(host_id)
            .map(|e| e.label().to_string())
            .unwrap_or_else(|| host_id.to_string());
        let open_host = host_id.to_string();
        let open = cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
            this.instance_menu_at = None;
            this.instance_menu_for = None;
            this.instance_open(&open_host, cx);
        });
        // The badge's own settings (#3428): the modal opens with this crab's
        // Connect section preselected while the conversation stays where it
        // was. A paired table's rows read over the wire, so nothing here
        // writes home's config under a borrowed name.
        let settings_host = host_id.to_string();
        let settings = cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
            this.instance_menu_at = None;
            this.instance_menu_for = None;
            this.open_settings_for(Some(&settings_host), cx);
        });
        let forget_host = host_id.to_string();
        let forget = cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
            this.instance_menu_at = None;
            this.instance_menu_for = None;
            this.instance_remove(&forget_host, cx);
        });
        // A crab that moved (a tunnel that came back at a new URL, a laptop on
        // another network) keeps its pairing: its card takes the new address
        // (#3250).
        let move_host = host_id.to_string();
        let repoint = cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
            this.instance_menu_at = None;
            this.instance_menu_for = None;
            this.instance_repoint_begin(&move_host, cx);
        });
        // The mark, in the middle: the row that exists because two crabs can
        // share an initial, and the strip is where that has to be fixable.
        let mark_host = host_id.to_string();
        let mark_label = label.clone();
        let mark = cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
            this.instance_menu_at = None;
            this.instance_menu_for = None;
            this.instance_glyph_begin(&mark_host, &mark_label, cx);
        });
        vec![
            menu::menu_item("open").on_click(open),
            menu::menu_item_owned(SharedString::from(format!("settings for {label}")))
                .on_click(settings),
            menu::menu_item("change icon").on_click(mark),
            menu::menu_item("new address").on_click(repoint),
            menu::menu_item_owned(SharedString::from(format!("forget {label}"))).on_click(forget),
        ]
    }

    /// Mint a code and build the card that carries it.
    ///
    /// The code is minted **in this process**, not by `opencrabs connect`: the
    /// window already runs the A2A gateway (the surface boots it, so it is the
    /// same listener the CLI would tunnel), and `PairingStore` is the same file
    /// that gateway reads. A round trip through the CLI would need a terminal
    /// and cloudflared to say what this says from inside the window.
    pub(crate) fn instance_share_begin(&mut self, cx: &mut Context<Self>) {
        self.instance_menu_at = None;
        self.instance_error = None;
        // Drawn only behind `[gui] instance_rail`; checked here too, so a
        // path added later cannot mint a code with the gate off.
        if !self.instance_rail {
            return;
        }
        let store = PairingStore::new(PairingStore::default_path());
        let scopes = vec!["a2a:read".to_string(), "a2a:send".to_string()];
        let code = match store.mint_code(&scopes) {
            Ok(code) => code,
            Err(e) => {
                self.instance_error = Some(SharedString::from(format!("code: {e:#}")));
                cx.notify();
                return;
            }
        };
        // A tunnel that is already running is the truth about how another crab
        // reaches this one, and it outranks the bind address. Measured on the
        // lenovo (21 Nov): cloudflared was publishing 127.0.0.1:18790 on a
        // public hostname while the card told the owner "this machine only
        // accepts local connections" and handed out an address nothing outside
        // the box could reach. The card may not contradict the machine it describes.
        let mut live = ShareTunnel::Idle;
        let mut blocked = None;
        let (url, warning, snippet) = match Config::load() {
            Ok(config) => {
                // `status` reads one small file and checks one pid: no shell,
                // no network, so it rides the same disk read the window does
                // at open instead of needing a background hop.
                let running = tunnel::status(&tunnel::default_state_dir()).ok().flatten();
                if let Some(state) = running.as_ref() {
                    live = ShareTunnel::Up(state.url.clone());
                }
                blocked = tunnel_blocked(&config.a2a);
                share_address(&config.a2a, running.as_ref())
            }
            Err(e) => (
                "http://127.0.0.1:18790".to_string(),
                Some(format!("could not read the config: {e}")),
                None,
            ),
        };
        let label = this_host_label();
        let link = pair_link(&url, &code, &label);
        let (qr, width) = qr_modules(&link);
        self.instance_share = Some(ShareView {
            mint: ShareMint::Full,
            url,
            code,
            link,
            qr,
            width,
            warning,
            snippet,
            tunnel: live,
            tunnel_blocked: blocked,
            ttl_secs: CODE_TTL_SECS,
        });
        cx.notify();
    }

    /// Open a public tunnel and repoint the card at it.
    ///
    /// This is a separate click on purpose. A quick tunnel publishes a URL on
    /// the internet, and doing that behind a button labelled "generate code"
    /// would be the same class of surprise as minting a code nobody asked for.
    /// The code is untouched: only the address the card hands out changes, and
    /// the link and QR are rebuilt around it.
    ///
    /// The open goes through `tunnel::open`, the door `opencrabs connect`
    /// takes: the same `api_key` gate, the same reuse of a tunnel already up.
    /// A tunnel this click started belongs to the card and stops with it
    /// (#3251); one that was already running is left to whoever started it.
    pub(crate) fn instance_share_tunnel(&mut self, cx: &mut Context<Self>) {
        let Some(share) = self.instance_share.as_mut() else {
            return;
        };
        // A gateway with no key never gets a tunnel; the card already says
        // what is missing instead of drawing the button.
        if share.tunnel_blocked.is_some() {
            return;
        }
        let a2a = match Config::load() {
            Ok(config) => config.a2a,
            Err(e) => {
                share.tunnel = ShareTunnel::Failed(format!("could not read the config: {e}"));
                cx.notify();
                return;
            }
        };
        // A double click while the first is still starting opens one tunnel.
        if !share.tunnel.click() {
            return;
        }
        cx.notify();

        cx.spawn(async move |this, cx| {
            // `tunnel::open` is blocking (it may download cloudflared and waits
            // up to a minute for the URL), so it must not run on the UI thread.
            // It needs no Tokio reactor of its own.
            let opened = cx
                .background_executor()
                .spawn(async move { open_public_tunnel(&a2a) })
                .await;
            // A window that is gone drops `opened` with this closure, and with
            // it any tunnel this click started: the guard's drop stops it.
            let _ = this.update(cx, |this, cx| this.instance_share_tunnel_landed(opened, cx));
        })
        .detach();
    }

    /// The tunnel open came back. A share card still up takes the address;
    /// a card that was closed meanwhile leaves nothing running behind it.
    fn instance_share_tunnel_landed(
        &mut self,
        opened: Result<PublicTunnel, String>,
        cx: &mut Context<Self>,
    ) {
        let label = this_host_label();
        let keep = match self.instance_share.as_mut() {
            Some(share) => match opened {
                Ok(public) => {
                    apply_tunnel(share, public.url, &label);
                    public.owned
                }
                Err(why) => {
                    share.tunnel = ShareTunnel::Failed(why);
                    None
                }
            },
            // The card is gone: whatever this click started goes too.
            None => {
                if let Ok(PublicTunnel {
                    owned: Some(owned), ..
                }) = opened
                {
                    stop_tunnel_off_thread(owned, cx);
                }
                None
            }
        };
        if let Some(owned) = keep
            && let Some(previous) = self.instance_share_owned.replace(owned)
        {
            stop_tunnel_off_thread(previous, cx);
        }
        cx.notify();
    }

    /// Close the sharing card. The code stays valid until it expires: closing
    /// the card is not a revoke, and pretending otherwise would be a lie the
    /// store cannot back. A public tunnel the card opened closes with it
    /// (#3251): it was opened for this card, and leaving this crab on the
    /// internet after the card is gone is a door nobody remembers opening.
    pub(crate) fn instance_share_close(&mut self, cx: &mut Context<Self>) {
        self.instance_share = None;
        if let Some(owned) = self.instance_share_owned.take() {
            stop_tunnel_off_thread(owned, cx);
        }
        cx.notify();
    }

    /// Open the co-work picker: snapshot home's sessions and wait for picks.
    ///
    /// Drawn only behind `[gui] instance_rail`, like every other door out of
    /// the strip: checked here so a path added later cannot mint a scoped
    /// code with the gate off.
    pub(crate) fn instance_cowork_begin(&mut self, cx: &mut Context<Self>) {
        self.instance_menu_at = None;
        self.instance_menu_for = None;
        self.instance_error = None;
        if !self.instance_rail {
            return;
        }
        // Same tree the terminal builds: visible sessions in rail order,
        // topics nested under their parents, with the live Telegram topic
        // names so the modal paints what the rail paints (#3452).
        let items: Vec<Session> = self.sessions.visible().cloned().collect();
        self.instance_cowork = Some(CoworkPick::from_sessions(
            &items,
            &self.sessions.parents,
            &self.sessions.topic_titles,
        ));
        logging::debug(&format!(
            "cowork picker armed rows={} ids={}",
            self.instance_cowork
                .as_ref()
                .map_or(0, |pick| pick.rows.len()),
            self.instance_cowork
                .as_ref()
                .map_or(0, |pick| pick.total_ids())
        ));
        // A fresh open starts at the top of the list, not wherever the last
        // pick left the scroll (#3505).
        self.cowork_scroll = ScrollHandle::new();
        cx.notify();
    }

    /// Move the picker's keyboard cursor, clamped to the visible rows, and
    /// scroll it back on screen: a cursor that walks below the fold looks
    /// like dead navigation (#3505).
    pub(crate) fn instance_cowork_pick(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(pick) = self.instance_cowork.as_mut() else {
            return;
        };
        pick.move_cursor(delta);
        self.cowork_scroll.scroll_to_item(pick.cursor);
        cx.notify();
    }

    /// Toggle the visible row under the picker's cursor: a session row
    /// flips its whole group, a topic row flips itself.
    pub(crate) fn instance_cowork_toggle(&mut self, cx: &mut Context<Self>) {
        let Some(pick) = self.instance_cowork.as_mut() else {
            return;
        };
        pick.toggle_at(pick.cursor);
        cx.notify();
    }

    /// A click on a row: the cursor follows the pointer and the row toggles,
    /// so keyboard and pointer stay one state, not two.
    pub(crate) fn instance_cowork_toggle_at(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(pick) = self.instance_cowork.as_mut() else {
            return;
        };
        pick.cursor = index;
        pick.toggle_at(index);
        cx.notify();
    }

    /// The ctrl/cmd+A chord: mark every session and topic, or clear the
    /// board when everything is already marked. The same model call the
    /// terminal's ctrl+A makes, so both surfaces select identically.
    pub(crate) fn instance_cowork_select_all(&mut self, cx: &mut Context<Self>) {
        let Some(pick) = self.instance_cowork.as_mut() else {
            return;
        };
        pick.select_all();
        cx.notify();
    }

    /// A click on a disclosure arrow: the cursor lands on the session row
    /// and its topics fold open or shut (#3452).
    pub(crate) fn instance_cowork_fold_at(
        &mut self,
        index: usize,
        open: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(pick) = self.instance_cowork.as_mut() else {
            return;
        };
        pick.cursor = index;
        pick.fold_at(index, open);
        self.cowork_scroll.scroll_to_item(pick.cursor);
        cx.notify();
    }

    /// The keyboard's left/right: fold or open the topics of the session
    /// under the cursor (#3452).
    pub(crate) fn instance_cowork_fold(&mut self, open: bool, cx: &mut Context<Self>) {
        let Some(pick) = self.instance_cowork.as_mut() else {
            return;
        };
        pick.fold_at(pick.cursor, open);
        self.cowork_scroll.scroll_to_item(pick.cursor);
        cx.notify();
    }

    /// Close the picker without minting.
    pub(crate) fn instance_cowork_close(&mut self, cx: &mut Context<Self>) {
        if self.instance_cowork.take().is_some() {
            logging::debug("cowork picker closed");
        }
        cx.notify();
    }

    /// Mint the co-work code from what the picker holds: every markable id
    /// ticked mints "every session", a subset mints exactly the picked ids
    /// (sessions and topics) in tree order. An empty pick never reaches
    /// here: the mint button is disabled and the picker says why.
    pub(crate) fn instance_cowork_mint(&mut self, cx: &mut Context<Self>) {
        let Some(pick) = self.instance_cowork.as_ref() else {
            return;
        };
        // The disabled mint button's click arrives too: nothing picked mints
        // nothing, so the guard lives here and not only in the paint.
        let ids = pick.mint_ids();
        if ids.is_empty() {
            return;
        }
        let selection = if pick.covers_everything() {
            Selection::All
        } else {
            Selection::Sessions(ids.iter().map(|id| id.to_string()).collect())
        };
        let sessions = pick
            .rows
            .iter()
            .filter(|r| pick.picked.contains(&r.id))
            .count();
        let topics = ids.len() - sessions;
        self.instance_cowork_remint(selection, cx);
        self.instance_cowork = None;
        logging::debug(&format!(
            "cowork code minted sessions={sessions} topics={topics}"
        ));
    }

    /// Mint a co-work code for `selection` and show its card. Shared by the
    /// picker's mint button and the card's "new code" button, so both mint
    /// the same grant the same way.
    pub(crate) fn instance_cowork_remint(&mut self, selection: Selection, cx: &mut Context<Self>) {
        if !self.instance_rail {
            return;
        }
        let store = PairingStore::new(PairingStore::default_path());
        let code = match store.mint_code_with_ttl(
            &[SCOPE_COWORK.to_string()],
            TOKEN_TTL_SECS,
            selection.clone(),
        ) {
            Ok(code) => code,
            Err(e) => {
                self.instance_error = Some(SharedString::from(format!("code: {e:#}")));
                cx.notify();
                return;
            }
        };
        // The address, tunnel state and warning are the card's own facts and
        // are read fresh at mint time, the same way the full-access card
        // reads them: a tunnel that came up between two mints is on the new
        // card, not the old one.
        let mut live = ShareTunnel::Idle;
        let mut blocked = None;
        let (url, warning, snippet) = match Config::load() {
            Ok(config) => {
                let running = tunnel::status(&tunnel::default_state_dir()).ok().flatten();
                if let Some(state) = running.as_ref() {
                    live = ShareTunnel::Up(state.url.clone());
                }
                blocked = tunnel_blocked(&config.a2a);
                share_address(&config.a2a, running.as_ref())
            }
            Err(e) => (
                "http://127.0.0.1:18790".to_string(),
                Some(format!("could not read the config: {e}")),
                None,
            ),
        };
        let label = this_host_label();
        let link = pair_link(&url, &code, &label);
        let (qr, width) = qr_modules(&link);
        self.instance_share = Some(ShareView {
            mint: ShareMint::Cowork(selection),
            url,
            code,
            link,
            qr,
            width,
            warning,
            snippet,
            tunnel: live,
            tunnel_blocked: blocked,
            ttl_secs: CODE_TTL_SECS,
        });
        cx.notify();
    }

    /// The co-work picker owns every key while it is up: arrows move the
    /// cursor, space toggles the row under it, left and right fold or open
    /// the session's topics, enter mints, escape closes. Nothing it does
    /// not use reaches the composer underneath.
    pub(crate) fn cowork_key(&mut self, ks: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        match ks.key.as_str() {
            "escape" => {
                self.instance_cowork_close(cx);
                true
            }
            "up" => {
                self.instance_cowork_pick(-1, cx);
                true
            }
            "down" => {
                self.instance_cowork_pick(1, cx);
                true
            }
            "left" => {
                self.instance_cowork_fold(false, cx);
                true
            }
            "right" => {
                self.instance_cowork_fold(true, cx);
                true
            }
            "space" => {
                self.instance_cowork_toggle(cx);
                true
            }
            "a" if ks.modifiers.platform || ks.modifiers.control => {
                self.instance_cowork_select_all(cx);
                true
            }
            "enter" => {
                // Enter on an empty pick closes without minting: the mint
                // button is disabled and enter honours it.
                let has_pick = self
                    .instance_cowork
                    .as_ref()
                    .is_some_and(|pick| !pick.picked.is_empty());
                if has_pick {
                    self.instance_cowork_mint(cx);
                } else {
                    self.instance_cowork_close(cx);
                }
                true
            }
            _ => false,
        }
    }

    /// The sharing card: what to hand the other crab, and what it cannot do.
    ///
    /// Up to 40rem wide and never wider than the window, with the QR on the
    /// left and the address, the code and the buttons on the right. Every
    /// line of text wraps inside its column, and the body scrolls inside the
    /// card: a body taller than the card used to spill below the box, where a
    /// click lands on the scrim and closes the card (the tunnel button closed
    /// the card and stopped the tunnel it had just asked for).
    pub(crate) fn instance_share_modal(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(share) = self.instance_share.clone() else {
            return div().into_any_element();
        };
        let shown = palette::current();
        let viewport = window.viewport_size();
        let (width, max_height) = share_card_box(
            self.rem,
            f32::from(viewport.width),
            f32::from(viewport.height),
        );

        let copy_all = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
            if let Some(share) = this.instance_share.as_ref() {
                cx.write_to_clipboard(ClipboardItem::new_string(share.link.clone()));
            }
        });
        let copy_code = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
            if let Some(share) = this.instance_share.as_ref() {
                cx.write_to_clipboard(ClipboardItem::new_string(share.code.clone()));
            }
        });
        let fresh = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
            // "New code" re-mints the grant the card already carries: a
            // co-work card never regenerates into a full-access code, and a
            // full card never narrows.
            let mint = this.instance_share.as_ref().map(|s| s.mint.clone());
            match mint {
                Some(ShareMint::Cowork(selection)) => {
                    this.instance_cowork_remint(selection, cx);
                }
                _ => this.instance_share_begin(cx),
            }
        });

        let button = |id: &'static str, label: &'static str, accent: bool| {
            div()
                .id(id)
                .flex_none()
                .px_3()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .bg(rgb(if accent { shown.accent } else { shown.panel_hi }))
                .text_size(rems(0.75))
                .text_color(rgb(if accent { shown.bg } else { shown.text }))
                .child(SharedString::from(label))
        };
        // A line of prose that wraps inside its column: `min_w_0` lets a flex
        // child shrink below its text's width, so the text breaks at the
        // column's edge instead of running past the card's.
        let line = |text: String, size: f32, color: u32| {
            div()
                .w_full()
                .min_w_0()
                .text_size(rems(size))
                .text_color(rgb(color))
                .child(SharedString::from(text))
        };

        // The address, the code and what to do with them sit beside the QR,
        // not under it: the card is wide enough for both, and the actions stay
        // on screen without a scroll.
        let facts = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap_2()
            .child(line(
                "this crab's address".to_string(),
                0.6875,
                shown.text_faint,
            ))
            .child(line(share.url.clone(), 0.8125, shown.text))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_baseline()
                    .gap_2()
                    .child(
                        div()
                            .flex_none()
                            .text_size(rems(1.25))
                            .text_color(rgb(shown.accent))
                            .child(SharedString::from(share.code.clone())),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .text_size(rems(0.6875))
                            .text_color(rgb(shown.text_faint))
                            .child(SharedString::from(format!(
                                "one-time code, {} min",
                                share.ttl_secs / 60
                            ))),
                    ),
            )
            // One click, one paste, whole pairing. The link is the only
            // artefact that carries address, code and name together, and the
            // far side fills all three from it (`PairingForm::absorb_link`)
            // (2026-11-21, Daniel: "tem de ser so colar e ele cola tudo").
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        button("instance-share-copy-all", "copy all", true).on_click(copy_all),
                    )
                    .child(
                        button("instance-share-copy-code", "copy code", false)
                            .on_click(copy_code),
                    )
                    .child(button("instance-share-new", "new code", false).on_click(fresh)),
            )
            .child(line(
                "copy all carries the link: the other crab fills in address, code and name in one go"
                    .to_string(),
                0.6875,
                shown.text_faint,
            ));

        // The grant names the card: a co-work mint says so up front, with
        // the reach of the pick, so the owner can never mistake a scoped
        // code for a full one (and the peer knows what it holds too).
        let (title, note) = match &share.mint {
            ShareMint::Full => ("Remote access to this crab".to_string(), None),
            ShareMint::Cowork(Selection::All) => (
                "Co-work access to this crab".to_string(),
                Some("read-only: the other crab sees every session".to_string()),
            ),
            ShareMint::Cowork(Selection::Sessions(ids)) => {
                // The pick mixes sessions and topics (#3452); the rail's
                // parents map tells them apart: a topic id is one whose
                // parent row it sits under.
                let sessions = ids
                    .iter()
                    .filter(|id| {
                        // `Selection` stores ids verbatim as strings; the
                        // parents map is keyed by Uuid, so parse before the
                        // lookup. An id that will not parse is no topic id
                        // either way, so it counts as a session.
                        id.parse::<uuid::Uuid>()
                            .map(|u| !self.sessions.parents.contains_key(&u))
                            .unwrap_or(true)
                    })
                    .count();
                let topics = ids.len() - sessions;
                let part = |n: usize, one: &str, many: &str| {
                    if n == 1 {
                        format!("{n} {one}")
                    } else {
                        format!("{n} {many}")
                    }
                };
                let mut note = "read-only: the other crab sees ".to_string();
                match (sessions, topics) {
                    (s, 0) => note.push_str(&part(s, "session", "sessions")),
                    (0, t) => note.push_str(&part(t, "topic", "topics")),
                    (s, t) => note.push_str(&format!(
                        "{} and {}",
                        part(s, "session", "sessions"),
                        part(t, "topic", "topics")
                    )),
                }
                note.push_str(" you picked");
                ("Co-work access to this crab".to_string(), Some(note))
            }
        };

        let mut body: Vec<AnyElement> = Vec::new();
        if let Some(note) = note {
            body.push(line(note, 0.75, shown.text).into_any_element());
        }
        body.push(
            div()
                .flex()
                .flex_row()
                .items_start()
                .gap_4()
                .w_full()
                .child(div().flex_none().child(share_qr(&share)))
                .child(facts)
                .into_any_element(),
        );
        body.push(self.share_tunnel_block(&share, cx));

        // The setup tail: a machine nobody else can reach yet. With the
        // `[a2a]` block on the card the warning's own prose would only repeat
        // the block's keys, so one line says what to do with it instead.
        let setup_line = match (share.warning.clone(), share.snippet.as_ref()) {
            (Some(_), Some(_)) => Some(
                "the other crab cannot reach this machine yet: paste this block into config.toml and reopen the desktop app"
                    .to_string(),
            ),
            (warning, _) => warning,
        };
        if let Some(text) = setup_line {
            body.push(line(text, 0.75, shown.warn).into_any_element());
        }
        // The fix, not just the diagnosis: the block already assembled with
        // this machine's own address (its tailnet one when it has one), so the
        // owner copies one thing instead of editing TOML from a sentence.
        if let Some(snippet) = share.snippet.clone() {
            let copy_snippet = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
                if let Some(share) = this.instance_share.as_ref()
                    && let Some(snippet) = share.snippet.as_ref()
                {
                    cx.write_to_clipboard(ClipboardItem::new_string(snippet.clone()));
                }
            });
            body.push(
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap_2()
                    .w_full()
                    .p_2()
                    .rounded_md()
                    .bg(rgb(shown.panel_hi))
                    .child(div().flex().flex_col().flex_1().min_w_0().children(
                        snippet.lines().map(|text| {
                            line(text.to_string(), 0.6875, shown.text_normal).into_any_element()
                        }),
                    ))
                    .child(
                        button("instance-share-copy-config", "copy", false).on_click(copy_snippet),
                    )
                    .into_any_element(),
            );
        }

        // The instructions are the point of the card. A code with no "what do I
        // do with this" is a number the owner has to reverse-engineer, and the
        // other crab's flow has three steps that are not guessable from here.
        body.push(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .w_full()
                .pt_2()
                .border_t_1()
                .border_color(rgb(shown.track))
                .child(line(
                    "how to connect the other crab".to_string(),
                    0.6875,
                    shown.text_faint,
                ))
                .children(share_steps().iter().enumerate().map(|(i, step)| {
                    div()
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap_2()
                        .w_full()
                        .child(
                            div()
                                .flex_none()
                                .text_size(rems(0.75))
                                .text_color(rgb(shown.accent))
                                .child(SharedString::from(format!("{}.", i + 1))),
                        )
                        // `flex_1` + `min_w_0`: a step longer than the card
                        // wraps onto the next line instead of being cut.
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(rems(0.75))
                                .text_color(rgb(shown.text))
                                .child(SharedString::from(*step)),
                        )
                        .into_any_element()
                }))
                .child(line(SHARE_FOOTNOTE.to_string(), 0.6875, shown.text_faint))
                .into_any_element(),
        );

        let close = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
            this.instance_share_close(cx);
        });
        modal_shell::render(
            modal_shell::ModalView {
                id: "instance-share-modal",
                title,
                subtitle: "the other crab reads the QR code or pastes the link".to_string(),
                actions: None,
                header_close: true,
                // Scroll is state in GPUI: `overflow_y_scroll` lives on
                // `StatefulInteractiveElement`, so the div needs an id first.
                // `flex_1` + `min_h_0` let the body shrink to what the card
                // leaves it, so it scrolls inside the box and nothing is drawn
                // past the card's edge.
                body: div()
                    .id("instance-share-body")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .w_full()
                            .min_w_0()
                            .children(body),
                    )
                    .into_any_element(),
                footer: Some(
                    modal_shell::footer(
                        "esc closes · closing does not revoke the code, it closes the tunnel the card opened"
                            .to_string(),
                    )
                    .into_any_element(),
                ),
                width,
                max_height,
            },
            close,
        )
        .into_any_element()
    }

    /// The co-work picker: pick the sessions a co-work code may see, then
    /// mint, or leave without one. The modal owns the keyboard, the same law
    /// the pairing and settings modals answer to: arrows move, space
    /// toggles, enter mints (an empty pick closes instead), escape closes.
    /// A click toggles a row and moves the cursor with it, so keyboard and
    /// pointer stay one state.
    pub(crate) fn instance_cowork_modal(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(pick) = self.instance_cowork.clone() else {
            return div().into_any_element();
        };
        let shown = palette::current();
        let viewport = window.viewport_size();
        let (width, max_height) = share_card_box(
            self.rem,
            f32::from(viewport.width),
            f32::from(viewport.height),
        );
        let line = |text: String, size: f32, color: u32| {
            div()
                .w_full()
                .min_w_0()
                .text_size(rems(size))
                .text_color(rgb(color))
                .child(SharedString::from(text))
        };
        let button = |id: &'static str, label: &'static str, accent: bool| {
            div()
                .id(id)
                .flex_none()
                .px_3()
                .py_1()
                .rounded(px(concentric_radius(6.0)))
                .cursor_pointer()
                .bg(rgb(if accent { shown.accent } else { shown.panel_hi }))
                .text_size(rems(0.75))
                .text_color(rgb(if accent { shown.bg } else { shown.text }))
                .child(SharedString::from(label))
        };

        // The footer mirrors the terminal's dialog table: key then verb,
        // dot-separated pairs in table order, keys bright and verbs faint,
        // so both surfaces teach the same moves in the same words.
        let hint = |key: &'static str, verb: &'static str| {
            div()
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .flex_none()
                        .text_size(rems(0.6875))
                        .text_color(rgb(shown.text))
                        .child(SharedString::from(key)),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(rems(0.6875))
                        .text_color(rgb(shown.text_faint))
                        .child(SharedString::from(verb)),
                )
        };
        let mut hints = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_x_2()
            .gap_y_1()
            .w_full();
        for (i, (key, verb)) in [
            ("↑↓", "move"),
            ("←→", "fold topics"),
            ("space", "pick"),
            ("ctrl+A", "select all"),
            ("enter", "mint"),
            ("esc", "close"),
        ]
        .into_iter()
        .enumerate()
        {
            if i > 0 {
                hints = hints.child(
                    div()
                        .flex_none()
                        .text_size(rems(0.6875))
                        .text_color(rgb(shown.text_faint))
                        .child(SharedString::from("·")),
                );
            }
            hints = hints.child(hint(key, verb));
        }

        let rows: Vec<AnyElement> = pick
            .visible()
            .iter()
            .enumerate()
            .map(|(i, &(row_index, topic_index))| {
                let row = &pick.rows[row_index];
                let cursor_row = i == pick.cursor;
                // A session with topics expands on a click anywhere on its
                // row (#3505): the teeny chevron used to be the only fold
                // target while the row itself toggled the pick. The pick
                // gesture moves to the tick; rows with nothing to fold keep
                // the row-click toggle. One listener branches inside because
                // gpui if/else arms unify strictly.
                let expandable = topic_index.is_none() && !row.topics.is_empty();
                let open = pick.expanded.contains(&row.id);
                let row_click = cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
                    if expandable {
                        this.instance_cowork_fold_at(i, !open, cx);
                    } else {
                        this.instance_cowork_toggle_at(i, cx);
                    }
                });
                let tick_click = cx.listener(move |this, _ev: &ClickEvent, _window, cx| {
                    // The tick toggles the pick only; the row beneath it
                    // would fold the topics on the same click.
                    cx.stop_propagation();
                    this.instance_cowork_toggle_at(i, cx);
                });
                // The chevron is an affordance, not a target: the whole row
                // answers the click now.
                let disclosure = if expandable {
                    Some(
                        div()
                            .id(SharedString::from(format!("cowork-fold-{i}")))
                            .flex_none()
                            .w(rems(1.25))
                            .text_size(rems(0.875))
                            .text_color(rgb(shown.text_faint))
                            .child(SharedString::from(if open { "▾" } else { "▸" })),
                    )
                } else if topic_index.is_none() {
                    Some(
                        div()
                            // Spacer arm must match the fold arm's
                            // Stateful<Div>, gpui if/else arms unify strictly.
                            .id(SharedString::from(format!("cowork-space-{i}")))
                            .flex_none()
                            .w(rems(1.25))
                            .child(SharedString::from(" ")),
                    )
                } else {
                    None
                };
                let (tick, tick_color) = match topic_index {
                    None => {
                        let mark = pick.group_mark(row_index);
                        (
                            match mark {
                                GroupMark::Whole => "[x]",
                                GroupMark::Mixed => "[~]",
                                GroupMark::Zero => "[ ]",
                            },
                            if mark == GroupMark::Zero {
                                shown.text_faint
                            } else {
                                shown.accent
                            },
                        )
                    }
                    Some(t) => {
                        let (id, _) = &row.topics[t];
                        let ticked = pick.picked.contains(id);
                        (
                            if ticked { "[x]" } else { "[ ]" },
                            if ticked {
                                shown.accent
                            } else {
                                shown.text_faint
                            },
                        )
                    }
                };
                let title = match topic_index {
                    None => row.title.clone(),
                    Some(t) => row.topics[t].1.clone(),
                };
                // Topic lines sit under their session, one indent step.
                let row_el = div()
                    .id(SharedString::from(format!("cowork-row-{i}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .px_2()
                    .py_1()
                    .rounded(px(concentric_radius(12.0)))
                    .border_1()
                    .border_color(rgb(shown.bg))
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(shown.panel_hi)).border_color(rgb(shown.track)))
                    .ml(rems(if topic_index.is_some() { 1.25 } else { 0.0 }))
                    .on_click(row_click);
                let row_el = if cursor_row {
                    row_el
                        .bg(rgb(shown.panel_hi))
                        .border_color(rgb(shown.track))
                } else {
                    row_el
                };
                let mut row_el = row_el;
                if let Some(arrow) = disclosure {
                    row_el = row_el.child(arrow);
                }
                row_el
                    .child(
                        div()
                            .id(SharedString::from(format!("cowork-tick-{i}")))
                            .flex_none()
                            .cursor_pointer()
                            .text_size(rems(0.75))
                            .text_color(rgb(tick_color))
                            .on_click(tick_click)
                            .child(SharedString::from(tick)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(rems(0.75))
                            .text_color(rgb(shown.text))
                            .child(SharedString::from(title)),
                    )
                    .into_any_element()
            })
            .collect();

        let mint = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
            this.instance_cowork_mint(cx);
        });
        let cancel = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
            this.instance_cowork_close(cx);
        });
        let select_all = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
            this.instance_cowork_select_all(cx);
        });
        let close = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
            this.instance_cowork_close(cx);
        });

        // Nothing picked, no mint: the button paints dimmed, the hint says
        // why, and the keyboard's enter closes instead of minting.
        let empty = pick.picked.is_empty();

        let mut body: Vec<AnyElement> = Vec::new();
        body.push(line(
            "a co-work code is read-only: the other crab can look at the sessions and topics you pick, and nothing else"
                .to_string(),
            0.75,
            shown.text_faint,
        )
        .into_any_element());
        body.push(
            line(
                "click a session to fold its topics open or shut; click a tick to pick it"
                    .to_string(),
                0.6875,
                shown.text_faint,
            )
            .into_any_element(),
        );
        if pick.rows.is_empty() {
            body.push(
                line(
                    "no sessions on this crab yet: nothing to pick".to_string(),
                    0.75,
                    shown.warn,
                )
                .into_any_element(),
            );
        }
        // The scroll box is the rows' direct parent and is tracked by
        // `cowork_scroll`: `scroll_to_item` measures the tracked div's
        // children, so a wrapper in between leaves the cursor unscrolled
        // (#3341's law, #3505). `flex_1` + `min_h_0` inside the `h_full`
        // body column give the box a definite height, so the wheel clips
        // and scrolls instead of the box growing past the card.
        body.push(
            div()
                .id("instance-cowork-body")
                .flex()
                .flex_col()
                .gap_1()
                .flex_1()
                .min_h_0()
                .w_full()
                .min_w_0()
                .overflow_y_scroll()
                .track_scroll(&self.cowork_scroll)
                .children(rows)
                .into_any_element(),
        );
        body.push(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .w_full()
                .pt_1()
                .child(
                    if empty {
                        button("instance-cowork-mint", "mint co-work code", false)
                    } else {
                        button("instance-cowork-mint", "mint co-work code", true)
                    }
                    .on_click(mint),
                )
                .child(button("instance-cowork-cancel", "cancel", false).on_click(cancel))
                .child({
                    let full = !pick.rows.is_empty() && pick.covers_everything();
                    button(
                        "instance-cowork-select-all",
                        if full { "clear all" } else { "select all" },
                        false,
                    )
                    .on_click(select_all)
                })
                .child(line(
                    if empty {
                        "pick at least one session or topic".to_string()
                    } else {
                        format!("{} of {} picked", pick.picked.len(), pick.total_ids())
                    },
                    0.6875,
                    shown.text_faint,
                ))
                .into_any_element(),
        );

        modal_shell::render(
            modal_shell::ModalView {
                id: "instance-cowork-modal",
                title: "Co-work: pick the sessions and topics the other crab sees".to_string(),
                subtitle: "read-only, enforced on this machine".to_string(),
                actions: None,
                header_close: true,
                body: div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    // The shell's body wrapper is a sized flex child but not
                    // a flex parent, so `flex_1` alone leaves this column
                    // content-sized and the list never scrolls (#3505).
                    // `h_full` resolves against the shell wrapper's height.
                    .h_full()
                    .w_full()
                    .gap_2()
                    .children(body)
                    .into_any_element(),
                footer: Some(hints.into_any_element()),
                width,
                max_height,
            },
            close,
        )
        .into_any_element()
    }

    /// The public tunnel, and the only way to get one from this window. It is
    /// its own click because it publishes this crab on the internet; a
    /// failure keeps the direct address on the card and says why.
    ///
    /// A gateway with no key can never get one (the tunnel refuses it), so the
    /// card says what is missing instead of offering a button that can only
    /// fail with the gate's English error.
    fn share_tunnel_block(&self, share: &ShareView, cx: &mut Context<Self>) -> AnyElement {
        let shown = palette::current();
        let open = cx.listener(|this, _ev: &ClickEvent, _window, cx| {
            this.instance_share_tunnel(cx);
        });
        let line = |text: String, color: u32| {
            div()
                .w_full()
                .min_w_0()
                .text_size(rems(0.6875))
                .text_color(rgb(color))
                .child(SharedString::from(text))
        };
        let button = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .flex_none()
                .px_3()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .bg(rgb(shown.panel_hi))
                .text_size(rems(0.75))
                .text_color(rgb(shown.text))
                .child(SharedString::from(label))
        };
        let block = div().flex().flex_col().gap_1().w_full();
        let block = match (&share.tunnel, share.tunnel_blocked) {
            (ShareTunnel::Idle | ShareTunnel::Failed(_), Some(blocked)) => {
                block.child(line(blocked.to_string(), shown.text_faint))
            }
            (ShareTunnel::Idle, None) => block.child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(button("instance-share-tunnel", "open public tunnel").on_click(open))
                    .child(line(
                        "only for when the other crab is on a different network: the direct address comes first"
                            .to_string(),
                        shown.text_faint,
                    )),
            ),
            (ShareTunnel::Starting, _) => block.child(line(
                "opening the public tunnel… (the first start downloads cloudflared)"
                    .to_string(),
                shown.text_normal,
            )),
            (ShareTunnel::Up(url), _) => block
                .child(line(
                    "public tunnel active: the link and the QR already use this address".to_string(),
                    shown.green,
                ))
                .child(line(url.clone(), shown.text_faint))
                .child(line(
                    if self.instance_share_owned.is_some() {
                        "closes when you close this card or the desktop app".to_string()
                    } else {
                        "already open from `opencrabs connect`; stop it with `opencrabs connect --stop`"
                            .to_string()
                    },
                    shown.text_hint,
                )),
            (ShareTunnel::Failed(why), None) => block
                .child(line(format!("tunnel: {why}"), shown.warn))
                .child(button("instance-share-tunnel-retry", "try again").on_click(open)),
        };
        block.into_any_element()
    }
}

/// The share card's box for a window: up to 40rem wide and never wider than
/// the window, and as tall as the window allows up to 44rem. Pure so a test
/// can hold it to "never past the window" without one (#3251).
pub(crate) fn share_card_box(rem: f32, viewport_w: f32, viewport_h: f32) -> (f32, f32) {
    // The scrim pads the card by `p_6` on each side (1.5rem), so the room the
    // card has is the window less that margin.
    let margin = 3.0 * rem;
    let width = (40.0 * rem).min((viewport_w - margin).max(0.0));
    let max_height = (44.0 * rem).min((viewport_h - margin).max(0.0));
    (width, max_height)
}

/// Dropping the guard stops cloudflared, which can wait out a grace period:
/// it happens on the background executor, never on the UI thread.
fn stop_tunnel_off_thread(owned: tunnel::OwnedTunnel, cx: &mut Context<Dashboard>) {
    cx.background_executor()
        .spawn(async move { drop(owned) })
        .detach();
}

/// The QR, white on black whatever the theme is: a scanner needs contrast,
/// and dark modules on a dark card are a square no camera reads. Fixed
/// colours, not palette ones.
fn share_qr(share: &ShareView) -> AnyElement {
    if share.width == 0 {
        let shown = palette::current();
        return div()
            .w(rems(8.0))
            .min_w_0()
            .text_size(rems(0.75))
            .text_color(rgb(shown.warn))
            .child(SharedString::from(
                "could not draw the QR code: use the copied link",
            ))
            .into_any_element();
    }
    let mut rows: Vec<AnyElement> = Vec::with_capacity(share.width);
    for y in 0..share.width {
        let mut cells: Vec<AnyElement> = Vec::with_capacity(share.width);
        for x in 0..share.width {
            let dark = share.qr.get(y * share.width + x).copied().unwrap_or(false);
            cells.push(
                div()
                    .w(px(QR_MODULE_PX))
                    .h(px(QR_MODULE_PX))
                    .bg(rgb(if dark { 0x000000 } else { 0xffffff }))
                    .into_any_element(),
            );
        }
        rows.push(div().flex().flex_row().children(cells).into_any_element());
    }
    div()
        .flex()
        .flex_col()
        .p_2()
        .rounded_md()
        .bg(rgb(0xffffff))
        .children(rows)
        .into_any_element()
}

/// One QR module's side in pixels. 4 px over a 33-module code is 132 px, which
/// fits a card and is still big enough for a phone camera to lock on.
const QR_MODULE_PX: f32 = 4.0;

/// The steps the card prints, in the order the other crab needs them.
///
/// Pure and fixed so a test can pin them: the card's value is the instruction,
/// and an instruction that drifts from the flow the other crab actually has is
/// worse than no instruction at all. Each one names the exact control the owner
/// must press on the far side.
pub(crate) fn share_steps() -> [&'static str; 3] {
    [
        "on the other crab (with [gui] instance_rail on): click the sidebar logo and choose \"pair\", or right-click \"this crab\" and \"pair a crab\"",
        "paste the copied link: it fills in the address, the code and the name in one go",
        "press \"pair\": the crab shows up in the list and its sessions open",
    ]
}

/// What the card says about which address to use and what it cannot do.
///
/// Direct first, like `opencrabs connect`: a tailnet or LAN address survives a
/// restart, a quick tunnel's hostname does not. A restarted tunnel has a new
/// hostname, and the paired crab's card takes it as its new address (checked
/// by `host_id`) without a new code. The QR needs a client that reads codes;
/// two desktops paste the link. Discovery on the local network does not
/// exist, so a crab never appears without a code.
pub(crate) const SHARE_FOOTNOTE: &str = "on the same network (LAN or Tailscale) use the direct address; the tunnel is for different networks and changes address on restart: paste the new one into \"new address\" on the other crab, no new code. between two PCs the path is the pasted link; the QR serves a client that can read codes. automatic discovery on the network does not exist yet: without a code, a crab does not show up in the list.";

/// Where the address on the card comes from.
///
/// The bind is the honest answer for a machine on the same network, and the
/// wrong answer for one that is not: a loopback gateway is unreachable, and a
/// LAN address dies the moment the other crab is somewhere else. `opencrabs
/// connect` already solves that with a cloudflared quick tunnel, so the card
/// offers the same path instead of telling the owner to edit TOML and restart
/// the window (2026-11-21, Daniel: "a parte de qr code nao sei como vai
/// funcionar isso a nivel do user").
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ShareTunnel {
    /// No tunnel asked for: the card shows the bind address and its warning.
    Idle,
    /// cloudflared is being resolved, downloaded or started.
    Starting,
    /// A quick tunnel is up. This URL works from anywhere.
    Up(String),
    /// The tunnel could not be opened; the bind address is all that is left.
    Failed(String),
}

impl ShareTunnel {
    /// The button was clicked. Returns whether a tunnel open should start:
    /// from `Idle` and `Failed` (the retry) it moves to `Starting`; while
    /// starting or up a click is a no-op, so a double click never opens two.
    pub(crate) fn click(&mut self) -> bool {
        match self {
            ShareTunnel::Idle | ShareTunnel::Failed(_) => {
                *self = ShareTunnel::Starting;
                true
            }
            ShareTunnel::Starting | ShareTunnel::Up(_) => false,
        }
    }
}

/// A public tunnel the card can hand out: its URL, and the guard that stops
/// it when this window started it (`None` when it was already running).
pub(crate) struct PublicTunnel {
    pub(crate) url: String,
    pub(crate) owned: Option<tunnel::OwnedTunnel>,
}

/// Open the public tunnel for the share card. Runs off the UI thread.
///
/// [`tunnel::open`] is the path `opencrabs connect` takes: the same gate on
/// the gateway, the same reuse of a tunnel already up, the same single spawn
/// of cloudflared. Only a tunnel this call started comes back owned.
fn open_public_tunnel(a2a: &opencrabs::config::A2aConfig) -> Result<PublicTunnel, String> {
    let spec = tunnel::TunnelSpec::on(a2a.port, &a2a.bind);
    match tunnel::open(a2a, &spec) {
        Ok(tunnel::Opened::Started(state)) => Ok(PublicTunnel {
            owned: Some(tunnel::OwnedTunnel::adopt(&spec.state_dir, &state)),
            url: state.url,
        }),
        Ok(tunnel::Opened::Reused(state)) => Ok(PublicTunnel {
            url: state.url,
            owned: None,
        }),
        Err(e) => Err(format!("{e:#}")),
    }
}

/// Why the share card cannot open a public tunnel for this gateway, in the
/// card's words, or `None` when the button can work.
///
/// Mirrors the gate in [`tunnel::open`]: a keyless gateway behind a public
/// URL hands its whole tool surface to anyone who learns the URL, so the
/// tunnel refuses it. The card says so before the click instead of after.
pub(crate) fn tunnel_blocked(a2a: &opencrabs::config::A2aConfig) -> Option<&'static str> {
    if !a2a.enabled {
        return Some(
            "public tunnel unavailable: the A2A gateway is off on this machine. turn it on with [a2a] enabled = true and reopen the desktop app.",
        );
    }
    let no_key = a2a
        .api_key
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .is_empty();
    no_key.then_some(
        "public tunnel unavailable: this machine has no api_key in [a2a], and without it anyone with the link would have full access. set the key (the block below already carries it) and reopen the desktop app.",
    )
}

/// The co-work picker's snapshot. One model for both surfaces: the desktop
/// modal and the terminal's picker share
/// [`opencrabs::tui::app::cowork_picker::CoworkPick`], so a code minted
/// here and a code minted there can never disagree on what it covers
/// (#3452). The snapshot is taken at open time: a session created after
/// the picker opened is not in the rows and so cannot be picked; a minted
/// code sees exactly the ids it was minted with, never a live query.
pub use opencrabs::tui::app::cowork_picker::{CoworkPick, GroupMark};

/// What the card's code grants. The card remembers its grant so the "new
/// code" button re-mints the same one: regenerating a co-work card must
/// never silently widen it to full access, and regenerating a full card
/// must never narrow it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ShareMint {
    /// The default pairing: read and send, every session.
    Full,
    /// A co-work grant (#3447): read-only, narrowed to the picked sessions.
    /// `Selection::All` here is an explicit "every session" pick, not the
    /// default.
    Cowork(Selection),
}

/// The sharing card's model: everything the paint reads, built once when the
/// code is minted. The code exists in plaintext only here and in the store's
/// hash, which is why the card is rebuilt rather than re-read.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ShareView {
    /// What this code grants: the card's title and note come from it, and
    /// the "new code" button re-mints it.
    pub(crate) mint: ShareMint,
    /// The address another crab should dial.
    pub(crate) url: String,
    /// The single-use code.
    pub(crate) code: String,
    /// `opencrabs://pair?…`, which is what the QR carries.
    pub(crate) link: String,
    /// Row-major modules, `width` per side.
    pub(crate) qr: Vec<bool>,
    pub(crate) width: usize,
    /// Why this address will not work from another machine, when it will not.
    pub(crate) warning: Option<String>,
    /// The `[a2a]` block to paste when the config is what is in the way.
    pub(crate) snippet: Option<String>,
    /// Public tunnel state: the card is usable over the internet only when this
    /// is `Up`, and it says so instead of letting the owner assume it.
    pub(crate) tunnel: ShareTunnel,
    /// Why no public tunnel can open for this gateway ([`tunnel_blocked`]):
    /// the card prints it in place of the button.
    pub(crate) tunnel_blocked: Option<&'static str>,
    pub(crate) ttl_secs: u64,
}

/// The address the card prints, with a running tunnel taking precedence.
///
/// Split from `share_target` so the precedence is testable without a config
/// file, a store or a window: a tunnel that is up is an address another machine
/// can actually dial, and the bind address it forwards is not. The warning and
/// the TOML block exist only for the case where nothing is published, so a live
/// tunnel clears both instead of leaving two stale paragraphs on the card.
pub(crate) fn share_address(
    a2a: &opencrabs::config::A2aConfig,
    tunnel: Option<&tunnel::TunnelState>,
) -> (String, Option<String>, Option<String>) {
    if let Some(state) = tunnel {
        return (state.url.clone(), None, None);
    }
    let (url, warning) = share_target(a2a);
    (url, warning, share_config_snippet(a2a))
}

/// The `[a2a]` block this machine needs before another crab can reach it, as
/// text the owner can paste into `config.toml`.
///
/// A warning that names two keys still leaves the owner to assemble them in the
/// right section with the right quotes, and a typo there is a window that will
/// not start. The snippet is that assembly done here: what is missing is filled
/// in with this machine's real address, what is already right is left alone,
/// and a machine that needs nothing gets `None` so a working card never shows a
/// config block it does not need.
pub(crate) fn share_config_snippet(a2a: &opencrabs::config::A2aConfig) -> Option<String> {
    share_config_snippet_on(a2a, &HostAddrs::detect())
}

/// [`share_config_snippet`] over a known set of addresses. With a tailnet the
/// block binds to it and names its `100.x` address rather than every
/// interface: the owner's machines reach it and the coffee-shop wifi does not.
pub(crate) fn share_config_snippet_on(
    a2a: &opencrabs::config::A2aConfig,
    addrs: &HostAddrs,
) -> Option<String> {
    let host = addrs.preferred().unwrap_or("this-machines-ip").to_string();
    let loopback = is_loopback_bind(&a2a.bind);
    let no_key = a2a
        .api_key
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .is_empty();
    if a2a.enabled && !loopback && !no_key {
        return None;
    }
    let mut lines = vec!["[a2a]".to_string()];
    if !a2a.enabled {
        lines.push("enabled = true".to_string());
    }
    if loopback {
        lines.push(match addrs.tailnet.as_deref() {
            Some(ip) => format!("bind = \"{ip}\""),
            None => "bind = \"0.0.0.0\"".to_string(),
        });
    }
    if a2a
        .advertise_url
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .is_empty()
    {
        lines.push(format!("advertise_url = \"http://{host}:{}\"", a2a.port));
    }
    if no_key {
        lines.push("api_key = \"<a-long-key-that-only-you-know>\"".to_string());
    }
    Some(lines.join("\n"))
}

/// The link as QR modules, row-major, and the side length.
///
/// A link that does not fit the largest QR version comes back empty rather
/// than as a half-drawn square: the card then shows the warning and the copy
/// button, which still works.
fn qr_modules(link: &str) -> (Vec<bool>, usize) {
    match qrcode::QrCode::new(link.as_bytes()) {
        Ok(code) => {
            let width = code.width();
            let dark = code
                .to_colors()
                .into_iter()
                .map(|color| color == qrcode::Color::Dark)
                .collect();
            (dark, width)
        }
        Err(_) => (Vec::new(), 0),
    }
}

/// The remote session being read, and the draft going to it.
///
/// No `Clone`, no `PartialEq`, no `Debug`. It holds the same `TranscriptState`
/// the local chat paints from, and that type is neither clonable nor
/// comparable: it carries the loaded rows and their drawn turns. Nothing in the
/// window ever copies or compares two transcripts, so a derive would only be a
/// promise the type cannot keep.
/// A New on a paired crab that has not opened its session yet (#3396).
pub(crate) enum RemoteNew {
    /// `session/create` is on its way to the host. `held` is what the reader
    /// sent meanwhile, oldest first: it goes into the new session once that is
    /// open, never out with no session.
    Creating { held: Vec<String> },
    /// The host refused or could not be reached. The panel says this line
    /// until the reader picks a row or tries again.
    Failed(SharedString),
}

pub(crate) struct RemoteTranscript {
    pub(crate) session_id: uuid::Uuid,
    /// The crab's own facts for this session (#3313): where it works, the
    /// branch, the context window its model was built for, and the pair
    /// answering it. `None` until the crab answers, and for a host on an older
    /// build that does not know `session/facts`.
    pub(crate) facts: Option<instance_client::RemoteFacts>,
    /// The A2A context this session is bound to, as the host reports it. A
    /// send carries it so the message joins this conversation; without it the
    /// host mints a context per message, which is a new session per message
    /// (#3133). `None` until the transcript has been read, and for a session
    /// that has never been spoken to over A2A.
    pub(crate) context_id: Option<String>,
    pub(crate) title: SharedString,
    /// The remote rows, already shaped by the transcript's own rules: the same
    /// state type the local chat paints from, so the two cannot diverge.
    pub(crate) state: transcript::TranscriptState,
    /// Whether anything in `state` is drawable. A session whose rows are all
    /// scaffolding has turns and still nothing to read.
    pub(crate) has_rows: bool,
    /// Why the body is empty or what the last send did, in one line.
    pub(crate) notice: Option<SharedString>,
    pub(crate) sending: bool,
    /// The task this panel is following to its answer, when one is running on
    /// the far side. A2A has no stream to subscribe to, so the reply is only
    /// visible by reading the session again; this is the id the follow loop
    /// polls, and the flag the composer reads to say the other crab is working.
    pub(crate) following: Option<String>,
    /// The body's own scroll, tracked by the transcript painter it is handed to.
    pub(crate) scroll: ScrollHandle,
    /// Whether the reader wants the newest row. A follow tick appends rows while
    /// the far side works, and a one-shot snap cannot hold that: this is the same
    /// state the local transcript uses, so a reader who scrolled back to read
    /// something is not yanked away by an answer landing (#2685).
    pub(crate) follow: Follow,
    /// The far side's turn as its event stream tells it (#3250), folded by the
    /// same `fold_live` a local turn goes through.
    pub(crate) live: transcript::LiveTurn,
    /// The turn the live card shows has ended; the next tail read that lands
    /// holds its rows, so the card steps aside then and not before.
    pub(crate) live_done: bool,
    /// The prompt size the far side's running turn last reported on its
    /// stream (`TokenCount`), the live gauge's reading the way
    /// `turn.ctx_tokens` is the local one's (#3381). `None` once the turn's
    /// rows are in: the newest answer's `input_tokens` speaks then.
    pub(crate) live_ctx: Option<u32>,
    /// The send that is in flight carried a recorded take, so the answer owes
    /// a spoken half (#3322). Set when the message goes out, spent when the
    /// turn ends: a spoken question gets a spoken answer, exactly like a
    /// channel voice note, but only once per turn.
    pub(crate) spoken_wanted: bool,
    /// The crab is reading its answer aloud right now. The panel's card says
    /// so instead of leaving the reader wondering whether the take did
    /// anything at all.
    pub(crate) speaking: bool,
    /// The row the reader is rewriting in place (#3367), the chat's own
    /// inline field (#2826). Held on the pane, because the pane draws it.
    pub(crate) edit: Option<chat_leaf::InlineEdit>,
}

impl RemoteTranscript {
    /// A conversation just asked for: no rows yet, the reader on the newest
    /// row once they land. The panel's open and a split pane's first read
    /// start from the same state (#3402).
    pub(crate) fn opening(session_id: uuid::Uuid, title: String) -> Self {
        Self {
            session_id,
            facts: None,
            context_id: None,
            title: SharedString::from(title),
            state: Default::default(),
            has_rows: false,
            notice: None,
            sending: false,
            following: None,
            scroll: ScrollHandle::new(),
            follow: Follow::new(),
            live: transcript::LiveTurn::default(),
            live_done: false,
            live_ctx: None,
            spoken_wanted: false,
            speaking: false,
            edit: None,
        }
    }
}

/// The pairing form's state, which is also "the form is open".
///
/// The three fields are real [`TextField`]s, not `String`s: a field that only
/// appends is a field you cannot fix a typo in, and a URL pasted from a
/// terminal arrives with a trailing newline and a code that has to replace
/// what is already there. Caret, selection, Home/End and the clipboard chords
/// all come from the same engine the composer uses, so the two cannot drift
/// (2026-11-20: the form was three `div`s printing a `String`, and Ctrl+V did
/// nothing at all).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct GlyphForm {
    /// The crab whose badge is being marked.
    pub(crate) host_id: String,
    /// Its label, so the modal can say which crab without a second lookup.
    pub(crate) label: String,
    pub(crate) field: TextField,
}

impl GlyphForm {
    pub(crate) fn new(host_id: String, label: String, current: Option<String>) -> Self {
        let mut field = TextField::new();
        if let Some(mark) = current.as_deref().and_then(normalise_glyph) {
            field.insert_text(&mark);
        }
        Self {
            host_id,
            label,
            field,
        }
    }
}

/// A paired crab's new address (#3250): which crab, the one field, and
/// whether the check is in flight.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct RepointForm {
    pub(crate) host_id: String,
    /// Its label, so the card can say which crab without a second lookup.
    pub(crate) label: String,
    pub(crate) field: TextField,
    pub(crate) busy: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct PairingForm {
    pub(crate) url: TextField,
    pub(crate) code: TextField,
    pub(crate) label: TextField,
    /// A submit is in flight; the button says so and refuses a second one.
    pub(crate) busy: bool,
    /// Which field the keyboard is in: 0 url, 1 code, 2 label.
    pub(crate) field: usize,
}

impl PairingForm {
    pub(crate) fn busy(mut self) -> Self {
        self.busy = true;
        self
    }

    /// The three fields, in the order Tab walks them.
    pub(crate) fn fields(&self) -> [(&'static str, &TextField); 3] {
        [
            ("crab URL", &self.url),
            ("pairing code", &self.code),
            ("name (optional)", &self.label),
        ]
    }

    /// The field the keyboard is in, for the editing chords.
    pub(crate) fn focused(&mut self) -> &mut TextField {
        match self.field {
            0 => &mut self.url,
            1 => &mut self.code,
            _ => &mut self.label,
        }
    }

    /// Fill the form from a pairing link, which is what the other crab prints
    /// and what the QR carries. Returns whether the text was one.
    ///
    /// The link is the whole point of the QR: reading four fields off a screen
    /// and typing them is where a pairing dies. One paste, both fields.
    pub(crate) fn absorb_link(&mut self, text: &str) -> bool {
        let Some((url, code, label)) = parse_pair_link(text) else {
            return false;
        };
        self.url.set_text(&url);
        self.code.set_text(&code);
        if let Some(label) = label {
            self.label.set_text(&label);
        }
        self.field = 2;
        true
    }
}

/// `opencrabs://pair?url=…&code=…&label=…`, as the sharing modal prints it.
///
/// The scheme is the contract between the two crabs, so the parser is here
/// rather than in a frontend: a link read by the window and a link read by the
/// terminal must mean the same thing.
pub(crate) fn parse_pair_link(text: &str) -> Option<(String, String, Option<String>)> {
    let text = text.trim();
    let rest = text.strip_prefix("opencrabs://pair?")?;
    let mut url = None;
    let mut code = None;
    let mut label = None;
    for pair in rest.split('&') {
        let (key, value) = pair.split_once('=')?;
        let value = percent_decode(value);
        match key {
            "url" => url = Some(value),
            "code" => code = Some(value),
            "label" => label = Some(value),
            _ => {}
        }
    }
    Some((url?, code?, label.filter(|l| !l.is_empty())))
}

/// Percent-decode a query value. The encoder on the printing side is
/// [`percent_encode`], and they are the only two halves of this format.
fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
                match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    Some(byte) => {
                        out.push(byte);
                        i += 3;
                    }
                    None => {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Point the card at a public tunnel URL.
///
/// Everything downstream follows from the address: the link, the QR, and the
/// two blocks that only existed because the bind was unreachable. Clearing them
/// here (rather than in the caller) is what keeps "public tunnel active" and
/// "this machine only accepts local connections" from being on screen at once.
pub(crate) fn apply_tunnel(share: &mut ShareView, url: String, label: &str) {
    share.tunnel = ShareTunnel::Up(url.clone());
    share.url = url;
    share.warning = None;
    share.snippet = None;
    share.link = pair_link(&share.url, &share.code, label);
    let (qr, width) = qr_modules(&share.link);
    share.qr = qr;
    share.width = width;
}

/// A paired crab's sessions as rail rows (#3393).
///
/// A topic whose parent is on the page hangs off that parent as a chip, by
/// `sessions::chip_children_of`, the rule the local rail paints by, so a
/// topic cannot be a chip on this crab and a loose row on another. A topic
/// whose parent is not on the page stays a row. The chips are ordered by the
/// local strip's key, `sessions::chip_order_key`; nothing here is in flight,
/// because the crab's activity travels on its own roster, which badges the
/// row as `running`.
///
/// A row the host has pinned draws its pin and leads the rail, the way a
/// pinned local row does (#3409); the rest keep the host's order. A row the
/// host has closed draws dimmed, the way a closed local row does (#3410).
pub(crate) fn remote_rail_rows_of(
    sessions: &[Session],
    parents: &HashMap<Uuid, Uuid>,
    pinned: &HashSet<Uuid>,
    closed: &HashSet<Uuid>,
    selected: Option<Uuid>,
    running: &HashMap<Uuid, SharedString>,
    expanded: &HashMap<Uuid, std::time::Instant>,
) -> Vec<rail_view::RailRow> {
    let chip_children = sessions::chip_children_of(parents, sessions.iter().map(|s| s.id));
    let mut children_by_parent: HashMap<Uuid, Vec<sessions::RailChip>> = HashMap::new();
    for s in sessions {
        if chip_children.contains(&s.id)
            && let Some(parent) = parents.get(&s.id)
        {
            children_by_parent
                .entry(*parent)
                .or_default()
                .push(sessions::RailChip {
                    id: s.id,
                    title: rail::chip_name(s.title.as_deref(), None),
                    at: s.updated_at,
                    busy: false,
                });
        }
    }
    let now = chrono::Utc::now();
    for kids in children_by_parent.values_mut() {
        kids.sort_by_key(|chip| sessions::chip_order_key(chip, now));
    }
    // Pinned rows first, each group in the host's order: a stable partition.
    let (lead, rest): (Vec<&Session>, Vec<&Session>) = sessions
        .iter()
        // This child paints as a chip on its parent's card, not a row.
        .filter(|s| !chip_children.contains(&s.id))
        .partition(|s| pinned.contains(&s.id));
    lead.into_iter()
        .chain(rest)
        .map(|s| rail_view::RailRow {
            card: sessions::RailCard {
                id: s.id,
                title: s.title.clone().filter(|t| !t.is_empty()),
            },
            // The caller names the crab (#3411): a page on its own has no card.
            host: None,
            favorite: pinned.contains(&s.id),
            flags: rail_view::RailRowFlags {
                selected: selected == Some(s.id),
                cursored: false,
                indented: false,
                // A topic the host closed reads dimmed, the local rail's own
                // `is_closed` read over the host's closed set (#3410).
                closed: closed.contains(&s.id),
                mark: rail_activity::RowState::default(),
                preview: s.model.clone().map(SharedString::from),
                activity: None,
                plan: None,
                flash: false,
                running: running.get(&s.id).cloned(),
                cost: 0.0,
                // The switch already turned the remote's unix seconds into the
                // stamp the rail paints; a session the remote never dated reads
                // as the epoch.
                stamp_at: s.updated_at,
                icon: None,
            },
            chips: children_by_parent
                .get(&s.id)
                .map(|kids| rail_view::RailChips {
                    expanded: expanded.contains_key(&s.id),
                    kids: kids
                        .iter()
                        .map(|kid| rail_view::RailTopic {
                            id: kid.id,
                            title: SharedString::from(kid.title.clone()),
                            mark: rail_activity::RowState::default(),
                            selected: selected == Some(kid.id),
                            plan: None,
                        })
                        .collect(),
                }),
        })
        .collect()
}

/// A card's fold, read from the stored choices (#3411): this machine's card
/// (the empty key) defaults to unfolded, a paired crab to folded. Free and
/// pure so the defaults are testable without a window.
pub(crate) fn group_fold(
    folds: &std::collections::HashMap<String, bool>,
    host: Option<&str>,
) -> bool {
    folds
        .get(host.unwrap_or(""))
        .copied()
        .unwrap_or(host.is_some())
}

/// Store one card's fold, keeping only what differs from its default (#3411).
/// The layout file then holds the reader's choices, not an entry per crab.
pub(crate) fn group_fold_store(
    folds: &mut std::collections::HashMap<String, bool>,
    host: Option<String>,
    folded: bool,
) {
    let key = host.clone().unwrap_or_default();
    if folded == host.is_some() {
        folds.remove(&key);
    } else {
        folds.insert(key, folded);
    }
}

/// The still to keep after swapping away from this crab (#3496).
///
/// A slice empty at the switch (the rail was closed, or a filter hid every
/// row) is not a still: replacing a good list with it, or storing an empty one
/// when there was none, painted the home card as `this crab 0` with no rows
/// and suppressed the switch-back notice. Keeping `None` is the honest answer
/// and the card says so.
pub(crate) fn still_after_swap(
    current: Option<Vec<rail_view::RailRow>>,
    slice: &[rail_view::RailRow],
) -> Option<Vec<rail_view::RailRow>> {
    if slice.is_empty() {
        current
    } else {
        Some(still_rows(slice))
    }
}

/// This machine's rail page as home-card rows (#3496): the paired cards'
/// builder over the local page, stripped like any still. The rows carry no
/// host, so a pick routes home.
pub(crate) fn local_still_of(page: &RailPage) -> Vec<rail_view::RailRow> {
    still_rows(&remote_rail_rows_of(
        &page.sessions,
        &page.parents,
        &page.pinned,
        &HashSet::new(),
        None,
        &HashMap::new(),
        &HashMap::new(),
    ))
}

/// The still of this machine's rail kept while a paired crab holds the window
/// (#3411). Titles, topics, pins, stamps and costs are facts and stay; every
/// live or per-window signal is stripped, because a still must not claim
/// activity, selection or progress the window cannot see from another crab.
pub(crate) fn still_rows(rows: &[rail_view::RailRow]) -> Vec<rail_view::RailRow> {
    rows.iter()
        .cloned()
        .map(|mut row| {
            row.flags.selected = false;
            row.flags.cursored = false;
            row.flags.mark = rail_activity::RowState::default();
            row.flags.activity = None;
            row.flags.plan = None;
            row.flags.flash = false;
            row.flags.running = None;
            if let Some(chips) = row.chips.as_mut() {
                for kid in &mut chips.kids {
                    kid.mark = rail_activity::RowState::default();
                    kid.selected = false;
                    kid.plan = None;
                }
            }
            row
        })
        .collect()
}

/// What the panel shows for the selected remote.
#[derive(Clone, Debug)]
pub(crate) struct RemoteView {
    pub(crate) host_id: String,
    pub(crate) url: String,
    pub(crate) state: RemoteState,
}

#[derive(Clone, Debug)]
pub(crate) enum RemoteState {
    /// The list is in flight.
    Loading,
    /// The crab answered with these sessions, as the same `Session` rows the
    /// local rail holds (#3245), and the parent of every listed topic, keyed
    /// by the topic (#3393). An older host names no parent: the map is empty
    /// and the rail is flat.
    Ready(Vec<Session>, HashMap<Uuid, Uuid>),
    /// It did not answer, or it answered with an error. The string is what the
    /// human reads, so it is the real error, not a code.
    Failed(String),
}

impl RemoteView {
    pub(crate) fn loading(host_id: String) -> Self {
        Self {
            host_id,
            url: String::new(),
            state: RemoteState::Loading,
        }
    }

    pub(crate) fn ready(
        host_id: String,
        url: String,
        sessions: Vec<Session>,
        parents: HashMap<Uuid, Uuid>,
    ) -> Self {
        Self {
            host_id,
            url,
            state: RemoteState::Ready(sessions, parents),
        }
    }

    pub(crate) fn failed(host_id: String, url: String, error: String) -> Self {
        Self {
            host_id,
            url,
            state: RemoteState::Failed(error),
        }
    }
}
