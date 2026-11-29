// SPDX-License-Identifier: GPL-3.0-only
//! Packing invented prepared content and unpacking it again.

mod common;

use std::fs;
use std::io::Cursor;
use std::path::Path;

use bfepack::{create_pack, ErrorKind, Game, Pack, PackOptions, UnpackOptions};
use common::*;

const CREATED: &str = "2026-11-29T12:00:00.000Z";

fn options(games: &[Game]) -> PackOptions {
    PackOptions {
        games: games.to_vec(),
        created: Some(CREATED.into()),
        force: false,
    }
}

/// The invented 2004 game with a second map whose ground file is a hard link of the first's.
fn linked_game1() -> Vec<F> {
    let mut files = game1();
    files.push(f("maps/zz2/map.json", b"{\"map\":\"zz2\"}"));
    files.push(alias(
        "maps/zz2/ground.bin",
        b"invented ground bytes",
        "maps/zz1/ground.bin",
    ));
    files
}

/// The invented 2005 game with a shared bank linked from two maps and a top-level list.
fn linked_game2() -> Vec<F> {
    let mut files = game2();
    files.push(f("missions.json", b"[\"zz9\"]"));
    files.push(f("sound/shared.bank", &[7u8; 70_000]));
    files.push(alias(
        "maps/zz9/sound.bank",
        &[7u8; 70_000],
        "sound/shared.bank",
    ));
    files.push(alias(
        "maps/zz8/sound.bank",
        &[7u8; 70_000],
        "sound/shared.bank",
    ));
    files.push(f("maps/zz8/map.json", b"{\"map\":\"zz8\"}"));
    files
}

/// The content files of an invented folder (no locks, no marker, no receipt).
fn content_tree(root: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    tree(root)
        .into_iter()
        .filter(|(k, _)| {
            !k.ends_with(".prepare.lock")
                && !k.contains(".locks/")
                && !k.ends_with(".bfe-family.json")
                && !k.ends_with(".bfe-import.json")
        })
        .collect()
}

#[cfg(unix)]
fn same_inode(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let (a, b) = (fs::metadata(a).unwrap(), fs::metadata(b).unwrap());
    a.ino() == b.ino() && a.dev() == b.dev()
}

#[test]
fn packs_and_unpacks_one_game() {
    let s = Scratch::new("one");
    let content = s.path().join("content");
    write_content(&content, Some(&linked_game1()), None);
    let out = s.path().join("packs").join("one.bfepack");
    let summary = create_pack(&content, &out, &options(&[]), &mut |_| Ok(())).unwrap();
    assert!(!summary.several);
    assert_eq!(summary.games.len(), 1);
    assert_eq!(summary.games[0].files, 6);
    assert_eq!(summary.games[0].stored_files, 5);
    assert_eq!(summary.archive_bytes, fs::metadata(&out).unwrap().len());

    let mut pack = Pack::open(&out).unwrap();
    assert!(pack.index().is_none());
    let info = pack.info();
    assert_eq!(info.format, "battlefront-eternal-content");
    assert_eq!(info.games[0].aliases, 1);
    assert_eq!(info.games[0].maps, vec!["zz1", "zz2"]);
    assert_eq!(
        info.games[0].prepared.as_ref().unwrap().complete,
        Some(true)
    );
    let report = pack.verify(&mut |_| Ok(())).unwrap();
    assert!(report.passed());
    assert_eq!(report.files, 5);
    assert_eq!(report.records, 6);

    let dest = s.path().join("unpacked");
    let done = pack
        .unpack(&dest, &UnpackOptions::default(), &mut |_| Ok(()))
        .unwrap();
    assert_eq!(done.games[0].dir, dest);
    assert_eq!(content_tree(&dest), content_tree(&content));
    // The receipt is the game's manifest as the pack stores it.
    let manifest = pack.entries()["bfe-content-manifest.json"].clone();
    let receipt = fs::read(dest.join(".bfe-import.json")).unwrap();
    let bytes = fs::read(&out).unwrap();
    assert_eq!(manifest.offset, 0);
    assert_eq!(receipt, bytes[55..55 + manifest.size as usize].to_vec());
    #[cfg(unix)]
    if done.links {
        assert!(same_inode(
            &dest.join("maps/zz1/ground.bin"),
            &dest.join("maps/zz2/ground.bin")
        ));
    }
    assert!(no_leftovers(s.path()));
}

