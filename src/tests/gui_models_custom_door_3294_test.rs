//! The models picker could list saved custom providers but had no door to
//! CREATE one: the empty "new custom" sentinel owns no model rows, so the
//! catalogue skips it on purpose, and after first run the wizard's provider
//! form was unreachable from the window except by walking the whole
//! `/onboard` run (#3294). The fix is one action row in the picker that
//! jumps the wizard onto the provider step, the terminal's bare `/models`
//! deep link. The window has no headless harness, so the route is held in
//! the render source, the same shape as the layout pins (#2918, #3035).

const MODAL: &str = include_str!("../gui/models_modal.rs");
const MODELS: &str = include_str!("../gui/dashboard_models.rs");

#[test]
fn the_picker_paints_the_new_custom_action_row() {
    assert!(
        MODAL.contains("text(\"+ New Custom Provider\""),
        "the picker must offer the same create door the TUI wizard does"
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
    let (chain, _) = row.split_once(".on_click(").expect("the action row answers clicks");
    assert!(
        chain.contains(".id(\"models-provider-new-custom\")"),
        "a clickable row needs an id: on_click lives on the stateful \
         interactive trait only"
    );
}

#[test]
fn the_action_row_opens_the_wizard_on_the_provider_step() {
    assert!(
        MODAL.contains("this.open_onboard_step(onboard::OnboardingStep::ProviderAuth, cx);"),
        "the row must land the wizard on the provider step, the terminal's \
         bare `/models` deep link"
    );
}

#[test]
fn the_step_door_is_a_quick_jump_never_the_full_run() {
    assert!(
        MODELS.contains("pub(crate) fn open_onboard_step("),
        "the picker door is a step jump, not a slash command"
    );
    let (_, after_door) = MODELS
        .rsplit_once("pub(crate) fn open_onboard_step(")
        .expect("the step door exists");
    let (door_body, _) = after_door
        .split_once("fn install_onboard_wizard")
        .expect("the shared tail follows the door");
    assert!(
        door_body.contains("Onboard::open_at(step)"),
        "a step jump opens with open_at so finishing it never marks the \
         run complete (#2060)"
    );
    assert!(
        !door_body.contains("Onboard::open()"),
        "the step door must never start the full onboarding run"
    );
}

#[test]
fn both_doors_install_the_wizard_through_one_tail() {
    assert!(
        MODELS.matches("self.install_onboard_wizard(wizard, step, cx);").count() >= 2,
        "the command door and the step door must share the install tail so \
         they cannot drift"
    );
    let (_, tail) = MODELS
        .rsplit_once("fn install_onboard_wizard")
        .expect("the shared wizard tail exists as a definition");
    assert!(
        tail.contains("self.screen = Screen::Onboard;"),
        "landing the wizard swaps off the picker screen, so the modal closes"
    );
}
