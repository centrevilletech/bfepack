// SPDX-License-Identifier: GPL-3.0-only
//! The games, the manifest and index records, and the rules every path and record must pass.
//!
//! Extracted from Battlefront Eternal (`rust/bfe-desktop/src/archive.rs`, `pack.rs` and
//! `swbf2_tree.rs`, `rust/content/src/layout.rs`, `rust/bfe-family/src/lib.rs`). The checks
//! are the app's, in the app's order, with the app's messages.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// Name of the manifest entry of a one-game pack, and of the index entry of a pack of several
/// games. Each game of a pack of several games also has its manifest under its folder.
pub const MANIFEST_NAME: &str = "bfe-content-manifest.json";

/// The receipt an import writes into each game's folder: the game's manifest as read.
pub const RECEIPT_NAME: &str = ".bfe-import.json";

/// Format name of a one-game pack of the 2004 game.
pub const ARCHIVE_FORMAT: &str = "battlefront-eternal-content";

/// Format name of a one-game pack of the 2005 game.
pub const ARCHIVE_FORMAT_SWBF2: &str = "battlefront-eternal-swbf2-content";

/// Version of the one-game manifest.
pub const ARCHIVE_VERSION: u32 = 1;

/// Format name of the index of a pack of several games.
pub const PACK_FORMAT: &str = "battlefront-eternal-content-pack";

/// Version of the index of a pack of several games. Version 1 is the one-game pack.
pub const PACK_VERSION: u32 = 2;

/// The most files one game's manifest may list.
pub const MAX_FILES: usize = 300_000;

/// The most bytes (as plain files) one pack may hold: 256 GiB.
pub const MAX_BYTES: u64 = 256 * 1024 * 1024 * 1024;

/// The largest manifest, index or preparation record a reader reads: 64 MiB.
pub const MAX_MANIFEST: u64 = 64 * 1024 * 1024;

/// The 2005 game's marker file, at the top of its prepared folder.
pub const SWBF2_MARKER_FILE: &str = ".bfe-family.json";

/// The marker's content.
pub const SWBF2_MARKER_BODY: &str = "{\n  \"family\": \"swbf2\",\n  \"format\": 1\n}\n";

/// The 2004 game's preparation record, at the top of its prepared folder.
pub const SWBF1_PREPARE_STATE_FILE: &str = ".prepare.json";

/// The 2005 game's preparation record, at the top of its prepared folder.
pub const SWBF2_PREPARE_STATE_FILE: &str = ".prepare-swbf2.json";

/// The 2005 folder's machinery at its top: never prepared content, never packed, refused in a
/// pack. Temporary marker files (`.bfe-family.json.*.tmp`) belong here too.
pub const SWBF2_BOOKKEEPING: &[&str] = &[
    ".prepare.lock",
    ".locks",
    SWBF2_MARKER_FILE,
    RECEIPT_NAME,
    ".prepare-swbf2.tmp",
    ".prepare.tmp",
];

/// The top folders of prepared 2004 content.
const CONTENT_ROOTS: &[&str] = &["common", "sides", "maps", "audio"];

/// A game whose prepared content a pack can hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Game {
    /// Star Wars: Battlefront (2004).
    #[serde(rename = "swbf1")]
    Swbf1,
    /// Star Wars: Battlefront II (2005).
    #[serde(rename = "swbf2")]
    Swbf2,
}

impl Game {
    /// Every game, in pack order.
    pub const ALL: [Game; 2] = [Game::Swbf1, Game::Swbf2];

    /// The game's id in a pack (`swbf1`, `swbf2`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Game::Swbf1 => "swbf1",
            Game::Swbf2 => "swbf2",
        }
    }

    /// The name a player knows the game by.
    pub const fn title(self) -> &'static str {
        match self {
            Game::Swbf1 => "Battlefront (2004)",
            Game::Swbf2 => "Battlefront II (2005)",
        }
    }

    /// The format name of the game's one-game manifest.
    pub const fn archive_format(self) -> &'static str {
        match self {
            Game::Swbf1 => ARCHIVE_FORMAT,
            Game::Swbf2 => ARCHIVE_FORMAT_SWBF2,
        }
    }

    /// The game's preparation record, at the top of its folder.
    pub const fn record_file(self) -> &'static str {
        match self {
            Game::Swbf1 => SWBF1_PREPARE_STATE_FILE,
            Game::Swbf2 => SWBF2_PREPARE_STATE_FILE,
        }
    }

    /// The game's folder inside a content folder: the content folder itself for the 2004 game,
    /// `swbf2/.content` for the 2005 game.
    pub fn dir_in(self, root: &std::path::Path) -> std::path::PathBuf {
        match self {
            Game::Swbf1 => root.to_path_buf(),
            Game::Swbf2 => root.join("swbf2").join(".content"),
        }
    }

    /// A game by its id (`swbf1`, `swbf2`, any case) or its year (`2004`, `2005`).
    pub fn parse(text: &str) -> Option<Game> {
        let text = text.trim();
        if text == "2004" {
            return Some(Game::Swbf1);
        }
        if text == "2005" {
            return Some(Game::Swbf2);
        }
        Game::ALL
            .into_iter()
            .find(|g| text.eq_ignore_ascii_case(g.as_str()))
    }
}

