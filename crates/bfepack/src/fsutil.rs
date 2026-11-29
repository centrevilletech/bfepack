// SPDX-License-Identifier: GPL-3.0-only
//! File system helpers: link identity, free space, locks, unique names.
//!
//! Extracted from Battlefront Eternal (`rust/bfe-desktop/src/archive.rs` and `pack.rs`).

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

/// A file's identity on its volume: `(device, inode)` on Unix, `(volume serial, file index)` on
/// Windows.
pub(crate) type FileKey = (u64, u64);

/// The identity of a file with more than one name (a hard link), else `None`.
#[cfg(unix)]
pub(crate) fn hardlink_key(_path: &Path, meta: &fs::Metadata) -> Option<FileKey> {
    use std::os::unix::fs::MetadataExt;
    (meta.nlink() > 1 && meta.ino() > 0).then(|| (meta.dev(), meta.ino()))
}

/// The identity of a file with more than one name (a hard link), else `None`.
#[cfg(windows)]
pub(crate) fn hardlink_key(path: &Path, _meta: &fs::Metadata) -> Option<FileKey> {
    let file = File::open(path).ok()?;
    let info = winapi_util::file::information(&file).ok()?;
    let index = info.file_index();
    (info.number_of_links() > 1 && index > 0).then(|| (info.volume_serial_number(), index))
}

/// Other platforms report no link identity; every file is stored with its own bytes.
#[cfg(not(any(unix, windows)))]
pub(crate) fn hardlink_key(_path: &Path, _meta: &fs::Metadata) -> Option<FileKey> {
    None
}

