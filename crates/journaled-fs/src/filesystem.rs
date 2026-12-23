//! Las operaciones: ficheros, carpetas y rutas.

use crate::cache::Storage;
use crate::directory::{self, ENTRIES_PER_BLOCK, ENTRY_SIZE, Entry, Name};
use crate::inode::{self, DIRECT, INODE_SIZE, Inode, Kind, MAX_FILE_BLOCKS, MAX_FILE_SIZE, ROOT};
use crate::layout::{BITMAP, Geometry, INODES, JOURNAL, SUPERBLOCK};
use crate::{BLOCK_SIZE, Block, BlockDevice, DeviceError, Error, journal, read_u32, write_u32};

/// Un fichero o una carpeta, mientras exista. Si se borra, deja de valer aunque otro ocupe su sitio.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileId {
    inode: u32,
    generation: u32,
}

impl FileId {
    pub const ROOT: FileId = FileId {
        inode: ROOT,
        generation: 0,
    };

    pub fn from_bits(bits: u64) -> FileId {
        FileId {
            inode: bits as u32,
            generation: (bits >> 32) as u32,
        }
    }

    /// Nunca es cero.
    pub fn to_bits(self) -> u64 {
        u64::from(self.generation) << 32 | u64::from(self.inode)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Metadata {
    pub kind: Kind,
    pub size: u64,
}

/// Cómo estaba el disco al montarlo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recovery {
    Clean,
    /// Se fue la luz a mitad de una operación, y se ha terminado con lo que decía el diario.
    Finished,
}

pub struct FileSystem<'a, D> {
    device: D,
    storage: &'a mut Storage,
    geometry: Geometry,
    /// Un fallo del disco al guardar deja sin saber qué ha llegado: no se toca nada más.
    failed: bool,
}

impl<'a, D: BlockDevice> FileSystem<'a, D> {
    /// Deja el disco vacío, con solo la carpeta raíz.
    pub fn format(device: &mut D, storage: &mut Storage) -> Result<(), Error> {
        let geometry = Geometry::new(device.blocks())?;
        let (block, _) = storage.workspace();
        block.fill(0);
        for number in JOURNAL..geometry.data_start() {
            device.write(number, block)?;
        }
        for number in (0..geometry.data_start()).chain(geometry.blocks..crate::MAX_BLOCKS) {
            set_bit(block, number, true);
        }
        device.write(BITMAP, block)?;
        block.fill(0);
        let root = Inode {
            kind: Some(Kind::Directory),
            ..Inode::free(0)
        };
        root.store(&mut block[ROOT as usize * INODE_SIZE..]);
        device.write(INODES, block)?;
        device.flush()?;
        // Lo último: a medio formatear, el disco no está formateado.
        device.write(SUPERBLOCK, &geometry.to_superblock())?;
        device.flush()?;
        Ok(())
    }

    pub fn mount(
        mut device: D,
        storage: &'a mut Storage,
    ) -> Result<(FileSystem<'a, D>, Recovery), Error> {
        if device.blocks() == 0 {
            return Err(Error::NotFormatted);
        }
        let (first, second) = storage.workspace();
        device.read(SUPERBLOCK, first)?;
        let geometry = Geometry::from_superblock(first, device.blocks())?;
        let recovery = if journal::replay(&mut device, geometry, first, second)? {
            Recovery::Finished
        } else {
            Recovery::Clean
        };
        storage.load_bitmap(&mut device)?;
        let filesystem = FileSystem {
            device,
            storage,
            geometry,
            failed: false,
        };
        Ok((filesystem, recovery))
    }

    pub fn device(&self) -> &D {
        &self.device
    }

    /// Lo deja todo en su sitio, sin nada que recuperar al montarlo otra vez. No hace falta para que
    /// esté a salvo.
    pub fn sync(&mut self) -> Result<(), Error> {
        Ok(self.device.flush()?)
    }

    /// Bloques en total y libres.
    pub fn space(&self) -> (u32, u32) {
        let free = self.storage.committed_bitmap().iter();
        let free = free.map(|byte| byte.count_zeros()).sum();
        (self.geometry.blocks, free)
    }

    pub fn lookup(&mut self, path: &str) -> Result<FileId, Error> {
        let number = self.resolve(components(path))?;
        let inode = self.inode(number)?;
        Ok(FileId {
            inode: number,
            generation: inode.generation,
        })
    }

    pub fn metadata(&mut self, id: FileId) -> Result<Metadata, Error> {
        let (inode, kind) = self.open(id)?;
        Ok(Metadata {
            kind,
            size: inode.size,
        })
    }

