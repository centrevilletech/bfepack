# The `.bfepack` format

A `.bfepack` file carries the prepared content of one game, or of both games, that
Battlefront Eternal makes from a player's own copy of *Star Wars: Battlefront*
(2004) and *Star Wars: Battlefront II* (2005). This document describes the file
completely enough to write a reader or a writer. The reference implementation is
the `bfepack` crate in this repository, which is the Battlefront Eternal app's own
code.

The words MUST, MUST NOT and SHOULD are used as in RFC 2119.

## 1. Overview

- A pack is a ZIP archive (PKWARE APPNOTE 6.3), with ZIP64 records once it passes
  the 32-bit limits. Writers store every entry uncompressed.
- The top entry is `bfe-content-manifest.json`. In a pack of one game it is the
  game's manifest: every file of the game's prepared folder with its size and
  SHA-256. In a pack of several games it is a small index, and each game's
  one-game pack sits whole under a folder named after the game (`swbf1/`,
  `swbf2/`).
- Files that share their bytes (hard links, and names that differ only in letter
  case) are stored once. The other names are listed in the manifest as aliases of
  the stored one.

There are three kinds of pack:

| Kind | Top entry `format` | `version` | Read by |
| --- | --- | --- | --- |
| One game, 2004 | `battlefront-eternal-content` | 1 | every app version, `bfepack` |
| One game, 2005 | `battlefront-eternal-swbf2-content` | 1 | app versions after preview 393, `bfepack` |
| Both games | `battlefront-eternal-content-pack` | 2 | app versions after preview 393, `bfepack` |

Preview 393 and earlier read only the one-game 2004 kind. They decline the other two
before writing anything (their message is "Not prepared game content: ...").

## 2. Layout

### A pack of one game

```
one-game.bfepack (stored ZIP)
+----------------------------------------------------------------+
| bfe-content-manifest.json   manifest: format, version, created, |
|                             source, files[]                     |
| .prepare.json               the game's preparation record       |
| common/common.json          stored files, in manifest order     |
| maps/<id>/map.json          (sorted by path, byte order)        |
| maps/<id>/...                                                   |
| ...                         aliases have no entry of their own  |
+----------------------------------------------------------------+
| central directory, [ZIP64 end record + locator], end record     |
+----------------------------------------------------------------+
```

### A pack of both games

```
both-games.bfepack (stored ZIP)
+--------------------------------------------------------------------+
| bfe-content-manifest.json        index: format, version 2, created, |
|                                  games[] {family, files, bytes,     |
|                                  stored}                            |
| swbf1/bfe-content-manifest.json  the 2004 game's manifest           |
| swbf1/.prepare.json              the 2004 game's stored files       |
| swbf1/common/...  swbf1/maps/... (its one-game pack, whole)         |
| swbf2/bfe-content-manifest.json  the 2005 game's manifest           |
| swbf2/.prepare-swbf2.json        the 2005 game's stored files       |
| swbf2/common/...  swbf2/maps/... swbf2/sound/... swbf2/scripts/...  |
+--------------------------------------------------------------------+
| central directory, ZIP64 end record + locator, end record           |
+--------------------------------------------------------------------+
```

The same drawings as SVG: [docs/one-game-pack.svg](docs/one-game-pack.svg),
[docs/both-games-pack.svg](docs/both-games-pack.svg).

## 3. The container

### Entries

Writers MUST write, for every entry:

| Field | Value |
| --- | --- |
| Method | 0 (stored). Readers MUST also accept 8 (deflate) and refuse every other method. |
| Flags | `0x0800` (the name is UTF-8). Bit 0 (encryption) MUST NOT be set. No data descriptors. |
| Time, date | 0 and `0x0021` (1980-01-01) |
| CRC-32 | the IEEE CRC-32 of the entry's bytes, in the local and the central header |
| Version needed | 20, or 45 when the entry needs ZIP64 |
| Version made by | 45 (central header) |
| External attributes | the Unix mode in the high 16 bits: `0o100644` for content files, `0o100664` for manifests and the index |
| Name | the path, `/` between parts, UTF-8 |
| Comments | none (entry and archive) |

