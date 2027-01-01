//! Tests for the window module, kept beside it instead of inline in `main.rs`.
//!
//! The GUI is a separate binary crate, so these files are siblings of the
//! modules they exercise and reach internals through `crate::` paths. They
//! live here rather than in `src/tests/` because that tree belongs to the
//! library, which cannot see the window at all.

// The cache breakdown is themed and its Esc returns to Usage (#3499).
mod breakdown_test;
// The turn settle wait is paced, bounded and survives its own count (#3579).
mod chat_leaf_test;
mod command_palette_test;
mod composer_draft_test;
// A Finder drop puts a folder path in the composer as text (#3491).
mod composer_drop_test;
mod composer_orb_test;
mod composer_prompt_test;
mod composer_view_test;
// Forward from one crab to another, grouped by crab (#3413).
mod cross_crab_forward_test;
// The bang operator's built-in editor (#3163), read as source text.
mod editor_dialog_test;
// The desktop /evolve hot-reload wiring: RestartReady becomes an exec (#3564).
mod evolve_reload_test;
mod footer_parts_test;
// The forward picker's filter takes typed characters, local or paired (#3412).
mod forward_keys_test;
mod instance_glyph_test;
mod instances_test;
mod instances_wiring_test;
mod layout_guard_test;
mod main_test;
// Header and footer pinned, only the body shrinks (#3432).
mod modal_shell_test;
mod models_card_box_test;
// Numbered jumps: plain topics, shifted sessions (#3515).
mod numbered_jump_chord_test;
mod onboard_voice_flow_test;
mod onboard_voice_test;
mod pane_composer_hint_test;
mod plan_strip_test;
mod pool_door_test;
// A topic's active plan keeps its parent's card on the rail (#3513).
mod rail_active_plan_filter_test;
// The reader's edit hands the file to the built-in editor (#3506).
mod preview_edit_test;
mod prompt_files_test;
mod working_state_test;
// Each crab is a collapsible session card in the rail (#3411).
mod rail_groups_test;
// A topic the ledger gained folds on the rail's next refresh (#3567).
mod rail_topic_fold_test;
// Forward and Select on a paired crab's rows, between its sessions (#3412).
mod remote_forward_test;
mod remote_local_gate_test;
mod remote_panel_test;
// A paired crab's split panes are picked up and dropped like local ones (#3416).
mod remote_pane_drag_test;
// A paired crab's composer queues while the far side works (#3365).
mod remote_queue_test;
// A paired crab's rows answer the reader like the chat's (#3367).
mod remote_row_actions_test;
// A paired crab's rail menu offers the local action set (#3376).
mod remote_rail_menu_test;
// A paired crab's topics hang off their parent as chips (#3393).
mod remote_rail_topics_test;
// A paired crab's conversation opens in a split pane (#3402).
mod remote_split_test;
// A paired crab's conversation draws the chat's topic strip (#3408).
mod remote_topic_strip_test;
mod session_restore_test;
// The send path resolves its target from the focused pane (#3538).
mod send_pane_routing_test;
// The global cwd seeds from the last real session on a bundle launch (#3460).
mod session_seed_test;
mod settings_paste_test;
mod share_address_test;
// Shift+tab reverses where tab walks forward (#3510).
mod shift_tab_test;
mod sidebar_action_test;
mod software_renderer_test;
// New topic asked from inside a topic (#3380).
mod topic_create_test;
// The topic prompt holds one submit and shows its refusal (#3380).
mod topic_prompt_submit_test;
mod transcript_stop_flush_test;
// Tab walks the painted Usage grid, not the shared index ring (#3503).
mod usage_ring_test;
mod usage_view_test;
mod voice_chain_test;
mod voice_chord_doors_test;
mod voice_confirmation_test;
mod voice_note_row_test;
// The /voice save reports to the pane that opened it (#3572).
mod voice_receipt_session_test;
mod voice_submit_receipt_test;
mod window_geometry_test;
mod window_platform_test;
mod window_test;
mod x11_window_state_test;
