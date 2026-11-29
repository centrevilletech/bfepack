// SPDX-License-Identifier: GPL-3.0-only
//! Making a pack from a prepared content folder, byte for byte as the app exports one.
//!
//! Extracted from Battlefront Eternal (`rust/bfe-desktop/src/archive.rs`, `plan_game_export`,
//! `write_archive`, `write_game_files`, `list_content_files`, `source_manifest`;
//! `rust/bfe-desktop/src/pack.rs`, `export_pack_with_progress`;
//! `rust/bfe-desktop/src/swbf2_tree.rs`, `locate` and `content_files`).
//!
//! The app also checks the content against the versions of the preparation tools it ships
//! with. This tool ships no tools: it packs content whose preparation record says it finished,
//! and the app that imports the pack decides whether its version plays it as it is.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufWriter, Read};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{Error, Result};
use crate::fsutil::{
    check_disk_space_with, hardlink_key, identity, outside_prepared_content, physical,
    random_hex_suffix, try_lock, FileKey,
};
use crate::manifest::{
    is_marker_leftover, safe_path, validate_manifest, Game, Manifest, ManifestFile, PackIndex,
    PackIndexGame, SourceReceipt, ARCHIVE_VERSION, MANIFEST_NAME, MAX_MANIFEST, PACK_FORMAT,
    PACK_VERSION, RECEIPT_NAME, SWBF1_PREPARE_STATE_FILE, SWBF2_BOOKKEEPING,
    SWBF2_PREPARE_STATE_FILE,
};
use crate::read::Pack;
use crate::verify::hash_stream;
use crate::zip::{ZipStoreWriter, CHUNK, MANIFEST_MODE};
use crate::Progress;

/// The top folders of prepared 2004 content, in the order the app walks them.
const CONTENT_ROOTS: &[&str] = &["common", "sides", "maps", "audio"];

/// The preparation tools' lock file at the top of a game's folder.
const LOCK_FILE: &str = ".prepare.lock";

/// How to pack.
#[derive(Debug, Clone, Default)]
pub struct PackOptions {
    /// The games to pack (every game the folder has prepared when empty). One game gives the
    /// one-game pack every app version reads; several give a pack of several games.
    pub games: Vec<Game>,
    /// The time to record (`YYYY-MM-DDTHH:MM:SS.mmmZ`) instead of now. `SOURCE_DATE_EPOCH`
    /// (seconds) is used when this is not set.
    pub created: Option<String>,
    /// Replace an existing destination, when it is empty or a pack itself.
    pub force: bool,
}

/// What a pack holds, as written.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackSummary {
    /// The pack.
    pub path: PathBuf,
    /// Whether it is a pack of several games.
    pub several: bool,
    /// The games.
    pub games: Vec<PackedGame>,
    /// The pack's size.
    pub archive_bytes: u64,
}

/// One game written into a pack.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackedGame {
    /// The game.
    pub game: Game,
    /// Records in its manifest.
    pub files: usize,
    /// Records stored with bytes of their own.
    pub stored_files: usize,
    /// Its bytes as plain files.
    pub bytes: u64,
    /// Its bytes as stored.
    pub stored: u64,
    /// Its maps.
    pub maps: Vec<String>,
}

/// A file of a game's folder: path in the folder, path on disk, size, link identity.
type ContentFile = (String, PathBuf, u64, Option<FileKey>);

/// One game checked, hashed and locked, ready to write.
struct Planned {
    game: Game,
    files: Vec<ContentFile>,
    manifest: Manifest,
    crcs: BTreeMap<String, u32>,
    total: u64,
    stored: u64,
    _lock: Option<File>,
}

/// The preparation record fields that say whether a preparation finished.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecordHead {
    family: Option<String>,
    game: Option<String>,
    complete: Option<bool>,
    failed: Option<Vec<Value>>,
    skipped: Option<Vec<Value>>,
}

