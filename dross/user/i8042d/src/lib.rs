//! i8042d: the PC's keyboard controller, with the keyboard on its first port and the pointing device on its second,
//! as a writer on the seat. It is the driver for a laptop's built-in keyboard and pointing stick (the Sony VAIO
//! PCG-C1MSX's, `dross/vaio/HARDWARE.md`), where the "controller" is the embedded controller's firmware behaving
//! like an Intel 8042, and for PS/2 keyboards and mice on any PC.
//!
//! # What init gives it
//!
//! ```text
//! ioport i8042-data 0x60 1
//! ioport i8042-command 0x64 1
//! gsi i8042-keyboard 1 1
//! gsi i8042-pointer 12 1
//! service i8042d @i8042-data=data @i8042-command=command @i8042-keyboard=keyboard-irq @i8042-pointer=pointer-irq @seat=seat
//! ```
//!
//! `seat` is an end of the seat channel the window server reads. The two ports are granted one at a time because
//! ports 0x62 and 0x66, between and beside them, are the embedded controller's own and belong to another program.
//! Both interrupts are edges, and each line stays shut from when it fires until this driver has read what the
//! controller held and said so (`IRQ_ACK`).
//!
//! # Before the USB driver
//!
//! A BIOS that makes USB keyboards look like PS/2 ones does it from system management mode, which takes every access
//! to these two ports until an operating system takes the USB controllers from it (HARDWARE.md, quirk 2). Until then
//! what answers here is the BIOS's code: it passes commands on to the real controller, or answers for a keyboard
//! alone, or does not answer as a controller should. So a start that finds less than a keyboard that answers and a
//! pointing device (`controller::Controller::whole`), or no controller, is followed by another, after 1 s and then
//! after twice as long each time, five times; each says why in the log. What the last start finds is kept, and a run
//! that never found a controller waits for its stop rather than exit, so as not to be restarted in a loop. Started
//! before the handoff, this driver therefore depends on two things: that the handoff happens within that half minute
//! if the BIOS's code answers for less than the whole controller, and that the BIOS, when it does pass commands on,
//! leaves the controller and its devices as they were set up when it lets go. Started after the handoff, it depends
//! on neither.
//!
//! # Scan codes: set 1, translated
//!
//! A keyboard speaks scan code set 2, and the controller rewrites that into set 1 on the way unless told not to.
//! This driver leaves the keyboard in set 2 and has the controller translate, and reads set 1 (`keyboard`). That is
//! the arrangement the BIOS sets up and DOS, Windows and Linux all run on by default, so it is the one path an
//! embedded controller's firmware is sure to have had exercised; laptops are known whose firmware misbehaves with
//! translation off, and some produce set 1 themselves with no set 2 behind it to fall back on. It also needs no
//! command to choose a set, which is one fewer thing for such firmware to get wrong. What it costs is nothing a
//! keyboard driver needs: every key has a distinct code in set 1. If the controller will not translate, the keyboard
//! is left off rather than read as the wrong keys.
//!
//! # What a start does
//!
//! A start assumes nothing about what it finds: the BIOS's setup, a run of this driver that was stopped, or one that
//! died between any two bytes (`controller::Controller::start`). It turns both ports off and empties the output
//! buffer; reads the configuration byte, and writes it back with translation on and nothing interrupting; finds
//! whether there is a second port by turning it on and looking for its off bit to clear; sets up the keyboard (stop
//! scanning and drop what is buffered, indicators off, slowest repeat, scan); lets both devices interrupt; and sets up
//! the pointing device (defaults, reset, the wheel knock, resolution, sample rate, report). The controller's own
//! self-test (0xaa) is never asked for, nor its port tests or loopback, and neither device is asked what it is beyond
//! the pointing device's id after the wheel knock: a plain keyboard and a plain mouse are all it takes them for.
//! A keyboard that answers nothing is still listened to. A second port with nothing on it stays on, and a device
//! that announces itself there later (plugged in, or back from a reset of its own) is set up then. The bytes a start
//! reads and throws away, which were on their way before a device was told to stop and drop what it held, are counted
//! in its `ready` line in the log.
//!
//! The first record on the seat is the reset that makes the window server let go of what earlier runs held
//! (`dross_rt::seat`), followed by the keyboard's and pointer's own empty states, before the controller is touched.
//!
//! # What it sends
//!
//! Keys go as boot keyboard reports, as from a USB keyboard: the window server has the layout, the lock states and
//! the key repeat. The keyboard's own repeats change no report and are not sent. No indicator is ever lit, since the
//! seat has no way back to a driver. Movement goes as a mouse's reports, with the wheel when the device has one; a
//! middle button is passed on as a USB mouse's third button is.
//!
//! With the optional private `s3-owner` capability a suspend CHECK requires both devices, including an
//! acknowledgement of scan enable. PARK verifies the drained, ports-off/IRQs-off controller and delivers
//! held-input releases before acknowledging. The driver retains its bindings but does not serve, retry or
//! touch the controller until WAKE or CANCEL restarts it and verifies both devices. There is no global
//! resume guessed from elapsed time, and no controller self-test.
//!
//! # Stopping
//!
//! Asked to stop, it lets go of every key and button on the seat, then leaves the controller with neither interrupt
//! enabled and both ports off, reads that back, and exits. A run that dies instead leaves the lines shut at the
//! interrupt controller (the kernel does that when their owner goes), and the next start copes with the rest.
#![cfg_attr(not(test), no_std)]

pub mod controller;
pub mod keyboard;
#[cfg(test)]
mod model;
pub mod pointer;
