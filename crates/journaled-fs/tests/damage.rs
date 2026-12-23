//! Un disco estropeado es un error, nunca un pánico ni un bucle sin fin.

// La excepción de clippy.toml para los tests no llega a las funciones auxiliares.
#![allow(clippy::unwrap_used)]

use common::{Operation, Random, formatted, tree};
use journaled_fs::inspect::inspect;
use journaled_fs::{BLOCK_SIZE, FileSystem, Kind, Storage};

mod common;

fn busy_disk() -> Vec<u8> {
    let mut image = formatted(128);
    let mut storage = Storage::new();
    let (mut filesystem, _) = FileSystem::mount(image.as_mut_slice(), &mut storage).unwrap();
    for path in ["/a", "/a/b", "/c"] {
        filesystem.create(path, Kind::Directory).unwrap();
    }
    for (path, length) in [("/d", 60_000), ("/a/a", 5), ("/a/b/c", 9000)] {
        let id = filesystem.create(path, Kind::File).unwrap();
        filesystem.write(id, 0, &vec![0x55; length]).unwrap();
    }
    image
}

/// Usa el disco todo lo que se pueda; lo que falle, que falle.
fn use_it(mut image: Vec<u8>, random: &mut Random) {
    // El informe tampoco puede entrar en pánico.
    let _ = inspect(&image);
    let mut storage = Storage::new();
    if let Ok((mut filesystem, _)) = FileSystem::mount(image.as_mut_slice(), &mut storage) {
        for _ in 0..6 {
            let _ = Operation::random(random).apply(&mut filesystem);
        }
        // Con las carpetas en círculo, recorrerlas todas no acabaría nunca: basta con mirarlas.
        for path in ["/", "/a", "/a/b", "/d", "/a/b/c"] {
            if let Ok(id) = filesystem.lookup(path) {
                let mut buffer = [0; 10_000];
                let _ = filesystem.read(id, 0, &mut buffer);
                let _ = filesystem.entry(id, 0);
            }
        }
    }
    let _ = inspect(&image);
}

#[test]
fn random_damage_never_panics() {
    let disk = busy_disk();
    let mut random = Random(99);
    for _ in 0..6000 {
        let mut image = disk.clone();
        for _ in 0..=random.below(4) {
            // Casi siempre en la contabilidad, que es donde duele.
            let blocks = if random.below(4) == 0 { 128 } else { 24 };
            let at = random.below(blocks) * BLOCK_SIZE + random.below(600);
            image[at] = *random.choose(&[0, 1, 2, 0x7f, 0xff, 24, 40]);
        }
        use_it(image, &mut random);
    }
}

#[test]
fn whole_blocks_of_noise_never_panic() {
    let disk = busy_disk();
    let mut random = Random(5);
    for block in 0..40 {
        for _ in 0..4 {
            let mut image = disk.clone();
            let noise = random.bytes(BLOCK_SIZE);
            image[block * BLOCK_SIZE..(block + 1) * BLOCK_SIZE].copy_from_slice(&noise);
            use_it(image, &mut random);
        }
    }
}

#[test]
fn the_report_notices_what_does_not_add_up() {
    let disk = busy_disk();
    assert_eq!(inspect(&disk).unwrap().problems, Vec::<String>::new());
    let bitmap = 14 * BLOCK_SIZE;
    let inodes = bitmap + BLOCK_SIZE;
    // /d es el quinto inodo; las primeras posiciones de datos están ocupadas y las últimas no.
    for (at, value, expected) in [
        (bitmap + 2, 0, "the bitmap disagrees"),
        (bitmap + 15, 0xff, "the bitmap disagrees"),
        (inodes + 5 * 64, 0, "is free"),
        (inodes + 20 * 64, 1, "is not in any directory"),
        (inodes + 5 * 64 + 16, 1, "is not for data"),
        (inodes + 5 * 64 + 8, 1, "past its end"),
    ] {
        let mut image = disk.clone();
        image[at] = value;
        let problems = inspect(&image).unwrap().problems;
        let found = problems.iter().any(|problem| problem.contains(expected));
        assert!(found, "{expected}: {problems:?}");
    }
}

#[test]
fn a_mounted_disk_can_always_be_listed() {
    let mut image = busy_disk();
    let mut storage = Storage::new();
    let (mut filesystem, _) = FileSystem::mount(image.as_mut_slice(), &mut storage).unwrap();
    assert_eq!(tree(&mut filesystem).unwrap().len(), 6);
}
