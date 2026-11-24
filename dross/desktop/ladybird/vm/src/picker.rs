//! Browser bridge acceptance using explicit PICK replies and real FSD files.
//! The chooser UI is tested separately; no directory authority crosses PICK.
use super::*;
use dross_rt::protocol::filesystem::{Directory, FileError, open_flags};
use oscar_file_chooser::{OK, OPEN, Reply, Request, SAVE};

const UPLOAD: &str = "Native picker: café 🐦\nRead through a File capability.\n";
const UPLOAD_PATH: &str = "picker-fixture/upload.txt";
const SAVE_PATH: &str = "picker-fixture/saved.bin";
const PROFILE: &str = "picker-profile";

fn deadline() -> Deadline {
    Deadline::from_now(Duration::from_secs(5))
}

fn directory(files: &mut Directory, name: &str) {
    match files.create_directory(name, deadline()) {
        Ok(()) | Err(FileError::Exists) => {}
        result => panic!("picker fixture directory: {result:?}"),
    }
}

fn page(download: &str) -> String {
    format!(
        r#"<!doctype html><meta charset=utf-8><title>File capabilities</title>
<style>html,body{{margin:0;height:100%;background:#103d54}}button,a{{position:absolute;left:40px;width:180px;height:50px;border:0;box-sizing:border-box}}button{{top:40px;background:#9a7c22}}a{{top:120px;background:#7444aa}}input{{display:none}}</style>
<script>
function paint(c){{document.documentElement.style.background=c;document.body.style.background=c}}
async function selected(input){{try{{let f=input.files[0];paint(f&&f.name==='upload.txt'&&f.size==={}&&await f.text()==={:?}?'#1f754b':'#dd1133')}}catch(e){{paint('#dd1133')}}}}
</script>
<button onclick="document.getElementById('file').click()">Open file</button>
<input id=file type=file accept=.txt onchange=selected(this)>
<a href="{download}" download="ladybird-download.bin">Save file</a>"#,
        UPLOAD.len(),
        UPLOAD
    )
}

fn data_url(html: &str) -> String {
    let mut url = String::from("data:text/html,");
    for byte in html.as_bytes() {
        use std::fmt::Write;
        write!(&mut url, "%{byte:02X}").unwrap();
    }
    url
}

fn serve(channel: Channel, mut files: Directory) -> Result<(), dross_rt::Error> {
    let mut previous = None;
    for operation in [OPEN, SAVE] {
        let mut message = match channel.receive(Deadline::from_now(Duration::from_secs(60))) {
            Ok(message) => message,
            Err(error) => {
                println!("ladybird-browser-vm: PICK operation {operation} receive failed: {error:?}");
                return Err(error);
            }
        };
        assert_eq!(
            message.handle_count(),
            1,
            "PICK requires one modal window capability"
        );
        let request = Request::decode(message.bytes()).expect("valid browser PICK request");
        println!("ladybird-browser-vm: PICK operation {} request {}", request.op, request.id);
        assert_eq!(request.op, operation);
        assert_ne!(request.id, 0);
        assert_ne!(Some(request.id), previous);
        previous = Some(request.id);
        if operation == OPEN {
            assert_eq!(request.extensions, ["txt"]);
            assert!(request.name.is_empty());
        } else {
            assert!(request.extensions.is_empty());
            assert_eq!(request.name, "ladybird-download.bin");
        }
        // A real chooser closes its modal after selection. This fixture takes
        // and closes that exact connection before returning the selected file.
        drop(message.take_handle(0).unwrap());
        let (path, name, flags) = if operation == OPEN {
            (UPLOAD_PATH, "upload.txt", open_flags::READ)
        } else {
            (
                SAVE_PATH,
                "saved.bin",
                open_flags::READ | open_flags::WRITE | open_flags::CREATE | open_flags::TRUNCATE,
            )
        };
        let mut file = files.open(path, flags, deadline()).unwrap();
        if operation == OPEN {
            assert!(
                file.write(0, b"forbidden", deadline()).is_err(),
                "upload must be read-only"
            );
        } else {
            assert_eq!(file.info(deadline()).unwrap().size, 0);
        }
        let endpoint = file.duplicate_endpoint().unwrap();
        drop(file); // The browser owns the only RPC reader for this endpoint.
        let mut reply = Message::try_from_bytes(
            &Reply {
                id: request.id,
                status: OK,
                name: name.into(),
            }
            .encode(),
        )
        .unwrap();
        reply.try_push_handle(endpoint).unwrap();
        channel.try_send(reply).map_err(|failure| failure.error)?;
        println!("ladybird-browser-vm: PICK operation {operation} replied with {name}");
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn run(
    window: Channel,
    browser_image: &Memory,
    grants: &[(&str, Memory)],
    font: &Memory,
    font_length: usize,
    epoch: &str,
    roots_size: usize,
    network: &mut network::Fixture,
    seat: &Channel,
    at: u64,
) {
    let mut files = dross_host::files(deadline()).unwrap();
    directory(&mut files, "picker-fixture");
    directory(&mut files, PROFILE);
    let mut upload = files
        .open(
            UPLOAD_PATH,
            open_flags::WRITE | open_flags::CREATE | open_flags::TRUNCATE,
            deadline(),
        )
        .unwrap();
    upload.write_all(0, UPLOAD.as_bytes(), deadline()).unwrap();
    upload.sync(deadline()).unwrap();
    drop(upload);
    let (picker, server) = Channel::pair().unwrap();
    let service_files = dross_host::files(deadline()).unwrap();
    let service = std::thread::spawn(move || serve(server, service_files));
    let url = data_url(&page(&network.download_url(true)));
    let mut boot = Message::try_from_bytes(format!(
        "program oscar-ladybird\narg {url}\nwidth 800\nheight 600\nboot-epoch {epoch}\nladybird-ui-font-size {font_length}\nladybird-ca-roots-size {roots_size}\n"
    ).as_bytes()).unwrap();
    grant(&mut boot, "window", window.into_untyped());
    grant(&mut boot, "picker", picker.into_untyped());
    grant(
        &mut boot,
        "ladybird-ui-font",
        font.try_duplicate(READ_ONLY).unwrap().into_untyped(),
    );
    // The browser profile is a sibling of the fixture's chosen files. The
    // browser cannot reach those files through its profile directory grant.
    grant(
        &mut boot,
        "files",
        files
            .open_directory_endpoint(PROFILE, true, deadline())
            .unwrap(),
    );
    grant(&mut boot, "services", network.browser_services());
    grant(&mut boot, "resolver", network.browser_resolver());
    for (name, memory) in grants {
        grant(
            &mut boot,
            name,
            memory.try_duplicate(READ_ONLY).unwrap().into_untyped(),
        );
    }
    let browser = launch::spawn(
        browser_image.as_handle(),
        "Ladybird picker",
        boot,
        Default::default(),
    )
    .unwrap();
    wait_color(at, &browser, 0x103d54, 200_000);
    let button = wait_color(at, &browser, 0x9a7c22, 6_000);
    let (x, y) = button.center();
    click(seat, x, y);
    wait_color(at, &browser, 0x1f754b, 200_000);
    println!("ladybird-browser-vm: PICK upload name, size and Unicode bytes reached JavaScript");
    let button = wait_color(at, &browser, 0x7444aa, 6_000);
    let (x, y) = button.center();
    click(seat, x, y);
    let until = sys::after_ms(30_000);
    loop {
        assert!(
            browser.wait_until(Deadline::IMMEDIATE).is_err(),
            "browser exited during download"
        );
        assert!(sys::clock() < until, "picked download did not finish");
        let complete = files
            .info(SAVE_PATH, deadline())
            .is_ok_and(|info| info.size == network::DOWNLOAD_SIZE as u64);
        let staging_empty = files
            .open_directory(&format!("{PROFILE}/.ladybird-downloads"), false, deadline())
            .and_then(|mut dir| dir.list(0, deadline()))
            .is_ok_and(|(entries, _)| entries.is_empty());
        if complete && staging_empty {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    service.join().unwrap().unwrap();
    let saved = files
        .open(SAVE_PATH, open_flags::READ, deadline())
        .unwrap()
        .read_to_end(network::DOWNLOAD_SIZE, deadline())
        .unwrap();
    assert_eq!(saved.len(), network::DOWNLOAD_SIZE);
    for (index, byte) in saved.iter().enumerate() {
        assert_eq!(*byte, (index % 251) as u8, "download byte {index}");
    }
    network.verify_downloads(true);
    let original = files
        .open(UPLOAD_PATH, open_flags::READ, deadline())
        .unwrap()
        .read_to_end(UPLOAD.len(), deadline())
        .unwrap();
    assert_eq!(original, UPLOAD.as_bytes());
    key(seat, 61, 4);
    assert_eq!(
        browser
            .wait_until(Deadline::from_now(Duration::from_secs(10)))
            .unwrap(),
        0
    );
    println!(
        "ladybird-browser-vm: PICK save, original FileDownloader, exact 256 KiB HTTPS bytes and private staging cleanup passed"
    );
}