    /// Lee desde `offset`. Devuelve cuántos bytes; cero es el final.
    pub fn read(&mut self, id: FileId, offset: u64, buffer: &mut [u8]) -> Result<usize, Error> {
        let inode = self.open_file(id)?;
        let left = inode.size.saturating_sub(offset);
        let length = buffer
            .len()
            .min(usize::try_from(left).unwrap_or(usize::MAX));
        let mut done = 0;
        while done < length {
            let (index, start) = split(offset + done as u64);
            let chunk = (BLOCK_SIZE - start).min(length - done);
            let place = &mut buffer[done..done + chunk];
            match self.block_at(&inode, index)? {
                Some(block) => {
                    let contents = self.block(block)?;
                    place.copy_from_slice(&contents[start..start + chunk]);
                }
                None => place.fill(0),
            }
            done += chunk;
        }
        Ok(length)
    }

    /// Escribe todo o nada, por mucho que sea. Más allá del final, el fichero crece.
    pub fn write(&mut self, id: FileId, offset: u64, bytes: &[u8]) -> Result<(), Error> {
        self.write_with(id, offset, bytes.len(), |start, piece| {
            piece.copy_from_slice(&bytes[start..start + piece.len()]);
        })
    }

    /// Como `write`, para datos que no están seguidos en memoria: `fill` recibe la posición de cada
    /// trozo y dónde dejarlo.
    pub fn write_with(
        &mut self,
        id: FileId,
        offset: u64,
        length: usize,
        mut fill: impl FnMut(usize, &mut [u8]),
    ) -> Result<(), Error> {
        self.transaction(|filesystem| {
            let mut inode = filesystem.open_file(id)?;
            let end = offset
                .checked_add(length as u64)
                .filter(|end| *end <= MAX_FILE_SIZE)
                .ok_or(Error::FileTooBig)?;
            let mut done = 0;
            while done < length {
                let (index, start) = split(offset + done as u64);
                let chunk = (BLOCK_SIZE - start).min(length - done);
                filesystem.replace_block(&mut inode, index, |block| {
                    fill(done, &mut block[start..start + chunk]);
                })?;
                done += chunk;
            }
            if length != 0 {
                inode.size = inode.size.max(end);
            }
            filesystem.store_inode(id.inode, &inode)
        })
    }

    /// Lo corta o lo alarga con ceros.
    pub fn resize(&mut self, id: FileId, size: u64) -> Result<(), Error> {
        self.transaction(|filesystem| {
            let mut inode = filesystem.open_file(id)?;
            if size > MAX_FILE_SIZE {
                return Err(Error::FileTooBig);
            }
            if size < inode.size {
                let (index, start) = split(size);
                // Lo que queda detrás del final es siempre cero: si el fichero vuelve a crecer, no
                // reaparece lo que había.
                if start != 0 && filesystem.block_at(&inode, index)?.is_some() {
                    filesystem.replace_block(&mut inode, index, |block| block[start..].fill(0))?;
                }
                filesystem.release_blocks(&mut inode, inode::blocks_for(size))?;
            }
            inode.size = size;
            filesystem.store_inode(id.inode, &inode)
        })
    }

    pub fn create(&mut self, path: &str, kind: Kind) -> Result<FileId, Error> {
        self.transaction(|filesystem| {
            let (directory, name) = filesystem.resolve_parent(path)?;
            if filesystem.find(directory, &name)?.is_some() {
                return Err(Error::AlreadyExists);
            }
            let (number, free) = filesystem.free_inode()?;
            let inode = Inode {
                kind: Some(kind),
                ..free
            };
            filesystem.store_inode(number, &inode)?;
            filesystem.add_entry(directory, &name, number)?;
            Ok(FileId {
                inode: number,
                generation: inode.generation,
            })
        })
    }

    /// Borra un fichero o una carpeta vacía.
    pub fn remove(&mut self, path: &str) -> Result<(), Error> {
        self.transaction(|filesystem| {
            let (directory, name) = filesystem.resolve_parent(path)?;
            let found = filesystem.find(directory, &name)?;
            let (place, number) = found.ok_or(Error::NotFound)?;
            let inode = filesystem.inode(number)?;
            if inode.kind == Some(Kind::Directory) && !filesystem.is_empty(&inode)? {
                return Err(Error::NotEmpty);
            }
            filesystem.clear_entry(place)?;
            filesystem.release_inode(number, inode)
        })
    }

