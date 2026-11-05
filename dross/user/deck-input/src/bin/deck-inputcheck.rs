//! Exclusive Seat peer for bounded physical-input evidence. No hardware access.
#![no_std]
#![no_main]
extern crate alloc;

use deck_input::witness::{self, BUTTON_NAMES, Change, Witness};
use dross_rt::{Error, Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);

fn main(handle: Handle) -> i32 {
    let bootstrap = match Bootstrap::read(handle) {
        Ok(b) => b,
        Err(e) => {
            println!("inputcheck: bootstrap failed {e:?}");
            return 1;
        }
    };
    let _ = sys::close(handle);
    let Some(seat) = bootstrap.handle("seat") else {
        println!("inputcheck: exclusive seat endpoint required");
        return 1;
    };
    let duration = match bootstrap.value("input-ms") {
        None => 60_000,
        Some(_) => match bootstrap.value_u64("input-ms") {
            Some(ms @ 1..=600_000) => ms,
            _ => {
                println!("inputcheck: input-ms must be1..600000");
                return 1;
            }
        },
    };
    let required = match bootstrap.value("input-required") {
        None => 0,
        Some(_) => match bootstrap.value_u64("input-required") {
            Some(mask) if mask <= witness::ALL_CLASSES as u64 => mask as u32,
            _ => {
                println!("inputcheck: invalid input-required mask");
                return 1;
            }
        },
    };
    let mut state = Witness::default();
    let mut bytes = [0; 128];
    let mut handles = [Handle(0); 64];
    let mut button_logs = 0;
    let mut errors_logged = 0;
    println!(
        "inputcheck: Seat only; duration={duration}ms required={required:#x}; initial states are baselines"
    );
    println!("inputcheck: normalized button order {BUTTON_NAMES:?}; axes LX LY RX RY LT RT");
    let deadline = sys::after_ms(duration);
    if let Some(ready) = bootstrap.handle("ready") {
        if let Err(e) = sys::channel_write(ready, witness::READY, &[]) {
            println!("inputcheck: ready send failed {e:?}");
            return 1;
        }
        let _ = sys::close(ready);
    }
    let mut peer_closed = false;
    let mut transport_failed = false;
    loop {
        let (n, count) = match sys::channel_read(seat, &mut bytes, &mut handles, deadline) {
            Ok(message) => message,
            Err(Error::TimedOut) => break,
            Err(Error::PeerClosed) => {
                peer_closed = true;
                break;
            }
            Err(e) => {
                println!("inputcheck: Seat read failed {e:?}");
                transport_failed = true;
                break;
            }
        };
        for &handle in &handles[..count] {
            let _ = sys::close(handle);
        }
        match state.packet(&bytes[..n], count) {
            Ok(Change::Pointer(p)) => {
                if p.first {
                    println!(
                        "inputcheck: pointer initial x={} y={} down={}",
                        p.x, p.y, p.down
                    );
                }
                if p.first_motion {
                    println!(
                        "inputcheck: pointer first-motion x={} y={} down={}",
                        p.x, p.y, p.down
                    );
                }
                if p.first_down {
                    println!("inputcheck: pointer first-down x={} y={}", p.x, p.y);
                }
                if p.first_up {
                    println!("inputcheck: pointer first-up x={} y={}", p.x, p.y);
                }
            }
            Ok(Change::Gamepad(p)) => {
                if p.first {
                    println!(
                        "inputcheck: gamepad initial buttons={:#010x} axes={:?}",
                        p.buttons, p.axes
                    );
                }
                if (p.pressed | p.released) != 0 && button_logs < 128 {
                    println!(
                        "inputcheck: gamepad buttons={:#010x} pressed={:#010x} released={:#010x} axes={:?}",
                        p.buttons, p.pressed, p.released, p.axes
                    );
                    button_logs += 1;
                }
                for (i, name) in BUTTON_NAMES.iter().enumerate() {
                    if p.first_pressed & (1 << i) != 0 {
                        println!(
                            "inputcheck: gamepad first-down bit={i} name={name} buttons={:#010x}",
                            p.buttons
                        );
                    }
                    if p.first_released & (1 << i) != 0 {
                        println!(
                            "inputcheck: gamepad first-up bit={i} name={name} buttons={:#010x}",
                            p.buttons
                        );
                    }
                }
                for (i, name) in ["left-stick", "right-stick", "left-trigger", "right-trigger"]
                    .iter()
                    .enumerate()
                {
                    if p.first_axis_groups & (1 << i) != 0 {
                        println!(
                            "inputcheck: gamepad first-axis-change group={name} axes={:?}",
                            p.axes
                        );
                    }
                }
            }
            Ok(Change::Other) => {}
            Err(e) => {
                if errors_logged < 4 {
                    println!("inputcheck: packet rejected {e:?}, bytes={n} handles={count}");
                    errors_logged += 1;
                }
            }
        }
        if state.complete(required) {
            break;
        }
        if sys::clock() >= deadline {
            break;
        }
    }
    println!(
        "inputcheck: counts packets={} pointer={} gamepad={} keyboard={} key={} wheel={} malformed={} non_input={} classes={:#x} required={required:#x} complete={} peer_closed={peer_closed}",
        state.packets,
        state.pointer_packets,
        state.gamepad_packets,
        state.keyboard_packets,
        state.key_packets,
        state.wheel_packets,
        state.malformed,
        state.non_input,
        state.classes,
        state.complete(required)
    );
    println!(
        "inputcheck: buttons initial={:#010x} seen-down={:#010x} seen-up={:#010x}; down-counts={:?} up-counts={:?}",
        state.initial_buttons,
        state.buttons_down,
        state.buttons_up,
        state.button_down_counts,
        state.button_up_counts
    );
    println!(
        "inputcheck: axis group-change-counts={:?} minima={:?} maxima={:?}",
        state.axis_group_changes, state.axis_min, state.axis_max
    );
    println!(
        "inputcheck: opcode-counts={:?}; serial/window-IDs={:?} ID-overflow={}",
        state.opcodes,
        &state.ids[..state.id_count],
        state.id_overflow
    );
    let _ = sys::close(seat);
    if transport_failed
        || state.malformed != 0
        || state.non_input != 0
        || required != 0 && !state.complete(required)
    {
        1
    } else {
        0
    }
}