impl fmt::Display for Game {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One file of a game's manifest.
///
/// The field order is the app's: `path`, `size`, `mtime`, then `linkTo` and `hardlink` for an
/// alias, and `sha256` last. A source fingerprint record carries only `path`, `size` and
/// `sha256`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestFile {
    /// Forward-slash path inside the game's folder.
    pub path: String,
    /// The file's size in bytes.
    pub size: u64,
    /// Modification time in milliseconds since 1970 (restored on import).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mtime: Option<f64>,
    /// For an alias: the stored file whose bytes it shares.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_to: Option<String>,
    /// For an alias: `true` for a hard link, `false` for a name differing only in case.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hardlink: Option<bool>,
    /// Lowercase hex SHA-256 of the file's bytes.
    pub sha256: String,
}

/// Fingerprints of the original game's `.lvl` files the content was prepared from, so a copy of
/// the game on another computer can be matched to the content later.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceReceipt {
    /// Always `GameData`.
    pub base: String,
    /// The `.lvl` files, relative to `GameData`.
    pub files: Vec<ManifestFile>,
}

/// A game's manifest (`bfe-content-manifest.json`). Unknown members are ignored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    /// [`ARCHIVE_FORMAT`] or [`ARCHIVE_FORMAT_SWBF2`].
    pub format: String,
    /// [`ARCHIVE_VERSION`].
    pub version: u32,
    /// When the pack was made (`YYYY-MM-DDTHH:MM:SS.mmmZ`).
    #[serde(default, alias = "createdAt", skip_serializing_if = "Option::is_none")]
    pub created: Option<String>,
    /// The original game's fingerprints, or `null`.
    #[serde(default)]
    pub source: Option<SourceReceipt>,
    /// Every file: stored files and aliases.
    pub files: Vec<ManifestFile>,
}

impl Manifest {
    /// The game named by [`Self::format`].
    pub fn game(&self) -> Option<Game> {
        Game::ALL
            .into_iter()
            .find(|g| g.archive_format() == self.format)
    }

    /// The stored files: every record that is not an alias.
    pub fn stored_files(&self) -> impl Iterator<Item = &ManifestFile> {
        self.files.iter().filter(|f| f.link_to.is_none())
    }

    /// The map folders the manifest carries (`maps/<id>/map.json`), sorted.
    pub fn maps(&self) -> Vec<String> {
        let mut maps: Vec<String> = self
            .files
            .iter()
            .filter(|f| is_map_record(&f.path))
            .filter_map(|f| f.path.split('/').nth(1).map(str::to_string))
            .collect();
        maps.sort();
        maps.dedup();
        maps
    }
}

/// The index at the top of a pack of several games.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackIndex {
    /// [`PACK_FORMAT`].
    pub format: String,
    /// [`PACK_VERSION`].
    pub version: u32,
    /// When the pack was made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<String>,
    /// The games, in pack order.
    pub games: Vec<PackIndexGame>,
}

/// One game of a pack's index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackIndexGame {
    /// The game's id (`swbf1`, `swbf2`).
    pub family: String,
    /// Records in the game's manifest.
    pub files: usize,
    /// The game's bytes as plain files, aliases included.
    pub bytes: u64,
    /// The game's bytes as stored, each shared file once.
    pub stored: u64,
}

