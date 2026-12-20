//! The remote-instance rail is opt-in (#3178): a user who never asked for
//! remote-instance management keeps the rail as it was, with no crabs under
//! its logo (#3250). The window has no headless
//! harness, so the mount rule is checked where it is written, in source, and
//! the config key gets the same default-off and round-trip pins the other
//! `[gui]` keys have.

use crate::config::types::GuiConfig;

const GUI_MOUNT: &str = concat!(
    include_str!("../gui/app.rs"),
    include_str!("../gui/dashboard_render.rs"),
    include_str!("../gui/dashboard_state.rs"),
);

/// Where the crabs' frame is built and handed to the rail (#3250).
const CRABS: &str = concat!(
    include_str!("../gui/dashboard_instances.rs"),
    include_str!("../gui/dashboard_rail.rs"),
);

#[test]
fn instance_rail_is_off_by_default() {
    let config = GuiConfig::default();
    assert!(
        !config.instance_rail,
        "the rail must be opt-in, never on for a fresh install"
    );
}

#[test]
fn instance_rail_round_trips_through_toml() {
    let config: GuiConfig = toml::from_str("instance_rail = true").unwrap();
    assert!(config.instance_rail);
    let back = toml::to_string(&config).unwrap();
    let config: GuiConfig = toml::from_str(&back).unwrap();
    assert!(config.instance_rail);
}

/// The crabs have no column (#3250): nothing mounts a strip, the crabs ride
/// the rail's frame, and that frame carries them only behind the gate. The
/// startup store read and probe loop sit behind it too: a flag-off user pays
/// nothing, not even a five-second network probe.
#[test]
fn the_crabs_and_their_start_up_work_are_behind_the_gate() {
    assert!(
        !GUI_MOUNT.contains("instance_strip_element"),
        "the crabs unfold under the logo; no column of their own is mounted"
    );
    let frame = CRABS
        .split("pub(crate) fn crab_list_frame(")
        .nth(1)
        .and_then(|tail| tail.split("\n    pub(crate) fn ").next())
        .expect("the crabs' frame is built in one place");
    let gate = frame
        .find("if !self.instance_rail {")
        .expect("the frame is gated");
    let built = frame
        .find("StripFrame::from_model(")
        .expect("the frame is built from the model");
    assert!(gate < built, "the gate answers before any crab is read");
    assert!(
        frame.contains("return None;"),
        "with the gate off the rail gets no crabs at all"
    );
    assert!(
        CRABS.contains("let crabs = self.crab_list_frame();"),
        "the rail's frame takes its crabs through the gated builder"
    );
    let startup = GUI_MOUNT
        .split("The rail is opt-in\n                // (#3178)")
        .nth(1)
        .expect("the startup block names the opt-in rule");
    assert!(
        startup.contains("if this.instance_rail {"),
        "the store read and the probe loop sit behind the gate"
    );
    assert!(
        startup.contains("this.enable_instance_rail(cx);"),
        "both startup costs go through the one mount path, inside the gate"
    );
}

/// The settings row applies on save (#3318): the config reload mounts or
/// drops the rail, so it no longer carries the restart chip.
#[test]
fn the_settings_row_applies_on_save() {
    let src = include_str!("../gui/settings_view.rs");
    let spec = src
        .split("key: \"instance_rail\",")
        .nth(1)
        .and_then(|tail| tail.split("SettingSpec {").next())
        .expect("the instance_rail spec exists");
    assert!(
        spec.contains("restart: false,"),
        "the row applies on save, so it must not claim a restart"
    );
    assert!(
        spec.contains("SettingsSection::Connect,"),
        "the row groups under Connect any crab"
    );
    assert!(
        src.contains("(\"gui\", \"instance_rail\") => RowValue::Bool(g.instance_rail)"),
        "the spec has a reader"
    );
}

/// The reload is the path that makes a save apply: it compares the config to
/// the live field and calls the mount or the drop (#3318).
#[test]
fn a_config_reload_applies_the_gate() {
    let src = include_str!("../gui/dashboard_config.rs");
    assert!(
        src.contains("config.gui.instance_rail != self.instance_rail"),
        "the reload compares the saved gate to the live one"
    );
    assert!(
        src.contains("self.enable_instance_rail(cx);")
            && src.contains("self.disable_instance_rail(cx);"),
        "both directions of the toggle are applied"
    );
}

