// SPDX-License-Identifier: GPL-3.0-or-later
//! Tests for the SigmaOS truncate port — engine-level checks plus a
//! binary-level GNU differential matrix (argv[0]-normalized via PATH
//! shims; resulting file sizes/stderr/exit codes compared).

use pretty_assertions::assert_eq;
use sigmaos_truncate::engine::{parse_size_arg, truncate_run, RelMode, TruncOpts};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn run(prog: &[u8], files: &[&[u8]], o: &TruncOpts) -> (u8, Vec<u8>, Vec<u8>) {
    let t: Vec<Vec<u8>> = files.iter().map(|s| s.to_vec()).collect();
    let r = truncate_run(prog, &t, o);
    (r.code, r.out, r.err)
}

fn opts() -> TruncOpts {
    TruncOpts {
        rel_mode: RelMode::Abs,
        ..Default::default()
    }
}

// ------------------------------------------------------------------
// Size-argument parser (xdectoimax port)
// ------------------------------------------------------------------

#[test]
fn parse_plain_and_signed() {
    let p = prog_bytes();
    assert_eq!(
        parse_size_arg(&p, b"5", RelMode::Abs).unwrap(),
        (5, RelMode::Abs)
    );
    assert_eq!(
        parse_size_arg(&p, b"+5", RelMode::Abs).unwrap(),
        (5, RelMode::Rel)
    );
    assert_eq!(
        parse_size_arg(&p, b"-5", RelMode::Abs).unwrap(),
        (-5, RelMode::Rel)
    );
}

#[test]
fn parse_suffixes() {
    let p = prog_bytes();
    assert_eq!(parse_size_arg(&p, b"1K", RelMode::Abs).unwrap().0, 1024);
    assert_eq!(parse_size_arg(&p, b"1KB", RelMode::Abs).unwrap().0, 1000);
    assert_eq!(parse_size_arg(&p, b"1KiB", RelMode::Abs).unwrap().0, 1024);
    assert_eq!(
        parse_size_arg(&p, b"2M", RelMode::Abs).unwrap().0,
        2 * 1024 * 1024
    );
}

#[test]
fn parse_relative_modifiers() {
    let p = prog_bytes();
    assert_eq!(
        parse_size_arg(&p, b"<15", RelMode::Abs).unwrap().1,
        RelMode::Max
    );
    assert_eq!(
        parse_size_arg(&p, b">15", RelMode::Abs).unwrap().1,
        RelMode::Min
    );
    assert_eq!(
        parse_size_arg(&p, b"/4", RelMode::Abs).unwrap().1,
        RelMode::Rdn
    );
    assert_eq!(
        parse_size_arg(&p, b"%4", RelMode::Abs).unwrap().1,
        RelMode::Rup
    );
    // whitespace tolerated around modifier and sign
    assert_eq!(
        parse_size_arg(&p, b"  < 15", RelMode::Abs).unwrap().1,
        RelMode::Max
    );
}

#[test]
fn parse_multiple_modifiers_is_fatal() {
    let p = prog_bytes();
    let r = parse_size_arg(&p, b">5", RelMode::Abs).unwrap();
    assert_eq!(r.1, RelMode::Min);
    // second modifier on top of existing rel_mode → fatal
    let res = parse_size_arg(&p, b"+3", r.1);
    assert!(res.is_err());
}

#[test]
fn parse_round_zero_is_fatal() {
    let p = prog_bytes();
    assert!(parse_size_arg(&p, b"/0", RelMode::Abs).is_err());
    assert!(parse_size_arg(&p, b"%0", RelMode::Abs).is_err());
}

#[test]
fn parse_invalid_number() {
    let p = prog_bytes();
    let r = parse_size_arg(&p, b"abc", RelMode::Abs).unwrap_err();
    assert_eq!(r.code, 1);
    assert!(r.err.windows(3).any(|w| w == "\u{2018}".as_bytes()));
}

fn prog_bytes() -> Vec<u8> {
    b"truncate".to_vec()
}

// ------------------------------------------------------------------
// Engine: file operations
// ------------------------------------------------------------------

fn tmpdir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("trunct-{}-{}", std::process::id(), tag));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn bytes_of(p: &Path) -> Vec<u8> {
    fs::read(p).unwrap()
}