/// Where the prepared games of a content folder are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentFolder {
    /// The content folder, every link resolved.
    pub root: PathBuf,
    /// The 2004 game's folder (the root), when it has a record.
    pub swbf1: Option<PathBuf>,
    /// The 2005 game's folder (`swbf2/.content`), when it has a record.
    pub swbf2: Option<PathBuf>,
}

impl ContentFolder {
    /// The folder of `game`, when prepared.
    pub fn dir(&self, game: Game) -> Option<&Path> {
        match game {
            Game::Swbf1 => self.swbf1.as_deref(),
            Game::Swbf2 => self.swbf2.as_deref(),
        }
    }

    /// The prepared games, in pack order.
    pub fn games(&self) -> Vec<Game> {
        Game::ALL
            .into_iter()
            .filter(|g| self.dir(*g).is_some())
            .collect()
    }
}

fn is_plain_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
}

/// Finds the prepared games of `content_dir` the way the app finds them, refusing a folder
/// inside prepared content, the 2005 game's folder itself, and a `swbf2` or `.content` that is
/// a link or a file or holds 2004 content of its own.
pub fn locate(content_dir: &Path) -> Result<ContentFolder> {
    let root = physical(content_dir)
        .map_err(|e| Error::source(format!("{}: {e}", content_dir.display())))?;
    if !fs::symlink_metadata(&root).is_ok_and(|m| m.is_dir()) {
        return Err(Error::source(format!(
            "{} is not a folder.",
            root.display()
        )));
    }
    for ancestor in root.ancestors().skip(1) {
        if crate::fsutil::holds_prepared_tree(ancestor) {
            return Err(Error::source(format!(
                "{} is inside the prepared game content in {}. Choose a content folder outside it.",
                root.display(),
                ancestor.display()
            )));
        }
    }
    if is_plain_file(&root.join(SWBF2_PREPARE_STATE_FILE))
        || root.ends_with(Path::new("swbf2").join(".content"))
    {
        return Err(Error::source(format!(
            "{} is a 2005 game data folder itself. Choose the content folder that holds it.",
            root.display()
        )));
    }
    let swbf1 = is_plain_file(&root.join(SWBF1_PREPARE_STATE_FILE)).then(|| root.clone());
    let container = root.join(Game::Swbf2.as_str());
    let mut swbf2 = None;
    match fs::symlink_metadata(&container) {
        Err(_) => {}
        Ok(meta) if meta.is_dir() => {
            let own = [
                SWBF1_PREPARE_STATE_FILE,
                SWBF2_PREPARE_STATE_FILE,
                "maps",
                "sides",
                "common",
                "audio",
            ]
            .iter()
            .any(|name| fs::symlink_metadata(container.join(name)).is_ok());
            if own {
                return Err(Error::source(format!(
                    "{} holds prepared game content of its own, so it is not the 2005 game's folder.",
                    container.display()
                )));
            }
            let dir = container.join(".content");
            match fs::symlink_metadata(&dir) {
                Err(_) => {}
                Ok(meta) if meta.is_dir() => {
                    if is_plain_file(&dir.join(SWBF2_PREPARE_STATE_FILE)) {
                        swbf2 = Some(dir);
                    }
                }
                Ok(_) => {
                    return Err(Error::source(format!(
                        "{} is a link or a file. The 2005 game's data needs a plain folder there.",
                        dir.display()
                    )))
                }
            }
        }
        Ok(_) => {
            return Err(Error::source(format!(
                "{} is a link or a file. The 2005 game's data needs a plain folder there.",
                container.display()
            )))
        }
    }
    Ok(ContentFolder { root, swbf1, swbf2 })
}

