// SPDX-License-Identifier: GPL-3.0-only
//! Builders for invented archives and invented prepared content folders. Nothing here comes
//! from any game: names, bytes and records are made up for the tests.

#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// A fresh empty folder under the system's temporary folder, removed when dropped.
pub struct Scratch(pub PathBuf);

impl Scratch {
    pub fn new(name: &str) -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "bfepack-test-{}-{}-{name}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // The physical path, so comparisons hold where the temporary folder is a link.
        Self(fs::canonicalize(&dir).unwrap())
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn sha(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn crc(data: &[u8]) -> u32 {
    let mut h = crc32fast::Hasher::new();
    h.update(data);
    h.finalize()
}

/// One entry of an invented archive, with every field that a hostile archive could bend.
#[derive(Clone)]
pub struct Raw {
    pub name: Vec<u8>,
    pub data: Vec<u8>,
    pub mode: u32,
    pub flags: u16,
    pub method: u16,
    pub crc: Option<u32>,
    pub size: Option<u32>,
    pub compressed: Option<u32>,
    pub offset: Option<u32>,
}

impl Raw {
    pub fn new(name: &str, data: &[u8]) -> Self {
        Self {
            name: name.as_bytes().to_vec(),
            data: data.to_vec(),
            mode: 0o100644,
            flags: 0x0800,
            method: 0,
            crc: None,
            size: None,
            compressed: None,
            offset: None,
        }
    }
}

/// A plain stored ZIP of `entries`; `count` overrides the entry count the end record gives.
pub fn zip_with(entries: &[Raw], count: Option<u16>) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for e in entries {
        let offset = out.len() as u32;
        let crc = e.crc.unwrap_or_else(|| crc(&e.data));
        let size = e.size.unwrap_or(e.data.len() as u32);
        let compressed = e.compressed.unwrap_or(e.data.len() as u32);
        out.extend_from_slice(&0x04034b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&e.flags.to_le_bytes());
        out.extend_from_slice(&e.method.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0x21u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&compressed.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&(e.name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&e.name);
        out.extend_from_slice(&e.data);

        central.extend_from_slice(&0x02014b50u32.to_le_bytes());
        central.extend_from_slice(&45u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&e.flags.to_le_bytes());
        central.extend_from_slice(&e.method.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0x21u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&compressed.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&(e.name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&(e.mode << 16).to_le_bytes());
        central.extend_from_slice(&e.offset.unwrap_or(offset).to_le_bytes());
        central.extend_from_slice(&e.name);
    }
    let central_offset = out.len() as u32;
    let central_size = central.len() as u32;
    out.extend_from_slice(&central);
    let n = count.unwrap_or(entries.len() as u16);
    out.extend_from_slice(&0x06054b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&n.to_le_bytes());
    out.extend_from_slice(&n.to_le_bytes());
    out.extend_from_slice(&central_size.to_le_bytes());
    out.extend_from_slice(&central_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

pub fn zip(entries: &[Raw]) -> Vec<u8> {
    zip_with(entries, None)
}

/// One file of an invented game: path, bytes, and the path it is an alias of.
pub struct F {
    pub path: String,
    pub data: Vec<u8>,
    pub alias_of: Option<String>,
    pub hardlink: bool,
}

pub fn f(path: &str, data: &[u8]) -> F {
    F {
        path: path.into(),
        data: data.to_vec(),
        alias_of: None,
        hardlink: false,
    }
}

pub fn alias(path: &str, data: &[u8], of: &str) -> F {
    F {
        path: path.into(),
        data: data.to_vec(),
        alias_of: Some(of.into()),
        hardlink: true,
    }
}

/// The smallest playable invented 2004 game.
pub fn game1() -> Vec<F> {
    vec![
        f(
            ".prepare.json",
            br#"{"version":2,"complete":true,"failed":[],"skipped":[]}"#,
        ),
        f("common/common.json", b"{\"zz\":1}"),
        f("maps/zz1/map.json", b"{\"map\":\"zz1\"}"),
        f("maps/zz1/ground.bin", b"invented ground bytes"),
    ]
}

/// The smallest playable invented 2005 game.
pub fn game2() -> Vec<F> {
    vec![
        f(
            ".prepare-swbf2.json",
            br#"{"family":"swbf2","complete":true,"swbf2Version":99}"#,
        ),
        f("common/common.json", b"{\"zz\":2}"),
        f("maps/zz9/map.json", b"{\"map\":\"zz9\"}"),
        f("scripts/zz9.json", b"invented script record"),
    ]
}

/// A game's manifest as JSON.
pub fn manifest_value(format: &str, files: &[F]) -> Value {
    let rows: Vec<Value> = files
        .iter()
        .map(|x| {
            let mut row = json!({"path": x.path, "size": x.data.len(), "mtime": 1.0e12});
            if let Some(of) = &x.alias_of {
                row["linkTo"] = json!(of);
                row["hardlink"] = json!(x.hardlink);
            }
            row["sha256"] = json!(sha(&x.data));
            row
        })
        .collect();
    json!({"format": format, "version": 1, "created": "2026-01-01T00:00:00.000Z", "source": null, "files": rows})
}

/// The archive entries of a game under `prefix`: its manifest first, then its stored files.
pub fn game_entries(prefix: &str, manifest: &Value, files: &[F]) -> Vec<Raw> {
    let mut entries = vec![Raw::new(
        &format!("{prefix}bfe-content-manifest.json"),
        &serde_json::to_vec(manifest).unwrap(),
    )];
    for x in files.iter().filter(|x| x.alias_of.is_none()) {
        entries.push(Raw::new(&format!("{prefix}{}", x.path), &x.data));
    }
    entries
}

/// A one-game pack of `files`.
pub fn one_game(format: &str, files: &[F]) -> Vec<u8> {
    zip(&game_entries("", &manifest_value(format, files), files))
}

/// The index entry of a pack of both invented games.
pub fn index_value(games: &[(&str, &[F])]) -> Value {
    let rows: Vec<Value> = games
        .iter()
        .map(|(id, files)| {
            let bytes: usize = files.iter().map(|x| x.data.len()).sum();
            let stored: usize = files
                .iter()
                .filter(|x| x.alias_of.is_none())
                .map(|x| x.data.len())
                .sum();
            json!({"family": id, "files": files.len(), "bytes": bytes, "stored": stored})
        })
        .collect();
    json!({"format": "battlefront-eternal-content-pack", "version": 2, "created": "2026-01-01T00:00:00.000Z", "games": rows})
}

/// A pack of both invented games.
pub fn both_games(g1: &[F], g2: &[F]) -> Vec<u8> {
    let index = index_value(&[("swbf1", g1), ("swbf2", g2)]);
    let mut entries = vec![Raw::new(
        "bfe-content-manifest.json",
        &serde_json::to_vec(&index).unwrap(),
    )];
    entries.extend(game_entries(
        "swbf1/",
        &manifest_value("battlefront-eternal-content", g1),
        g1,
    ));
    entries.extend(game_entries(
        "swbf2/",
        &manifest_value("battlefront-eternal-swbf2-content", g2),
        g2,
    ));
    zip(&entries)
}

/// Writes an invented prepared content folder: the 2004 game at its top, the 2005 game in
/// `swbf2/.content` with its marker and lock file. Hard links are made where `alias_of` is set.
pub fn write_content(root: &Path, g1: Option<&[F]>, g2: Option<&[F]>) {
    let write_game = |dir: &Path, files: &[F]| {
        for x in files {
            let target = dir.join(&x.path);
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            match &x.alias_of {
                Some(of) if x.hardlink => fs::hard_link(dir.join(of), &target).unwrap(),
                _ => fs::write(&target, &x.data).unwrap(),
            }
        }
    };
    fs::create_dir_all(root).unwrap();
    if let Some(files) = g1 {
        write_game(root, files);
        fs::write(root.join(".prepare.lock"), b"").unwrap();
    }
    if let Some(files) = g2 {
        let dir = root.join("swbf2").join(".content");
        fs::create_dir_all(&dir).unwrap();
        write_game(&dir, files);
        fs::write(dir.join(".bfe-family.json"), bfepack::SWBF2_MARKER_BODY).unwrap();
        fs::write(dir.join(".prepare.lock"), b"").unwrap();
        fs::create_dir_all(dir.join(".locks")).unwrap();
        fs::write(dir.join(".locks").join("zz.lock"), b"").unwrap();
    }
}

/// Every file under `root` with its bytes, by forward-slash path.
pub fn tree(root: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    fn walk(dir: &Path, prefix: &str, out: &mut std::collections::BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            let rel = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            let ft = entry.file_type().unwrap();
            if ft.is_dir() {
                walk(&entry.path(), &rel, out);
            } else {
                out.insert(rel, fs::read(entry.path()).unwrap());
            }
        }
    }
    let mut out = std::collections::BTreeMap::new();
    walk(root, "", &mut out);
    out
}

/// No `.bfepack-unpack-*` folder or lock left in `dir`.
pub fn no_leftovers(dir: &Path) -> bool {
    fs::read_dir(dir)
        .unwrap()
        .flatten()
        .all(|e| !e.file_name().to_string_lossy().starts_with(".bfepack-"))
}
