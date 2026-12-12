//! Desktop settings modal wiring and secret-handling contract (#2878).
//!
//! GPUI has no headless window harness here. Pure setting behaviour lives in
//! `gui/settings_view_test.rs`; these tests pin its window integration, while
//! `config_remove_key_test.rs` exercises the real file mutation.

use crate::ui_core::help_keys;
use crate::ui_core::palette::{PaletteAction, PaletteItem, PaletteKind, PaletteState};

const GUI_COMMANDS: &str = include_str!("../gui/commands.rs");
const GUI_COMMAND_DISPATCH: &str = include_str!("../gui/dashboard_commands.rs");
const GUI_COMPOSER_VIEW: &str = include_str!("../gui/composer_view.rs");
const GUI_EDITOR: &str = include_str!("../gui/editor.rs");
const GUI_FINDER: &str = include_str!("../gui/dashboard_finder.rs");
const GUI_RAIL: &str = include_str!("../gui/dashboard_rail.rs");
const GUI_MAIN: &str = concat!(
    include_str!("../gui/main.rs"),
    include_str!("../gui/app.rs"),
    include_str!("../gui/dashboard_render.rs"),
    include_str!("../gui/dashboard_state.rs"),
);
const GUI_SETTINGS: &str = include_str!("../gui/dashboard_settings.rs");
const GUI_KEYS: &str = include_str!("../gui/dashboard_keys.rs");
const GUI_NAV: &str = include_str!("../gui/dashboard_nav.rs");
const SETTINGS_VIEW: &str = include_str!("../gui/settings_view.rs");
const SETTINGS_MODAL: &str = include_str!("../gui/settings_modal.rs");

#[test]
fn ctrl_comma_is_listed_as_the_window_settings_chord() {
    let row = help_keys::gui_rows()
        .find(|row| row.gui == Some("ctrl-comma"))
        .expect("the help screen lists ctrl+, for settings");
    assert!(row.description.to_lowercase().contains("settings"));
    assert!(
        row.description.contains("/settings"),
        "the GUI /help screen must name the slash command as well as ctrl+,"
    );
}

#[test]
fn settings_slash_command_opens_the_existing_modal() {
    for needle in [
        "\"/settings\" => GuiAction::OpenSettings",
        "commands::support_gui(&invocation.name)",
        "commands::lookup_gui(&invocation.name)",
    ] {
        assert!(
            GUI_COMMANDS.contains(needle),
            "missing command wiring: {needle}"
        );
    }
    for (source, needle) in [
        (
            GUI_COMMAND_DISPATCH,
            "commands::GuiAction::OpenSettings => {",
        ),
        (GUI_COMMAND_DISPATCH, "self.toggle_settings(cx);"),
        (GUI_FINDER, "slash::gui_commands()"),
        (GUI_COMPOSER_VIEW, "command_popup_view("),
    ] {
        assert!(source.contains(needle), "missing window wiring: {needle}");
    }
    // #3199 merged the static table with runtime rows in editor::popup_rows
    // and the composer paints the merged rows, so the pin follows the merge
    // instead of the old per-row lookup that no longer exists.
    assert!(
        GUI_EDITOR.contains("gui_completions(word)"),
        "the composer must autocomplete /settings"
    );
}

#[test]
fn seeker_offers_an_executable_settings_command_before_the_help_row() {
    for query in ["settings", "/settings", "preferences"] {
        let mut items: Vec<PaletteItem> = crate::ui_core::commands::gui_commands()
            .filter(|command| !crate::ui_core::palette::is_surface_command(command.name))
            .map(|command| {
                PaletteItem::new(
                    command.name,
                    command.description,
                    PaletteKind::Command,
                    PaletteAction::RunSlash(command.name),
                )
                .with_keywords(crate::ui_core::palette::keywords_for(command.name))
            })
            .collect();
        items.extend(crate::ui_core::palette::surface_items());
        items.extend(help_keys::seeker_items(help_keys::HelpClient::Gui));

        let mut state = PaletteState::new(items);
        state.insert_text(query);
        let visible = state.visible();
        let first = visible
            .first()
            .unwrap_or_else(|| panic!("{query} has no settings result"));
        assert_eq!(first.item.title, "/settings", "{query} ranked help first");
        assert_eq!(
            first.item.action,
            PaletteAction::RunSlash("/settings"),
            "{query} must open settings, not the help overlay"
        );
    }
}

