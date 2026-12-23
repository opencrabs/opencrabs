//! The per-plan gate opt-out and the concrete diagnostic (#3550).
//!
//! Two defects are pinned here. First, `commands_for_type` returns `None` both
//! for "no entry" and for "an entry with an empty command list", so its caller
//! could not tell an absence from a decision: the manifest fallback then handed
//! a build command to a type the operator had deliberately silenced. Second,
//! the Uncertain message named no type, no manifest and no criteria, and told
//! the reader to configure commands that were already configured.
//!
//! A waiver is a scoped decision, not a global off switch. It still records an
//! Uncertain belief, because waiving proof is not the same as having it. That
//! is why `Waived` is distinct from `Disabled`, which reads as Accept.
//!
//! Nothing here builds anything. The only command a fixture config names is
//! `echo`, and the waiver tests assert it never runs. Fixtures are synthetic
//! and carry no user identifiers.

use crate::brain::tools::plan_tool::{
    CriteriaPolicy, CriteriaVerdict, RalphVerification, TaskTypeCommands, VerificationOutcome,
    commands_for_type, configured_gate_entries, criteria_verdict, describe_gate_absence,
    type_waives_gate, verify_sha_receipts, verify_task_completion,
};
use crate::brain::tools::project_runner::{ProjectKind, fallback_commands};
use crate::tui::plan::PlanDocument;
use std::path::Path;

fn cmds(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// Every field named, so a new field breaks this helper loudly instead of
/// silently defaulting its way through the tests below.
fn verification(enabled: bool, pairs: &[(&str, &[&str])]) -> RalphVerification {
    RalphVerification {
        enabled,
        require_all_pass: true,
        criteria_policy: Default::default(),
        spec_checks: Default::default(),
        spec_check_generation: false,
        scope: Default::default(),
        task_type_commands: pairs
            .iter()
            .map(|(t, c)| TaskTypeCommands {
                task_type: t.to_string(),
                commands: cmds(c),
            })
            .collect(),
    }
}

/// A tempdir unique to this test: the config resolver caches by path, so
/// distinct paths keep parallel tests from sharing one entry.
fn scratch(name: &str) -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix(&format!("ralph3550_{name}_"))
        .tempdir()
        .expect("tempdir")
}

// ── The plan records the choice, and defaults to gating ─────────────────────

#[test]
fn a_new_plan_gates_by_default() {
    // Most users make a few changes a day in a small repo. The gate is cheap
    // there, and it is the only thing that turns a claim into proof.
    let plan = PlanDocument::new(uuid::Uuid::new_v4(), "gate default".to_string());
    assert!(plan.run_gates);
}

#[test]
fn a_plan_json_written_before_3550_still_gates() {
    // Plans already on disk carry no run_gates key. Absence must mean ON, or
    // every existing plan would silently lose its gate on upgrade.
    let plan = PlanDocument::new(uuid::Uuid::new_v4(), "old plan".to_string());
    let mut json = serde_json::to_value(&plan).expect("serialize");
    let removed = json.as_object_mut().expect("object").remove("run_gates");
    assert!(removed.is_some(), "the key must exist before it is removed");
    let back: PlanDocument = serde_json::from_value(json).expect("deserialize");
    assert!(back.run_gates);
}

#[test]
fn an_explicit_opt_out_survives_a_round_trip() {
    let mut plan = PlanDocument::new(uuid::Uuid::new_v4(), "opted out".to_string());
    plan.run_gates = false;
    let json = serde_json::to_value(&plan).expect("serialize");
    let back: PlanDocument = serde_json::from_value(json).expect("deserialize");
    assert!(!back.run_gates);
}

// ── An empty entry is a decision, not an absence ────────────────────────────

#[test]
fn an_empty_entry_waives_the_gate() {
    let v = verification(true, &[("test", &[])]);
    assert!(type_waives_gate(&v, "test"));
}

#[test]
fn a_missing_entry_is_not_a_waiver() {
    // Nothing was said about this type, so the manifest fallback still applies.
    let v = verification(true, &[("test", &["echo ran"])]);
    assert!(!type_waives_gate(&v, "edit"));
}

#[test]
fn a_populated_entry_is_not_a_waiver() {
    let v = verification(true, &[("test", &["echo ran"])]);
    assert!(!type_waives_gate(&v, "test"));
}

#[test]
fn waiver_matching_is_case_insensitive() {
    let v = verification(true, &[("Build", &[])]);
    assert!(type_waives_gate(&v, "build"));
    assert!(type_waives_gate(&v, "BUILD"));
}