#[test]
fn packs_both_games_and_unpacks_them_as_the_app_lays_them_out() {
    let s = Scratch::new("both");
    let content = s.path().join("content");
    write_content(&content, Some(&linked_game1()), Some(&linked_game2()));
    let out = s.path().join("both.bfepack");
    let summary = create_pack(&content, &out, &options(&[]), &mut |_| Ok(())).unwrap();
    assert!(summary.several);
    assert_eq!(
        summary.games.iter().map(|g| g.game).collect::<Vec<_>>(),
        Game::ALL.to_vec()
    );

    let mut pack = Pack::open(&out).unwrap();
    let index = pack.index().unwrap().clone();
    assert_eq!(index.format, "battlefront-eternal-content-pack");
    assert_eq!(index.version, 2);
    assert_eq!(index.games[1].family, "swbf2");
    assert_eq!(index.games[1].stored, index.games[1].bytes - 2 * 70_000);
    // The 2005 folder's machinery is not packed.
    assert!(pack
        .entries()
        .keys()
        .all(|k| !k.contains("lock") && !k.contains(".bfe-family")));
    assert!(pack.verify(&mut |_| Ok(())).unwrap().passed());

    let dest = s.path().join("unpacked");
    pack.unpack(&dest, &UnpackOptions::default(), &mut |_| Ok(()))
        .unwrap();
    assert_eq!(content_tree(&dest), content_tree(&content));
    let inner = dest.join("swbf2").join(".content");
    assert_eq!(
        fs::read_to_string(inner.join(".bfe-family.json")).unwrap(),
        bfepack::SWBF2_MARKER_BODY
    );
    assert!(inner.join(".bfe-import.json").is_file());
    assert!(dest.join(".bfe-import.json").is_file());
    assert!(!inner.join(".prepare.lock").exists());
}

#[test]
fn the_same_content_and_time_give_the_same_bytes() {
    let s = Scratch::new("same");
    let content = s.path().join("content");
    write_content(&content, Some(&linked_game1()), Some(&linked_game2()));
    for games in [vec![Game::Swbf1], vec![Game::Swbf2], vec![]] {
        let a = s.path().join("a.bfepack");
        let b = s.path().join("b.bfepack");
        create_pack(&content, &a, &options(&games), &mut |_| Ok(())).unwrap();
        create_pack(&content, &b, &options(&games), &mut |_| Ok(())).unwrap();
        assert_eq!(fs::read(&a).unwrap(), fs::read(&b).unwrap());
        // The manifest (or index) is the first entry.
        let bytes = fs::read(&a).unwrap();
        assert_eq!(&bytes[30..30 + 25], b"bfe-content-manifest.json");
        fs::remove_file(&a).unwrap();
        fs::remove_file(&b).unwrap();
    }
}

