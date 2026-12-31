//! A stop ends the turn instead of asking the service to notice (#2657).
//!
//! The GUI used to hand its cancel token to `send_message_with_tools_and_mode`
//! and nothing else. The service reads that token at the next iteration
//! boundary, so an Esc during a long stream logged `turn cancelled by Esc` and
//! then reported `turn done` a minute or two later. The window has no headless
//! harness, so these checks read the handler source: both runners must race
//! their future against the token, and Esc must reach the focused pane before
//! the window's own turn gate, because a split leaf runs its turn with only
//! `pane.busy` set. The behaviour of `race_turn` itself is pinned by the bin
//! suite (`gui_cancel_race_*`); the wiring is the contract here.

const AGENT_BRIDGE: &str = include_str!("../gui/agent_bridge.rs");
/// The handler, the key reader and the settle arm moved into modules of their
/// own (#2822), so each region below reads the file it lives in.
const DASHBOARD_KEYS: &str = include_str!("../gui/dashboard_keys.rs");
const DASHBOARD_COMMANDS: &str = include_str!("../gui/dashboard_commands.rs");
const DASHBOARD_MESSAGES: &str = include_str!("../gui/dashboard_messages.rs");
const DASHBOARD_TURNS: &str = include_str!("../gui/dashboard_turns.rs");
const DASHBOARD_NAV: &str = include_str!("../gui/dashboard_nav.rs");
const GUI_MAIN: &str = concat!(
    include_str!("../gui/main.rs"),
    include_str!("../gui/app.rs"),
    include_str!("../gui/dashboard_render.rs"),
    include_str!("../gui/dashboard_state.rs"),
);

/// The Esc branch, cut at the line where a stopped turn reports itself.
fn esc_stop_block() -> &'static str {
    let start = DASHBOARD_KEYS
        .find("if ev.keystroke.key == \"escape\" {")
        .expect("on_key has an escape branch");
    let tail = DASHBOARD_KEYS
        .get(start..)
        .expect("the escape branch starts on a char boundary");
    tail.split_once("logging::info(\"turn cancelled by Esc\")")
        .expect("the Esc stop logs its own line")
        .0
}

/// `stop_turn`, from its signature to the end of the file. It is the last
/// handler in its module (#2822), so the slice ends there rather than at the
/// next handler's doc comment, which now lives in another module.
fn stop_turn_body() -> &'static str {
    let start = DASHBOARD_COMMANDS
        .find("fn stop_turn(")
        .expect("the window handles /stop");
    DASHBOARD_COMMANDS
        .get(start..)
        .expect("the handler starts on a char boundary")
}

/// The arm that settles a turn whose future was dropped.
fn cancelled_arm() -> &'static str {
    let start = DASHBOARD_TURNS
        .find("agent_bridge::TurnEvent::Cancelled { session } => {")
        .expect("the window settles a dropped turn");
    DASHBOARD_TURNS
        .get(start..)
        .expect("the settle arm starts on a char boundary")
        .split("agent_bridge::TurnEvent::TurnReverted")
        .next()
        .expect("the settle arm ends before the revert arm")
}

/// A source pin is about the call, not the line layout. There is no
/// `rustfmt.toml`, so `chain_width` is the default 60% of `max_width`: a chain
/// longer than 60 columns is always broken onto one line per link, and a pin
/// that spells the call out as it happened to be formatted then fails on a
/// reformat that changed no behaviour (#3221). Both sides are compared with
/// whitespace removed.
fn layout_free(src: &str) -> String {
    src.chars().filter(|c| !c.is_whitespace()).collect()
}

/// `ctrl_c_press`, from its signature to the repaint that closes it.
fn ctrl_c_press_body() -> &'static str {
    let start = DASHBOARD_NAV
        .find("fn ctrl_c_press(")
        .expect("the window has one Ctrl+C handler");
    DASHBOARD_NAV
        .get(start..)
        .expect("the handler starts on a char boundary")
        // The handler ends on the repaint it asks for (#3102): the hint row is
        // decided from live state now, so the notify is all the field needs.
        .split("cx.notify();")
        .next()
        .expect("the handler ends where the repaint starts")
}

/// The Ctrl+C interceptor's judgement of the press, up to the point it
/// answers it.
fn ctrl_c_interceptor_block() -> &'static str {
    let start = GUI_MAIN
        .find("let falls_to_copy")
        .expect("the interceptor judges the press before answering it");
    GUI_MAIN
        .get(start..)
        .expect("the block starts on a char boundary")
        .split("cx.stop_propagation()")
        .next()
        .expect("the block ends where the press is answered")
}

