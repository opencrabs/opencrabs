//! The models picker could list saved custom providers but had no door to
//! CREATE one (#3294). The first fix jumped into the wizard screen, which the
//! owner rejected: a modal must not swap to a different layout for a short
//! form. The door is now a dialog inside the picker's own card: name, api
//! key (optional), base url, model (optional), saved through the wizard's
//! custom write path, then the endpoint's model list is fetched live. The
//! window has no headless harness, so the route is held in the render and
//! key source, the same shape as the layout pins (#2918, #3035).

const MODAL: &str = include_str!("../gui/models_modal.rs");
const MODELS: &str = include_str!("../gui/dashboard_models.rs");
const KEYS: &str = include_str!("../gui/dashboard_keys.rs");
const DIALOG: &str = include_str!("../gui/models.rs");

#[test]
fn the_picker_paints_the_custom_action_row() {
    assert!(
        MODAL.contains("text(\"+ custom\","),
        "the picker must offer the create door with the owner's own label"
    );
}

#[test]
fn the_action_row_clicks_as_a_stateful_element() {
    let (before_row, _) = MODAL
        .split_once("provider_list = provider_list.child(new_custom);")
        .expect("the action row is appended to the provider list");
    let (_, row) = before_row
        .rsplit_once("let new_custom = div()")
        .expect("the action row is built in models_modal.rs");
    let (chain, _) = row
        .split_once(".on_click(")
        .expect("the action row answers clicks");
    assert!(
        chain.contains(".id(\"models-provider-new-custom\")"),
        "a clickable row needs an id: on_click lives on the stateful \
         interactive trait only"
    );
}

#[test]
fn the_action_row_opens_the_dialog_in_place() {
    assert!(
        MODAL.contains("this.open_add_custom(cx);"),
        "the row opens the dialog inside the picker, no screen swap"
    );
    assert!(
        !MODAL.contains("open_onboard_step"),
        "the rejected wizard jump must not survive anywhere in the modal"
    );
    assert!(
        !MODAL.contains("OnboardingStep::ProviderAuth"),
        "the modal must not reach into onboarding step routing at all"
    );
}

#[test]
fn the_dialog_owns_the_field_set_the_owner_named() {
    assert!(
        MODAL.contains("fn add_custom_modal("),
        "the dialog paints in the picker's own card"
    );
    for label in ["api key (optional)", "base url", "model (optional)"] {
        assert!(
            MODAL.contains(label),
            "the dialog must carry the owner's field: {label}"
        );
    }
    assert!(
        DIALOG.contains("pub(crate) struct AddCustomDialog"),
        "the dialog state is its own struct, not wizard fields on Dashboard"
    );
}

#[test]
fn the_dialog_takes_the_keys_before_the_picker() {
    let (_, arm) = KEYS
        .rsplit_once("if self.screen == Screen::Models {")
        .expect("the picker's key arm exists");
    let (arm_body, _) = arm
        .split_once("cx.notify();")
        .expect("the arm ends with a repaint");
    assert!(
        arm_body.contains("self.add_custom_key(ev, cx);"),
        "an open dialog takes every key the picker would take"
    );
    assert!(
        arm_body.contains("self.shared_models_key(ev, false, cx);"),
        "with the dialog closed the picker keeps its own keys"
    );
}

#[test]
fn the_dialog_edits_through_the_text_field_engine() {
    let (_, after) = MODELS
        .split_once("pub(crate) fn add_custom_key(")
        .expect("the dialog key handler exists");
    let (body, _) = after
        .split_once("pub(crate) fn save_add_custom(")
        .expect("the save handler follows the key handler");
    assert!(
        body.contains("text_field::editing_chord("),
        "alt+backspace, ctrl+w, ctrl+u and copy/cut/paste answer the dialog \
         fields like every other field (#3186)"
    );
    assert!(
        body.contains("field.type_char(ch);"),
        "plain characters land through the same engine as the search field"
    );
}

#[test]
fn validation_requires_name_and_base_url() {
    let (_, validate) = DIALOG
        .rsplit_once("pub(crate) fn validate(&mut self)")
        .expect("the dialog validates before saving");
    let (body, _) = validate
        .split_once("Ok((name, api_key, base_url, model))")
        .expect("the validate tail returns the trimmed fields");
    assert!(
        body.contains("name is required"),
        "a custom provider needs a name"
    );
    assert!(
        body.contains("base url is required"),
        "a custom provider needs an endpoint"
    );
}

#[test]
fn the_dialog_saves_through_the_wizard_write_path() {
    let (_, after) = MODELS
        .split_once("pub(crate) fn save_add_custom(")
        .expect("the save handler exists");
    let (body, _) = after
        .split_once("/// Put a built wizard on screen")
        .expect("the shared install tail follows the save handler");
    assert!(
        body.contains("Onboard::open_at(onboard::OnboardingStep::ProviderAuth)"),
        "a quick jump carries the config on disk and never marks the run \
         complete (#2060)"
    );
    assert!(
        body.contains("opencrabs::ui_core::model_selector::CUSTOM_PROVIDER_IDX"),
        "the dialog writes the custom sentinel, not a built-in provider"
    );
    assert!(
        body.contains("apply_step_config(onboard::OnboardingStep::ProviderAuth)"),
        "the write goes through the wizard's own save step, so config, \
         endpoint, default model and the secrets file stay one path"
    );
    assert!(
        body.contains("self.reload_agent(cx,"),
        "the stack reloads on the new config, the wizard's own post-save rule"
    );
}

#[test]
fn the_dialog_refetches_live_models_after_saving() {
    let (_, after) = MODELS
        .split_once("pub(crate) fn save_add_custom(")
        .expect("the save handler exists");
    let (body, _) = after
        .split_once("/// Put a built wizard on screen")
        .expect("the shared install tail follows the save handler");
    assert!(
        body.contains("self.reset_model_picker(current, None);"),
        "the catalogue rebuilds so the saved provider becomes a tile"
    );
    assert!(
        body.contains("self.start_models_fetch();"),
        "the endpoint's model list is fetched live right after the save"
    );
    assert!(
        body.contains("self.models_provider = Some(name);"),
        "the picker marks the provider it just saved"
    );
}

#[test]
fn the_old_wizard_door_is_gone() {
    assert!(
        !MODELS.contains("fn open_onboard_step("),
        "the dead door was removed, not masked: unused code is deleted"
    );
}