An entry needs ZIP64 when its size or its local header's offset is
`0xFFFFFFFF` or more. Its local header then holds `0xFFFFFFFF` in both size
fields and a ZIP64 extra block (id `0x0001`, 16 bytes: size, compressed size). Its
central header holds `0xFFFFFFFF` in both size fields and the offset field, and a
ZIP64 extra block (id `0x0001`, 24 bytes: size, compressed size, offset).

The archive ends with the ZIP64 end of central directory record and its locator
when it has `0xFFFF` entries or more, or when the central directory's size or
offset is `0xFFFFFFFF` or more, and then always with the classic end record
(holding `0xFFFF` and `0xFFFFFFFF` in the fields that overflowed).

### Order

1. `bfe-content-manifest.json` (the manifest or the index).
2. In a pack of one game: the game's stored files, in the order of its
   manifest's `files`.
3. In a pack of several games: for each game in the index's order (always
   `swbf1` before `swbf2`): `<game>/bfe-content-manifest.json`, then the game's
   stored files, each named `<game>/<path>`.

Readers MUST NOT depend on the order beyond finding the top entry by name.

## 4. The manifest

A JSON object, written compactly (no spaces), members in this order:

```json
{"format":"battlefront-eternal-content","version":1,"created":"2026-11-29T03:10:58.940Z",
 "source":null,
 "files":[
  {"path":".prepare.json","size":1120,"mtime":1764216513000.0,"sha256":"3f1c...64 hex"},
  {"path":"maps/zz1/ground.bin","size":2048,"mtime":1764216513000.0,"sha256":"9a0e..."},
  {"path":"maps/zz2/ground.bin","size":2048,"mtime":1764216513000.0,
   "linkTo":"maps/zz1/ground.bin","hardlink":true,"sha256":"9a0e..."}
 ]}
```

| Member | Meaning |
| --- | --- |
| `format` | `battlefront-eternal-content` (2004) or `battlefront-eternal-swbf2-content` (2005) |
| `version` | `1` |
| `created` | when the pack was made, `YYYY-MM-DDTHH:MM:SS.mmmZ` (UTC). Optional; readers also accept `createdAt`. |
| `source` | `null`, or the fingerprints of the original game files the content was prepared from: `{"base":"GameData","files":[{"path","size","sha256"}]}`, paths relative to the game's `GameData` folder. The app uses them to match the content to a copy of the game on another computer. |
| `files` | every file of the game's prepared folder, sorted by `path` (byte order) |

Each record of `files`:

| Member | Meaning |
| --- | --- |
| `path` | the file's path inside the game's folder |
| `size` | its size in bytes |
| `mtime` | optional: its modification time in milliseconds since 1970 (a JSON number); restored on unpacking |
| `linkTo` | only for an alias: the `path` of the stored file whose bytes it shares |
| `hardlink` | only for an alias: `true` for a hard link, `false` for a name that differs from its target only in letter case |
| `sha256` | the SHA-256 of its bytes, 64 lowercase hexadecimal digits |

A writer lists every file once. The earliest path (in sorted order) of a set of hard
links, or of names equal when compared without regard to case, is stored; every
later one is an alias of it, with the same `size` and `sha256`. Readers MUST
ignore members they do not know.

## 5. The index

The top entry of a pack of several games:

```json
{"format":"battlefront-eternal-content-pack","version":2,"created":"2026-11-29T03:10:58.940Z",
 "games":[{"family":"swbf1","files":41494,"bytes":7416195195,"stored":4094177670},
          {"family":"swbf2","files":152244,"bytes":39892205191,"stored":5436238808}]}
```

