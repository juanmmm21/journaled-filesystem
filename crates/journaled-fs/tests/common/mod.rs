//! Lo que comparten las pruebas: un modelo de cómo tienen que quedar los ficheros y azar repetible.

// Cada prueba es un programa aparte y no todos lo usan todo.
#![allow(dead_code, clippy::unwrap_used)]

use std::collections::BTreeMap;

use journaled_fs::inspect::inspect;
use journaled_fs::{BLOCK_SIZE, BlockDevice, Error, FileId, FileSystem, Kind, Storage};

/// Todo lo que hay en un disco: `None` son las carpetas.
pub type Tree = BTreeMap<String, Option<Vec<u8>>>;

pub fn formatted(blocks: usize) -> Vec<u8> {
    let mut image = vec![0; blocks * BLOCK_SIZE];
    FileSystem::format(&mut image.as_mut_slice(), &mut Storage::new()).unwrap();
    image
}

pub fn read_all<D: BlockDevice>(
    filesystem: &mut FileSystem<'_, D>,
    id: FileId,
) -> Result<Vec<u8>, Error> {
    let size = filesystem.metadata(id)?.size;
    let mut contents = vec![0; size as usize];
    assert_eq!(filesystem.read(id, 0, &mut contents)?, contents.len());
    Ok(contents)
}

pub fn tree<D: BlockDevice>(filesystem: &mut FileSystem<'_, D>) -> Result<Tree, Error> {
    let mut tree = Tree::new();
    let mut pending = vec![(String::new(), FileId::ROOT)];
    while let Some((path, directory)) = pending.pop() {
        let mut position = 0;
        while let Some((entry, next)) = filesystem.entry(directory, position)? {
            position = next;
            let path = format!("{path}/{}", entry.name.as_str());
            let contents = match entry.kind {
                Kind::File => Some(read_all(filesystem, entry.id)?),
                Kind::Directory => {
                    pending.push((path.clone(), entry.id));
                    None
                }
            };
            tree.insert(path, contents);
        }
    }
    Ok(tree)
}

pub fn assert_sound(image: &[u8], context: &str) {
    let problems = inspect(image).unwrap().problems;
    assert!(problems.is_empty(), "{context}: {problems:#?}");
}

/// xorshift: el mismo azar en cada ejecución.
pub struct Random(pub u64);

impl Random {
    pub fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % limit
    }

    pub fn bytes(&mut self, length: usize) -> Vec<u8> {
        (0..length).map(|_| self.below(256) as u8).collect()
    }

    pub fn choose<'a, T>(&mut self, options: &'a [T]) -> &'a T {
        &options[self.below(options.len())]
    }
}

#[derive(Clone, Debug)]
pub enum Operation {
    Create(String, Kind),
    Write(String, u64, Vec<u8>),
    Resize(String, u64),
    Remove(String),
    Rename(String, String),
}

impl Operation {
    /// Una operación con nombres que se repiten mucho, para que choquen entre sí.
    pub fn random(random: &mut Random) -> Operation {
        let path = |random: &mut Random| {
            let names = ["a", "b", "c", "d"];
            let mut path = String::new();
            for _ in 0..*random.choose(&[1, 1, 1, 2, 2, 3]) {
                path = format!("{path}/{}", random.choose(&names));
            }
            path
        };
        match random.below(10) {
            0 => Operation::Create(path(random), Kind::Directory),
            1 | 2 => Operation::Create(path(random), Kind::File),
            3..=5 => {
                let offset = *random.choose(&[0, 100, 4096, 9_000, 38_000, 60_000]);
                let length = *random.choose(&[1, 500, 4096, 10_000, 50_000]);
                Operation::Write(path(random), offset, random.bytes(length))
            }
            6 => {
                let size = *random.choose(&[0, 50, 4096, 5000, 40_960, 41_000, 70_000]);
                Operation::Resize(path(random), size)
            }
            7 => Operation::Remove(path(random)),
            _ => Operation::Rename(path(random), path(random)),
        }
    }

    pub fn apply<D: BlockDevice>(&self, filesystem: &mut FileSystem<'_, D>) -> Result<(), Error> {
        match self {
            Operation::Create(path, kind) => filesystem.create(path, *kind).map(drop),
            Operation::Write(path, offset, bytes) => {
                let id = filesystem.lookup(path)?;
                filesystem.write(id, *offset, bytes)
            }
            Operation::Resize(path, size) => {
                let id = filesystem.lookup(path)?;
                filesystem.resize(id, *size)
            }
            Operation::Remove(path) => filesystem.remove(path),
            Operation::Rename(from, to) => filesystem.rename(from, to),
        }
    }

    /// Lo mismo, hecho en un mapa en memoria. Solo se llama si el sistema ha dicho que sí.
    pub fn apply_to_model(&self, model: &mut Tree) {
        match self {
            Operation::Create(path, kind) => {
                let contents = (*kind == Kind::File).then(Vec::new);
                assert!(model.insert(path.clone(), contents).is_none());
            }
            Operation::Write(path, offset, bytes) => {
                let contents = model.get_mut(path).unwrap().as_mut().unwrap();
                let start = *offset as usize;
                let end = start + bytes.len();
                contents.resize(contents.len().max(end), 0);
                contents[start..end].copy_from_slice(bytes);
            }
            Operation::Resize(path, size) => {
                let contents = model.get_mut(path).unwrap().as_mut().unwrap();
                contents.resize(*size as usize, 0);
            }
            Operation::Remove(path) => assert!(model.remove(path).is_some()),
            Operation::Rename(from, to) if from == to => assert!(model.contains_key(from)),
            Operation::Rename(from, to) => {
                let inside = format!("{from}/");
                let moved: Vec<String> = model
                    .keys()
                    .filter(|path| *path == from || path.starts_with(&inside))
                    .cloned()
                    .collect();
                assert!(!moved.is_empty());
                for path in moved {
                    let contents = model.remove(&path).unwrap();
                    model.insert(path.replacen(from, to, 1), contents);
                }
            }
        }
    }
}
