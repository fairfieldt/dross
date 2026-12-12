//! 32-bit x86 programs (the i386 ABI) on the shared handlers, which take x86-64's numbers and structures. `table`
//! says which shared call serves each of the program's calls and how its arguments become the handler's, `layout`
//! how each structure differs, and `shadow` where the converted ones are while the handler runs; `calls` and
//! `socket` convert the calls that need more than the table, and `signal` lays out the frames handlers run on.
mod calls;
pub mod layout;
pub mod shadow;
pub mod signal;
mod socket;
pub mod table;

use super::{EINVAL, Errno, R, read_user, write_user};
use crate::interrupts::Frame;
use crate::process::Process;
use alloc::{sync::Arc, vec::Vec};
use layout::Layout;
use table::{Arg, Route};

/// Serves the program's call `number`, whose arguments are `registers`.
pub fn syscall(p: &Arc<Process>, f: &mut Frame, number: u64, registers: [u64; 6]) -> R {
    match table::route(number) {
        Some(Route::Direct(operation)) => super::shared(p, f, operation, registers),
        Some(Route::Shared(operation, arguments)) => convert(p, f, operation, &arguments, registers),
        Some(Route::Own(operation)) => calls::serve(p, f, number, operation, registers),
        None => {
            crate::println!("{}: Linux system call {} not supported", p.name, number);
            Err(super::ENOSYS)
        }
    }
}

/// Whether call `number` starts again when a handler with SA_RESTART interrupted it.
pub fn restarts(number: u64, registers: [u64; 6]) -> bool {
    let number = match number {
        socket::SOCKETCALL => socket::call(registers[0]).map(|call| call.0),
        number => Some(number),
    };
    number.and_then(table::route).is_some_and(|route| super::syscall::restartable(route.operation()))
}

/// Calls `operation` with arguments made from the program's as `arguments` say.
fn convert(p: &Arc<Process>, f: &mut Frame, operation: u64, arguments: &[Arg; 6], registers: [u64; 6]) -> R {
    let mut conversion = Conversion::default();
    let mut values = [0; 6];
    for (value, argument) in values.iter_mut().zip(arguments) {
        *value = match *argument {
            Arg::Word(at) => registers[at],
            Arg::Signed(at) => signed(registers[at]),
            Arg::Pair(at) => registers[at] | registers[at + 1] << 32,
            Arg::Id16(at) => id16(registers[at]),
            Arg::Pages(at) => registers[at] << 12,
            Arg::In(at, layout) => conversion.input(p, registers[at], layout)?,
            Arg::Out(at, layout) => conversion.output(registers[at], &zeroes(layout), Narrow::Layout(layout)),
            Arg::OutWith(at, layout, narrow) => conversion.output(registers[at], &zeroes(layout), Narrow::With(narrow)),
            Arg::InOut(at, layout) => conversion.both(p, registers[at], layout)?,
            Arg::Array(at, count, layout) => conversion.array(p, registers[at], registers[count], layout)?,
            Arg::Value(value) => value,
        };
    }
    let result = super::shared(p, f, operation, values);
    conversion.finish(p, result)
}

/// A shared structure before a call fills it in.
fn zeroes(layout: &Layout) -> Vec<u8> {
    alloc::vec![0; layout.shared]
}

/// A 32-bit `int` or `long` as the 64-bit one it is.
fn signed(register: u64) -> u64 {
    register as u32 as i32 as i64 as u64
}

/// A 16-bit user or group ID as a 32-bit one: all ones (none) stays all ones.
fn id16(register: u64) -> u64 {
    match register as u16 {
        u16::MAX => u32::MAX.into(),
        id => id.into(),
    }
}

/// A user or group ID as a 16-bit call gives it: one that doesn't fit is the overflow ID, 65534.
fn low_id(id: u64) -> u16 {
    u16::try_from(id).unwrap_or(65534)
}

/// How what a call wrote becomes the program's form.
enum Narrow {
    Layout(&'static Layout),
    With(fn(&[u8]) -> Result<Vec<u8>, Errno>),
    /// The first this many bytes, which are the same in both.
    Prefix(usize),
}

/// A structure a call may fill in: where the program has it, and where the handler does.
struct Output {
    guest: u64,
    shared: u64,
    length: usize,
    narrow: Narrow,
}

/// The arguments made for one call, and what goes back to the program after it.
#[derive(Default)]
struct Conversion {
    outputs: Vec<Output>,
}

impl Conversion {
    /// A structure the call reads, in the shared form; a null pointer stays null.
    fn input(&mut self, p: &Process, at: u64, layout: &Layout) -> Result<u64, Errno> {
        if at == 0 {
            return Ok(0);
        }
        Ok(shadow::put(&layout.widen(&read_user(p, at, layout.guest as u64)?)))
    }
    /// Room the call may fill in, holding `bytes` to begin with, to go back to `at` as `narrow` says.
    fn output(&mut self, at: u64, bytes: &[u8], narrow: Narrow) -> u64 {
        if at == 0 {
            return 0;
        }
        let shared = shadow::put(bytes);
        self.outputs.push(Output { guest: at, shared, length: bytes.len(), narrow });
        shared
    }
    /// A structure the call reads and may fill in.
    fn both(&mut self, p: &Process, at: u64, layout: &'static Layout) -> Result<u64, Errno> {
        if at == 0 {
            return Ok(0);
        }
        let bytes = layout.widen(&read_user(p, at, layout.guest as u64)?);
        Ok(self.output(at, &bytes, Narrow::Layout(layout)))
    }
    /// `count` structures the call reads, at most 1024 as Linux takes in a vector.
    fn array(&mut self, p: &Process, at: u64, count: u64, layout: &Layout) -> Result<u64, Errno> {
        if count > 1024 {
            return Err(EINVAL);
        }
        if at == 0 || count == 0 {
            return Ok(at);
        }
        let guest = read_user(p, at, count * layout.guest as u64)?;
        let shared: Vec<u8> = guest.chunks_exact(layout.guest).flat_map(|one| layout.widen(one)).collect();
        Ok(shadow::put(&shared))
    }
    /// Gives the program what the call wrote, after it has run: a call that succeeded fails if that doesn't fit the
    /// program's form or can't be written.
    fn finish(self, p: &Process, result: R) -> R {
        let mut given = Ok(());
        for output in self.outputs {
            if !shadow::written(output.shared, output.length) {
                continue;
            }
            let wrote = shadow::get(output.shared, output.length).and_then(|bytes| {
                let narrowed = match output.narrow {
                    Narrow::Layout(layout) => layout.narrow(&bytes)?,
                    Narrow::With(narrow) => narrow(&bytes)?,
                    Narrow::Prefix(length) => bytes[..length].to_vec(),
                };
                write_user(p, output.guest, &narrowed)
            });
            given = given.and(wrote);
        }
        result.and_then(|value| given.map(|()| value))
    }
}

/// The 32-bit words at `at`, each as 64 bits.
fn words(p: &Process, at: u64, count: usize) -> Result<Vec<u64>, Errno> {
    let bytes = read_user(p, at, count as u64 * 4)?;
    Ok(bytes.as_chunks::<4>().0.iter().map(|word| u32::from_le_bytes(*word).into()).collect())
}
