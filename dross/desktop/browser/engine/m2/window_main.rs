//! Native Oscar embedding of the pinned Servo engine.
mod clipboard;
mod context;
mod controls;
mod engine;
mod font_assets;
mod fonts;
mod input;
mod messages;
mod navigation;
mod preferences;
mod runtime;
mod session;
mod storage;
mod tabs;
mod trust;

use std::time::Duration;

use dross_rt::sys;
use oscar_browser_shell::wake::WakeSignal;
use oscar_browser_shell::window::BrowserWindow;
use servo::{EventLoopWaker, PrefValue, Preferences};
use url::Url;

#[derive(Clone, Default)]
struct Waker(WakeSignal);

impl EventLoopWaker for Waker {
    fn clone_box(&self) -> Box<dyn EventLoopWaker> {
        Box::new(self.clone())
    }
    fn wake(&self) {
        self.0.wake();
    }
}

fn main() {
    let mut boot = dross_host::take_bootstrap().expect("browser bootstrap");
    dross_c_runtime::link();
    // Servo's own logger reads RUST_LOG. Engine warnings, such as why a page failed
    // to load, go to the system log unless the launch environment says otherwise.
    if std::env::var_os("RUST_LOG").is_none() {
        // SAFETY: no other thread has started yet.
        unsafe { std::env::set_var("RUST_LOG", "warn") };
    }
    let mut control = boot
        .handles
        .iter()
        .any(|(name, _)| name == oscar_native_supervisor::APP_CONTROL)
        .then(|| {
            oscar_native_supervisor::AppControl::take(&mut boot).expect("browser app control")
        });
    let fault_position = boot
        .handles
        .iter()
        .position(|(name, _)| name == "native-fault")
        .expect("supervised browser fault endpoint");
    let fault_handle = boot.handles.swap_remove(fault_position).1;
    // SAFETY: removing the received attachment transfers its unique ownership.
    let fault_owner =
        unsafe { dross_rt::owned::OwnedHandle::<dross_rt::owned::Untyped>::from_raw(fault_handle) };
    // Prove kernel object type/write rights without injecting a protocol packet.
    // The install handshake then verifies the peer and read route.
    sys::channel_progress(fault_owner.as_handle().as_raw()).expect("browser native fault channel");
    // SAFETY: the kernel operation verified this uniquely owned Channel.
    let fault_endpoint = unsafe { dross_rt::owned::Channel::from_raw(fault_owner.into_raw()) };
    dross_c_runtime::faults::install(fault_endpoint)
        .expect("browser native fault dispatch handshake");
    println!(
        "browser: source={} build={}",
        option_env!("DROSS_BROWSER_SOURCE").unwrap_or("unrecorded"),
        option_env!("DROSS_NATIVE_BUILD_ID").unwrap_or("unrecorded")
    );
    let mut url = Url::parse("about:blank").unwrap();
    let mut software = false;
    let mut fixture = false;
    let mut hold = None;
    let mut preferences = None;
    for argument in std::env::args().skip(1) {
        if argument == "--window-fixture" {
            fixture = true;
        } else if argument == "--hardware" {
            software = false;
        } else if argument == "--software" {
            software = true;
        } else if let Some(value) = argument.strip_prefix("--url=") {
            url = Url::parse(value).expect("browser URL");
        } else if let Some(value) = argument.strip_prefix("--hold-ms=") {
            let milliseconds: u64 = value.parse().expect("browser hold milliseconds");
            assert!(
                (1000..=300_000).contains(&milliseconds),
                "hold must be 1000..300000 milliseconds"
            );
            hold = Some(Duration::from_millis(milliseconds));
        } else if let Some(value) = argument.strip_prefix("--pref=") {
            preferences::apply(&mut preferences, value)
                .unwrap_or_else(|error| panic!("browser preference: {error}"));
        } else {
            panic!("browser argument: {argument}");
        }
    }
    let graphics = if software {
        context::Graphics::Software
    } else {
        dross_native_vulkan::initialize(&boot).expect("browser renderer connection");
        context::Graphics::Hardware
    };
    let options = storage::configure();
    if fixture {
        let encoded: String = include_bytes!("window-page.html").iter()
            .map(|byte| format!("%{byte:02X}")).collect();
        url = Url::parse(&format!("data:text/html,{encoded}")).expect("local fixture URL");
    }
    let mut text = oscar_text::TextSystem::new(4 << 20);
    let fonts = fonts::register(&mut boot, &mut text).expect("delegated browser fonts");
    assert!(
        !text.families().is_empty(),
        "browser chrome requires a font"
    );
    assert!(!fonts.is_empty(), "browser requires a delegated font asset");
    trust::register(&mut boot).expect("delegated browser TLS roots");
    rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .expect("TLS provider");
    let position = boot.handles.iter().position(|(name, _)| name == "window")
        .expect("window capability");
    let window_channel = boot.handles.swap_remove(position).1;
    let mut window =
        BrowserWindow::open(window_channel, 800, 600)
            .expect("open browser window");
    let chrome = oscar_browser_shell::chrome::Chrome::new(text, oscar_intl::Intl::new(&["en"]))
        .expect("browser controls");
    // The system picker (oscar_file_chooser), where the launcher gives it: a page's file input asks it for a file.
    let picker = boot.handles.iter().position(|(name, _)| name == oscar_file_chooser::BOOTSTRAP).map(|at| {
        // SAFETY: removing the received attachment transfers its unique ownership.
        let channel = unsafe { dross_rt::owned::OwnedHandle::from_raw(boot.handles.swap_remove(at).1) };
        oscar_file_chooser::client::Picker::new(channel)
    });
    let result = runtime::run(
        engine::Config {
            options,
            preferences,
            graphics,
        },
        &mut window,
        chrome,
        url,
        hold,
        &mut control,
        fonts,
        picker,
    );
    // run retains worker custody until actual Servo/JSEngine/context destruction
    // and join, on both success and controlled UI/queue failures.
    dross_c_runtime::faults::shutdown(dross_rt::deadline::Deadline::from_now(
        dross_rt::deadline::Duration::from_secs(2),
    ))
    .expect("browser JS fault handler drain");
    drop(window);
    let (frames, _) = match result {
        Ok(result) => result,
        Err(error) => {
            eprintln!("browser: failed: {error}");
            dross_c_runtime::finish();
            panic!("browser owner shutdown after failure");
        }
    };
    dross_c_runtime::finish();
    println!("browser: stopped frames={frames}");
}