/// Packs the prepared content of `content_dir` into `out` (see [`PackOptions`]). Every game is
/// checked and hashed, and its folder locked against a preparation, before a byte is written;
/// the pack is written to a hidden `.part` file beside `out` and renamed into place at the end.
pub fn create_pack(
    content_dir: &Path,
    out: &Path,
    options: &PackOptions,
    progress: &mut dyn FnMut(&Progress) -> Result<()>,
) -> Result<PackSummary> {
    let created = match &options.created {
        Some(text) => {
            if !valid_timestamp(text) {
                return Err(Error::source(format!(
                    "{text} is not a time of the form 2026-11-29T12:00:00.000Z."
                )));
            }
            text.clone()
        }
        None => iso_timestamp(source_date().unwrap_or_else(std::time::SystemTime::now)),
    };
    let folder = locate(content_dir)?;
    let games: Vec<Game> = if options.games.is_empty() {
        folder.games()
    } else {
        Game::ALL
            .into_iter()
            .filter(|g| options.games.contains(g))
            .collect()
    };
    if games.is_empty() {
        return Err(Error::source(format!(
            "No prepared game content in {}. Choose the content folder that holds .prepare.json (2004) or swbf2/.content (2005).",
            folder.root.display()
        )));
    }
    for game in &games {
        if folder.dir(*game).is_none() {
            return Err(Error::source(format!(
                "{} holds no prepared {} content.",
                folder.root.display(),
                game.title()
            )));
        }
    }
    let out = destination(&folder.root, out, options.force)?;

    let mut planned = Vec::new();
    for game in &games {
        let dir = folder.dir(*game).unwrap_or(&folder.root).to_path_buf();
        planned.push(plan_game(*game, &dir, &created, progress)?);
    }

    let index_bytes = if planned.len() > 1 {
        let index = PackIndex {
            format: PACK_FORMAT.to_string(),
            version: PACK_VERSION,
            created: Some(created.clone()),
            games: planned
                .iter()
                .map(|g| PackIndexGame {
                    family: g.game.as_str().to_string(),
                    files: g.manifest.files.len(),
                    bytes: g.total,
                    stored: g.stored,
                })
                .collect(),
        };
        Some(serde_json::to_vec(&index).map_err(|e| Error::io(e.to_string()))?)
    } else {
        None
    };
    let mut manifests = Vec::new();
    for game in &planned {
        manifests.push(manifest_json(&game.manifest)?);
    }
    let mut needed = index_bytes.as_ref().map_or(0, |b| b.len() as u64);
    for (game, manifest) in planned.iter().zip(&manifests) {
        needed += game.stored + manifest.len() as u64;
    }
    let total: u64 = planned.iter().map(|g| g.stored).sum();
    let several = index_bytes.is_some();
    let archive_bytes = write_archive(&out, needed, &mut |writer| {
        let mut done = 0u64;
        match &index_bytes {
            Some(index) => {
                writer.add_bytes(MANIFEST_NAME, index, MANIFEST_MODE)?;
                for (game, manifest) in planned.iter().zip(&manifests) {
                    let prefix = format!("{}/", game.game.as_str());
                    writer.add_bytes(
                        &format!("{prefix}{MANIFEST_NAME}"),
                        manifest,
                        MANIFEST_MODE,
                    )?;
                    write_game_files(writer, &prefix, game, &mut done, total, progress)?;
                }
            }
            None => {
                writer.add_bytes(MANIFEST_NAME, &manifests[0], MANIFEST_MODE)?;
                write_game_files(writer, "", &planned[0], &mut done, total, progress)?;
            }
        }
        Ok(())
    })?;
    Ok(PackSummary {
        path: out,
        several,
        games: planned
            .iter()
            .map(|g| PackedGame {
                game: g.game,
                files: g.manifest.files.len(),
                stored_files: g.manifest.stored_files().count(),
                bytes: g.total,
                stored: g.stored,
                maps: g.manifest.maps(),
            })
            .collect(),
        archive_bytes,
    })
}

