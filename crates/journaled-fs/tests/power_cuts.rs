//! La promesa del diario: se vaya cuando se vaya la luz, cada operación ha ocurrido entera o no ha
//! ocurrido, y lo que ya se dio por hecho sigue ahí.
//!
//! El disco de estas pruebas apunta todo lo que se le pide. Luego se corta la corriente en cada
//! punto, y de lo que aún no se había vaciado sobrevive cualquier parte, sector a sector.

// La excepción de clippy.toml para los tests no llega a las funciones auxiliares.
#![allow(clippy::unwrap_used)]

use std::cell::Cell;
use std::rc::Rc;

use common::{Operation, Random, Tree, assert_sound, formatted, tree};
use journaled_fs::{
    BLOCK_SIZE, Block, BlockDevice, DeviceError, Error, FileSystem, Kind, Recovery, Storage,
};

mod common;

const BLOCKS: usize = 128;
const SECTOR: usize = 512;

#[derive(Clone)]
enum Event {
    Write(u32, Box<Block>),
    Flush,
}

struct Recorder {
    image: Vec<u8>,
    events: Vec<Event>,
    /// Peticiones que atiende antes de empezar a fallar.
    left: Rc<Cell<usize>>,
}

impl Recorder {
    fn new(image: Vec<u8>) -> Recorder {
        Recorder {
            image,
            events: Vec::new(),
            left: Rc::new(Cell::new(usize::MAX)),
        }
    }

    fn spend(&mut self) -> Result<(), DeviceError> {
        self.left
            .set(self.left.get().checked_sub(1).ok_or(DeviceError)?);
        Ok(())
    }
}

impl BlockDevice for &mut Recorder {
    fn blocks(&self) -> u32 {
        self.image.as_slice().len() as u32 / BLOCK_SIZE as u32
    }

    fn read(&mut self, block: u32, contents: &mut Block) -> Result<(), DeviceError> {
        self.image.as_mut_slice().read(block, contents)
    }

    fn write(&mut self, block: u32, contents: &Block) -> Result<(), DeviceError> {
        self.spend()?;
        self.events.push(Event::Write(block, Box::new(*contents)));
        self.image.as_mut_slice().write(block, contents)
    }

    fn flush(&mut self) -> Result<(), DeviceError> {
        self.spend()?;
        self.events.push(Event::Flush);
        Ok(())
    }
}

/// Qué parte de lo que no se había vaciado llega al disco.
#[derive(Clone, Copy, Debug)]
enum Survivors {
    None,
    All,
    /// Solo la última escritura, como si el disco las hiciera al revés.
    Last,
    Random(u64),
}

/// Lo que queda en el disco si se corta la corriente detrás de los primeros `events`.
fn cut(start: &[u8], events: &[Event], survivors: Survivors) -> Vec<u8> {
    let mut image = start.to_vec();
    let flushed = events
        .iter()
        .rposition(|event| matches!(event, Event::Flush))
        .unwrap_or(0);
    let mut random = Random(match survivors {
        Survivors::Random(seed) => seed,
        _ => 1,
    });
    for (index, event) in events.iter().enumerate() {
        let Event::Write(block, contents) = event else {
            continue;
        };
        for (sector, bytes) in contents.chunks(SECTOR).enumerate() {
            let survives = index < flushed
                || match survivors {
                    Survivors::None => false,
                    Survivors::All => true,
                    Survivors::Last => index + 1 == events.len(),
                    Survivors::Random(_) => random.below(2) == 0,
                };
            if survives {
                let at = *block as usize * BLOCK_SIZE + sector * SECTOR;
                image[at..at + SECTOR].copy_from_slice(bytes);
            }
        }
    }
    image
}

/// Monta lo que ha quedado y devuelve qué hay. Montarlo dos veces tiene que dar lo mismo.
fn recover(mut image: Vec<u8>, context: &str) -> (Tree, Recovery) {
    let mut storage = Storage::new();
    let (mut filesystem, recovery) = FileSystem::mount(image.as_mut_slice(), &mut storage)
        .unwrap_or_else(|error| panic!("{context}: {error}"));
    let found = tree(&mut filesystem).unwrap();
    assert_sound(&image, context);
    let (_, again) = FileSystem::mount(image.as_mut_slice(), &mut storage).unwrap();
    assert_eq!(again, Recovery::Clean, "{context}");
    (found, recovery)
}

