// SPDX-License-Identifier: GPL-3.0-only
//! What went wrong, and which kind of problem it is.

use std::fmt;

/// The kind of a failure. The command line program turns each kind into its own exit code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// Not a pack, a format or version this reader does not know, or content the safety rules
    /// refuse (unsafe paths, links, absurd sizes or counts). Found before anything is written.
    Refused,
    /// The bytes do not match their recorded sizes or checksums: the file is damaged or
    /// incomplete.
    Damaged,
    /// The destination cannot be used: it already exists, it is inside prepared content, or
    /// its drive has too little free space.
    Destination,
    /// The folder to pack is not prepared content this tool can pack: nothing prepared, a
    /// preparation that did not finish, a preparation running now, or a link inside it.
    Source,
    /// Reading or writing a file failed.
    Io,
}

/// A failure with a message a person can act on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    kind: ErrorKind,
    message: String,
}

impl Error {
    /// A failure of `kind` saying `message`.
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    /// Which kind of failure this is.
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// The message.
    pub fn message(&self) -> &str {
        &self.message
    }

    pub(crate) fn refused(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Refused, message)
    }

    pub(crate) fn damaged(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Damaged, message)
    }

    pub(crate) fn destination(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Destination, message)
    }

    pub(crate) fn source(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Source, message)
    }

    pub(crate) fn io(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Io, message)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

/// The result of this crate's operations.
pub type Result<T> = std::result::Result<T, Error>;