| Member | Meaning |
| --- | --- |
| `format` | `battlefront-eternal-content-pack` |
| `version` | `2` |
| `created` | as in the manifest, optional |
| `games` | one record per game, each game at most once: `family` (`swbf1` or `swbf2`), `files` (records in its manifest), `bytes` (the sum of every record's `size`, aliases included), `stored` (the sum of the stored records' `size`) |

## 6. Paths

Every `path`, every `linkTo` and every entry name (after its `<game>/` folder) is
**safe**:

- at most 1024 bytes;
- no character below `0x20`, no `\` and no `:`;
- split on `/`, no part is empty, `.` or `..`, and no part ends in `.` or a space;
- no part's stem (the text before its first `.`, compared without case) is `con`,
  `prn`, `aux`, `nul`, `com1` to `com9` or `lpt1` to `lpt9`.

and is **content of its game**:

- 2004 (`swbf1`): `.prepare.json`, or a path whose first part is `common`, `sides`,
  `maps` or `audio` and that has at least two parts.
- 2005 (`swbf2`): `.prepare-swbf2.json`, or a path whose first part (compared
  without case) is none of `.prepare.lock`, `.locks`, `.bfe-family.json`,
  `.bfe-import.json`, `.prepare-swbf2.tmp`, `.prepare.tmp`, `.prepare.json`,
  `.prepare-swbf2.json`, `.bfe-family.json.<anything>.tmp`, and that is not the
  single name `bfe-content-manifest.json` (any case). These are the folder's
  machinery, which a pack never carries.

## 7. Checksums

- Every entry carries the ZIP CRC-32 of its bytes.
- Every file carries the SHA-256 of its bytes in its game's manifest. An alias has
  no entry; its `size` and `sha256` equal its target's.
- A reader that extracts a file MUST compute both as the bytes pass and refuse the
  file when either differs, when the file is shorter or longer than its `size`,
  or when a deflated entry inflates past its recorded size.

## 8. What a reader must refuse

A reader MUST make all of these checks before it writes anything, and refuse the
pack if any fails. The limits are part of the format: `MAX_FILES` = 300,000
records per manifest, `MAX_BYTES` = 256 GiB of files (aliases included) per
pack, `MAX_MANIFEST` = 64 MiB per manifest or index.

1. **Container.** No end record (a file shorter than 22 bytes, or one whose last
   65,557 bytes hold no end record whose comment reaches exactly to the end); a
   ZIP64 locator that does not point at a ZIP64 end record; more than 600,003
   entries (`2 x MAX_FILES + 3`); a central directory reaching past the end of the
   file; a malformed or short central directory; an entry name that is not UTF-8
   or longer than 1030 bytes; two entries with the same name.
2. **Entries.** An entry whose Unix file type (`(attributes >> 16) & 0o170000`)
   is neither 0 nor a regular file (`0o100000`): links, folders, devices; an
   encrypted entry; a method other than 0 or 8; a stored entry whose compressed
   size differs from its size; an entry whose offset plus compressed size reaches
   past the end of the file.
3. **Top entry.** No `bfe-content-manifest.json`; one larger than `MAX_MANIFEST`;
   one whose bytes do not match its size or CRC-32; one that is not JSON. Then by
   its `format`:
   - `battlefront-eternal-content-pack`: the index rules (4).
   - `battlefront-eternal-content` or `battlefront-eternal-swbf2-content`: the
     manifest rules (5) for that game, the game rules (6) with no folder, and the
     number of entries MUST be the number of stored records plus one.
   - another value starting with `battlefront-eternal`: refused as a file from a
     newer version (say so: the reader is older than the writer).
   - anything else: refused.
4. **Index.** A `version` above 2 is refused as a newer version; otherwise the
   index MUST parse, have `version` 2 and one or two games, each `family` exactly
   `swbf1` or `swbf2` and none twice. For each game, `<family>/bfe-content-manifest.json`
   MUST exist, be at most `MAX_MANIFEST`, match its CRC-32, parse, name the same
   game in its `format`, pass the manifest rules (5) and the game rules (6), and
   its record count, total bytes and stored bytes MUST equal the index's `files`,
   `bytes` and `stored`. The archive MUST hold exactly the index, each game's
   manifest and each game's stored files: the entry count is 1 plus, for each
   game, its stored records plus one, and every entry name is the index's or
   starts with a listed game's folder.
5. **Manifest.** `format` names the expected game and `version` is 1; 1 to
   `MAX_FILES` records; every `path` safe and content of its game (section 6); no
   `path` twice; two paths equal without regard to case only when the later one
   is an alias of the earlier with the same `size` and `sha256`; every `sha256`
   well formed; the running sum of `size` never above `MAX_BYTES`; every `linkTo`
   safe and content of its game, naming a record that is not an alias and is not
   the record itself, with the same `size` and `sha256` (so there are no alias
   chains and no loops); `common/common.json` and at least one
   `maps/<id>/map.json` present; `source`, when not null, with `base` `GameData`,
   at most `MAX_FILES` files, safe paths and well-formed checksums.
6. **Game.** Every entry under the game's folder (other than its manifest) is a
   safe path and content of the game, and every stored record has an entry under
   the game's folder with the record's `size`.
7. **Total.** The games' bytes together are at most `MAX_BYTES`.

## 9. Unpacking: verify, then select

```
 open the pack ---- refuse? ----> stop, nothing written
      |
 stage in a new hidden folder beside the destination
 (2005 marker first, then each game:)
      |
 stream every stored file: size, CRC-32, SHA-256 ---- mismatch? ---> remove the
      |                                                                staging
 restore aliases from their stored files:                              folder;
 hard link (true) where the drive takes one, else a copy;              nothing
 case variant (false) as a copy                                        in use
      |                                                                changes
 write each game's receipt (.bfe-import.json)
      |
 (the app: check the 2005 folder is complete for its tools) -- no? --^
      |
 rename the staging folder into place
      |
 (the app: select it as the content in use)
