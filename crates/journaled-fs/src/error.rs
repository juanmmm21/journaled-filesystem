use core::fmt;

/// El disco no ha podido leer o escribir.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Device,
    /// El disco no tiene este sistema de ficheros, o no es de este tamaño.
    NotFormatted,
    /// Lo que hay en el disco no puede ser.
    Corrupted,
    /// El disco es demasiado pequeño o demasiado grande.
    BadSize,
    NoSpace,
    NotFound,
    AlreadyExists,
    NotADirectory,
    IsADirectory,
    NotEmpty,
    BadName,
    FileTooBig,
    /// Una carpeta no se puede mover dentro de sí misma.
    InsideItself,
}

impl From<DeviceError> for Error {
    fn from(_: DeviceError) -> Error {
        Error::Device
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str(match self {
            Error::Device => "the disk failed",
            Error::NotFormatted => "no file system on the disk",
            Error::Corrupted => "the file system is damaged",
            Error::BadSize => "the disk has an unsupported size",
            Error::NoSpace => "no space left on the disk",
            Error::NotFound => "no such file",
            Error::AlreadyExists => "already exists",
            Error::NotADirectory => "not a directory",
            Error::IsADirectory => "is a directory",
            Error::NotEmpty => "directory not empty",
            Error::BadName => "bad name",
            Error::FileTooBig => "file too big",
            Error::InsideItself => "cannot move a directory inside itself",
        })
    }
}

impl core::error::Error for Error {}
