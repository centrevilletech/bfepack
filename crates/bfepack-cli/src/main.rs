// SPDX-License-Identifier: GPL-3.0-only
//! `bfepack`: pack, unpack, list and verify Battlefront Eternal content packs.

#![forbid(unsafe_code)]

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use bfepack::{
    create_pack, ErrorKind, Game, GameInfo, Pack, PackInfo, PackOptions, Progress, UnpackOptions,
};
use serde_json::{json, Value};

const VERSION: &str = env!("CARGO_PKG_VERSION");

const HELP: &str = "\
bfepack: pack, unpack, list and verify Battlefront Eternal content packs (.bfepack)

Usage:
  bfepack info   <pack>                 What the pack holds: format, games, maps, sizes
  bfepack list   <pack>                 Every file, with its size (and the file it shares)
  bfepack verify <pack>                 Check every file's size, CRC-32 and SHA-256
  bfepack unpack <pack> <folder>        Unpack into a new content folder
  bfepack pack   <content-folder> <pack>
                                        Pack prepared content, as the app's EXPORT CONTENT does

Options:
  --json             Print one JSON document on standard output (for scripts)
  --game <game>      swbf1 (or 2004), swbf2 (or 2005), or both. pack: the games to pack
                     (default: every prepared game). unpack, list: only these games
  --replace          unpack: replace a content folder that exists (only a content folder,
                     never the one holding the pack; the old folder is removed only after
                     the new one is in place)
  --copy             unpack: copy shared files instead of making hard links
  --force            pack: replace an existing pack file
  --created <time>   pack: record this time (2026-11-29T12:00:00.000Z) instead of now;
                     SOURCE_DATE_EPOCH is used when it is set
  --quiet, -q        No progress line
  --help, -h         This text
  --version, -V      The version

Exit codes:
  0  done; verify: every file matches
  1  the pack is damaged: a file does not match its size or checksum, or is cut short
  2  the command line is wrong
  3  refused before anything was written: not a pack, an unknown format or version,
     or content the safety rules refuse
  4  the destination cannot be used: it exists, it is inside prepared content,
     or the drive has too little free space
  5  the folder to pack is not finished prepared content, is being prepared, or holds links
  6  reading or writing failed

A pack holds content prepared from your own copy of the games. It is for moving your own
library between your own computers and tools; packs made from the games' files are not for
public sharing.
";

/// A parsed command line.
struct Cli {
    command: String,
    args: Vec<String>,
    json: bool,
    quiet: bool,
    games: Vec<Game>,
    replace: bool,
    copy: bool,
    force: bool,
    created: Option<String>,
}

fn parse(raw: Vec<String>) -> Result<Option<Cli>, String> {
    let mut cli = Cli {
        command: String::new(),
        args: Vec::new(),
        json: false,
        quiet: false,
        games: Vec::new(),
        replace: false,
        copy: false,
        force: false,
        created: None,
    };
    let mut it = raw.into_iter();
    let mut positional = Vec::new();
    let mut only_positional = false;
    while let Some(arg) = it.next() {
        if only_positional {
            positional.push(arg);
            continue;
        }
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_string(), Some(v.to_string())),
            _ => (arg.clone(), None),
        };
        let mut value = |name: &str| -> Result<String, String> {
            inline
                .clone()
                .or_else(|| it.next())
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match flag.as_str() {
            "--help" | "-h" => return Ok(None),
            "--version" | "-V" => {
                cli.command = "version".into();
                return Ok(Some(cli));
            }
            "--json" => cli.json = true,
            "--quiet" | "-q" => cli.quiet = true,
            "--replace" => cli.replace = true,
            "--copy" => cli.copy = true,
            "--force" => cli.force = true,
            "--created" => cli.created = Some(value("--created")?),
            "--game" => {
                let text = value("--game")?;
                if text.eq_ignore_ascii_case("both") || text.eq_ignore_ascii_case("all") {
                    cli.games.extend(Game::ALL);
                } else {
                    let game = Game::parse(&text).ok_or_else(|| {
                        format!("unknown game {text}: use swbf1 (2004), swbf2 (2005) or both")
                    })?;
                    cli.games.push(game);
                }
            }
            "--" => only_positional = true,
            other if other.starts_with('-') && other.len() > 1 => {
                return Err(format!("unknown option {other}"));
            }
            _ => positional.push(arg),
        }
    }
    let mut positional = positional.into_iter();
    cli.command = match positional.next() {
        Some(c) => c,
        None => return Ok(None),
    };
    if cli.command == "help" {
        return Ok(None);
    }
    cli.args = positional.collect();
    cli.games.sort();
    cli.games.dedup();
    let want = match cli.command.as_str() {
        "info" | "list" | "verify" => 1,
        "unpack" | "pack" => 2,
        other => return Err(format!("unknown command {other}")),
    };
    if cli.args.len() != want {
        return Err(format!(
            "{} takes {want} argument{}",
            cli.command,
            if want == 1 { "" } else { "s" }
        ));
    }
    Ok(Some(cli))
}