#[test]
fn the_modal_owns_the_keyboard_and_paints_above_the_window() {
    for needle in [
        "fn toggle_settings",
        "fn close_settings",
        "fn settings_modal_key",
        "settings_view::pane_index(",
        "settings_view::section_rows(active, &self.settings_values, cred_count)",
    ] {
        assert!(
            GUI_SETTINGS.contains(needle),
            "missing settings behaviour: {needle}"
        );
    }
    assert!(GUI_NAV.contains("return vec![OverlayId::Settings];"));
    for needle in [
        "if self.settings_open {",
        "self.settings_modal_key(ks, cx);",
    ] {
        assert!(GUI_KEYS.contains(needle), "missing key ownership: {needle}");
    }
    assert!(GUI_KEYS.contains("ev.keystroke.modifiers.control && ev.keystroke.key == \",\""));
    assert!(SETTINGS_MODAL.contains(".track_scroll(scroll)"));
    let modal = GUI_MAIN
        .find("root = root.child(self.settings_modal(cx));")
        .expect("settings modal is attached");
    let panes = GUI_MAIN.find(".child(right)").expect("panes are attached");
    assert!(panes < modal, "settings paints above the panes");
    assert!(SETTINGS_MODAL.contains(".id(\"settings-modal-scrim\")"));
    assert!(SETTINGS_MODAL.contains(".occlude()"));
}

#[test]
fn the_rail_paints_one_section_and_switches_on_click() {
    for needle in [
        "pub enum SettingsSection",
        "pub const ALL: [SettingsSection; 7]",
        "pub fn section_rows(",
        "pub fn pane_index(",
    ] {
        assert!(
            SETTINGS_VIEW.contains(needle),
            "missing section model: {needle}"
        );
    }
    for needle in [
        "pub fn rail_item(",
        "rail: Vec<gpui::AnyElement>",
        ".id(\"settings-modal-rail\")",
    ] {
        assert!(
            SETTINGS_MODAL.contains(needle),
            "missing rail shell: {needle}"
        );
    }
    for needle in [
        "self.settings_section = settings_view::SettingsSection::General;",
        "for section in settings_view::SettingsSection::ALL {",
        "this.settings_select_section(section, cx);",
        "\"tab\" => {",
        "let rows = settings_view::section_rows(active, &self.settings_values, cred_count);",
    ] {
        assert!(
            GUI_SETTINGS.contains(needle),
            "missing rail wiring: {needle}"
        );
    }
    assert!(
        GUI_MAIN.contains("settings_section: settings_view::SettingsSection,"),
        "the dashboard must remember the active section"
    );
    // The old full-table paint is gone: no header walk over every section.
    assert!(
        !GUI_SETTINGS.contains("body.push(settings_modal::section_header"),
        "the pane paints one section, not a stack of headers"
    );
}

#[test]
fn a_failed_config_load_paints_no_invented_settings() {
    for needle in [
        "self.settings_values = Vec::new();",
        "self.settings_values.len() + self.settings_creds.len()",
        "let setting_count = self.settings_values.len();",
        "if self.settings_row_count() == 0 {",
    ] {
        assert!(
            GUI_SETTINGS.contains(needle),
            "missing empty-config guard: {needle}"
        );
    }
    assert!(
        !GUI_SETTINGS.contains("unwrap_or(settings_view::RowValue::Bool(false))"),
        "a missing value must not become a fallback setting row"
    );
}

#[test]
fn writes_use_the_config_apis_and_credentials_stay_masked() {
    for needle in [
        "Config::write_key(spec.section, spec.key",
        "Config::write_key_string(spec.section, spec.key",
        "Config::remove_key(spec.section, spec.key",
        "Config::write_keys_key(&cred.section, \"api_key\"",
        "format!(\"saved {}.api_key\", cred.section)",
        "cx.read_from_clipboard()",
        "buffer.chars().count()",
        "\"\\u{2022}\".repeat(len.max(1))",
    ] {
        assert!(
            GUI_SETTINGS.contains(needle),
            "missing write or mask: {needle}"
        );
    }
    assert!(
        SETTINGS_VIEW.contains("pub struct CredSpec"),
        "credential rows carry only section, label and configured state"
    );
    assert!(
        !SETTINGS_VIEW.contains("api_key: cfg"),
        "credential rows must not retain the secret"
    );
}

