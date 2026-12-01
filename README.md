# bfepack

A command line tool and Rust library to pack, unpack, list and verify
[Battlefront Eternal](https://github.com/centrevilletech/battlefront-eternal)
(<https://battlefronteternal.com>) content packs (`.bfepack` files) for both
*Star Wars: Battlefront* (2004) and *Star Wars: Battlefront II* (2005), either
game alone or both together in one verified ZIP64 pack.

bfepack is maintained by [Josh Lambert](https://joshlambert.xyz/) at
[Centreville Tech](https://centrevilletech.com).

## What it is for

[Battlefront Eternal](https://battlefronteternal.com) prepares the game data it
plays from your own Steam or GOG copy of *Star Wars: Battlefront* (2004) and
*Star Wars: Battlefront II* (2005). Its **EXPORT CONTENT** menu saves that
prepared content as one `.bfepack` file, and **IMPORT CONTENT** (or **COPY FROM
ANOTHER COMPUTER** on first launch) brings it onto another computer without the
games or the preparation tools.

`bfepack` does the same from a terminal or a script, with the app's own code:

- `bfepack info`, `list` and `verify` look inside a pack and check every byte of
  it against its checksums.
- `bfepack unpack` turns a pack into a content folder, laid out exactly as the
  app's import lays it out.
- `bfepack pack` turns a prepared content folder into a pack the app imports,
  byte for byte the file the app's export writes.

**Your own games, your own computers.** A pack holds content prepared from a
player's own copy of the games. This tool is for moving your own library
between your own machines and tools. Packs made from the games' files are not
for public redistribution, and the Battlefront Eternal project does not host or
share them.

## Install

From the [releases](https://github.com/centrevilletech/bfepack/releases), one
file per system, each with its SHA-256 in `SHA256SUMS`:

| System | File |
| --- | --- |
| Linux x86-64 | `bfepack-<version>-linux-x64.tar.gz` |
| Linux ARM64 | `bfepack-<version>-linux-arm64.tar.gz` |
| Windows x64 | `bfepack-<version>-windows-x64.zip` |
| macOS (Apple silicon) | `bfepack-<version>-macos-arm64.tar.gz` |

```sh
sha256sum -c SHA256SUMS --ignore-missing   # macOS: shasum -a 256 -c SHA256SUMS
tar -xzf bfepack-0.1.0-linux-x64.tar.gz
./bfepack-0.1.0-linux-x64/bfepack --version
```

The macOS build is not signed. If you downloaded it with a browser, clear the
download mark once: `xattr -d com.apple.quarantine ./bfepack`.

Or build it with Rust 1.89 or newer:

```sh
cargo install --locked --git https://github.com/centrevilletech/bfepack bfepack-cli
```

## Use

```sh
bfepack info   library.bfepack                 # format, games, maps, sizes
bfepack list   library.bfepack --game 2005     # every file of one game
bfepack verify library.bfepack                 # every size, CRC-32 and SHA-256
bfepack unpack library.bfepack ./content       # into a new content folder
bfepack pack   ./content library.bfepack       # every prepared game in the folder
bfepack pack   ./content bf2.bfepack --game swbf2
```

`info` on a pack of both games:

```
File      library.bfepack (9,589,241,586 bytes, 9.59 GB)
Format    battlefront-eternal-content-pack version 2 (several games)
Created   2026-11-29T03:10:58.940Z
Entries   48,816

Battlefront (2004) [swbf1]
  Files     41,494 (14,392 stored, 27,102 sharing another file's bytes)
  As files  7,416,195,195 bytes (7.42 GB)
  Stored    4,094,177,670 bytes (4.09 GB)
  Maps      17: ...
  Prepared  record 2, maps 16, sides 3, common 2, complete

Battlefront II (2005) [swbf2]
  Files     152,244 (34,421 stored, 117,823 sharing another file's bytes)
  As files  39,892,205,191 bytes (39.89 GB)
  Stored    5,436,238,808 bytes (5.44 GB)
  Maps      24: ...
  Prepared  record 2, maps 16, sides 3, common 2, generation 14, complete
```

The `Prepared` line gives the preparation versions the content was made with.
An app version whose tools carry other versions prepares the content again, or
(for the 2005 game) declines the pack and asks for a new export.

### Options

| Option | Commands | Meaning |
| --- | --- | --- |
| `--json` | all | print one JSON document on standard output, also for errors (`{"ok": false, "error": {"kind", "message", "exitCode"}}`) |
| `--game <game>` | `pack`, `unpack`, `list` | `swbf1` or `2004`, `swbf2` or `2005`, or `both`; may be given twice |
| `--replace` | `unpack` | replace a content folder that exists (only a content folder, and never the one holding the pack); the old folder is removed only after the new one is in place |
| `--copy` | `unpack` | copy shared files instead of making hard links |
| `--force` | `pack` | replace an existing file, if it is empty or a pack |
| `--created <time>` | `pack` | record this time (`2026-11-29T12:00:00.000Z`) instead of now; `SOURCE_DATE_EPOCH` (seconds) is used when set, so the same folder gives the same file |
| `--quiet`, `-q` | all | no progress line (it is only drawn on a terminal anyway) |

`pack` takes the content folder the app uses: the 2004 game at its top
(`.prepare.json`, `common/`, `sides/`, `maps/`, `audio/`) and the 2005 game in
`swbf2/.content`. One game gives the one-game pack every app version reads;
both give a pack of both games.

### Exit codes

| Code | Meaning |
| --- | --- |
| 0 | done; for `verify`, every file matches |
| 1 | the pack is damaged: a file does not match its size or checksum, or is cut short |
| 2 | the command line is wrong |
| 3 | refused before anything was written: not a pack, an unknown format or version, or content the safety rules refuse |
| 4 | the destination cannot be used: it exists, it is inside prepared content, or the drive has too little free space |
| 5 | the folder to pack is not finished prepared content, is being prepared now, or holds links |
| 6 | reading or writing failed |

## The format in short

A pack is a ZIP archive (ZIP64 past 4 GiB) of stored, uncompressed entries.
Its first entry, `bfe-content-manifest.json`, lists every file of the game's
prepared folder with its size and SHA-256. Files that share their bytes (hard
links, names differing only in case) are stored once and listed as aliases of
the stored one. A pack of both games has a small index there instead, and each
game's one-game pack whole under `swbf1/` and `swbf2/`. Every entry also
carries its ZIP CRC-32. [FORMAT.md](FORMAT.md) describes the format completely,
with what a reader must refuse, and [docs/](docs) has diagrams of both layouts
and of the import.

| Pack | Read by |
| --- | --- |
| One game, 2004 | every Battlefront Eternal version, including preview 393 and earlier |
| One game, 2005 | versions after preview 393 |
| Both games | versions after preview 393 (earlier ones decline it without writing anything) |

## Safety

Everything below is checked before a single file is written, with the app's
rules and limits:

- Every path stays inside its folder: no `..`, no absolute or drive paths, no
  backslashes, colons or control characters, no Windows device names, at most
  1024 bytes, and only the folders prepared content has.
- Only regular files: link, folder and device entries are refused, and so is a
  pack with an encrypted or unknown kind of entry.
- Aliases point only at stored files of the same size and checksum: no chains,
  no loops, no alias of itself.
- Sizes and counts are bounded: at most 300,000 files per game, 256 GiB per
  pack, 64 MiB per manifest; every entry must lie inside the file; a pack with
  more entries than its games can hold is refused before its directory is read.
- Format names and versions this tool does not know are refused, and a newer
  Battlefront Eternal format is named as such.

Then `unpack` stages everything in a new hidden folder beside the destination,
checks every file's size, CRC-32 and SHA-256 as it streams, makes shared files
hard links where the drive takes them (copies on exFAT and FAT), and only then
renames the folder into place. A damaged pack, a full drive or Ctrl-C leaves
nothing at the destination; the next unpack into the same folder removes what an
interrupted one left. `pack` locks the folder against a running preparation,
reads every file twice (once to hash, once to write, checking it did not change
in between), writes to a hidden `.part` file and renames it into place at the
end. Memory stays flat: data streams in 64 KiB pieces.

## Measured

A real library of both games, on a Linux x86-64 server (ext4, the files already
in memory):

| | Time | Peak memory |
| --- | --- | --- |
| `verify` a pack of both games (9.59 GB, 193,738 files) | 9.7 s | 143 MB |
| `unpack` it (47.31 GB as files, 9.6 GB on disk with hard links) | 27 s | 143 MB |
| `pack` both games | 48 s | 197 MB |
| `pack` the 2004 game (4.11 GB) | 11 s | 45 MB |
| `pack` the 2005 game (5.48 GB; 39.89 GB as files) | 21 s | 173 MB |

The packs it wrote were byte for byte the files the app's export wrote from the
same folder (with the same `created` time), the folders it unpacked held the
same files, bytes and hard links as the app's import made, and battles played
from them gave the same world checksums as from the original folder.

## As a library

```rust
use std::path::Path;

fn main() -> bfepack::Result<()> {
    let mut pack = bfepack::Pack::open(Path::new("library.bfepack"))?;
    for game in &pack.info().games {
        println!("{}: {} files, {} maps", game.title, game.files, game.maps.len());
    }
    assert!(pack.verify(&mut |_| Ok(()))?.passed());
    pack.unpack(Path::new("content"), &bfepack::UnpackOptions::default(), &mut |_| Ok(()))?;
    let options = bfepack::PackOptions::default();
    bfepack::create_pack(Path::new("content"), Path::new("again.bfepack"), &options, &mut |_| Ok(()))?;
    Ok(())
}
```

`Pack::read` takes any `Read + Seek` source. Every error has a kind
(`ErrorKind::Refused`, `Damaged`, `Destination`, `Source`, `Io`).

## Tests

`cargo test` runs the reader against invented archives for every refusal
(traversal, absolute and drive paths, device names, links, folders, encrypted
and unknown entries, absurd sizes, offsets and counts, duplicate and
case-conflicting names, alias loops and chains, unknown formats and versions,
inconsistent packs of both games), packs and unpacks invented content folders
(hard links, case variants, modification times, replace and copy modes,
cancellation, damage), and checks ZIP64 records past 65,535 entries and past
4 GiB. No test data here comes from any game: every file and record is made up
by the tests. The `fuzz/` folder holds a `cargo-fuzz` target for the reader.

## Where the code comes from

The library is extracted from Battlefront Eternal
([centrevilletech/battlefront-eternal](https://github.com/centrevilletech/battlefront-eternal),
GPL-3.0-only) at commit `ac707505a` (29 November 2026), from
`rust/bfe-desktop/src/archive.rs` (the stored ZIP reader and writer, the
manifest rules, export and import), `rust/bfe-desktop/src/pack.rs` (the pack of
several games, its index and the staged import), `rust/bfe-desktop/src/swbf2_tree.rs`
(which files of the 2005 folder a pack carries) and `rust/content/src/layout.rs`
(where each game's folder is). The pack of several games came into that
repository with commit `12225c824`; `git log -- rust/bfe-desktop/src/archive.rs
rust/bfe-desktop/src/pack.rs` there shows the full history. The code keeps that
project's licence. Changes made here: the reader takes any `Read + Seek` source
and reads the central directory as a stream; errors carry a kind; the writer
checks each file's CRC-32 again while it writes; the 2005 folder is located and
locked without the app's preparation tools, so a pack is made from content whose
record says it is complete (the app checks its own tool versions when it
imports); the app's progress screens and its "keep the other game" step on
import are left out.

Dependencies (all compatible with GPL-3.0):

| Crate | Licence | Used for |
| --- | --- | --- |
| `crc32fast` | MIT or Apache-2.0 | ZIP CRC-32 |
| `sha2` (with `digest`, `block-buffer`, `crypto-common`, `generic-array`, `typenum`, `cpufeatures`) | MIT or Apache-2.0 (`generic-array`: MIT) | SHA-256 |
| `flate2` (with `miniz_oxide`, `adler2`, `simd-adler32`) | MIT or Apache-2.0 (`miniz_oxide`: also Zlib; `adler2`: also 0BSD; `simd-adler32`: MIT) | reading deflated entries |
| `fs4` (with `rustix`, `linux-raw-sys`, `libc`, `errno`, `bitflags`, `windows-sys`) | MIT or Apache-2.0 (`rustix`, `linux-raw-sys`: also Apache-2.0 with LLVM exception) | free disk space |
| `serde`, `serde_json` (with `itoa`, `memchr`, `zmij`, `serde_derive`, `proc-macro2`, `quote`, `syn`, `unicode-ident`) | MIT or Apache-2.0 (`memchr`: also Unlicense; `zmij`: MIT; `unicode-ident`: also Unicode-3.0) | manifests and JSON output |
| `winapi-util` (Windows only) | Unlicense or MIT | hard link identity on NTFS |

The code has no `unsafe` (`#![forbid(unsafe_code)]` in both crates).

## Licence

bfepack is free software, licensed under the GNU General Public License,
version 3 only (GPL-3.0-only). See [LICENSE](LICENSE).
Copyright (C) 2026 the Battlefront Eternal authors.

## Independent project and trademarks

bfepack and Battlefront Eternal are an independent fan project. They are not
affiliated with or endorsed by Lucasfilm, Disney, Electronic Arts, Aspyr, Valve,
GOG or the developers and publishers of the original games. Star Wars,
Battlefront, Steam and GOG are trademarks of their respective owners.

No original game files are included in this repository or distributed with the
tool. Battlefront Eternal prepares its game data from the player's own Steam or
GOG copy of *Star Wars: Battlefront* (2004) or *Star Wars: Battlefront II*
(2005), and that prepared data is meant to stay with that player.
