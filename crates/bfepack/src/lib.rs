// SPDX-License-Identifier: GPL-3.0-only
//! Read, verify, list, extract and create Battlefront Eternal content packs (`.bfepack`).
//!
//! A pack holds the prepared content of one game or of both games: a stored ZIP (ZIP64 past
//! 4 GiB) whose first entry, `bfe-content-manifest.json`, lists every file with its size and
//! SHA-256. A pack of both games keeps each game's one-game pack whole under `swbf1/` or
//! `swbf2/` behind a small index. `FORMAT.md` in the repository describes the format in full.
//!
//! The code comes from the Battlefront Eternal desktop app, which writes and reads the same
//! files: a pack this crate writes imports in the app, and a pack the app writes unpacks here
//! into the same folder the app's import makes.
//!
//! ```no_run
//! use std::path::Path;
//!
//! fn main() -> bfepack::Result<()> {
//!     let mut pack = bfepack::Pack::open(Path::new("library.bfepack"))?;
//!     let report = pack.verify(&mut |_| Ok(()))?;
//!     assert!(report.passed());
//!     pack.unpack(Path::new("content"), &bfepack::UnpackOptions::default(), &mut |_| Ok(()))?;
//!     Ok(())
//! }
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod error;
mod fsutil;
mod manifest;
mod pack;
mod read;
mod unpack;
mod verify;
mod zip;

pub use error::{Error, ErrorKind, Result};
pub use manifest::{
    is_swbf2_bookkeeping, safe_path, safe_path_for, swbf2_entry_ok, validate_manifest, Game,
    Manifest, ManifestFile, PackIndex, PackIndexGame, SourceReceipt, ARCHIVE_FORMAT,
    ARCHIVE_FORMAT_SWBF2, ARCHIVE_VERSION, MANIFEST_NAME, MAX_BYTES, MAX_FILES, MAX_MANIFEST,
    PACK_FORMAT, PACK_VERSION, RECEIPT_NAME, SWBF1_PREPARE_STATE_FILE, SWBF2_BOOKKEEPING,
    SWBF2_MARKER_BODY, SWBF2_MARKER_FILE, SWBF2_PREPARE_STATE_FILE,
};
pub use pack::{create_pack, locate, ContentFolder, PackOptions, PackSummary, PackedGame};
pub use read::{GameInfo, Pack, PackInfo, PreparedInfo, Section};
pub use unpack::{clean_interrupted_unpacks, UnpackOptions, UnpackSummary, UnpackedGame};
pub use verify::{VerifyFailure, VerifyReport};
pub use zip::ZipEntry;

/// One progress report, sent at least every 64 KiB of data. An `Err` returned from the
/// callback stops the work, removes what it wrote, and is returned unchanged.
#[derive(Debug, Clone, Copy)]
pub struct Progress<'a> {
    /// What happens now: `Checking content`, `Exporting content`, `Verifying`, `Importing and
    /// verifying`, `Restoring shared content`.
    pub phase: &'a str,
    /// The game it is on.
    pub game: Game,
    /// The file it is on, relative to its game's folder.
    pub file: &'a str,
    /// Bytes done of `total` in this phase.
    pub done: u64,
    /// Bytes of this phase.
    pub total: u64,
}
