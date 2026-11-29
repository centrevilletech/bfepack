// SPDX-License-Identifier: GPL-3.0-only
//! Opening a pack: every check the app makes before it writes anything.
//!
//! Extracted from Battlefront Eternal (`rust/bfe-desktop/src/pack.rs`, `read_pack`,
//! `read_index`, `check_section`).

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek};
use std::path::Path;

use serde::Serialize;
use serde_json::Value;

use crate::error::{Error, Result};
use crate::manifest::{
    safe_path_for, validate_manifest, Game, Manifest, PackIndex, ARCHIVE_FORMAT,
    ARCHIVE_FORMAT_SWBF2, MANIFEST_NAME, MAX_BYTES, MAX_FILES, MAX_MANIFEST, PACK_FORMAT,
    PACK_VERSION,
};
use crate::zip::{read_entry_bytes, read_zip_entries, stream_len, ZipEntry};

const INVALID: &str = "Unsupported or invalid content export";
const NEWER: &str = "This file was saved by a newer version of Battlefront Eternal. Update Battlefront Eternal, then import it again.";
const MISMATCH: &str = "Archive files do not match the manifest";

/// The most games one pack may hold: each game once.
const MAX_GAMES: usize = Game::ALL.len();

/// One game's part of a pack, checked.
#[derive(Debug, Clone)]
pub struct Section {
    /// The game.
    pub game: Game,
    /// The folder its entries are under (`swbf2/`), empty in a one-game pack.
    pub prefix: String,
    /// Its manifest.
    pub manifest: Manifest,
    /// Its bytes as plain files, aliases included: what a copy without links needs.
    pub total: u64,
    /// Its stored bytes: what an import with hard links needs.
    pub stored: u64,
}

impl Section {
    /// The entry name of one of the game's files.
    pub fn entry_name(&self, path: &str) -> String {
        format!("{}{path}", self.prefix)
    }
}

/// An opened pack: its directory and its games, every check passed. Nothing has been written.
pub struct Pack<R> {
    pub(crate) reader: R,
    pub(crate) len: u64,
    pub(crate) entries: BTreeMap<String, ZipEntry>,
    pub(crate) sections: Vec<Section>,
    pub(crate) index: Option<PackIndex>,
    /// Where the pack file is, when it was opened by path: an unpack never replaces the folder
    /// holding it.
    pub(crate) source: Option<std::path::PathBuf>,
}

impl Pack<File> {
    /// Opens and checks the pack at `path`.
    pub fn open(path: &Path) -> Result<Self> {
        let file = File::open(path)
            .map_err(|e| Error::io(format!("Failed to open archive {}: {e}", path.display())))?;
        let mut pack = Self::read(file)?;
        pack.source = crate::fsutil::physical(path).ok();
        Ok(pack)
    }
}

impl<R: Read + Seek> Pack<R> {
    /// Checks a pack read from `reader`: every entry's kind, method and extent, the manifest or
    /// index, every game's manifest, and that the stored entries are exactly the files the
    /// manifests store.
    pub fn read(mut reader: R) -> Result<Self> {
        let len = stream_len(&mut reader)?;
        let entries = read_zip_entries(&mut reader, len, MAX_FILES * MAX_GAMES + 1 + MAX_GAMES)?;
        for entry in entries.values() {
            // Only regular files: the high half of the external attributes is the Unix mode.
            let kind = (entry.external_attrs >> 16) & 0o170000;
            if kind != 0 && kind != 0o100000 {
                return Err(Error::refused(
                    "Only regular files are allowed in content exports",
                ));
            }
            if entry.flags & 1 != 0 {
                return Err(Error::refused(
                    "Encrypted content exports are not supported",
                ));
            }
            if entry.method != 0 && entry.method != 8 {
                return Err(Error::refused(format!(
                    "Unsupported archive compression method for {}",
                    entry.name
                )));
            }
            // A stored entry is as long as its file, and no entry reaches past the end.
            let inside = entry
                .offset
                .checked_add(entry.compressed_size)
                .is_some_and(|end| end <= len);
            if (entry.method == 0 && entry.compressed_size != entry.size) || !inside {
                return Err(Error::refused(format!(
                    "Archive entry is out of bounds: {}",
                    entry.name
                )));
            }
        }
        let top = entries.get(MANIFEST_NAME).ok_or_else(|| {
            Error::refused("This file is not a Battlefront Eternal content export")
        })?;
        let raw = read_entry_bytes(&mut reader, len, top, MAX_MANIFEST)?;
        let value: Value = serde_json::from_slice(&raw).map_err(|_| Error::refused(INVALID))?;
        let format = value.get("format").and_then(Value::as_str).unwrap_or("");
        let mut index = None;
        let sections = if format == PACK_FORMAT {
            let (read, sections) = read_index(&mut reader, len, &entries, value)?;
            index = Some(read);
            sections
        } else if format == ARCHIVE_FORMAT || format == ARCHIVE_FORMAT_SWBF2 {
            let manifest: Manifest =
                serde_json::from_value(value).map_err(|_| Error::refused(INVALID))?;
            let game = manifest.game().ok_or_else(|| Error::refused(INVALID))?;
            let section = check_section(&entries, String::new(), manifest, game)?;
            // Every entry but the manifest is one of the game's stored files.
            if entries.len() - 1 != section.manifest.stored_files().count() {
                return Err(Error::refused(MISMATCH));
            }
            vec![section]
        } else if format.starts_with("battlefront-eternal") {
            return Err(Error::refused(NEWER));
        } else {
            return Err(Error::refused(INVALID));
        };
        let mut bytes = 0u64;
        for section in &sections {
            bytes = bytes.saturating_add(section.total);
        }
        if bytes > MAX_BYTES {
            return Err(Error::refused("Content export is too large"));
        }
        Ok(Self {
            reader,
            len,
            entries,
            sections,
            index,
            source: None,
        })
    }