/// Turning the rail off takes the crabs with it (#3369). Left in the model,
/// they kept the probe pinging every five seconds and let the crabs chord
/// open a paired machine with no rail on screen. The loop takes its targets
/// from the model, so an empty one parks it.
#[test]
fn the_dropped_rail_takes_its_crabs_with_it() {
    let off = CRABS
        .split("pub(crate) fn disable_instance_rail(")
        .nth(1)
        .and_then(|tail| tail.split("\n    pub(crate) fn ").next())
        .expect("the drop");
    assert!(
        off.contains("self.instance_rail = false;"),
        "the gate answers first"
    );
    let home = off
        .find("self.crab_switch(None, cx);")
        .expect("a paired crab on screen goes home");
    let emptied = off
        .find("self.instances = Instances::default();")
        .expect("the drop empties the crabs");
    assert!(home < emptied, "the crabs go after the swap home");
    let probe = CRABS
        .split("pub(crate) fn spawn_instance_probe(")
        .nth(1)
        .and_then(|tail| tail.split("\n    pub(crate) fn ").next())
        .expect("the probe loop");
    assert!(
        probe.contains("this.instances") && probe.contains("if targets.is_empty() {"),
        "the loop takes its targets from the model and parks on an empty one"
    );
}

/// A rail that comes back reads the store again (#3369). Only the first
/// mount did, so after an off and on the crabs were whatever the drop had
/// left, which is now nothing.
#[test]
fn the_rail_reads_the_store_on_every_mount() {
    let mount = CRABS
        .split("pub(crate) fn enable_instance_rail(")
        .nth(1)
        .and_then(|tail| tail.split("\n    pub(crate) fn ").next())
        .expect("the mount");
    let gate = mount
        .find("self.instance_rail = true;")
        .expect("the mount turns the gate on");
    let read = mount
        .find("self.load_instances(cx);")
        .expect("the mount reads the store");
    let spawned = mount
        .find("if self.instance_probe_spawned {")
        .expect("the probe is started once");
    assert!(gate < read, "the gate is on before the store is read");
    assert!(
        read < spawned,
        "a later mount still reads the store, so the read sits before the return"
    );
    assert_eq!(
        mount.matches("self.load_instances(cx);").count(),
        1,
        "one read per mount"
    );
}

/// A crab swap closes the settings modal (#3370). Its table is one
/// machine's config and its writes go to the crab it was opened on, so a
/// modal left up across the drop kept writing to the paired crab the rail
/// had just taken off screen.
#[test]
fn a_swap_closes_the_settings_modal() {
    let switch = CRABS
        .split("pub(crate) fn crab_switch(")
        .nth(1)
        .and_then(|tail| tail.split("\n    pub(crate) fn ").next())
        .expect("the switch");
    let same_crab = switch
        .find("if self.crab.host_id() == target.host_id() {")
        .expect("a same-crab swap returns early");
    let close = switch
        .find("if self.settings_open {")
        .expect("the swap asks whether the modal is up");
    let taken = switch
        .find("self.crab = target;")
        .expect("the swap takes the new crab");
    assert!(
        same_crab < close && close < taken,
        "the modal closes on a real swap, before the new crab is taken"
    );
    assert!(
        switch.contains("self.close_settings(cx);"),
        "it closes through the one path that drops the crab it wrote to"
    );
    let settings = include_str!("../gui/dashboard_settings.rs");
    let shut = settings
        .split("pub(crate) fn close_settings(")
        .nth(1)
        .and_then(|tail| tail.split("\n    fn ").next())
        .expect("the close");
    assert!(
        shut.contains("self.settings_open = false;") && shut.contains("self.settings_crab = None;"),
        "a closed modal owns no crab: the next open decides again"
    );
    assert!(
        settings.contains("if let Some(crab) = self.settings_crab.clone() {"),
        "which matters because a row is written to whatever crab the modal holds"
    );
}

/// With the gate off the Seeker lists no crab and a crab row does nothing
/// (#3250): the rows come from the same gated frame the rail reads, and the
/// handler they reach answers the gate before anything else.
#[test]
fn the_seeker_offers_no_crab_with_the_gate_off() {
    let finder = include_str!("../gui/dashboard_finder.rs");
    let listed = finder
        .split("crate::instance_strip::seeker_items(")
        .nth(1)
        .and_then(|tail| tail.split(';').next())
        .expect("the Seeker lists the crabs in one place");
    assert!(
        listed.contains("self.crab_list_frame()"),
        "the Seeker's crab rows come from the gated frame"
    );
    let pick = CRABS
        .split("pub(crate) fn run_crab_pick(")
        .nth(1)
        .and_then(|tail| tail.split("match pick").next())
        .expect("a crab row's handler");
    assert!(
        pick.contains("if !self.instance_rail {") && pick.contains("return;"),
        "a crab row does nothing with the gate off"
    );
}