/// Checks a path inside a game's folder: at most 1024 bytes; no backslash, colon or control
/// character; no empty, `.` or `..` part; no part ending in a dot or space; no Windows device
/// name (`con`, `prn`, `aux`, `nul`, `com1`..`com9`, `lpt1`..`lpt9`, with any extension). With
/// `content_only`, the path must also be one prepared 2004 content can hold: under `common/`,
/// `sides/`, `maps/` or `audio/`, or `.prepare.json`.
///
/// Returns the path's parts.
pub fn safe_path(name: &str, content_only: bool) -> Result<Vec<String>> {
    if name.len() > 1024
        || name
            .chars()
            .any(|c| (c as u32) <= 0x1f || c == '\\' || c == ':')
    {
        return Err(Error::refused("Invalid archive path"));
    }
    let unsafe_path = || Error::refused(format!("Unsafe archive path: {name}"));
    let parts: Vec<&str> = name.split('/').collect();
    for part in &parts {
        if part.is_empty() || *part == "." || *part == ".." {
            return Err(unsafe_path());
        }
        if part.ends_with('.') || part.ends_with(' ') {
            return Err(unsafe_path());
        }
        let stem = part.split('.').next().unwrap_or("").to_ascii_lowercase();
        let reserved = matches!(stem.as_str(), "con" | "prn" | "aux" | "nul")
            || ((stem.starts_with("com") || stem.starts_with("lpt"))
                && stem.len() == 4
                && stem.as_bytes()[3].is_ascii_digit()
                && stem.as_bytes()[3] != b'0');
        if reserved {
            return Err(unsafe_path());
        }
    }
    if content_only
        && name != SWBF1_PREPARE_STATE_FILE
        && !(CONTENT_ROOTS.contains(&parts[0]) && parts.len() > 1)
    {
        return Err(Error::refused(format!("Not prepared game content: {name}")));
    }
    Ok(parts.into_iter().map(str::to_string).collect())
}

/// Temporary files left by an interrupted publication of the 2005 marker.
pub(crate) fn is_marker_leftover(name: &str) -> bool {
    name.starts_with(".bfe-family.json.") && name.ends_with(".tmp")
}

/// Whether a top-level name of a 2005 folder is its machinery, without regard to case.
pub fn is_swbf2_bookkeeping(name: &str) -> bool {
    SWBF2_BOOKKEEPING
        .iter()
        .any(|b| b.eq_ignore_ascii_case(name))
        || is_marker_leftover(&name.to_ascii_lowercase())
}

/// Whether a path may be restored into a 2005 folder: the record, or a safe path whose first
/// part is not the folder's machinery, not a record name and not the manifest's name.
pub fn swbf2_entry_ok(name: &str) -> bool {
    if name == SWBF2_PREPARE_STATE_FILE {
        return true;
    }
    match safe_path(name, false) {
        Ok(parts) => {
            !is_swbf2_bookkeeping(&parts[0])
                && !parts[0].eq_ignore_ascii_case(SWBF2_PREPARE_STATE_FILE)
                && !parts[0].eq_ignore_ascii_case(SWBF1_PREPARE_STATE_FILE)
                && !(parts.len() == 1 && parts[0].eq_ignore_ascii_case(MANIFEST_NAME))
        }
        Err(_) => false,
    }
}

/// [`safe_path`] with the content rule of `game`: for the 2004 game the four folders and its
/// record, for the 2005 game [`swbf2_entry_ok`].
pub fn safe_path_for(name: &str, content_only: bool, game: Game) -> Result<Vec<String>> {
    if game == Game::Swbf1 {
        return safe_path(name, content_only);
    }
    let parts = safe_path(name, false)?;
    if content_only && !swbf2_entry_ok(name) {
        return Err(Error::refused(format!("Not prepared game content: {name}")));
    }
    Ok(parts)
}

/// `maps/<id>/map.json`: the file that proves a playable prepared map.
fn is_map_record(path: &str) -> bool {
    let mut parts = path.split('/');
    parts.next() == Some("maps")
        && parts.next().is_some_and(|id| !id.is_empty())
        && parts.next() == Some("map.json")
        && parts.next().is_none()
}

