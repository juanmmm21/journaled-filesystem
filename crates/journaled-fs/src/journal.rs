//! El diario: una copia de los bloques que va a cambiar una transacción, escrita antes de tocarlos.
//!
//! La cabecera lleva la suma de comprobación de todo, copias incluidas. O cuadra, y la transacción
//! está hecha, o no cuadra, y no ha existido: da igual qué parte llegara al disco y en qué orden.

use crate::layout::{Geometry, JOURNAL};
use crate::{BLOCK_SIZE, Block, BlockDevice, Error, read_u32, read_u64, write_u32, write_u64};

/// Los bloques que caben en una transacción. La que más usa es mover un fichero encima de otro: dos
/// carpetas con sus inodos, un bloque nuevo y su índice, el inodo que desaparece y el mapa.
pub const SLOTS: usize = 12;

const MAGIC: u64 = u64::from_le_bytes(*b"JOURNAL\0");
const COUNT_AT: usize = 8;
const CHECKSUM_AT: usize = 16;
const BLOCKS_AT: usize = 24;

/// Suma de comprobación de 64 bits. Cada paso es reversible, así que un solo cambio, sea cual sea,
/// siempre se nota.
pub struct Checksum(u64);

impl Checksum {
    pub fn new() -> Checksum {
        Checksum(0xcbf2_9ce4_8422_2325)
    }

    /// Lo que no llene la última palabra se completa con ceros.
    pub fn add(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut word = [0; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            let mixed = (self.0 ^ u64::from_le_bytes(word)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
            self.0 = mixed ^ mixed >> 32;
        }
    }

    pub fn finish(self) -> u64 {
        self.0
    }

    pub fn of(bytes: &[u8]) -> u64 {
        let mut checksum = Checksum::new();
        checksum.add(bytes);
        checksum.finish()
    }
}

pub struct Header {
    pub count: usize,
    pub blocks: [u32; SLOTS],
}

impl Header {
    /// La suma empieza por la lista de bloques; quien la calcula añade después las copias.
    fn checksum(&self) -> Checksum {
        let mut checksum = Checksum::new();
        checksum.add(&(self.count as u64).to_le_bytes());
        for block in &self.blocks[..self.count] {
            checksum.add(&block.to_le_bytes());
        }
        checksum
    }

    fn to_block(&self, checksum: u64) -> Block {
        let mut block = [0; BLOCK_SIZE];
        write_u64(&mut block, 0, MAGIC);
        write_u32(&mut block, COUNT_AT, self.count as u32);
        write_u64(&mut block, CHECKSUM_AT, checksum);
        for (index, number) in self.blocks[..self.count].iter().enumerate() {
            write_u32(&mut block, BLOCKS_AT + 4 * index, *number);
        }
        block
    }

    /// La cabecera y la suma que dice tener, si parece una.
    fn parse(block: &Block, geometry: Geometry) -> Option<(Header, u64)> {
        let count = read_u32(block, COUNT_AT) as usize;
        if read_u64(block, 0) != MAGIC || count > SLOTS {
            return None;
        }
        let mut blocks = [0; SLOTS];
        for (index, number) in blocks[..count].iter_mut().enumerate() {
            *number = read_u32(block, BLOCKS_AT + 4 * index);
            if !geometry.is_journaled(*number) {
                return None;
            }
        }
        Some((Header { count, blocks }, read_u64(block, CHECKSUM_AT)))
    }
}

fn slot(index: usize) -> u32 {
    JOURNAL + 1 + index as u32
}

/// Escribe la transacción en el diario. Cuando vuelve, está hecha pase lo que pase.
pub fn write<'a>(
    device: &mut impl BlockDevice,
    changes: impl Iterator<Item = (u32, &'a Block)>,
) -> Result<(), Error> {
    let mut header = Header {
        count: 0,
        blocks: [0; SLOTS],
    };
    let mut contents = Checksum::new();
    for (block, change) in changes {
        // `Cache` no deja que haya más.
        let place = header.blocks.get_mut(header.count).ok_or(Error::NoSpace)?;
        *place = block;
        device.write(slot(header.count), change)?;
        contents.add(change);
        header.count += 1;
    }
    let mut checksum = header.checksum();
    checksum.add(&contents.finish().to_le_bytes());
    device.write(JOURNAL, &header.to_block(checksum.finish()))?;
    device.flush()?;
    Ok(())
}

/// Vuelve a poner en su sitio la última transacción hecha. Devuelve si faltaba algo.
pub fn replay(
    device: &mut impl BlockDevice,
    geometry: Geometry,
    copy: &mut Block,
    current: &mut Block,
) -> Result<bool, Error> {
    device.read(JOURNAL, copy)?;
    let Some((header, expected)) = Header::parse(copy, geometry) else {
        return Ok(false);
    };
    let mut contents = Checksum::new();
    for index in 0..header.count {
        device.read(slot(index), copy)?;
        contents.add(copy);
    }
    let mut checksum = header.checksum();
    checksum.add(&contents.finish().to_le_bytes());
    if checksum.finish() != expected {
        return Ok(false);
    }
    let mut missing = false;
    for (index, block) in header.blocks[..header.count].iter().enumerate() {
        device.read(slot(index), copy)?;
        device.read(*block, current)?;
        if copy != current {
            device.write(*block, copy)?;
            missing = true;
        }
    }
    if missing {
        device.flush()?;
    }
    Ok(missing)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_single_change_is_noticed() {
        let mut bytes = [0x5a; 64];
        let before = Checksum::of(&bytes);
        for index in 0..bytes.len() {
            for bit in 0..8 {
                bytes[index] ^= 1 << bit;
                assert_ne!(Checksum::of(&bytes), before);
                bytes[index] ^= 1 << bit;
            }
        }
    }
}