/// With the gate off no event stream and no remote call can start: the
/// window only ever holds a paired crab it read from the store, and the store
/// is read behind the gate.
#[test]
fn nothing_reaches_a_remote_crab_with_the_gate_off() {
    let switch = CRABS
        .split("pub(crate) fn crab_switch(")
        .nth(1)
        .and_then(|tail| tail.split("\n    pub(crate) fn ").next())
        .expect("the switch");
    assert!(
        switch.contains("Some(host_id) => match self.instances.get(host_id) {")
            && switch.contains("None => return,"),
        "a paired crab is only ever taken from the instances the store filled"
    );
    let pump = CRABS
        .split("pub(crate) fn pump_remote_events(")
        .nth(1)
        .and_then(|tail| tail.split("\n    pub(crate) fn ").next())
        .expect("the event pump");
    assert!(
        pump.contains("self.crab.as_remote()"),
        "the event stream opens only on a paired crab the window holds"
    );
}

/// The grouped rail (#3411): every crab is one collapsible card, this
/// machine's first, and the logo's list offers pairing alone, so no crab is
/// drawn twice.
#[test]
fn every_crab_is_a_card_and_the_logo_pairs_only() {
    let rail = include_str!("../gui/rail_view.rs");
    let list = rail
        .split("fn crab_list(")
        .nth(1)
        .and_then(|tail| tail.split("\n    fn ").next())
        .expect("the logo's list");
    assert!(
        list.contains("crab_pair_row"),
        "pairing stays under the logo: {list}"
    );
    assert!(
        !list.contains("badge_square") && !list.contains("home_square"),
        "no crab is drawn twice; the cards live in the rail: {list}"
    );
    let header = rail
        .split("fn crab_group_header(")
        .nth(1)
        .and_then(|tail| tail.split("\n    fn ").next())
        .expect("the card header");
    for piece in ["chevron", "badge_square", "home_square", "count"] {
        assert!(
            header.contains(piece),
            "the header paints its {piece}: {header}"
        );
    }
    assert!(
        !include_str!("../gui/dashboard_rail.rs").contains("remote_rail_rows()"),
        "the full-rail swap is gone: cards sit side by side, not one instead \
         of the other"
    );
    let assembly = include_str!("../gui/dashboard_rail.rs");
    assert!(
        assembly.contains("groups = Some(cards);"),
        "the frame carries the grouped cards"
    );
    // The card's rows come from the builder the forward picker shares (#3413).
    assert!(
        assembly.contains("self.remote_group_card_rows(&host, &sessions, &parents)"),
        "a paired crab's sessions nest inside its own card"
    );
}

/// A crab's rows hang from its card under a guide (#3424): the grouped loop
/// wraps its rows and its notice in the inset shell, and the flat loop paints
/// plain. The inset is one constant the shell computes, not a utility class,
/// the same rule #3013 set for the rail's other inset.
#[test]
fn a_crabs_rows_hang_from_its_card_under_a_guide() {
    let rail = include_str!("../gui/rail_view.rs");
    assert_eq!(
        rail.matches("nested_shell(").count(),
        3,
        "the shell wraps a group's rows and its notice, and nowhere else"
    );
    assert!(
        rail.contains("rows.push(nested_shell(self.row_element(row, phase, true, window, cx)));"),
        "the grouped loop paints its rows nested"
    );
    assert!(
        rail.contains("rows.push(self.row_element(row, phase, false, window, cx));"),
        "the flat loop keeps its rows full size and unwrapped"
    );
    assert!(
        rail.contains(".border_l_1()"),
        "the guide is the shell's quiet border"
    );
    assert!(
        rail.contains("const RAIL_NEST_INSET_PX: f32 = 14.0;"),
        "the inset comes from one constant, not a utility class"
    );
}