#[test]
fn truncates_and_extends() {
    let d = tmpdir("basic");
    let f = d.join("f");
    fs::write(&f, b"0123456789").unwrap();
    let t = f.as_os_str().as_encoded_bytes().to_vec();
    let mut o = opts();
    o.got_size = true;
    o.size = 5;
    let (code, _, err) = run(b"truncate", &[&t], &o);
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
    assert_eq!(bytes_of(&f), b"01234");

    o.size = 12;
    let (code, _, _) = run(b"truncate", &[&t], &o);
    assert_eq!(code, 0);
    assert_eq!(bytes_of(&f), b"01234\0\0\0\0\0\0\0");
    fs::remove_dir_all(&d).ok();
}

#[test]
fn relative_modes() {
    let d = tmpdir("rel");
    let f = d.join("f");
    fs::write(&f, vec![b'x'; 10]).unwrap();
    let t = f.as_os_str().as_encoded_bytes().to_vec();

    // +3 → 13
    let mut o = opts();
    o.got_size = true;
    o.size = 3;
    o.rel_mode = RelMode::Rel;
    assert_eq!(run(b"truncate", &[&t], &o).0, 0);
    assert_eq!(fs::metadata(&f).unwrap().len(), 13);

    // <8 → min(13,8)=8
    o.size = 8;
    o.rel_mode = RelMode::Max;
    assert_eq!(run(b"truncate", &[&t], &o).0, 0);
    assert_eq!(fs::metadata(&f).unwrap().len(), 8);

    // >20 → max(8,20)=20
    o.size = 20;
    o.rel_mode = RelMode::Min;
    assert_eq!(run(b"truncate", &[&t], &o).0, 0);
    assert_eq!(fs::metadata(&f).unwrap().len(), 20);

    // /6 → 20 - 20%6 = 18
    o.size = 6;
    o.rel_mode = RelMode::Rdn;
    assert_eq!(run(b"truncate", &[&t], &o).0, 0);
    assert_eq!(fs::metadata(&f).unwrap().len(), 18);

    // %7 → 18 + (7 - 18%7) = 18+3=21
    o.size = 7;
    o.rel_mode = RelMode::Rup;
    assert_eq!(run(b"truncate", &[&t], &o).0, 0);
    assert_eq!(fs::metadata(&f).unwrap().len(), 21);
    fs::remove_dir_all(&d).ok();
}

#[test]
fn negative_result_clamps_to_zero() {
    let d = tmpdir("neg");
    let f = d.join("f");
    fs::write(&f, b"abc").unwrap();
    let t = f.as_os_str().as_encoded_bytes().to_vec();
    let mut o = opts();
    o.got_size = true;
    o.size = -50;
    o.rel_mode = RelMode::Rel;
    assert_eq!(run(b"truncate", &[&t], &o).0, 0);
    assert_eq!(fs::metadata(&f).unwrap().len(), 0);
    fs::remove_dir_all(&d).ok();
}

#[test]
fn no_create_skips_missing_silently() {
    let d = tmpdir("nocreate");
    let f = d.join("missing");
    let t = f.as_os_str().as_encoded_bytes().to_vec();
    let mut o = opts();
    o.no_create = true;
    o.got_size = true;
    o.size = 5;
    let (code, _, err) = run(b"truncate", &[&t], &o);
    assert_eq!(code, 0);
    assert!(err.is_empty());
    assert!(!f.exists());
    fs::remove_dir_all(&d).ok();
}

#[test]
fn creates_file_by_default() {
    let d = tmpdir("create");
    let f = d.join("new");
    let t = f.as_os_str().as_encoded_bytes().to_vec();
    let mut o = opts();
    o.got_size = true;
    o.size = 7;
    let (code, _, _) = run(b"truncate", &[&t], &o);
    assert_eq!(code, 0);
    assert_eq!(fs::metadata(&f).unwrap().len(), 7);
    fs::remove_dir_all(&d).ok();
}