/// `refresh_focused_surface`, from its signature to the pane stop's doc
/// comment that follows it in the same module.
fn refresh_focused_surface_body() -> &'static str {
    let start = DASHBOARD_COMMANDS
        .find("    pub(crate) fn refresh_focused_surface(")
        .expect("an idle Esc reads the focused surface through one helper");
    DASHBOARD_COMMANDS
        .get(start..)
        .expect("the helper starts on a char boundary")
        .split("    /// Stop the turn the focused split leaf is running")
        .next()
        .expect("the helper ends where the pane stop's doc begins")
}

#[test]
fn gui_cancel_esc_reaches_the_pane_before_the_window_gate() {
    let branch = esc_stop_block();
    let pane_stop = branch
        .find("cancel_focused_pane_turn(\"Esc\"")
        .expect("Esc stops the focused pane's turn");
    let gate = branch
        .find("if !self.turn.busy || self.split_focus().is_some() {")
        .expect("the window still gates its own turn, now on the caret too");
    assert!(
        pane_stop < gate,
        "the pane stop sits before the gate: a split leaf sets pane.busy with \
         self.turn.busy clear, so a gate-first order hands the keyboard back and \
         leaves that turn streaming"
    );
}

#[test]
fn gui_cancel_esc_still_releases_the_window_turn() {
    let branch = esc_stop_block();
    assert!(
        branch.contains("cancel.cancel()"),
        "the window's own turn still drops its future"
    );
    assert!(
        branch.contains("self.turn.busy = false"),
        "and the window still reports itself idle"
    );
}

#[test]
fn gui_cancel_stop_and_esc_share_one_pane_stop() {
    assert!(
        stop_turn_body().contains("cancel_focused_pane_turn(\"/stop\""),
        "/stop reaches the focused pane through the same helper Esc uses"
    );
}

#[test]
fn gui_cancel_the_turn_races_its_stop_token() {
    let shipped = AGENT_BRIDGE
        .split("#[cfg(test)]")
        .next()
        .expect("the bridge ships its source");
    assert!(
        shipped.contains("pub async fn race_turn"),
        "one helper decides what a stopped turn does"
    );
    assert!(
        shipped.contains("_ = cancel.cancelled() => None"),
        "the token wins the race and the turn is dropped where it stands"
    );
    assert_eq!(
        shipped.matches("race_turn(turn, &cancel)").count(),
        2,
        "both runners race: the window's turn and the resumed one"
    );
}

#[test]
fn gui_cancel_the_settle_keeps_the_card_on_screen() {
    let arm = cancelled_arm();
    assert!(
        arm.contains("self.rail.clear(session)"),
        "a dropped turn stops the rail's spinner"
    );
    assert!(
        arm.contains("self.turn.cancel = None"),
        "and the window lets go of the token"
    );
    assert!(
        !arm.contains("reload = "),
        "the settle must not re-read the ledger: a dropped future cannot promise \
         the service stored what it streamed, and a reload now would wipe the \
         text the user can still see"
    );
}

#[test]
fn gui_cancel_esc_gate_asks_where_the_caret_is() {
    let branch = esc_stop_block();
    assert!(
        branch.contains("!self.turn.busy || self.split_focus().is_some()"),
        "the window's own turn is the chat leaf's, so a caret on a pane takes \
         the idle branch instead of cancelling work it cannot see (#2885)"
    );
}

#[test]
fn gui_cancel_esc_returns_the_question_to_the_chat_leaf() {
    let branch = esc_stop_block();
    let owner = branch
        .find("if let Some(sid) = self.chat_session")
        .expect("the handed-back question is gated on the chat leaf's session");
    let field = branch
        .find("self.composer.editor.clone()")
        .expect("the question goes back to the field that owns chat_session");
    assert!(
        owner < field,
        "the field is the chat leaf's own, chosen inside the branch that names \
         its session (#2885)"
    );
    assert!(
        !branch.contains("let composer = self.composer_entity(cx);"),
        "composer_entity resolves the caret, so restoring through it handed one \
         conversation's question to another pane's field, one Enter from being \
         sent to the wrong session (#2885)"
    );
}

#[test]
fn gui_cancel_ctrl_c_reads_the_field_the_caret_is_on() {
    let body = ctrl_c_press_body();
    assert!(
        body.contains("let composer = self.composer_entity(cx);"),
        "the field is the focused composer, not the window's (#2885)"
    );
    assert!(
        !body.contains("self.composer.editor.read(cx).is_empty()"),
        "reading the window's field judged a draft the user was not typing in \
         and then cleared the one they were (#2885)"
    );
    assert!(
        !body.contains("self.pane_focus"),
        "the pane is resolved through the tree, not off an id that a closed \
         pane leaves stale (#2620)"
    );
}

