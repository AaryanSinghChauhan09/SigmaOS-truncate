// SPDX-License-Identifier: GPL-3.0-or-later
//! CLI for the SigmaOS `truncate` port — faithful to GNU coreutils
//! truncate: getopt_long "cor:s:" (permuting), unique-prefix long
//! options, GNU-exact --help/--version, verbatim argv[0] diagnostics.
#![forbid(unsafe_code)]

use sigmaos_truncate::engine::{parse_size_arg, truncate_run, RelMode, RunResult, TruncOpts};
use sigmaos_truncate::{lc_messages_is_en, quote_locale};
use std::env;
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::process::ExitCode;

fn prog() -> Vec<u8> {
    env::args_os()
        .next()
        .map(|s| s.as_bytes().to_vec())
        .unwrap_or_else(|| b"truncate".to_vec())
}

fn stderr_write(b: &[u8]) {
    let _ = std::io::stderr().write_all(b);
}

const HELP: &str = r#"Usage: %s OPTION... FILE...
Shrink or extend the size of each FILE to the specified size

A FILE argument that does not exist is created.

If a FILE is larger than the specified size, the extra data is lost.
If a FILE is shorter, it is extended and the sparse extended part (hole)
reads as zero bytes.

Mandatory arguments to long options are mandatory for short options too.
  -c, --no-create        do not create any files
  -o, --io-blocks        treat SIZE as number of IO blocks instead of bytes
  -r, --reference=RFILE  base size on RFILE
  -s, --size=SIZE        set or adjust the file size by SIZE bytes
      --help        display this help and exit
      --version     output version information and exit

The SIZE argument is an integer and optional unit (example: 10K is 10*1024).
Units are K,M,G,T,P,E,Z,Y,R,Q (powers of 1024) or KB,MB,... (powers of 1000).
Binary prefixes can be used, too: KiB=K, MiB=M, and so on.

SIZE may also be prefixed by one of the following modifying characters:
'+' extend by, '-' reduce by, '<' at most, '>' at least,
'/' round down to multiple of, '%' round up to multiple of.

GNU coreutils online help: <https://www.gnu.org/software/coreutils/>
Full documentation <https://www.gnu.org/software/coreutils/truncate>
or available locally via: info '(coreutils) truncate invocation'
"#;

const TRANSLATION_BUGS: &str =
    "Report any translation bugs to <https://translationproject.org/team/>\n";

const VERSION: &str = "truncate (GNU coreutils) 9.4\n\
Copyright (C) 2023 Free Software Foundation, Inc.\n\
License GPLv3+: GNU GPL version 3 or later <https://gnu.org/licenses/gpl.html>.\n\
This is free software: you are free to change and redistribute it.\n\
There is NO WARRANTY, to the extent permitted by law.\n\
\n\
Written by Pádraig Brady.\n";

fn usage_success() -> ! {
    let p = prog();
    let mut out = Vec::new();
    let mut rest = HELP.as_bytes();
    if let Some(i) = rest.windows(2).position(|w| w == b"%s") {
        out.extend_from_slice(&rest[..i]);
        out.extend_from_slice(&p);
        rest = &rest[i + 2..];
    }
    out.extend_from_slice(rest);
    if !lc_messages_is_en() {
        // emit_ancillary_info prints the note between the online-help
        // line and the "Full documentation" line.
        let marker = b"\nFull documentation";
        if let Some(i) = out.windows(marker.len()).position(|w| w == marker) {
            let tail: Vec<u8> = out.split_off(i + 1);
            out.extend_from_slice(TRANSLATION_BUGS.as_bytes());
            out.extend_from_slice(&tail);
        } else {
            out.extend_from_slice(TRANSLATION_BUGS.as_bytes());
        }
    }
    let _ = std::io::stdout().write_all(&out);
    std::process::exit(0);
}

fn try_help() -> ! {
    let mut m = b"Try '".to_vec();
    m.extend_from_slice(&prog());
    m.extend_from_slice(b" --help' for more information.\n");
    stderr_write(&m);
    std::process::exit(1);
}