#[test]
fn reference_file_sizes() {
    let d = tmpdir("ref");
    let ref_f = d.join("ref");
    let f = d.join("f");
    fs::write(&ref_f, vec![0u8; 42]).unwrap();
    fs::write(&f, b"x").unwrap();
    let rt = ref_f.as_os_str().as_encoded_bytes().to_vec();
    let ft = f.as_os_str().as_encoded_bytes().to_vec();

    // -r alone → size = ref size
    let mut o = opts();
    o.ref_file = Some(rt.clone());
    assert_eq!(run(b"truncate", &[&ft], &o).0, 0);
    assert_eq!(fs::metadata(&f).unwrap().len(), 42);

    // -r + relative size → rsize = ref size
    fs::write(&f, vec![0u8; 10]).unwrap();
    o.got_size = true;
    o.size = 5;
    o.rel_mode = RelMode::Rel;
    assert_eq!(run(b"truncate", &[&ft], &o).0, 0);
    assert_eq!(fs::metadata(&f).unwrap().len(), 47);
    fs::remove_dir_all(&d).ok();
}

#[test]
fn io_blocks_mode() {
    let d = tmpdir("ioblocks");
    let f = d.join("f");
    fs::write(&f, b"x").unwrap();
    let t = f.as_os_str().as_encoded_bytes().to_vec();
    let mut o = opts();
    o.got_size = true;
    o.size = 1;
    o.block_mode = true;
    assert_eq!(run(b"truncate", &[&t], &o).0, 0);
    let blksize = {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(&f).unwrap().blksize() as u64
    };
    assert_eq!(fs::metadata(&f).unwrap().len(), blksize);
    fs::remove_dir_all(&d).ok();
}

#[test]
fn directory_open_fails() {
    let d = tmpdir("direrr");
    let t = d.as_os_str().as_encoded_bytes().to_vec();
    let mut o = opts();
    o.got_size = true;
    o.size = 5;
    let (code, _, err) = run(b"truncate", &[&t], &o);
    assert_eq!(code, 1);
    assert!(err
        .windows(b"Is a directory".len())
        .any(|w| w == b"Is a directory"));
    fs::remove_dir_all(&d).ok();
}

// ------------------------------------------------------------------
// Binary-level GNU differential tests
// ------------------------------------------------------------------

fn shim_dir(bin: &Path, tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("trshim-{}-{}", std::process::id(), tag));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let _ = fs::remove_file(dir.join("truncate"));
    std::os::unix::fs::symlink(bin, dir.join("truncate")).unwrap();
    dir
}

fn seed(dir: &Path) {
    fs::write(dir.join("f"), b"0123456789").unwrap();
    fs::write(dir.join("big"), vec![0u8; 100]).unwrap();
    fs::write(dir.join("ref"), vec![0u8; 42]).unwrap();
}

fn snapshot(dir: &Path) -> Vec<u8> {
    let mut v = Vec::new();
    for name in ["f", "big", "new1", "-c"] {
        let p = dir.join(name);
        if let Ok(md) = fs::metadata(&p) {
            v.extend_from_slice(name.as_bytes());
            v.push(b' ');
            v.extend_from_slice(md.len().to_string().as_bytes());
            v.push(b' ');
            v.extend_from_slice(if md.is_dir() { b"d" } else { b"f" });
            v.push(0);
        }
    }
    v
}

fn assert_case(args: &[&str]) {
    let exe = env!("CARGO_BIN_EXE_truncate");
    let ours_dir = shim_dir(Path::new(exe), "ours");
    let gnu_dir = shim_dir(Path::new("/usr/bin/truncate"), "gnu");

    let gdir = std::env::temp_dir().join(format!("trg-{}", std::process::id()));
    let sdir = std::env::temp_dir().join(format!("trs-{}", std::process::id()));
    let _ = fs::remove_dir_all(&gdir);
    let _ = fs::remove_dir_all(&sdir);
    fs::create_dir_all(&gdir).unwrap();
    fs::create_dir_all(&sdir).unwrap();
    seed(&gdir);
    seed(&sdir);

    let g = Command::new("truncate")
        .args(args)
        .current_dir(&gdir)
        .env("PATH", format!("{}:/usr/bin:/bin", gnu_dir.display()))
        .output()
        .unwrap();
    let o = Command::new("truncate")
        .args(args)
        .current_dir(&sdir)
        .env("PATH", format!("{}:/usr/bin:/bin", ours_dir.display()))
        .output()
        .unwrap();

    assert_eq!(g.stdout, o.stdout, "stdout differs for {:?}", args);
    assert_eq!(g.stderr, o.stderr, "stderr differs for {:?}", args);
    assert_eq!(
        g.status.code(),
        o.status.code(),
        "rc differs for {:?}",
        args
    );
    assert_eq!(
        snapshot(&gdir),
        snapshot(&sdir),
        "fs state differs for {:?}",
        args
    );

    let _ = fs::remove_dir_all(&gdir);
    let _ = fs::remove_dir_all(&sdir);
}

