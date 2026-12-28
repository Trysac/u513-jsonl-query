//! Executable wrapper over [`jsonl_query::cli::run`].

use std::io::{self, BufWriter};

fn main() {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let code = jsonl_query::cli::run(
        &args,
        io::stdin(),
        BufWriter::new(io::stdout().lock()),
        &mut io::stderr(),
    );
    std::process::exit(code);
}