#[test]
fn unpack_keeps_an_existing_folder_unless_asked_to_replace_it() {
    let s = Scratch::new("replace");
    let content = s.path().join("content");
    write_content(&content, Some(&game1()), None);
    let out = s.path().join("one.bfepack");
    create_pack(&content, &out, &options(&[]), &mut |_| Ok(())).unwrap();
    let dest = s.path().join("dest");
    fs::create_dir_all(&dest).unwrap();
    fs::write(dest.join("keep.txt"), b"mine").unwrap();
    let mut pack = Pack::open(&out).unwrap();
    let err = pack
        .unpack(&dest, &UnpackOptions::default(), &mut |_| Ok(()))
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Destination);
    assert_eq!(fs::read(dest.join("keep.txt")).unwrap(), b"mine");
    let replace = UnpackOptions {
        replace: true,
        ..UnpackOptions::default()
    };
    // A folder that is not a content folder is never replaced, even when asked.
    let err = pack.unpack(&dest, &replace, &mut |_| Ok(())).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Destination);
    assert_eq!(fs::read(dest.join("keep.txt")).unwrap(), b"mine");
    // A content folder is, when asked: an earlier unpack with a stray file.
    fs::remove_dir_all(&dest).unwrap();
    pack.unpack(&dest, &UnpackOptions::default(), &mut |_| Ok(()))
        .unwrap();
    fs::write(dest.join("maps").join("stray.txt"), b"old").unwrap();
    pack.unpack(&dest, &replace, &mut |_| Ok(())).unwrap();
    assert!(!dest.join("maps").join("stray.txt").exists());
    assert_eq!(content_tree(&dest), content_tree(&content));
    // Never the folder that holds the pack itself.
    let inner = dest.join("maps").join("again.bfepack");
    fs::copy(&out, &inner).unwrap();
    let err = Pack::open(&inner)
        .unwrap()
        .unpack(&dest, &replace, &mut |_| Ok(()))
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Destination);
    assert!(inner.exists());
    fs::remove_file(&inner).unwrap();
    // An empty folder is simply used.
    let empty = s.path().join("empty");
    fs::create_dir_all(&empty).unwrap();
    pack.unpack(&empty, &UnpackOptions::default(), &mut |_| Ok(()))
        .unwrap();
    assert_eq!(content_tree(&empty), content_tree(&content));
    // A file in the way is refused.
    let file = s.path().join("file");
    fs::write(&file, b"x").unwrap();
    let err = pack.unpack(&file, &replace, &mut |_| Ok(())).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Destination);
    assert!(no_leftovers(s.path()));
}

#[test]
fn unpack_refuses_a_folder_inside_prepared_content() {
    let s = Scratch::new("inside");
    let content = s.path().join("content");
    write_content(&content, Some(&game1()), None);
    let out = s.path().join("one.bfepack");
    create_pack(&content, &out, &options(&[]), &mut |_| Ok(())).unwrap();
    let mut pack = Pack::open(&out).unwrap();
    let err = pack
        .unpack(
            &content.join("maps").join("nested"),
            &UnpackOptions::default(),
            &mut |_| Ok(()),
        )
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Destination);
    assert!(!content.join("maps").join("nested").exists());
}

#[test]
fn unpack_can_copy_and_can_pick_one_game() {
    let s = Scratch::new("copy");
    let content = s.path().join("content");
    write_content(&content, Some(&linked_game1()), Some(&linked_game2()));
    let out = s.path().join("both.bfepack");
    create_pack(&content, &out, &options(&[]), &mut |_| Ok(())).unwrap();
    let mut pack = Pack::open(&out).unwrap();
    let only2 = UnpackOptions {
        games: vec![Game::Swbf2],
        links: Some(false),
        ..UnpackOptions::default()
    };
    let dest = s.path().join("dest");
    let done = pack.unpack(&dest, &only2, &mut |_| Ok(())).unwrap();
    assert!(!done.links);
    assert_eq!(done.games.len(), 1);
    assert!(!dest.join(".bfe-import.json").exists());
    let inner = dest.join("swbf2").join(".content");
    assert_eq!(
        content_tree(&inner),
        content_tree(&content.join("swbf2").join(".content"))
    );
    #[cfg(unix)]
    assert!(!same_inode(
        &inner.join("maps/zz9/sound.bank"),
        &inner.join("sound/shared.bank")
    ));
    // Asking for a game the pack does not hold is refused.
    let one = s.path().join("one.bfepack");
    create_pack(&content, &one, &options(&[Game::Swbf1]), &mut |_| Ok(())).unwrap();
    let mut pack = Pack::open(&one).unwrap();
    let err = pack
        .unpack(&s.path().join("x"), &only2, &mut |_| Ok(()))
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Refused);
}