#[test]
fn gnu_differential_matrix() {
    for args in [
        vec!["-s", "5", "f"],
        vec!["-s", "20", "f"],
        vec!["-s", "0", "f"],
        vec!["-s", "-3", "f"],
        vec!["-s", "+7", "f"],
        vec!["-s", "<15", "f"],
        vec!["-s", ">15", "f"],
        vec!["-s", "/4", "f"],
        vec!["-s", "%4", "f"],
        vec!["-s", "1K", "f"],
        vec!["-s", "1KB", "f"],
        vec!["-s", "1KiB", "f"],
        vec!["-s", "2M", "big"],
        vec!["-s", "abc", "f"],
        vec!["-s", "", "f"],
        vec!["-s", ">0", "-s", "+3", "f"],
        vec!["-s", "/0", "f"],
        vec!["-s", "%0", "f"],
        vec!["-r", "ref", "f"],
        vec!["-r", "ref", "-s", "+8", "f"],
        vec!["-r", "ref", "-s", "<30", "f"],
        vec!["-r", "missing", "f"],
        vec!["-s", "5", "-r", "ref", "f"],
        vec!["-c", "-s", "5", "new1"],
        vec!["-s", "5", "new1"],
        vec!["-o", "-s", "1", "f"],
        vec!["-o", "f"],
        vec!["-s", "5"],
        vec![],
        vec!["-s", "5", "/nonexistent-dir/f"],
        vec!["-c", "-s", "5", "/nonexistent-dir/f"],
        vec!["-s", "5", "."],
        vec!["--no-create", "-s", "3", "f"],
        vec!["--io-blocks", "-s", "1", "f"],
        vec!["--reference=ref", "f"],
        vec!["--size=+4", "f"],
        vec!["--bogus"],
        vec!["--size"],
        vec!["-s"],
        vec!["-r"],
        vec!["-s", "5", "f", "big"],
        vec!["-s", "/7", "big"],
        vec!["-s", "%7", "big"],
        vec!["-s", ">100", "big"],
        vec!["-s", "<3", "big"],
        vec!["-s", "-50", "f"],
        vec!["--size=-5", "f"],
        vec!["-s5", "f"],
        vec!["-cs5", "f"],
        vec!["--siz", "5", "f"],
        vec!["--ref", "ref", "f"],
        vec!["--no-c", "-s", "1", "f"],
        vec!["--io-b", "-s", "1", "f"],
        vec!["-s", "1EB", "f"],
        vec!["-s", "1EiB", "f"],
        vec!["-s", "99999999999999999999999", "f"],
        vec!["-s", "10KX", "f"],
        vec!["-s", "K", "f"],
        vec!["-s", "5Ki", "f"],
        vec!["-s", "5k", "f"],
        vec!["-s", "0x10", "f"],
        vec!["-s", "<", "f"],
        vec!["-s", "+", "f"],
        vec!["-s", "-", "f"],
        vec!["--", "-s", "5", "f"],
        vec!["-s", "5", "--", "f"],
    ] {
        assert_case(&args);
    }
}

#[test]
fn gnu_help_version_identical() {
    let exe = env!("CARGO_BIN_EXE_truncate");
    let ours_dir = shim_dir(Path::new(exe), "hv-ours");
    let gnu_dir = shim_dir(Path::new("/usr/bin/truncate"), "hv-gnu");
    for flag in ["--help", "--version"] {
        let g = Command::new("truncate")
            .arg(flag)
            .env("PATH", format!("{}:/usr/bin:/bin", gnu_dir.display()))
            .output()
            .unwrap();
        let o = Command::new("truncate")
            .arg(flag)
            .env("PATH", format!("{}:/usr/bin:/bin", ours_dir.display()))
            .output()
            .unwrap();
        assert_eq!(g.stdout, o.stdout, "{} stdout", flag);
        assert_eq!(g.status.code(), o.status.code());
    }
}
