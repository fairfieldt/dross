//! Real Servo local-page fixture. Offscreen native GL; no window/composition service.
// Link the real capability VFS; absent namespace authority fails SQLite initialization.
extern crate dross_sqlite;

mod context;
mod font_assets;
mod trust;
use std::{cell::Cell, rc::Rc, time::{Duration, Instant}};
use dpi::PhysicalSize;
use servo::{EventLoopWaker, LoadStatus, RenderingContext, ServoBuilder,
            ShutdownState, WebView, WebViewBuilder, WebViewDelegate};
use url::Url;

#[derive(Clone)]
struct Waker;
impl EventLoopWaker for Waker {
    fn clone_box(&self) -> Box<dyn EventLoopWaker> { Box::new(self.clone()) }
    fn wake(&self) {}
}
// No clipboard capability is delegated to the offscreen cohort. Reads fail
// explicitly; the trait's write/clear methods cannot grant external authority.
struct NoClipboard;
impl servo::ClipboardDelegate for NoClipboard {
    fn get_text(&self, _: WebView, request: servo::StringRequest) {
        request.failure("Clipboard authority is not delegated".into());
    }
}
#[derive(Default)]
struct Delegate { redraw: Cell<bool>, loaded: Cell<bool>, scripted: Cell<bool> }
impl WebViewDelegate for Delegate {
    fn notify_new_frame_ready(&self, _: WebView) { self.redraw.set(true); }
    fn notify_load_status_changed(&self, _: WebView, status: LoadStatus) {
        self.loaded.set(status == LoadStatus::Complete);
        if self.loaded.get() { println!("servo-cohort: local page load completed"); }
    }
    fn notify_page_title_changed(&self, _: WebView, title: Option<String>) {
        self.scripted.set(title.as_deref() == Some("native42"));
        if self.scripted.get() { println!("servo-cohort: JavaScript title observed"); }
    }
}
fn main() {
    let mut boot = dross_host::take_bootstrap().expect("native bootstrap");
    dross_c_runtime::link();
    let mode = std::env::args().nth(1).expect("explicit --software or --hardware");
    assert!(std::env::args().count() == 2);
    let index = boot.handles.iter().position(|(k, _)| k == "native-fault").expect("supervised fault route");
    let raw = boot.handles.swap_remove(index).1;
    dross_rt::sys::channel_progress(raw).expect("fault channel type");
    // Unique bootstrap slot removed above; type/rights checked before adoption.
    let endpoint = unsafe { dross_rt::owned::Channel::from_raw(raw) };
    dross_c_runtime::faults::install(endpoint).expect("fault route handshake");
    // The cohort receives no Files namespace. Exercise the real VFS's denial
    // before Servo starts; this does not qualify persistent storage.
    assert_eq!(unsafe { dross_sqlite::ffi::sqlite3_initialize() },
               dross_sqlite::ffi::SQLITE_CANTOPEN);
    println!("servo-cohort: SQLite denied without a delegated namespace");
    dross_sqlite::initialize_ephemeral().expect("explicit ephemeral SQLite backend");
    unsafe {
        use dross_sqlite::ffi as sql;
        let mut db = std::ptr::null_mut();
        assert_eq!(sql::sqlite3_open(c":memory:".as_ptr(), &mut db), sql::SQLITE_OK);
        let mut statement = std::ptr::null_mut();
        assert_eq!(sql::sqlite3_prepare_v2(db, c"SELECT 6 * 7".as_ptr(), -1,
                    &mut statement, std::ptr::null_mut()), sql::SQLITE_OK);
        assert_eq!(sql::sqlite3_step(statement), sql::SQLITE_ROW);
        assert_eq!(sql::sqlite3_column_int(statement, 0), 42);
        assert_eq!(sql::sqlite3_finalize(statement), sql::SQLITE_OK);
        assert_eq!(sql::sqlite3_close(db), sql::SQLITE_OK);
        let mut denied = std::ptr::null_mut();
        assert_eq!(sql::sqlite3_open(c"/profile/denied.sqlite3".as_ptr(), &mut denied), sql::SQLITE_CANTOPEN);
        assert_eq!(sql::sqlite3_close(denied), sql::SQLITE_OK);
    }
    println!("servo-cohort: actual ephemeral SQL query passed; file-backed open denied");
    let roots = trust::register(&mut boot).expect("explicit delegated TLS root asset");
    assert!(roots > 0);
    rustls::crypto::aws_lc_rs::default_provider().install_default().expect("TLS provider");
    println!("servo-cohort: delegated TLS roots installed before resource workers");
    let context = Rc::new(match mode.as_str() {
        "--software" | "--profile-denied" => context::NativeRenderingContext::software(PhysicalSize::new(128, 96)),
        "--hardware" => {
            dross_native_honeykrisp::initialize(&boot).expect("delegated GPU admission");
            context::NativeRenderingContext::hardware(PhysicalSize::new(128, 96))
        }
        _ => panic!("explicit --software or --hardware required"),
    }.expect("native GLES context"));
    let mut opts = servo::Opts::default();
    if mode == "--profile-denied" { opts.config_dir = Some("/profile/denied".into()); }
    let servo = ServoBuilder::default().opts(opts).event_loop_waker(Box::new(Waker)).build();
    let delegate = Rc::new(Delegate::default());
    let encoded: String = include_bytes!("page.html").iter().map(|b| format!("%{b:02X}")).collect();
    let view = WebViewBuilder::new(&servo, context.clone())
        .url(Url::parse(&format!("data:text/html,{encoded}")).unwrap())
        .delegate(delegate.clone()).clipboard_delegate(Rc::new(NoClipboard)).build();
    view.show();
    view.set_focused(true);
    let deadline = Instant::now()+Duration::from_secs(30);
    let mut painted = false;
    while !painted {
        assert!(Instant::now()<deadline, "local page rendering deadline loaded={} scripted={}", delegate.loaded.get(), delegate.scripted.get());
        servo.spin_event_loop();
        if delegate.redraw.replace(false) {
            view.paint();
            if delegate.loaded.get() && delegate.scripted.get() {
                let image = context.read_to_image(servo::DeviceIntRect::from_origin_and_size(
                    euclid::point2(0,0), euclid::size2(128,96))).expect("completed native readback");
                painted = image.as_raw().chunks_exact(4).all(|p| p == [0,255,0,255]);
            }
        }
        assert!(context.take_failure().is_none(), "native context error");
        std::thread::sleep(Duration::from_millis(1));
    }
    println!("servo-cohort: local HTML/DOM/JavaScript/layout/native-GL pixels passed {mode}");
    view.hide();
    drop(view);
    servo.start_shutting_down();
    let deadline = Instant::now()+Duration::from_secs(5);
    while servo.shutdown_state()!=ShutdownState::FinishedShuttingDown {
        assert!(Instant::now()<deadline, "Servo shutdown deadline");
        servo.spin_event_loop();
        std::thread::sleep(Duration::from_millis(1));
    }
    drop(servo);
    context.make_current().unwrap();
    assert_eq!(Rc::strong_count(&context),1);
    drop(context);
    dross_c_runtime::faults::shutdown(dross_rt::deadline::Deadline::from_now(
        dross_rt::deadline::Duration::from_secs(2))).expect("fault handler drain");
    dross_c_runtime::finish();
    println!("servo-cohort: clean engine/context/fault shutdown PASS {mode}");
}
