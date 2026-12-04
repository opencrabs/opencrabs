//! Tests for onboarding field-level navigation improvements (issue #43).
//!
//! Covers Shift+Tab (BackTab) backward navigation and Ctrl/Alt+Backspace
//! field clearing across all provider auth and channel setup screens.

use crate::tui::onboarding::{
    AuthField, DiscordField, OnboardingStep, OnboardingWizard, SlackField, TelegramField,
    TrelloField,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

// ── Helpers ────────────────────────────────────────────────────

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::empty())
}

fn ctrl_backspace() -> KeyEvent {
    KeyEvent::new(KeyCode::Backspace, KeyModifiers::CONTROL)
}

fn alt_backspace() -> KeyEvent {
    KeyEvent::new(KeyCode::Backspace, KeyModifiers::ALT)
}

fn clean_wizard() -> OnboardingWizard {
    let mut w = OnboardingWizard::new();
    w.ps.selected_provider = 0;
    w.ps.api_key_input = String::new();
    w.ps.base_url = String::new();
    w.ps.custom_model = String::new();
    w
}

// ── is_clear_field via public behaviour ────────────────────────

#[test]
fn ctrl_backspace_clears_api_key_field() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::ProviderAuth;
    w.auth_field = AuthField::ApiKey;
    w.ps.api_key_input = "sk-some-long-key-here".to_string();

    w.handle_key(ctrl_backspace());
    assert!(
        w.ps.api_key_input.is_empty(),
        "Ctrl+Backspace should clear the field"
    );
}

#[test]
fn alt_backspace_clears_api_key_field() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::ProviderAuth;
    w.auth_field = AuthField::ApiKey;
    w.ps.api_key_input = "sk-some-long-key-here".to_string();

    w.handle_key(alt_backspace());
    assert!(
        w.ps.api_key_input.is_empty(),
        "Alt+Backspace should clear the field"
    );
}

#[test]
fn plain_backspace_deletes_single_char() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::ProviderAuth;
    w.auth_field = AuthField::ApiKey;
    w.ps.api_key_input = "abc".to_string();

    w.handle_key(key(KeyCode::Backspace));
    assert_eq!(
        w.ps.api_key_input, "ab",
        "Plain backspace should delete one char"
    );
}

// ── Provider auth: BackTab backward navigation ─────────────────

#[test]
fn backtab_custom_provider_full_reverse_chain() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::ProviderAuth;
    w.ps.selected_provider = 6; // Custom
    w.auth_field = AuthField::CustomContextWindow;

    w.handle_key(key(KeyCode::BackTab));
    assert_eq!(w.auth_field, AuthField::CustomModel);

    w.handle_key(key(KeyCode::BackTab));
    assert_eq!(w.auth_field, AuthField::CustomApiKey);

    w.handle_key(key(KeyCode::BackTab));
    assert_eq!(w.auth_field, AuthField::CustomBaseUrl);

    w.handle_key(key(KeyCode::BackTab));
    assert_eq!(w.auth_field, AuthField::CustomName);

    w.handle_key(key(KeyCode::BackTab));
    assert_eq!(w.auth_field, AuthField::Provider);
}

// ── Provider auth: Ctrl+Backspace on custom fields ─────────────

#[test]
fn ctrl_backspace_clears_custom_name() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::ProviderAuth;
    w.ps.selected_provider = 6;
    w.auth_field = AuthField::CustomName;
    w.ps.custom_name = "My Provider".to_string();

    w.handle_key(ctrl_backspace());
    assert!(w.ps.custom_name.is_empty());
}

#[test]
fn ctrl_backspace_clears_custom_base_url() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::ProviderAuth;
    w.ps.selected_provider = 6;
    w.auth_field = AuthField::CustomBaseUrl;
    w.ps.base_url = "https://api.example.com".to_string();

    w.handle_key(ctrl_backspace());
    assert!(w.ps.base_url.is_empty());
}

