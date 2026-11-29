// SPDX-License-Identifier: GPL-3.0-only
//! Checking every stored file of a pack against its size, CRC-32 and SHA-256.

use std::io::{Read, Seek};

use crc32fast::Hasher as Crc32Hasher;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::error::{Error, ErrorKind, Result};
use crate::manifest::Game;
use crate::read::Pack;
use crate::zip::{entry_reader, CHUNK};
use crate::Progress;

/// What `verify` found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyReport {
    /// Stored files read.
    pub files: usize,
    /// Records checked: stored files and the aliases that share their bytes.
    pub records: usize,
    /// Bytes read.
    pub bytes: u64,
    /// Every file that did not match.
    pub failures: Vec<VerifyFailure>,
}

impl VerifyReport {
    /// Whether every file matched.
    pub fn passed(&self) -> bool {
        self.failures.is_empty()
    }
}

/// One file that did not match its record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyFailure {
    /// Its game.
    pub game: Game,
    /// Its path in the game's folder.
    pub path: String,
    /// What did not match.
    pub problem: String,
}

/// Hashes of one entry's bytes.
pub(crate) struct Checked {
    pub(crate) bytes: u64,
    pub(crate) crc: u32,
    pub(crate) sha256: String,
}

/// Lowercase hex.
pub(crate) fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Reads `source` to its end (at most `limit` bytes plus one), hashing as it goes and handing
/// every chunk to `sink`.
pub(crate) fn hash_stream(
    source: &mut dyn Read,
    limit: u64,
    name: &str,
    sink: &mut dyn FnMut(&[u8]) -> Result<()>,
) -> Result<Checked> {
    let mut crc = Crc32Hasher::new();
    let mut sha = Sha256::new();
    let mut bytes = 0u64;
    let mut buf = vec![0u8; CHUNK];
    loop {
        let n = source
            .read(&mut buf)
            .map_err(|e| Error::damaged(format!("Read error extracting {name}: {e}")))?;
        if n == 0 {
            break;
        }
        bytes += n as u64;
        // An entry that inflates past its recorded size is a damaged or hostile archive.
        if bytes > limit {
            return Err(Error::damaged(format!(
                "Archive entry size mismatch: {name}"
            )));
        }
        crc.update(&buf[..n]);
        sha.update(&buf[..n]);
        sink(&buf[..n])?;
    }
    Ok(Checked {
        bytes,
        crc: crc.finalize(),
        sha256: hex(&sha.finalize()),
    })
}

impl<R: Read + Seek> Pack<R> {
    /// Reads every stored file of every game and compares its size, CRC-32 and SHA-256 with
    /// the directory and the manifest. A file that does not match is listed and the check goes
    /// on; a failure to read the pack at all ends it.
    pub fn verify(
        &mut self,
        progress: &mut dyn FnMut(&Progress) -> Result<()>,
    ) -> Result<VerifyReport> {
        let total: u64 = self.sections.iter().map(|s| s.stored).sum();
        let mut report = VerifyReport {
            files: 0,
            records: 0,
            bytes: 0,
            failures: Vec::new(),
        };
        for s in 0..self.sections.len() {
            let section = &self.sections[s];
            let game = section.game;
            report.records += section.manifest.files.len();
            // In archive order, so the file is read front to back.
            let mut work: Vec<(u64, String, String, u64, String)> = section
                .manifest
                .stored_files()
                .map(|f| {
                    let entry = &self.entries[&section.entry_name(&f.path)];
                    (
                        entry.offset,
                        entry.name.clone(),
                        f.path.clone(),
                        f.size,
                        f.sha256.clone(),
                    )
                })
                .collect();
            work.sort();
            for (_, name, path, size, sha256) in work {
                let entry = self.entries[&name].clone();
                let done_before = report.bytes;
                let result = (|| -> Result<Checked> {
                    let mut source = entry_reader(&mut self.reader, self.len, &entry)?;
                    let mut done = done_before;
                    hash_stream(&mut source, entry.size, &path, &mut |chunk| {
                        done += chunk.len() as u64;
                        progress(&Progress {
                            phase: "Verifying",
                            game,
                            file: &path,
                            done,
                            total,
                        })
                    })
                })();
                report.files += 1;
                match result {
                    Ok(checked) => {
                        report.bytes += checked.bytes;
                        let problem = if checked.bytes != size || checked.bytes != entry.size {
                            Some(format!(
                                "size {} where {} was recorded",
                                checked.bytes, size
                            ))
                        } else if checked.crc != entry.crc {
                            Some("CRC-32 does not match the directory".to_string())
                        } else if checked.sha256 != sha256 {
                            Some("SHA-256 does not match the manifest".to_string())
                        } else {
                            None
                        };
                        if let Some(problem) = problem {
                            report.failures.push(VerifyFailure {
                                game,
                                path,
                                problem,
                            });
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::Damaged => {
                        report.bytes += entry.size;
                        report.failures.push(VerifyFailure {
                            game,
                            path,
                            problem: e.message().to_string(),
                        });
                    }
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(report)
    }
}
