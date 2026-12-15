//! truncate(1) engine — faithful port of src/truncate.c plus the
//! gnulib xstrtol/xdectoimax signed parser and do_ftruncate logic.

use crate::{errno_str, quote_locale, quoteaf};
use std::fs::{File, OpenOptions};
use std::io::{self, Seek, SeekFrom};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::io::IntoRawFd;
use std::path::Path;

/// Result of a truncate run: exit code plus raw stdout/stderr bytes.
#[derive(Debug)]
pub struct RunResult {
    /// Process exit status.
    pub code: u8,
    /// Bytes written to stdout.
    pub out: Vec<u8>,
    /// Bytes written to stderr.
    pub err: Vec<u8>,
}

/// Relative-size modes (rel_mode_t in truncate.c).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum RelMode {
    /// rm_abs — absolute size.
    #[default]
    Abs,
    /// rm_rel — +/-N relative to current size.
    Rel,
    /// rm_min — '>' at least N.
    Min,
    /// rm_max — '<' at most N.
    Max,
    /// rm_rdn — '/' round down to multiple of N.
    Rdn,
    /// rm_rup — '%' round up to multiple of N.
    Rup,
}

/// Parsed options after getopt_long.
#[derive(Default)]
pub struct TruncOpts {
    /// -c/--no-create.
    pub no_create: bool,
    /// -o/--io-blocks.
    pub block_mode: bool,
    /// -r/--reference file.
    pub ref_file: Option<Vec<u8>>,
    /// -s was given.
    pub got_size: bool,
    /// Parsed size value (post-suffix).
    pub size: i64,
    /// Relative modifier mode.
    pub rel_mode: RelMode,
}

// ------------------------------------------------------------------
// xstrtol (signed) / xdectoimax — lib/xstrtol.c + lib/xdectoint.c
// ------------------------------------------------------------------

const LONGINT_OVERFLOW: u8 = 1;
const LONGINT_INVALID_SUFFIX_CHAR: u8 = 2;
const LONGINT_INVALID: u8 = 4;
const LONGINT_INVALID_SUFFIX_CHAR_WITH_OVERFLOW: u8 =
    LONGINT_OVERFLOW | LONGINT_INVALID_SUFFIX_CHAR;

