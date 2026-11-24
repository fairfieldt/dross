use oscar_launcher::{
    Reach, app_line,
    routing::{Connections, Driver, GrantCount, Provider},
};

#[test]
fn a_graphics_job_survives_close_timeout_session_stop_and_failed_leader() {
    use oscar_launcher::routing::{JobRetirement, job_retirement};
    // A named process and its job leader are separate capability aliases. The
    // durable job flag still protects the descendants after reap removes the
    // original process from graphics_owned.
    assert_eq!(job_retirement(true, None, Some(3), false), JobRetirement::Running);
    assert_eq!(job_retirement(true, None, Some(3), true), JobRetirement::Retain);
    for status in [-9, 1, 137] {
        for remaining in [None, Some(0), Some(2)] {
            assert_eq!(job_retirement(true, Some(status), remaining, true), JobRetirement::Retain);
        }
    }
    assert_eq!(job_retirement(true, Some(0), Some(1), true), JobRetirement::Retain);
    assert_eq!(job_retirement(true, Some(0), None, true), JobRetirement::Retain);
    assert_eq!(job_retirement(true, Some(0), Some(0), true), JobRetirement::Reap);
}

#[test]
fn cpu_jobs_keep_bounded_termination_without_assuming_failed_queries_are_empty() {
    use oscar_launcher::routing::{JobRetirement, job_retirement};
    assert_eq!(job_retirement(false, None, Some(2), true), JobRetirement::Terminate);
    assert_eq!(job_retirement(false, Some(1), Some(2), false), JobRetirement::Terminate);
    assert_eq!(job_retirement(false, Some(1), Some(0), false), JobRetirement::Reap);
    assert_eq!(job_retirement(false, Some(0), None, true), JobRetirement::Retain);
}

#[test]
fn earlier_nonzero_graphics_or_managed_reap_cannot_be_forgotten_at_stop() {
    use oscar_launcher::routing::{CheckedExits, reap_children};
    for managed_child in [false, true] {
        let mut running = vec![10];
        let mut graphics = if managed_child { vec![] } else { vec![10] };
        let mut managed = if managed_child {
            vec![(10, 11)]
        } else {
            vec![]
        };
        let mut exits = CheckedExits::default();
        let mut closed = Vec::new();
        reap_children(
            &mut running,
            &mut graphics,
            &mut managed,
            &mut exits,
            |_| Some(1),
            |handle| closed.push(handle),
        );
        assert!(running.is_empty() && graphics.is_empty() && managed.is_empty());
        assert_eq!(
            closed,
            if managed_child {
                vec![11, 10]
            } else {
                vec![10]
            }
        );
        // Later shutdown sees no process handles, but still cannot issue ACK0.
        assert!(!exits.clean());
        exits.record(true, 0);
        assert!(
            !exits.clean(),
            "a later successful child cannot erase the failure"
        );
    }
}

#[test]
fn successful_graphics_and_unchecked_cpu_exits_preserve_clean_shutdown() {
    use oscar_launcher::routing::{CheckedExits, reap_children};
    let mut running = vec![10, 20];
    let mut graphics = vec![10];
    let mut managed = vec![];
    let mut exits = CheckedExits::default();
    let mut closed = Vec::new();
    reap_children(
        &mut running,
        &mut graphics,
        &mut managed,
        &mut exits,
        |handle| Some(if handle == 10 { 0 } else { 1 }),
        |handle| closed.push(handle),
    );
    assert!(running.is_empty() && exits.clean());
    assert_eq!(closed, vec![10, 20]);
}

