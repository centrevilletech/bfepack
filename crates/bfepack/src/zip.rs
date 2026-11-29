// SPDX-License-Identifier: GPL-3.0-only
//! The stored ZIP / ZIP64 container: a streaming writer and a bounded reader.
//!
//! Extracted from Battlefront Eternal (`rust/bfe-desktop/src/archive.rs`), where the same
//! writer makes every `.bfepack` file the app exports and the same reader checks every file it
//! imports. The writer emits exactly the app's bytes: stored entries (method 0), UTF-8 names,
//! a fixed time stamp, regular-file modes in the external attributes, and ZIP64 records once a
//! size, an offset or the entry count passes the 32-bit (or 16-bit) fields.

use std::collections::BTreeMap;
use std::io::{BufReader, Read, Seek, SeekFrom, Write};

use crc32fast::Hasher as Crc32Hasher;

use crate::error::{Error, Result};

/// ZIP local file header signature (`PK\x03\x04`).
const ZIP_LOCAL_SIG: u32 = 0x04034b50;
/// ZIP central directory file header signature (`PK\x01\x02`).
const ZIP_CENTRAL_SIG: u32 = 0x02014b50;
/// ZIP end-of-central-directory signature (`PK\x05\x06`).
const ZIP_EOCD_SIG: u32 = 0x06054b50;
/// ZIP64 end-of-central-directory record signature (`PK\x06\x06`).
const ZIP64_EOCD_SIG: u32 = 0x06064b50;
/// ZIP64 end-of-central-directory locator signature (`PK\x06\x07`).
const ZIP64_LOCATOR_SIG: u32 = 0x07064b50;
/// Extra field header ID for ZIP64 extended information (`0x0001`).
const ZIP64_EXTRA_ID: u16 = 0x0001;
/// General-purpose bit flag 11: the name is UTF-8.
const UTF8_FLAG: u16 = 0x0800;
/// The DOS date every entry carries (1980-01-01); the time field is 0.
const FIXED_DATE: u16 = 0x21;

/// Unix mode of a content file entry (`0o100644`).
pub(crate) const FILE_MODE: u32 = 0o100644;
/// Unix mode of a manifest or index entry (`0o100664`).
pub(crate) const MANIFEST_MODE: u32 = 0o100664;

/// The longest entry name any pack may hold: a game folder (`swbf2/`) and a 1024-byte path.
/// Longer names are refused while the directory is read, as the path rules refuse them later.
pub(crate) const MAX_NAME: usize = 1024 + 6;

/// What the app reports for a file without an end-of-central-directory record.
pub(crate) const EOCD_NOT_FOUND: &str =
    "End of central directory record signature not found. Either not a zip file, or file is truncated.";

/// Size of one copy buffer: every read and write streams in pieces of this size.
pub(crate) const CHUNK: usize = 64 * 1024;

/// One entry of the central directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipEntry {
    /// Entry name inside the archive.
    pub name: String,
    /// Compression method (`0` = stored, `8` = deflated).
    pub method: u16,
    /// CRC-32 recorded in the central directory.
    pub crc: u32,
    /// Bytes the entry occupies in the archive.
    pub compressed_size: u64,
    /// Bytes of the entry's file.
    pub size: u64,
    /// Offset of the entry's local header from the start of the archive.
    pub offset: u64,
    /// General-purpose bit flags (bit 0 marks an encrypted entry).
    pub flags: u16,
    /// External attributes; the high half holds the Unix file type and mode.
    pub external_attrs: u32,
}

/// One written entry, kept for the central directory at the end.
struct CentralRecord {
    name: Vec<u8>,
    crc: u32,
    size: u64,
    offset: u64,
    mode: u32,
}

/// Streaming writer of stored (method 0) ZIP / ZIP64 archives, byte for byte as the app writes
/// them.
pub(crate) struct ZipStoreWriter<W: Write> {
    out: W,
    offset: u64,
    entries: Vec<CentralRecord>,
}