#[test]
fn unpack_restores_modification_times() {
    let s = Scratch::new("mtime");
    let content = s.path().join("content");
    write_content(&content, Some(&game1()), None);
    let when = std::time::UNIX_EPOCH + std::time::Duration::from_millis(1_700_000_000_250);
    let file = fs::OpenOptions::new()
        .write(true)
        .open(content.join("maps/zz1/ground.bin"))
        .unwrap();
    file.set_modified(when).unwrap();
    drop(file);
    let out = s.path().join("one.bfepack");
    create_pack(&content, &out, &options(&[]), &mut |_| Ok(())).unwrap();
    let dest = s.path().join("dest");
    Pack::open(&out)
        .unwrap()
        .unpack(&dest, &UnpackOptions::default(), &mut |_| Ok(()))
        .unwrap();
    let got = fs::metadata(dest.join("maps/zz1/ground.bin"))
        .unwrap()
        .modified()
        .unwrap();
    let diff = got.duration_since(when).unwrap_or_else(|e| e.duration());
    assert!(diff.as_millis() <= 1, "{diff:?}");
}

#[test]
fn pack_refuses_bad_destinations() {
    let s = Scratch::new("dest");
    let content = s.path().join("content");
    write_content(&content, Some(&game1()), None);
    let err = create_pack(
        &content,
        &content.join("maps").join("x.bfepack"),
        &options(&[]),
        &mut |_| Ok(()),
    )
    .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Destination);
    let out = s.path().join("one.bfepack");
    create_pack(&content, &out, &options(&[]), &mut |_| Ok(())).unwrap();
    let err = create_pack(&content, &out, &options(&[]), &mut |_| Ok(())).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Destination);
    let force = PackOptions {
        force: true,
        ..options(&[])
    };
    create_pack(&content, &out, &force, &mut |_| Ok(())).unwrap();
    let other = s.path().join("notes.txt");
    fs::write(&other, b"not a pack").unwrap();
    let err = create_pack(&content, &other, &force, &mut |_| Ok(())).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Destination);
    assert_eq!(fs::read(&other).unwrap(), b"not a pack");
    // No temporary file is left beside the destinations.
    assert!(fs::read_dir(s.path())
        .unwrap()
        .flatten()
        .all(|e| !e.file_name().to_string_lossy().ends_with(".part")));
}

#[test]
fn pack_refuses_unfinished_busy_or_strange_content() {
    let s = Scratch::new("source");
    // Nothing prepared.
    let empty = s.path().join("empty");
    fs::create_dir_all(&empty).unwrap();
    let err = create_pack(
        &empty,
        &s.path().join("x.bfepack"),
        &options(&[]),
        &mut |_| Ok(()),
    )
    .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Source);
    // A preparation that did not finish, or skipped a step.
    for record in [
        r#"{"version":2,"complete":false,"failed":[],"skipped":[]}"#,
        r#"{"version":2,"complete":true,"failed":["map:zz1"],"skipped":[]}"#,
        r#"{"version":2,"complete":true}"#,
    ] {
        let dir = s.path().join("unfinished");
        let _ = fs::remove_dir_all(&dir);
        let mut files = game1();
        files[0] = f(".prepare.json", record.as_bytes());
        write_content(&dir, Some(&files), None);
        let err = create_pack(
            &dir,
            &s.path().join("x.bfepack"),
            &options(&[]),
            &mut |_| Ok(()),
        )
        .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Source, "{record}");
    }
    // A 2005 record that is not complete.
    let dir = s.path().join("unfinished2");
    let mut files = game2();
    files[0] = f(
        ".prepare-swbf2.json",
        br#"{"family":"swbf2","complete":false}"#,
    );
    write_content(&dir, None, Some(&files));
    let err = create_pack(
        &dir,
        &s.path().join("x.bfepack"),
        &options(&[]),
        &mut |_| Ok(()),
    )
    .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Source);
    // The 2005 game's own folder instead of the content folder that holds it.
    let dir = s.path().join("good");
    write_content(&dir, Some(&game1()), Some(&game2()));
    let err = create_pack(
        &dir.join("swbf2").join(".content"),
        &s.path().join("x.bfepack"),
        &options(&[]),
        &mut |_| Ok(()),
    )
    .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Source);
    // A game that is not prepared there.
    let only1 = s.path().join("only1");
    write_content(&only1, Some(&game1()), None);
    let err = create_pack(
        &only1,
        &s.path().join("x.bfepack"),
        &options(&[Game::Swbf2]),
        &mut |_| Ok(()),
    )
    .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Source);
    // A preparation running now: the tools' lock is held.
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(dir.join("swbf2").join(".content").join(".prepare.lock"))
        .unwrap();
    lock.try_lock().unwrap();
    let err = create_pack(
        &dir,
        &s.path().join("x.bfepack"),
        &options(&[]),
        &mut |_| Ok(()),
    )
    .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Source);
    assert!(err.message().contains("preparation is running"));
    drop(lock);
    create_pack(
        &dir,
        &s.path().join("x.bfepack"),
        &options(&[]),
        &mut |_| Ok(()),
    )
    .unwrap();
    // A name the pack keeps for itself inside the 2005 folder.
    let named = s.path().join("named");
    let mut files = game2();
    files.push(f("bfe-content-manifest.json", b"{}"));
    write_content(&named, None, Some(&files));
    let err = create_pack(
        &named,
        &s.path().join("y.bfepack"),
        &options(&[]),
        &mut |_| Ok(()),
    )
    .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Source);
}