#[test]
fn pending_wait_keeps_process_and_control_without_a_false_exit_proof() {
    use oscar_launcher::routing::{CheckedExits, reap_children};
    let mut running = vec![10];
    let mut graphics = vec![];
    let mut managed = vec![(10, 11)];
    let mut exits = CheckedExits::default();
    let mut closed = Vec::new();
    reap_children(
        &mut running,
        &mut graphics,
        &mut managed,
        &mut exits,
        |_| None,
        |handle| closed.push(handle),
    );
    assert_eq!(running, vec![10]);
    assert_eq!(managed, vec![(10, 11)]);
    assert!(closed.is_empty());
    reap_children(
        &mut running,
        &mut graphics,
        &mut managed,
        &mut exits,
        |_| Some(2),
        |handle| closed.push(handle),
    );
    assert_eq!(closed, vec![11, 10]);
    assert!(!exits.clean());
}

#[test]
fn gpu_catalog_reach_requests_a_renderer_without_linux_or_owner_authority() {
    let line = app_line("wgpudraw oscar-wgpudraw native 480x320 gpu 3D").unwrap();
    assert!(line.native);
    assert_eq!(line.reach, [Reach::Gpu]);
    assert!(app_line("wgpudraw oscar-wgpudraw native 480x320 gpu,gpu 3D").is_none());
    for private in ["gpu-owner", "maintenance", "physical", "agx-capsule"] {
        assert!(app_line(&format!("x image native 1x1 {private} X")).is_none());
    }
}

#[test]
fn m2_uses_the_native_module_without_linux_or_pci_selection() {
    let route = Provider::select(Some("native-vulkan"), Some("vulkan-honeykrisp"))
        .unwrap()
        .for_app(true, true);
    assert_eq!(route.connections, Connections::Single);
    assert_eq!(route.driver, Driver::Required);
    assert_eq!(route.backend, Some("vulkan"));
    assert!(route.checked_close);
    assert_eq!(route.validate(1, 1), Ok(()));
    assert_eq!(
        route.validate(0, 1),
        Err(GrantCount {
            name: "gpu",
            expected: "exactly one",
            found: 0
        })
    );
    assert_eq!(
        route.validate(2, 1),
        Err(GrantCount {
            name: "gpu",
            expected: "exactly one",
            found: 2
        })
    );
    assert_eq!(
        route.validate(1, 0),
        Err(GrantCount {
            name: "vulkan-driver",
            expected: "exactly one",
            found: 0
        })
    );
    assert_eq!(
        route.validate(1, 2),
        Err(GrantCount {
            name: "vulkan-driver",
            expected: "exactly one",
            found: 2
        })
    );
    for key in [
        "gpu-backend",
        "gpu-bus",
        "gpu-software",
        "LD_LIBRARY_PATH",
        "LD_PRELOAD",
        "VK_DRIVER_FILES",
        "EGL_PLATFORM",
        "DRI_PRIME",
        "LIBGL_ALWAYS_SOFTWARE",
        "GALLIUM_DRIVER",
    ] {
        assert!(!route.inherits(key), "{key}");
    }
    for key in ["width", "height", "epoch", "demo", "server"] {
        assert!(route.inherits(key), "{key}");
    }
}

#[test]
fn software_does_not_require_hardware_connections_or_checked_graphics_close() {
    let provider = Provider::select(Some("software"), None).unwrap();
    for route in [
        provider.for_app(true, true),
        provider.for_app(false, false),
        provider.for_browser(false),
    ] {
        assert_eq!(route.connections, Connections::None);
        assert_eq!(route.driver, Driver::None);
        assert!(!route.checked_close);
        assert_eq!(route.validate(0, 0), Ok(()));
        assert!(route.inherits("LIBGL_ALWAYS_SOFTWARE"));
    }
}