impl<W: Write> ZipStoreWriter<W> {
    pub(crate) fn new(out: W) -> Self {
        Self {
            out,
            offset: 0,
            entries: Vec::new(),
        }
    }

    fn write_all_bytes(&mut self, buf: &[u8]) -> Result<()> {
        self.out
            .write_all(buf)
            .map_err(|e| Error::io(format!("Failed writing archive bytes: {e}")))?;
        self.offset += buf.len() as u64;
        Ok(())
    }

    /// Writes a 30-byte local header (with a 20-byte ZIP64 block once `size` or the offset
    /// reaches `0xffffffff`) and returns the header's offset.
    fn write_local_header(&mut self, name: &[u8], crc: u32, size: u64) -> Result<u64> {
        let offset = self.offset;
        let zip64 = size >= 0xffff_ffff || offset >= 0xffff_ffff;
        let extra_len: u16 = if zip64 { 20 } else { 0 };
        let mut header = Vec::with_capacity(30 + name.len() + extra_len as usize);
        header.extend_from_slice(&ZIP_LOCAL_SIG.to_le_bytes());
        header.extend_from_slice(&(if zip64 { 45u16 } else { 20u16 }).to_le_bytes());
        header.extend_from_slice(&UTF8_FLAG.to_le_bytes());
        header.extend_from_slice(&0u16.to_le_bytes()); // stored
        header.extend_from_slice(&0u16.to_le_bytes()); // time
        header.extend_from_slice(&FIXED_DATE.to_le_bytes());
        header.extend_from_slice(&crc.to_le_bytes());
        let size32 = if zip64 { 0xffff_ffffu32 } else { size as u32 };
        header.extend_from_slice(&size32.to_le_bytes());
        header.extend_from_slice(&size32.to_le_bytes());
        header.extend_from_slice(&(name.len() as u16).to_le_bytes());
        header.extend_from_slice(&extra_len.to_le_bytes());
        header.extend_from_slice(name);
        if zip64 {
            header.extend_from_slice(&ZIP64_EXTRA_ID.to_le_bytes());
            header.extend_from_slice(&16u16.to_le_bytes());
            header.extend_from_slice(&size.to_le_bytes());
            header.extend_from_slice(&size.to_le_bytes());
        }
        self.write_all_bytes(&header)?;
        Ok(offset)
    }

    /// Adds `data` as a stored entry.
    pub(crate) fn add_bytes(&mut self, name: &str, data: &[u8], mode: u32) -> Result<()> {
        let mut crc = Crc32Hasher::new();
        crc.update(data);
        let crc = crc.finalize();
        let name = name.as_bytes().to_vec();
        let size = data.len() as u64;
        let offset = self.write_local_header(&name, crc, size)?;
        self.write_all_bytes(data)?;
        self.entries.push(CentralRecord {
            name,
            crc,
            size,
            offset,
            mode,
        });
        Ok(())
    }

    /// Streams `source` into a stored entry of `size` bytes whose CRC-32 is `crc`. A source that
    /// gives another number of bytes, or other bytes, fails: the file changed after it was
    /// checked. `progress` gets every chunk's length.
    pub(crate) fn add_stream(
        &mut self,
        name: &str,
        source: &mut dyn Read,
        size: u64,
        crc: u32,
        progress: &mut dyn FnMut(u64) -> Result<()>,
    ) -> Result<()> {
        let name_bytes = name.as_bytes().to_vec();
        let offset = self.write_local_header(&name_bytes, crc, size)?;
        let mut check = Crc32Hasher::new();
        let mut written = 0u64;
        let mut buf = vec![0u8; CHUNK];
        loop {
            let n = source
                .read(&mut buf)
                .map_err(|e| Error::io(format!("Failed reading {name}: {e}")))?;
            if n == 0 {
                break;
            }
            check.update(&buf[..n]);
            self.write_all_bytes(&buf[..n])?;
            written += n as u64;
            progress(n as u64)?;
        }
        if written != size {
            return Err(Error::source(format!(
                "File size changed while exporting: {name}"
            )));
        }
        if check.finalize() != crc {
            return Err(Error::source(format!(
                "File changed while exporting: {name}"
            )));
        }
        self.entries.push(CentralRecord {
            name: name_bytes,
            crc,
            size,
            offset,
            mode: FILE_MODE,
        });
        Ok(())
    }