#[test]
fn a_disabled_gate_waives_nothing() {
    // Global off is Disabled, not Waived. Conflating the two is what made an
    // unverified completion read as Accept under `enabled = false`.
    let v = verification(false, &[("test", &[])]);
    assert!(!type_waives_gate(&v, "test"));
}

#[test]
fn an_empty_entry_still_maps_to_no_commands() {
    // The old contract holds: commands_for_type cannot express a waiver, which
    // is exactly why the separate predicate has to exist.
    let v = verification(true, &[("test", &[])]);
    assert_eq!(commands_for_type(&v, "test"), None);
    assert!(type_waives_gate(&v, "test"));
}

// ── A waiver attempts nothing ───────────────────────────────────────────────

#[test]
fn a_waived_plan_attempts_nothing_without_any_config() {
    // The directory does not exist. Neither a config read nor a spawn could
    // succeed here, so Ok(Waived) proves the choice is read before both.
    let nowhere = Path::new("/nonexistent-ralph-3550-dir");
    assert_eq!(
        verify_task_completion("test", 1, nowhere, true),
        Ok(VerificationOutcome::Waived)
    );
}

/// A config that names a real, harmless command for `test`.
const ECHO_CONFIG: &str = "[verification]\nenabled = true\nscope = \"each\"\n\n\
                          [[verification.task_type_commands]]\ntask_type = \"test\"\n\
                          commands = [\"echo ralph-3550-fixture\"]\n";

#[test]
fn a_waived_plan_ignores_a_config_that_would_run_commands() {
    let dir = scratch("waived_plan");
    std::fs::write(dir.path().join("ralph_loop.toml"), ECHO_CONFIG).expect("write config");
    assert_eq!(
        verify_task_completion("test", 1, dir.path(), true),
        Ok(VerificationOutcome::Waived)
    );
}

#[test]
fn the_same_config_does_run_when_the_plan_gates() {
    // Guards the test above against vacuity: the fixture config is live, so a
    // Waived result there is the plan's choice and not a broken fixture.
    let dir = scratch("gating_plan");
    std::fs::write(dir.path().join("ralph_loop.toml"), ECHO_CONFIG).expect("write config");
    assert_eq!(
        verify_task_completion("test", 1, dir.path(), false),
        Ok(VerificationOutcome::Verified)
    );
}

#[test]
fn the_manifest_fallback_would_otherwise_supply_commands() {
    // Documents the hole: a Rust manifest hands `build` a command even when the
    // config never named the type. Pure lookup, nothing is spawned.
    let dir = scratch("manifest_hole");
    std::fs::write(dir.path().join("Cargo.toml"), "[package]\nname = \"x\"\n")
        .expect("write manifest");
    assert!(fallback_commands(dir.path(), "build").is_some());
}

#[test]
fn an_empty_entry_is_waived_before_the_fallback_is_consulted() {
    // No manifest here on purpose: if the waiver were checked after the
    // fallback this returns NotConfigured instead of Waived, and the assertion
    // fails without ever spawning a build.
    let dir = scratch("empty_entry");
    std::fs::write(
        dir.path().join("ralph_loop.toml"),
        "[verification]\nenabled = true\n\n\
         [[verification.task_type_commands]]\ntask_type = \"build\"\ncommands = []\n",
    )
    .expect("write config");
    assert_eq!(
        verify_task_completion("build", 1, dir.path(), false),
        Ok(VerificationOutcome::Waived)
    );
}

// ── A waived completion is Uncertain, never proven ──────────────────────────

#[test]
fn a_waived_completion_is_downgraded_not_accepted() {
    assert_eq!(
        criteria_verdict(CriteriaPolicy::Downgrade, VerificationOutcome::Waived),
        CriteriaVerdict::Downgrade
    );
}

#[test]
fn strict_does_not_reject_an_explicit_waiver() {
    // Strict punishes silence, not a decision. The operator said no gates;
    // rejecting the completion would make the opt-out unusable.
    assert_eq!(
        criteria_verdict(CriteriaPolicy::Strict, VerificationOutcome::Waived),
        CriteriaVerdict::Downgrade
    );
}

#[test]
fn off_accepts_a_waived_completion() {
    assert_eq!(
        criteria_verdict(CriteriaPolicy::Off, VerificationOutcome::Waived),
        CriteriaVerdict::Accept
    );
}

#[test]
fn a_waiver_is_not_a_global_off_switch() {
    // The regression that mattered: `enabled = false` produced Disabled, which
    // reads as Accept under every policy, so an unverified claim looked proven.
    assert_ne!(VerificationOutcome::Waived, VerificationOutcome::Disabled);
    assert_eq!(
        criteria_verdict(CriteriaPolicy::Strict, VerificationOutcome::Disabled),
        CriteriaVerdict::Accept
    );
    assert_eq!(
        criteria_verdict(CriteriaPolicy::Strict, VerificationOutcome::Waived),
        CriteriaVerdict::Downgrade
    );
}

