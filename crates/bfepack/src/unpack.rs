// SPDX-License-Identifier: GPL-3.0-only
//! Unpacking a pack into a new content folder: staged, checked, then renamed into place.
//!
//! Extracted from Battlefront Eternal (`rust/bfe-desktop/src/archive.rs`, `restore_files` and
//! `extract_entry_to_file`; `rust/bfe-desktop/src/pack.rs`, `import_pack_with` and
//! `clean_interrupted_imports`). The folder it makes is the folder the app's import makes:
//! the 2004 game at its top, the 2005 game in `swbf2/.content` with its marker, and in each
//! game's folder the receipt `.bfe-import.json`.

use std::fs::{self, File};
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::error::{Error, Result};
use crate::fsutil::{
    absolute, check_disk_space_with, holds_prepared_tree, links_work, outside_prepared_content,
    physical, random_hex_suffix, try_lock,
};
use crate::manifest::{safe_path_for, Game, RECEIPT_NAME, SWBF2_MARKER_BODY, SWBF2_MARKER_FILE};
use crate::read::{Pack, Section};
use crate::verify::hash_stream;
use crate::zip::entry_reader;
use crate::Progress;

/// How to unpack.
#[derive(Debug, Clone, Default)]
pub struct UnpackOptions {
    /// Replace a destination that is a content folder already (never another folder, never
    /// the one holding the pack). The old folder is removed only after the new one is in place.
    pub replace: bool,
    /// Only these games (all the pack holds when empty).
    pub games: Vec<Game>,
    /// Hard links for shared files: `None` asks the drive, `Some(false)` always copies.
    pub links: Option<bool>,
}

/// What an unpack made.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnpackSummary {
    /// The new content folder.
    pub dir: PathBuf,
    /// Whether shared files became hard links.
    pub links: bool,
    /// The games unpacked.
    pub games: Vec<UnpackedGame>,
}

/// One game an unpack restored.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnpackedGame {
    /// The game.
    pub game: Game,
    /// Its folder inside the new content folder.
    pub dir: PathBuf,
    /// Files restored, aliases included.
    pub files: usize,
    /// Its bytes as plain files.
    pub bytes: u64,
    /// Its maps.
    pub maps: Vec<String>,
}

/// Prefix of a staging folder beside the destination.
const STAGING_PREFIX: &str = ".bfepack-unpack-";
/// Prefix of a replaced folder waiting to be removed.
const OLD_PREFIX: &str = ".bfepack-old-";

