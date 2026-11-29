// SPDX-License-Identifier: GPL-3.0-only
//! Every refusal of the reader, on invented archives: each is refused when the pack is
//! opened, so an unpack writes nothing.

mod common;

use std::io::Cursor;

use bfepack::{ErrorKind, Pack, UnpackOptions};
use common::*;
use serde_json::json;

const F1: &str = "battlefront-eternal-content";
const F2: &str = "battlefront-eternal-swbf2-content";

/// Opens `bytes` as a pack, expects a refusal whose message contains `words`, and checks that
/// unpacking the same file writes nothing.
fn refused(bytes: Vec<u8>, words: &str) {
    let err = match Pack::read(Cursor::new(bytes.clone())) {
        Ok(_) => panic!("accepted an archive that should be refused for: {words}"),
        Err(e) => e,
    };
    assert_eq!(err.kind(), ErrorKind::Refused, "{err}");
    assert!(
        err.message().contains(words),
        "expected '{words}' in '{}'",
        err.message()
    );
    let scratch = Scratch::new("refused");
    let file = scratch.path().join("x.bfepack");
    std::fs::write(&file, &bytes).unwrap();
    let dest = scratch.path().join("out");
    let result = Pack::open(&file)
        .and_then(|mut p| p.unpack(&dest, &UnpackOptions::default(), &mut |_| Ok(())));
    assert!(result.is_err());
    assert!(!dest.exists());
    assert!(no_leftovers(scratch.path()));
}

fn with_entry(mut entries: Vec<Raw>, extra: Raw) -> Vec<u8> {
    entries.push(extra);
    zip(&entries)
}

#[test]
fn accepts_the_invented_games() {
    let one = Pack::read(Cursor::new(one_game(F1, &game1()))).unwrap();
    assert_eq!(one.sections().len(), 1);
    let both = Pack::read(Cursor::new(both_games(&game1(), &game2()))).unwrap();
    assert_eq!(both.sections().len(), 2);
    let g2 = Pack::read(Cursor::new(one_game(F2, &game2()))).unwrap();
    assert_eq!(g2.sections()[0].game, bfepack::Game::Swbf2);
}

#[test]
fn refuses_files_that_are_not_packs() {
    refused(Vec::new(), "End of central directory");
    refused(
        b"invented bytes that are no archive at all".repeat(10),
        "End of central directory",
    );
    refused(
        zip(&[Raw::new("maps/zz1/map.json", b"{}")]),
        "not a Battlefront Eternal content export",
    );
    let not_json = vec![Raw::new("bfe-content-manifest.json", b"{not json")];
    refused(zip(&not_json), "Unsupported or invalid content export");
}

#[test]
fn refuses_unknown_formats_and_versions() {
    let mut m = manifest_value("something-else", &game1());
    refused(
        zip(&game_entries("", &m, &game1())),
        "Unsupported or invalid content export",
    );
    m["format"] = json!("battlefront-eternal-future-content");
    refused(zip(&game_entries("", &m, &game1())), "newer version");
    let mut m = manifest_value(F1, &game1());
    m["version"] = json!(2);
    refused(
        zip(&game_entries("", &m, &game1())),
        "Unsupported or invalid content export",
    );

    // An index of a newer layout, and one of an older layout.
    let g1 = game1();
    let mut index = index_value(&[("swbf1", &g1)]);
    index["version"] = json!(3);
    let mut entries = vec![Raw::new(
        "bfe-content-manifest.json",
        &serde_json::to_vec(&index).unwrap(),
    )];
    entries.extend(game_entries("swbf1/", &manifest_value(F1, &g1), &g1));
    refused(zip(&entries), "newer version");
    index["version"] = json!(1);
    entries[0] = Raw::new(
        "bfe-content-manifest.json",
        &serde_json::to_vec(&index).unwrap(),
    );
    refused(zip(&entries), "Unsupported or invalid content export");
}