#[test]
fn a_pasted_key_is_sanitized_before_it_enters_the_masked_buffer() {
    // The paste intercept (#2878) sits on the armed-secret branch: cmd/ctrl+v
    // only, and the clipboard text goes through the control-char filter
    // before the buffer sees it, so a copied terminal newline never lands in
    // a key the commit would write.
    for needle in [
        "\"v\" if ks.modifiers.platform || ks.modifiers.control =>",
        "cx.read_from_clipboard()",
        "buffer.push_str(&sanitize_paste(&text));",
    ] {
        assert!(
            GUI_SETTINGS.contains(needle),
            "missing paste wiring: {needle}"
        );
    }
    // The filter is a named function with its own tests, not an inline
    // expression: the modal's commit path depends on it.
    assert!(
        GUI_SETTINGS.contains("pub(crate) fn sanitize_paste("),
        "the paste filter must stay a testable function"
    );
}

#[test]
fn startup_only_settings_are_labelled() {
    for key in ["lazy_tools", "vector_enabled"] {
        let at = SETTINGS_VIEW
            .find(&format!("key: \"{key}\""))
            .unwrap_or_else(|| panic!("{key} has a settings row"));
        let row = SETTINGS_VIEW
            .get(at..)
            .and_then(|tail| tail.split("SettingSpec").next())
            .expect("setting row body");
        assert!(row.contains("restart: true"), "{key} needs a restart label");
    }
}

#[test]
fn typed_rows_arm_an_editor_and_paired_connect_rows_refuse() {
    // The typed rows (#3428) arm the shared editor on enter, exactly the
    // credential rows' shape; a paired crab's Connect rows are read-only,
    // so every activation path asks row_editable first.
    for needle in ["pub fn row_editable(", "pub fn parse_port("] {
        assert!(
            SETTINGS_VIEW.contains(needle),
            "missing row model: {needle}"
        );
    }
    for needle in [
        // The gate runs in advance (click/enter/space), in step (left/right
        // and the -/+ buttons), and in the paint (no listener to reach).
        "settings_view::row_editable(spec, self.settings_crab.is_some())",
        "self.settings_edit = Some((index, String::new()));",
        "if self.settings_edit.is_some() {",
        "\"enter\" => self.settings_commit_edit(cx),",
        "if !editable {",
        "body.push(row.into_any_element());",
        "enter changes or edits",
    ] {
        assert!(
            GUI_SETTINGS.contains(needle),
            "missing editor wiring: {needle}"
        );
    }
    // Left/right never steers a typed row, so the step path needs the kind
    // check that keeps the buffer the only writer.
    assert!(
        GUI_SETTINGS.contains("!matches!(spec.kind, settings_view::SettingKind::Number { .. })"),
        "the step path must skip typed rows"
    );
}

#[test]
fn the_masked_key_edit_writes_the_store_the_loader_reads() {
    // The a2a key is a secret, so it belongs in keys.toml like every other
    // api key: the loader merges `[a2a] api_key` over the config value on
    // start, so a config.toml write would be silently clobbered on the
    // next load. The generic keys writer takes (section, key) exactly like
    // the provider rows do (#3428).
    let commit = GUI_SETTINGS
        .split("fn settings_commit_edit(")
        .nth(1)
        .and_then(|tail| tail.split("fn settings_modal_key").next())
        .expect("settings_commit_edit has a body");
    assert!(
        commit.contains("Config::write_keys_key(spec.section, spec.key, &typed)"),
        "the masked key must write to keys.toml, the store the loader reads"
    );
    assert!(
        !commit.contains("write_key_string(") && !commit.contains("Config::write_key("),
        "no config.toml write may serve the a2a key: keys.toml wins on load"
    );
    // The status names the key and never the value.
    assert!(
        commit.contains("saved {}.{}; restart the window to apply"),
        "the masked key's status must not print what was typed"
    );
    assert!(
        !commit.contains("{typed}"),
        "no arm of the typed editor may echo the buffer"
    );
    // Clear empties both stores: config.toml's backward-compatible field,
    // and the keys.toml entry the modal itself writes.
    let write = GUI_SETTINGS
        .split("fn settings_write(")
        .nth(1)
        .and_then(|tail| tail.split("fn settings_advance").next())
        .expect("settings_write has a body");
    assert!(
        write.contains("Config::remove_key(spec.section, spec.key)"),
        "clear must drop the backward-compatible config.toml field"
    );
    assert!(
        write.contains("remove_secret_section(&format!(\"{}.{}\", spec.section, spec.key))"),
        "clear must delete the keys.toml entry, the store the loader merges over config"
    );
    // Clear is the removal path, painted as its own button.
    for needle in ["settings-clear-{index}", "RowValue::Masked(false)"] {
        assert!(
            GUI_SETTINGS.contains(needle),
            "missing clear wiring: {needle}"
        );
    }
}