    /// Writes the central directory, the ZIP64 end records when needed and the end record,
    /// and returns the writer and the archive's size.
    pub(crate) fn finish(mut self) -> Result<(W, u64)> {
        let central_offset = self.offset;
        let entries = std::mem::take(&mut self.entries);
        for entry in &entries {
            let zip64 = entry.size >= 0xffff_ffff || entry.offset >= 0xffff_ffff;
            let extra_len: u16 = if zip64 { 28 } else { 0 };
            let mut rec = Vec::with_capacity(46 + entry.name.len() + extra_len as usize);
            rec.extend_from_slice(&ZIP_CENTRAL_SIG.to_le_bytes());
            rec.extend_from_slice(&45u16.to_le_bytes());
            rec.extend_from_slice(&(if zip64 { 45u16 } else { 20u16 }).to_le_bytes());
            rec.extend_from_slice(&UTF8_FLAG.to_le_bytes());
            rec.extend_from_slice(&0u16.to_le_bytes());
            rec.extend_from_slice(&0u16.to_le_bytes());
            rec.extend_from_slice(&FIXED_DATE.to_le_bytes());
            rec.extend_from_slice(&entry.crc.to_le_bytes());
            let size32 = if zip64 {
                0xffff_ffffu32
            } else {
                entry.size as u32
            };
            let off32 = if zip64 {
                0xffff_ffffu32
            } else {
                entry.offset as u32
            };
            rec.extend_from_slice(&size32.to_le_bytes());
            rec.extend_from_slice(&size32.to_le_bytes());
            rec.extend_from_slice(&(entry.name.len() as u16).to_le_bytes());
            rec.extend_from_slice(&extra_len.to_le_bytes());
            rec.extend_from_slice(&0u16.to_le_bytes()); // comment length
            rec.extend_from_slice(&0u16.to_le_bytes()); // disk number
            rec.extend_from_slice(&0u16.to_le_bytes()); // internal attributes
            rec.extend_from_slice(&(entry.mode << 16).to_le_bytes());
            rec.extend_from_slice(&off32.to_le_bytes());
            rec.extend_from_slice(&entry.name);
            if zip64 {
                rec.extend_from_slice(&ZIP64_EXTRA_ID.to_le_bytes());
                rec.extend_from_slice(&24u16.to_le_bytes());
                rec.extend_from_slice(&entry.size.to_le_bytes());
                rec.extend_from_slice(&entry.size.to_le_bytes());
                rec.extend_from_slice(&entry.offset.to_le_bytes());
            }
            self.write_all_bytes(&rec)?;
        }
        let central_size = self.offset - central_offset;
        let count = entries.len() as u64;
        let zip64 = count >= 0xffff || central_size >= 0xffff_ffff || central_offset >= 0xffff_ffff;
        if zip64 {
            let eocd64_offset = self.offset;
            let mut eocd64 = Vec::with_capacity(56);
            eocd64.extend_from_slice(&ZIP64_EOCD_SIG.to_le_bytes());
            eocd64.extend_from_slice(&44u64.to_le_bytes());
            eocd64.extend_from_slice(&45u16.to_le_bytes());
            eocd64.extend_from_slice(&45u16.to_le_bytes());
            eocd64.extend_from_slice(&0u32.to_le_bytes());
            eocd64.extend_from_slice(&0u32.to_le_bytes());
            eocd64.extend_from_slice(&count.to_le_bytes());
            eocd64.extend_from_slice(&count.to_le_bytes());
            eocd64.extend_from_slice(&central_size.to_le_bytes());
            eocd64.extend_from_slice(&central_offset.to_le_bytes());
            self.write_all_bytes(&eocd64)?;

            let mut locator = Vec::with_capacity(20);
            locator.extend_from_slice(&ZIP64_LOCATOR_SIG.to_le_bytes());
            locator.extend_from_slice(&0u32.to_le_bytes());
            locator.extend_from_slice(&eocd64_offset.to_le_bytes());
            locator.extend_from_slice(&1u32.to_le_bytes());
            self.write_all_bytes(&locator)?;
        }
        let mut eocd = Vec::with_capacity(22);
        eocd.extend_from_slice(&ZIP_EOCD_SIG.to_le_bytes());
        eocd.extend_from_slice(&0u16.to_le_bytes());
        eocd.extend_from_slice(&0u16.to_le_bytes());
        let count16 = if zip64 { 0xffffu16 } else { count as u16 };
        let csize32 = if zip64 {
            0xffff_ffffu32
        } else {
            central_size as u32
        };
        let coff32 = if zip64 {
            0xffff_ffffu32
        } else {
            central_offset as u32
        };
        eocd.extend_from_slice(&count16.to_le_bytes());
        eocd.extend_from_slice(&count16.to_le_bytes());
        eocd.extend_from_slice(&csize32.to_le_bytes());
        eocd.extend_from_slice(&coff32.to_le_bytes());
        eocd.extend_from_slice(&0u16.to_le_bytes());
        self.write_all_bytes(&eocd)?;
        self.out
            .flush()
            .map_err(|e| Error::io(format!("Failed flushing archive: {e}")))?;
        Ok((self.out, self.offset))
    }
}

