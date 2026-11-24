//! Native multi-click selection and original WebView context-menu operations.
use super::*;
use dross_rt::protocol::filesystem::FileError;

const PAGE: &str = r#"<!doctype html><meta charset=utf-8><title>Page actions</title>
<style>html,body{margin:0;height:100%;background:#243343}#word{position:absolute;left:40px;top:30px;background:#a83c8a;font:28px monospace;line-height:50px}input,a,img{position:absolute;left:40px;width:200px;height:50px;box-sizing:border-box;border:0}input{top:100px;background:#dcbf73}a{top:170px;background:#927bcc}img{top:240px;width:120px;height:70px}</style>
<script>function paint(c){document.documentElement.style.background=c;document.body.style.background=c}
function pasted(e){paint('#2b343a');if(e.value==='Nativeword')paint('#3979a5');if(e.value==='about:blank')paint('#5b437c');if(e.value.startsWith('data:image/svg+xml,'))paint('#487842')}
addEventListener('dblclick',e=>setTimeout(()=>{if(e.detail===2&&getSelection().toString()==='Nativeword')paint('#235c46')},0));</script>
<span id=word>Nativeword next</span><input aria-label=Paste oninput=pasted(this)><a href=about:blank>Open blank tab</a>
<img alt=Square src="data:image/svg+xml,%3Csvg%20xmlns='http://www.w3.org/2000/svg'%20width='400'%20height='400'%3E%3Crect%20width='400'%20height='400'%20fill='%2319a7a0'/%3E%3C/svg%3E">"#;

fn data_url() -> String {
    let mut url = String::from("data:text/html,");
    for byte in PAGE.as_bytes() {
        use std::fmt::Write;
        write!(&mut url, "%{byte:02X}").unwrap();
    }
    url
}

fn choose(seat: &Channel, at: u64, browser: &Process, x: i32, y: i32, index: usize) {
    let face = oscar_desktop::theme::Theme::FACE;
    let baseline = region(at, face).count;
    // The seat tracks its pointer separately from the secondary-button edge.
    input(seat, Input::Pointer { x, y, down: false });
    input(seat, Input::SecondaryPress { x, y });
    wait_color(at, browser, face, baseline + 10_000);
    key(seat, 74, 0); // Home selects the first enabled native menu action.
    for _ in 0..index { key(seat, 81, 0); }
    key(seat, 40, 0);
    let until = sys::after_ms(10_000);
    while region(at, face).count > baseline + 1_000 {
        assert!(sys::clock() < until, "native context menu did not close");
        assert!(browser.wait_until(Deadline::IMMEDIATE).is_err());
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

fn paste(seat: &Channel, at: u64, browser: &Process, expected: u32) {
    let field = wait_color(at, browser, 0xdcbf73, 6_000);
    let (x, y) = field.center();
    click(seat, x, y);
    key(seat, 4, 1); // Ctrl-A
    key(seat, 25, 1); // Ctrl-V
    wait_color(at, browser, expected, 200_000);
}

#[allow(clippy::too_many_arguments)]
pub fn run(window: Channel, browser_image: &Memory, grants: &[(&str, Memory)], font: &Memory,
    font_length: usize, epoch: &str, roots_size: usize, network: &mut network::Fixture,
    seat: &Channel, at: u64)
{
    let mut files = dross_host::files(Deadline::from_now(Duration::from_secs(5))).unwrap();
    match files.create_directory("interaction-profile", Deadline::from_now(Duration::from_secs(5))) {
        Ok(()) | Err(FileError::Exists) => {}, other => panic!("interaction profile: {other:?}"),
    }
    let mut boot = Message::try_from_bytes(format!(
        "program oscar-ladybird\narg {}\nwidth 800\nheight 600\nboot-epoch {epoch}\nladybird-ui-font-size {font_length}\nladybird-ca-roots-size {roots_size}\n", data_url()
    ).as_bytes()).unwrap();
    grant(&mut boot, "window", window.into_untyped());
    grant(&mut boot, "ladybird-ui-font", font.try_duplicate(READ_ONLY).unwrap().into_untyped());
    grant(&mut boot, "files", files.open_directory_endpoint("interaction-profile", true, Deadline::from_now(Duration::from_secs(5))).unwrap());
    grant(&mut boot, "services", network.browser_services());
    grant(&mut boot, "resolver", network.browser_resolver());
    for (name, memory) in grants { grant(&mut boot, name, memory.try_duplicate(READ_ONLY).unwrap().into_untyped()); }
    let browser = launch::spawn(browser_image.as_handle(), "Ladybird interactions", boot, Default::default()).unwrap();
    let page = wait_color(at, &browser, 0x243343, 200_000);
    let word = wait_color(at, &browser, 0xa83c8a, 8_000);
    let (x, y) = (word.left + 35, (word.top + word.bottom) / 2);
    click(seat, x, y);
    click(seat, x, y);
    wait_color(at, &browser, 0x235c46, 200_000);
    choose(seat, at, &browser, x, y, 0); // Copy selected text.
    paste(seat, at, &browser, 0x3979a5);
    println!("ladybird-browser-vm: native double-click word selection and context copy/paste passed");
    let field = wait_color(at, &browser, 0xdcbf73, 6_000);
    let (field_x, field_y) = field.center();
    key(seat, 4, 1);
    key(seat, 42, 0); // Remove the pasted text and require a new input event.
    wait_color(at, &browser, 0x2b343a, 200_000);
    choose(seat, at, &browser, field_x, field_y, 2); // Actual native menu Paste.
    wait_color(at, &browser, 0x3979a5, 200_000);
    println!("ladybird-browser-vm: native menu Paste consumed focused-menu clipboard intent");

    click(seat, page.right - 30, page.bottom - 30); // Clear the text selection.
    choose(seat, at, &browser, page.right - 30, page.bottom - 30, 0); // Reload.
    wait_color(at, &browser, 0x243343, 200_000);
    let link = wait_color(at, &browser, 0x927bcc, 6_000);
    let (x, y) = link.center();
    choose(seat, at, &browser, x, y, 1); // Open link in a background tab.
    println!("ladybird-browser-vm: selected background link tab action");
    key(seat, 43, 1); // Ctrl-Tab activates it.
    wait_color(at, &browser, 0xffffff, 200_000);
    key(seat, 43, 3); // Ctrl-Shift-Tab returns to the source view.
    wait_color(at, &browser, 0x243343, 200_000);
    choose(seat, at, &browser, x, y, 2); // Copy link.
    paste(seat, at, &browser, 0x5b437c);
    println!("ladybird-browser-vm: native page reload and prepared link navigation/copy passed");

    // SVG's default aspect ratio fits its square into the 120×70 image box:
    // the colored area is 70×70. Opening the document below requires 400×400.
    let bitmap = wait_color(at, &browser, 0x19a7a0, 4_900);
    let (x, y) = bitmap.center();
    choose(seat, at, &browser, x, y, 2); // Copy image address.
    paste(seat, at, &browser, 0x487842);
    choose(seat, at, &browser, x, y, 0); // Open the actual image document.
    wait_color(at, &browser, 0x19a7a0, 140_000);
    key(seat, 80, 4); // Alt-Left returns through original history.
    wait_color(at, &browser, 0xa83c8a, 8_000);
    key(seat, 61, 4);
    assert_eq!(browser.wait_until(Deadline::from_now(Duration::from_secs(10))).unwrap(), 0);
    println!("ladybird-browser-vm: native image context address/navigation and clean close passed");
}
