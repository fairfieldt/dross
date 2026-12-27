//! A bounded traversal inside one serialized filesystem request. No directory
//! iterator or partially checked path is exposed to a client between steps.
use super::*;
const MAX_DEPTH: usize = 128;
const MAX_STEPS: usize = 4096;
struct Level {
    path: CString,
    cursor: u64,
}

fn child(level: &mut Level) -> Result<Option<(CString, u32)>, i32> {
    super::super::check(unsafe { lwext4::oscar_dir_open(level.path.as_ptr()) })
        .map_err(wire_code)?;
    let result = (|| {
        loop {
            let entry = unsafe { lwext4::oscar_dir_next() } as *const lwext4::DirEntry;
            if entry.is_null() {
                return Ok(None);
            }
            let entry = unsafe { &*entry };
            let name = &entry.name[..entry.name_length as usize];
            let end = unsafe { lwext4::oscar_dir_tell() };
            if name == b"." || name == b".." || end <= level.cursor {
                continue;
            }
            if name.is_empty() || name.contains(&b'/') || name.contains(&0) {
                return Err(code::FAILED);
            }
            let name = core::str::from_utf8(name).map_err(|_| code::INVALID)?;
            let path = format!(
                "{}/{}",
                level
                    .path
                    .to_str()
                    .map_err(|_| code::INVALID)?
                    .trim_end_matches('/'),
                name
            );
            if path.len() > 4096 {
                return Err(code::LIMIT);
            }
            let path = CString::new(path).map_err(|_| code::INVALID)?;
            let mut info = lwext4::Info::default();
            super::super::check(unsafe { lwext4::oscar_inode_info(entry.inode, &mut info) })
                .map_err(wire_code)?;
            level.cursor = end;
            return Ok(Some((path, info.mode)));
        }
    })();
    let closed = super::super::check(unsafe { lwext4::oscar_dir_close() }).map_err(wire_code);
    result.and_then(|value| closed.map(|_| value))
}
fn remove(
    path: &CString,
    directory: bool,
    readonly: bool,
    mapped: &mut [Mapped],
) -> Result<(), i32> {
    let mut request = 6u32.to_le_bytes().to_vec();
    request.extend_from_slice(&u32::from(directory).to_le_bytes());
    request.extend_from_slice(path.as_bytes());
    mount_op(&request, readonly, mapped).map(|_| ())
}
pub(super) fn remove_tree(
    directory: &Directory,
    request: &[u8],
    deadline: Deadline,
    readonly: bool,
    mapped: &mut [Mapped],
) -> Result<(), i32> {
    if request.is_empty() {
        return Err(code::INVALID);
    }
    let (root, mode) = directory.resolve_leaf(request, true)?;
    let mode = mode.ok_or(code::NOT_FOUND)? & S_IFMT;
    if deadline.has_elapsed() {
        return Err(code::TIMED_OUT);
    }
    if mode == S_IFLNK {
        return remove(&root, false, readonly, mapped);
    }
    if mode != S_IFDIR {
        return Err(code::NOT_DIRECTORY);
    }
    let mut stack = Vec::new();
    stack
        .try_reserve_exact(MAX_DEPTH)
        .map_err(|_| code::LIMIT)?;
    stack.push(Level {
        path: root,
        cursor: 0,
    });
    for _ in 0..MAX_STEPS {
        if deadline.has_elapsed() {
            return Err(code::TIMED_OUT);
        }
        let Some(level) = stack.last_mut() else {
            return Ok(());
        };
        match child(level)? {
            Some((path, _)) if directory.hidden(path.to_str().map_err(|_| code::INVALID)?) => {
                return Err(code::DENIED);
            }
            Some((path, mode)) if mode & S_IFMT == S_IFDIR => {
                if stack.len() == MAX_DEPTH {
                    return Err(code::LIMIT);
                }
                stack.push(Level { path, cursor: 0 });
            }
            Some((path, _)) => remove(&path, false, readonly, mapped)?,
            None => {
                let level = stack.pop().unwrap();
                remove(&level.path, true, readonly, mapped)?;
            }
        }
    }
    if stack.is_empty() {
        Ok(())
    } else {
        Err(code::LIMIT)
    }
}