    /// Le cambia el nombre o lo mueve. Si en el destino hay un fichero, lo sustituye de golpe: nunca
    /// hay un momento en el que no esté ni uno ni otro.
    pub fn rename(&mut self, from: &str, to: &str) -> Result<(), Error> {
        self.transaction(|filesystem| {
            let (from_directory, from_name) = filesystem.resolve_parent(from)?;
            let found = filesystem.find(from_directory, &from_name)?;
            let (from_place, number) = found.ok_or(Error::NotFound)?;
            let (to_directory, to_name) = filesystem.resolve_parent(to)?;
            let mut inside = components(to);
            if components(from).all(|name| inside.next() == Some(name)) {
                return match inside.next() {
                    None => Ok(()),
                    Some(_) => Err(Error::InsideItself),
                };
            }
            match filesystem.find(to_directory, &to_name)? {
                Some((to_place, replaced)) => {
                    let inode = filesystem.inode(replaced)?;
                    if inode.kind == Some(Kind::Directory) {
                        return Err(Error::AlreadyExists);
                    }
                    if filesystem.inode(number)?.kind == Some(Kind::Directory) {
                        return Err(Error::NotADirectory);
                    }
                    filesystem.release_inode(replaced, inode)?;
                    filesystem.store_entry(to_place, &to_name, number)?;
                }
                None => filesystem.add_entry(to_directory, &to_name, number)?,
            }
            filesystem.clear_entry(from_place)
        })
    }

    /// Lo que hay en una carpeta a partir de una posición, y la posición desde la que seguir. Se
    /// empieza por cero.
    pub fn entry(
        &mut self,
        directory: FileId,
        position: usize,
    ) -> Result<Option<(Entry, usize)>, Error> {
        let (inode, kind) = self.open(directory)?;
        if kind != Kind::Directory {
            return Err(Error::NotADirectory);
        }
        let Some((next, name, number)) = self.next_entry(&inode, position, |_| true)? else {
            return Ok(None);
        };
        let inode = self.inode(number)?;
        let entry = Entry {
            name,
            id: FileId {
                inode: number,
                generation: inode.generation,
            },
            kind: inode.kind.ok_or(Error::Corrupted)?,
            size: inode.size,
        };
        Ok(Some((entry, next)))
    }

    /// Hace una operación entera o la deja sin hacer.
    fn transaction<T>(
        &mut self,
        action: impl FnOnce(&mut Self) -> Result<T, Error>,
    ) -> Result<T, Error> {
        if self.failed {
            return Err(Error::Device);
        }
        let result = action(self);
        if result.is_err() {
            self.storage.roll_back();
            return result;
        }
        if let Err(error) = self.storage.commit(&mut self.device) {
            self.failed = true;
            return Err(error);
        }
        result
    }

    // Rutas y carpetas.

