//! Each stream endpoint has one RPC reader and an attenuated access mask.
//! Its siblings share the cursor, pinned file and advisory lock owner.
use super::*;
use alloc::rc::Rc;
use core::cell::Cell;

#[derive(Clone)]
pub(super) enum FileConnection {
    File {
        writable: bool,
    },
    Stream {
        cursor: Rc<Cell<u64>>,
        append: bool,
        access: u32,
    },
}

impl Objects {
    fn attach_stream(
        &mut self,
        fd: i32,
        state: FileConnection,
    ) -> Result<(Vec<u8>, Option<Handle>), i32> {
        if self.count() >= MAX_OBJECTS {
            return Err(code::LIMIT);
        }
        self.files.try_reserve(1).map_err(|_| code::LIMIT)?;
        let key = self.next_key()?;
        let (ours, theirs) = Channel::pair().map_err(|_| code::LIMIT)?;
        let raw = ours.as_handle().as_raw();
        sys::channel_bind(raw, self.notify, 1).map_err(|_| code::FAILED)?;
        let watch = self
            .closures
            .watch(
                ours.as_handle().as_untyped(),
                dross_rt::abi::event::PEER_CLOSED,
                key,
            )
            .map_err(|_| code::LIMIT)?;
        self.files.push((
            Client {
                ch: ours.into_raw(),
                fd,
                mapped: None,
                bit: 1,
                flags: 0,
            },
            state,
            watch,
            key,
        ));
        Ok((Vec::new(), Some(theirs.into_raw())))
    }

    pub(super) fn stream_request(
        &mut self,
        connection: FileConnection,
        fd: i32,
        ordinal: u32,
        request: &[u8],
        mapped: &mut [Mapped],
    ) -> Result<(Vec<u8>, Option<Handle>), i32> {
        use schema::{
            FILE_CLONE_STREAM, FILE_OPEN_STREAM, FILE_READ_STREAM, FILE_SEEK_STREAM,
            FILE_WRITE_STREAM,
        };
        let (cursor, append, access) = match connection {
            FileConnection::File { writable } => {
                if ordinal != FILE_OPEN_STREAM || request.len() != 16 {
                    return Err(code::INVALID);
                }
                let access = u32_at(request, 0)?;
                let append = u32_at(request, 4)?;
                if access == 0 || access & !3 != 0 || append > 1 {
                    return Err(code::INVALID);
                }
                if (access & open_flags::READ != 0 && !self.coordination.readable(fd))
                    || (access & open_flags::WRITE != 0 && !writable)
                {
                    return Err(code::DENIED);
                }
                return self.attach_stream(
                    fd,
                    FileConnection::Stream {
                        cursor: Rc::new(Cell::new(u64_at(request, 8)?)),
                        append: append != 0,
                        access,
                    },
                );
            }
            FileConnection::Stream {
                cursor,
                append,
                access,
            } => (cursor, append, access),
        };
        let position = cursor.get();
        let bytes = match ordinal {
            FILE_CLONE_STREAM if request.len() == 4 => {
                let wanted = u32_at(request, 0)?;
                if wanted == 0 || wanted & !access != 0 {
                    return Err(code::DENIED);
                }
                return self.attach_stream(
                    fd,
                    FileConnection::Stream {
                        cursor,
                        append,
                        access: wanted,
                    },
                );
            }
            FILE_READ_STREAM if request.len() == 4 => {
                if access & open_flags::READ == 0 {
                    return Err(code::DENIED);
                }
                let count = (u32_at(request, 0)? as usize).min(MAX_TRANSFER);
                position.checked_add(count as u64).ok_or(code::INVALID)?;
                let mut bytes = alloc::vec![0; count];
                let n = file_read(fd, position, &mut bytes, mapped).map_err(wire_code)?;
                bytes.truncate(n);
                cursor.set(position + n as u64);
                bytes
            }
            FILE_WRITE_STREAM if request.len() <= MAX_TRANSFER => {
                if access & open_flags::WRITE == 0 {
                    return Err(code::DENIED);
                }
                if request.is_empty() {
                    return Ok((0u64.to_le_bytes().to_vec(), None));
                }
                if !append {
                    position
                        .checked_add(request.len() as u64)
                        .ok_or(code::INVALID)?;
                }
                let mut write = 2u32.to_le_bytes().to_vec();
                write.extend_from_slice(&(if append { u64::MAX } else { position }).to_le_bytes());
                write.extend_from_slice(request);
                let result = file_op(&write, fd, mapped)?;
                cursor.set(u64_at(&result, 0)?);
                u64_at(&result, 8)?.to_le_bytes().to_vec()
            }
            FILE_SEEK_STREAM if request.len() == 12 => {
                let offset = u64_at(request, 4)?;
                let next = match u32_at(request, 0)? {
                    0 => offset,
                    1 => position
                        .checked_add_signed(offset as i64)
                        .ok_or(code::INVALID)?,
                    2 => super::super::file_info(fd)
                        .map_err(wire_code)?
                        .size
                        .checked_add_signed(offset as i64)
                        .ok_or(code::INVALID)?,
                    _ => return Err(code::INVALID),
                };
                cursor.set(next);
                next.to_le_bytes().to_vec()
            }
            _ => return Err(code::INVALID),
        };
        Ok((bytes, None))
    }
}
