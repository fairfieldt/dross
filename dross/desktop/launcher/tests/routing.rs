use oscar_launcher::{
    Reach, app_line,
    routing::{Architecture, Graphics},
};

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
    let route = Graphics::for_app(Architecture::Aarch64, line.native, true);
    assert!(route.fresh_connection);
    assert!(route.native_agx);
    assert!(route.checked_close);
}

#[test]
fn aarch64_native_gpu_bootstrap_excludes_linux_and_pci_selection() {
    let route = Graphics::for_app(Architecture::Aarch64, true, true);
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
        assert!(route.inherits(key));
    }
}

#[test]
fn existing_x86_rv_and_cpu_routes_keep_their_bootstrap_values() {
    for arch in [Architecture::X86_64, Architecture::Riscv64] {
        let gpu = Graphics::for_app(arch, true, true);
        assert!(gpu.fresh_connection && !gpu.native_agx && gpu.checked_close);
        for key in ["gpu-bus", "LD_PRELOAD", "EGL_PLATFORM"] {
            assert!(gpu.inherits(key));
        }
    }
    for arch in [
        Architecture::X86_64,
        Architecture::Aarch64,
        Architecture::Riscv64,
    ] {
        let cpu = Graphics::for_app(arch, true, false);
        assert!(!cpu.fresh_connection && !cpu.native_agx && !cpu.checked_close);
        let linux = Graphics::for_app(arch, false, false);
        assert!(linux.fresh_connection && !linux.native_agx && !linux.checked_close);
    }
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
    assert!(app_line("browser oscar-browser-window native 800x600 picker,picker Browser").is_none());
}
#[test]
fn a_test_program_line_says_test() {
    // The catalog's [tests] (tools/ship.py --test): started by `open`, kept out of the list the user sees.
    let line = app_line("gpu-hang oscar-gpuhang native 320x200 gpu,test GPU hang").unwrap();
    assert_eq!(line.reach, [Reach::Gpu, Reach::Test]);
}