// ── The diagnostic names facts, not jargon ──────────────────────────────────

#[test]
fn the_diagnostic_names_the_type_and_the_waiver() {
    let msg = describe_gate_absence("edit", true, &[], None, &[]);
    assert!(msg.contains("edit"), "{msg}");
    assert!(msg.contains("run_gates = false"), "{msg}");
    assert!(msg.contains("nothing was attempted"), "{msg}");
}

#[test]
fn the_diagnostic_separates_an_absent_gate_from_a_waived_one() {
    let absent = describe_gate_absence("edit", false, &[], None, &[]);
    assert!(
        absent.contains("no gate is defined for type 'edit'"),
        "{absent}"
    );
    assert!(!absent.contains("run_gates = false"), "{absent}");
}

#[test]
fn the_diagnostic_lists_what_is_actually_configured() {
    // The old message told the reader to configure commands. Showing the
    // entries makes it plain that they exist already and cover other types.
    let configured = vec![
        ("test".to_string(), cmds(&["forge test --all-features"])),
        ("build".to_string(), cmds(&["bash scripts/clippy-gate.sh"])),
    ];
    let msg = describe_gate_absence("edit", false, &configured, None, &[]);
    assert!(msg.contains("forge test --all-features"), "{msg}");
    assert!(msg.contains("bash scripts/clippy-gate.sh"), "{msg}");
}

#[test]
fn the_diagnostic_names_the_manifest_it_found() {
    let msg = describe_gate_absence("edit", false, &[], Some("Rust/Cargo"), &[]);
    assert!(msg.contains("Rust/Cargo"), "{msg}");
    assert!(msg.contains("test/build only"), "{msg}");
}

#[test]
fn the_diagnostic_says_when_no_manifest_was_found() {
    let msg = describe_gate_absence("edit", false, &[], None, &[]);
    assert!(msg.contains("no recognised manifest"), "{msg}");
}

#[test]
fn the_diagnostic_lists_the_criteria_left_unproven() {
    let criteria = cmds(&["the flag defaults to on", "a waived plan spawns nothing"]);
    let msg = describe_gate_absence("edit", true, &[], None, &criteria);
    for c in &criteria {
        assert!(msg.contains(c.as_str()), "{msg}");
    }
    assert!(msg.contains("unproven criteria (2)"), "{msg}");
}

#[test]
fn the_diagnostic_caps_a_long_criteria_list() {
    let criteria: Vec<String> = (0..9).map(|i| format!("criterion number {i}")).collect();
    let msg = describe_gate_absence("edit", false, &[], None, &criteria);
    assert!(msg.contains("criterion number 5"), "{msg}");
    assert!(!msg.contains("criterion number 6"), "{msg}");
    assert!(msg.contains("and 3 more"), "{msg}");
}

#[test]
fn the_diagnostic_never_prescribes_configuring_commands() {
    // The removed advice was wrong twice: the config already holds entries, and
    // a waived plan has nothing to configure.
    for waived in [true, false] {
        let msg = describe_gate_absence("edit", waived, &[], Some("Rust/Cargo"), &[]);
        assert!(!msg.contains("Configure [verification]"), "{msg}");
        assert!(!msg.contains("earn a Verified belief"), "{msg}");
    }
}

#[test]
fn configured_gate_entries_reports_an_empty_list_too() {
    // An empty entry IS the waiver. Hiding it would leave the reader unable to
    // see why nothing ran.
    let v = verification(true, &[("test", &[]), ("build", &["echo ran"])]);
    let entries = configured_gate_entries(&v);
    assert_eq!(entries.len(), 2);
    let test = entries
        .iter()
        .find(|(t, _)| t.as_str() == "test")
        .expect("test entry");
    assert!(test.1.is_empty());
}

#[test]
fn every_project_kind_has_a_human_label() {
    for kind in [
        ProjectKind::Rust,
        ProjectKind::Zig,
        ProjectKind::Flutter,
        ProjectKind::Node,
        ProjectKind::Python,
        ProjectKind::Go,
    ] {
        assert!(!kind.label().is_empty(), "{kind:?} has no label");
    }
}

// ── Receipt binding keeps running when commands are waived ──────────────────

fn git(repo: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .expect("git available");
    assert!(out.status.success(), "git {args:?} failed");
}