    fn resolve<'b>(&mut self, path: impl Iterator<Item = &'b str>) -> Result<u32, Error> {
        let mut number = ROOT;
        for name in path {
            let name = Name::new(name)?;
            let found = self.find(number, &name)?;
            number = found.ok_or(Error::NotFound)?.1;
        }
        Ok(number)
    }

    /// La carpeta donde está, o estaría, lo último de la ruta, y su nombre.
    fn resolve_parent(&mut self, path: &str) -> Result<(u32, Name), Error> {
        // La raíz no tiene nombre: ni se crea, ni se mueve, ni se borra.
        let last = components(path).last().ok_or(Error::BadName)?;
        let depth = components(path).count() - 1;
        let directory = self.resolve(components(path).take(depth))?;
        if self.inode(directory)?.kind != Some(Kind::Directory) {
            return Err(Error::NotADirectory);
        }
        Ok((directory, Name::new(last)?))
    }

    /// Busca un nombre en una carpeta. Devuelve dónde está la entrada y a qué inodo lleva.
    fn find(&mut self, directory: u32, name: &Name) -> Result<Option<(Place, u32)>, Error> {
        let inode = self.inode(directory)?;
        if inode.kind != Some(Kind::Directory) {
            return Err(Error::NotADirectory);
        }
        let found = self.next_entry(&inode, 0, |candidate| candidate == name)?;
        let Some((next, _, number)) = found else {
            return Ok(None);
        };
        Ok(Some((self.place_of(&inode, next - 1)?, number)))
    }

    /// La primera entrada desde `position` que cumple algo, con la posición de la siguiente.
    fn next_entry(
        &mut self,
        directory: &Inode,
        position: usize,
        wanted: impl Fn(&Name) -> bool,
    ) -> Result<Option<(usize, Name, u32)>, Error> {
        for index in position..directory.blocks() * ENTRIES_PER_BLOCK {
            let place = self.place_of(directory, index)?;
            let entry = &self.block(place.block)?[place.offset..];
            if let Some((name, number)) = directory::parse(entry)?
                && wanted(&name)
            {
                return Ok(Some((index + 1, name, number)));
            }
        }
        Ok(None)
    }

    fn is_empty(&mut self, directory: &Inode) -> Result<bool, Error> {
        Ok(self.next_entry(directory, 0, |_| true)?.is_none())
    }

    fn place_of(&mut self, directory: &Inode, index: usize) -> Result<Place, Error> {
        let block = self.block_at(directory, index / ENTRIES_PER_BLOCK)?;
        Ok(Place {
            // Una carpeta no tiene huecos.
            block: block.ok_or(Error::Corrupted)?,
            offset: index % ENTRIES_PER_BLOCK * ENTRY_SIZE,
        })
    }

    fn add_entry(&mut self, directory: u32, name: &Name, number: u32) -> Result<(), Error> {
        let mut inode = self.inode(directory)?;
        for index in 0..inode.blocks() * ENTRIES_PER_BLOCK {
            let place = self.place_of(&inode, index)?;
            if read_u32(self.block(place.block)?, place.offset) == 0 {
                return self.store_entry(place, name, number);
            }
        }
        let index = inode.blocks();
        if index == MAX_FILE_BLOCKS {
            return Err(Error::FileTooBig);
        }
        let block = self.allocate()?;
        self.storage.create(block)?;
        self.set_block(&mut inode, index, block)?;
        inode.size += BLOCK_SIZE as u64;
        self.store_inode(directory, &inode)?;
        self.store_entry(Place { block, offset: 0 }, name, number)
    }

    fn store_entry(&mut self, place: Place, name: &Name, number: u32) -> Result<(), Error> {
        let block = self.storage.change(&mut self.device, place.block)?;
        directory::store(&mut block[place.offset..], name, number);
        Ok(())
    }

    fn clear_entry(&mut self, place: Place) -> Result<(), Error> {
        let block = self.storage.change(&mut self.device, place.block)?;
        block[place.offset..place.offset + ENTRY_SIZE].fill(0);
        Ok(())
    }

    // Inodos.

    fn inode(&mut self, number: u32) -> Result<Inode, Error> {
        let (block, offset) = inode::place(self.geometry, number)?;
        Inode::parse(&self.block(block)?[offset..offset + INODE_SIZE])
    }

    fn store_inode(&mut self, number: u32, inode: &Inode) -> Result<(), Error> {
        let (block, offset) = inode::place(self.geometry, number)?;
        let block = self.storage.change(&mut self.device, block)?;
        inode.store(&mut block[offset..offset + INODE_SIZE]);
        Ok(())
    }

    fn open(&mut self, id: FileId) -> Result<(Inode, Kind), Error> {
        // El número puede venir de un programa: si no existe, no es que el disco esté mal.
        if id.inode == 0 || id.inode >= inode::count(self.geometry) {
            return Err(Error::NotFound);
        }
        let inode = self.inode(id.inode)?;
        match inode.kind {
            Some(kind) if inode.generation == id.generation => Ok((inode, kind)),
            _ => Err(Error::NotFound),
        }
    }

    fn open_file(&mut self, id: FileId) -> Result<Inode, Error> {
        match self.open(id)? {
            (inode, Kind::File) => Ok(inode),
            (_, Kind::Directory) => Err(Error::IsADirectory),
        }
    }

    fn free_inode(&mut self) -> Result<(u32, Inode), Error> {
        for number in ROOT..inode::count(self.geometry) {
            let inode = self.inode(number)?;
            if inode.kind.is_none() {
                return Ok((number, Inode::free(inode.generation)));
            }
        }
        Err(Error::NoSpace)
    }

    fn release_inode(&mut self, number: u32, mut inode: Inode) -> Result<(), Error> {
        self.release_blocks(&mut inode, 0)?;
        self.store_inode(number, &Inode::free(inode.generation.wrapping_add(1)))
    }

    // Bloques de un fichero.

    /// El bloque del disco donde está el bloque `index` del fichero, si tiene.
    fn block_at(&mut self, inode: &Inode, index: usize) -> Result<Option<u32>, Error> {
        let block = if index < DIRECT {
            inode.direct[index]
        } else if index >= MAX_FILE_BLOCKS {
            return Err(Error::Corrupted);
        } else if inode.indirect == 0 {
            0
        } else {
            let table = self.data_block(inode.indirect)?;
            read_u32(self.block(table)?, 4 * (index - DIRECT))
        };
        match block {
            0 => Ok(None),
            block => self.data_block(block).map(Some),
        }
    }

    fn set_block(&mut self, inode: &mut Inode, index: usize, block: u32) -> Result<(), Error> {
        if index < DIRECT {
            inode.direct[index] = block;
            return Ok(());
        }
        let table = if inode.indirect == 0 {
            inode.indirect = self.allocate()?;
            self.storage.create(inode.indirect)?
        } else {
            let table = self.data_block(inode.indirect)?;
            self.storage.change(&mut self.device, table)?
        };
        write_u32(table, 4 * (index - DIRECT), block);
        Ok(())
    }

    /// Cambia un bloque de un fichero sin tocar el que hay: escribe otro y lo pone en su lugar.
    fn replace_block(
        &mut self,
        inode: &mut Inode,
        index: usize,
        change: impl FnOnce(&mut Block),
    ) -> Result<(), Error> {
        let old = self.block_at(inode, index)?;
        match old {
            Some(old) => self.storage.copy_to_scratch(&mut self.device, old)?,
            None => self.storage.scratch.fill(0),
        }
        change(&mut self.storage.scratch);
        let new = self.allocate()?;
        self.device.write(new, &self.storage.scratch)?;
        if let Some(old) = old {
            self.release(old)?;
        }
        self.set_block(inode, index, new)
    }

    /// Suelta los bloques del fichero desde `first`.
    fn release_blocks(&mut self, inode: &mut Inode, first: usize) -> Result<(), Error> {
        for index in first..inode.blocks() {
            if let Some(block) = self.block_at(inode, index)? {
                self.release(block)?;
                if index < DIRECT || first > DIRECT {
                    self.set_block(inode, index, 0)?;
                }
            }
        }
        if first <= DIRECT && inode.indirect != 0 {
            let table = self.data_block(inode.indirect)?;
            self.release(table)?;
            inode.indirect = 0;
        }
        Ok(())
    }

    // Bloques del disco.

    fn block(&mut self, block: u32) -> Result<&Block, Error> {
        self.storage.read(&mut self.device, block)
    }

    /// Un número leído del disco, que solo puede ser de la zona de datos.
    fn data_block(&self, block: u32) -> Result<u32, Error> {
        if self.geometry.is_data(block) {
            Ok(block)
        } else {
            Err(Error::Corrupted)
        }
    }

    fn allocate(&mut self) -> Result<u32, Error> {
        let block = self.storage.allocate(&mut self.device)?;
        self.data_block(block)
    }

    fn release(&mut self, block: u32) -> Result<(), Error> {
        let bitmap = self.storage.change(&mut self.device, BITMAP)?;
        if bitmap[block as usize / 8] & 1 << (block % 8) == 0 {
            return Err(Error::Corrupted);
        }
        set_bit(bitmap, block, false);
        // Lo que se sabía de él no vale para quien lo ocupe después.
        self.storage.forget(block);
        Ok(())
    }
}