/// Checks where a pack of `root` may be written: never inside the content folder or any
/// prepared content, and over an existing file only when `force` and that file is empty or a
/// pack.
fn destination(root: &Path, out: &Path, force: bool) -> Result<PathBuf> {
    let out = physical(out).map_err(|e| Error::destination(format!("{}: {e}", out.display())))?;
    if out.starts_with(root) {
        return Err(Error::destination(
            "Save the export outside the game data folder",
        ));
    }
    outside_prepared_content(&out)?;
    match fs::symlink_metadata(&out) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(Error::io(format!("{}: {e}", out.display()))),
        Ok(meta) if !meta.is_file() => {
            return Err(Error::destination(
                "The export destination must be a regular file.",
            ))
        }
        Ok(meta) => {
            if !force {
                return Err(Error::destination(format!(
                    "{} already exists. Choose a new file name, or ask to replace it.",
                    out.display()
                )));
            }
            if meta.len() > 0 && Pack::open(&out).is_err() {
                return Err(Error::destination(
                    "The export destination already holds a different file.",
                ));
            }
        }
    }
    Ok(out)
}

/// Finds, checks, locks and hashes one game's prepared content.
fn plan_game(
    game: Game,
    dir: &Path,
    created: &str,
    progress: &mut dyn FnMut(&Progress) -> Result<()>,
) -> Result<Planned> {
    let lock = lock_game(game, dir)?;
    let state = read_record(game, dir)?;
    let files = match game {
        Game::Swbf1 => list_swbf1_files(dir)?,
        Game::Swbf2 => list_swbf2_files(dir)?,
    };
    if files.is_empty() {
        return Err(Error::source(
            "No prepared content files were found to export.",
        ));
    }
    let total: u64 = files.iter().map(|f| f.2).sum();

    // Size, time and hashes of every file; hard links and case variants become aliases of
    // the earliest path.
    let mut records: Vec<ManifestFile> = Vec::new();
    let mut crcs: BTreeMap<String, u32> = BTreeMap::new();
    let mut inodes: BTreeMap<FileKey, usize> = BTreeMap::new();
    let mut cases: BTreeMap<String, usize> = BTreeMap::new();
    let mut done = 0u64;
    for (rel, full, size, key) in &files {
        let changed = || Error::source(format!("Content changed while exporting: {rel}"));
        let meta = fs::symlink_metadata(full).map_err(|_| changed())?;
        if !meta.is_file() || meta.len() != *size {
            return Err(changed());
        }
        let linked = key.and_then(|k| inodes.get(&k).copied());
        let variant = cases.get(&rel.to_lowercase()).copied();
        let original = linked.or(variant);
        let (sha256, crc) = if let Some(index) = linked {
            // A hard link shares its first path's bytes: its hash is copied, not read again.
            done += *size;
            progress(&Progress {
                phase: "Checking content",
                game,
                file: rel,
                done,
                total,
            })?;
            (records[index].sha256.clone(), 0)
        } else {
            let mut source = File::open(full)
                .map_err(|e| Error::io(format!("Failed opening {}: {e}", full.display())))?;
            let checked = hash_stream(&mut source, u64::MAX, rel, &mut |chunk| {
                done += chunk.len() as u64;
                progress(&Progress {
                    phase: "Checking content",
                    game,
                    file: rel,
                    done,
                    total,
                })
            })?;
            (checked.sha256, checked.crc)
        };
        let mut record = ManifestFile {
            path: rel.clone(),
            size: *size,
            mtime: mtime_ms(&meta),
            link_to: None,
            hardlink: None,
            sha256,
        };
        if let Some(index) = original {
            let target = &records[index];
            record.link_to = Some(
                target
                    .link_to
                    .clone()
                    .unwrap_or_else(|| target.path.clone()),
            );
            record.hardlink = Some(linked.is_some());
        } else {
            if let Some(key) = key {
                inodes.insert(*key, records.len());
            }
            cases.insert(rel.to_lowercase(), records.len());
            crcs.insert(rel.clone(), crc);
        }
        records.push(record);
    }
    let manifest = Manifest {
        format: game.archive_format().to_string(),
        version: ARCHIVE_VERSION,
        created: Some(created.to_string()),
        source: source_manifest(dir, state.game.as_deref()),
        files: records,
    };
    validate_manifest(&manifest, game)?;
    let stored = manifest.stored_files().map(|f| f.size).sum();
    Ok(Planned {
        game,
        files,
        manifest,
        crcs,
        total,
        stored,
        _lock: lock,
    })
}

