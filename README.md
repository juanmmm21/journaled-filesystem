# journaled-filesystem

A file system written from scratch in Rust, made to survive a power cut halfway through a write. No heap, no unsafe code, no dependencies.

It is the disk format of **Vitrine**, a computer built from scratch to be looked into, and it runs inside [its kernel](https://github.com/juanmmm21/rv64-kernel).

## What it promises

Every operation that changes something (create, write, resize, remove, rename) happens whole or not at all. If the power goes, the disk comes back as it was just before or just after, never in between. Once an operation returns, it stays done.

That holds however big the write is, and even though a disk may keep writes in its cache, reorder them, or leave one half finished.

## How it does it

- **Data never overwrites data.** New contents go to free blocks. Until the operation is committed nothing points to them, so losing them loses nothing.
- **What points to the data goes through a journal.** Inodes, directories, block lists and the block bitmap are first copied to the journal, under a header with a checksum of everything. If the checksum matches, the operation happened; if not, it never did, whatever part reached the disk.
- **Two flushes per operation.** The first makes the new data safe, and also what the previous operation left in place, right before its journal copy is overwritten. The second commits.
- **Freed blocks rest for one operation.** They are still needed if the one that freed them does not get to happen.

The reasoning is in [decision 0001](docs/decisions/0001-datos-a-bloques-libres-y-contabilidad-al-diario.md) (in Spanish).

## How it is tested

- **By pulling the plug everywhere.** A recording disk notes every request of a random workload. The test then cuts the power after each of them, and lets a different part of the unflushed writes survive each time, sector by sector: none, all, only the last, random ones. That is over 20,000 cuts. After every one, the disk must mount, have no inconsistency, and hold exactly the state before or after the operation. Nearly half of those cuts end up finished from the journal.
- **By cutting the recovery itself**, which must be recoverable too.
- **Against a plain map in memory**, for thousands of random operations, full disk included.
- **With damaged disks.** Thousands of images with corrupted bytes or whole blocks of noise: always an error, never a panic or an endless loop.

## Using it

The library works on anything that reads, writes and flushes blocks of 4 KiB:

```rust
use journaled_fs::{FileSystem, Kind, Storage};

let mut image = vec![0; 1 << 20];
let mut storage = Storage::new();
FileSystem::format(&mut image.as_mut_slice(), &mut storage)?;

let (mut files, _) = FileSystem::mount(image.as_mut_slice(), &mut storage)?;
let id = files.create("/hello.txt", Kind::File)?;
files.write(id, 0, b"still here after a power cut")?;
```

`mount` says whether it had to finish an interrupted operation. `Storage` is all the memory it needs, about 72 KiB, and the caller decides where it lives.

The `jfs` command makes and checks disk images:

```console
$ cargo run --release -- new disk.img 1024 some-directory
$ cargo run --release -- ls disk.img
        -  /
        -  /home
       52  /home/notes.txt
$ cargo run --release -- check disk.img
3 files and directories, all in order
```

## On the disk

```text
block 0         superblock: size and checksum
blocks 1-13     journal: a header and twelve copies
block 14        bitmap, one bit per block
from block 15   inodes, 64 bytes each
the rest        data, directories and block lists
```

- Files up to 4 MiB, disks from 128 KiB to 128 MiB, names up to 28 bytes.
- An inode lists ten blocks itself; the rest go in one index block.
- Blocks never written read as zeros and take no space.

## Architecture

```text
journaled-filesystem/
├── crates/
│   ├── journaled-fs/        the file system, `no_std`
│   │   ├── src/
│   │   │   ├── filesystem.rs    operations, paths and directories
│   │   │   ├── cache.rs         blocks in memory and the current transaction
│   │   │   ├── journal.rs       writing and replaying the journal
│   │   │   ├── layout.rs, inode.rs, directory.rs   what is on the disk
│   │   │   └── inspect.rs       checks a whole image (feature `std`)
│   │   └── tests/           power cuts, random operations, damage
│   └── jfs-cli/             the `jfs` command
└── docs/decisions/          architecture decision records (in Spanish)
```

## Development

```bash
cargo test --all-features
cargo clippy --workspace --all-targets --all-features -- -D warnings
```

## License

MIT