fn getopt_error(msg: &[u8]) -> ! {
    let mut m = prog();
    m.extend_from_slice(b": ");
    m.extend_from_slice(msg);
    m.push(b'\n');
    stderr_write(&m);
    try_help();
}

fn die_run(r: RunResult) -> ! {
    let _ = std::io::stderr().write_all(&r.err);
    std::process::exit(r.code as i32);
}

fn die_msg(msg: &[u8]) -> ! {
    let mut m = prog();
    m.extend_from_slice(b": ");
    m.extend_from_slice(msg);
    m.push(b'\n');
    stderr_write(&m);
    try_help();
}

#[derive(Clone, Copy, PartialEq)]
enum HasArg {
    None,
    Required,
}

struct LongOpt {
    name: &'static [u8],
    code: i32,
    has_arg: HasArg,
}

// Order matches truncate.c longopts[].
const LONGOPTS: &[LongOpt] = &[
    LongOpt {
        name: b"no-create",
        code: b'c' as i32,
        has_arg: HasArg::None,
    },
    LongOpt {
        name: b"io-blocks",
        code: b'o' as i32,
        has_arg: HasArg::None,
    },
    LongOpt {
        name: b"reference",
        code: b'r' as i32,
        has_arg: HasArg::Required,
    },
    LongOpt {
        name: b"size",
        code: b's' as i32,
        has_arg: HasArg::Required,
    },
    LongOpt {
        name: b"help",
        code: -2,
        has_arg: HasArg::None,
    },
    LongOpt {
        name: b"version",
        code: -3,
        has_arg: HasArg::None,
    },
];

/// getopt_long("cor:s:") — permuting, unique-prefix long options.
fn parse_args(args: &[Vec<u8>]) -> (TruncOpts, Vec<Vec<u8>>) {
    let mut o = TruncOpts {
        rel_mode: RelMode::Abs,
        ..Default::default()
    };
    let mut files: Vec<Vec<u8>> = Vec::new();
    let posix = env::var_os("POSIXLY_CORRECT").is_some();
    let mut options = true;
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if options && a.as_slice() == b"--" {
            options = false;
        } else if options && a.len() > 2 && a[0] == b'-' && a[1] == b'-' {
            let body = &a[2..];
            let eq = body.iter().position(|&b| b == b'=');
            let (name, inline_arg) = match eq {
                Some(p) => (&body[..p], Some(&body[p + 1..])),
                None => (body, None),
            };
            if name.is_empty() {
                getopt_error(b"unrecognized option '--'");
            }
            let mut found: Option<&LongOpt> = LONGOPTS.iter().find(|o| o.name == name);
            if found.is_none() {
                let matches: Vec<&LongOpt> = LONGOPTS
                    .iter()
                    .filter(|o| o.name.len() > name.len() && o.name.starts_with(name))
                    .collect();
                if !matches.is_empty() && matches.iter().all(|m| m.code == matches[0].code) {
                    found = Some(matches[0]);
                } else if matches.len() > 1 {
                    let mut msg = b"option '--".to_vec();
                    msg.extend_from_slice(body);
                    msg.extend_from_slice(b"' is ambiguous; possibilities:");
                    for m in &matches {
                        msg.extend_from_slice(b" '--");
                        msg.extend_from_slice(m.name);
                        msg.push(b'\'');
                    }
                    getopt_error(&msg);
                }
            }
            match found {
                None => {
                    let mut msg = b"unrecognized option '--".to_vec();
                    msg.extend_from_slice(body);
                    msg.push(b'\'');
                    getopt_error(&msg);
                }
                Some(lo) => {
                    let arg: Option<Vec<u8>> = match lo.has_arg {
                        HasArg::None => {
                            if inline_arg.is_some() {
                                let mut msg = b"option '--".to_vec();
                                msg.extend_from_slice(lo.name);
                                msg.extend_from_slice(b"' doesn't allow an argument");
                                getopt_error(&msg);
                            }
                            None
                        }
                        HasArg::Required => match inline_arg {
                            Some(v) => Some(v.to_vec()),
                            None => {
                                i += 1;
                                if i >= args.len() {
                                    let mut msg = b"option '--".to_vec();
                                    msg.extend_from_slice(lo.name);
                                    msg.extend_from_slice(b"' requires an argument");
                                    getopt_error(&msg);
                                }
                                Some(args[i].clone())
                            }
                        },
                    };
                    apply(&mut o, lo.code, arg.as_deref());
                }
            }
        } else if options && a.len() > 1 && a[0] == b'-' {
            let mut j = 1;
            while j < a.len() {
                let c = a[j];
                match c {
                    b'c' | b'o' => {
                        apply(&mut o, c as i32, None);
                        j += 1;
                    }
                    b'r' | b's' => {
                        let arg: Vec<u8> = if j + 1 < a.len() {
                            a[j + 1..].to_vec()
                        } else {
                            i += 1;
                            if i >= args.len() {
                                let mut msg = b"option requires an argument -- '".to_vec();
                                msg.push(c);
                                msg.push(b'\'');
                                getopt_error(&msg);
                            }
                            args[i].clone()
                        };
                        apply(&mut o, c as i32, Some(&arg));
                        j = a.len();
                    }
                    _ => {
                        let mut msg = b"invalid option -- '".to_vec();
                        msg.push(c);
                        msg.push(b'\'');
                        getopt_error(&msg);
                    }
                }
            }
        } else {
            files.push(a.clone());
            if posix {
                options = false;
            }
        }
        i += 1;
    }
    (o, files)
}