fn exit_code(kind: ErrorKind) -> u8 {
    match kind {
        ErrorKind::Damaged => 1,
        ErrorKind::Refused => 3,
        ErrorKind::Destination => 4,
        ErrorKind::Source => 5,
        ErrorKind::Io => 6,
    }
}

fn kind_name(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::Damaged => "damaged",
        ErrorKind::Refused => "refused",
        ErrorKind::Destination => "destination",
        ErrorKind::Source => "source",
        ErrorKind::Io => "io",
    }
}

/// A progress line on standard error, redrawn at most four times a second.
struct Meter {
    on: bool,
    last: Option<Instant>,
    drawn: bool,
}

impl Meter {
    fn new(cli: &Cli) -> Self {
        Self {
            on: !cli.quiet && !cli.json && std::io::stderr().is_terminal(),
            last: None,
            drawn: false,
        }
    }

    fn update(&mut self, p: &Progress) {
        if !self.on {
            return;
        }
        let now = Instant::now();
        if self
            .last
            .is_some_and(|t| now.duration_since(t) < Duration::from_millis(250))
            && p.done < p.total
        {
            return;
        }
        self.last = Some(now);
        let percent = if p.total == 0 {
            100
        } else {
            (p.done.min(p.total) as u128 * 100 / p.total as u128) as u32
        };
        let mut file = p.file.to_string();
        if file.chars().count() > 40 {
            let tail: String = file
                .chars()
                .rev()
                .take(39)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            file = format!("…{tail}");
        }
        let mut err = std::io::stderr().lock();
        let _ = write!(
            err,
            "\r\x1b[2K{} {}: {percent:>3}%  {} of {}  {file}",
            p.phase,
            p.game,
            human(p.done),
            human(p.total)
        );
        let _ = err.flush();
        self.drawn = true;
    }

    fn done(&mut self) {
        if self.drawn {
            let mut err = std::io::stderr().lock();
            let _ = write!(err, "\r\x1b[2K");
            let _ = err.flush();
            self.drawn = false;
        }
    }
}

/// Bytes with thousands separators.
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Bytes in decimal units (kB, MB, GB).
fn human(n: u64) -> String {
    let n = n as f64;
    if n >= 1e9 {
        format!("{:.2} GB", n / 1e9)
    } else if n >= 1e6 {
        format!("{:.1} MB", n / 1e6)
    } else if n >= 1e3 {
        format!("{:.0} kB", n / 1e3)
    } else {
        format!("{n} bytes")
    }
}

fn print_json(value: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = serde_json::to_writer_pretty(&mut out, value);
    let _ = writeln!(out);
}