fn slice_at<'a>(buf: &'a [u8], offset: usize, len: usize, err: &str) -> Result<&'a [u8]> {
    let end = offset.checked_add(len).ok_or_else(|| Error::refused(err))?;
    buf.get(offset..end).ok_or_else(|| Error::refused(err))
}

fn read_u16(buf: &[u8], offset: usize, err: &str) -> Result<u16> {
    let bytes: [u8; 2] = slice_at(buf, offset, 2, err)?
        .try_into()
        .map_err(|_| Error::refused(err))?;
    Ok(u16::from_le_bytes(bytes))
}

fn read_u32(buf: &[u8], offset: usize, err: &str) -> Result<u32> {
    let bytes: [u8; 4] = slice_at(buf, offset, 4, err)?
        .try_into()
        .map_err(|_| Error::refused(err))?;
    Ok(u32::from_le_bytes(bytes))
}

fn read_u64(buf: &[u8], offset: usize, err: &str) -> Result<u64> {
    let bytes: [u8; 8] = slice_at(buf, offset, 8, err)?
        .try_into()
        .map_err(|_| Error::refused(err))?;
    Ok(u64::from_le_bytes(bytes))
}

/// Reads `len` bytes at `offset` of a source `total` bytes long, refusing a range past its end
/// before seeking or allocating.
pub(crate) fn read_exact_at<R: Read + Seek>(
    reader: &mut R,
    total: u64,
    offset: u64,
    len: usize,
) -> Result<Vec<u8>> {
    let end = offset
        .checked_add(len as u64)
        .ok_or_else(|| Error::damaged("Archive is truncated."))?;
    if end > total {
        return Err(Error::damaged("Archive is truncated."));
    }
    reader
        .seek(SeekFrom::Start(offset))
        .map_err(|e| Error::io(format!("Archive seek failed: {e}")))?;
    let mut buf = vec![0u8; len];
    reader
        .read_exact(&mut buf)
        .map_err(|_| Error::damaged("Archive is truncated."))?;
    Ok(buf)
}

/// Reads one central directory field group from a stream, mapping a short read to `err`.
fn read_exact_stream<R: Read>(reader: &mut R, buf: &mut [u8], err: &str) -> Result<()> {
    reader
        .read_exact(buf)
        .map_err(|_| Error::refused(err.to_string()))
}

