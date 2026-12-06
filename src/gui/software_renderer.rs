//! A conservative Mesa software-rasterizer default.
//!
//! GPUI's blade Vulkan backend identifies software adapters with
//! `VK_PHYSICAL_DEVICE_TYPE_CPU`. Mesa's llvmpipe otherwise creates a worker
//! pool based on the host CPU, which can spend a whole core on a modest live
//! repaint (#3289). The probe runs before GPUI creates its renderer.

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AdapterKind {
    Software,
    Hardware,
}

/// Only a nonempty, wholly software adapter list earns the default. A loader
/// error, an empty list or unknown devices must leave Mesa's own choice alone.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn default_workers(adapters: &[AdapterKind]) -> Option<&'static str> {
    (!adapters.is_empty() && adapters.iter().all(|kind| *kind == AdapterKind::Software))
        .then_some("2")
}

/// Explicit configuration and probe failures both decline the default.
#[cfg(any(target_os = "linux", test))]
fn workers_for_probe(explicit: bool, adapters: Option<&[AdapterKind]>) -> Option<&'static str> {
    if explicit {
        None
    } else {
        adapters.and_then(default_workers)
    }
}

/// Mesa reads LP_NUM_THREADS when its rasterizer starts. An explicit user
/// value wins, including an unusual one; this is a default, not a limit.
#[cfg(target_os = "linux")]
pub(crate) fn cap_software_workers() {
    let explicit = std::env::var_os("LP_NUM_THREADS").is_some();
    let adapters = if explicit { None } else { probe() };
    if let Some(workers) = workers_for_probe(explicit, adapters.as_deref()) {
        // This runs on the main thread before GPUI creates its renderer. The
        // agent bootstrap starts after this call, so no other thread exists
        // that could read the environment concurrently.
        unsafe { std::env::set_var("LP_NUM_THREADS", workers) };
    }
}

#[cfg(target_os = "linux")]
fn probe() -> Option<Vec<AdapterKind>> {
    use ash::vk;

    // SAFETY: the Vulkan instance is created without layers, extensions or a
    // surface, used only to enumerate device properties, then destroyed before
    // this function returns. ash owns the loader for exactly the same scope.
    unsafe {
        let entry = ash::Entry::load().ok()?;
        let instance = entry
            .create_instance(&vk::InstanceCreateInfo::default(), None)
            .ok()?;
        let adapters = instance.enumerate_physical_devices().ok().map(|devices| {
            devices
                .into_iter()
                .map(
                    |device| match instance.get_physical_device_properties(device).device_type {
                        vk::PhysicalDeviceType::CPU => AdapterKind::Software,
                        _ => AdapterKind::Hardware,
                    },
                )
                .collect::<Vec<_>>()
        });
        instance.destroy_instance(None);
        adapters
    }
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn cap_software_workers() {}

#[cfg(test)]
mod tests {
    use super::{AdapterKind, default_workers, workers_for_probe};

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
        let app = include_str!("app.rs");
        let cap = app
            .find("software_renderer::cap_software_workers();")
            .expect("software rasterizer setup");
        let gpui = app.find("Application::new().run").expect("GPUI startup");
        let bootstrap = app.find("boot_config()").expect("agent bootstrap");
        assert!(cap < gpui && cap < bootstrap);
        let source = include_str!("software_renderer.rs");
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
}
