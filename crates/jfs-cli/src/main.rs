//! `jfs`: crea, mira y revisa imágenes de disco.

use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;
use std::{env, fs};

use journaled_fs::inspect::inspect;
use journaled_fs::{BLOCK_SIZE, FileSystem, Kind, Recovery, Storage};

const USAGE: &str = "Usage: jfs <command> <image> ...

Commands:
  new <image> <KiB> [directory]   Create a disk, with the contents of a directory
  ls <image>                      List everything on the disk
  cat <image> <path>              Write a file to standard output
  check <image>                   Look for anything that does not add up

A disk that was in use when the power went is repaired in memory: only `new`
writes to the image.";

type Disk<'a> = FileSystem<'a, &'a mut [u8]>;

fn mount<'a>(image: &'a mut [u8], storage: &'a mut Storage) -> Result<Disk<'a>, String> {
    let (filesystem, recovery) =
        FileSystem::mount(image, storage).map_err(|error| error.to_string())?;
    if recovery == Recovery::Finished {
        eprintln!("jfs: the last operation was cut short; finished from the journal");
    }
    Ok(filesystem)
}

/// Copia una carpeta del anfitrión, por orden alfabético para que la misma carpeta dé siempre el
/// mismo disco.
fn copy_directory(filesystem: &mut Disk, from: &Path, to: &str) -> Result<(), String> {
    let context = |error: io::Error| format!("{}: {error}", from.display());
    let entries: Result<Vec<_>, _> = fs::read_dir(from).map_err(context)?.collect();
    let mut entries = entries.map_err(context)?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let name = entry.file_name();
        let path = format!("{to}/{}", name.to_string_lossy());
        let failed = |error: journaled_fs::Error| format!("{path}: {error}");
        if entry.file_type().map_err(context)?.is_dir() {
            filesystem.create(&path, Kind::Directory).map_err(failed)?;
            copy_directory(filesystem, &entry.path(), &path)?;
        } else {
            let contents = fs::read(entry.path()).map_err(|error| format!("{path}: {error}"))?;
            let id = filesystem.create(&path, Kind::File).map_err(failed)?;
            filesystem.write(id, 0, &contents).map_err(failed)?;
        }
    }
    Ok(())
}

fn new(path: &str, size: &str, directory: Option<&str>) -> Result<(), String> {
    let kib: usize = size
        .parse()
        .map_err(|_| format!("'{size}' is not a number of KiB"))?;
    let bytes = kib.checked_mul(1024).ok_or("the disk is too big")?;
    let mut image = vec![0; bytes / BLOCK_SIZE * BLOCK_SIZE];
    let mut storage = Storage::new();
    FileSystem::format(&mut image.as_mut_slice(), &mut storage)
        .map_err(|error| error.to_string())?;
    if let Some(directory) = directory {
        copy_directory(
            &mut mount(&mut image, &mut storage)?,
            Path::new(directory),
            "",
        )?;
    }
    fs::write(path, image).map_err(|error| format!("{path}: {error}"))
}

fn list(image: &[u8]) -> Result<(), String> {
    let report = inspect(image).map_err(|error| error.to_string())?;
    for file in &report.files {
        match file.kind {
            Kind::File => println!("{:>9}  {}", file.size, file.path),
            Kind::Directory => println!("{:>9}  {}", "-", file.path),
        }
    }
    Ok(())
}

fn cat(filesystem: &mut Disk, path: &str) -> Result<(), String> {
    let id = filesystem.lookup(path).map_err(|error| error.to_string())?;
    let mut buffer = [0; BLOCK_SIZE];
    let mut offset = 0;
    loop {
        let length = filesystem
            .read(id, offset, &mut buffer)
            .map_err(|error| error.to_string())?;
        if length == 0 {
            return Ok(());
        }
        io::stdout()
            .write_all(&buffer[..length])
            .map_err(|error| error.to_string())?;
        offset += length as u64;
    }
}

fn check(image: &[u8]) -> Result<(), String> {
    let report = inspect(image).map_err(|error| error.to_string())?;
    for problem in &report.problems {
        println!("{problem}");
    }
    match report.problems.len() {
        0 => {
            println!("{} files and directories, all in order", report.files.len());
            Ok(())
        }
        count => Err(format!("{count} problems found")),
    }
}

fn run(arguments: &[&str]) -> Result<(), String> {
    match arguments {
        ["-h" | "--help"] => {
            println!("{USAGE}");
            return Ok(());
        }
        ["new", path, size] => return new(path, size, None),
        ["new", path, size, directory] => return new(path, size, Some(directory)),
        _ => {}
    }
    let [command, path, rest @ ..] = arguments else {
        return Err(USAGE.to_owned());
    };
    let mut image = fs::read(path).map_err(|error| format!("{path}: {error}"))?;
    let mut storage = Storage::new();
    let mut filesystem = mount(&mut image, &mut storage)?;
    match (*command, rest) {
        ("cat", [file]) => cat(&mut filesystem, file).map_err(|error| format!("{file}: {error}")),
        ("ls", []) => list(&image),
        ("check", []) => check(&image),
        _ => Err(USAGE.to_owned()),
    }
}

fn main() -> ExitCode {
    let arguments: Vec<String> = env::args().skip(1).collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    match run(&arguments) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("jfs: {error}");
            ExitCode::FAILURE
        }
    }
}