#[test]
fn ctrl_backspace_clears_custom_api_key() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::ProviderAuth;
    w.ps.selected_provider = 6;
    w.auth_field = AuthField::CustomApiKey;
    w.ps.api_key_input = "sk-custom-key".to_string();

    w.handle_key(ctrl_backspace());
    assert!(w.ps.api_key_input.is_empty());
}

#[test]
fn ctrl_backspace_clears_custom_model() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::ProviderAuth;
    w.ps.selected_provider = 6;
    w.auth_field = AuthField::CustomModel;
    w.ps.custom_model = "gpt-4o-mini".to_string();

    w.handle_key(ctrl_backspace());
    assert!(w.ps.custom_model.is_empty());
}

#[test]
fn ctrl_backspace_clears_custom_context_window() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::ProviderAuth;
    w.ps.selected_provider = 6;
    w.auth_field = AuthField::CustomContextWindow;
    w.ps.context_window = "128000".to_string();

    w.handle_key(ctrl_backspace());
    assert!(w.ps.context_window.is_empty());
}

// ── Telegram: BackTab backward navigation ──────────────────────

#[test]
fn telegram_backtab_userid_to_bottoken() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::TelegramSetup;
    w.telegram_field = TelegramField::UserID;

    w.handle_key(key(KeyCode::BackTab));
    assert_eq!(w.telegram_field, TelegramField::BotToken);
}

#[test]
fn telegram_backtab_respondto_to_richtext() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::TelegramSetup;
    w.telegram_field = TelegramField::RespondTo;

    w.handle_key(key(KeyCode::BackTab));
    assert_eq!(w.telegram_field, TelegramField::RichText);
}

#[test]
fn telegram_backtab_richtext_to_userid() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::TelegramSetup;
    w.telegram_field = TelegramField::RichText;

    w.handle_key(key(KeyCode::BackTab));
    assert_eq!(w.telegram_field, TelegramField::UserID);
}

// ── Telegram: rich text experience checkbox (#418) ─────────────

#[test]
fn telegram_userid_tab_advances_to_richtext() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::TelegramSetup;
    w.telegram_field = TelegramField::UserID;

    w.handle_key(key(KeyCode::Tab));
    assert_eq!(w.telegram_field, TelegramField::RichText);
}

#[test]
fn telegram_richtext_space_toggles() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::TelegramSetup;
    w.telegram_field = TelegramField::RichText;
    // On by default (#425): older clients opt out.
    assert!(w.telegram_rich_text);

    w.handle_key(key(KeyCode::Char(' ')));
    assert!(!w.telegram_rich_text);
    w.handle_key(key(KeyCode::Char(' ')));
    assert!(w.telegram_rich_text);
}

#[test]
fn telegram_richtext_enter_advances_to_respondto_without_toggling() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::TelegramSetup;
    w.telegram_field = TelegramField::RichText;

    w.handle_key(key(KeyCode::Enter));
    assert_eq!(w.telegram_field, TelegramField::RespondTo);
    assert!(w.telegram_rich_text);
}

// ── Telegram: Ctrl+Backspace clears fields ─────────────────────

#[test]
fn telegram_ctrl_backspace_clears_bot_token() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::TelegramSetup;
    w.telegram_field = TelegramField::BotToken;
    w.telegram_token_input = "123456:ABC-DEF".to_string();

    w.handle_key(ctrl_backspace());
    assert!(w.telegram_token_input.is_empty());
}

#[test]
fn telegram_ctrl_backspace_clears_user_id() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::TelegramSetup;
    w.telegram_field = TelegramField::UserID;
    w.telegram_user_id_input = "12345678".to_string();

    w.handle_key(ctrl_backspace());
    assert!(w.telegram_user_id_input.is_empty());
}

// ── Discord: BackTab backward navigation ───────────────────────

#[test]
fn discord_backtab_channelid_to_bottoken() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::DiscordSetup;
    w.discord_field = DiscordField::ChannelID;

    w.handle_key(key(KeyCode::BackTab));
    assert_eq!(w.discord_field, DiscordField::BotToken);
}

#[test]
fn discord_backtab_allowedlist_to_channelid() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::DiscordSetup;
    w.discord_field = DiscordField::AllowedList;

    w.handle_key(key(KeyCode::BackTab));
    assert_eq!(w.discord_field, DiscordField::ChannelID);
}