impl<R: Read + Seek> Pack<R> {
    /// Unpacks the pack into the new folder `dest` (see the module comment).
    pub fn unpack(
        &mut self,
        dest: &Path,
        options: &UnpackOptions,
        progress: &mut dyn FnMut(&Progress) -> Result<()>,
    ) -> Result<UnpackSummary> {
        let chosen: Vec<usize> = (0..self.sections.len())
            .filter(|&i| options.games.is_empty() || options.games.contains(&self.sections[i].game))
            .collect();
        if let Some(missing) = options
            .games
            .iter()
            .find(|g| !self.sections.iter().any(|s| s.game == **g))
        {
            return Err(Error::refused(format!(
                "This pack does not hold {} ({}).",
                missing.title(),
                missing
            )));
        }
        let dest = absolute(dest);
        let name = dest
            .file_name()
            .ok_or_else(|| {
                Error::destination(format!("{} cannot be a new folder.", dest.display()))
            })?
            .to_os_string();
        let parent = dest
            .parent()
            .ok_or_else(|| {
                Error::destination(format!("{} cannot be a new folder.", dest.display()))
            })?
            .to_path_buf();
        let existing = match fs::symlink_metadata(&dest) {
            Ok(meta) if meta.is_dir() => {
                let empty = fs::read_dir(&dest)
                    .map_err(|e| Error::io(format!("Failed to read {}: {e}", dest.display())))?
                    .next()
                    .is_none();
                if !empty && !options.replace {
                    return Err(Error::destination(format!(
                        "{} already exists and is not empty. Choose a new folder, or ask to replace it.",
                        dest.display()
                    )));
                }
                // Only a content folder is ever replaced, and never the one holding the pack.
                if !empty
                    && !holds_prepared_tree(&dest)
                    && !holds_prepared_tree(&Game::Swbf2.dir_in(&dest))
                {
                    return Err(Error::destination(format!(
                        "{} is not a content folder, so it is not replaced. Choose a new folder.",
                        dest.display()
                    )));
                }
                let inside = physical(&dest)
                    .ok()
                    .zip(self.source.as_ref())
                    .is_some_and(|(dir, file)| file.starts_with(dir));
                if !empty && inside {
                    return Err(Error::destination(format!(
                        "The pack is inside {}, so that folder is not replaced. Choose a new folder.",
                        dest.display()
                    )));
                }
                Some(empty)
            }
            Ok(_) => {
                return Err(Error::destination(format!(
                    "{} exists and is not a folder.",
                    dest.display()
                )))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                return Err(Error::io(format!(
                    "Failed to look up {}: {e}",
                    dest.display()
                )))
            }
        };
        fs::create_dir_all(&parent)
            .map_err(|e| Error::io(format!("Failed creating {}: {e}", parent.display())))?;
        outside_prepared_content(&dest)?;
        clean_interrupted_unpacks(&parent);

        // The staging folder belongs to this unpack while its lock file is locked.
        let id = random_hex_suffix();
        let staging = parent.join(format!("{STAGING_PREFIX}{id}"));
        let lock_path = parent.join(format!("{STAGING_PREFIX}{id}.lock"));
        let lock = File::create(&lock_path)
            .map_err(|e| Error::io(format!("Failed creating {}: {e}", lock_path.display())))?;
        if !try_lock(&lock).unwrap_or(false) {
            let _ = fs::remove_file(&lock_path);
            return Err(Error::destination(
                "Another unpack is using the same folder. Try again.",
            ));
        }
        if let Err(e) = fs::create_dir(&staging) {
            drop(lock);
            let _ = fs::remove_file(&lock_path);
            return Err(Error::io(format!(
                "Failed creating {}: {e}",
                staging.display()
            )));
        }

        let result = (|| -> Result<UnpackSummary> {
            let links = options.links.unwrap_or_else(|| links_work(&staging));
            let sections: Vec<&Section> = chosen.iter().map(|&i| &self.sections[i]).collect();
            let needed: u64 = sections
                .iter()
                .map(|s| if links { s.stored } else { s.total })
                .sum();
            let shared: u64 = sections.iter().map(|s| s.total - s.stored).sum();
            check_disk_space_with(&parent, needed, (!links && shared > 0).then_some(shared))?;

            // The 2005 marker goes in before any 2004 file lands at the folder's top.
            if sections.iter().any(|s| s.game == Game::Swbf2) {
                let dir = Game::Swbf2.dir_in(&staging);
                fs::create_dir_all(&dir)
                    .map_err(|e| Error::io(format!("Failed creating {}: {e}", dir.display())))?;
                fs::write(dir.join(SWBF2_MARKER_FILE), SWBF2_MARKER_BODY)
                    .map_err(|e| Error::io(format!("Failed writing {SWBF2_MARKER_FILE}: {e}")))?;
            }
            let total: u64 = needed;
            let mut done = 0u64;
            let mut games = Vec::new();
            for section in sections {
                let dir = section.game.dir_in(&staging);
                fs::create_dir_all(&dir)
                    .map_err(|e| Error::io(format!("Failed creating {}: {e}", dir.display())))?;
                let archive = Archive {
                    reader: &mut self.reader,
                    len: self.len,
                    entries: &self.entries,
                };
                restore_files(archive, section, &dir, links, &mut |phase, path, n| {
                    done += n;
                    progress(&Progress {
                        phase,
                        game: section.game,
                        file: path,
                        done: done.min(total),
                        total,
                    })
                })?;
                // The game's manifest as read: the app relocates against `source` in it.
                let receipt =
                    serde_json::to_vec(&section.manifest).map_err(|e| Error::io(e.to_string()))?;
                fs::write(dir.join(RECEIPT_NAME), receipt)
                    .map_err(|e| Error::io(format!("Failed writing {RECEIPT_NAME}: {e}")))?;
                games.push(UnpackedGame {
                    game: section.game,
                    dir: section.game.dir_in(&dest),
                    files: section.manifest.files.len(),
                    bytes: section.total,
                    maps: section.manifest.maps(),
                });
            }
            put_in_place(&staging, &dest, &parent, &name, existing, &id)?;
            Ok(UnpackSummary {
                dir: dest.clone(),
                links,
                games,
            })
        })();
        if result.is_err() {
            let _ = fs::remove_dir_all(&staging);
        }
        drop(lock);
        let _ = fs::remove_file(&lock_path);
        result
    }
}

