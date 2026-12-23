//! Qué hay en cada bloque: superbloque, diario, mapa de bloques, inodos y datos, por ese orden.

use crate::journal::{self, Checksum};
use crate::{BLOCK_SIZE, Block, Error, read_u32, read_u64, write_u32, write_u64};

const MAGIC: u64 = u64::from_le_bytes(*b"VITRINE\0");
const VERSION: u32 = 1;
const CHECKSUM_AT: usize = 16;

pub const SUPERBLOCK: u32 = 0;
pub const JOURNAL: u32 = 1;
pub const BITMAP: u32 = JOURNAL + 1 + journal::SLOTS as u32;
pub const INODES: u32 = BITMAP + 1;
const BLOCKS_PER_INODE_BLOCK: u32 = 128;

/// El mapa de bloques ocupa uno solo, con un bit por bloque: 128 MiB.
pub const MAX_BLOCKS: u32 = BLOCK_SIZE as u32 * 8;
/// Lo justo para la contabilidad y algo de datos.
pub const MIN_BLOCKS: u32 = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry {
    pub blocks: u32,
}

impl Geometry {
    pub fn new(blocks: u32) -> Result<Geometry, Error> {
        if !(MIN_BLOCKS..=MAX_BLOCKS).contains(&blocks) {
            return Err(Error::BadSize);
        }
        Ok(Geometry { blocks })
    }

    pub fn inode_blocks(self) -> u32 {
        self.blocks.div_ceil(BLOCKS_PER_INODE_BLOCK)
    }

    pub fn data_start(self) -> u32 {
        INODES + self.inode_blocks()
    }

    pub fn is_data(self, block: u32) -> bool {
        (self.data_start()..self.blocks).contains(&block)
    }

    /// Lo que puede pasar por el diario: todo menos el superbloque y el propio diario.
    pub fn is_journaled(self, block: u32) -> bool {
        (BITMAP..self.blocks).contains(&block)
    }

    pub fn to_superblock(self) -> Block {
        let mut block = [0; BLOCK_SIZE];
        write_u64(&mut block, 0, MAGIC);
        write_u32(&mut block, 8, VERSION);
        write_u32(&mut block, 12, self.blocks);
        let checksum = Checksum::of(&block[..CHECKSUM_AT]);
        write_u64(&mut block, CHECKSUM_AT, checksum);
        block
    }

    pub fn from_superblock(block: &Block, device_blocks: u32) -> Result<Geometry, Error> {
        let blocks = read_u32(block, 12);
        let sound = read_u64(block, 0) == MAGIC
            && read_u32(block, 8) == VERSION
            && read_u64(block, CHECKSUM_AT) == Checksum::of(&block[..CHECKSUM_AT])
            && blocks <= device_blocks;
        if !sound {
            return Err(Error::NotFormatted);
        }
        Geometry::new(blocks)
    }
}
