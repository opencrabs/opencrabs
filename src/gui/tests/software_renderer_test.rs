use crate::software_renderer::{AdapterKind, default_workers, workers_for_probe};

#[test]
fn only_an_all_software_set_gets_the_two_worker_default() {
    assert_eq!(default_workers(&[AdapterKind::Software]), Some("2"));
    assert_eq!(
        default_workers(&[AdapterKind::Software, AdapterKind::Software]),
        Some("2")
    );
    assert_eq!(
        default_workers(&[AdapterKind::Software, AdapterKind::Hardware]),
        None
    );
    assert_eq!(default_workers(&[AdapterKind::Hardware]), None);
    assert_eq!(default_workers(&[]), None);
}

#[test]
fn explicit_values_and_probe_failures_leave_mesa_untouched() {
    let software = [AdapterKind::Software];
    assert_eq!(workers_for_probe(true, Some(&software)), None);
    assert_eq!(workers_for_probe(false, None), None);
}

#[test]
fn the_default_is_applied_before_gpui_starts() {
    let app = include_str!("../app.rs");
    let cap = app
        .find("software_renderer::cap_software_workers();")
        .expect("software rasterizer setup");
    // #3427 split the builder: new(), then on_open_urls, then run. The
    // construction call is the GPUI bootstrap marker this ordering pins on.
    let gpui = app.find("Application::new()").expect("GPUI startup");
    let bootstrap = app.find("boot_config()").expect("agent bootstrap");
    assert!(cap < gpui && cap < bootstrap);
    let source = include_str!("../software_renderer.rs");
    let function = source
        .split("#[cfg(target_os = \"linux\")]\npub(crate) fn cap_software_workers()")
        .nth(1)
        .and_then(|rest| rest.split("#[cfg(target_os = \"linux\")]").next())
        .expect("worker function");
    assert!(function.contains("var_os(\"LP_NUM_THREADS\").is_some()"));
    assert!(function.contains("if explicit { None } else { probe() }"));
    assert!(function.contains("workers_for_probe(explicit, adapters.as_deref())"));
    assert!(function.contains("set_var(\"LP_NUM_THREADS\", workers)"));
    assert!(!source.contains("busy_repaint_due"));
}