#[cfg(unix)]
#[test]
fn pack_refuses_links_inside_content() {
    let s = Scratch::new("links");
    let dir = s.path().join("content");
    write_content(&dir, Some(&game1()), Some(&game2()));
    std::os::unix::fs::symlink("/", dir.join("maps").join("zz1").join("escape")).unwrap();
    let err = create_pack(
        &dir,
        &s.path().join("x.bfepack"),
        &options(&[Game::Swbf1]),
        &mut |_| Ok(()),
    )
    .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Source);
    assert!(err.message().contains("symbolic links"));
    let inner = dir.join("swbf2").join(".content");
    std::os::unix::fs::symlink("/", inner.join("scripts").join("escape")).unwrap();
    let err = create_pack(
        &dir,
        &s.path().join("x.bfepack"),
        &options(&[Game::Swbf2]),
        &mut |_| Ok(()),
    )
    .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Source);
    // A linked top folder.
    let other = s.path().join("other");
    write_content(&other, Some(&game1()), None);
    fs::remove_dir_all(other.join("maps")).unwrap();
    std::os::unix::fs::symlink(dir.join("maps"), other.join("maps")).unwrap();
    let err = create_pack(
        &other,
        &s.path().join("z.bfepack"),
        &options(&[]),
        &mut |_| Ok(()),
    )
    .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Source);
}

#[cfg(target_os = "linux")]
#[test]
fn names_differing_only_in_case_are_stored_once() {
    let s = Scratch::new("case");
    let dir = s.path().join("content");
    let mut files = game1();
    files.push(f("maps/zz1/GROUND.bin", b"invented ground bytes"));
    write_content(&dir, Some(&files), None);
    let out = s.path().join("one.bfepack");
    create_pack(&dir, &out, &options(&[]), &mut |_| Ok(())).unwrap();
    let mut pack = Pack::open(&out).unwrap();
    let record = pack.sections()[0]
        .manifest
        .files
        .iter()
        .find(|x| x.path == "maps/zz1/ground.bin")
        .unwrap()
        .clone();
    assert_eq!(record.link_to.as_deref(), Some("maps/zz1/GROUND.bin"));
    assert_eq!(record.hardlink, Some(false));
    let dest = s.path().join("dest");
    pack.unpack(&dest, &UnpackOptions::default(), &mut |_| Ok(()))
        .unwrap();
    assert_eq!(content_tree(&dest), content_tree(&dir));
}