/// The identity of whatever `path` names (links followed), or `None` when nothing is there.
pub(crate) fn identity(path: &Path) -> io::Result<Option<FileKey>> {
    let absent = |e: &io::Error| e.kind() == io::ErrorKind::NotFound;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match fs::metadata(path) {
            Ok(meta) => Ok(Some((meta.dev(), meta.ino()))),
            Err(e) if absent(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }
    #[cfg(windows)]
    {
        match winapi_util::Handle::from_path_any(path) {
            Ok(handle) => {
                let info = winapi_util::file::information(&handle)?;
                Ok(Some((info.volume_serial_number(), info.file_index())))
            }
            Err(e) if absent(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        match fs::metadata(path) {
            Ok(_) => Ok(None),
            Err(e) if absent(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

/// The bytes this user may still write on the volume holding `dir`, when the system says.
pub(crate) fn free_space(dir: &Path) -> Option<u64> {
    fs4::available_space(dir).ok()
}

/// Whole gigabytes (2^30 bytes), rounded up, for a message.
pub(crate) fn gigabytes(bytes: u64) -> u64 {
    bytes.div_ceil(1024 * 1024 * 1024)
}

/// Refuses work that cannot fit: free space on the volume of `dir` must cover `needed` bytes
/// and 32 MiB. A volume that reports no free space is not checked. `copied_shared` names the
/// bytes of shared files that are copied because the drive takes no hard links, for the
/// message.
pub(crate) fn check_disk_space_with(
    dir: &Path,
    needed: u64,
    copied_shared: Option<u64>,
) -> Result<()> {
    let Some(free) = free_space(dir) else {
        return Ok(());
    };
    if free >= needed.saturating_add(32 * 1024 * 1024) {
        return Ok(());
    }
    let mut message = format!(
        "Not enough free disk space. About {} GB is needed and {} GB is free.",
        gigabytes(needed),
        free / (1024 * 1024 * 1024)
    );
    if let Some(shared) = copied_shared {
        message.push_str(&format!(
            " This drive cannot share one file between folders (exFAT and FAT drives cannot), so {} GB of shared files are copied; on a drive that can, the unpack needs about {} GB less.",
            gigabytes(shared),
            gigabytes(shared)
        ));
    }
    Err(Error::destination(message))
}

/// Whether `dir` takes hard links between its files (exFAT and FAT do not).
pub(crate) fn links_work(dir: &Path) -> bool {
    let first = dir.join(".link-check-1");
    let second = dir.join(".link-check-2");
    let works = fs::write(&first, b"1").is_ok() && fs::hard_link(&first, &second).is_ok();
    let _ = fs::remove_file(&second);
    let _ = fs::remove_file(&first);
    works
}

/// 16 hex digits that differ between calls and processes, for temporary names.
pub(crate) fn random_hex_suffix() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU32, Ordering};
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    // `RandomState` is seeded from the system's random source once per process; the time,
    // the process id and a counter make each name of the process differ too.
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u32(std::process::id());
    hasher.write_u32(COUNTER.fetch_add(1, Ordering::Relaxed));
    if let Ok(since) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        hasher.write_u128(since.as_nanos());
    }
    format!("{:016x}", hasher.finish())
}

/// Takes an exclusive lock on `file` without waiting: `Ok(false)` when another process holds
/// it.
pub(crate) fn try_lock(file: &File) -> io::Result<bool> {
    match file.try_lock() {
        Ok(()) => Ok(true),
        Err(fs::TryLockError::WouldBlock) => Ok(false),
        Err(fs::TryLockError::Error(e)) => Err(e),
    }
}

/// `path` made absolute against the current folder without touching the file system.
pub(crate) fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// `path` with every link resolved; a path that does not exist yet resolves through its
/// nearest existing parent.
pub(crate) fn physical(path: &Path) -> io::Result<PathBuf> {
    let abs = absolute(path);
    let mut rest = Vec::new();
    let mut cur = abs.as_path();
    loop {
        match fs::canonicalize(cur) {
            Ok(mut found) => {
                for part in rest.iter().rev() {
                    found.push(part);
                }
                return Ok(simplify(found));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let (Some(parent), Some(name)) = (cur.parent(), cur.file_name()) else {
                    return Err(e);
                };
                rest.push(name.to_os_string());
                cur = parent;
            }
            Err(e) => return Err(e),
        }
    }
}

/// `canonicalize` on Windows answers with a `\\?\` path; a drive path whose names are all
/// ordinary means the same place without that prefix.
#[cfg(windows)]
fn simplify(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        let drive = rest.as_bytes();
        if drive.len() >= 3
            && drive[0].is_ascii_alphabetic()
            && drive[1] == b':'
            && drive[2] == b'\\'
        {
            return PathBuf::from(rest);
        }
    }
    path
}

#[cfg(not(windows))]
fn simplify(path: PathBuf) -> PathBuf {
    path
}

/// Whether `dir` holds a prepared content folder of either game: a preparation record, the
/// shared `common/common.json`, or the 2005 marker.
pub(crate) fn holds_prepared_tree(dir: &Path) -> bool {
    [
        crate::manifest::SWBF1_PREPARE_STATE_FILE,
        crate::manifest::SWBF2_PREPARE_STATE_FILE,
        crate::manifest::SWBF2_MARKER_FILE,
    ]
    .iter()
    .any(|name| fs::symlink_metadata(dir.join(name)).is_ok())
        || fs::symlink_metadata(dir.join("common").join("common.json")).is_ok()
}

/// Refuses a destination inside prepared content: no folder above `path` may hold a prepared
/// tree or be a 2005 folder.
pub(crate) fn outside_prepared_content(path: &Path) -> Result<()> {
    let path = physical(path).map_err(|e| Error::io(format!("{}: {e}", path.display())))?;
    if let Some(start) = path.parent() {
        for dir in start.ancestors() {
            if dir.ends_with(Path::new("swbf2").join(".content")) || holds_prepared_tree(dir) {
                return Err(Error::destination(format!(
                    "Save the archive or its imported copy outside prepared game content ({} holds prepared content).",
                    dir.display()
                )));
            }
        }
    }
    Ok(())
}