#[test]
fn refuses_unsafe_paths() {
    let base = || game_entries("", &manifest_value(F1, &game1()), &game1());
    for bad in [
        "maps/../../zz",
        "../zz",
        "/maps/zz",
        "maps//zz",
        "maps\\zz",
        "C:/maps/zz",
        "maps/zz:stream",
        "maps/con.txt",
        "maps/LPT1",
        "maps/zz./x",
        "maps/zz /x",
        "maps/./x",
    ] {
        refused(with_entry(base(), Raw::new(bad, b"x")), "rchive path");
    }
    for outside in ["elsewhere/zz", "maps", "zz.bin"] {
        refused(
            with_entry(base(), Raw::new(outside, b"x")),
            "Not prepared game content",
        );
    }
    let long = format!("maps/{}", "z".repeat(1100));
    refused(
        with_entry(base(), Raw::new(&long, b"x")),
        "Invalid archive path",
    );
    let mut not_utf8 = Raw::new("maps/x", b"x");
    not_utf8.name = b"maps/\xff\xfe".to_vec();
    refused(with_entry(base(), not_utf8), "not valid UTF-8");

    // A path in a manifest record is checked as well as the entry names.
    let mut files = game1();
    files.push(f("maps/../zz", b"x"));
    let m = manifest_value(F1, &files);
    refused(zip(&game_entries("", &m, &game1())), "Unsafe archive path");
}

#[test]
fn refuses_the_2005_folder_machinery() {
    for bad in [
        ".prepare.lock",
        ".locks/zz",
        ".bfe-family.json",
        ".bfe-import.json",
        ".prepare.json",
    ] {
        let mut files = game2();
        files.push(f(bad, b"x"));
        refused(one_game(F2, &files), "Not prepared game content");
    }
}

#[test]
fn refuses_links_folders_encryption_and_other_methods() {
    let base = || game_entries("", &manifest_value(F1, &game1()), &game1());
    let mut link = Raw::new("maps/zz1/link", b"maps/zz1/map.json");
    link.mode = 0o120777;
    refused(with_entry(base(), link), "Only regular files");
    let mut folder = Raw::new("maps/zz2/", b"");
    folder.mode = 0o040755;
    refused(with_entry(base(), folder), "Only regular files");
    let mut entries = base();
    entries[2].flags |= 1;
    refused(zip(&entries), "Encrypted");
    let mut entries = base();
    entries[2].method = 12;
    refused(zip(&entries), "compression method");
}

#[test]
fn refuses_absurd_sizes_counts_and_offsets() {
    let base = || game_entries("", &manifest_value(F1, &game1()), &game1());
    // A stored entry whose sizes disagree, one reaching past the end, one starting past it.
    let mut entries = base();
    entries[2].size = Some(u32::MAX - 1);
    refused(zip(&entries), "out of bounds");
    let mut entries = base();
    entries[2].compressed = Some(1 << 30);
    entries[2].size = Some(1 << 30);
    refused(zip(&entries), "out of bounds");
    let mut entries = base();
    entries[3].offset = Some(u32::MAX - 10);
    refused(zip(&entries), "out of bounds");
    // An end record that counts more entries than the directory holds, or absurdly many.
    refused(zip_with(&base(), Some(50)), "directory is damaged");
    let bytes = zip(&base());
    let mut huge = bytes.clone();
    let n = huge.len();
    huge[n - 10..n - 6].copy_from_slice(&u32::MAX.to_le_bytes());
    refused(huge, "out of bounds");
    // A manifest declared larger than any reader reads.
    let mut entries = base();
    entries[0].size = Some(65 * 1024 * 1024);
    entries[0].compressed = Some(65 * 1024 * 1024);
    entries[0].method = 8;
    let bytes = zip(&entries);
    let err = Pack::read(Cursor::new(bytes)).err().unwrap();
    assert_eq!(err.kind(), ErrorKind::Refused);
    // More bytes than a pack may hold.
    let mut files = game1();
    files.push(f("maps/zz1/huge.bin", b"x"));
    let mut m = manifest_value(F1, &files);
    let last = m["files"].as_array().unwrap().len() - 1;
    m["files"][last]["size"] = json!(300u64 * 1024 * 1024 * 1024);
    refused(zip(&game_entries("", &m, &files)), "too large");
}