/// Renames the finished staging folder to `dest`. An empty folder there is removed first; a
/// folder being replaced is moved aside, then removed once the new one is in place.
fn put_in_place(
    staging: &Path,
    dest: &Path,
    parent: &Path,
    name: &std::ffi::OsStr,
    existing: Option<bool>,
    id: &str,
) -> Result<()> {
    let moved = |e: std::io::Error| {
        Error::io(format!(
            "Failed moving the unpacked content into place: {e}"
        ))
    };
    match existing {
        None => fs::rename(staging, dest).map_err(moved),
        Some(true) => {
            fs::remove_dir(dest).map_err(moved)?;
            fs::rename(staging, dest).map_err(moved)
        }
        Some(false) => {
            let old = parent.join(format!("{OLD_PREFIX}{id}-{}", name.to_string_lossy()));
            fs::rename(dest, &old).map_err(moved)?;
            if let Err(e) = fs::rename(staging, dest) {
                let _ = fs::rename(&old, dest);
                return Err(moved(e));
            }
            fs::remove_dir_all(&old).map_err(|e| {
                Error::io(format!(
                    "The new folder is in place, but the replaced one could not be removed ({}): {e}",
                    old.display()
                ))
            })
        }
    }
}

/// The parts of an opened pack that restoring reads.
struct Archive<'a, R> {
    reader: &'a mut R,
    len: u64,
    entries: &'a std::collections::BTreeMap<String, crate::zip::ZipEntry>,
}

