//! Los bloques que hay en memoria: los últimos leídos y los que la transacción en curso ha
//! cambiado y aún no están en el disco.

use crate::journal::{self, SLOTS};
use crate::layout::BITMAP;
use crate::{BLOCK_SIZE, Block, BlockDevice, Error};

/// Los de una transacción y unos pocos más, para leer mientras tanto.
const ENTRIES: usize = SLOTS + 4;
/// El superbloque, que nunca pasa por aquí. Y así todo empieza a cero, y un núcleo puede tenerlo sin
/// que ocupe en su imagen.
const NO_BLOCK: u32 = 0;

struct Entry {
    block: u32,
    changed: bool,
    last_use: u32,
    contents: Block,
}

/// La memoria que necesita un sistema de ficheros montado. La pone quien lo monta: es demasiado
/// grande para la pila de un núcleo.
pub struct Storage {
    entries: [Entry; ENTRIES],
    uses: u32,
    /// El mapa de bloques de la última transacción hecha. Lo que esta libere sigue ocupado hasta
    /// que termine: si se va la luz antes, aún hará falta.
    committed_bitmap: Block,
    pub(crate) scratch: Block,
}

impl Storage {
    pub const fn new() -> Storage {
        Storage {
            entries: [const {
                Entry {
                    block: NO_BLOCK,
                    changed: false,
                    last_use: 0,
                    contents: [0; BLOCK_SIZE],
                }
            }; ENTRIES],
            uses: 0,
            committed_bitmap: [0; BLOCK_SIZE],
            scratch: [0; BLOCK_SIZE],
        }
    }

    pub(crate) fn clear(&mut self) {
        for entry in &mut self.entries {
            entry.block = NO_BLOCK;
            entry.changed = false;
        }
    }

    /// Dos bloques prestados para trabajar antes de que haya nada montado.
    pub(crate) fn workspace(&mut self) -> (&mut Block, &mut Block) {
        self.clear();
        (&mut self.scratch, &mut self.committed_bitmap)
    }

    pub(crate) fn load_bitmap(&mut self, device: &mut impl BlockDevice) -> Result<(), Error> {
        device.read(BITMAP, &mut self.committed_bitmap)?;
        Ok(())
    }

    pub(crate) fn committed_bitmap(&self) -> &Block {
        &self.committed_bitmap
    }

    pub(crate) fn read(
        &mut self,
        device: &mut impl BlockDevice,
        block: u32,
    ) -> Result<&Block, Error> {
        let index = self.load(device, block)?;
        Ok(&self.entries[index].contents)
    }

    /// Para cambiarlo: pasa a formar parte de la transacción.
    pub(crate) fn change(
        &mut self,
        device: &mut impl BlockDevice,
        block: u32,
    ) -> Result<&mut Block, Error> {
        let index = self.load(device, block)?;
        self.mark_changed(index)
    }

    /// Como `change`, para un bloque recién reservado: empieza a cero, sin leer lo que hubiera.
    pub(crate) fn create(&mut self, block: u32) -> Result<&mut Block, Error> {
        self.forget(block);
        let index = self.make_room()?;
        self.entries[index].block = block;
        self.entries[index].contents.fill(0);
        self.touch(index);
        self.mark_changed(index)
    }

    /// Ese bloque ya no es lo que era: ni se guarda ni se vuelve a usar lo que se sabía de él.
    pub(crate) fn forget(&mut self, block: u32) {
        for entry in &mut self.entries {
            if entry.block == block {
                entry.block = NO_BLOCK;
                entry.changed = false;
            }
        }
    }

    /// Reserva un bloque que esté libre ahora y también en la última transacción hecha.
    pub(crate) fn allocate(&mut self, device: &mut impl BlockDevice) -> Result<u32, Error> {
        let index = self.load(device, BITMAP)?;
        self.mark_changed(index)?;
        let current = &mut self.entries[index].contents;
        let used = self.committed_bitmap.iter().zip(current.iter_mut());
        for (byte, (committed, current)) in used.enumerate() {
            let used = *committed | *current;
            if used != 0xff {
                let bit = used.trailing_ones();
                *current |= 1 << bit;
                return Ok(byte as u32 * 8 + bit);
            }
        }
        Err(Error::NoSpace)
    }

    /// Copia un bloque a `scratch`, para partir de él.
    pub(crate) fn copy_to_scratch(
        &mut self,
        device: &mut impl BlockDevice,
        block: u32,
    ) -> Result<(), Error> {
        let index = self.load(device, block)?;
        self.scratch = self.entries[index].contents;
        Ok(())
    }

    /// Hace la transacción. Al volver con éxito está a salvo.
    pub(crate) fn commit(&mut self, device: &mut impl BlockDevice) -> Result<(), Error> {
        if !self.entries.iter().any(|entry| entry.changed) {
            return Ok(());
        }
        // Pone a salvo dos cosas: los datos nuevos, antes de que nada diga que existen, y lo que la
        // transacción anterior dejó en su sitio, antes de pisar su copia del diario.
        device.flush()?;
        let changes = self.entries.iter().filter(|entry| entry.changed);
        journal::write(device, changes.map(|entry| (entry.block, &entry.contents)))?;
        for entry in &mut self.entries {
            if entry.changed {
                device.write(entry.block, &entry.contents)?;
                entry.changed = false;
                if entry.block == BITMAP {
                    self.committed_bitmap = entry.contents;
                }
            }
        }
        Ok(())
    }

    /// Olvida la transacción a medias.
    pub(crate) fn roll_back(&mut self) {
        for entry in &mut self.entries {
            if entry.changed {
                entry.block = NO_BLOCK;
                entry.changed = false;
            }
        }
    }

    fn load(&mut self, device: &mut impl BlockDevice, block: u32) -> Result<usize, Error> {
        let known = self.entries.iter().position(|entry| entry.block == block);
        let index = match known {
            Some(index) => index,
            None => {
                let index = self.make_room()?;
                // Si la lectura falla, el hueco se queda vacío.
                device.read(block, &mut self.entries[index].contents)?;
                self.entries[index].block = block;
                index
            }
        };
        self.touch(index);
        Ok(index)
    }

    fn touch(&mut self, index: usize) {
        self.uses = self.uses.wrapping_add(1);
        self.entries[index].last_use = self.uses;
    }

    fn mark_changed(&mut self, index: usize) -> Result<&mut Block, Error> {
        if !self.entries[index].changed {
            let changed = self.entries.iter().filter(|entry| entry.changed).count();
            // Ninguna operación llega aquí; si alguna lo hiciera, no se haría.
            if changed == SLOTS {
                return Err(Error::NoSpace);
            }
            self.entries[index].changed = true;
        }
        Ok(&mut self.entries[index].contents)
    }

    /// Vacía el que hace más que no se usa, sin tocar los de la transacción.
    fn make_room(&mut self) -> Result<usize, Error> {
        let uses = self.uses;
        let (index, entry) = self
            .entries
            .iter_mut()
            .enumerate()
            .filter(|(_, entry)| !entry.changed)
            .max_by_key(|(_, entry)| (entry.block == NO_BLOCK, uses.wrapping_sub(entry.last_use)))
            .ok_or(Error::NoSpace)?;
        entry.block = NO_BLOCK;
        Ok(index)
    }
}

impl Default for Storage {
    fn default() -> Storage {
        Storage::new()
    }
}
