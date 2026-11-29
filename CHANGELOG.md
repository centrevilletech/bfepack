# Changelog

## v0.1.0

The initial release of `bfepack`, a command line tool to pack, unpack, list and
verify Battlefront Eternal content packs (`.bfepack`), and the Rust library
behind it. It uses the Battlefront Eternal app's own pack code, so it reads
and writes exactly the files the app's EXPORT CONTENT and IMPORT CONTENT do.

- `bfepack info <pack>`: format, version, games, maps, file counts, sizes as
  stored and as files, and the preparation versions the content was made with.
- `bfepack list <pack>`: every file with its size, and the file it shares
  bytes with.
- `bfepack verify <pack>`: every file's size, CRC-32 and SHA-256; the exit code
  says whether all of them match.
- `bfepack unpack <pack> <folder>`: stages a new folder, checks everything,
  then renames it into place, laid out as the app's import lays it out; shared
  files become hard links where the drive takes them; an existing folder is
  replaced only when asked (`--replace`), and only when it is a content
  folder.
- `bfepack pack <content-folder> <pack>`: one game or both, byte for byte the
  file the app's export writes from the same folder; `--created` or
  `SOURCE_DATE_EPOCH` make it reproducible.
- `--json` on every command for scripts, and documented exit codes.
- The app's safety rules before anything is written: no path traversal,
  absolute or drive paths, links, alias loops, absurd sizes or counts, or
  unknown formats and versions. Free space is checked first, and memory stays
  flat (under 200 MB for a 9.6 GB pack of both games).
- [FORMAT.md](FORMAT.md): the format, written so anyone can implement a reader.
- Programs for Linux x86-64 and ARM64 (static), Windows x64 and macOS on Apple
  silicon, with SHA-256 checksums.

A pack holds content prepared from a player's own copy of the games. It is for
moving your own library between your own computers and tools; packs made from
the games' files are not for public redistribution, and the project does not
host or share them.