fn run(cli: &Cli) -> Result<u8, bfepack::Error> {
    let mut meter = Meter::new(cli);
    match cli.command.as_str() {
        "info" => {
            let file = PathBuf::from(&cli.args[0]);
            let mut pack = Pack::open(&file)?;
            let info = pack.info();
            if cli.json {
                print_json(&json!({"ok": true, "command": "info", "file": file, "pack": info}));
            } else {
                print_info(&file, &info);
            }
            Ok(0)
        }
        "list" => {
            let file = PathBuf::from(&cli.args[0]);
            let pack = Pack::open(&file)?;
            list(&file, &pack, cli);
            Ok(0)
        }
        "verify" => {
            let file = PathBuf::from(&cli.args[0]);
            let mut pack = Pack::open(&file)?;
            let started = Instant::now();
            let report = pack.verify(&mut |p| {
                meter.update(p);
                Ok(())
            });
            meter.done();
            let report = report?;
            let seconds = started.elapsed().as_secs_f64();
            if cli.json {
                print_json(&json!({
                    "ok": report.passed(),
                    "command": "verify",
                    "file": file,
                    "passed": report.passed(),
                    "seconds": (seconds * 10.0).round() / 10.0,
                    "report": report,
                }));
            } else if report.passed() {
                println!(
                    "OK: {} records ({} stored files, {}) match their sizes, CRC-32 and SHA-256. {:.1} s.",
                    grouped(report.records as u64),
                    grouped(report.files as u64),
                    human(report.bytes),
                    seconds
                );
            } else {
                println!(
                    "DAMAGED: {} of {} stored files do not match:",
                    grouped(report.failures.len() as u64),
                    grouped(report.files as u64)
                );
                for f in &report.failures {
                    println!("  {}/{}: {}", f.game, f.path, f.problem);
                }
            }
            Ok(if report.passed() { 0 } else { 1 })
        }
        "unpack" => {
            let file = PathBuf::from(&cli.args[0]);
            let dest = PathBuf::from(&cli.args[1]);
            let mut pack = Pack::open(&file)?;
            let options = UnpackOptions {
                replace: cli.replace,
                games: cli.games.clone(),
                links: if cli.copy { Some(false) } else { None },
            };
            let started = Instant::now();
            let summary = pack.unpack(&dest, &options, &mut |p| {
                meter.update(p);
                Ok(())
            });
            meter.done();
            let summary = summary?;
            let seconds = started.elapsed().as_secs_f64();
            if cli.json {
                print_json(&json!({
                    "ok": true,
                    "command": "unpack",
                    "file": file,
                    "seconds": (seconds * 10.0).round() / 10.0,
                    "summary": summary,
                }));
            } else {
                for g in &summary.games {
                    println!(
                        "{}: {} files, {} as files, {} maps, in {}",
                        g.game.title(),
                        grouped(g.files as u64),
                        human(g.bytes),
                        g.maps.len(),
                        g.dir.display()
                    );
                }
                println!(
                    "Unpacked and verified into {} in {:.1} s (shared files {}).",
                    summary.dir.display(),
                    seconds,
                    if summary.links {
                        "as hard links"
                    } else {
                        "copied"
                    }
                );
            }
            Ok(0)
        }
        "pack" => {
            let content = PathBuf::from(&cli.args[0]);
            let out = PathBuf::from(&cli.args[1]);
            let options = PackOptions {
                games: cli.games.clone(),
                created: cli.created.clone(),
                force: cli.force,
            };
            let started = Instant::now();
            let summary = create_pack(&content, &out, &options, &mut |p| {
                meter.update(p);
                Ok(())
            });
            meter.done();
            let summary = summary?;
            let seconds = started.elapsed().as_secs_f64();
            if cli.json {
                print_json(&json!({
                    "ok": true,
                    "command": "pack",
                    "seconds": (seconds * 10.0).round() / 10.0,
                    "summary": summary,
                }));
            } else {
                for g in &summary.games {
                    println!(
                        "{}: {} files ({} stored), {} as files, {} stored, {} maps",
                        g.game.title(),
                        grouped(g.files as u64),
                        grouped(g.stored_files as u64),
                        human(g.bytes),
                        human(g.stored),
                        g.maps.len()
                    );
                }
                println!(
                    "Wrote {} ({}) in {:.1} s.",
                    summary.path.display(),
                    human(summary.archive_bytes),
                    seconds
                );
            }
            Ok(0)
        }
        _ => Ok(2),
    }
}

fn print_info(file: &Path, info: &PackInfo) {
    println!(
        "File      {} ({} bytes, {})",
        file.display(),
        grouped(info.archive_bytes),
        human(info.archive_bytes)
    );
    println!(
        "Format    {} version {} ({})",
        info.format,
        info.version,
        if info.several {
            "several games"
        } else {
            "one game"
        }
    );
    if let Some(created) = &info.created {
        println!("Created   {created}");
    }
    println!("Entries   {}", grouped(info.entries as u64));
    for g in &info.games {
        print_game(g);
    }
}

fn print_game(g: &GameInfo) {
    println!();
    println!("{} [{}]", g.title, g.game);
    println!(
        "  Files     {} ({} stored, {} sharing another file's bytes)",
        grouped(g.files as u64),
        grouped(g.stored_files as u64),
        grouped(g.aliases as u64)
    );
    println!(
        "  As files  {} bytes ({})",
        grouped(g.bytes),
        human(g.bytes)
    );
    println!(
        "  Stored    {} bytes ({})",
        grouped(g.stored),
        human(g.stored)
    );
    println!("  Maps      {}: {}", g.maps.len(), g.maps.join(" "));
    if let Some(p) = &g.prepared {
        let n = |v: Option<u64>| v.map_or("?".to_string(), |v| v.to_string());
        let mut line = format!(
            "  Prepared  record {}, maps {}, sides {}, common {}",
            n(p.version),
            n(p.map_import_version),
            n(p.muzzle_version),
            n(p.common_version)
        );
        if g.game == Game::Swbf2 {
            line.push_str(&format!(", generation {}", n(p.swbf2_version)));
        }
        line.push_str(match p.complete {
            Some(true) => ", complete",
            Some(false) => ", NOT complete",
            None => "",
        });
        println!("{line}");
    }
    if g.source_fingerprints > 0 {
        println!(
            "  Source    {} original game files fingerprinted",
            grouped(g.source_fingerprints as u64)
        );
    }
}

