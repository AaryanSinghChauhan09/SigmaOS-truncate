// SPDX-License-Identifier: GPL-3.0-or-later
//! Integration tests for sigmaos-truncate (AAA pattern).
//! Expected outputs verified byte-for-byte against GNU truncate.

use pretty_assertions::assert_eq;
use sigmaos_truncate::{io_block_size, parse_size_pub, set_len, truncate, Ref};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

fn tmpdir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "sigmaos-truncate-test-{}-{}",
        std::process::id(),
        tag
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn file_with(dir: &Path, name: &str, contents: &[u8]) -> PathBuf {
    let p = dir.join(name);
    let mut f = File::create(&p).unwrap();
    f.write_all(contents).unwrap();
    p
}

fn size_of(p: &PathBuf) -> u64 {
    fs::metadata(p).unwrap().len()
}

// ---------------------------------------------------------------------------
// parse_size_pub
// ---------------------------------------------------------------------------

#[test]
fn parses_size_suffixes() {
    // Arrange & Act & Assert — K/M/G are 1024-based, KB is 1000-based
    assert_eq!(parse_size_pub("5"), Some(5));
    assert_eq!(parse_size_pub("5K"), Some(5 * 1024));
    assert_eq!(parse_size_pub("5KB"), Some(5000));
    assert_eq!(parse_size_pub("5KiB"), Some(5 * 1024));
    assert_eq!(parse_size_pub("2M"), Some(2 * 1024 * 1024));
    assert_eq!(parse_size_pub("1G"), Some(1024 * 1024 * 1024));
    assert_eq!(parse_size_pub("10B"), Some(10));
    assert_eq!(parse_size_pub("+5"), Some(5));
    assert_eq!(parse_size_pub("-3"), Some(-3));
    assert_eq!(parse_size_pub("50%"), None);
    assert_eq!(parse_size_pub("abc"), None);
}

#[test]
fn effective_size_relative_uses_reference() {
    // Arrange & Act & Assert
    assert_eq!(
        sigmaos_truncate::effective_size("+5", 10, Ref::Size),
        Some(15)
    );
    assert_eq!(
        sigmaos_truncate::effective_size("-3", 10, Ref::Size),
        Some(7)
    );
    assert_eq!(
        sigmaos_truncate::effective_size("7", 10, Ref::Size),
        Some(7)
    );
}

// ---------------------------------------------------------------------------
// lib: truncate / set_len / io_block_size
// ---------------------------------------------------------------------------

#[test]
fn truncate_shrinks_and_extends() {
    // Arrange
    let dir = tmpdir("basic");
    let p = file_with(&dir, "f", b"abcdefghij");

    // Act & Assert
    truncate(p.to_str().unwrap(), 4, false).unwrap();
    assert_eq!(size_of(&p), 4);
    truncate(p.to_str().unwrap(), 12, false).unwrap();
    assert_eq!(size_of(&p), 12);
}

#[test]
fn truncate_creates_missing_file_unless_disabled() {
    // Arrange
    let dir = tmpdir("create");
    let p = dir.join("new");

    // Act & Assert
    truncate(p.to_str().unwrap(), 9, true).unwrap();
    assert_eq!(size_of(&p), 9);
    let p2 = dir.join("nocreate");
    assert!(truncate(p2.to_str().unwrap(), 9, false).is_err());
    assert!(!p2.exists());
}

#[test]
fn set_len_clamps_negative_to_zero() {
    // Arrange
    let dir = tmpdir("clamp");
    let p = file_with(&dir, "f", b"abc");
    let f = OpenOptions::new().write(true).open(&p).unwrap();

    // Act & Assert — GNU floors negative results at 0
    set_len(&f, -10).unwrap();
    assert_eq!(size_of(&p), 0);
}

#[test]
fn io_block_size_reports_filesystem_block() {
    // Arrange
    let dir = tmpdir("blksize");
    let p = file_with(&dir, "f", b"x");
    let f = File::open(&p).unwrap();

    // Act & Assert
    let bs = io_block_size(&f);
    assert!(bs >= 512, "st_blksize should be >= 512, got {bs}");
}

// ---------------------------------------------------------------------------
// binary integration (CARGO_BIN_EXE_truncate)
// ---------------------------------------------------------------------------

fn truncate_bin(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_truncate"))
        .args(args)
        .output()
        .unwrap()
}

fn setup(tag: &str) -> (PathBuf, PathBuf) {
    let dir = tmpdir(tag);
    let tgt = file_with(&dir, "tgt", b"xy");
    let refr = file_with(&dir, "refr", b"abcdefghij");
    (tgt, refr)
}

#[test]
fn binary_help_exits_zero() {
    // Arrange & Act
    let out = truncate_bin(&["--help"]);

    // Assert
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("Usage:"));
}