/// Dónde está una entrada de carpeta.
#[derive(Clone, Copy)]
struct Place {
    block: u32,
    offset: usize,
}

fn components(path: &str) -> impl Iterator<Item = &str> {
    path.split('/').filter(|name| !name.is_empty())
}

/// El bloque del fichero y la posición dentro.
fn split(offset: u64) -> (usize, usize) {
    let size = BLOCK_SIZE as u64;
    ((offset / size) as usize, (offset % size) as usize)
}

fn set_bit(bitmap: &mut Block, block: u32, value: bool) {
    let bit = 1 << (block % 8);
    let byte = &mut bitmap[block as usize / 8];
    if value {
        *byte |= bit;
    } else {
        *byte &= !bit;
    }
}

impl BlockDevice for &mut [u8] {
    fn blocks(&self) -> u32 {
        u32::try_from(self.len() / BLOCK_SIZE).unwrap_or(u32::MAX)
    }

    fn read(&mut self, block: u32, contents: &mut Block) -> Result<(), DeviceError> {
        let start = block as usize * BLOCK_SIZE;
        let source = self.get(start..start + BLOCK_SIZE).ok_or(DeviceError)?;
        contents.copy_from_slice(source);
        Ok(())
    }

    fn write(&mut self, block: u32, contents: &Block) -> Result<(), DeviceError> {
        let start = block as usize * BLOCK_SIZE;
        let place = self.get_mut(start..start + BLOCK_SIZE).ok_or(DeviceError)?;
        place.copy_from_slice(contents);
        Ok(())
    }

    fn flush(&mut self) -> Result<(), DeviceError> {
        Ok(())
    }
}