#[test]
fn gui_cancel_ctrl_c_still_quits_the_window() {
    let body = ctrl_c_press_body();
    assert!(
        body.contains("cx.quit();"),
        "two presses still close the window, whatever the split looks like"
    );
    let quit = body
        .find("CtrlCAction::Quit =>")
        .expect("the ladder keeps its last step");
    let arm = body.get(quit..).expect("the arm starts on a char boundary");
    let gate = arm
        .find("if self.split_focus().is_none() {")
        .expect("the window's own turn is gated on the caret (#2885)");
    let take = arm
        .find("self.turn.cancel.take()")
        .expect("the window still drops its own token");
    assert!(
        gate < take,
        "the gate decides the take, so a caret on a pane leaves the chat leaf's \
         turn running"
    );
}

#[test]
fn gui_cancel_interceptor_asks_the_focused_field_for_a_selection() {
    let block = ctrl_c_interceptor_block();
    assert!(
        block.contains("let composer = this.composer_entity(cx);"),
        "a split draws one editor per leaf, so the selection being copied lives \
         in the focused composer (#2885)"
    );
    assert!(
        !block.contains("this.composer.editor.read(cx)"),
        "the window's editor answers for the chat leaf alone, so a selection in \
         a pane never copied and the quit ladder ran instead (#2885)"
    );
}

#[test]
fn gui_cancel_stop_leaves_the_chat_leaves_turn_alone_from_a_pane() {
    let body = stop_turn_body();
    let gate = body
        .find("let cancel = if self.split_focus().is_some() {")
        .expect("the window's own turn is gated on the caret (#2885)");
    let take = body
        .find("self.turn.cancel.take()")
        .expect("the window still takes its own token");
    assert!(
        gate < take,
        "the gate decides the take, so a caret on a pane never stops the chat \
         leaf's turn"
    );
    assert!(
        !body.contains("[self.focused_pane(), self.chat_session]"),
        "the stop clears the offer of the session it can reach, not every \
         session in the split (#2885)"
    );
}

/// #3216: a stopped exchange must survive the send that follows it.
///
/// The stop used to reload nothing, so the cancelled turn stayed marked live
/// and `persisted_turn_is_hidden` kept skipping its persisted copy. The next
/// send's `live.begin` then repointed the only copy of the exchange on screen
/// at the new question, and the cancelled question, its answer and its stop
/// marker vanished until a session switch rebuilt the rows from the ledger.
/// Nothing was deleted; the render just had no owner for them.
#[test]
fn gui_cancel_arms_the_settle_handshake_so_the_exchange_reloads() {
    // The call, spelled once: `layout_free` drops the whitespace rustfmt adds
    // when it breaks the chain, so the pin holds either way (#3221).
    const SETTLE_CALL: &str = "self.turn.settle.begin_after_stop(self.chat_state.row_total());";

    let arm = layout_free(cancelled_arm());
    assert!(
        arm.contains(&layout_free(SETTLE_CALL)),
        "the cancelled arm must arm the settle handshake, or the exchange stays \
         hidden until a session switch (#3216)"
    );
    assert!(
        arm.contains(&layout_free("self.reload_transcript(session, cx);")),
        "the cancelled arm must read the ledger on a budget, not leave the \
         exchange undrawn (#3216)"
    );
    assert!(
        !arm.contains(&layout_free("No reload on purpose")),
        "the old no-reload comment described the bug, not the behaviour (#3216)"
    );
}

/// The count the handshake arms for: the stop writes three rows past what the
/// window last read (question, the turn's own answer row, the stop marker),
/// so a read short of that must keep waiting instead of drawing the exchange
/// without its marker. The GUI is its own bin (`required-features` in
/// Cargo.toml), so the lib tests cannot link `Settle` and the contract is
/// pinned against the source, the way every other cancel pin here is.
#[test]
fn gui_cancel_settle_waits_for_all_three_rows() {
    const CHAT_LEAF: &str = include_str!("../gui/chat_leaf.rs");
    const TURN_SWAP: &str = include_str!("../gui/turn_swap.rs");

    let arm = CHAT_LEAF
        .split_once("pub(crate) fn begin_after_stop(")
        .expect("the stop arms its own handshake")
        .1
        .split_once("/// What each settled turn cost")
        .expect("the method ends where the metrics struct begins");
    assert!(
        arm.0.contains("self.expect = Some(row_total + 3);"),
        "the stop expects question + answer row + stop marker, not just one \
         new row, or the exchange draws before its marker is written (#3216)"
    );

    let landed = TURN_SWAP
        .split_once("pub(crate) fn settle_landed(")
        .expect("the shared landed predicate")
        .1;
    assert!(
        landed.contains(">="),
        "landed is a lower bound on the ledger, the same rule the Done path \
         uses, so the two paths cannot disagree (#3216)"
    );
}

/// `cancel_focused_pane_turn`, from its signature to the `/stop` handler that
/// follows it in the same module.
fn cancel_focused_pane_turn_body() -> &'static str {
    let start = DASHBOARD_COMMANDS
        .find("    pub(crate) fn cancel_focused_pane_turn(")
        .expect("the window stops a pane's turn through one helper");
    DASHBOARD_COMMANDS
        .get(start..)
        .expect("the helper starts on a char boundary")
        .split("    /// `/stop`")
        .next()
        .expect("the helper ends where the /stop handler begins")
}

