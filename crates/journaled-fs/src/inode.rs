//! Un inodo: qué es un fichero, cuánto ocupa y en qué bloques está.

use crate::layout::{Geometry, INODES};
use crate::{BLOCK_SIZE, Error, read_u32, read_u64, write_u32, write_u64};

pub const INODE_SIZE: usize = 64;
pub const INODES_PER_BLOCK: u32 = (BLOCK_SIZE / INODE_SIZE) as u32;
/// Bloques apuntados en el propio inodo; el resto, en un bloque índice.
pub const DIRECT: usize = 10;
pub const POINTERS: usize = BLOCK_SIZE / 4;
pub const MAX_FILE_BLOCKS: usize = DIRECT + POINTERS;
/// Algo más de 4 MiB.
pub const MAX_FILE_SIZE: u64 = (MAX_FILE_BLOCKS * BLOCK_SIZE) as u64;
/// La carpeta de la que cuelga todo. El cero no es ningún inodo.
pub const ROOT: u32 = 1;

const GENERATION_AT: usize = 4;
const SIZE_AT: usize = 8;
const DIRECT_AT: usize = 16;
const INDIRECT_AT: usize = DIRECT_AT + 4 * DIRECT;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Directory,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inode {
    /// `None` si está libre.
    pub kind: Option<Kind>,
    /// Cuántas veces se ha liberado: distingue un fichero de otro que ocupó antes su sitio.
    pub generation: u32,
    pub size: u64,
    /// Cero es que no hay bloque: se lee como ceros.
    pub direct: [u32; DIRECT],
    pub indirect: u32,
}

impl Inode {
    pub fn free(generation: u32) -> Inode {
        Inode {
            kind: None,
            generation,
            size: 0,
            direct: [0; DIRECT],
            indirect: 0,
        }
    }

    pub fn parse(bytes: &[u8]) -> Result<Inode, Error> {
        let kind = match read_u32(bytes, 0) {
            0 => None,
            1 => Some(Kind::File),
            2 => Some(Kind::Directory),
            _ => return Err(Error::Corrupted),
        };
        let mut direct = [0; DIRECT];
        for (index, block) in direct.iter_mut().enumerate() {
            *block = read_u32(bytes, DIRECT_AT + 4 * index);
        }
        let size = read_u64(bytes, SIZE_AT);
        let aligned = size.is_multiple_of(BLOCK_SIZE as u64);
        if size > MAX_FILE_SIZE || kind == Some(Kind::Directory) && !aligned {
            return Err(Error::Corrupted);
        }
        Ok(Inode {
            kind,
            generation: read_u32(bytes, GENERATION_AT),
            size,
            direct,
            indirect: read_u32(bytes, INDIRECT_AT),
        })
    }

    pub fn store(&self, bytes: &mut [u8]) {
        let kind = match self.kind {
            None => 0,
            Some(Kind::File) => 1,
            Some(Kind::Directory) => 2,
        };
        write_u32(bytes, 0, kind);
        write_u32(bytes, GENERATION_AT, self.generation);
        write_u64(bytes, SIZE_AT, self.size);
        for (index, block) in self.direct.iter().enumerate() {
            write_u32(bytes, DIRECT_AT + 4 * index, *block);
        }
        write_u32(bytes, INDIRECT_AT, self.indirect);
    }

    /// Bloques que hacen falta para su tamaño.
    pub fn blocks(&self) -> usize {
        blocks_for(self.size)
    }
}

pub fn blocks_for(size: u64) -> usize {
    size.div_ceil(BLOCK_SIZE as u64) as usize
}

/// El bloque de la tabla donde está un inodo y su posición dentro.
pub fn place(geometry: Geometry, number: u32) -> Result<(u32, usize), Error> {
    if number == 0 || number >= count(geometry) {
        return Err(Error::Corrupted);
    }
    let offset = (number % INODES_PER_BLOCK) as usize * INODE_SIZE;
    Ok((INODES + number / INODES_PER_BLOCK, offset))
}

pub fn count(geometry: Geometry) -> u32 {
    geometry.inode_blocks() * INODES_PER_BLOCK
}
