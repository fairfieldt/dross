//! Exercise the launcher's exact selected-file grant through the real browser.
use super::*;
use dross_rt::protocol::filesystem::{Directory, FileError, open_flags};

const URL: &str = "file:///selected/source.html";
const PATH: &str = "selected/source.html";
const LEAK: &str = "<!doctype html><script>parent.postMessage('native-file-leak','*')</script>";

fn deadline() -> Deadline { Deadline::from_now(Duration::from_secs(5)) }

fn write(files: &mut Directory, path: &str, bytes: &[u8]) {
    let mut file = files.open(path, open_flags::WRITE | open_flags::CREATE | open_flags::TRUNCATE, deadline()).unwrap();
    file.write_all(0, bytes, deadline()).unwrap();
    file.sync(deadline()).unwrap();
}

fn html(color: u32) -> String {
    // Both forbidden resources really exist. Their scripts would change the
    // parent to red if any filesystem path were used instead of its exact grant.
    format!(r#"<!doctype html><meta charset=utf-8><title>Selected file</title>
<style>html,body{{margin:0;height:100%;background:#081022}}button{{position:absolute;left:40px;width:180px;height:50px;border:0}}#prompt{{top:40px;background:#aa5522}}#protect{{top:120px;background:#4477bb}}iframe{{display:none}}</style>
<script>
let loaded=0, leaked=false, protect=false, protectedClicks=0;
function paint(color){{document.documentElement.style.background=color;document.body.style.background=color}}
addEventListener('message',event=>{{if(event.data==='native-file-leak'){{leaked=true;paint('#dd1133')}}}});
function checked(){{if(++loaded===2)setTimeout(()=>{{if(!leaked)paint('#{color:06x}')}},100)}}
addEventListener('beforeunload',event=>{{if(protect){{event.preventDefault();event.returnValue=''}}}});
</script>
<button id=prompt onclick="if(prompt('Value','ready')==='edited')paint('#146c43')">Prompt</button>
<button id=protect onclick="protect=true;paint(++protectedClicks===1?'#614b94':'#705a83')">Protect</button>
<iframe src=file:///selected/neighbor.html onload=checked()></iframe>
<iframe src=file:///private.html onload=checked()></iframe>"#)
}

fn modal(at: u64, browser: &Process, page: Region, shown: bool) {
    // Count the dialog inside the page, not the desktop or browser chrome.
    // Their asynchronous repaint made a whole-display baseline unreliable.
    let deadline = sys::after_ms(30_000);
    loop {
        let mut count = 0;
        for y in page.top..=page.bottom {
            for x in page.left..=page.right {
                let pixel = unsafe { ((at + OFFSET) as *const u32).add((y as u64 * STRIDE + x as u64) as usize).read_volatile() };
                if pixel & 0x00ff_ffff == oscar_desktop::theme::Theme::FACE { count += 1; }
            }
        }
        if if shown { count >= 20_000 } else { count == 0 } { return; }
        assert!(browser.wait_until(Deadline::IMMEDIATE).is_err(), "browser exited before modal");
        assert!(sys::clock() < deadline, "modal visibility {shown} not reached inside page: {count} pixels");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[allow(clippy::too_many_arguments)]
pub fn run(window: Channel, browser_image: &Memory, grants: &[(&str, Memory)], font: &Memory,
    font_length: usize, epoch: &str, roots_size: usize, network: &mut network::Fixture,
    seat: &Channel, at: u64)
{
    let mut files = dross_host::files(deadline()).unwrap();
    match files.create_directory("selected", deadline()) { Ok(()) | Err(FileError::Exists) => {}, other => panic!("selected directory: {other:?}") }
    write(&mut files, "selected/neighbor.html", LEAK.as_bytes());
    write(&mut files, "private.html", LEAK.as_bytes());
    let colors = [0x315579, 0x42668a, 0x53779b];
    write(&mut files, PATH, html(colors[0]).as_bytes());
    let selected = files.open(PATH, open_flags::READ, deadline()).unwrap();
    let endpoint = selected.duplicate_endpoint().unwrap();
    drop(selected);
    let mut boot = Message::try_from_bytes(format!(
        "program oscar-ladybird\narg {URL}\nwidth 800\nheight 600\nboot-epoch {epoch}\nladybird-ui-font-size {font_length}\nladybird-ca-roots-size {roots_size}\nladybird-open-url {URL}\n"
    ).as_bytes()).unwrap();
    grant(&mut boot, "window", window.into_untyped());
    grant(&mut boot, "ladybird-open-file", endpoint);
    grant(&mut boot, "ladybird-ui-font", font.try_duplicate(READ_ONLY).unwrap().into_untyped());
    grant(&mut boot, "files", files.open_directory_endpoint("", true, deadline()).unwrap());
    grant(&mut boot, "services", network.browser_services());
    grant(&mut boot, "resolver", network.browser_resolver());
    for (name, memory) in grants { grant(&mut boot, name, memory.try_duplicate(READ_ONLY).unwrap().into_untyped()); }
    let browser = launch::spawn(browser_image.as_handle(), "Ladybird local file", boot, Default::default()).unwrap();
    wait_color(at, &browser, colors[0], 200_000);
    for color in colors.into_iter().skip(1) {
        write(&mut files, PATH, html(color).as_bytes());
        key(seat, 21, 1); // HID Ctrl-R; each reload must observe different actual file bytes.
        wait_color(at, &browser, color, 200_000);
    }
    println!("ladybird-browser-vm: selected file, two fresh reloads, neighbor and profile confinement passed");

    let page = wait_color(at, &browser, colors[2], 350_000);
    let button = wait_color(at, &browser, 0xaa5522, 6_000);
    let (x,y) = button.center();
    click(seat, x, y);
    modal(at, &browser, page, true);
    key(seat, 4, 1); // Select the prompt value with Ctrl-A.
    for usage in [8,7,12,23,8,7] { key(seat, usage, 0); } // "edited"
    key(seat, 40, 0);
    wait_color(at, &browser, 0x146c43, 200_000);
    println!("ladybird-browser-vm: native prompt returned edited text to JavaScript");

    let button = wait_color(at, &browser, 0x4477bb, 6_000);
    let (x,y) = button.center();
    click(seat, x, y);
    wait_color(at, &browser, 0x614b94, 200_000);
    key(seat, 61, 4);
    println!("ladybird-browser-vm: waiting for first beforeunload dialog");
    modal(at, &browser, page, true);
    key(seat, 41, 0); // Cancel the original beforeunload preflight.
    modal(at, &browser, page, false);
    wait_color(at, &browser, 0x614b94, 350_000);
    assert!(browser.wait_until(Deadline::IMMEDIATE).is_err());
    // A fresh DOM paint confirms the page resumed after cancellation; an old
    // background frame alone cannot acknowledge the asynchronous preflight.
    click(seat, x, y);
    wait_color(at, &browser, 0x705a83, 350_000);
    key(seat, 61, 4);
    println!("ladybird-browser-vm: waiting for second beforeunload dialog");
    modal(at, &browser, page, true);
    key(seat, 40, 0);
    assert_eq!(browser.wait_until(Deadline::from_now(Duration::from_secs(10))).unwrap(), 0);
    println!("ladybird-browser-vm: beforeunload cancellation and accepted shutdown passed");
}