/// Takes the preparation tools' lock on the game's folder, so no preparation changes it while
/// it is packed: the 2005 folder's lock is made when missing, as the app makes it; the 2004
/// folder's is taken when it is there.
fn lock_game(game: Game, dir: &Path) -> Result<Option<File>> {
    let path = dir.join(LOCK_FILE);
    let file = match fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() => fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|e| Error::io(format!("Failed to open {}: {e}", path.display())))?,
        Ok(_) => {
            return Err(Error::source(format!(
                "{} is not a plain file.",
                path.display()
            )))
        }
        Err(_) if game == Game::Swbf1 => return Ok(None),
        Err(_) => fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|e| Error::io(format!("Failed to create {}: {e}", path.display())))?,
    };
    match try_lock(&file) {
        Ok(true) => Ok(Some(file)),
        Ok(false) => Err(Error::source(format!(
            "A preparation is running in {}. Pack it when the preparation has finished.",
            dir.display()
        ))),
        Err(e) => Err(Error::io(format!("Failed to lock {}: {e}", path.display()))),
    }
}

/// Reads the game's preparation record and refuses one that did not finish.
fn read_record(game: Game, dir: &Path) -> Result<RecordHead> {
    let path = dir.join(game.record_file());
    let incomplete = || {
        Error::source(format!(
            "Prepared {} content in {} is incomplete or outdated; prepare it again before exporting.",
            game.title(),
            dir.display()
        ))
    };
    let raw = fs::read(&path).map_err(|_| incomplete())?;
    let head: RecordHead = serde_json::from_slice(&raw).map_err(|_| incomplete())?;
    let finished = match game {
        Game::Swbf1 => {
            head.complete == Some(true)
                && head.failed.as_ref().is_some_and(Vec::is_empty)
                && head.skipped.as_ref().is_some_and(Vec::is_empty)
        }
        Game::Swbf2 => {
            head.family.as_deref() == Some(Game::Swbf2.as_str()) && head.complete == Some(true)
        }
    };
    if !finished {
        return Err(incomplete());
    }
    Ok(head)
}

/// What a folder entry is, without following a link.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    File,
    Dir,
    Link,
    Other,
}

fn kind_of(file_type: fs::FileType) -> Kind {
    if file_type.is_symlink() {
        Kind::Link
    } else if file_type.is_dir() {
        Kind::Dir
    } else if file_type.is_file() {
        Kind::File
    } else {
        Kind::Other
    }
}

/// A folder's entries and their kinds, sorted by name.
fn list(dir: &Path) -> Result<Vec<(std::ffi::OsString, Kind)>> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(dir)
        .map_err(|e| Error::io(format!("Failed to read directory {}: {e}", dir.display())))?
    {
        let entry = entry
            .map_err(|e| Error::io(format!("Failed to read directory {}: {e}", dir.display())))?;
        let kind = entry
            .file_type()
            .map(kind_of)
            .map_err(|e| Error::io(format!("Failed to read directory {}: {e}", dir.display())))?;
        entries.push((entry.file_name(), kind));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(entries)
}

fn utf8(name: &std::ffi::OsStr) -> Result<&str> {
    name.to_str()
        .ok_or_else(|| Error::source("Content directory contains non-UTF-8 filename."))
}

fn push_file(out: &mut Vec<ContentFile>, relative: String, path: &Path) -> Result<()> {
    safe_path(&relative, false).map_err(|e| Error::source(e.message()))?;
    let meta = fs::symlink_metadata(path)
        .map_err(|e| Error::io(format!("Failed to stat {}: {e}", path.display())))?;
    let key = hardlink_key(path, &meta);
    out.push((relative, path.to_path_buf(), meta.len(), key));
    Ok(())
}