#[test]
fn discord_backtab_respondto_to_allowedlist() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::DiscordSetup;
    w.discord_field = DiscordField::RespondTo;

    w.handle_key(key(KeyCode::BackTab));
    assert_eq!(w.discord_field, DiscordField::AllowedList);
}

// ── Discord: Ctrl+Backspace clears fields ──────────────────────

#[test]
fn discord_ctrl_backspace_clears_bot_token() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::DiscordSetup;
    w.discord_field = DiscordField::BotToken;
    w.discord_token_input = "bot-token-here".to_string();

    w.handle_key(ctrl_backspace());
    assert!(w.discord_token_input.is_empty());
}

#[test]
fn discord_ctrl_backspace_clears_channel_id() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::DiscordSetup;
    w.discord_field = DiscordField::ChannelID;
    w.discord_channel_id_input = "123456789".to_string();

    w.handle_key(ctrl_backspace());
    assert!(w.discord_channel_id_input.is_empty());
}

#[test]
fn discord_ctrl_backspace_clears_allowed_list() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::DiscordSetup;
    w.discord_field = DiscordField::AllowedList;
    w.discord_allowed_list_input = "user1,user2".to_string();

    w.handle_key(ctrl_backspace());
    assert!(w.discord_allowed_list_input.is_empty());
}

// ── Slack: BackTab backward navigation ─────────────────────────

#[test]
fn slack_backtab_apptoken_to_bottoken() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::SlackSetup;
    w.slack_field = SlackField::AppToken;

    w.handle_key(key(KeyCode::BackTab));
    assert_eq!(w.slack_field, SlackField::BotToken);
}

#[test]
fn slack_backtab_channelid_to_apptoken() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::SlackSetup;
    w.slack_field = SlackField::ChannelID;

    w.handle_key(key(KeyCode::BackTab));
    assert_eq!(w.slack_field, SlackField::AppToken);
}

#[test]
fn slack_backtab_allowedlist_to_channelid() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::SlackSetup;
    w.slack_field = SlackField::AllowedList;

    w.handle_key(key(KeyCode::BackTab));
    assert_eq!(w.slack_field, SlackField::ChannelID);
}

#[test]
fn slack_backtab_respondto_to_allowedlist() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::SlackSetup;
    w.slack_field = SlackField::RespondTo;

    w.handle_key(key(KeyCode::BackTab));
    assert_eq!(w.slack_field, SlackField::AllowedList);
}

// ── Slack: Ctrl+Backspace clears fields ────────────────────────

#[test]
fn slack_ctrl_backspace_clears_bot_token() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::SlackSetup;
    w.slack_field = SlackField::BotToken;
    w.slack_bot_token_input = "xoxb-token".to_string();

    w.handle_key(ctrl_backspace());
    assert!(w.slack_bot_token_input.is_empty());
}

#[test]
fn slack_ctrl_backspace_clears_app_token() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::SlackSetup;
    w.slack_field = SlackField::AppToken;
    w.slack_app_token_input = "xapp-token".to_string();

    w.handle_key(ctrl_backspace());
    assert!(w.slack_app_token_input.is_empty());
}

#[test]
fn slack_ctrl_backspace_clears_channel_id() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::SlackSetup;
    w.slack_field = SlackField::ChannelID;
    w.slack_channel_id_input = "C01234567".to_string();

    w.handle_key(ctrl_backspace());
    assert!(w.slack_channel_id_input.is_empty());
}

#[test]
fn slack_ctrl_backspace_clears_allowed_list() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::SlackSetup;
    w.slack_field = SlackField::AllowedList;
    w.slack_allowed_list_input = "U123,U456".to_string();

    w.handle_key(ctrl_backspace());
    assert!(w.slack_allowed_list_input.is_empty());
}

// ── Trello: BackTab backward navigation ────────────────────────

#[test]
fn trello_backtab_apitoken_to_apikey() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::TrelloSetup;
    w.trello_field = TrelloField::ApiToken;

    w.handle_key(key(KeyCode::BackTab));
    assert_eq!(w.trello_field, TrelloField::ApiKey);
}