#[test]
fn refuses_more_records_than_a_manifest_may_list() {
    let mut files = game1();
    for i in 0..300_000 {
        files.push(alias(
            &format!("maps/zz1/a{i}"),
            b"invented ground bytes",
            "maps/zz1/ground.bin",
        ));
    }
    refused(
        one_game(F1, &files),
        "Unsupported or invalid content export",
    );
}

#[test]
fn refuses_duplicates_and_case_conflicts() {
    let base = || game_entries("", &manifest_value(F1, &game1()), &game1());
    refused(
        with_entry(base(), Raw::new("maps/zz1/map.json", b"{}")),
        "duplicate entry",
    );
    let mut files = game1();
    files.push(f("maps/zz1/map.json", b"{}"));
    let m = manifest_value(F1, &files);
    refused(
        zip(&game_entries("", &m, &game1())),
        "Duplicate archive path",
    );
    let mut files = game1();
    files.push(f("maps/zz1/Ground.bin", b"other bytes"));
    refused(one_game(F1, &files), "Conflicting case variants");
}

#[test]
fn refuses_alias_loops_chains_and_mismatches() {
    let ground = b"invented ground bytes";
    // Two aliases of each other: neither is stored.
    let mut files = game1();
    files.push(alias("maps/zz1/a.bin", ground, "maps/zz1/b.bin"));
    files.push(alias("maps/zz1/b.bin", ground, "maps/zz1/a.bin"));
    refused(one_game(F1, &files), "Invalid content alias");
    // An alias of itself.
    let mut files = game1();
    files.push(alias("maps/zz1/a.bin", ground, "maps/zz1/a.bin"));
    refused(one_game(F1, &files), "Invalid content alias");
    // A chain: an alias of an alias.
    let mut files = game1();
    files.push(alias("maps/zz1/a.bin", ground, "maps/zz1/ground.bin"));
    files.push(alias("maps/zz1/b.bin", ground, "maps/zz1/a.bin"));
    refused(one_game(F1, &files), "Invalid content alias");
    // An alias whose bytes differ from its target's.
    let mut files = game1();
    files.push(alias(
        "maps/zz1/a.bin",
        b"other bytes",
        "maps/zz1/ground.bin",
    ));
    refused(one_game(F1, &files), "Invalid content alias");
    // An alias of a file that is not there.
    let mut files = game1();
    files.push(alias("maps/zz1/a.bin", ground, "maps/zz1/missing.bin"));
    refused(one_game(F1, &files), "Invalid content alias");
    // An alias outside the content.
    let mut files = game1();
    files.push(alias("maps/zz1/a.bin", ground, "../ground.bin"));
    refused(one_game(F1, &files), "Unsafe archive path");
}

#[test]
fn refuses_bad_checksums_and_missing_maps() {
    let mut m = manifest_value(F1, &game1());
    m["files"][1]["sha256"] = json!("ABCDEF");
    refused(
        zip(&game_entries("", &m, &game1())),
        "Invalid checksum record",
    );
    let files: Vec<F> = game1()
        .into_iter()
        .filter(|x| !x.path.starts_with("maps/"))
        .collect();
    refused(one_game(F1, &files), "no playable prepared maps");
    let files: Vec<F> = game1()
        .into_iter()
        .filter(|x| x.path != "common/common.json")
        .collect();
    refused(one_game(F1, &files), "no playable prepared maps");
    let mut m = manifest_value(F1, &game1());
    m["source"] = json!({"base": "Elsewhere", "files": []});
    refused(
        zip(&game_entries("", &m, &game1())),
        "Invalid source fingerprint",
    );
}