#[test]
fn every_operation_happens_whole_or_not_at_all() {
    let mut cuts = 0;
    let mut finished = 0;
    for seed in 1..=6 {
        let mut random = Random(seed * 1000);
        let start = formatted(BLOCKS);
        let mut disk = Recorder::new(start.clone());
        let mut storage = Storage::new();
        // Cómo estaba todo tras cada operación, y cuántas peticiones llevaba el disco.
        let mut history = vec![(0, Tree::new(), None)];
        let (mut filesystem, _) = FileSystem::mount(&mut disk, &mut storage).unwrap();
        let mut model = Tree::new();
        while history.len() < 40 {
            let operation = Operation::random(&mut random);
            if operation.apply(&mut filesystem).is_ok() {
                operation.apply_to_model(&mut model);
                let events = filesystem.device().events.len();
                history.push((events, model.clone(), Some(operation)));
            }
        }
        let events = disk.events;
        for pair in history.windows(2) {
            let (before_events, before, _) = &pair[0];
            let (after_events, after, operation) = &pair[1];
            for at in *before_events..=*after_events {
                let mut ways = vec![Survivors::None, Survivors::All, Survivors::Last];
                ways.extend((1..=6).map(|way| Survivors::Random(at as u64 * 100 + way)));
                for way in ways {
                    let context = format!("semilla {seed}, corte {at}, {way:?}, {operation:?}");
                    let image = cut(&start, &events[..at], way);
                    let (found, recovery) = recover(image, &context);
                    if at == *after_events {
                        assert!(found == *after, "{context}: se ha perdido algo ya hecho");
                    } else {
                        let sound = found == *before || found == *after;
                        assert!(sound, "{context}: ha quedado a medias");
                    }
                    cuts += 1;
                    finished += usize::from(recovery == Recovery::Finished);
                }
            }
        }
    }
    println!("{cuts} cortes, {finished} terminados con el diario");
    assert!(cuts > 5_000 && finished > 500, "{cuts} {finished}");
}

#[test]
fn a_cut_while_recovering_can_be_recovered_too() {
    let start = formatted(BLOCKS);
    let mut disk = Recorder::new(start.clone());
    let mut storage = Storage::new();
    let (mut filesystem, _) = FileSystem::mount(&mut disk, &mut storage).unwrap();
    let id = filesystem.create("/file", Kind::File).unwrap();
    filesystem.write(id, 0, &[7; 50_000]).unwrap();
    let expected = tree(&mut filesystem).unwrap();
    // Con el diario escrito y nada en su sitio.
    let last_flush = disk
        .events
        .iter()
        .rposition(|event| matches!(event, Event::Flush))
        .unwrap();
    let broken = cut(&start, &disk.events[..=last_flush], Survivors::All);
    let mut disk = Recorder::new(broken.clone());
    let (_, recovery) = FileSystem::mount(&mut disk, &mut storage).unwrap();
    assert_eq!(recovery, Recovery::Finished);
    assert!(disk.events.len() > 3);
    for at in 0..=disk.events.len() {
        for way in 1..=10 {
            let image = cut(&broken, &disk.events[..at], Survivors::Random(way));
            assert!(recover(image, &format!("corte {at}")).0 == expected);
        }
    }
}

#[test]
fn a_disk_that_fails_while_saving_is_not_written_again() {
    let start = formatted(BLOCKS);
    let (mut harmless, mut stopped, mut commits) = (0, 0, 0);
    for left in 0..40 {
        let mut disk = Recorder::new(start.clone());
        let mut storage = Storage::new();
        let healthy = Rc::clone(&disk.left);
        healthy.set(left);
        let (mut filesystem, _) = FileSystem::mount(&mut disk, &mut storage).unwrap();
        let result = filesystem.create("/file", Kind::File).and_then(|id| {
            filesystem.write(id, 0, &[1; 20_000])?;
            filesystem.rename("/file", "/other")
        });
        let Err(error) = result else {
            commits += 1;
            continue;
        };
        assert_eq!(error, Error::Device);
        // El disco vuelve a ir bien. Si falló al apartar los datos nuevos, no ha pasado nada y se
        // sigue; si falló al guardar, no se sabe qué hay y no se toca más.
        healthy.set(usize::MAX);
        let next = filesystem.create("/next", Kind::File);
        match next {
            Ok(_) => harmless += 1,
            Err(error) => {
                assert_eq!(error, Error::Device);
                stopped += 1;
            }
        }
        let (mut found, _) = recover(disk.image, &format!("{left} peticiones"));
        assert_eq!(found.remove("/next").is_some(), next.is_ok());
        let whole = found
            .values()
            .flatten()
            .all(|contents| contents.is_empty() || contents.as_slice() == [1; 20_000]);
        assert!(whole && found.len() <= 1, "{left}: {:?}", found.keys());
    }
    assert_eq!((harmless, stopped, commits), (5, 21, 14));
}