#[test]
fn a_damaged_pack_fails_verify_and_unpack_without_leaving_anything() {
    let s = Scratch::new("damaged");
    let content = s.path().join("content");
    write_content(&content, Some(&game1()), None);
    let out = s.path().join("one.bfepack");
    create_pack(&content, &out, &options(&[]), &mut |_| Ok(())).unwrap();
    let mut bytes = fs::read(&out).unwrap();
    let needle = b"invented ground bytes";
    let at = bytes
        .windows(needle.len())
        .position(|w| w == needle)
        .unwrap();
    bytes[at + 3] ^= 0x20;
    fs::write(&out, &bytes).unwrap();
    let mut pack = Pack::open(&out).unwrap();
    let report = pack.verify(&mut |_| Ok(())).unwrap();
    assert!(!report.passed());
    assert_eq!(report.failures.len(), 1);
    assert_eq!(report.failures[0].path, "maps/zz1/ground.bin");
    let dest = s.path().join("dest");
    let err = pack
        .unpack(&dest, &UnpackOptions::default(), &mut |_| Ok(()))
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Damaged);
    assert!(!dest.exists());
    assert!(no_leftovers(s.path()));
    // A pack cut short loses its directory and is refused outright.
    let cut = &bytes[..bytes.len() / 2];
    let err = Pack::read(Cursor::new(cut.to_vec())).err().unwrap();
    assert_eq!(err.kind(), ErrorKind::Refused);
}

#[test]
fn a_cancelled_unpack_or_pack_leaves_nothing() {
    let s = Scratch::new("cancel");
    let content = s.path().join("content");
    write_content(&content, Some(&linked_game1()), Some(&linked_game2()));
    let out = s.path().join("both.bfepack");
    let stop = |p: &bfepack::Progress| {
        if p.done > 0 {
            Err(bfepack::Error::new(ErrorKind::Io, "stopped"))
        } else {
            Ok(())
        }
    };
    let err = create_pack(&content, &out, &options(&[]), &mut |p| stop(p)).unwrap_err();
    assert_eq!(err.message(), "stopped");
    assert!(!out.exists());
    create_pack(&content, &out, &options(&[]), &mut |_| Ok(())).unwrap();
    let dest = s.path().join("dest");
    let err = Pack::open(&out)
        .unwrap()
        .unpack(&dest, &UnpackOptions::default(), &mut |p| stop(p))
        .unwrap_err();
    assert_eq!(err.message(), "stopped");
    assert!(!dest.exists());
    assert!(no_leftovers(s.path()));
    assert!(fs::read_dir(s.path())
        .unwrap()
        .flatten()
        .all(|e| !e.file_name().to_string_lossy().ends_with(".part")));
}

#[test]
fn deflated_entries_are_read_like_stored_ones() {
    use std::io::Write;
    let deflate = |data: &[u8]| {
        let mut enc =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(data).unwrap();
        enc.finish().unwrap()
    };
    let files = game1();
    let manifest =
        serde_json::to_vec(&manifest_value("battlefront-eternal-content", &files)).unwrap();
    let mut entries = vec![];
    for (name, data) in std::iter::once(("bfe-content-manifest.json".to_string(), manifest))
        .chain(files.iter().map(|x| (x.path.clone(), x.data.clone())))
    {
        let mut raw = Raw::new(&name, &deflate(&data));
        raw.method = 8;
        raw.crc = Some(crc(&data));
        raw.size = Some(data.len() as u32);
        entries.push(raw);
    }
    let mut pack = Pack::read(Cursor::new(zip(&entries))).unwrap();
    assert!(pack.verify(&mut |_| Ok(())).unwrap().passed());
    let s = Scratch::new("deflate");
    let dest = s.path().join("dest");
    pack.unpack(&dest, &UnpackOptions::default(), &mut |_| Ok(()))
        .unwrap();
    assert_eq!(
        fs::read(dest.join("maps/zz1/ground.bin")).unwrap(),
        b"invented ground bytes"
    );
}
