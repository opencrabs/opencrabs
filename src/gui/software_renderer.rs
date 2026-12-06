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
pub(crate) fn workers_for_probe(
    explicit: bool,
    adapters: Option<&[AdapterKind]>,
) -> Option<&'static str> {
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