/// 64 lowercase hex digits.
pub(crate) fn valid_sha256(sha: &str) -> bool {
    sha.len() == 64
        && sha
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

/// Checks a game's manifest and returns its bytes as plain files: the game and version, 1 to
/// [`MAX_FILES`] records, every path safe for the game, no duplicate path, names differing only
/// in case only as aliases of each other, every checksum well formed, at most [`MAX_BYTES`],
/// every alias pointing at a stored file (not another alias, not itself) with the same size and
/// checksum, `common/common.json` and at least one map present, and a well-formed source
/// fingerprint.
pub fn validate_manifest(manifest: &Manifest, game: Game) -> Result<u64> {
    const INVALID: &str = "Unsupported or invalid content export";
    if manifest.game() != Some(game)
        || manifest.version != ARCHIVE_VERSION
        || manifest.files.is_empty()
        || manifest.files.len() > MAX_FILES
    {
        return Err(Error::refused(INVALID));
    }
    let mut bytes = 0u64;
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
    let mut folded: BTreeMap<String, usize> = BTreeMap::new();
    for (i, file) in manifest.files.iter().enumerate() {
        safe_path_for(&file.path, true, game)?;
        let key = file.path.to_lowercase();
        if seen.contains_key(file.path.as_str()) {
            return Err(Error::refused(format!(
                "Duplicate archive path: {}",
                file.path
            )));
        }
        seen.insert(&file.path, i);
        if let Some(&prev) = folded.get(&key) {
            let prev = &manifest.files[prev];
            let alias = file.link_to.as_deref() == Some(prev.path.as_str())
                && file.sha256 == prev.sha256
                && file.size == prev.size;
            if !alias {
                return Err(Error::refused(format!(
                    "Conflicting case variants: {}",
                    file.path
                )));
            }
        } else {
            folded.insert(key, i);
        }
        if !valid_sha256(&file.sha256) {
            return Err(Error::refused(format!(
                "Invalid checksum record: {}",
                file.path
            )));
        }
        bytes = bytes.saturating_add(file.size);
        if bytes > MAX_BYTES {
            return Err(Error::refused("Content export is too large"));
        }
    }
    for (i, file) in manifest.files.iter().enumerate() {
        let Some(link) = &file.link_to else {
            continue;
        };
        safe_path_for(link, true, game)?;
        let valid = seen.get(link.as_str()).is_some_and(|&t| {
            let target = &manifest.files[t];
            target.link_to.is_none()
                && t != i
                && target.sha256 == file.sha256
                && target.size == file.size
        });
        if !valid {
            return Err(Error::refused(format!(
                "Invalid content alias: {}",
                file.path
            )));
        }
    }
    if !seen.contains_key("common/common.json")
        || !manifest.files.iter().any(|f| is_map_record(&f.path))
    {
        return Err(Error::refused("Export has no playable prepared maps"));
    }
    if let Some(source) = &manifest.source {
        if source.base != "GameData" || source.files.len() > MAX_FILES {
            return Err(Error::refused("Invalid source fingerprint"));
        }
        for file in &source.files {
            safe_path(&file.path, false)?;
            if !valid_sha256(&file.sha256) {
                return Err(Error::refused("Invalid source checksum"));
            }
        }
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_refuse_traversal_and_device_names() {
        for ok in [
            "maps/zz9/map.json",
            ".prepare.json",
            "common/hud/zz.json",
            "maps/zz9/com10.bin",
        ] {
            assert!(safe_path(ok, false).is_ok(), "{ok}");
        }
        for bad in [
            "../zz",
            "maps/../zz",
            "maps//zz",
            "/maps/zz",
            "maps/zz/",
            r"maps\zz",
            "maps/zz:stream",
            "CON",
            "con.txt",
            "maps/NUL",
            "maps/com1/x",
            "maps/lpt9.json",
            "maps/zz./x",
            "maps/zz /x",
            "maps/./x",
            "C:/maps/x",
            "maps/\u{1}x",
        ] {
            assert!(safe_path(bad, false).is_err(), "{bad}");
        }
        assert!(safe_path("elsewhere/zz.bin", true).is_err());
        assert!(safe_path("maps", true).is_err());
        assert!(safe_path("maps/zz9/map.json", true).is_ok());
        assert!(safe_path(&"a".repeat(1025), false).is_err());
    }

    #[test]
    fn swbf2_paths_refuse_the_folder_machinery() {
        for ok in [
            ".prepare-swbf2.json",
            "scripts/zz.json",
            "missions.json",
            "maps/zz/map.json",
        ] {
            assert!(safe_path_for(ok, true, Game::Swbf2).is_ok(), "{ok}");
        }
        for bad in [
            ".prepare.lock",
            ".LOCKS/x",
            ".bfe-family.json",
            ".bfe-family.json.12.tmp",
            ".bfe-import.json",
            ".prepare.json",
            ".Prepare-SWBF2.json/x",
            "bfe-content-manifest.json",
            ".prepare.tmp",
        ] {
            assert!(safe_path_for(bad, true, Game::Swbf2).is_err(), "{bad}");
        }
    }

    #[test]
    fn games_parse_by_id_and_year() {
        assert_eq!(Game::parse("SWBF2"), Some(Game::Swbf2));
        assert_eq!(Game::parse("2004"), Some(Game::Swbf1));
        assert_eq!(Game::parse("swbf3"), None);
    }
}