fn no_links(relative: &str) -> Error {
    Error::source(format!(
        "Prepared content cannot contain symbolic links: {relative}"
    ))
}

/// Every file of prepared 2004 content: under `common`, `sides`, `maps` and `audio`, and
/// `.prepare.json`. A link anywhere is refused.
fn list_swbf1_files(root: &Path) -> Result<Vec<ContentFile>> {
    fn walk(dir: &Path, prefix: &str, out: &mut Vec<ContentFile>) -> Result<()> {
        for (name, kind) in list(dir)? {
            let rel = format!("{prefix}/{}", utf8(&name)?);
            let full = dir.join(&name);
            match kind {
                Kind::Link => return Err(no_links(&rel)),
                Kind::Dir => walk(&full, &rel, out)?,
                Kind::File => {
                    safe_path(&rel, true).map_err(|e| Error::source(e.message()))?;
                    let meta = fs::symlink_metadata(&full).map_err(|e| {
                        Error::io(format!("Failed to stat {}: {e}", full.display()))
                    })?;
                    out.push((rel, full.clone(), meta.len(), hardlink_key(&full, &meta)));
                }
                Kind::Other => {}
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    for top in CONTENT_ROOTS {
        let dir = root.join(top);
        match fs::symlink_metadata(&dir) {
            Ok(meta) if meta.file_type().is_symlink() => return Err(no_links(top)),
            Ok(meta) if meta.is_dir() => walk(&dir, top, &mut out)?,
            _ => {}
        }
    }
    let prep = root.join(SWBF1_PREPARE_STATE_FILE);
    if let Ok(meta) = fs::symlink_metadata(&prep) {
        if meta.file_type().is_symlink() {
            return Err(no_links(SWBF1_PREPARE_STATE_FILE));
        }
        if meta.is_file() {
            let key = hardlink_key(&prep, &meta);
            out.push((SWBF1_PREPARE_STATE_FILE.to_string(), prep, meta.len(), key));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// Every file of a prepared 2005 folder but its machinery, recognised by what the entries are
/// rather than how a listing spells them. A link anywhere, or an entry at a name the pack
/// keeps for itself, is refused.
fn list_swbf2_files(dir: &Path) -> Result<Vec<ContentFile>> {
    let lookup = |path: &Path| {
        identity(path).map_err(|e| Error::io(format!("Could not look up {}: {e}", path.display())))
    };
    let receipt = lookup(&dir.join(SWBF2_PREPARE_STATE_FILE))?;
    let mut machinery = Vec::new();
    for name in SWBF2_BOOKKEEPING {
        if let Some(handle) = lookup(&dir.join(name))? {
            machinery.push(handle);
        }
    }
    fn collect(
        out: &mut Vec<ContentFile>,
        relative: String,
        path: &Path,
        kind: Kind,
    ) -> Result<()> {
        match kind {
            Kind::File => push_file(out, relative, path),
            Kind::Dir => {
                for (name, kind) in list(path)? {
                    collect(
                        out,
                        format!("{relative}/{}", utf8(&name)?),
                        &path.join(&name),
                        kind,
                    )?;
                }
                Ok(())
            }
            Kind::Link | Kind::Other => Err(no_links(&relative)),
        }
    }
    let mut out = Vec::new();
    let mut receipt_seen = false;
    for (name, kind) in list(dir)? {
        let text = utf8(&name)?;
        let path = dir.join(&name);
        if is_marker_leftover(&text.to_ascii_lowercase()) {
            continue;
        }
        let handle = lookup(&path)?;
        if let (Some(handle), Some(receipt)) = (&handle, &receipt) {
            if handle == receipt {
                if !receipt_seen {
                    receipt_seen = true;
                    push_file(&mut out, SWBF2_PREPARE_STATE_FILE.to_string(), &path)?;
                }
                continue;
            }
        }
        if handle.as_ref().is_some_and(|h| machinery.contains(h)) {
            continue;
        }
        if text.eq_ignore_ascii_case(MANIFEST_NAME)
            || text.eq_ignore_ascii_case(SWBF1_PREPARE_STATE_FILE)
        {
            return Err(Error::source(format!(
                "Prepared content holds {text}, a name the content archive keeps for itself."
            )));
        }
        collect(&mut out, text.to_string(), &path, kind)?;
    }
    if !receipt_seen {
        return Err(Error::source(
            "Prepared content has no 2005 preparation record.",
        ));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// The `GameData` folder of the copy the record names: its `game` path must end in `_lvl_pc`
/// (any case), and `GameData` is two folders above it.
fn game_data_root(state_game: Option<&str>) -> Option<PathBuf> {
    let game = crate::fsutil::absolute(Path::new(state_game.filter(|s| !s.is_empty())?));
    let is_lvl_pc = game
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("_lvl_pc"));
    if !is_lvl_pc {
        return None;
    }
    Some(game.parent()?.parent()?.to_path_buf())
}

/// Fingerprints of the original `.lvl` files the content was prepared from, when that copy is
/// on this computer; otherwise those an earlier import recorded in `.bfe-import.json`.
fn source_manifest(root: &Path, state_game: Option<&str>) -> Option<SourceReceipt> {
    if let Some(game_data) = game_data_root(state_game).filter(|d| d.is_dir()) {
        let mut files = Vec::new();
        if walk_lvl_files(&game_data, "", &mut files).is_ok() {
            files.sort_by(|a, b| a.path.cmp(&b.path));
            return (!files.is_empty()).then_some(SourceReceipt {
                base: "GameData".to_string(),
                files,
            });
        }
    }
    let receipt_raw = fs::read_to_string(root.join(RECEIPT_NAME)).ok()?;
    let receipt: Value = serde_json::from_str(&receipt_raw).ok()?;
    serde_json::from_value::<SourceReceipt>(receipt.get("source")?.clone()).ok()
}

fn walk_lvl_files(dir: &Path, prefix: &str, files: &mut Vec<ManifestFile>) -> Result<()> {
    let mut entries: Vec<fs::DirEntry> = fs::read_dir(dir)
        .map_err(|e| Error::io(e.to_string()))?
        .filter_map(std::result::Result::ok)
        .collect();
    entries.sort_by_key(|a| a.file_name());
    for entry in entries {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let rel = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        let full = dir.join(&name);
        if ft.is_dir() {
            walk_lvl_files(&full, &rel, files)?;
        } else if ft.is_file() && name.to_ascii_lowercase().ends_with(".lvl") {
            safe_path(&rel, false)?;
            let mut source = File::open(&full).map_err(|e| Error::io(e.to_string()))?;
            let checked = hash_stream(&mut source, u64::MAX, &rel, &mut |_| Ok(()))?;
            files.push(ManifestFile {
                path: rel,
                size: checked.bytes,
                mtime: None,
                link_to: None,
                hardlink: None,
                sha256: checked.sha256,
            });
        }
    }
    Ok(())
}

/// The manifest as the pack stores it, refused when larger than a reader reads.
fn manifest_json(manifest: &Manifest) -> Result<Vec<u8>> {
    let bytes = serde_json::to_vec(manifest)
        .map_err(|e| Error::io(format!("Failed serializing manifest: {e}")))?;
    if bytes.len() as u64 > MAX_MANIFEST {
        return Err(Error::source("Content manifest is too large"));
    }
    Ok(bytes)
}

/// Writes a pack to `out` through a hidden `.part` file renamed into place at the end, so an
/// interrupted run never leaves a half-written pack at `out`. Returns the pack's size.
fn write_archive(
    out: &Path,
    needed: u64,
    body: &mut dyn FnMut(&mut ZipStoreWriter<BufWriter<File>>) -> Result<()>,
) -> Result<u64> {
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| Error::io(format!("Failed creating {}: {e}", parent.display())))?;
        check_disk_space_with(parent, needed, None)?;
    }
    let temp = out.with_file_name(format!(
        ".{}.{}.part",
        out.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("archive"),
        random_hex_suffix()
    ));
    let result = (|| -> Result<u64> {
        let file = File::create(&temp)
            .map_err(|e| Error::io(format!("Failed to create archive {}: {e}", temp.display())))?;
        let mut writer = ZipStoreWriter::new(BufWriter::with_capacity(16 * CHUNK, file));
        body(&mut writer)?;
        let (buffered, bytes) = writer.finish()?;
        let file = buffered
            .into_inner()
            .map_err(|e| Error::io(format!("Failed flushing archive: {e}")))?;
        file.sync_all()
            .map_err(|e| Error::io(format!("Failed flushing archive: {e}")))?;
        drop(file);
        fs::rename(&temp, out)
            .map_err(|e| Error::io(format!("Failed renaming archive into place: {e}")))?;
        Ok(bytes)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Streams the stored files of `game` into `writer` in manifest order, each named `prefix` and
/// its path.
fn write_game_files(
    writer: &mut ZipStoreWriter<BufWriter<File>>,
    prefix: &str,
    game: &Planned,
    done: &mut u64,
    total: u64,
    progress: &mut dyn FnMut(&Progress) -> Result<()>,
) -> Result<()> {
    let by_path: BTreeMap<&str, &ContentFile> =
        game.files.iter().map(|f| (f.0.as_str(), f)).collect();
    for record in game.manifest.stored_files() {
        let (_, full, size, _) = by_path.get(record.path.as_str()).copied().ok_or_else(|| {
            Error::source(format!("Content changed while exporting: {}", record.path))
        })?;
        let crc = game.crcs.get(&record.path).copied().unwrap_or(0);
        let mut source: Box<dyn Read> = Box::new(
            File::open(full)
                .map_err(|e| Error::io(format!("Failed to open {}: {e}", full.display())))?,
        );
        writer.add_stream(
            &format!("{prefix}{}", record.path),
            &mut source,
            *size,
            crc,
            &mut |n| {
                *done += n;
                progress(&Progress {
                    phase: "Exporting content",
                    game: game.game,
                    file: &record.path,
                    done: *done,
                    total,
                })
            },
        )?;
    }
    Ok(())
}

/// The modification time of a file in milliseconds since 1970.
fn mtime_ms(meta: &fs::Metadata) -> Option<f64> {
    let since = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    Some(since.as_secs_f64() * 1000.0)
}

/// `SOURCE_DATE_EPOCH` (whole seconds since 1970), when set.
fn source_date() -> Option<std::time::SystemTime> {
    let secs: u64 = std::env::var("SOURCE_DATE_EPOCH")
        .ok()?
        .trim()
        .parse()
        .ok()?;
    Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
}

/// `YYYY-MM-DDTHH:MM:SS.mmmZ`.
fn valid_timestamp(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 24
        && b.iter().enumerate().all(|(i, c)| match i {
            4 | 7 => *c == b'-',
            10 => *c == b'T',
            13 | 16 => *c == b':',
            19 => *c == b'.',
            23 => *c == b'Z',
            _ => c.is_ascii_digit(),
        })
}

/// Formats a time as `YYYY-MM-DDTHH:MM:SS.mmmZ`.
pub(crate) fn iso_timestamp(time: std::time::SystemTime) -> String {
    let since = time
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = since.as_secs() as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60,
        since.subsec_millis()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_have_the_app_shape() {
        let at = |ms| iso_timestamp(std::time::UNIX_EPOCH + std::time::Duration::from_millis(ms));
        assert_eq!(at(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(at(951_782_400_007), "2000-02-29T00:00:00.007Z");
        let text = at(951_868_799_999);
        assert_eq!(text, "2000-02-29T23:59:59.999Z");
        assert!(valid_timestamp(&text));
        assert!(!valid_timestamp("2026-11-18 07:06:40.123Z"));
        assert!(!valid_timestamp("2026-11-18T07:06:40Z"));
    }
}