    /// The games, in pack order.
    pub fn sections(&self) -> &[Section] {
        &self.sections
    }

    /// The index of a pack of several games; `None` for a one-game pack.
    pub fn index(&self) -> Option<&PackIndex> {
        self.index.as_ref()
    }

    /// The archive's directory, by entry name.
    pub fn entries(&self) -> &BTreeMap<String, ZipEntry> {
        &self.entries
    }

    /// The archive's size in bytes.
    pub fn archive_len(&self) -> u64 {
        self.len
    }

    /// The bytes of a game's preparation record, if the pack holds one.
    pub(crate) fn record_bytes(&mut self, section: usize) -> Option<Vec<u8>> {
        let section = &self.sections[section];
        let record = section
            .manifest
            .files
            .iter()
            .find(|f| f.path == section.game.record_file())?;
        let path = record.link_to.as_deref().unwrap_or(&record.path);
        let entry = self.entries.get(&section.entry_name(path))?;
        read_entry_bytes(&mut self.reader, self.len, entry, MAX_MANIFEST).ok()
    }

    /// What the pack holds, as `info` shows it.
    pub fn info(&mut self) -> PackInfo {
        let mut games = Vec::new();
        for i in 0..self.sections.len() {
            let record = self
                .record_bytes(i)
                .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
                .map(|v| PreparedInfo::from_record(&v));
            let s = &self.sections[i];
            let stored_files = s.manifest.stored_files().count();
            games.push(GameInfo {
                game: s.game,
                title: s.game.title(),
                files: s.manifest.files.len(),
                stored_files,
                aliases: s.manifest.files.len() - stored_files,
                bytes: s.total,
                stored: s.stored,
                maps: s.manifest.maps(),
                created: s.manifest.created.clone(),
                source_fingerprints: s.manifest.source.as_ref().map_or(0, |src| src.files.len()),
                prepared: record,
            });
        }
        let (format, version, created) = match &self.index {
            Some(index) => (index.format.clone(), index.version, index.created.clone()),
            None => {
                let m = &self.sections[0].manifest;
                (m.format.clone(), m.version, m.created.clone())
            }
        };
        PackInfo {
            format,
            version,
            several: self.index.is_some(),
            created,
            archive_bytes: self.len,
            entries: self.entries.len(),
            games,
        }
    }
}