/// The arm that settles a reverted turn, up to the resume arm after it.
fn reverted_arm() -> &'static str {
    let start = DASHBOARD_TURNS
        .find("agent_bridge::TurnEvent::TurnReverted { session } => {")
        .expect("the window settles a reverted turn");
    DASHBOARD_TURNS
        .get(start..)
        .expect("the revert arm starts on a char boundary")
        .split("agent_bridge::TurnEvent::TurnResumed")
        .next()
        .expect("the revert arm ends before the resume arm")
}

/// #3444: a pane hands an early Esc's question back, and only Esc's.
///
/// The window's Esc has taken the question back since #2635. The pane's stop
/// had one path for every key, so an Esc that beat the first token left the
/// question in the ledger with nobody to answer it and nothing in the field
/// to correct. The hand-back is keyed on the call: `/stop` and Ctrl+C keep
/// the plain stop, because a draft is not what those keys were pressed for.
#[test]
fn gui_cancel_pane_hand_back_is_esc_alone() {
    assert!(
        esc_stop_block().contains("cancel_focused_pane_turn(\"Esc\", true, cx)"),
        "Esc asks the pane's stop for the question back (#3444)"
    );
    assert!(
        ctrl_c_press_body().contains("cancel_focused_pane_turn(\"Ctrl+C\", false, cx)"),
        "Ctrl+C keeps the plain stop"
    );
    assert!(
        stop_turn_body().contains("cancel_focused_pane_turn(\"/stop\", false, cx)"),
        "/stop keeps the plain stop"
    );
}

/// The hand-back keeps the window's two guards (#2635) and runs before the
/// stop. A card marked stopped and then cleared is a stop glyph drawn for a
/// question that is already back in its field.
#[test]
fn gui_cancel_pane_hand_back_keeps_the_windows_guards() {
    let body = cancel_focused_pane_turn_body();
    let gate = body
        .find("if hand_back")
        .expect("the hand-back is the caller's choice");
    let taken = body
        .find("pane.live.user.take()")
        .expect("the question comes off the card");
    let stop = body
        .find("pane.live.stop();")
        .expect("a plain stop still marks its card");
    assert!(
        gate < taken && taken < stop,
        "the hand-back returns before the stop: the card is cleared, never \
         marked stopped over a question that already left it"
    );
    assert!(
        body.contains("pane.live.untouched()"),
        "the model said nothing yet, so there is no answer to lose (#2635)"
    );
    assert!(
        body.contains("editor.read(cx).content.trim().is_empty()"),
        "anything typed since the send is the user's and stays (#2635)"
    );
}

/// The question goes back to the pane's own field, and the turn's rows are cut
/// (#3444). `composer_entity` resolves the caret, and the caret belongs to
/// whichever leaf it moved to: the stopped leaf's own editor is the field that
/// owns the session.
#[test]
fn gui_cancel_pane_hand_back_returns_to_the_panes_own_field() {
    let body = cancel_focused_pane_turn_body();
    assert!(
        body.contains("let editor = pane.read(cx).editor.clone();"),
        "the question returns to the field of the pane that was stopped"
    );
    assert!(
        !body.contains("composer_entity(cx)"),
        "the caret's field can be another pane's one key later (#2885)"
    );
    assert!(
        body.contains("agent_bridge::spawn_undo_last_turn("),
        "the turn opened its rows before the provider was asked: cut them, or \
         the next read redraws the bubble the user took back (#2635)"
    );
    let handed = body
        .find("pane question handed back by {why}")
        .expect("a hand-back logs its own line");
    let plain = body
        .find("pane turn cancelled by {why}")
        .expect("a plain stop still logs its line");
    assert!(
        handed < plain,
        "the hand-back returns first, so one stop is one line in the log"
    );
    assert!(
        body.contains("Operation cancelled. Sending the {waiting} queued."),
        "a handed-back stop with a queue still says what it is sending (#2631)"
    );
}

/// #3444: a reverted turn reloads the leaf it was taken back from.
///
/// The undo deletes the turn's rows and says so with `TurnReverted`. The
/// window re-reads its rows on that event. A split leaf draws from its own
/// copy of the conversation, so without its own read the bubble the user just
/// took back stayed on the pane until some later reload.
#[test]
fn gui_cancel_pane_revert_reloads_the_panes_rows() {
    let arm = reverted_arm();
    let window = arm
        .find("if self.chat_state.session() == Some(session) {")
        .expect("the chat leaf's rows are still re-read (#2635)");
    let pane = arm
        .find("else if self.pane_view(session).is_some() {")
        .expect("a split leaf's rows are re-read too (#3444)");
    assert!(
        window < pane,
        "the leaf's read is the other branch, not a replacement for the window's"
    );
    assert!(
        arm.contains("self.reload_pane(session, cx);"),
        "the leaf reads its own rows, not the window's"
    );
}

