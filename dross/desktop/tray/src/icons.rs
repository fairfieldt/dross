//! 16 by 16 pictures for the taskbar, drawn here so that they need no files. A row is a number, the leftmost pixel
//! in the top bit, as the toolkit's `Icon` is.
use crate::model::{Battery, Power, Wired, WifiGlyph};
use crate::volume::Volume;

pub const FACE: u32 = 0xaaaaaa;
const INK: u32 = 0x101010;
/// What's there but empty: a bar with no signal, a battery's missing charge.
const DIM: u32 = 0x6e6e6e;
const LOW: u32 = 0xa02020;

pub type Pixels = [u32; 256];

fn layer(pixels: &mut Pixels, rows: &[u16; 16], color: u32) {
    for (y, row) in rows.iter().enumerate() {
        for x in 0..16 {
            if row & (0x8000 >> x) != 0 {
                pixels[y * 16 + x] = color;
            }
        }
    }
}
fn rect(rows: &mut [u16; 16], x: usize, y: usize, w: usize, h: usize) {
    for row in &mut rows[y..y + h] {
        for at in x..x + w {
            *row |= 0x8000 >> at;
        }
    }
}

/// Four bars, as many dark as there is signal. Off has a stroke through them.
pub fn wifi(glyph: WifiGlyph) -> Pixels {
    let mut pixels = [FACE; 256];
    let lit = match glyph {
        WifiGlyph::Bars(bars) => bars.min(4) as usize,
        WifiGlyph::Idle | WifiGlyph::Off => 0,
    };
    for bar in 0..4 {
        let mut rows = [0; 16];
        let height = 4 + bar * 3;
        rect(&mut rows, 1 + bar * 4, 14 - height, 3, height);
        layer(&mut pixels, &rows, if bar < lit { INK } else { DIM });
    }
    if glyph == WifiGlyph::Off {
        let (mut edge, mut stroke) = ([0; 16], [0; 16]);
        for i in 0..14 {
            rect(&mut edge, i, 14 - i, 3, 1);
            rect(&mut stroke, i + 1, 14 - i, 1, 1);
        }
        layer(&mut pixels, &edge, FACE);
        layer(&mut pixels, &stroke, INK);
    }
    pixels
}

/// A battery on its side, filled as far as it's charged, with a bolt while it charges.
pub fn battery(battery: Battery) -> Pixels {
    let mut pixels = [FACE; 256];
    let mut body = [0; 16];
    rect(&mut body, 1, 4, 13, 1);
    rect(&mut body, 1, 11, 13, 1);
    rect(&mut body, 1, 4, 1, 8);
    rect(&mut body, 13, 4, 1, 8);
    rect(&mut body, 14, 6, 1, 4);
    layer(&mut pixels, &body, INK);
    // Nine columns of charge inside the outline: one for any charge at all, all nine only when full.
    let percent = battery.percent.min(100) as usize;
    let columns = if percent == 0 { 0 } else { (percent * 9 / 100).max(1) };
    let charging = battery.power == Power::Charging;
    if columns > 0 {
        let mut charge = [0; 16];
        rect(&mut charge, 3, 6, columns, 4);
        // Behind the bolt the charge is drawn quieter, so that both can be read.
        layer(&mut pixels, &charge, if charging { DIM } else if percent <= 10 { LOW } else { INK });
    }
    if charging {
        // A slim bolt down the middle, with a pixel of the taskbar's color around it.
        const BOLT: [u16; 16] = [0x0000, 0x0000, 0x0000, 0x0040, 0x00c0, 0x0180, 0x0300, 0x03c0, 0x00c0, 0x0180, 0x0300, 0x0200, 0x0000, 0x0000, 0x0000, 0x0000];
        let mut edge = [0u16; 16];
        for y in 0..16 {
            let wide = BOLT[y] | BOLT[y] << 1 | BOLT[y] >> 1;
            edge[y] |= wide;
            if y > 0 {
                edge[y - 1] |= BOLT[y];
            }
            if y < 15 {
                edge[y + 1] |= BOLT[y];
            }
        }
        layer(&mut pixels, &edge, FACE);
        layer(&mut pixels, &BOLT, INK);
    }
    pixels
}

/// A network socket; dim, with a stroke through it, when nothing's plugged in or the link is down.
pub fn wired(wired: Wired) -> Pixels {
    let mut pixels = [FACE; 256];
    let mut socket = [0; 16];
    rect(&mut socket, 2, 3, 12, 1);
    rect(&mut socket, 2, 3, 1, 8);
    rect(&mut socket, 13, 3, 1, 8);
    rect(&mut socket, 2, 10, 4, 1);
    rect(&mut socket, 10, 10, 4, 1);
    rect(&mut socket, 5, 10, 1, 3);
    rect(&mut socket, 10, 10, 1, 3);
    rect(&mut socket, 5, 12, 6, 1);
    for pin in 0..4 {
        rect(&mut socket, 4 + pin * 2 + usize::from(pin > 1), 5, 1, 3);
    }
    layer(&mut pixels, &socket, if wired.up { INK } else { DIM });
    if !wired.up {
        let (mut edge, mut stroke) = ([0; 16], [0; 16]);
        for i in 0..14 {
            rect(&mut edge, i, 14 - i, 3, 1);
            rect(&mut stroke, i + 1, 14 - i, 1, 1);
        }
        layer(&mut pixels, &edge, FACE);
        layer(&mut pixels, &stroke, INK);
    }
    pixels
}

