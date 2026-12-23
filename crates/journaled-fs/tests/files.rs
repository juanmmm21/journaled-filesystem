// La excepción de clippy.toml para los tests no llega a las funciones auxiliares.
#![allow(clippy::unwrap_used)]

use common::{Operation, Random, Tree, assert_sound, formatted, read_all, tree};
use journaled_fs::{
    BLOCK_SIZE, Error, FileId, FileSystem, Kind, MAX_FILE_SIZE, MAX_NAME, Recovery, Storage,
};

mod common;

const BLOCKS: usize = 256;

/// Hace algo con un disco recién formateado y comprueba que queda bien.
fn with_disk(action: impl FnOnce(&mut FileSystem<'_, &mut [u8]>)) {
    let mut image = formatted(BLOCKS);
    let mut storage = Storage::new();
    let (mut filesystem, recovery) = FileSystem::mount(image.as_mut_slice(), &mut storage).unwrap();
    assert_eq!(recovery, Recovery::Clean);
    action(&mut filesystem);
    assert_sound(&image, "al terminar");
}

#[test]
fn what_is_written_is_there_after_mounting_again() {
    let mut image = formatted(BLOCKS);
    let mut storage = Storage::new();
    let text = Random(7).bytes(50_000);
    {
        let (mut filesystem, _) = FileSystem::mount(image.as_mut_slice(), &mut storage).unwrap();
        filesystem.create("/notes", Kind::Directory).unwrap();
        let id = filesystem.create("/notes/long", Kind::File).unwrap();
        filesystem.write(id, 0, &text).unwrap();
    }
    let (mut filesystem, recovery) = FileSystem::mount(image.as_mut_slice(), &mut storage).unwrap();
    assert_eq!(recovery, Recovery::Clean);
    let id = filesystem.lookup("notes//long/").unwrap();
    assert!(read_all(&mut filesystem, id).unwrap() == text);
    let mut piece = [0; 10];
    assert_eq!(filesystem.read(id, 49_995, &mut piece), Ok(5));
    assert_eq!(piece[..5], text[49_995..]);
    assert_eq!(filesystem.read(id, 50_000, &mut piece), Ok(0));
    assert_eq!(filesystem.read(id, u64::MAX, &mut piece), Ok(0));
}

/// Miles de operaciones al azar, comparadas una a una con un mapa en memoria.
#[test]
fn it_behaves_like_a_map_in_memory() {
    for seed in 1..=8 {
        let mut random = Random(seed);
        let mut image = formatted(BLOCKS);
        let mut storage = Storage::new();
        let mut model = Tree::new();
        let mut done = 0;
        for step in 0..100 {
            let (mut filesystem, recovery) =
                FileSystem::mount(image.as_mut_slice(), &mut storage).unwrap();
            assert_eq!(recovery, Recovery::Clean);
            let context = format!("semilla {seed}, montaje {step}");
            for _ in 0..10 {
                let operation = Operation::random(&mut random);
                if operation.apply(&mut filesystem).is_ok() {
                    operation.apply_to_model(&mut model);
                    done += 1;
                }
                // Un fallo no puede haber dejado nada a medias.
                let found = tree(&mut filesystem).unwrap();
                assert!(found == model, "{context}: {operation:?}");
            }
            assert_sound(&image, &context);
        }
        assert!(done > 150, "solo {done} operaciones han hecho algo");
    }
}

#[test]
fn a_full_disk_says_so_and_loses_nothing() {
    with_disk(|filesystem| {
        let (_, free) = filesystem.space();
        let kept = filesystem.create("/kept", Kind::File).unwrap();
        filesystem.write(kept, 0, b"still here").unwrap();
        let big = filesystem.create("/big", Kind::File).unwrap();
        let piece = [7; 10 * BLOCK_SIZE];
        let mut written = 0;
        let error = loop {
            match filesystem.write(big, written, &piece) {
                Ok(()) => written += piece.len() as u64,
                Err(error) => break error,
            }
        };
        assert_eq!(error, Error::NoSpace);
        // Lo que no cabía entero no está ni en parte.
        assert_eq!(filesystem.metadata(big).unwrap().size, written);
        assert_eq!(read_all(filesystem, kept).unwrap(), b"still here");
        filesystem.remove("/big").unwrap();
        filesystem.remove("/kept").unwrap();
        // Solo queda el bloque de la carpeta raíz.
        assert_eq!(filesystem.space().1, free - 1);
    });
}

#[test]
fn a_file_has_a_maximum_size() {
    let mut image = formatted(2048);
    let mut storage = Storage::new();
    let (mut filesystem, _) = FileSystem::mount(image.as_mut_slice(), &mut storage).unwrap();
    let id = filesystem.create("/big", Kind::File).unwrap();
    filesystem.write(id, MAX_FILE_SIZE - 3, b"end").unwrap();
    let too_big = Err(Error::FileTooBig);
    assert_eq!(filesystem.write(id, MAX_FILE_SIZE - 2, b"end"), too_big);
    assert_eq!(filesystem.write(id, u64::MAX, b"end"), too_big);
    assert_eq!(filesystem.resize(id, MAX_FILE_SIZE + 1), too_big);
    let mut end = [1; 5];
    assert_eq!(filesystem.read(id, MAX_FILE_SIZE - 5, &mut end), Ok(5));
    assert_eq!(&end, b"\0\0end");
    assert_sound(&image, "con el fichero más grande posible");
}

#[test]
fn what_was_cut_does_not_come_back() {
    with_disk(|filesystem| {
        let id = filesystem.create("/file", Kind::File).unwrap();
        filesystem.write(id, 0, &[0xaa; 9000]).unwrap();
        filesystem.resize(id, 10).unwrap();
        filesystem.resize(id, 5000).unwrap();
        filesystem.write(id, 8000, b"x").unwrap();
        let contents = read_all(filesystem, id).unwrap();
        assert_eq!(contents[..10], [0xaa; 10]);
        assert!(contents[10..8000].iter().all(|byte| *byte == 0));
    });
}

#[test]
fn moving_a_file_over_another_replaces_it() {
    with_disk(|filesystem| {
        let old = filesystem.create("/text", Kind::File).unwrap();
        filesystem.write(old, 0, &[1; 60_000]).unwrap();
        let new = filesystem.create("/text.new", Kind::File).unwrap();
        filesystem.write(new, 0, b"new").unwrap();
        let (_, free) = filesystem.space();
        filesystem.rename("/text.new", "/text").unwrap();
        assert_eq!(filesystem.lookup("/text"), Ok(new));
        assert_eq!(filesystem.lookup("/text.new"), Err(Error::NotFound));
        // Quien tuviera abierto el de antes se entera de que ya no está.
        assert_eq!(filesystem.metadata(old), Err(Error::NotFound));
        // 15 bloques de datos y el índice.
        assert_eq!(filesystem.space().1, free + 16);
    });
}

#[test]
fn a_file_in_the_place_of_another_is_not_the_same_file() {
    with_disk(|filesystem| {
        let old = filesystem.create("/old", Kind::File).unwrap();
        filesystem.remove("/old").unwrap();
        let new = filesystem.create("/new", Kind::File).unwrap();
        assert_ne!(old, new);
        assert_eq!(filesystem.write(old, 0, b"x"), Err(Error::NotFound));
        assert_eq!(filesystem.metadata(new).unwrap().size, 0);
    });
}

#[test]
fn impossible_requests_have_their_own_error() {
    with_disk(|filesystem| {
        let file = filesystem.create("/file", Kind::File).unwrap();
        let folder = filesystem.create("/folder", Kind::Directory).unwrap();
        filesystem
            .create("/folder/inside", Kind::Directory)
            .unwrap();
        let mut create = |path| filesystem.create(path, Kind::File).unwrap_err();
        assert_eq!(create("/file"), Error::AlreadyExists);
        assert_eq!(create("/nope/file"), Error::NotFound);
        assert_eq!(create("/file/file"), Error::NotADirectory);
        assert_eq!(create("/"), Error::BadName);
        assert_eq!(create("/folder/.."), Error::BadName);
        assert_eq!(create("/new\nline"), Error::BadName);
        assert_eq!(create(&"x".repeat(MAX_NAME + 1)), Error::BadName);
        assert!(filesystem.create(&"x".repeat(MAX_NAME), Kind::File).is_ok());

        assert_eq!(filesystem.remove("/folder"), Err(Error::NotEmpty));
        assert_eq!(filesystem.remove("/nope"), Err(Error::NotFound));
        assert_eq!(filesystem.remove("/"), Err(Error::BadName));
        let mut rename = |from, to| filesystem.rename(from, to).unwrap_err();
        assert_eq!(rename("/folder", "/folder/inside/x"), Error::InsideItself);
        assert_eq!(rename("/file", "/folder"), Error::AlreadyExists);
        assert_eq!(rename("/folder", "/file"), Error::NotADirectory);
        assert_eq!(rename("/nope", "/file"), Error::NotFound);
        assert_eq!(filesystem.rename("/file", "//file/"), Ok(()));

        assert_eq!(filesystem.write(folder, 0, b"x"), Err(Error::IsADirectory));
        assert_eq!(filesystem.resize(FileId::ROOT, 0), Err(Error::IsADirectory));
        assert_eq!(filesystem.entry(file, 0), Err(Error::NotADirectory));
        for bits in [0, 1 << 32 | 1, 99_999, u64::MAX] {
            let result = filesystem.metadata(FileId::from_bits(bits));
            assert_eq!(result, Err(Error::NotFound), "{bits:#x}");
        }
        assert_eq!(FileId::from_bits(file.to_bits()), file);
    });
}

#[test]
fn a_folder_can_hold_more_than_a_block_of_names() {
    with_disk(|filesystem| {
        for number in 0..300 {
            let path = format!("/{number}");
            match filesystem.create(&path, Kind::File) {
                Ok(_) => {}
                // Los inodos también se acaban.
                Err(error) => {
                    assert_eq!((error, number), (Error::NoSpace, 126));
                    break;
                }
            }
        }
        filesystem.create("/deep", Kind::Directory).unwrap_err();
        assert_eq!(tree(filesystem).unwrap().len(), 126);
        filesystem.remove("/7").unwrap();
        filesystem.create("/again", Kind::File).unwrap();
        assert_eq!(tree(filesystem).unwrap().len(), 126);
    });
    let mut image = formatted(2048);
    let mut storage = Storage::new();
    let (mut filesystem, _) = FileSystem::mount(image.as_mut_slice(), &mut storage).unwrap();
    for number in 0..500 {
        filesystem
            .create(&format!("/{number}"), Kind::File)
            .unwrap();
    }
    assert_eq!(tree(&mut filesystem).unwrap().len(), 500);
    assert_sound(&image, "con 500 ficheros");
}

#[test]
fn only_sensible_disks_are_formatted_or_mounted() {
    let mut storage = Storage::new();
    let mut small = vec![0; 31 * BLOCK_SIZE];
    let formatted_small = FileSystem::format(&mut small.as_mut_slice(), &mut storage);
    assert_eq!(formatted_small, Err(Error::BadSize));
    let mount = |image: &mut [u8]| {
        FileSystem::mount(image, &mut Storage::new())
            .map(drop)
            .unwrap_err()
    };
    assert_eq!(mount(&mut vec![0; 40 * BLOCK_SIZE]), Error::NotFormatted);
    assert_eq!(mount(&mut []), Error::NotFormatted);
    // Una imagen cortada.
    let mut image = formatted(64);
    assert_eq!(mount(&mut image[..63 * BLOCK_SIZE]), Error::NotFormatted);
}
