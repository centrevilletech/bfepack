// SPDX-License-Identifier: GPL-3.0-only
//! The program's commands, exit codes and JSON output on an invented content folder.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn bfepack(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_bfepack"))
        .args(args)
        .output()
        .expect("run bfepack")
}

fn code(out: &Output) -> i32 {
    out.status.code().unwrap_or(-1)
}

fn json(out: &Output) -> serde_json::Value {
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("not JSON ({e}): {}", String::from_utf8_lossy(&out.stdout)))
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

/// A scratch folder holding an invented prepared 2004 game.
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("bfepack-cli-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let content = dir.join("content");
    for (path, data) in [
        (
            ".prepare.json",
            &br#"{"version":2,"complete":true,"failed":[],"skipped":[]}"#[..],
        ),
        ("common/common.json", b"{\"zz\":1}"),
        ("maps/zz1/map.json", b"{\"map\":\"zz1\"}"),
        ("maps/zz1/ground.bin", b"invented ground bytes"),
    ] {
        let target = content.join(path);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(target, data).unwrap();
    }
    fs::canonicalize(&dir).unwrap()
}

#[test]
fn commands_exit_codes_and_json() {
    let dir = scratch("all");
    let content = dir.join("content");
    let pack = dir.join("one.bfepack");

    let out = bfepack(&[
        "pack",
        s(&content),
        s(&pack),
        "--json",
        "--created",
        "2026-11-29T12:00:00.000Z",
    ]);
    assert_eq!(code(&out), 0, "{}", String::from_utf8_lossy(&out.stderr));
    let v = json(&out);
    assert_eq!(v["ok"], true);
    assert_eq!(v["summary"]["games"][0]["game"], "swbf1");

    // The same pack again: refused without --force (destination), accepted with it.
    assert_eq!(code(&bfepack(&["pack", s(&content), s(&pack)])), 4);
    assert_eq!(
        code(&bfepack(&["pack", s(&content), s(&pack), "--force", "-q"])),
        0
    );

    let v = json(&bfepack(&["info", s(&pack), "--json"]));
    assert_eq!(v["pack"]["format"], "battlefront-eternal-content");
    assert_eq!(v["pack"]["games"][0]["maps"][0], "zz1");

    let v = json(&bfepack(&["list", s(&pack), "--json"]));
    assert_eq!(v["files"].as_array().unwrap().len(), 4);

    let out = bfepack(&["verify", s(&pack), "--json"]);
    assert_eq!(code(&out), 0);
    assert_eq!(json(&out)["passed"], true);

    let dest = dir.join("unpacked");
    let out = bfepack(&["unpack", s(&pack), s(&dest), "--json"]);
    assert_eq!(code(&out), 0);
    assert_eq!(
        fs::read(dest.join("maps/zz1/ground.bin")).unwrap(),
        b"invented ground bytes"
    );
    // Not again over a folder that is not empty, unless asked.
    assert_eq!(code(&bfepack(&["unpack", s(&pack), s(&dest)])), 4);
    assert_eq!(
        code(&bfepack(&["unpack", s(&pack), s(&dest), "--replace", "-q"])),
        0
    );

    // A damaged pack: verify says 1 and lists the file.
    let mut bytes = fs::read(&pack).unwrap();
    let needle = b"invented ground bytes";
    let at = bytes
        .windows(needle.len())
        .position(|w| w == needle)
        .unwrap();
    bytes[at] ^= 1;
    let damaged = dir.join("damaged.bfepack");
    fs::write(&damaged, &bytes).unwrap();
    let out = bfepack(&["verify", s(&damaged), "--json"]);
    assert_eq!(code(&out), 1);
    let v = json(&out);
    assert_eq!(v["ok"], false);
    assert_eq!(v["report"]["failures"][0]["path"], "maps/zz1/ground.bin");

    // Not a pack: refused (3), with a JSON error.
    let out = bfepack(&["verify", s(&content.join("common/common.json")), "--json"]);
    assert_eq!(code(&out), 3);
    assert_eq!(json(&out)["error"]["kind"], "refused");

    // A folder that is not prepared content: source (5).
    assert_eq!(
        code(&bfepack(&[
            "pack",
            s(&dir.join("unpacked").join("maps")),
            s(&dir.join("x.bfepack"))
        ])),
        5
    );

    // Usage errors (2), help and version (0).
    assert_eq!(code(&bfepack(&["verify"])), 2);
    assert_eq!(code(&bfepack(&["frob", "x"])), 2);
    assert_eq!(code(&bfepack(&["pack", "a", "b", "--game", "swbf3"])), 2);
    let out = bfepack(&["--version"]);
    assert_eq!(code(&out), 0);
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("bfepack "));
    assert_eq!(code(&bfepack(&["--help"])), 0);

    let _ = fs::remove_dir_all(&dir);
}