/// A folded card costs no calls; an unfold asks once, off the UI thread, and
/// never doubles a fetch in flight (#3411).
#[test]
fn a_folded_card_costs_no_calls_and_an_unfold_fetches_once() {
    let toggle = CRABS
        .split("pub(crate) fn crab_group_toggle(")
        .nth(1)
        .and_then(|tail| tail.split("\n    pub(crate) fn ").next())
        .expect("the header's toggle");
    assert!(
        toggle.contains("if !folded {"),
        "only an unfold asks: {toggle}"
    );
    assert!(
        toggle.contains("Some(host_id) => self.remote_group_ensure_fetch(&host_id, cx),"),
        "a paired crab's unfold goes through the lazy fetch"
    );
    assert!(
        toggle.contains("None if self.crab.host_id().is_some() => self.local_still_fetch(cx),"),
        "this crab's card asks only while a paired crab holds the window (#3496)"
    );
    assert!(
        toggle.contains("None => {}"),
        "this crab's card at home costs no call: its rail is live"
    );
    assert!(
        toggle.contains("self.persist_layout();"),
        "the fold is written down, so a restart keeps it"
    );
    let ensure = CRABS
        .split("pub(crate) fn remote_group_ensure_fetch(")
        .nth(1)
        .and_then(|tail| tail.split("\n    pub(crate) fn ").next())
        .expect("the lazy fetch");
    assert!(
        ensure.contains("Some(RemoteState::Loading | RemoteState::Ready(..))"),
        "a cached list or a fetch in flight is not asked again: {ensure}"
    );
    assert!(
        ensure.contains("self.instance_remote.as_ref()"),
        "the held crab is skipped: its own view is fresher"
    );
    let fetch = CRABS
        .split("fn remote_group_fetch(")
        .nth(1)
        .and_then(|tail| tail.split("\n    pub(crate) fn ").next())
        .expect("the fetch itself");
    assert!(
        fetch.contains("cx.spawn("),
        "the call runs off the UI thread, like every remote call"
    );
    assert!(
        fetch.contains("this.instances.get(&host_id).is_none()"),
        "a crab forgotten mid-flight leaves no ghost entry"
    );
}

/// Expanded cards of crabs the window is not holding refresh on the existing
/// five-second probe cadence; folded cards and refused crabs cost nothing
/// (#3411).
#[test]
fn expanded_cards_refresh_on_the_probe_cadence() {
    let probe = CRABS
        .split("pub(crate) fn spawn_instance_probe(")
        .nth(1)
        .and_then(|tail| tail.split("\n    pub(crate) fn ").next())
        .expect("the probe loop");
    assert!(
        probe.contains("this.remote_group_fetch(host_id, false, cx);"),
        "expanded cards ride the probe: {probe}"
    );
    assert!(
        probe.contains("!this.crab_group_folded(Some(host_id))"),
        "a folded card is never refreshed"
    );
    assert!(
        probe.contains("Some(RemoteState::Ready(..))"),
        "only a card that answered before is re-asked"
    );
}

/// While a paired crab holds the window, this machine's card paints a still:
/// the local stores park with the switch, and the still keeps the card's
/// sessions without claiming live activity (#3411). A departing remote seeds
/// the cache, so its card keeps the list the switch just read.
#[test]
fn the_local_card_survives_a_remote_switch_as_a_still() {
    let switch = CRABS
        .split("pub(crate) fn crab_switch(")
        .nth(1)
        .and_then(|tail| tail.split("\n    pub(crate) fn ").next())
        .expect("the switch");
    assert!(
        switch.contains("still_after_swap(self.local_rail_snapshot.take(), slice)"),
        "the local rail is stilled on the way out: {switch}"
    );
    assert!(
        !switch.contains("|| self.local_rail_snapshot.is_none()"),
        "an empty slice is never stored as a still (#3496): {switch}"
    );
    let instances = CRABS;
    let helper = instances
        .split("pub(crate) fn still_after_swap(")
        .nth(1)
        .and_then(|tail| tail.split("\npub(crate) fn ").next())
        .expect("the still helper");
    assert!(
        helper.contains("Some(still_rows(slice))") && helper.contains("if slice.is_empty()"),
        "only a non-empty slice replaces the still: {helper}"
    );
    assert!(
        switch.contains("insert(old.host_id, RemoteState::Ready(sessions, parents))"),
        "a departing remote's list seeds its own card's cache"
    );
    let assembly = include_str!("../gui/dashboard_rail.rs");
    assert!(
        assembly.contains("self.local_rail_snapshot.clone()")
            && assembly.contains("still.unwrap_or_default()"),
        "the home card paints the still while a remote is open"
    );
}

/// A row's pick and its menu route on the crab the row belongs to, not on the
/// crab the window happens to hold (#3411).
#[test]
fn a_row_pick_routes_on_the_crab_it_belongs_to() {
    let pick = CRABS
        .split("pub(crate) fn rail_row_pick(")
        .nth(1)
        .and_then(|tail| tail.split("\n    pub(crate) fn ").next())
        .expect("the pick");
    assert!(
        pick.contains("self.crab_switch(Some(&host), cx);"),
        "a remote row on another crab takes that crab first: {pick}"
    );
    assert!(
        pick.contains("self.split_pick.is_some() && host.is_none()"),
        "a pending split never swallows a remote session id"
    );
    let assembly = include_str!("../gui/dashboard_rail.rs");
    let menu = assembly
        .split("fn take_rail_menu_host(")
        .nth(1)
        .and_then(|tail| tail.split("\n    pub(crate) fn ").next())
        .expect("the remote row's menu");
    assert!(
        menu.contains("self.crab_switch(Some(&host), cx);"),
        "the menu's open takes the row's crab too: {menu}"
    );
}
