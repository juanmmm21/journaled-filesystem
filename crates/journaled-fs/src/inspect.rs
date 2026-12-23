//! Mira una imagen entera desde fuera, sin montarla: de quién es cada bloque y qué no cuadra. Sirve
//! para revisarla y también para dibujarla.

use std::format;
use std::string::{String, ToString};
use std::vec;
use std::vec::Vec;

use crate::directory::{self, ENTRY_SIZE};
use crate::inode::{self, DIRECT, INODE_SIZE, Inode, MAX_FILE_BLOCKS, ROOT};
use crate::layout::{BITMAP, Geometry, JOURNAL, SUPERBLOCK};
use crate::{BLOCK_SIZE, Block, Error, Kind, read_u32};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockUse {
    Free,
    Superblock,
    Journal,
    Bitmap,
    Inodes,
    /// Datos del fichero que ocupa esa posición en `Report::files`.
    Data(usize),
    /// La lista de bloques de un fichero que no cabe en su inodo.
    Index(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileReport {
    pub path: String,
    pub kind: Kind,
    pub size: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub blocks: Vec<BlockUse>,
    /// La raíz es la primera; cada carpeta va antes que su contenido.
    pub files: Vec<FileReport>,
    /// Lo que no debería pasar nunca en un disco recién montado.
    pub problems: Vec<String>,
}

/// Solo falla si no hay un sistema de ficheros que mirar; lo demás se cuenta en el informe.
pub fn inspect(image: &[u8]) -> Result<Report, Error> {
    let (blocks, _) = image.as_chunks::<BLOCK_SIZE>();
    let first = blocks.first().ok_or(Error::NotFormatted)?;
    let count = u32::try_from(blocks.len()).map_err(|_| Error::BadSize)?;
    let geometry = Geometry::from_superblock(first, count)?;
    let mut uses = vec![BlockUse::Free; geometry.blocks as usize];
    for (block, place) in (0..geometry.data_start()).zip(&mut uses) {
        *place = match block {
            SUPERBLOCK => BlockUse::Superblock,
            JOURNAL..BITMAP => BlockUse::Journal,
            BITMAP => BlockUse::Bitmap,
            _ => BlockUse::Inodes,
        };
    }
    let mut inspector = Inspector {
        blocks,
        geometry,
        seen: vec![false; inode::count(geometry) as usize],
        report: Report {
            blocks: uses,
            ..Report::default()
        },
    };
    inspector.visit(ROOT, "/".to_string());
    inspector.compare_inodes();
    inspector.compare_bitmap();
    Ok(inspector.report)
}

struct Inspector<'a> {
    blocks: &'a [Block],
    geometry: Geometry,
    seen: Vec<bool>,
    report: Report,
}

impl Inspector<'_> {
    fn problem(&mut self, text: String) {
        self.report.problems.push(text);
    }

    fn inode(&self, number: u32) -> Result<Inode, Error> {
        let (block, offset) = inode::place(self.geometry, number)?;
        Inode::parse(&self.blocks[block as usize][offset..offset + INODE_SIZE])
    }

    fn visit(&mut self, number: u32, path: String) {
        let inode = match self.inode(number) {
            Ok(inode) => inode,
            Err(error) => return self.problem(format!("{path}: inode {number}: {error}")),
        };
        let Some(kind) = inode.kind else {
            return self.problem(format!("{path}: inode {number} is free"));
        };
        if std::mem::replace(&mut self.seen[number as usize], true) {
            return self.problem(format!("{path}: inode {number} has two names"));
        }
        let file = self.report.files.len();
        self.report.files.push(FileReport {
            path: path.clone(),
            kind,
            size: inode.size,
        });
        let blocks = self.blocks_of(&inode, file, &path);
        match kind {
            Kind::File => self.check_tail(&inode, &blocks, &path),
            Kind::Directory => self.visit_entries(&blocks, &path),
        }
    }

    /// Los bloques de un fichero, apuntados ya como suyos.
    fn blocks_of(&mut self, inode: &Inode, file: usize, path: &str) -> Vec<Option<u32>> {
        let mut numbers = Vec::from(inode.direct);
        if inode.indirect != 0 && self.claim(inode.indirect, BlockUse::Index(file), path) {
            let table = &self.blocks[inode.indirect as usize];
            numbers.extend((0..MAX_FILE_BLOCKS - DIRECT).map(|index| read_u32(table, 4 * index)));
        }
        // Sin índice, lo de más allá son huecos.
        numbers.resize(MAX_FILE_BLOCKS, 0);
        let mut blocks = Vec::new();
        for (index, number) in numbers.into_iter().enumerate() {
            let inside = index < inode.blocks();
            if number != 0 && !inside {
                self.problem(format!("{path}: has block {number} past its end"));
            }
            let sound = number != 0 && self.claim(number, BlockUse::Data(file), path);
            if inside {
                blocks.push(sound.then_some(number));
            }
        }
        blocks
    }

    fn claim(&mut self, block: u32, usage: BlockUse, path: &str) -> bool {
        if !self.geometry.is_data(block) {
            self.problem(format!("{path}: block {block} is not for data"));
            return false;
        }
        let place = &mut self.report.blocks[block as usize];
        if *place != BlockUse::Free {
            self.problem(format!("{path}: block {block} has two owners"));
            return false;
        }
        *place = usage;
        true
    }

    /// Detrás del final de un fichero solo puede haber ceros.
    fn check_tail(&mut self, inode: &Inode, blocks: &[Option<u32>], path: &str) {
        let tail = inode.size as usize % BLOCK_SIZE;
        if tail != 0
            && let Some(Some(last)) = blocks.last()
            && self.blocks[*last as usize][tail..]
                .iter()
                .any(|byte| *byte != 0)
        {
            self.problem(format!("{path}: something is left past its end"));
        }
    }

    fn visit_entries(&mut self, blocks: &[Option<u32>], path: &str) {
        let mut names = Vec::new();
        for block in blocks {
            let Some(block) = block else {
                self.problem(format!("{path}: a block is missing"));
                continue;
            };
            let (entries, _) = self.blocks[*block as usize].as_chunks::<ENTRY_SIZE>();
            for entry in entries {
                match directory::parse(entry) {
                    Ok(None) => {}
                    Ok(Some((name, _))) if names.contains(&name) => {
                        self.problem(format!("{path}: {name:?} is there twice"));
                    }
                    Ok(Some((name, number))) => {
                        names.push(name);
                        let separator = if path == "/" { "" } else { "/" };
                        self.visit(number, format!("{path}{separator}{}", name.as_str()));
                    }
                    Err(error) => self.problem(format!("{path}: bad entry: {error}")),
                }
            }
        }
    }

    fn compare_inodes(&mut self) {
        for number in 1..inode::count(self.geometry) {
            let used = self.inode(number).is_ok_and(|inode| inode.kind.is_some());
            if used && !self.seen[number as usize] {
                self.problem(format!("inode {number} is not in any directory"));
            }
        }
    }

    fn compare_bitmap(&mut self) {
        let bitmap = &self.blocks[BITMAP as usize];
        for block in 0..self.geometry.blocks {
            let marked = bitmap[block as usize / 8] & 1 << (block % 8) != 0;
            let used = self.report.blocks[block as usize] != BlockUse::Free;
            if marked != used {
                let state = if used { "used" } else { "lost" };
                self.problem(format!("block {block} is {state} but the bitmap disagrees"));
            }
        }
    }
}
