//! Host-side layout export for native framebuffer input tests.
use oscar_keyboard::{Action, Keyboard};
fn main() {
    let args: Vec<_> = std::env::args().collect();
    let keyboard = Keyboard::new(args[1].parse().unwrap(), args[2].parse().unwrap());
    let strip = keyboard.class().strip(true);
    print!(
        "{{\"height\":{},\"strip\":{},\"keys\":[",
        keyboard.height, strip
    );
    for (i, k) in keyboard.keys.iter().enumerate() {
        if i != 0 {
            print!(",");
        }
        let name = match k.action {
            Action::Character(c) => c.to_string(),
            Action::Modifier(_) => k.label.clone(),
            Action::Enter => "Enter".into(),
            _ => k.label.clone(),
        };
        print!(
            "{{\"name\":{:?},\"rect\":[{},{},{},{}]}}",
            name, k.rect.x, k.rect.y, k.rect.w, k.rect.h
        );
    }
    if strip == 24 {
        print!(
            ",{{\"name\":\"Hide\",\"rect\":[{},{},{},{}]}}",
            keyboard.width * 2 / 3,
            keyboard.height,
            keyboard.width / 3,
            strip
        );
    }
    println!("]}}");
}