```

As SVG: [docs/verify-then-select.svg](docs/verify-then-select.svg).

The unpacked folder is a content folder the app can use as it is:

```
<folder>/                        the 2004 game, when the pack holds it
  .prepare.json  .bfe-import.json  common/  sides/  maps/  audio/
  swbf2/.content/                the 2005 game, when the pack holds it
    .prepare-swbf2.json  .bfe-family.json  .bfe-import.json
    common/  maps/  sides/  sound/  scripts/  ...
```

- `.bfe-family.json` holds exactly `{"family": "swbf2", "format": 1}` written on
  three lines with two-space indentation and a final newline.
- Each `.bfe-import.json` is the game's manifest as read, written again compactly
  in the member order of section 4. For a pack written as section 4 describes it
  is byte for byte the stored manifest.
- A stored file gets the `mtime` of its record. A hard-linked alias is a hard link
  where the drive takes one (NTFS, APFS, ext4, btrfs and the like) and a copy where
  it does not (exFAT, FAT). A case variant is a copy; on a drive that ignores case
  it is already present as its target, which is accepted after its SHA-256 is
  checked.
- Free space: the drive MUST have the stored bytes (with hard links) or the bytes
  as files (without) plus 32 MiB, or the unpack is refused before it starts.

## 10. Checks that belong to the app, not to the format

The app, on top of the format, refuses a 2005 pack whose preparation record
(`.prepare-swbf2.json`) names other preparation versions than the tools it ships
with (`swbf2Version`, `version`, `mapImportVersion`, `muzzleVersion`,
`commonVersion`) or does not say `"complete": true`, and accepts an imported
2005 folder only when its inventory is complete for those tools. `bfepack info`
prints these numbers so a person can tell which app versions use a pack as it
is.

## 11. Versions

- The one-game manifest is version 1 under either format name. The pack of
  several games is version 2.
- A change a reader must understand gets a new version (or a new format name);
  readers refuse versions they do not know, and name a newer
  `battlefront-eternal...` format as such.
- Adding members to a manifest record or to the index is not a new version:
  readers ignore members they do not know.
