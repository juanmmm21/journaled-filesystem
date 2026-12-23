//! Un sistema de ficheros con diario, sin memoria dinámica, para el núcleo de Vitrine.
//!
//! Cada operación que cambia algo es una transacción: si se va la luz, al volver ha ocurrido
//! entera o no ha ocurrido. Los datos nuevos van siempre a bloques libres; lo que dice dónde están
//! (inodos, carpetas, mapa de bloques) se escribe antes en el diario, de una vez (ADR 0001).

#![cfg_attr(not(feature = "std"), no_std)]

mod cache;
mod directory;
mod error;
mod filesystem;
mod inode;
#[cfg(feature = "std")]
pub mod inspect;
mod journal;
mod layout;

pub use cache::Storage;
pub use directory::{Entry, MAX_NAME, Name};
pub use error::{DeviceError, Error};
pub use filesystem::{FileId, FileSystem, Metadata, Recovery};
pub use inode::{Kind, MAX_FILE_SIZE};
pub use layout::{MAX_BLOCKS, MIN_BLOCKS};

pub const BLOCK_SIZE: usize = 4096;
pub type Block = [u8; BLOCK_SIZE];

/// Dónde se guarda. Una escritura puede quedarse a medias o adelantarse a otra anterior si se va la
/// luz antes del siguiente `flush`; lo que haya antes de él está a salvo.
pub trait BlockDevice {
    /// Cuántos bloques tiene.
    fn blocks(&self) -> u32;
    fn read(&mut self, block: u32, contents: &mut Block) -> Result<(), DeviceError>;
    fn write(&mut self, block: u32, contents: &Block) -> Result<(), DeviceError>;
    fn flush(&mut self) -> Result<(), DeviceError>;
}

/// Los `N` bytes que hay en `offset`. Solo se usa con posiciones que caben siempre.
fn field<const N: usize>(bytes: &[u8], offset: usize) -> [u8; N] {
    let mut copy = [0; N];
    copy.copy_from_slice(&bytes[offset..offset + N]);
    copy
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(field(bytes, offset))
}

fn write_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn read_u64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(field(bytes, offset))
}

fn write_u64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}
