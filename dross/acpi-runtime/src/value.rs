//! Values AML returns, copied out of the interpreter by the shim's walk: no
//! uACPI object crosses into Rust.
use super::{OK, Result, Status, TYPE_MISMATCH};
use alloc::vec::Vec;
use core::ffi::{CStr, c_char, c_void};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    /// The method returned nothing.
    None,
    Integer(u64),
    /// Without the terminating zero.
    String(Vec<u8>),
    Buffer(Vec<u8>),
    Package(Vec<Value>),
    /// Any other object, by uACPI's type number.
    Other(u32),
}
impl Value {
    pub fn integer(&self) -> Result<u64> {
        match self {
            Value::Integer(value) => Ok(*value),
            _ => Err(TYPE_MISMATCH),
        }
    }
    pub fn package(&self) -> Result<&[Value]> {
        match self {
            Value::Package(items) => Ok(items),
            _ => Err(TYPE_MISMATCH),
        }
    }
    pub fn bytes(&self) -> Result<&[u8]> {
        match self {
            Value::String(bytes) | Value::Buffer(bytes) => Ok(bytes),
            _ => Err(TYPE_MISMATCH),
        }
    }
}

/// An argument to a control method.
#[derive(Clone, Copy, Debug)]
pub enum Arg<'a> {
    Integer(u64),
    Buffer(&'a [u8]),
}

#[repr(C)]
struct RawArg {
    kind: u32,
    integer: u64,
    bytes: *const u8,
    length: usize,
}

unsafe extern "C" {
    fn dross_acpi_evaluate(
        path: *const c_char,
        args: *const RawArg,
        count: usize,
        user: *mut c_void,
    ) -> Status;
}

/// Rebuilds the tree from the walk: each open package waits for its count.
struct Builder {
    open: Vec<(Vec<Value>, usize)>,
    done: Option<Value>,
}
impl Builder {
    fn push(&mut self, value: Value) {
        let mut value = value;
        loop {
            match self.open.last_mut() {
                None => {
                    self.done = Some(value);
                    return;
                }
                Some((items, want)) => {
                    items.push(value);
                    if items.len() < *want {
                        return;
                    }
                    let (items, _) = self.open.pop().unwrap();
                    value = Value::Package(items);
                }
            }
        }
    }
}
fn builder<'a>(user: *mut c_void) -> &'a mut Builder {
    unsafe { &mut *user.cast::<Builder>() }
}
#[unsafe(no_mangle)]
extern "C" fn dross_acpi_value_integer(user: *mut c_void, value: u64) {
    builder(user).push(Value::Integer(value));
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_acpi_value_bytes(user: *mut c_void, kind: u32, bytes: *const u8, length: usize) {
    let mut copy = if length == 0 {
        Vec::new()
    } else {
        unsafe { core::slice::from_raw_parts(bytes, length) }.to_vec()
    };
    // uACPI strings carry their terminating zero (type 2 is a string).
    let value = if kind == 2 {
        while copy.last() == Some(&0) {
            copy.pop();
        }
        Value::String(copy)
    } else {
        Value::Buffer(copy)
    };
    builder(user).push(value);
}
#[unsafe(no_mangle)]
extern "C" fn dross_acpi_value_package(user: *mut c_void, count: usize) {
    let b = builder(user);
    if count == 0 {
        b.push(Value::Package(Vec::new()));
    } else {
        b.open.push((Vec::with_capacity(count), count));
    }
}
#[unsafe(no_mangle)]
extern "C" fn dross_acpi_value_other(user: *mut c_void, kind: u32) {
    builder(user).push(if kind == 0 { Value::None } else { Value::Other(kind) });
}

pub(crate) fn evaluate(path: &CStr, args: &[Arg<'_>]) -> Result<Value> {
    let raw: Vec<RawArg> = args
        .iter()
        .map(|arg| match *arg {
            Arg::Integer(integer) => RawArg {
                kind: 0,
                integer,
                bytes: core::ptr::null(),
                length: 0,
            },
            Arg::Buffer(bytes) => RawArg {
                kind: 1,
                integer: 0,
                bytes: bytes.as_ptr(),
                length: bytes.len(),
            },
        })
        .collect();
    let mut b = Builder {
        open: Vec::new(),
        done: None,
    };
    let status = unsafe {
        dross_acpi_evaluate(
            path.as_ptr(),
            raw.as_ptr(),
            raw.len(),
            (&mut b as *mut Builder).cast(),
        )
    };
    if status != OK {
        return Err(status);
    }
    b.done.ok_or(TYPE_MISMATCH)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_walk_rebuilds_nested_packages_in_order() {
        let mut b = Builder {
            open: Vec::new(),
            done: None,
        };
        let user = (&mut b as *mut Builder).cast();
        dross_acpi_value_package(user, 3);
        dross_acpi_value_integer(user, 1);
        dross_acpi_value_package(user, 2);
        unsafe { dross_acpi_value_bytes(user, 2, b"LION\0".as_ptr(), 5) };
        dross_acpi_value_package(user, 0);
        unsafe { dross_acpi_value_bytes(user, 3, [0x47, 1].as_ptr(), 2) };
        assert_eq!(
            b.done,
            Some(Value::Package(alloc::vec![
                Value::Integer(1),
                Value::Package(alloc::vec![Value::String(b"LION".to_vec()), Value::Package(Vec::new())]),
                Value::Buffer(alloc::vec![0x47, 1]),
            ]))
        );
    }
}
