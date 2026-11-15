//! What the display shows once this process stops. Mode setting is gpud_platform::cedar_bringup's.
use super::*;

/// Clears the screen and says the system stopped. The display goes on showing this after halt, when a desktop left on
/// screen would look alive. Only the letters of its one message, 5x7, one row to a byte, drawn at four times that size.
pub fn show_halted(surface: &Mapping, width: u32, height: u32, pitch: u32) {
    const MESSAGE: &[u8] = b"SYSTEM HALTED";
    const SCALE: u32 = 4;
    let glyph = |letter: u8| -> [u8; 7] {
        match letter {
            b'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
            b'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
            b'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
            b'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
            b'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
            b'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
            b'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
            b'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
            b'D' => [0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110],
            _ => [0; 7],
        }
    };
    surface.fill(0);
    let left = (width - MESSAGE.len() as u32 * 6 * SCALE) / 2;
    let top = (height - 7 * SCALE) / 2;
    for (index, letter) in MESSAGE.iter().enumerate() {
        for (row, bits) in glyph(*letter).into_iter().enumerate() {
            for column in 0..5u32 {
                if bits >> (4 - column) & 1 == 0 {
                    continue;
                }
                for y in 0..SCALE * SCALE {
                    let x = left + (index as u32 * 6 + column) * SCALE + y % SCALE;
                    let line = top + row as u32 * SCALE + y / SCALE;
                    surface.write(line * pitch + x * 4, 0xffff_ffff);
                }
            }
        }
    }
}