/// Reads and discards `len` bytes of a stream.
fn skip_stream<R: Read>(reader: &mut R, len: usize, err: &str) -> Result<()> {
    let copied = std::io::copy(&mut reader.take(len as u64), &mut std::io::sink())
        .map_err(|e| Error::io(format!("Archive read failed: {e}")))?;
    if copied != len as u64 {
        return Err(Error::refused(err.to_string()));
    }
    Ok(())
}

/// Parses the central directory of an archive `total` bytes long, refusing one of more than
/// `max_entries` entries before reading it, any entry name longer than [`MAX_NAME`], names
/// that are not UTF-8, and duplicate names. The directory is read as a stream, so memory holds
/// the parsed entries only.
pub(crate) fn read_zip_entries<R: Read + Seek>(
    reader: &mut R,
    total: u64,
    max_entries: usize,
) -> Result<BTreeMap<String, ZipEntry>> {
    if total < 22 {
        return Err(Error::refused(EOCD_NOT_FOUND));
    }
    // The end record is in the last 65,557 bytes (22 bytes and a comment of up to 65,535).
    let tail_size = total.min(65557) as usize;
    let tail_offset = total - tail_size as u64;
    let tail = read_exact_at(reader, total, tail_offset, tail_size)?;

    let mut eocd_pos: Option<usize> = None;
    if let Some(max_start) = tail.len().checked_sub(22) {
        for i in (0..=max_start).rev() {
            let sig = read_u32(&tail, i, EOCD_NOT_FOUND)?;
            if sig == ZIP_EOCD_SIG {
                let comment_len = read_u16(&tail, i + 20, EOCD_NOT_FOUND)? as usize;
                if i.checked_add(22).and_then(|n| n.checked_add(comment_len)) == Some(tail.len()) {
                    eocd_pos = Some(i);
                    break;
                }
            }
        }
    }
    let Some(eocd) = eocd_pos else {
        return Err(Error::refused(EOCD_NOT_FOUND));
    };

    let mut count = read_u16(&tail, eocd + 10, EOCD_NOT_FOUND)? as u64;
    let mut central_size = read_u32(&tail, eocd + 12, EOCD_NOT_FOUND)? as u64;
    let mut central_offset = read_u32(&tail, eocd + 16, EOCD_NOT_FOUND)? as u64;

    // A ZIP64 locator right before the end record points at the ZIP64 end record.
    const DAMAGED64: &str = "Archive ZIP64 directory is damaged.";
    if let Some(loc_pos) = eocd.checked_sub(20) {
        let loc_sig = read_u32(&tail, loc_pos, DAMAGED64)?;
        if loc_sig == ZIP64_LOCATOR_SIG {
            let eocd64_offset = read_u64(&tail, loc_pos + 8, DAMAGED64)?;
            let eocd64 = read_exact_at(reader, total, eocd64_offset, 56)
                .map_err(|_| Error::refused(DAMAGED64))?;
            if read_u32(&eocd64, 0, DAMAGED64)? != ZIP64_EOCD_SIG {
                return Err(Error::refused(DAMAGED64));
            }
            count = read_u64(&eocd64, 32, DAMAGED64)?;
            central_size = read_u64(&eocd64, 40, DAMAGED64)?;
            central_offset = read_u64(&eocd64, 48, DAMAGED64)?;
        }
    }

    const OUT_OF_BOUNDS: &str = "Archive directory is out of bounds.";
    let central_end = central_offset
        .checked_add(central_size)
        .ok_or_else(|| Error::refused(OUT_OF_BOUNDS))?;
    if count > max_entries as u64 || central_end > total {
        return Err(Error::refused(OUT_OF_BOUNDS));
    }

    reader
        .seek(SeekFrom::Start(central_offset))
        .map_err(|e| Error::io(format!("Archive seek failed: {e}")))?;
    let mut central = BufReader::with_capacity(CHUNK, reader.by_ref().take(central_size));
    let mut entries = BTreeMap::new();
    const DAMAGED: &str = "Archive central directory is damaged.";
    const TRUNCATED: &str = "Archive directory entry is truncated.";
    let mut header = [0u8; 46];
    for _ in 0..count {
        read_exact_stream(&mut central, &mut header, DAMAGED)?;
        if read_u32(&header, 0, DAMAGED)? != ZIP_CENTRAL_SIG {
            return Err(Error::refused(DAMAGED));
        }
        let flags = read_u16(&header, 8, DAMAGED)?;
        let method = read_u16(&header, 10, DAMAGED)?;
        let crc = read_u32(&header, 16, DAMAGED)?;
        let mut compressed_size = read_u32(&header, 20, DAMAGED)? as u64;
        let mut size = read_u32(&header, 24, DAMAGED)? as u64;
        let name_len = read_u16(&header, 28, DAMAGED)? as usize;
        let extra_len = read_u16(&header, 30, DAMAGED)? as usize;
        let comment_len = read_u16(&header, 32, DAMAGED)? as usize;
        let external_attrs = read_u32(&header, 38, DAMAGED)?;
        let mut offset = read_u32(&header, 42, DAMAGED)? as u64;

        if name_len > MAX_NAME {
            return Err(Error::refused("Invalid archive path"));
        }
        let mut name_bytes = vec![0u8; name_len];
        read_exact_stream(&mut central, &mut name_bytes, TRUNCATED)?;
        let mut extra = vec![0u8; extra_len];
        read_exact_stream(&mut central, &mut extra, TRUNCATED)?;
        skip_stream(&mut central, comment_len, TRUNCATED)?;
        let name = String::from_utf8(name_bytes)
            .map_err(|_| Error::refused("Archive entry name is not valid UTF-8."))?;

        // 64-bit sizes and offset from the ZIP64 extra block, in the order the format gives.
        if size == 0xffff_ffff || compressed_size == 0xffff_ffff || offset == 0xffff_ffff {
            let mut ep = 0usize;
            while ep.checked_add(4).is_some_and(|end| end <= extra.len()) {
                let id = read_u16(&extra, ep, TRUNCATED)?;
                let len = read_u16(&extra, ep + 2, TRUNCATED)? as usize;
                let block_start = ep + 4;
                let avail = extra.len().saturating_sub(block_start);
                let block = slice_at(&extra, block_start, len.min(avail), TRUNCATED)?;
                if id == ZIP64_EXTRA_ID {
                    let mut bp = 0usize;
                    if size == 0xffff_ffff && bp.checked_add(8).is_some_and(|e| e <= block.len()) {
                        size = read_u64(block, bp, TRUNCATED)?;
                        bp += 8;
                    }
                    if compressed_size == 0xffff_ffff
                        && bp.checked_add(8).is_some_and(|e| e <= block.len())
                    {
                        compressed_size = read_u64(block, bp, TRUNCATED)?;
                        bp += 8;
                    }
                    if offset == 0xffff_ffff && bp.checked_add(8).is_some_and(|e| e <= block.len())
                    {
                        offset = read_u64(block, bp, TRUNCATED)?;
                    }
                    break;
                }
                ep = block_start.saturating_add(len);
            }
        }
        if entries.contains_key(&name) {
            return Err(Error::refused(format!(
                "Archive contains duplicate entry: {name}"
            )));
        }
        entries.insert(
            name.clone(),
            ZipEntry {
                name,
                method,
                crc,
                compressed_size,
                size,
                offset,
                flags,
                external_attrs,
            },
        );
    }
    Ok(entries)
}