#[test]
fn the_home_header_resolves_the_saved_name_with_the_this_crab_fallback() {
    // The rail header paints the home card's name through the one resolver
    // the settings rows also use, so the header and the table cannot
    // disagree about what this machine is called (#3428).
    assert!(
        GUI_RAIL.contains("settings_view::home_display_name(&Config::current())"),
        "the home header must go through home_display_name, not a hardcoded label"
    );
    // The hardcoded literal is gone from the header site; the only
    // "this crab" left in the rail file is none.
    let header = GUI_RAIL
        .split("CrabGroupFrame {")
        .nth(1)
        .expect("the rail paints CrabGroupFrame cards");
    assert!(
        !header.contains("this crab"),
        "the header must not hardcode the fallback; home_display_name owns it"
    );
}

#[test]
fn a_late_config_answer_never_paints_the_wrong_crab() {
    // The paired read lands a beat after the modal opens (#3310). When the
    // window moves to another crab or home while the read is in flight, the
    // answer must be dropped, not repainted into a table it does not belong
    // to (#3428). The open path is shared by ctrl+comma and the crab menus'
    // deep link (#3428), so the guard lives in open_settings_on, not in any
    // one entry.
    let open = GUI_SETTINGS
        .split("fn open_settings_on(")
        .nth(1)
        .and_then(|tail| tail.split("fn close_settings").next())
        .expect("open_settings_on has a body");
    assert!(
        open.contains("if !this.settings_open || this.settings_crab.as_ref() != Some(&crab)"),
        "the config answer must check the open target before it paints"
    );
    assert!(
        open.contains("instances.get(host_id)"),
        "the paired identity rows resolve from the local pairing record"
    );
    assert!(
        open.contains("RowValue::Text(value)"),
        "the record's name and mark land in the identity rows"
    );
}

#[test]
fn the_crab_menus_deep_link_the_connect_section() {
    // The rescope wants right-click, settings, Connect any crab (#3428):
    // both menu builders carry a settings row that names its crab and
    // opens the modal with the section preselected, while the conversation
    // stays put and ctrl+comma keeps its General landing.
    let menus = include_str!("../../gui/dashboard_instances.rs");
    assert!(
        menus.contains("this.open_settings_for(None, cx)"),
        "the home mark's settings row aims at this machine"
    );
    assert!(
        menus.contains("this.open_settings_for(Some(&settings_host), cx)"),
        "the badge's settings row aims at the clicked crab"
    );
    assert!(
        menus.contains("menu_item_owned(SharedString::from(format!(\"settings for {label}\")))"),
        "the badge's row says whose settings it opens"
    );
    let settings = GUI_SETTINGS
        .split("fn open_settings_for(")
        .nth(1)
        .and_then(|tail| tail.split("fn open_settings_on").next())
        .expect("the deep link has a body");
    assert!(
        settings.contains("settings_view::SettingsSection::Connect"),
        "the deep link lands on Connect any crab, not General"
    );
    assert!(
        settings.contains("if self.settings_open"),
        "a menu row that names a crab re-aims the modal instead of toggling it"
    );
    let general = GUI_SETTINGS
        .split("fn toggle_settings(")
        .nth(1)
        .and_then(|tail| tail.split("fn open_settings_for").next())
        .expect("ctrl+comma's open path is still the shared one");
    assert!(
        general.contains("self.open_settings_on(crab, cx);"),
        "ctrl+comma opens the on-screen crab and keeps its General landing"
    );
}

#[test]
fn the_bind_row_says_what_the_startup_gate_does() {
    // The server refuses a non-loopback bind with no api key at startup
    // (check_gate_authenticated in a2a/server.rs). The editor must carry
    // that consequence on the bind row instead of leaving it silently safe
    // (#3428).
    assert!(
        SETTINGS_VIEW.contains("refused at startup: non-loopback bind needs an api key"),
        "the refusal wording lives with the guard rule"
    );
    assert!(
        SETTINGS_MODAL.contains("warning: Option<&'static str>"),
        "row_shell must take the row's honest warning"
    );
    assert!(
        SETTINGS_MODAL.contains("if let Some(warning) = warning"),
        "the warning paints only when the guard trips"
    );
    let paint = GUI_SETTINGS
        .split("fn toggle_settings(")
        .nth(1)
        .expect("the settings paint lives past the open path");
    assert!(
        paint.contains("settings_view::bind_warning(&self.settings_values)"),
        "the bind row computes the warning from the live values"
    );
    assert!(
        paint.contains("if spec.key == \"bind\""),
        "only the bind row carries the startup refusal"
    );
}
