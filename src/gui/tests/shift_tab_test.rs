//! Shift+Tab reverses where Tab walks forward (#3510). Mission Control, the
//! themes modal and the onboarding wizard read the shift bit on the key macOS
//! reports, `tab`, instead of a `backtab` name the platform never sends.

#[test]
fn mission_control_reads_shift_before_walking_forward() {
    let screens = include_str!("../dashboard_screens.rs");
    let back = screens
        .find("\"tab\" if ks.modifiers.shift => self.mc_nav.focus_prev(self.mc.as_ref())")
        .expect("a shifted tab steps Mission Control back");
    let forward = screens
        .find("\"tab\" | \"l\" => self.mc_nav.focus_next(self.mc.as_ref())")
        .expect("a plain tab still steps forward");
    assert!(back < forward, "the shifted arm must match first");
    assert!(
        screens.contains("\"backtab\" | \"h\" => self.mc_nav.focus_prev(self.mc.as_ref())"),
        "a platform that spells it backtab is still answered"
    );
}

#[test]
fn themes_modal_steps_back_on_shift() {
    let screens = include_str!("../dashboard_screens.rs");
    let step = screens
        .find("let step = if ks.modifiers.shift { 3 } else { 1 };")
        .expect("the themes modal reads shift on tab");
    let card = screens
        .find("self.themes_card = (self.themes_card + step) % 4;")
        .expect("the step drives the card");
    assert!(step < card, "shift is read before the card moves");
    assert!(
        !screens.contains("\"right\" | \"down\" | \"tab\" =>"),
        "tab no longer rides the forward arm blind to shift"
    );
}

#[test]
fn onboarding_wizard_steps_back_on_shift() {
    let models = include_str!("../dashboard_models.rs");
    let back = models
        .find("\"tab\" if ev.keystroke.modifiers.shift => ob.focus_prev()")
        .expect("a shifted tab walks the wizard back");
    let forward = models
        .find("\"tab\" => ob.focus_next()")
        .expect("a plain tab still walks forward");
    assert!(back < forward, "the shifted arm must match first");
}

#[test]
fn every_tab_press_leaves_a_receipt() {
    let keys = include_str!("../dashboard_keys.rs");
    let scroll = keys
        .find("self.cancel_middle_scroll(cx);")
        .expect("the handler starts by retiring pointer auto-scroll");
    let receipt = keys
        .find("tab key={} shift={} alt={} ctrl={} platform={} screen={:?}")
        .expect("the tab keystroke is logged with its modifiers");
    let preview = keys
        .find("if self.preview.is_some() {\n            self.preview_key(ev, window, cx);")
        .expect("the preview is the first owner");
    assert!(
        scroll < receipt && receipt < preview,
        "logged before any owner takes the key"
    );
}