#[test]
fn trello_backtab_boardid_to_apitoken() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::TrelloSetup;
    w.trello_field = TrelloField::BoardId;

    w.handle_key(key(KeyCode::BackTab));
    assert_eq!(w.trello_field, TrelloField::ApiToken);
}

#[test]
fn trello_backtab_allowedusers_to_boardid() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::TrelloSetup;
    w.trello_field = TrelloField::AllowedUsers;

    w.handle_key(key(KeyCode::BackTab));
    assert_eq!(w.trello_field, TrelloField::BoardId);
}

// ── Trello: Ctrl+Backspace clears fields ───────────────────────

#[test]
fn trello_ctrl_backspace_clears_api_key() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::TrelloSetup;
    w.trello_field = TrelloField::ApiKey;
    w.trello_api_key_input = "trello-key".to_string();

    w.handle_key(ctrl_backspace());
    assert!(w.trello_api_key_input.is_empty());
}

#[test]
fn trello_ctrl_backspace_clears_api_token() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::TrelloSetup;
    w.trello_field = TrelloField::ApiToken;
    w.trello_api_token_input = "trello-token".to_string();

    w.handle_key(ctrl_backspace());
    assert!(w.trello_api_token_input.is_empty());
}

#[test]
fn trello_ctrl_backspace_clears_board_id() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::TrelloSetup;
    w.trello_field = TrelloField::BoardId;
    w.trello_board_id_input = "board-123".to_string();

    w.handle_key(ctrl_backspace());
    assert!(w.trello_board_id_input.is_empty());
}

#[test]
fn trello_ctrl_backspace_clears_allowed_users() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::TrelloSetup;
    w.trello_field = TrelloField::AllowedUsers;
    w.trello_allowed_users_input = "user-456".to_string();

    w.handle_key(ctrl_backspace());
    assert!(w.trello_allowed_users_input.is_empty());
}

// ── Alt+Backspace works same as Ctrl+Backspace ─────────────────

#[test]
fn alt_backspace_clears_telegram_token_input() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::TelegramSetup;
    w.telegram_field = TelegramField::BotToken;
    w.telegram_token_input = "123456:ABC".to_string();

    w.handle_key(alt_backspace());
    assert!(w.telegram_token_input.is_empty());
}

#[test]
fn alt_backspace_clears_discord_token_input() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::DiscordSetup;
    w.discord_field = DiscordField::BotToken;
    w.discord_token_input = "discord-token".to_string();

    w.handle_key(alt_backspace());
    assert!(w.discord_token_input.is_empty());
}

// ── Arrow Up/Down field navigation ─────────────────────────────

#[test]
fn arrow_down_advances_telegram_field() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::TelegramSetup;
    w.telegram_field = TelegramField::BotToken;

    w.handle_key(key(KeyCode::Down));
    assert_eq!(w.telegram_field, TelegramField::UserID);
}

#[test]
fn arrow_up_goes_back_telegram_field() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::TelegramSetup;
    w.telegram_field = TelegramField::UserID;

    w.handle_key(key(KeyCode::Up));
    assert_eq!(w.telegram_field, TelegramField::BotToken);
}

#[test]
fn arrow_down_advances_discord_field() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::DiscordSetup;
    w.discord_field = DiscordField::BotToken;

    w.handle_key(key(KeyCode::Down));
    assert_eq!(w.discord_field, DiscordField::ChannelID);
}

#[test]
fn arrow_up_goes_back_discord_field() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::DiscordSetup;
    w.discord_field = DiscordField::ChannelID;

    w.handle_key(key(KeyCode::Up));
    assert_eq!(w.discord_field, DiscordField::BotToken);
}

#[test]
fn arrow_down_advances_slack_field() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::SlackSetup;
    w.slack_field = SlackField::BotToken;

    w.handle_key(key(KeyCode::Down));
    assert_eq!(w.slack_field, SlackField::AppToken);
}