/// The offset where an entry's bytes begin, after its local header's name and extra block.
pub(crate) fn entry_data_offset<R: Read + Seek>(
    reader: &mut R,
    total: u64,
    entry: &ZipEntry,
) -> Result<u64> {
    let err = format!("Archive local header is damaged: {}", entry.name);
    let header = read_exact_at(reader, total, entry.offset, 30)?;
    if read_u32(&header, 0, &err).map_err(|_| Error::damaged(&err))? != ZIP_LOCAL_SIG {
        return Err(Error::damaged(err));
    }
    let name_len = read_u16(&header, 26, &err)? as u64;
    let extra_len = read_u16(&header, 28, &err)? as u64;
    entry
        .offset
        .checked_add(30)
        .and_then(|n| n.checked_add(name_len))
        .and_then(|n| n.checked_add(extra_len))
        .ok_or_else(|| Error::damaged(err))
}

/// Reads and checks the whole of a small entry (a manifest, an index, a preparation record),
/// stored or deflated: at most `max_bytes`, its recorded size and CRC-32 matching what was read.
pub(crate) fn read_entry_bytes<R: Read + Seek>(
    reader: &mut R,
    total: u64,
    entry: &ZipEntry,
    max_bytes: u64,
) -> Result<Vec<u8>> {
    if entry.size > max_bytes || entry.compressed_size > max_bytes {
        return Err(Error::refused("Invalid content manifest"));
    }
    let data_offset = entry_data_offset(reader, total, entry)?;
    let raw = read_exact_at(reader, total, data_offset, entry.compressed_size as usize)?;
    let data = match entry.method {
        0 => raw,
        8 => {
            let mut out = Vec::new();
            // One byte past the recorded size catches an entry that inflates larger.
            flate2::read::DeflateDecoder::new(&raw[..])
                .take(entry.size + 1)
                .read_to_end(&mut out)
                .map_err(|e| Error::damaged(format!("Failed decompressing {}: {e}", entry.name)))?;
            out
        }
        _ => {
            return Err(Error::refused(format!(
                "Unsupported archive compression method for {}",
                entry.name
            )))
        }
    };
    if data.len() as u64 != entry.size {
        return Err(Error::damaged(format!(
            "Archive entry size mismatch: {}",
            entry.name
        )));
    }
    let mut crc = Crc32Hasher::new();
    crc.update(&data);
    if crc.finalize() != entry.crc {
        return Err(Error::damaged(format!(
            "Archive checksum mismatch: {}",
            entry.name
        )));
    }
    Ok(data)
}