#[test]
fn refuses_entries_that_do_not_match_the_manifest() {
    let base = || game_entries("", &manifest_value(F1, &game1()), &game1());
    // An entry the manifest does not list.
    refused(
        with_entry(base(), Raw::new("maps/zz1/extra.bin", b"x")),
        "do not match",
    );
    // A listed file that is missing.
    let mut entries = base();
    entries.pop();
    refused(zip(&entries), "do not match");
    // A file whose size differs from its record.
    let mut entries = base();
    let last = entries.len() - 1;
    entries[last].data = b"different length".to_vec();
    refused(zip(&entries), "do not match");
}

#[test]
fn refuses_inconsistent_packs_of_several_games() {
    let (g1, g2) = (game1(), game2());
    let build = |index: serde_json::Value, extra: Option<Raw>| {
        let mut entries = vec![Raw::new(
            "bfe-content-manifest.json",
            &serde_json::to_vec(&index).unwrap(),
        )];
        entries.extend(game_entries("swbf1/", &manifest_value(F1, &g1), &g1));
        entries.extend(game_entries("swbf2/", &manifest_value(F2, &g2), &g2));
        if let Some(extra) = extra {
            entries.push(extra);
        }
        zip(&entries)
    };
    let good = index_value(&[("swbf1", &g1), ("swbf2", &g2)]);
    assert!(Pack::read(Cursor::new(build(good.clone(), None))).is_ok());
    // Counts that differ from the games' manifests.
    let mut index = good.clone();
    index["games"][0]["files"] = json!(99);
    refused(build(index, None), "do not match");
    let mut index = good.clone();
    index["games"][1]["stored"] = json!(1);
    refused(build(index, None), "do not match");
    // An entry outside the games' folders.
    refused(
        build(good.clone(), Some(Raw::new("elsewhere.bin", b"x"))),
        "do not match",
    );
    // The same game twice, a game this reader does not know, no game, three games.
    let mut index = good.clone();
    index["games"][1]["family"] = json!("swbf1");
    refused(build(index, None), "Unsupported or invalid content export");
    let mut index = good.clone();
    index["games"][1]["family"] = json!("swbf3");
    refused(build(index, None), "does not know (swbf3)");
    let mut index = good.clone();
    index["games"] = json!([]);
    refused(build(index, None), "Unsupported or invalid content export");
    let mut index = good.clone();
    let third = index["games"][0].clone();
    index["games"].as_array_mut().unwrap().push(third);
    refused(build(index, None), "Unsupported or invalid content export");
    // A game's manifest that names the other game.
    let mut entries = vec![Raw::new(
        "bfe-content-manifest.json",
        &serde_json::to_vec(&good).unwrap(),
    )];
    entries.extend(game_entries("swbf1/", &manifest_value(F2, &g1), &g1));
    entries.extend(game_entries("swbf2/", &manifest_value(F2, &g2), &g2));
    refused(zip(&entries), "Unsupported or invalid content export");
}

/// Writes the fuzzing seeds (invented packs and manifests) into `fuzz/seeds`:
/// `cargo test --test refusals -- --ignored write_fuzz_seeds`.
#[test]
#[ignore]
fn write_fuzz_seeds() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/seeds");
    let reader = root.join("reader");
    let manifest = root.join("manifest");
    std::fs::create_dir_all(&reader).unwrap();
    std::fs::create_dir_all(&manifest).unwrap();
    let mut g1 = game1();
    g1.push(alias(
        "maps/zz1/copy.bin",
        b"invented ground bytes",
        "maps/zz1/ground.bin",
    ));
    std::fs::write(reader.join("one-game-2004.bfepack"), one_game(F1, &g1)).unwrap();
    std::fs::write(reader.join("one-game-2005.bfepack"), one_game(F2, &game2())).unwrap();
    std::fs::write(reader.join("both-games.bfepack"), both_games(&g1, &game2())).unwrap();
    std::fs::write(
        manifest.join("2004.json"),
        serde_json::to_vec(&manifest_value(F1, &g1)).unwrap(),
    )
    .unwrap();
    std::fs::write(
        manifest.join("2005.json"),
        serde_json::to_vec(&manifest_value(F2, &game2())).unwrap(),
    )
    .unwrap();
}
