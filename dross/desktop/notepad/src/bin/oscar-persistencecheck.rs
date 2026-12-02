//! Private supervisor/app fixture. Apps receive only window, Files, and font.
#![no_std]
#![no_main]
extern crate alloc;
#[path = "../acceptance.rs"]
mod acceptance;
#[path = "../files.rs"]
mod files;
use alloc::format;
use dross_abi::rights;
use dross_rt::{
    Handle,
    bootstrap::{self, Bootstrap, Builder},
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    println,
    protocol::filesystem::{Directory, open_flags},
    sys,
};
use oscar_desktop_native::windowd::LAUNCHER_CONNECT_APP;
use oscar_intl::Intl;
use oscar_notepad::{Notepad, Request};
use oscar_text::TextSystem;
use oscar_ui::{Backend, Scale, Ui, UiOptions};
use oscar_ui_native::WindowBackend;
dross_rt::main!(main);
fn soon() -> Deadline {
    Deadline::from_now(Duration::from_secs(30))
}
fn req(b: &Bootstrap, n: &str) -> Handle {
    b.handle(n).expect(n)
}
fn directory(h: Handle) -> Directory {
    Directory::new(unsafe { OwnedHandle::from_raw(h) }).expect("directory")
}
fn app(b: &Bootstrap) {
    assert!(
        b.handles
            .iter()
            .all(|(n, _)| matches!(n.as_str(), "window" | "files" | "file/NotoSans-Regular.ttf")),
        "app grants"
    );
    let mut text = TextSystem::new(1 << 20);
    text.register(oscar_text_native::map_font(req(b, "file/NotoSans-Regular.ttf")).unwrap());
    let backend = WindowBackend::open(req(b, "window"), 640, 480, "Notepad").unwrap();
    let mut ui = Ui::open(
        backend,
        UiOptions {
            width: 640,
            height: 480,
            scale: Scale::ONE,
            text,
            intl: Intl::new(&["en"]),
        },
    )
    .unwrap();
    let mut app = Notepad::build(&mut ui);
    ui.frame().unwrap();
    let mut fs = b.handle("files").map(directory);
    let intl = Intl::new(&["en"]);
    let content = format!(
        "Dross Notepad persistence {}\nExact UTF-8 readback: café\n",
        b.value("run-id").unwrap()
    );
    let expected = content.as_str();
    let phase = b.value("phase").unwrap();
    let mut io = |r| match r {
        Request::Save(p, t) => files::write(&mut fs, &p, &t, &intl).map(|()| None),
        Request::Open(p) => files::read(&mut fs, &p, &intl).map(Some),
    };
    match phase {
        "save" => acceptance::save(&mut ui, &mut app, "note.txt", expected, &mut io).unwrap(),
        "open" => acceptance::open(&mut ui, &mut app, "note.txt", expected, &mut io).unwrap(),
        "readonly" | "missing" => {
            assert_eq!(
                acceptance::save(&mut ui, &mut app, "denied.txt", expected, &mut io),
                Err("save IO")
            );
            assert!(app.is_changed());
        }
        _ => panic!("phase"),
    }
    // Require the actual CPU window server to consume the final app frame.
    let end = sys::after_ms(5000);
    for _ in 0..2 {
        while !ui.backend().can_present() {
            assert!(sys::clock() < end, "frame ACK deadline");
            let event = ui.wait(sys::after_ms(20)).unwrap();
            app.handle(&mut ui, event);
        }
        ui.frame().unwrap();
    }
    while !ui.backend().can_present() {
        assert!(sys::clock() < end, "final frame ACK deadline");
        let event = ui.wait(sys::after_ms(20)).unwrap();
        app.handle(&mut ui, event);
    }
    println!(
        "persistencecheck: app {} exact document and frame ACK PASS",
        phase
    );
}
fn read(fs: &mut Directory) -> alloc::vec::Vec<u8> {
    fs.open("note.txt", open_flags::READ, soon())
        .unwrap()
        .read_to_end(4096, soon())
        .unwrap()
}
fn owner(b: &Bootstrap) {
    let run = b.value("run-id").unwrap();
    assert!(run.len() == 32 && run.bytes().all(|c| c.is_ascii_hexdigit()));
    let phase = b.value("phase").unwrap();
    assert!(matches!(phase, "seed" | "cold"));
    let scope = format!("notepad-persistence-{run}");
    let expected = format!("Dross Notepad persistence {run}\nExact UTF-8 readback: café\n");
    let (control, service) = sys::channel_create().unwrap();
    let (files, client) = sys::channel_create().unwrap();
    let (ready, report) = sys::channel_create().unwrap();
    let mut seed = Builder::default()
        .handle("block", req(b, "block"))
        .handle("service", service)
        .handle("files", client)
        .handle("ready", report)
        .value("writable", if phase == "seed" { "1" } else { "0" })
        .value("files-root", b.value("files-root").unwrap_or("/home"));
    // `link`: a disk in an older layout gets the shared one's links first (fsd %link, desktop/APPS.md).
    for name in ["partition", "uuid", "epoch", "link"] {
        if let Some(v) = b.value(name) {
            seed = seed.value(name, v);
        }
    }
    let fsd = bootstrap::spawn(req(b, "fsd"), "persistence-fsd", seed, u64::MAX).unwrap();
    let mut bytes = [0; 16];
    assert_eq!(
        sys::channel_read(ready, &mut bytes, &mut [], sys::after_ms(60000)).unwrap(),
        (5, 0)
    );
    assert_eq!(&bytes[..5], b"ready");
    sys::close(ready).unwrap();
    let mut root = directory(files);
    if phase == "seed" {
        root.create_directory(&scope, soon())
            .expect("NEW dedicated fixture");
    }
    let mut home = root
        .open_directory(&scope, phase == "seed", soon())
        .unwrap();
    if phase == "cold" {
        assert_eq!(
            read(&mut home),
            expected.as_bytes(),
            "cold bytes before writes"
        );
        println!("persistencecheck: cold bytes before any app write PASS");
    }
    let (seat, input) = sys::channel_create().unwrap();
    let (lifetime, child_lifetime) = sys::channel_create().unwrap();
    let (launch, launcher) = sys::channel_create().unwrap();
    let display = b
        .handle("display")
        .unwrap_or_else(|| sys::mem_create((800 * 600 * 4 + 4095) & !4095, 0).unwrap());
    let mut wb = Builder::default()
        .handle("display", display)
        .handle("input", input)
        .handle("control", child_lifetime)
        .handle("launcher", launcher)
        .value("width", "800")
        .value("height", "600")
        .value("stride", "800")
        .value("format", "rgb");
    for name in [
        "width",
        "height",
        "stride",
        "offset",
        "format",
        "boot-epoch",
    ] {
        if let Some(v) = b.value(name) {
            wb = wb.value(name, v);
        }
    }
    let windowd = bootstrap::spawn(req(b, "windowd"), "persistence-windowd", wb, u64::MAX).unwrap();
    let phases = if phase == "seed" {
        &["save", "open", "readonly", "missing"][..]
    } else {
        &["open", "readonly", "missing"][..]
    };
    for action in phases {
        let (window, server) = sys::channel_create().unwrap();
        let mut packet = LAUNCHER_CONNECT_APP.to_vec();
        packet.extend_from_slice(b"oscar-notepad");
        sys::channel_write(launch, &packet, &[server]).unwrap();
        let font = sys::dup(
            req(b, "file/NotoSans-Regular.ttf"),
            rights::READ | rights::MAP | rights::TRANSFER,
        )
        .unwrap();
        let mut seed = Builder::default()
            .handle("window", window)
            .handle("file/NotoSans-Regular.ttf", font)
            .value("role", "app")
            .value("phase", action)
            .value("run-id", run);
        if *action != "missing" {
            seed = seed.handle(
                "files",
                root.open_directory_endpoint(
                    &scope,
                    phase == "seed" && *action != "readonly",
                    soon(),
                )
                .unwrap()
                .into_raw(),
            );
        }
        let child =
            bootstrap::spawn(req(b, "self"), "notepad-persistence-app", seed, u64::MAX).unwrap();
        assert_eq!(
            sys::process_wait(child, sys::after_ms(60000)),
            Ok(0),
            "app owner exit"
        );
        sys::close(child).unwrap();
        assert_eq!(
            read(&mut home),
            expected.as_bytes(),
            "saved bytes after app exit"
        );
        assert!(
            home.info("denied.txt", soon()).is_err(),
            "denied file absent"
        );
        assert!(
            home.info(".denied.txt.saving", soon()).is_err(),
            "denied staging file absent"
        );
        println!(
            "persistencecheck: {} child reaped and bytes verified PASS",
            action
        );
    }
    // Close every Files endpoint before closing fsd's lifetime connection.
    drop(home);
    drop(root);
    sys::close(launch).unwrap();
    sys::close(lifetime).unwrap();
    assert_eq!(
        sys::process_wait(windowd, sys::after_ms(10000)),
        Ok(0),
        "window owner exit"
    );
    sys::close(windowd).unwrap();
    sys::close(seat).unwrap();
    sys::channel_write(control, &19u32.to_le_bytes(), &[]).unwrap();
    let mut reply = [0u8; 8];
    assert_eq!(
        sys::channel_read(control, &mut reply, &mut [], sys::after_ms(15000)).unwrap(),
        (8, 0),
        "unmount reply"
    );
    assert_eq!(i64::from_le_bytes(reply), 0, "unmount success");
    sys::close(control).unwrap();
    assert_eq!(
        sys::process_wait(fsd, sys::after_ms(15000)),
        Ok(0),
        "filesystem unmount/flush"
    );
    sys::close(fsd).unwrap();
    println!(
        "persistencecheck: {} exact bytes, app/window owners exit0, filesystem unmounted PASS",
        phase
    );
}
fn main(h: Handle) -> i32 {
    let b = Bootstrap::read(h).unwrap();
    sys::close(h).unwrap();
    if b.value("role") == Some("app") {
        app(&b)
    } else {
        owner(&b)
    };
    0
}