/// A reader of one entry's file bytes (stored or deflated), positioned at its start.
pub(crate) fn entry_reader<'a, R: Read + Seek>(
    reader: &'a mut R,
    total: u64,
    entry: &ZipEntry,
) -> Result<Box<dyn Read + 'a>> {
    let data_offset = entry_data_offset(reader, total, entry)?;
    reader
        .seek(SeekFrom::Start(data_offset))
        .map_err(|e| Error::io(format!("Seek failed: {e}")))?;
    let limited = reader.take(entry.compressed_size);
    match entry.method {
        0 => Ok(Box::new(limited)),
        8 => Ok(Box::new(flate2::read::DeflateDecoder::new(
            BufReader::with_capacity(CHUNK, limited),
        ))),
        _ => Err(Error::refused(format!(
            "Unsupported archive compression method for {}",
            entry.name
        ))),
    }
}

/// The length of a seekable source, leaving its position at the start.
pub(crate) fn stream_len<R: Seek>(reader: &mut R) -> Result<u64> {
    let len = reader
        .seek(SeekFrom::End(0))
        .map_err(|e| Error::io(format!("Failed to stat archive: {e}")))?;
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|e| Error::io(format!("Archive seek failed: {e}")))?;
    Ok(len)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    impl<W: Write> ZipStoreWriter<W> {
        /// A writer whose first byte lands at `offset` of a larger file.
        fn starting_at(out: W, offset: u64) -> Self {
            Self {
                out,
                offset,
                entries: Vec::new(),
            }
        }
    }

    /// `bytes` placed at `base` in a file of zeros: a huge archive without the huge buffer.
    struct Sparse {
        base: u64,
        bytes: Vec<u8>,
        pos: u64,
    }

    impl Read for Sparse {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let end = self.base + self.bytes.len() as u64;
            if self.pos >= end || buf.is_empty() {
                return Ok(0);
            }
            if self.pos < self.base {
                let n = buf.len().min((self.base - self.pos) as usize);
                buf[..n].fill(0);
                self.pos += n as u64;
                return Ok(n);
            }
            let at = (self.pos - self.base) as usize;
            let n = buf.len().min(self.bytes.len() - at);
            buf[..n].copy_from_slice(&self.bytes[at..at + n]);
            self.pos += n as u64;
            Ok(n)
        }
    }

    impl Seek for Sparse {
        fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
            let end = self.base + self.bytes.len() as u64;
            self.pos = match to {
                SeekFrom::Start(n) => n,
                SeekFrom::End(d) => end.checked_add_signed(d).unwrap_or(0),
                SeekFrom::Current(d) => self.pos.checked_add_signed(d).unwrap_or(0),
            };
            Ok(self.pos)
        }
    }

    #[test]
    fn more_than_65534_entries_use_the_zip64_end_records() {
        let mut writer = ZipStoreWriter::new(Cursor::new(Vec::new()));
        for i in 0..70_000u32 {
            writer
                .add_bytes(&format!("maps/zz/{i}"), b"", FILE_MODE)
                .unwrap();
        }
        let (cursor, len) = writer.finish().unwrap();
        let bytes = cursor.into_inner();
        assert_eq!(bytes.len() as u64, len);
        // The end record says 0xffff entries and the ZIP64 end record the real count.
        let n = bytes.len();
        assert_eq!(&bytes[n - 12..n - 10], &[0xff, 0xff]);
        assert_eq!(&bytes[n - 42..n - 38], &ZIP64_LOCATOR_SIG.to_le_bytes());
        let mut reader = Cursor::new(bytes);
        let entries = read_zip_entries(&mut reader, len, 100_000).unwrap();
        assert_eq!(entries.len(), 70_000);
        assert!(read_zip_entries(&mut reader, len, 69_999).is_err());
    }

    #[test]
    fn entries_past_4_gib_carry_their_offsets_in_zip64_blocks() {
        let base = 5u64 << 30;
        let mut writer = ZipStoreWriter::starting_at(Cursor::new(Vec::new()), base);
        writer
            .add_bytes("bfe-content-manifest.json", b"{\"zz\":1}", MANIFEST_MODE)
            .unwrap();
        let data = b"invented bytes past four gigabytes";
        let mut crc = Crc32Hasher::new();
        crc.update(data);
        writer
            .add_stream(
                "maps/zz/far.bin",
                &mut &data[..],
                data.len() as u64,
                crc.finalize(),
                &mut |_| Ok(()),
            )
            .unwrap();
        let (cursor, len) = writer.finish().unwrap();
        let mut sparse = Sparse {
            base,
            bytes: cursor.into_inner(),
            pos: 0,
        };
        let entries = read_zip_entries(&mut sparse, len, 10).unwrap();
        let far = &entries["maps/zz/far.bin"];
        assert!(far.offset > base);
        assert_eq!(far.size, data.len() as u64);
        let got = read_entry_bytes(&mut sparse, len, far, 1024).unwrap();
        assert_eq!(got, data);
        let mut all = Vec::new();
        entry_reader(&mut sparse, len, far)
            .unwrap()
            .read_to_end(&mut all)
            .unwrap();
        assert_eq!(all, data);
    }

    #[test]
    fn a_stream_that_changed_is_refused() {
        let mut writer = ZipStoreWriter::new(Cursor::new(Vec::new()));
        let err = writer
            .add_stream("maps/zz/a.bin", &mut &b"abc"[..], 3, 0, &mut |_| Ok(()))
            .unwrap_err();
        assert!(err.message().contains("changed"));
        let err = writer
            .add_stream("maps/zz/b.bin", &mut &b"abc"[..], 4, 0, &mut |_| Ok(()))
            .unwrap_err();
        assert!(err.message().contains("size changed"));
    }
}