/// The same source with its comment lines dropped, so a pin can read the
/// statements of a block in a row without copying the prose between them.
fn code_only(src: &str) -> String {
    src.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// #3444: a handed-back question is never recorded as a stopped turn.
///
/// The undo cuts the question and its placeholder, so a stop marker written
/// for that turn has no turn to sit under. It glued onto the finished turn
/// before it, whose header then said Stopped, and a marker that landed before
/// the undo read made the undo bail and leave the bubble. The settle arm
/// reads the hand-back off the first card that owns the turn, in the order
/// the streamed answer is read, and skips the record. The recovery ticket
/// still goes (#2850): the future that would have dropped it is gone.
#[test]
fn gui_cancel_a_handed_back_stop_writes_no_marker() {
    let arm = cancelled_arm();
    let read = arm
        .find("let handed_back = ")
        .expect("the settle arm asks whether the question was handed back");
    let parked = arm
        .find("self.stashed.remove(&session)")
        .expect("the parked copy of a switched-away turn still retires");
    assert!(
        read < parked,
        "the parked card is read before it is dropped, or a switched-away \
         hand-back settles as a stop"
    );
    assert_eq!(
        arm.matches(".live.handed_back()").count(),
        3,
        "three cards can own a turn: the pane, the parked copy, the window"
    );
    let record = arm
        .find("agent_bridge::spawn_record_turn_stopped(")
        .expect("a plain stop is still recorded (#2811)");
    let before = arm
        .get(..record)
        .expect("the record call starts on a char boundary");
    let gate = before
        .rfind("if handed_back {")
        .expect("the record is gated on the hand-back");
    assert!(
        before
            .get(gate..)
            .expect("the gate starts on a char boundary")
            .contains("agent_bridge::spawn_drop_turn_ticket("),
        "the hand-back branch drops the ticket (#2850) and the else branch \
         records the stop"
    );
}

/// #3444: a handed-back stop in the window skips the wait, the read and the
/// verdict.
///
/// The handshake waits for rows a hand-back never writes, and the stop glyph
/// is a verdict for a card that is already empty. The rest of the settle
/// still runs: the rate, the busy flag and the token.
#[test]
fn gui_cancel_a_handed_back_window_stop_skips_the_settle_and_the_verdict() {
    let arm = code_only(cancelled_arm());
    let window = arm
        .find("if self.chat_state.session() == Some(session) {")
        .expect("the window's own turn settles in its own branch");
    let branch = arm
        .get(window..)
        .expect("the window branch starts on a char boundary")
        .split("self.turn.cancel = None;")
        .next()
        .expect("the window branch ends where it lets go of the token");
    let tight = layout_free(branch);
    assert!(
        tight.contains(&layout_free(
            "if !handed_back { \
             self.turn.settle.begin_after_stop(self.chat_state.row_total()); \
             self.reload_transcript(session, cx); \
             } \
             self.turn.live.finalize(None);"
        )),
        "the handshake and its read sit inside the gate, and the rate still \
         finishes outside it (#3216)"
    );
    assert!(
        tight.contains(&layout_free(
            "self.turn.busy = false; \
             self.turn.live.thinking = false; \
             if !handed_back { self.turn.live.stop(); }"
        )),
        "the window reports itself idle whatever the stop was, and only a \
         plain stop takes the verdict (#2811)"
    );
}

/// #3444: a split leaf's handed-back card takes no verdict either. Its rate,
/// its busy flag and its token settle the same way as for a plain stop.
#[test]
fn gui_cancel_a_handed_back_pane_stop_skips_the_verdict() {
    let arm = code_only(cancelled_arm());
    let leaf = arm
        .find("pane.update(cx, |pane, cx| {")
        .expect("the split leaf settles inside its own card");
    let body = arm
        .get(leaf..)
        .expect("the leaf's settle starts on a char boundary")
        .split("self.drain_pane_pending(session, cx);")
        .next()
        .expect("the leaf's queue still becomes the next turn (#2695)");
    assert!(
        layout_free(body).contains(&layout_free(
            "pane.live.finalize(None); \
             pane.live.thinking = false; \
             if !handed_back { pane.live.stop(); } \
             pane.busy = false; \
             pane.cancel = None;"
        )),
        "only a plain stop marks the leaf's card, and everything else about \
         its settle still runs (#2811)"
    );
}

/// #3444: what a hand-back leaves on the card, and what keeps it apart from
/// a hidden prompt.
///
/// A hidden prompt paints no question either (#3269), but its card is a
/// running turn. Without the start time in the predicate, a hidden-prompt
/// turn stopped by Ctrl+C read as a hand-back: no verdict, no answer row, a
/// stop that vanished on the next read (#2811, #2851).
#[test]
fn gui_cancel_a_hand_back_is_told_apart_from_a_hidden_prompt() {
    const CARD: &str = include_str!("../gui/transcript.rs");
    let predicate = CARD
        .split_once("pub fn handed_back(&self) -> bool {")
        .expect("the card says whether its question was handed back")
        .1
        .split_once("/// Start a fresh turn:")
        .expect("the predicate ends where the next card method begins")
        .0;
    assert!(
        layout_free(predicate)
            .contains("self.user.is_none()&&self.started.is_none()&&!self.stopped"),
        "a hand-back takes the question off the card and marks nothing \
         stopped, and the start time is what tells it from a running turn"
    );
}

/// #3444: the ticket of a handed-back turn still goes, and nothing else is
/// written for it.
#[test]
fn gui_cancel_a_handed_back_stop_still_drops_the_ticket() {
    let shipped = AGENT_BRIDGE
        .split("#[cfg(test)]")
        .next()
        .expect("the bridge ships its source");
    let body = shipped
        .split_once("pub fn spawn_drop_turn_ticket(")
        .expect("the hand-back has its own thread")
        .1
        .split_once("/// Delete the rows a turn wrote before it was stopped")
        .expect("the undo follows the ticket")
        .0;
    assert!(
        body.contains("pending.delete_session(session_id)"),
        "the turn is over because the user took it back, so no later boot may \
         replay it (#2850)"
    );
    assert!(
        !body.contains("record_stopped_turn"),
        "a handed-back turn is never recorded: its rows are the undo's to cut (#2635)"
    );
    let record = shipped
        .split_once("pub fn spawn_record_turn_stopped(")
        .expect("the plain stop is still recorded in one place")
        .1
        .split_once("/// Generate the personalized brain files")
        .expect("the brain generator follows the stop")
        .0;
    assert!(
        record.contains("messages.record_stopped_turn(session_id, answer)")
            && record.contains("pending.delete_session(session_id)"),
        "the plain stop still writes its verdict and drops its ticket (#2811, #2850)"
    );
}

/// #3444: a stopped split leaf waits for its own marker before the rows
/// replace its card.
///
/// The pane branch cleared the card and read the rows in the same frame, so
/// the read could run before the marker thread wrote its row, and the turn
/// came back Finished with the stop gone from the screen. The settle now
/// parks the exchange, arms the wait and reads again. It runs after the
/// queue drain, because a flush wipes the card and only what is left of it
/// can be kept, and before the rail lets the turn go.
#[test]
fn gui_cancel_a_stopped_pane_waits_for_its_marker() {
    let arm = code_only(cancelled_arm());
    let (before, after) = arm
        .split_once("self.drain_pane_pending(session, cx);")
        .expect("the leaf's queue still becomes the next turn (#2695)");
    let (_, settled) = after
        .split_once("self.settle_stopped_pane(session, cx);")
        .expect("the settle follows the drain, which wipes the card it keeps");
    let rail = "self.rail.clear(session)";
    assert!(
        !before.contains(rail) && settled.contains(rail),
        "the settle runs before the rail lets the stopped turn go"
    );
}

/// #3444: a read that lands before the marker applies nothing.
///
/// The wait's gate sits in front of the claim and the apply: no numbers are
/// taken and no row is drawn while the marker is missing. The read comes
/// back one tick later, and only for a leaf whose wait is still armed.
#[test]
fn gui_cancel_a_stopped_pane_holds_its_read_until_the_marker_lands() {
    const TURN_SWAP: &str = include_str!("../gui/turn_swap.rs");
    let production = DASHBOARD_TURNS
        .split_once("    pub(crate) fn reload_pane(")
        .expect("the pane reload exists")
        .1
        .split_once("    /// Send one turn to the session it belongs to")
        .expect("the next method follows")
        .0;
    let tight = layout_free(&code_only(production));
    let gate = tight
        .find(&layout_free(
            "transcript::stop_marker_landed(&turns, armed)",
        ))
        .expect("the read asks the rows for the marker");
    let hold = tight
        .find(&layout_free(
            "this.reread_stopped_pane(session, cx); return;",
        ))
        .expect("a short read comes back a tick later instead of applying");
    let claim = tight
        .find(&layout_free(
            "let mut turns = this.claim_pane_metrics(session, turns);",
        ))
        .expect("the landed turn takes the numbers it showed in flight (#2632)");
    let apply = tight
        .find(&layout_free("pane.transcript.turns = turns;"))
        .expect("the read applies the rows");
    assert!(
        gate < hold && hold < claim && claim < apply,
        "the gate, then the hold, and only then the claim and the rows"
    );
    let reread = production
        .split_once("fn reread_stopped_pane(")
        .expect("the stopped leaf reads its rows again")
        .1;
    assert!(
        layout_free(reread).contains(&layout_free(
            "if this.pane_view(session).is_some_and(|pane| pane.read(cx).stop_settle.is_some()) { \
             this.reload_pane(session, cx); }"
        )),
        "a tick reads again only for a leaf whose wait is still armed"
    );
    assert!(
        reread.contains("cx.background_executor().timer(STOP_SETTLE_TICK).await;"),
        "the read comes back one settle tick later"
    );
    assert!(
        TURN_SWAP.contains("pub(crate) const STOP_SETTLE_TICK: std::time::Duration ="),
        "the tick is defined beside the settle budget"
    );
}

/// #3444: an idle Esc reads the surface the caret is on again.
///
/// A settle that ran out of its budget left a stopped card on the screen for
/// good, and a read that failed left its error line in place of the
/// conversation, and no key asked for either again. The idle branch of Esc
/// makes that one request now. It comes after the rail blur, so the leaf
/// being read is the one just handed the keyboard, and before the repaint,
/// so the frame is drawn from what the read brought back. The branch makes
/// no read of its own: which card is worth reading is the helper's rule, the
/// way the pane stop's is.
#[test]
fn gui_cancel_an_idle_esc_reads_the_focused_surface_again() {
    let branch = esc_stop_block();
    let gate = branch
        .find("if !self.turn.busy || self.split_focus().is_some() {")
        .expect("the window still gates its own turn, now on the caret too");
    let idle = branch
        .get(gate..)
        .expect("the idle branch starts on a char boundary");
    let tight = layout_free(&code_only(idle));
    let blur = tight
        .find(&layout_free("self.rail_focused = false;"))
        .expect("the idle branch still hands the keyboard back");
    let refresh = tight
        .find(&layout_free("self.refresh_focused_surface(cx);"))
        .expect("the idle branch asks the helper for the read");
    let repaint = layout_free("self.refresh_focused_surface(cx); cx.notify(); return;");
    assert!(
        blur < refresh,
        "the rail gives up the keyboard first, then the caret's surface is read"
    );
    assert!(
        tight.contains(&repaint),
        "the read is asked for before the branch repaints and returns"
    );
    assert_eq!(
        branch.matches("self.refresh_focused_surface(cx);").count(),
        1,
        "the branch asks once and the helper decides what the ask is worth"
    );
    for own_read in [
        "self.reload_pane(",
        "self.reload_transcript(",
        "self.settle_stopped_pane(",
        "self.turn.settle.begin_after_stop(",
    ] {
        assert!(
            !branch.contains(own_read),
            "the branch delegates its read: {own_read} belongs to the helper alone"
        );
    }
}

/// #3444: the refresh reads each card for what it is before it asks.
///
/// The caret picks the leaf, and only that leaf's card is read, so the
/// window's own turn is never asked about from a pane (#2616). On both
/// leaves a running turn and a wait already armed end the request, so a
/// press never stacks a second read on one in flight. A stopped chat card
/// arms the stop's wait before it reads: read without the count, rows short
/// of the marker would drop the card and draw the turn as finished. An empty
/// card reads, and anything else stays on screen as it is.
#[test]
fn gui_cancel_the_refresh_reads_each_card_before_it_asks() {
    let tight = layout_free(&code_only(refresh_focused_surface_body()));
    let chat_leaf = tight
        .find(&layout_free("let Some(id) = self.split_focus() else {"))
        .expect("the caret's leaf is resolved first, None being the chat leaf");
    let chat_gate = tight
        .find(&layout_free(
            "if self.turn.busy || self.turn.settle.expect.is_some() { return; }",
        ))
        .expect("a running window turn or a wait already armed ends the request");
    let rearm = layout_free("self.turn.settle.begin_after_stop(self.chat_state.row_total());");
    let chat_rearm = tight
        .find(&rearm)
        .expect("a stopped chat card arms the stop's wait again");
    let chat_read = tight
        .find(&layout_free("self.reload_transcript(sid, cx);"))
        .expect("the chat leaf's rows are read again");
    let pane_leaf = tight
        .find(&layout_free("let Some(pane) = self.pane_view(id) else {"))
        .expect("a pane is resolved through the tree, on screen or parked");
    assert!(
        chat_leaf < chat_gate
            && chat_gate < chat_rearm
            && chat_rearm < chat_read
            && chat_read < pane_leaf,
        "the chat leaf comes first and whole: gated, then the wait is armed, \
         then the read, and only then the pane, so the window's own turn is \
         never asked about from a pane (#2616)"
    );
    let card = tight
        .find(&layout_free(
            "pane.busy, pane.stop_settle.is_some(), pane.live.stopped, \
             pane.live.is_empty()",
        ))
        .expect("the pane's card is read for what it is");
    let asks = tight
        .find(&layout_free(
            "if running || waiting { return; } if stopped { \
             self.settle_stopped_pane(id, cx); } else if empty { \
             self.reload_pane(id, cx); }",
        ))
        .expect("a stopped card settles, an empty card reads, the rest is left");
    assert!(
        pane_leaf < card && card < asks,
        "the pane is resolved and its card read before anything is asked for"
    );
}

/// `reload_transcript`, from its signature to the metrics helper after it.
fn reload_transcript_body() -> &'static str {
    let start = DASHBOARD_MESSAGES
        .find("    pub(crate) fn reload_transcript(")
        .expect("the window reloads the transcript through one method");
    DASHBOARD_MESSAGES
        .get(start..)
        .expect("the reload starts on a char boundary")
        .split("    pub(crate) fn attach_pending_metrics(")
        .next()
        .expect("the reload ends where the metrics helper begins")
}