fn apply(o: &mut TruncOpts, code: i32, arg: Option<&[u8]>) {
    match code {
        c if c == b'c' as i32 => o.no_create = true,
        c if c == b'o' as i32 => o.block_mode = true,
        c if c == b'r' as i32 => o.ref_file = arg.map(|a| a.to_vec()),
        c if c == b's' as i32 => {
            let a = arg.unwrap_or(b"");
            match parse_size_arg(&prog(), a, o.rel_mode) {
                Ok((size, mode)) => {
                    o.size = size;
                    o.rel_mode = mode;
                    o.got_size = true;
                }
                Err(r) => die_run(r),
            }
        }
        -2 => usage_success(),
        -3 => {
            let _ = std::io::stdout().write_all(VERSION.as_bytes());
            std::process::exit(0);
        }
        _ => unreachable!(),
    }
}

fn main() -> ExitCode {
    let args: Vec<Vec<u8>> = env::args_os()
        .skip(1)
        .map(|s| s.as_bytes().to_vec())
        .collect();
    let (o, files) = parse_args(&args);
    let p = prog();

    // Post-parse validation, in truncate.c order. Option names go
    // through quote_n → locale quoting.
    if o.ref_file.is_none() && !o.got_size {
        let mut m = b"you must specify either ".to_vec();
        m.extend_from_slice(&quote_locale(b"--size"));
        m.extend_from_slice(b" or ");
        m.extend_from_slice(&quote_locale(b"--reference"));
        die_msg(&m);
    }
    if o.ref_file.is_some() && o.got_size && o.rel_mode == RelMode::Abs {
        let mut m = b"you must specify a relative ".to_vec();
        m.extend_from_slice(&quote_locale(b"--size"));
        m.extend_from_slice(b" with ");
        m.extend_from_slice(&quote_locale(b"--reference"));
        die_msg(&m);
    }
    if o.block_mode && !o.got_size {
        let mut m = Vec::new();
        m.extend_from_slice(&quote_locale(b"--io-blocks"));
        m.extend_from_slice(b" was specified but ");
        m.extend_from_slice(&quote_locale(b"--size"));
        m.extend_from_slice(b" was not");
        die_msg(&m);
    }
    if files.is_empty() {
        die_msg(b"missing file operand");
    }

    let r = truncate_run(&p, &files, &o);
    let _ = io::stdout().write_all(&r.out);
    let _ = io::stderr().write_all(&r.err);
    ExitCode::from(r.code)
}