#[test]
fn binary_absolute_and_relative_sizes() {
    // Arrange
    let (tgt, _) = setup("bin-basic");
    let t = tgt.to_str().unwrap();

    // Act & Assert
    assert!(truncate_bin(&["-s", "5", t]).status.success());
    assert_eq!(size_of(&tgt), 5);
    assert!(truncate_bin(&["-s", "+5", t]).status.success());
    assert_eq!(size_of(&tgt), 10);
    assert!(truncate_bin(&["-s", "-3", t]).status.success());
    assert_eq!(size_of(&tgt), 7);
}

#[test]
fn binary_size_suffixes() {
    // Arrange
    let (tgt, _) = setup("bin-suffix");
    let t = tgt.to_str().unwrap();

    // Act & Assert
    truncate_bin(&["-s", "3K", t]);
    assert_eq!(size_of(&tgt), 3072);
    truncate_bin(&["-s", "5KB", t]);
    assert_eq!(size_of(&tgt), 5000);
    truncate_bin(&["-s", "5KiB", t]);
    assert_eq!(size_of(&tgt), 5120);
}

#[test]
fn binary_io_blocks_uses_st_blksize() {
    // Arrange
    let dir = tmpdir("bin-ioblocks");
    let newf = dir.join("newf");

    // Act: 2 IO blocks on tmpfs (blksize 4096) → 8192
    let out = truncate_bin(&["-o", "-s", "2", newf.to_str().unwrap()]);

    // Assert
    assert!(out.status.success());
    let bs = io_block_size(&File::open(&newf).unwrap());
    assert_eq!(size_of(&newf), 2 * bs);
}

#[test]
fn binary_reference_requires_relative_size() {
    // Arrange
    let (tgt, refr) = setup("bin-ref");

    // Act
    let out = truncate_bin(&[
        "-r",
        refr.to_str().unwrap(),
        "-s",
        "5",
        tgt.to_str().unwrap(),
    ]);

    // Assert
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("you must specify a relative"));
}

#[test]
fn binary_reference_relative_and_bare() {
    // Arrange
    let (tgt, refr) = setup("bin-ref2");
    let (t, r) = (tgt.to_str().unwrap(), refr.to_str().unwrap());

    // Act & Assert: -r with +/- adjusts from reference size (10)
    truncate_bin(&["-r", r, "-s", "+5", t]);
    assert_eq!(size_of(&tgt), 15);
    truncate_bin(&["-r", r, "-s", "-3", t]);
    assert_eq!(size_of(&tgt), 7);
    // bare -r sets size to reference size
    truncate_bin(&["-r", r, t]);
    assert_eq!(size_of(&tgt), 10);
}

#[test]
fn binary_missing_size_or_reference_fails() {
    // Arrange & Act
    let out = truncate_bin(&["-s", "5"]);

    // Assert — GNU reports "missing file operand"
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("missing file operand"));
}

#[test]
fn binary_invalid_number_fails_without_try_line() {
    // Arrange & Act
    let out = truncate_bin(&["-s", "50%"]);

    // Assert
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Invalid number"));
    assert!(!stderr.contains("Try '"));
}

#[test]
fn binary_no_create_rejects_missing_file() {
    // Arrange
    let dir = tmpdir("bin-nocreate");
    let missing = dir.join("missing");

    // Act
    let out = truncate_bin(&["-c", "-s", "5", missing.to_str().unwrap()]);

    // Assert
    assert_eq!(out.status.code(), Some(1));
    assert!(!missing.exists());
}

#[test]
fn binary_missing_option_argument_fails() {
    // Arrange & Act
    let out = truncate_bin(&["-s"]);

    // Assert
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("requires an argument"));
}

#[test]
fn binary_options_after_operand_are_permuted() {
    // Arrange: GNU getopt permutes — `truncate FILE -s N` works
    let (tgt, _) = setup("bin-permute");

    // Act
    let out = truncate_bin(&[tgt.to_str().unwrap(), "-s", "7"]);

    // Assert
    assert!(out.status.success());
    assert_eq!(size_of(&tgt), 7);
}

#[test]
fn binary_double_dash_ends_options() {
    // Arrange
    let dir = tmpdir("bin-ddash");
    let weird = dir.join("-s");
    fs::write(&weird, b"ab").unwrap();

    // Act: after --, "-s" is a filename; no --size given → error
    let out = truncate_bin(&["--", "-s", weird.to_str().unwrap()]);

    // Assert
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("must specify"));
}

#[test]
fn binary_missing_reference_file_fails() {
    // Arrange
    let dir = tmpdir("bin-badref");
    let tgt = file_with(&dir, "t", b"xy");
    let missing = dir.join("nope");

    // Act
    let out = truncate_bin(&[
        "-r",
        missing.to_str().unwrap(),
        "-s",
        "+5",
        tgt.to_str().unwrap(),
    ]);

    // Assert
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("cannot stat"));
}
