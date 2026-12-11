#![forbid(unsafe_code)]
use sigmaos_truncate::{effective_size, parse_size_pub, truncate, Ref};
use std::env;
use std::io::{self, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "--version") {
        println!("Usage: truncate OPTION... FILE...\n\nShrink or extend the size of each FILE to the specified size.\n\n  -c, --no-create        do not create any files\n  -o, --io-blocks        treat SIZE as number of IO blocks instead of bytes\n  -r, --reference=RFILE  base size on RFILE's size\n  -s, --size=SIZE        set or adjust the file size by SIZE bytes\n  -t, --reference=RFILE  (same as -r)\n      --help        display this help and exit\n      --version     output version information and exit");
        return ExitCode::SUCCESS;
    }
    let mut size_arg: Option<String> = None;
    let mut ref_arg: Option<String> = None;
    let mut create = true;
    let mut io_blocks = false;
    let mut files: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        match a.as_str() {
            "-c" | "--no-create" => create = false,
            "-o" | "--io-blocks" => io_blocks = true,
            "-s" | "--size" => {
                i += 1;
                if i < args.len() {
                    size_arg = Some(args[i].clone());
                }
            }
            "-r" | "-t" | "--reference" => {
                i += 1;
                if i < args.len() {
                    ref_arg = Some(args[i].clone());
                }
            }
            s if s.starts_with("--size=") => size_arg = Some(s[7..].to_string()),
            s if s.starts_with("--reference=") => ref_arg = Some(s[12..].to_string()),
            s if s.starts_with("-s") && s.len() > 2 => size_arg = Some(s[2..].to_string()),
            s if s.starts_with("-r") && s.len() > 2 => ref_arg = Some(s[2..].to_string()),
            s if s.starts_with('-') && s.len() > 1 => {
                eprintln!("truncate: invalid option -- '{}'", &s[1..2]);
                eprintln!("Try 'truncate --help' for more information.");
                return ExitCode::from(1);
            }
            _ => files.push(a.clone()),
        }
        i += 1;
    }
    if size_arg.is_none() {
        eprintln!("truncate: you must specify either '--size' or '--reference'");
        eprintln!("Try 'truncate --help' for more information.");
        return ExitCode::from(1);
    }
    if files.is_empty() {
        eprintln!("truncate: missing operand");
        eprintln!("Try 'truncate --help' for more information.");
        return ExitCode::from(1);
    }
    // reference size
    let mut status = ExitCode::SUCCESS;
    for f in &files {
        // get current size for relative computation
        let cur = std::fs::metadata(f).map(|m| m.len()).unwrap_or(0);
        let reference = if let Some(rf) = &ref_arg {
            std::fs::metadata(rf).map(|m| m.len()).unwrap_or(0)
        } else {
            cur
        };
        let arg = size_arg.clone().unwrap();
        let parsed = match parse_size_pub(&arg) {
            Some(p) => p,
            None => {
                eprintln!("truncate: invalid number: '{arg}'");
                return ExitCode::from(1);
            }
        };
        let size = if ref_arg.is_some() {
            effective_size(&arg, reference, Ref::Size).unwrap_or(parsed)
        } else if arg.starts_with('+') || arg.starts_with('-') {
            reference as i128 + parsed
        } else {
            parsed
        };
        let size = if io_blocks {
            size.saturating_mul(512)
        } else {
            size
        };
        match truncate(f, size, create) {
            Ok(()) => {}
            Err(e) => {
                let _ = writeln!(io::stderr(), "truncate: cannot open '{f}' for writing: {e}");
                status = ExitCode::from(1);
            }
        }
    }
    status
}