/// The retry arm of the settle, from its verdict to the recheck arm after it.
fn settle_retry_arm() -> &'static str {
    let body = reload_transcript_body();
    let start = body
        .find("chat_leaf::Short::Retry => {")
        .expect("a short read under the budget retries");
    body.get(start..)
        .expect("the retry arm starts on a char boundary")
        .split("chat_leaf::Short::Recheck => {")
        .next()
        .expect("the retry arm ends where the recheck arm begins")
}

/// #3579: a finished turn's short reads are paced and counted without a
/// ceiling they can hit.
///
/// The 2026-12-31 debug crash: the retries re-read the ledger the moment the
/// last read returned, 255 of them inside 1.5 s, into a `u8` counter whose
/// 256th store was `attempt + 1`. The window panicked under the macOS
/// dispatcher's C trampoline, the unwind could not cross it, and the process
/// aborted. Three pins, one per fault: the counter is not a `u8`, the short
/// read is `Settle::short`'s verdict and never a bare `+ 1`, and the retry
/// waits a tick instead of recursing at once. The GUI is its own bin
/// (`required-features` in Cargo.toml), so the lib tests cannot link it and
/// the contract is pinned against the source, the way every other pin here is.
#[test]
fn gui_settle_retry_counts_wide_and_waits_between_reads() {
    const CHAT_LEAF: &str = include_str!("../gui/chat_leaf.rs");
    const TURN_SWAP: &str = include_str!("../gui/turn_swap.rs");

    let field = CHAT_LEAF
        .split_once("pub(crate) retries: ")
        .expect("the settle keeps a retry count")
        .1;
    let ty = field
        .split(';')
        .next()
        .expect("the count is a plain field");
    assert_ne!(
        ty, "u8",
        "the count was a u8 and its 256th store overflowed (#3579); the \
         budget spans more reads than a byte can hold"
    );

    let short = CHAT_LEAF
        .split_once("pub(crate) fn short(")
        .expect("the short read is one method's verdict")
        .1
        .split_once("pub(crate) enum Short")
        .expect("the method ends where its verdict begins")
        .0;
    assert!(
        short.contains("self.retries.saturating_add(1)"),
        "the count saturates, so no deadline can overflow it however wide the \
         field is (#3579)"
    );

    let arm = settle_retry_arm();
    let tight = layout_free(arm);
    assert!(
        !tight.contains("attempt+1"),
        "the retry arm does no arithmetic of its own: `Settle::short` counted \
         the read and the arm prints what it stored (#3579)"
    );
    assert!(
        arm.contains("this.reread_transcript(sid, cx);"),
        "the retry waits a tick through `reread_transcript`, it does not \
         re-read the ledger from inside the last read's own update (#3579)"
    );
    assert!(
        !arm.contains("this.reload_transcript(sid, cx);"),
        "an immediate `reload_transcript` in the retry arm is the unpaced loop \
         again, nine hundred SQLite reads per stuck turn (#3579)"
    );

    let reread = DASHBOARD_MESSAGES
        .split_once("    fn reread_transcript(")
        .expect("the settle re-reads through one helper")
        .1
        .split_once("    pub(crate) fn attach_pending_metrics(")
        .expect("the helper ends where the metrics helper begins")
        .0;
    assert!(
        reread.contains("cx.background_executor().timer(SETTLE_TICK).await;"),
        "the tick is `SETTLE_TICK`, the cadence the budget is divided by, not \
         an ad-hoc sleep (#3579)"
    );
    assert!(
        reread.contains("this.turn.settle.expect.is_some()"),
        "a tick that outlives its wait lands nowhere: the chain stops once \
         the rows arrived, the budget ran out or another turn was armed"
    );

    // The budget must stay the real bound: a tick too short is the old loop
    // with a type change, and the pinned ratio is what keeps it honest.
    let tick = TURN_SWAP
        .split_once("pub(crate) const SETTLE_TICK: std::time::Duration = ")
        .expect("the settle waits a named tick")
        .1;
    assert!(
        tick.contains("from_millis("),
        "the tick is spelled in milliseconds, so the reads-per-budget pin in \
         the bin's own tests reads as plain arithmetic (#3579)"
    );
}
