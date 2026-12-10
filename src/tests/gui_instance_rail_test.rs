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
        CRABS.contains("crabs: self.crab_list_frame(),"),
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
        spec.contains("SettingsSection::Advanced,"),
        "the row groups under Advanced"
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