/// A fresh repo with one commit; returns (dir, sha).
fn fixture_repo() -> (tempfile::TempDir, String) {
    let dir = scratch("receipt");
    let repo = dir.path();
    git(repo, &["init", "-q"]);
    git(repo, &["config", "user.email", "optout@test.local"]);
    git(repo, &["config", "user.name", "Optout Test"]);
    std::fs::write(repo.join("fixture.txt"), b"optout").expect("write fixture");
    git(repo, &["add", "fixture.txt"]);
    git(repo, &["commit", "-q", "-m", "fixture commit"]);
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["rev-parse", "HEAD"])
        .output()
        .expect("rev-parse");
    let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (dir, sha)
}

#[test]
fn a_fabricated_sha_is_rejected_even_when_gates_are_waived() {
    // Waiving commands waives builds, not the anti-hallucination check. The
    // call site is unconditional: it spawns no build, only git plumbing.
    let (dir, sha) = fixture_repo();
    let phantom = "0123456789abcdef0123456789abcdef01234567";
    assert_ne!(phantom, sha, "the phantom must not be the real commit");
    let output = format!("Committed {phantom}: claimed work");
    assert!(verify_sha_receipts(&output, dir.path()).is_err());
}

#[test]
fn a_real_sha_still_passes_when_gates_are_waived() {
    let (dir, sha) = fixture_repo();
    let output = format!("Committed {sha}: fixture work");
    assert!(verify_sha_receipts(&output, dir.path()).is_ok());
}

// ── The opt-out is not Rust-specific ────────────────────────────────────────

/// A config that explicitly silences `test` with an empty command list.
const EMPTY_TEST_CONFIG: &str = "[verification]\nenabled = true\n\n\
                                 [[verification.task_type_commands]]\ntask_type = \"test\"\n\
                                 commands = []\n";

/// A tree carrying `manifest` plus a config that silences `test`.
fn manifest_tree(name: &str, manifest: &str, body: &str) -> tempfile::TempDir {
    let dir = scratch(name);
    std::fs::write(dir.path().join(manifest), body).expect("write manifest");
    std::fs::write(dir.path().join("ralph_loop.toml"), EMPTY_TEST_CONFIG)
        .expect("write config");
    dir
}

/// Both opt-outs stop whatever runner the manifest implies. The pure guard runs
/// first, so a broken waiver predicate fails here before anything could spawn
/// the project's own toolchain.
fn assert_waived_for_manifest(dir: &Path) {
    assert!(
        fallback_commands(dir, "test").is_some(),
        "the manifest must imply a runner, or this proves nothing"
    );
    let v = verification(true, &[("test", &[])]);
    assert!(type_waives_gate(&v, "test"));
    assert_eq!(
        verify_task_completion("test", 1, dir, false),
        Ok(VerificationOutcome::Waived)
    );
    assert_eq!(
        verify_task_completion("test", 1, dir, true),
        Ok(VerificationOutcome::Waived)
    );
}

#[test]
fn a_node_manifest_is_waived_too() {
    let dir = manifest_tree("node", "package.json", "{\"name\":\"x\"}\n");
    assert_waived_for_manifest(dir.path());
}

#[test]
fn a_go_manifest_is_waived_too() {
    let dir = manifest_tree("go", "go.mod", "module x\n\ngo 1.22\n");
    assert_waived_for_manifest(dir.path());
}

#[test]
fn a_python_manifest_is_waived_too() {
    let dir = manifest_tree("python", "pyproject.toml", "[project]\nname = \"x\"\n");
    assert_waived_for_manifest(dir.path());
}

#[test]
fn a_zig_manifest_is_waived_too() {
    let dir = manifest_tree("zig", "build.zig", "pub fn build(b: anytype) void {}\n");
    assert_waived_for_manifest(dir.path());
}

#[test]
fn a_flutter_manifest_is_waived_too() {
    let dir = manifest_tree("flutter", "pubspec.yaml", "name: x\n");
    assert_waived_for_manifest(dir.path());
}

#[test]
fn an_unrecognised_tree_is_waived_too() {
    // C and C++ carry no manifest the runner recognises, so there is no
    // fallback to suppress. The plan-level opt-out still reports Waived rather
    // than Disabled, so the belief stays Uncertain instead of reading Accept.
    let dir = scratch("cmake");
    std::fs::write(dir.path().join("CMakeLists.txt"), "project(x)\n").expect("write manifest");
    assert_eq!(fallback_commands(dir.path(), "test"), None);
    assert_eq!(
        verify_task_completion("test", 1, dir.path(), true),
        Ok(VerificationOutcome::Waived)
    );
}