fn list<R: std::io::Read + std::io::Seek>(file: &Path, pack: &Pack<R>, cli: &Cli) {
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    let shown = |game: Game| cli.games.is_empty() || cli.games.contains(&game);
    if cli.json {
        let _ = write!(
            out,
            "{{\n  \"ok\": true,\n  \"command\": \"list\",\n  \"file\": {},\n  \"files\": [",
            serde_json::to_string(file).unwrap_or_else(|_| "null".into())
        );
        let mut first = true;
        for section in pack.sections().iter().filter(|s| shown(s.game)) {
            for f in &section.manifest.files {
                let mut row = json!({"game": section.game, "path": f.path, "size": f.size, "sha256": f.sha256});
                if let Some(link) = &f.link_to {
                    row["linkTo"] = json!(link);
                    row["hardlink"] = json!(f.hardlink);
                }
                let _ = write!(out, "{}\n    {}", if first { "" } else { "," }, row);
                first = false;
            }
        }
        let _ = writeln!(out, "\n  ]\n}}");
    } else {
        for section in pack.sections().iter().filter(|s| shown(s.game)) {
            for f in &section.manifest.files {
                match &f.link_to {
                    None => {
                        let _ =
                            writeln!(out, "{}  {:>14}  {}", section.game, grouped(f.size), f.path);
                    }
                    Some(link) => {
                        let how = if f.hardlink == Some(true) {
                            "link of"
                        } else {
                            "same as"
                        };
                        let _ = writeln!(
                            out,
                            "{}  {:>14}  {}  ({how} {link})",
                            section.game,
                            grouped(f.size),
                            f.path
                        );
                    }
                }
            }
        }
    }
    let _ = out.flush();
}

fn main() -> ExitCode {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let wants_json = raw.iter().any(|a| a == "--json");
    let cli = match parse(raw) {
        Ok(Some(cli)) => cli,
        Ok(None) => {
            print!("{HELP}");
            return ExitCode::SUCCESS;
        }
        Err(message) => {
            if wants_json {
                print_json(
                    &json!({"ok": false, "error": {"kind": "usage", "message": message, "exitCode": 2}}),
                );
            } else {
                eprintln!("bfepack: {message}\nRun bfepack --help for the commands.");
            }
            return ExitCode::from(2);
        }
    };
    if cli.command == "version" {
        println!("bfepack {VERSION}");
        return ExitCode::SUCCESS;
    }
    match run(&cli) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            let code = exit_code(e.kind());
            if cli.json {
                print_json(&json!({
                    "ok": false,
                    "command": cli.command,
                    "error": {"kind": kind_name(e.kind()), "message": e.message(), "exitCode": code},
                }));
            } else {
                eprintln!("bfepack: {e}");
            }
            ExitCode::from(code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_commands_and_options() {
        let cli = parse(args(&[
            "pack",
            "in",
            "out.bfepack",
            "--game=2005",
            "--force",
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(cli.command, "pack");
        assert_eq!(cli.games, vec![Game::Swbf2]);
        assert!(cli.force);
        let cli = parse(args(&["unpack", "--game", "both", "a", "b", "--json"]))
            .unwrap()
            .unwrap();
        assert_eq!(cli.games, Game::ALL.to_vec());
        assert!(cli.json);
        assert!(parse(args(&["verify"])).is_err());
        assert!(parse(args(&["verify", "a", "--bogus"])).is_err());
        assert!(parse(args(&["frob", "a"])).is_err());
        assert!(parse(args(&["--help"])).unwrap().is_none());
        assert!(parse(args(&[])).unwrap().is_none());
    }

    #[test]
    fn formats_numbers() {
        assert_eq!(grouped(9_589_241_586), "9,589,241,586");
        assert_eq!(grouped(12), "12");
        assert_eq!(human(9_589_241_586), "9.59 GB");
    }
}
