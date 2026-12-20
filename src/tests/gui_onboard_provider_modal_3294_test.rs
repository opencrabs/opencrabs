//! The wizard's provider step ("Brain Fuel") was one scrolling column:
//! fourteen provider rows, then the key field, then the custom fields. On a
//! custom provider the fields sat below the fold and the step read as dead
//! (#3294). The owner directed the step to be rebuilt as a window-level card
//! like the model picker's: providers on the left, the fields this provider
//! asks for on the right, both panels scrolling on their own. The keyboard
//! stays the screen's (`onboard_key`); the card owns the paint and the
//! clicks. The window has no headless harness, so the route is held in the
//! render source, the same shape as the layout pins (#2918, #3035).

const MODAL: &str = include_str!("../gui/onboard_modal.rs");
const RENDER: &str = include_str!("../gui/dashboard_render.rs");
const ONBOARD: &str = include_str!("../gui/onboard.rs");
const MAINRS: &str = include_str!("../gui/main.rs");

#[test]
fn the_provider_step_paints_no_screen_behind_the_modal() {
    assert!(
        RENDER.contains("Some(ob) if ob.step() == onboard::OnboardingStep::ProviderAuth => {"),
        "the wizard screen hands the provider step to the root card layer"
    );
    let (guard, _) = RENDER
        .split_once("Some(ob) => {")
        .expect("the catch-all wizard arm follows the guard arm");
    assert!(
        guard.contains("div().flex_1().into_any_element()"),
        "the guarded arm paints an empty surface, the /models rule"
    );
}

#[test]
fn the_old_in_screen_provider_column_is_gone() {
    assert!(
        !RENDER.contains("ob.provider_rows(14)"),
        "the fourteen-row window the owner called a mess was deleted"
    );
    assert!(
        !RENDER.contains("\"onboard-key\""),
        "the key field paints in the modal now, not the wizard column"
    );
}

#[test]
fn the_modal_mounts_at_root_beside_the_picker() {
    let (_, layer) = RENDER
        .split_once("root = root.child(self.models_modal(window, cx));")
        .expect("the picker's root mount exists");
    let (mount, _) = layer
        .split_once("root = root.child(self.projects_modal(cx));")
        .expect("the projects mount follows");
    assert!(
        mount.contains("root = root.child(self.onboard_provider_modal(cx));"),
        "the provider card rides the same window-level layer as /models"
    );
    assert!(
        mount.contains("ob.step() == onboard::OnboardingStep::ProviderAuth"),
        "the mount is guarded to the provider step only"
    );
}

#[test]
fn the_modal_is_a_shared_shell_card_named_provider() {
    assert!(
        MODAL.contains("fn onboard_provider_modal("),
        "the modal is its own paint, not a copy pasted into the wizard arm"
    );
    assert!(
        MODAL.contains("modal_shell::render("),
        "the card uses the shared shell: ring, scrim, glass, header"
    );
    assert!(
        MODAL.contains("id: \"onboard-modal\","),
        "the card has the shell's stable id"
    );
    assert!(
        MODAL.contains("title: \"Provider\".to_string(),"),
        "the card is titled Provider"
    );
    assert!(
        !MODAL.contains("Brain Fuel"),
        "the terminal's step title never reaches the GUI card"
    );
}

#[test]
fn the_provider_panel_scrolls_the_whole_list() {
    let (panel, _) = MODAL
        .split_once(".child(providers_panel)")
        .expect("the provider panel joins the body row");
    assert!(
        panel.contains("id(\"onboard-providers\")"),
        "the panel is a stateful element"
    );
    let (head, body) = panel
        .split_once(".id(\"onboard-providers\")")
        .expect("the panel definition exists");
    let (def, _) = body
        .split_once(".child(")
        .expect("the panel ends with its content");
    assert!(
        (head.to_string() + def).contains(".overflow_y_scroll()"),
        "the panel scrolls on its own: no row is a promise the arrows keep"
    );
    assert!(
        panel.contains("ob.providers()"),
        "the full catalogue paints, no window, no more-below counters"
    );
    let (_, row) = panel
        .rsplit_once("for (index, provider_name) in ob.providers()")
        .expect("the tile loop exists");
    let (tile, _) = row.split_once(".on_click(").expect("tiles answer clicks");
    assert!(
        tile.contains(".id(SharedString::from(format!(\"onboard-provider-{index}\")))"),
        "a clickable tile needs an id: on_click lives on the stateful trait"
    );
}

