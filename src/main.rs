#![forbid(unsafe_code)]
use sigmaos_truncate::{io_block_size, parse_size_pub, set_len};
use std::env;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::process::ExitCode;

/// io::Error Display appends " (os error N)"; GNU diagnostics don't.
fn os_msg(e: &io::Error) -> String {
    let s = e.to_string();
    match s.rfind(" (os error ") {
        Some(i) if s.ends_with(')') => s[..i].to_string(),
        _ => s,
    }
}

fn help() {
    println!("Usage: truncate OPTION... FILE...\n\nShrink or extend the size of each FILE to the specified size.\n\n  -c, --no-create        do not create any files\n  -o, --io-blocks        treat SIZE as number of IO blocks instead of bytes\n  -r, --reference=RFILE  base size on RFILE's size\n  -s, --size=SIZE        set or adjust the file size by SIZE bytes\n  -t, --reference=RFILE  (same as -r)\n      --help        display this help and exit\n      --version     output version information and exit");
}

fn usage_err(msg: &str) -> ExitCode {
    eprintln!("truncate: {msg}");
    eprintln!("Try 'truncate --help' for more information.");
    ExitCode::from(1)
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut size_arg: Option<String> = None;
    let mut ref_arg: Option<String> = None;
    let mut create = true;
    let mut io_blocks = false;
    let mut files: Vec<String> = Vec::new();
    let mut i = 0;
    // GNU getopt permutes: options are recognized anywhere until `--`.
    let mut end_opts = false;

    while i < args.len() {
        let a = &args[i];
        if end_opts {
            files.push(a.clone());
            i += 1;
            continue;
        }
        if a == "--" {
            end_opts = true;
            i += 1;
            continue;
        }
        if a.starts_with('-') && a.len() > 1 && !a.starts_with("--") {
            // short-option cluster: -c, -o, -sARG/-s ARG, -rARG/-r ARG, -tARG/-t ARG
            let chars: Vec<char> = a[1..].chars().collect();
            let mut j = 0;
            while j < chars.len() {
                match chars[j] {
                    'c' => create = false,
                    'o' => io_blocks = true,
                    's' | 'r' | 't' => {
                        let opt = chars[j];
                        let val: String = if j + 1 < chars.len() {
                            chars[j + 1..].iter().collect()
                        } else if i + 1 < args.len() {
                            i += 1;
                            args[i].clone()
                        } else {
                            return usage_err(&format!("option requires an argument -- '{opt}'"));
                        };
                        if opt == 's' {
                            size_arg = Some(val);
                        } else {
                            ref_arg = Some(val);
                        }
                        break;
                    }
                    other => {
                        return usage_err(&format!("invalid option -- '{other}'"));
                    }
                }
                j += 1;
            }
        } else if a.starts_with("--") {
            match a.as_str() {
                "--help" => {
                    help();
                    return ExitCode::SUCCESS;
                }
                "--version" => {
                    println!("truncate (SigmaOS) 0.1.0");
                    return ExitCode::SUCCESS;
                }
                "--no-create" => create = false,
                "--io-blocks" => io_blocks = true,
                s if s.starts_with("--size=") => size_arg = Some(s[7..].to_string()),
                s if s.starts_with("--reference=") => ref_arg = Some(s[12..].to_string()),
                "--size" | "--reference" => {
                    i += 1;
                    if i >= args.len() {
                        let name = if a == "--size" {
                            "--size"
                        } else {
                            "--reference"
                        };
                        return usage_err(&format!("option '{name}' requires an argument"));
                    }
                    if a == "--size" {
                        size_arg = Some(args[i].clone());
                    } else {
                        ref_arg = Some(args[i].clone());
                    }
                }
                s => {
                    return usage_err(&format!("unrecognized option '{s}'"));
                }
            }
        } else {
            files.push(a.clone());
        }
        i += 1;
    }

    // GNU diagnostic order: operand-spec errors precede file checks,
    // and "Invalid number" carries no Try line.
    if size_arg.is_none() && ref_arg.is_none() {
        return usage_err("you must specify either ‘--size’ or ‘--reference’");
    }
    // With --reference, SIZE must be relative (+/-); a bare --reference
    // alone means "set size to RFILE's size".
    let relative_size = size_arg
        .as_deref()
        .map(|s| s.starts_with('+') || s.starts_with('-'));
    if ref_arg.is_some() && size_arg.is_some() && relative_size == Some(false) {
        return usage_err("you must specify a relative ‘--size’ with ‘--reference’");
    }
    let parsed = match &size_arg {
        Some(arg) => match parse_size_pub(arg) {
            Some(p) => Some(p),
            None => {
                eprintln!("truncate: Invalid number: ‘{arg}’");
                return ExitCode::from(1);
            }
        },
        None => None,
    };
    if files.is_empty() {
        return usage_err("missing file operand");
    }
    let ref_size = match &ref_arg {
        Some(rf) => match std::fs::metadata(rf) {
            Ok(m) => Some(m.len()),
            Err(e) => {
                eprintln!("truncate: cannot stat '{rf}': {}", os_msg(&e));
                return ExitCode::from(1);
            }
        },
        None => None,
    };

    let mut status = ExitCode::SUCCESS;
    for f in &files {
        // get current size for relative computation
        let cur = std::fs::metadata(f).map(|m| m.len()).unwrap_or(0);
        let reference = if let Some(rs) = ref_size { rs } else { cur };
        // Open (creating unless -c) so -o can read the real st_blksize.
        let file = match OpenOptions::new().write(true).create(create).open(f) {
            Ok(file) => file,
            Err(e) => {
                let _ = writeln!(
                    io::stderr(),
                    "truncate: cannot open '{f}' for writing: {}",
                    os_msg(&e)
                );
                status = ExitCode::from(1);
                continue;
            }
        };
        let unit = if io_blocks {
            io_block_size(&file) as i128
        } else {
            1
        };
        let size = match parsed {
            // -r with no -s: size becomes the reference file's size.
            None => reference as i128,
            Some(p) => {
                if relative_size == Some(true) {
                    reference as i128 + p * unit
                } else {
                    p * unit
                }
            }
        };
        if let Err(e) = set_len(&file, size) {
            let _ = writeln!(
                io::stderr(),
                "truncate: failed to truncate '{f}': {}",
                os_msg(&e)
            );
            status = ExitCode::from(1);
        }
    }
    status
}