/// The games of a pack of several games, each checked as a one-game pack under its folder.
fn read_index<R: Read + Seek>(
    reader: &mut R,
    len: u64,
    entries: &BTreeMap<String, ZipEntry>,
    value: Value,
) -> Result<(PackIndex, Vec<Section>)> {
    let newer = value
        .get("version")
        .and_then(Value::as_u64)
        .is_some_and(|v| v > PACK_VERSION.into());
    if newer {
        return Err(Error::refused(NEWER));
    }
    let index: PackIndex = serde_json::from_value(value).map_err(|_| Error::refused(INVALID))?;
    if index.version != PACK_VERSION || index.games.is_empty() || index.games.len() > MAX_GAMES {
        return Err(Error::refused(INVALID));
    }
    let mut sections: Vec<Section> = Vec::new();
    for game in &index.games {
        let Some(family) = Game::ALL.into_iter().find(|g| g.as_str() == game.family) else {
            return Err(Error::refused(format!(
                "This file holds a game this version of Battlefront Eternal does not know ({}). Update Battlefront Eternal, then import it again.",
                game.family
            )));
        };
        if sections.iter().any(|s| s.game == family) {
            return Err(Error::refused(INVALID));
        }
        let prefix = format!("{}/", family.as_str());
        let entry = entries
            .get(&format!("{prefix}{MANIFEST_NAME}"))
            .ok_or_else(|| Error::refused(INVALID))?;
        let raw = read_entry_bytes(reader, len, entry, MAX_MANIFEST)?;
        let manifest: Manifest =
            serde_json::from_slice(&raw).map_err(|_| Error::refused(INVALID))?;
        if manifest.game() != Some(family) {
            return Err(Error::refused(INVALID));
        }
        let section = check_section(entries, prefix, manifest, family)?;
        if section.manifest.files.len() != game.files
            || section.total != game.bytes
            || section.stored != game.stored
        {
            return Err(Error::refused(MISMATCH));
        }
        sections.push(section);
    }
    // The index and the games' folders are the whole archive.
    let mut counted = 1usize;
    for section in &sections {
        counted += section.manifest.stored_files().count() + 1;
    }
    if counted != entries.len() {
        return Err(Error::refused(MISMATCH));
    }
    for name in entries.keys() {
        if name != MANIFEST_NAME && !sections.iter().any(|s| name.starts_with(&s.prefix)) {
            return Err(Error::refused(MISMATCH));
        }
    }
    Ok((index, sections))
}

/// Checks one game's manifest and the entries under `prefix`: every entry a safe path of the
/// game's content, every stored file present at its size, aliases only of stored files.
fn check_section(
    entries: &BTreeMap<String, ZipEntry>,
    prefix: String,
    manifest: Manifest,
    game: Game,
) -> Result<Section> {
    let total = validate_manifest(&manifest, game)?;
    let own_manifest = format!("{prefix}{MANIFEST_NAME}");
    for name in entries.keys() {
        if *name == own_manifest || (prefix.is_empty() && name == MANIFEST_NAME) {
            continue;
        }
        if let Some(path) = name.strip_prefix(prefix.as_str()) {
            safe_path_for(path, true, game)?;
        }
    }
    let mut stored = 0u64;
    for record in manifest.stored_files() {
        let present = entries
            .get(&format!("{prefix}{}", record.path))
            .is_some_and(|e| e.size == record.size);
        if !present {
            return Err(Error::refused(MISMATCH));
        }
        stored = stored.saturating_add(record.size);
    }
    Ok(Section {
        game,
        prefix,
        manifest,
        total,
        stored,
    })
}

/// What a pack holds.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackInfo {
    /// The top entry's format name.
    pub format: String,
    /// The top entry's version.
    pub version: u32,
    /// Whether it is a pack of several games (an index at the top).
    pub several: bool,
    /// When it was made.
    pub created: Option<String>,
    /// The archive's size.
    pub archive_bytes: u64,
    /// Entries in the archive's directory.
    pub entries: usize,
    /// The games.
    pub games: Vec<GameInfo>,
}

/// One game of a pack.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameInfo {
    /// The game's id.
    pub game: Game,
    /// The game's name.
    pub title: &'static str,
    /// Records in its manifest.
    pub files: usize,
    /// Records stored with bytes of their own.
    pub stored_files: usize,
    /// Records that share another file's bytes.
    pub aliases: usize,
    /// Its bytes as plain files.
    pub bytes: u64,
    /// Its bytes as stored.
    pub stored: u64,
    /// Its prepared maps.
    pub maps: Vec<String>,
    /// When its manifest was written.
    pub created: Option<String>,
    /// Original game files fingerprinted in the manifest.
    pub source_fingerprints: usize,
    /// What its preparation record says, when it has one that parses.
    pub prepared: Option<PreparedInfo>,
}

/// The versions a preparation record names, which decide whether an app version uses the
/// content as it is or prepares it again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparedInfo {
    /// Record format version.
    pub version: Option<u64>,
    /// Map preparation version.
    pub map_import_version: Option<u64>,
    /// Side preparation version.
    pub muzzle_version: Option<u64>,
    /// Shared content version.
    pub common_version: Option<u64>,
    /// 2005 preparation generation.
    pub swbf2_version: Option<u64>,
    /// Whether the preparation finished.
    pub complete: Option<bool>,
}

impl PreparedInfo {
    fn from_record(value: &Value) -> Self {
        let num = |key: &str| value.get(key).and_then(Value::as_u64);
        Self {
            version: num("version"),
            map_import_version: num("mapImportVersion"),
            muzzle_version: num("muzzleVersion"),
            common_version: num("commonVersion"),
            swbf2_version: num("swbf2Version"),
            complete: value.get("complete").and_then(Value::as_bool),
        }
    }
}