#[test]
fn a_tile_click_moves_the_wizard_and_refetches() {
    let (_, click) = MODAL
        .rsplit_once("ob.select_provider(index);")
        .expect("the tile click drives the wizard");
    let (body, _) = click.split_once("})));").expect("the click closure ends");
    assert!(
        body.contains("this.refresh_onboard_models();"),
        "the model list follows the provider the click chose"
    );
    assert!(
        body.contains("this.models_query.clear();"),
        "the picker filter resets with the provider"
    );
}

#[test]
fn the_fields_panel_carries_the_key_and_the_custom_rows() {
    assert!(
        MODAL.contains("id(\"onboard-fields\")"),
        "the right panel is its own scroll surface"
    );
    assert!(
        MODAL.contains("id(\"onboard-key\")"),
        "the key field paints when the provider asks for a key"
    );
    assert!(
        MODAL.contains("ob.mirror.render_spans()"),
        "a focused field paints the mirror: caret and selection, not a block"
    );
    for label in ["\"name\"", "\"base url\"", "\"model\""] {
        assert!(
            MODAL.contains(label),
            "a custom provider's fields ride the card: {label}"
        );
    }
    assert!(
        MODAL.contains("format!(\"onboard-custom-{field}\")"),
        "each custom row keeps the keyboard's own id"
    );
}

#[test]
fn the_model_picker_rides_the_card_sized_for_it() {
    let (_, after) = MODAL
        .split_once("let rendered = model_picker::render(")
        .expect("the card hosts the onboarding picker");
    let (view_body, _) = after
        .split_once("let mut help")
        .expect("the help block follows the picker");
    // The budget is one shared constant since #3341: eight rows fit the
    // 440 body, and a longer list scrolls.
    assert!(
        view_body.contains("max_models: models::MAX_MODELS,"),
        "the wizard's picker rides the shared row budget; a longer list scrolls"
    );
    assert!(
        view_body.contains("ModelRowLayout::Stacked"),
        "rows stack like the picker card's own"
    );
    assert!(
        view_body.contains("onboarding: true,"),
        "the picker keeps its onboarding ids and behaviour"
    );
}

#[test]
fn dismissing_the_card_runs_the_screen_escape_rule() {
    let (_, dismiss) = MODAL
        .rsplit_once("let dismiss = cx.listener(")
        .expect("the shell's dismiss closure exists");
    let (body, _) = dismiss
        .split_once("modal_shell::render(")
        .expect("the shell call follows the dismiss");
    assert!(
        body.contains("ob.escape()"),
        "a step with somewhere to go back to goes back, the screen's rule"
    );
    assert!(
        body.contains("this.close_onboard(cx);"),
        "the first step closes the wizard instead"
    );
}

#[test]
fn the_dead_windowing_helper_was_deleted_not_masked() {
    assert!(
        !ONBOARD.contains("fn provider_rows("),
        "the list windowing died with the column that needed it: unused \
         code is removed, never underscored"
    );
    assert!(
        !ONBOARD.contains("the_provider_window_follows_the_selection_through_the_whole_list"),
        "its test died with it"
    );
}

#[test]
fn the_modal_module_is_registered() {
    assert!(
        MAINRS.contains("mod onboard_modal;"),
        "the card's module is part of the window crate"
    );
}