#[test]
fn d700_routes_preserve_the_pci_selector_and_fresh_connections() {
    let provider = Provider::select(Some("gpud-vulkan"), Some("vulkan-radv")).unwrap();
    let native = provider.for_app(true, true);
    assert_eq!(native.connections, Connections::OneOrMore);
    assert_eq!(native.driver, Driver::Required);
    assert_eq!(native.backend, Some("vulkan"));
    assert!(native.checked_close && native.inherits("gpu-bus"));
    assert!(native.validate(1, 1).is_ok());
    assert!(native.validate(2, 1).is_ok());
    assert_eq!(native.validate(0, 1).unwrap_err().name, "gpu");
    assert_eq!(native.validate(1, 0).unwrap_err().name, "vulkan-driver");
    let linux = provider.for_app(false, false);
    assert_eq!(linux.connections, Connections::OneOrMore);
    assert!(linux.validate(2, 0).is_ok() && linux.inherits("VK_DRIVER_FILES"));
    assert!(!linux.checked_close && !linux.linux_loader);
    assert!(provider.for_app(false, true).linux_loader);
    assert_eq!(provider.for_app(true, false).connections, Connections::None);
    assert_eq!(
        provider.for_browser(false).validate(2, 1).unwrap_err().name,
        "gpu"
    );
}

#[test]
fn cedar_uses_gles_without_a_vulkan_module() {
    let provider = Provider::select(Some("gpud-gles"), None).unwrap();
    let route = provider.for_app(false, false);
    assert_eq!(route.connections, Connections::Single);
    assert_eq!(route.driver, Driver::None);
    assert_eq!(route.backend, Some("gles"));
    assert!(route.inherits("LD_PRELOAD") && route.inherits("EGL_PLATFORM"));
    assert_eq!(route.validate(1, 0), Ok(()));
    assert_eq!(route.validate(0, 0).unwrap_err().name, "gpu");
    assert!(provider.for_app(true, true).checked_close);
    let draw = provider.for_app(false, true);
    assert!(draw.checked_close && draw.linux_loader);
    assert_eq!(provider.for_browser(false).connections, Connections::None);
}

#[test]
fn legacy_images_use_bootstrap_evidence_and_keep_optional_grants() {
    assert_eq!(
        Provider::select(None, Some("vulkan-honeykrisp")),
        Some(Provider::NativeVulkan)
    );
    assert_eq!(
        Provider::select(None, Some("vulkan-radv")),
        Some(Provider::Legacy)
    );
    assert_eq!(Provider::select(Some("typo"), None), None);
    let legacy = Provider::select(None, None).unwrap();
    assert_eq!(legacy.for_app(true, true).connections, Connections::Legacy);
    assert!(legacy.for_app(true, true).checked_close);
    assert_eq!(legacy.for_app(false, false).validate(0, 0), Ok(()));
    assert_eq!(legacy.for_app(true, false).connections, Connections::None);
    assert_eq!(legacy.for_browser(false).validate(1, 0), Ok(()));
    assert_eq!(
        legacy.for_browser(false).validate(0, 0).unwrap_err().name,
        "gpu"
    );
    assert_eq!(legacy.for_browser(true).connections, Connections::None);
}

#[test]
fn an_app_line_may_ask_for_its_own_audio_stream() {
    let line = app_line("doom oscar-doom linux 640x400 files,audio Doom").unwrap();
    assert_eq!(line.reach, [Reach::Files, Reach::Audio]);
    assert!(app_line("doom oscar-doom linux 640x400 audio,audio Doom").is_none());
}
#[test]
fn an_app_line_may_ask_for_the_system_picker() {
    let line = app_line("browser oscar-browser-window native 800x600 gpu,picker Browser").unwrap();
    assert_eq!(line.reach, [Reach::Gpu, Reach::Picker]);
    assert_eq!(oscar_launcher::reach_word("picker"), Some(Reach::Picker));
    assert!(
        app_line("browser oscar-browser-window native 800x600 picker,picker Browser").is_none()
    );
}
#[test]
fn a_test_program_line_says_test() {
    // The catalog's [tests] (tools/ship.py --test): started by `open`, kept out of the list the user sees.
    let line = app_line("gpu-hang oscar-gpuhang native 320x200 gpu,test GPU hang").unwrap();
    assert_eq!(line.reach, [Reach::Gpu, Reach::Test]);
}