/// A loudspeaker, with more waves the louder it is, and a stroke through it when it's silent.
pub fn volume(volume: Volume) -> Pixels {
    let mut pixels = [FACE; 256];
    let mut speaker = [0; 16];
    rect(&mut speaker, 1, 6, 3, 4);
    for step in 0..4 {
        rect(&mut speaker, 4 + step, 5 - step, 1, 6 + 2 * step);
    }
    layer(&mut pixels, &speaker, INK);
    let silent = volume.muted || volume.level == 0;
    let waves = if silent { 0 } else { 1 + (volume.level as usize).min(100) * 2 / 67 };
    for wave in 0..3usize {
        let mut arc = [0; 16];
        let (x, half) = (9 + wave * 2, 1 + wave);
        rect(&mut arc, x, 8 - half, 1, 2 * half);
        if wave > 0 {
            rect(&mut arc, x - 1, 8 - half - 1, 1, 1);
            rect(&mut arc, x - 1, 8 + half, 1, 1);
        }
        if wave < waves {
            layer(&mut pixels, &arc, INK);
        } else if !silent {
            layer(&mut pixels, &arc, DIM);
        }
    }
    if silent {
        let (mut edge, mut stroke) = ([0; 16], [0; 16]);
        for i in 0..14 {
            rect(&mut edge, i, 14 - i, 3, 1);
            rect(&mut stroke, i + 1, 14 - i, 1, 1);
        }
        layer(&mut pixels, &edge, FACE);
        layer(&mut pixels, &stroke, INK);
    }
    pixels
}

/// A camera, with a mark that it's live. Only drawn while it's in use.
pub fn camera() -> Pixels {
    let mut pixels = [FACE; 256];
    let mut body = [0; 16];
    rect(&mut body, 1, 5, 10, 1);
    rect(&mut body, 1, 12, 10, 1);
    rect(&mut body, 1, 5, 1, 8);
    rect(&mut body, 10, 5, 1, 8);
    // The lens, and the hood beside it.
    rect(&mut body, 4, 7, 4, 4);
    for step in 0..3 {
        rect(&mut body, 11 + step, 7 - step, 1, 4 + 2 * step);
    }
    layer(&mut pixels, &body, INK);
    let mut lens = [0; 16];
    rect(&mut lens, 5, 8, 2, 2);
    layer(&mut pixels, &lens, FACE);
    let mut live = [0; 16];
    rect(&mut live, 1, 1, 3, 3);
    layer(&mut pixels, &live, LOW);
    pixels
}

/// A microphone, with a mark that it's live. Only drawn while one is in use.
pub fn microphone() -> Pixels {
    let mut pixels = [FACE; 256];
    let mut body = [0; 16];
    rect(&mut body, 6, 2, 4, 7);
    rect(&mut body, 7, 1, 2, 9);
    // The cradle and the stand.
    rect(&mut body, 4, 7, 1, 3);
    rect(&mut body, 11, 7, 1, 3);
    rect(&mut body, 5, 10, 6, 1);
    rect(&mut body, 7, 11, 2, 2);
    rect(&mut body, 5, 13, 6, 1);
    layer(&mut pixels, &body, INK);
    let mut live = [0; 16];
    rect(&mut live, 12, 1, 3, 3);
    layer(&mut pixels, &live, LOW);
    pixels
}

/// Antenna and signal bars. A cross means no service; dots mean a network search.
pub fn cellular(state: crate::model::Cellular) -> Pixels {
    use crate::model::Cellular::*;
    let mut pixels = [FACE; 256];
    let mut tower = [0u16; 16];
    rect(&mut tower, 3, 4, 1, 10);
    rect(&mut tower, 2, 3, 3, 2);
    rect(&mut tower, 1, 2, 1, 1);
    rect(&mut tower, 5, 2, 1, 1);
    layer(&mut pixels, &tower, INK);
    match state {
        Registered(bars) => {
            for i in 0..4 {
                let mut bar = [0; 16];
                rect(&mut bar, 7 + i * 2, 11 - i * 2, 2, 3 + i * 2);
                layer(&mut pixels, &bar, if i < bars.unwrap_or(0) as usize { INK } else { DIM });
            }
        }
        NoService => {
            let mut cross = [0; 16];
            for i in 0..6 {
                rect(&mut cross, 8+i, 7+i, 1, 1);
                rect(&mut cross, 13-i, 7+i, 1, 1);
            }
            layer(&mut pixels, &cross, INK);
        }
        Searching => {
            for x in [7,10,13] { pixels[12*16 + x] = INK; }
        }
    }
    pixels
}
