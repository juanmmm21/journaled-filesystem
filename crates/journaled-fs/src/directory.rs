//! Una carpeta es un fichero con entradas de tamaño fijo: un inodo y su nombre.

use core::fmt;

use crate::{BLOCK_SIZE, Error, FileId, Kind, read_u32, write_u32};

/// En bytes.
pub const MAX_NAME: usize = 28;
pub const ENTRY_SIZE: usize = 4 + MAX_NAME;
pub const ENTRIES_PER_BLOCK: usize = BLOCK_SIZE / ENTRY_SIZE;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Name {
    bytes: [u8; MAX_NAME],
    length: usize,
}

impl Name {
    /// Un nombre que se le puede poner a un fichero.
    pub fn new(text: &str) -> Result<Name, Error> {
        let bad = text.is_empty()
            || text.len() > MAX_NAME
            || text == "."
            || text == ".."
            || text
                .chars()
                .any(|letter| letter == '/' || letter.is_control());
        if bad {
            return Err(Error::BadName);
        }
        let mut bytes = [0; MAX_NAME];
        bytes[..text.len()].copy_from_slice(text.as_bytes());
        Ok(Name {
            bytes,
            length: text.len(),
        })
    }

    pub fn as_str(&self) -> &str {
        // Solo se construye desde texto.
        core::str::from_utf8(&self.bytes[..self.length]).unwrap_or_default()
    }
}

impl fmt::Debug for Name {
    fn fmt(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        self.as_str().fmt(formatter)
    }
}

/// Lo que hay en una carpeta.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: Name,
    pub id: FileId,
    pub kind: Kind,
    pub size: u64,
}

/// Lee una entrada. `None` si está libre.
pub fn parse(bytes: &[u8]) -> Result<Option<(Name, u32)>, Error> {
    let inode = read_u32(bytes, 0);
    if inode == 0 {
        return Ok(None);
    }
    let name = &bytes[4..ENTRY_SIZE];
    let length = name.iter().position(|byte| *byte == 0);
    let text = &name[..length.unwrap_or(MAX_NAME)];
    let text = core::str::from_utf8(text).map_err(|_| Error::Corrupted)?;
    let name = Name::new(text).map_err(|_| Error::Corrupted)?;
    Ok(Some((name, inode)))
}

pub fn store(bytes: &mut [u8], name: &Name, inode: u32) {
    write_u32(bytes, 0, inode);
    bytes[4..ENTRY_SIZE].copy_from_slice(&name.bytes);
}