fn is_space_c(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

/// strtoimax base-10: (value, end_offset, range_error).
/// end_offset == 0 means no conversion.
fn strtoimax_base10(s: &[u8]) -> (i64, usize, bool) {
    let mut i = 0usize;
    while i < s.len() && is_space_c(s[i]) {
        i += 1;
    }
    let neg = i < s.len() && s[i] == b'-';
    if i < s.len() && (s[i] == b'-' || s[i] == b'+') {
        i += 1;
    }
    let start_digits = i;
    // Accumulate as u128 magnitude to detect i64 overflow exactly.
    let mut mag: u128 = 0;
    let mut overflow = false;
    while i < s.len() && s[i].is_ascii_digit() {
        mag = mag * 10 + (s[i] - b'0') as u128;
        if mag > (i64::MAX as u128) + 1 {
            overflow = true;
        }
        i += 1;
    }
    if i == start_digits {
        return (0, 0, false);
    }
    // glibc strtoimax clamps to i64::MIN/MAX on overflow.
    let lim_pos = i64::MAX as u128;
    let lim_neg = (i64::MAX as u128) + 1;
    let val: i128 = if neg {
        if mag > lim_neg {
            i64::MIN as i128
        } else {
            -(mag as i128)
        }
    } else if mag > lim_pos {
        i64::MAX as i128
    } else {
        mag as i128
    };
    let _ = overflow;
    (val as i64, i, mag > if neg { lim_neg } else { lim_pos })
}

/// bkm_scale for signed i64: on overflow clamp to MIN/MAX and flag.
fn bkm_scale(x: &mut i64, factor: i64) -> bool {
    match x.checked_mul(factor) {
        Some(v) => {
            *x = v;
            false
        }
        None => {
            *x = if *x < 0 { i64::MIN } else { i64::MAX };
            true
        }
    }
}

fn bkm_scale_by_power(x: &mut i64, base: i64, power: u32) -> bool {
    let mut err = false;
    for _ in 0..power {
        err |= bkm_scale(x, base);
    }
    err
}

/// `__xstrtol(s, NULL, 10, &val, valid_suffixes)` for i64.
/// Returns (err_flags, value).
fn xstrtoimax(s: &[u8], valid_suffixes: &[u8]) -> (u8, i64) {
    let (mut tmp, consumed, range_err) = strtoimax_base10(s);
    let mut err = if range_err { LONGINT_OVERFLOW } else { 0 };
    let mut p = consumed;

    if p == 0 {
        // No number but a valid suffix => number is 1.
        if !valid_suffixes.is_empty() && p < s.len() && valid_suffixes.contains(&s[p]) {
            tmp = 1;
        } else {
            return (LONGINT_INVALID, tmp);
        }
    }

    if p < s.len() {
        let mut base_mul: i64 = 1024;
        let mut suffixes = 1usize;
        let c = s[p];

        if !valid_suffixes.contains(&c) {
            return (err | LONGINT_INVALID_SUFFIX_CHAR, tmp);
        }

        if matches!(
            c,
            b'E' | b'G'
                | b'g'
                | b'k'
                | b'K'
                | b'M'
                | b'm'
                | b'P'
                | b'Q'
                | b'R'
                | b'T'
                | b't'
                | b'Y'
                | b'Z'
        ) && valid_suffixes.contains(&b'0')
        {
            if p + 2 < s.len() && s[p + 1] == b'i' && s[p + 2] == b'B' {
                suffixes += 2;
            } else if p + 1 < s.len() && (s[p + 1] == b'B' || s[p + 1] == b'D') {
                base_mul = 1000;
                suffixes += 1;
            }
        }

        let overflow = match c {
            b'b' => bkm_scale(&mut tmp, 512),
            b'B' => bkm_scale(&mut tmp, 1024),
            b'c' => false,
            b'E' => bkm_scale_by_power(&mut tmp, base_mul, 6),
            b'G' | b'g' => bkm_scale_by_power(&mut tmp, base_mul, 3),
            b'k' | b'K' => bkm_scale_by_power(&mut tmp, base_mul, 1),
            b'M' | b'm' => bkm_scale_by_power(&mut tmp, base_mul, 2),
            b'P' => bkm_scale_by_power(&mut tmp, base_mul, 5),
            b'Q' => bkm_scale_by_power(&mut tmp, base_mul, 10),
            b'R' => bkm_scale_by_power(&mut tmp, base_mul, 9),
            b'T' | b't' => bkm_scale_by_power(&mut tmp, base_mul, 4),
            b'w' => bkm_scale(&mut tmp, 2),
            b'Y' => bkm_scale_by_power(&mut tmp, base_mul, 8),
            b'Z' => bkm_scale_by_power(&mut tmp, base_mul, 7),
            _ => {
                return (err | LONGINT_INVALID_SUFFIX_CHAR, tmp);
            }
        };
        if overflow {
            err |= LONGINT_OVERFLOW;
        }
        p += suffixes;
        if p < s.len() {
            err |= LONGINT_INVALID_SUFFIX_CHAR;
        }
    }

    (err, tmp)
}

/// xdectoimax failure: message bytes ("prog: "-less) + optional errno.
#[derive(Debug)]
pub struct NumFail {
    /// Diagnostic text after "prog: ".
    pub msg: Vec<u8>,
    /// errno to append as strerror, if any.
    pub errno: Option<i32>,
}

/// xnumtoimax with min=OFF_T_MIN, max=OFF_T_MAX, suffixes
/// "EgGkKmMPQRtTYZ0", err "Invalid number".
pub fn xdectoimax(n_str: &[u8]) -> Result<i64, NumFail> {
    let (s_err, tnum) = xstrtoimax(n_str, b"EgGkKmMPQRtTYZ0");
    let mut errno: i32 = 0;

    if s_err == LONGINT_OVERFLOW {
        errno = libc::EOVERFLOW;
    } else if s_err == LONGINT_INVALID_SUFFIX_CHAR_WITH_OVERFLOW {
        errno = 0;
    }

    if s_err != 0 {
        // error() prints ": strerror" only for nonzero errno; here it
        // can only be 0 or EOVERFLOW (EINVAL is mapped to 0 in C).
        let errno = if errno == 0 { None } else { Some(errno) };
        let mut msg = b"Invalid number: ".to_vec();
        msg.extend_from_slice(&quote_locale(n_str));
        return Err(NumFail { msg, errno });
    }
    Ok(tnum)
}

// ------------------------------------------------------------------
// do_ftruncate
// ------------------------------------------------------------------

fn usable_st_size(md: &std::fs::Metadata) -> bool {
    let ft = md.file_type();
    ft.is_file() || ft.is_symlink()
}

fn st_blksize(md: &std::fs::Metadata) -> i64 {
    let b = md.blksize();
    if b > 0 {
        b as i64
    } else {
        512
    }
}

/// do_ftruncate port. Returns Err(diagnostic) on failure.
fn do_ftruncate(
    f: &mut File,
    fname: &[u8],
    ssize: i64,
    rsize: i64,
    rel_mode: RelMode,
    block_mode: bool,
) -> Result<(), (i32, Vec<u8>)> {
    let md = f.metadata().map_err(|e| {
        (e.raw_os_error().unwrap_or(libc::EIO), {
            let mut m = b"cannot fstat ".to_vec();
            m.extend_from_slice(&quoteaf(fname));
            m
        })
    })?;

    // fstat is needed for block_mode, or for rel_mode without -r
    // (rsize < 0). GNU only fstats when needed; we already have md,
    // which is harmless.
    let _needed_fstat = block_mode || (rel_mode != RelMode::Abs && rsize < 0);
    let _ = _needed_fstat;

    let mut ssize = ssize;
    if block_mode {
        let blksize = st_blksize(&md);
        match ssize.checked_mul(blksize) {
            Some(v) => ssize = v,
            None => {
                let mut m = format!("overflow in {} * {} byte blocks for file ", ssize, blksize)
                    .into_bytes();
                m.extend_from_slice(&quoteaf(fname));
                return Err((0, m));
            }
        }
    }

    let nsize: i64 = if rel_mode != RelMode::Abs {
        let fsize: i64;
        if rsize >= 0 {
            fsize = rsize;
        } else if usable_st_size(&md) {
            let sz = md.len() as i64;
            if sz < 0 {
                let mut m = Vec::new();
                m.extend_from_slice(&quoteaf(fname));
                m.extend_from_slice(b" has unusable, apparently negative size");
                return Err((0, m));
            }
            fsize = sz;
        } else {
            match f.seek(SeekFrom::End(0)) {
                Ok(p) => fsize = p as i64,
                Err(e) => {
                    let mut m = b"cannot get the size of ".to_vec();
                    m.extend_from_slice(&quoteaf(fname));
                    return Err((e.raw_os_error().unwrap_or(libc::EIO), m));
                }
            }
        }

        match rel_mode {
            RelMode::Min => fsize.max(ssize),
            RelMode::Max => fsize.min(ssize),
            RelMode::Rdn => fsize - fsize.rem_euclid(ssize),
            RelMode::Rup => {
                let r = fsize.rem_euclid(ssize);
                let adj = if r == 0 { 0 } else { ssize - r };
                match fsize.checked_add(adj) {
                    Some(v) => v,
                    None => {
                        let mut m = b"overflow extending size of file ".to_vec();
                        m.extend_from_slice(&quoteaf(fname));
                        return Err((0, m));
                    }
                }
            }
            _ => {
                // RelMode::Rel (+/-)
                match fsize.checked_add(ssize) {
                    Some(v) => v,
                    None => {
                        let mut m = b"overflow extending size of file ".to_vec();
                        m.extend_from_slice(&quoteaf(fname));
                        return Err((0, m));
                    }
                }
            }
        }
    } else {
        ssize
    };

    let nsize = if nsize < 0 { 0 } else { nsize };
    if let Err(e) = f.set_len(nsize as u64) {
        let mut m = b"failed to truncate ".to_vec();
        m.extend_from_slice(&quoteaf(fname));
        m.extend_from_slice(format!(" at {} bytes", nsize).as_bytes());
        return Err((e.raw_os_error().unwrap_or(libc::EIO), m));
    }
    Ok(())
}

// ------------------------------------------------------------------
// main flow
// ------------------------------------------------------------------

fn fail_msg(err: &mut Vec<u8>, prog: &[u8], errno: i32, msg: &[u8]) {
    err.extend_from_slice(prog);
    err.extend_from_slice(b": ");
    err.extend_from_slice(msg);
    if errno != 0 {
        err.push(b':');
        err.push(b' ');
        err.extend_from_slice(&errno_str(errno));
    }
    err.push(b'\n');
}

fn try_help(err: &mut Vec<u8>, prog: &[u8]) {
    err.extend_from_slice(b"Try '");
    err.extend_from_slice(prog);
    err.extend_from_slice(b" --help' for more information.\n");
}

/// usage(EXIT_FAILURE): message already emitted by caller? No —
/// caller emits error(0,0,msg) then usage prints try-help.
pub fn usage_fail(prog: &[u8], msg: &[u8]) -> RunResult {
    let mut err = Vec::new();
    err.extend_from_slice(prog);
    err.extend_from_slice(b": ");
    err.extend_from_slice(msg);
    err.push(b'\n');
    try_help(&mut err, prog);
    RunResult {
        code: 1,
        out: Vec::new(),
        err,
    }
}

/// Parse the -s/--size argument per truncate.c case 's'.
/// Returns Ok((size, rel_mode)) or a fatal diagnostic RunResult.
pub fn parse_size_arg(
    prog: &[u8],
    optarg: &[u8],
    rel_mode: RelMode,
) -> Result<(i64, RelMode), RunResult> {
    // skip leading whitespace
    let mut i = 0usize;
    while i < optarg.len() && is_space_c(optarg[i]) {
        i += 1;
    }
    let mut mode = rel_mode;
    if i < optarg.len() {
        match optarg[i] {
            b'<' => {
                mode = RelMode::Max;
                i += 1;
            }
            b'>' => {
                mode = RelMode::Min;
                i += 1;
            }
            b'/' => {
                mode = RelMode::Rdn;
                i += 1;
            }
            b'%' => {
                mode = RelMode::Rup;
                i += 1;
            }
            _ => {}
        }
    }
    while i < optarg.len() && is_space_c(optarg[i]) {
        i += 1;
    }
    if i < optarg.len() && (optarg[i] == b'+' || optarg[i] == b'-') {
        if mode != RelMode::Abs {
            return Err(usage_fail(prog, b"multiple relative modifiers specified"));
        }
        mode = RelMode::Rel;
    }
    let num = &optarg[i..];
    let size = match xdectoimax(num) {
        Ok(v) => v,
        Err(f) => {
            let mut err = Vec::new();
            err.extend_from_slice(prog);
            err.extend_from_slice(b": ");
            err.extend_from_slice(&f.msg);
            if let Some(e) = f.errno {
                err.push(b':');
                err.push(b' ');
                err.extend_from_slice(&errno_str(e));
            }
            err.push(b'\n');
            return Err(RunResult {
                code: 1,
                out: Vec::new(),
                err,
            });
        }
    };
    if (mode == RelMode::Rup || mode == RelMode::Rdn) && size == 0 {
        return Err(RunResult {
            code: 1,
            out: Vec::new(),
            err: {
                let mut e = Vec::new();
                e.extend_from_slice(prog);
                e.extend_from_slice(b": division by zero\n");
                e
            },
        });
    }
    Ok((size, mode))
}

/// Run truncate over the file operands.
pub fn truncate_run(prog: &[u8], files: &[Vec<u8>], o: &TruncOpts) -> RunResult {
    let mut err: Vec<u8> = Vec::new();
    let mut errors = false;

    // Reference file resolution (truncate.c main tail).
    let mut size = o.size;
    let mut rsize: i64 = -1;
    if let Some(rf) = &o.ref_file {
        let path = Path::new(std::ffi::OsStr::from_bytes(rf));
        let md = match std::fs::metadata(path) {
            Ok(m) => m,
            Err(e) => {
                fail_msg(&mut err, prog, e.raw_os_error().unwrap_or(libc::ENOENT), &{
                    let mut m = b"cannot stat ".to_vec();
                    m.extend_from_slice(&quoteaf(rf));
                    m
                });
                return RunResult {
                    code: 1,
                    out: Vec::new(),
                    err,
                };
            }
        };
        let mut file_size: i64 = -1;
        let mut file_errno: i32 = 0;
        if usable_st_size(&md) {
            file_size = md.len() as i64;
        } else {
            match File::open(path) {
                Ok(mut f) => match f.seek(SeekFrom::End(0)) {
                    Ok(p) => file_size = p as i64,
                    Err(e) => file_errno = e.raw_os_error().unwrap_or(libc::EIO),
                },
                Err(e) => file_errno = e.raw_os_error().unwrap_or(libc::EIO),
            }
        }
        if file_size < 0 {
            let mut m = b"cannot get the size of ".to_vec();
            m.extend_from_slice(&quoteaf(rf));
            fail_msg(&mut err, prog, file_errno, &m);
            return RunResult {
                code: 1,
                out: Vec::new(),
                err,
            };
        }
        if !o.got_size {
            size = file_size;
        } else {
            rsize = file_size;
        }
    }

    for fname in files {
        let path = Path::new(std::ffi::OsStr::from_bytes(fname));
        let mut oo = OpenOptions::new();
        oo.write(true).custom_flags(libc::O_NONBLOCK).mode(0o666);
        if !o.no_create {
            oo.create(true);
        }
        match oo.open(path) {
            Err(e) => {
                let eno = e.raw_os_error().unwrap_or(libc::EIO);
                // 'truncate -s0 -c no-such-file' is silent; other
                // open failures (incl. ENOENT without -c) are errors.
                if !(o.no_create && eno == libc::ENOENT) {
                    let mut m = b"cannot open ".to_vec();
                    m.extend_from_slice(&quoteaf(fname));
                    m.extend_from_slice(b" for writing");
                    fail_msg(&mut err, prog, eno, &m);
                    errors = true;
                }
            }
            Ok(mut f) => {
                if let Err((eno, m)) =
                    do_ftruncate(&mut f, fname, size, rsize, o.rel_mode, o.block_mode)
                {
                    fail_msg(&mut err, prog, eno, &m);
                    errors = true;
                }
                // GNU checks close(2); File::drop can't surface it.
                let fd = f.into_raw_fd();
                // SAFETY: fd is a valid open descriptor owned by us.
                let cerr = unsafe { libc::close(fd) };
                if cerr != 0 {
                    let eno = io::Error::last_os_error()
                        .raw_os_error()
                        .unwrap_or(libc::EIO);
                    let mut m = b"failed to close ".to_vec();
                    m.extend_from_slice(&quoteaf(fname));
                    fail_msg(&mut err, prog, eno, &m);
                    errors = true;
                }
            }
        }
    }

    RunResult {
        code: if errors { 1 } else { 0 },
        out: Vec::new(),
        err,
    }
}