#[test]
fn arrow_up_goes_back_slack_field() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::SlackSetup;
    w.slack_field = SlackField::AppToken;

    w.handle_key(key(KeyCode::Up));
    assert_eq!(w.slack_field, SlackField::BotToken);
}

#[test]
fn arrow_down_advances_trello_field() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::TrelloSetup;
    w.trello_field = TrelloField::ApiKey;

    w.handle_key(key(KeyCode::Down));
    assert_eq!(w.trello_field, TrelloField::ApiToken);
}

#[test]
fn arrow_up_goes_back_trello_field() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::TrelloSetup;
    w.trello_field = TrelloField::ApiToken;

    w.handle_key(key(KeyCode::Up));
    assert_eq!(w.trello_field, TrelloField::ApiKey);
}

#[test]
fn arrow_down_advances_custom_provider_field() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::ProviderAuth;
    w.ps.selected_provider = 6;
    w.auth_field = AuthField::CustomName;
    w.ps.custom_name = "test".to_string();

    w.handle_key(key(KeyCode::Down));
    assert_eq!(w.auth_field, AuthField::CustomBaseUrl);
}

#[test]
fn arrow_up_goes_back_custom_provider_field() {
    let mut w = clean_wizard();
    w.step = OnboardingStep::ProviderAuth;
    w.ps.selected_provider = 6;
    w.auth_field = AuthField::CustomBaseUrl;

    w.handle_key(key(KeyCode::Up));
    assert_eq!(w.auth_field, AuthField::CustomName);
}

// ── ImageSetup: GenerationModel field (2026-05-18) ───────────────
//
// Pins the new ImageField::GenerationModel slot added so binary users
// can override `image.generation.model` from the TUI instead of
// editing config.toml. Only navigable when generation is enabled.

#[test]
fn image_setup_generation_model_field_appears_when_generation_enabled() {
    use crate::tui::onboarding::ImageField;

    let mut w = OnboardingWizard::new();
    w.step = OnboardingStep::ImageSetup;
    w.image_field = ImageField::GenerationToggle;
    w.image_vision_enabled = false;
    w.image_generation_enabled = true;

    // Tab from GenerationToggle (gen enabled) lands on GenerationModel.
    w.handle_key(key(KeyCode::Tab));
    assert_eq!(w.image_field, ImageField::GenerationModel);

    // Tab again skips to ApiKey.
    w.handle_key(key(KeyCode::Tab));
    assert_eq!(w.image_field, ImageField::ApiKey);

    // BackTab from ApiKey returns to GenerationModel (since gen enabled).
    w.handle_key(key(KeyCode::BackTab));
    assert_eq!(w.image_field, ImageField::GenerationModel);
}

#[test]
fn image_setup_skips_generation_model_when_generation_disabled() {
    use crate::tui::onboarding::ImageField;

    let mut w = OnboardingWizard::new();
    w.step = OnboardingStep::ImageSetup;
    w.image_field = ImageField::GenerationToggle;
    w.image_vision_enabled = true; // vision on, gen off
    w.image_generation_enabled = false;

    // With generation OFF, Tab from GenerationToggle skips straight to
    // ApiKey (no GenerationModel intermediate step).
    w.handle_key(key(KeyCode::Tab));
    assert_eq!(w.image_field, ImageField::ApiKey);

    // BackTab from ApiKey also skips back over GenerationModel.
    w.handle_key(key(KeyCode::BackTab));
    assert_eq!(w.image_field, ImageField::GenerationToggle);
}

#[test]
fn image_setup_generation_model_input_captures_typed_chars() {
    use crate::tui::onboarding::ImageField;

    let mut w = OnboardingWizard::new();
    w.step = OnboardingStep::ImageSetup;
    w.image_field = ImageField::GenerationModel;
    w.image_generation_enabled = true;

    for c in "imagen-4".chars() {
        w.handle_key(key(KeyCode::Char(c)));
    }
    assert_eq!(w.image_generation_model_input, "imagen-4");

    // Backspace removes the last char.
    w.handle_key(key(KeyCode::Backspace));
    assert_eq!(w.image_generation_model_input, "imagen-");
}
