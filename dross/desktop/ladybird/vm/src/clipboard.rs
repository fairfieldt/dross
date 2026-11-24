//! Clipboard API capability rejection and actual native text transport.
use super::*;

pub fn run(seat: &Channel, at: u64, browser: &Process) {
    let button = wait_color(at, browser, 0x734d91, 6_000);
    let (x, y) = button.center();
    // Each large payload gets fresh real activation. Slow emulation must not
    // turn a capacity check into a test of the five-second gesture timeout.
    for color in [0x386953, 0x3a6b55, 0x3c6d57, 0x3e6f59, 0x40715b] {
        click(seat, x, y);
        wait_color(at, browser, color, 200_000);
    }
    let field = wait_color(at, browser, 0x8bb7d3, 6_000);
    let (x, y) = field.center();
    click(seat, x, y);
    key(seat, 25, 1); // Ctrl-V must retrieve text from the actual window server.
    wait_color(at, browser, 0x53974a, 200_000);
    println!("ladybird-browser-vm: ClipboardItem text, MIME/count/size/UTF-8 rejection and native paste preserved exact text");
    // Restore the basic fixture's color before its history/tab checks continue.
    let button = wait_color(at, browser, 0xcc4422, 6_000);
    let (x, y) = button.center();
    click(seat, x, y);
    wait_color(at, browser, 0x22aa55, 200_000);
}
