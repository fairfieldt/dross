//! A `DROSSRV1` bundle's directory, as `rv64/pack.py` writes it: the magic, a count, then for each module 64 bytes
//! of name and its offset and size, all in the first page. Each module starts on a page boundary after it.
use core::fmt;

/// The most modules a bundle holds.
pub const MAX_MODULES: usize = 48;
const ENTRY: usize = 80;
const NAME: usize = 64;

/// A module: its name, and where its bytes are in the bundle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Module<'a> {
    pub name: &'a str,
    pub offset: usize,
    pub size: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub enum DirectoryError {
    /// Not a `DROSSRV1` bundle, or less than its first page.
    Magic,
    /// More modules than the first page lists.
    Count(u64),
    /// A name that is empty, unterminated or has a character outside letters, digits, `.`, `-` and `_`.
    Name(usize),
    /// A name an earlier module has.
    Duplicate(usize),
    /// A module that is empty, off a page boundary, in the directory's page or past the bundle's end.
    Range(usize),
}

impl fmt::Display for DirectoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DirectoryError::Magic => write!(f, "not a DROSSRV1 module bundle"),
            DirectoryError::Count(count) => write!(f, "{count} modules, more than a bundle's {MAX_MODULES}"),
            DirectoryError::Name(index) => write!(f, "module {index} has an invalid name"),
            DirectoryError::Duplicate(index) => write!(f, "module {index} has an earlier module's name"),
            DirectoryError::Range(index) => write!(f, "module {index} has an invalid range"),
        }
    }
}

/// The checked directory of a bundle.
pub struct Directory<'a> {
    modules: [Module<'a>; MAX_MODULES],
    count: usize,
}

impl<'a> Directory<'a> {
    /// Reads the directory of `bytes`, a whole `DROSSRV1` bundle.
    pub fn parse(bytes: &'a [u8]) -> Result<Self, DirectoryError> {
        if bytes.len() < 4096 || &bytes[..8] != crate::PLAIN {
            return Err(DirectoryError::Magic);
        }
        let word = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        let count = word(8);
        if count > MAX_MODULES as u64 {
            return Err(DirectoryError::Count(count));
        }
        let mut directory = Directory { modules: [Module { name: "", offset: 0, size: 0 }; MAX_MODULES], count: 0 };
        for index in 0..count as usize {
            let at = 16 + index * ENTRY;
            let raw = &bytes[at..at + NAME];
            let name = raw.iter().position(|&b| b == 0).and_then(|end| core::str::from_utf8(&raw[..end]).ok());
            let Some(name) = name.filter(|name| {
                !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
            }) else {
                return Err(DirectoryError::Name(index));
            };
            if directory.iter().any(|module| module.name == name) {
                return Err(DirectoryError::Duplicate(index));
            }
            let range = usize::try_from(word(at + NAME)).ok().zip(usize::try_from(word(at + NAME + 8)).ok());
            let Some((offset, size)) = range.filter(|&(offset, size)| {
                offset >= 4096
                    && offset % 4096 == 0
                    && size != 0
                    && size
                        .checked_next_multiple_of(4096)
                        .and_then(|rounded| offset.checked_add(rounded))
                        .is_some_and(|end| end <= bytes.len())
            }) else {
                return Err(DirectoryError::Range(index));
            };
            directory.modules[index] = Module { name, offset, size };
            directory.count = index + 1;
        }
        Ok(directory)
    }

    pub fn iter(&self) -> impl Iterator<Item = Module<'a>> + '_ {
        self.modules[..self.count].iter().copied()
    }

    pub fn find(&self, name: &str) -> Option<Module<'a>> {
        self.iter().find(|module| module.name == name)
    }
}