/// Restores one game's files under `dest_root`: every stored file streamed and checked against
/// its CRC-32 and SHA-256 first, in manifest order, then every alias from its stored target. A
/// hard-linked alias becomes a hard link when `links` and the drive takes it, else a copy.
/// `progress` gets the phase, the path and the bytes just done.
fn restore_files<R: Read + Seek>(
    pack: Archive<'_, R>,
    section: &Section,
    dest_root: &Path,
    links: bool,
    progress: &mut dyn FnMut(&str, &str, u64) -> Result<()>,
) -> Result<()> {
    let game = section.game;
    let mut linked = Vec::new();
    for item in &section.manifest.files {
        if item.link_to.is_some() {
            linked.push(item);
            continue;
        }
        let entry = pack
            .entries
            .get(&section.entry_name(&item.path))
            .filter(|e| e.size == item.size)
            .cloned()
            .ok_or_else(|| Error::refused(format!("Unexpected archive entry: {}", item.path)))?;
        let mut dest = dest_root.to_path_buf();
        dest.extend(safe_path_for(&item.path, true, game)?);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| Error::io(format!("Failed to create {}: {e}", parent.display())))?;
        }
        let mut out = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&dest)
            .map_err(|e| Error::io(format!("Failed to create {}: {e}", dest.display())))?;
        let mut source = entry_reader(&mut *pack.reader, pack.len, &entry)?;
        let checked = hash_stream(&mut source, entry.size, &item.path, &mut |chunk| {
            out.write_all(chunk)
                .map_err(|e| Error::io(format!("Write error for {}: {e}", dest.display())))?;
            progress("Importing and verifying", &item.path, chunk.len() as u64)
        })?;
        if checked.bytes != entry.size {
            return Err(Error::damaged(format!(
                "Archive is truncated at {}",
                entry.name
            )));
        }
        if checked.crc != entry.crc || checked.sha256 != item.sha256 {
            return Err(Error::damaged(format!(
                "Checksum mismatch: {}. The export is damaged or incomplete.",
                item.path
            )));
        }
        if let Some(mtime) = item.mtime.filter(|m| m.is_finite() && *m >= 0.0) {
            let _ = out.set_modified(
                std::time::UNIX_EPOCH + std::time::Duration::from_secs_f64(mtime / 1000.0),
            );
        }
        out.flush()
            .map_err(|e| Error::io(format!("Flush error for {}: {e}", dest.display())))?;
    }

    for item in linked {
        let Some(link_to) = item.link_to.as_ref() else {
            continue;
        };
        let mut src = dest_root.to_path_buf();
        src.extend(safe_path_for(link_to, true, game)?);
        let mut dst = dest_root.to_path_buf();
        dst.extend(safe_path_for(&item.path, true, game)?);
        if let Some(p) = dst.parent() {
            fs::create_dir_all(p)
                .map_err(|e| Error::io(format!("Failed to create {}: {e}", p.display())))?;
        }
        if dst.exists() {
            // A drive that ignores case already shows a case variant as its target file;
            // accept it only after checking the bytes.
            let same = sha256_of(&dst).is_ok_and(|sha| sha == item.sha256);
            if !same {
                return Err(Error::refused(format!(
                    "Conflicting content alias: {}",
                    item.path
                )));
            }
        } else if item.hardlink == Some(true) {
            if !links || fs::hard_link(&src, &dst).is_err() {
                fs::copy(&src, &dst).map_err(|e| {
                    Error::io(format!("Failed restoring linked file {}: {e}", item.path))
                })?;
            }
        } else {
            fs::copy(&src, &dst)
                .map_err(|e| Error::io(format!("Failed copying alias file {}: {e}", item.path)))?;
        }
        let cost = if links && item.hardlink == Some(true) {
            0
        } else {
            item.size
        };
        progress("Restoring shared content", &item.path, cost)?;
    }
    Ok(())
}

/// The SHA-256 of a file on disk.
fn sha256_of(path: &Path) -> Result<String> {
    let mut file = File::open(path)
        .map_err(|e| Error::io(format!("Failed to open {}: {e}", path.display())))?;
    let checked = hash_stream(
        &mut file,
        u64::MAX,
        &path.display().to_string(),
        &mut |_| Ok(()),
    )?;
    Ok(checked.sha256)
}

/// Removes what interrupted unpacks left beside the destination: each staging folder (and its
/// lock file) whose lock no running unpack holds. Returns how many folders it removed.
pub fn clean_interrupted_unpacks(parent: &Path) -> usize {
    let Ok(list) = fs::read_dir(parent) else {
        return 0;
    };
    let mut removed = 0;
    for entry in list.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(id) = name.strip_prefix(STAGING_PREFIX) else {
            continue;
        };
        let id = id.strip_suffix(".lock").unwrap_or(id);
        if id.len() != 16 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let lock_path = parent.join(format!("{STAGING_PREFIX}{id}.lock"));
        let Ok(lock) = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
        else {
            continue;
        };
        if !try_lock(&lock).unwrap_or(false) {
            continue;
        }
        let staging = parent.join(format!("{STAGING_PREFIX}{id}"));
        if staging.is_dir() && fs::remove_dir_all(&staging).is_ok() {
            removed += 1;
        }
        drop(lock);
        if !staging.exists() {
            let _ = fs::remove_file(&lock_path);
        }
    }
    removed
}
