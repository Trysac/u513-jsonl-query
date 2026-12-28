//! Command line front end of the `trysac-jsonl-query` executable.

use std::fs::File;
use std::io::{Read, Write};
use std::thread;

use crate::{Query, Runner};

const USAGE: &str = "Usage: trysac-jsonl-query [OPTIONS] <QUERY> [FILE]\n\nReads JSON Lines from FILE (or standard input) and prints the query results.\n\nOptions:\n  -j, --threads <N>          worker threads (default: available cores)\n      --skip-invalid         count invalid records instead of stopping\n      --max-record-bytes <N> longest accepted record (default 16777216)\n  -h, --help                 print this help\n  -V, --version              print the version\n\nExit codes: 0 success, 1 bad record or I/O error, 2 bad query or usage\n";

struct Options {
    query: String,
    file: Option<String>,
    threads: Option<usize>,
    skip_invalid: bool,
    max_record_bytes: Option<usize>,
}

enum Parsed {
    Help,
    Version,
    Run(Options),
}

fn number(v: Option<&String>, name: &str) -> Result<usize, String> {
    v.ok_or_else(|| format!("{name} needs a value"))?
        .parse::<usize>()
        .map_err(|_| format!("{name} needs a positive integer"))
}

fn parse_args(args: &[String]) -> Result<Parsed, String> {
    let mut it = args.iter();
    let mut positional: Vec<&String> = Vec::new();
    let mut only_positional = false;
    let mut threads = None;
    let mut skip_invalid = false;
    let mut max_record_bytes = None;
    while let Some(a) = it.next() {
        if only_positional || !a.starts_with('-') || a == "-" {
            positional.push(a);
            continue;
        }
        match a.as_str() {
            "--" => only_positional = true,
            "-h" | "--help" => return Ok(Parsed::Help),
            "-V" | "--version" => return Ok(Parsed::Version),
            "--skip-invalid" => skip_invalid = true,
            "-j" | "--threads" => {
                let n = number(it.next(), "--threads")?;
                if n == 0 {
                    return Err("--threads needs a positive integer".to_string());
                }
                threads = Some(n);
            }
            "--max-record-bytes" => {
                max_record_bytes = Some(number(it.next(), "--max-record-bytes")?);
            }
            other => {
                let shown: String = other.chars().take(50).collect();
                return Err(format!("unknown option {shown}"));
            }
        }
    }
    match positional.as_slice() {
        [] => Err("missing query".to_string()),
        [q] => Ok(Parsed::Run(Options {
            query: (*q).clone(),
            file: None,
            threads,
            skip_invalid,
            max_record_bytes,
        })),
        [q, f] => Ok(Parsed::Run(Options {
            query: (*q).clone(),
            file: Some((*f).clone()),
            threads,
            skip_invalid,
            max_record_bytes,
        })),
        _ => Err("too many arguments".to_string()),
    }
}

fn default_threads() -> usize {
    thread::available_parallelism().map_or(1, usize::from)
}

/// Runs the command line with `args` (without the program name) and returns the exit code:
/// 0 on success, 1 for a bad record or I/O error, 2 for a bad query or bad usage.
pub fn run<I: Read + Send, O: Write, E: Write>(
    args: &[String],
    stdin: I,
    stdout: O,
    stderr: &mut E,
) -> i32 {
    let mut stdout = stdout;
    let opts = match parse_args(args) {
        Ok(Parsed::Help) => {
            let _ = write!(stdout, "{USAGE}");
            return 0;
        }
        Ok(Parsed::Version) => {
            let _ = writeln!(stdout, "trysac-jsonl-query {}", env!("CARGO_PKG_VERSION"));
            return 0;
        }
        Ok(Parsed::Run(o)) => o,
        Err(msg) => {
            let _ = writeln!(stderr, "error: {msg}\n\n{USAGE}");
            return 2;
        }
    };
    let query = match Query::parse(&opts.query) {
        Ok(q) => q,
        Err(e) => {
            let _ = writeln!(stderr, "error: invalid query: {e}");
            return 2;
        }
    };
    let mut runner = Runner::new(query)
        .threads(opts.threads.unwrap_or_else(default_threads))
        .skip_invalid(opts.skip_invalid);
    if let Some(m) = opts.max_record_bytes {
        runner = runner.max_record_bytes(m);
    }
    let result = match &opts.file {
        Some(path) => match File::open(path) {
            Ok(f) => runner.run(f, &mut stdout),
            Err(e) => {
                let _ = writeln!(stderr, "error: cannot open input file: {}", e.kind());
                return 1;
            }
        },
        None => runner.run(stdin, &mut stdout),
    };
    match result {
        Ok(summary) => {
            if summary.skipped > 0 {
                let _ = writeln!(
                    stderr,
                    "warning: skipped {} invalid record(s)",
                    summary.skipped
                );
            }
            0
        }
        Err(e) => {
            let _ = writeln!(stderr, "error: {e}");
            1
        }
    }
}
