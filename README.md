# trysac-jsonl-query

Streams JSON Lines files through a small jq-like query language, uses several threads and keeps the input order in the output.

Searching a few events in a 20 GB JSON Lines log usually means either loading the whole file or waiting for a single-threaded tool. `trysac-jsonl-query` reads the input in chunks of whole lines, evaluates them on worker threads and writes the results in the original order. At most `threads * 4` chunks are alive at once, so memory use does not grow with the input size.

## Installation

The package is not published yet; install from the repository:

```sh
cargo install --git https://github.com/Trysac/u513-jsonl-query trysac-jsonl-query
```

## Usage

```rust
use jsonl_query::{Query, Runner};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let query = Query::parse("select(.status >= 500) | {path, status}")?;
    let input = b"{\"path\":\"/a\",\"status\":200}\n{\"path\":\"/b\",\"status\":503}\n";
    let mut out = Vec::new();
    Runner::new(query).threads(2).run(&input[..], &mut out)?;
    assert_eq!(String::from_utf8(out)?, "{\"path\":\"/b\",\"status\":503}\n");
    Ok(())
}
```

Command line:

```sh
trysac-jsonl-query 'select(.status >= 500 and .path != "/health")' access.jsonl
cat access.jsonl | trysac-jsonl-query 'group_by(.path; count)'
```

Exit codes: 0 success, 1 bad record or I/O error, 2 bad query or usage. Options: `-j, --threads N` (default: available cores), `--skip-invalid`, `--max-record-bytes N` (default 16777216).

## Public API

- `Query::parse(text) -> Result<Query, QueryError>`: compiles a query. `QueryError::Syntax { offset, message }` reports the byte offset of the problem; `QueryError::TooLong { max }` is returned above `MAX_QUERY_BYTES` (64 KiB).
- `Query::evaluate(&Value) -> Result<Vec<Value>, EvalError>` applies the filter stages to one record; `Query::is_aggregate()` reports whether a trailing aggregate is present.
- `Runner::new(query)` with `.threads(n)` (clamped to 1..=256), `.skip_invalid(bool)`, `.max_record_bytes(n)`, `.chunk_bytes(n)` and `.max_groups(n)` (default 1,000,000).
- `Runner::run(reader, writer) -> Result<Summary, RunError>`: output is byte-identical for every thread count. `Summary` holds `records`, `skipped`, `emitted` and `peak_chunks`.
- `RunError::Record { line, message }`, `RunError::RecordTooLong { line, max }`, `RunError::TooManyGroups { max }` and `RunError::Io`; each has a `code()` method.
- `cli::run(args, stdin, stdout, stderr) -> i32` implements the command line.

## Query language

| Form | Meaning |
|---|---|
| `.user.id`, `.items[0]`, `.items[-1]`, `.items[]`, `.["key"]` | paths; a missing field or index gives `null` |
| `.a?` | optional form: a type error yields no output instead of an error |
| `a \| b` | pipe: each output of `a` feeds `b` |
| `{id: .user.id, name}` | object construction; a path value is its first result (`null` if none) |
| `select(cond)` | keeps matching records; `and`, `or`, `not`, parentheses, `== != < <= > >=` |
| `count`, `sum(.ms)`, `min(.ms)`, `max(.ms)`, `group_by(.path; count)` | aggregates, last stage only; memory grows with groups, not records |

Values order as `null` < `false` < `true` < numbers < strings < arrays < objects. Output objects print their keys sorted. `group_by` prints one `{"key":..,"value":..}` line per group, sorted by key; keys that are `==`, such as `1` and `1.0`, share a group.

Numbers compare by their exact value. Integers outside the signed and unsigned 64-bit range are read as floating point.

## Limits

- Records longer than `max_record_bytes` are rejected while reading.
- Queries are limited to 64 KiB, nesting depth 32 and 256 terms (pipeline stages plus `and`, `or` and `not`).
- `group_by` holds at most `max_groups` groups.
- Error messages are at most 200 characters.

See [docs/SECURITY.md](docs/SECURITY.md) for the threat model.

## How to verify

```sh
cargo test
cargo clippy --all-targets --all-features -- -D warnings
cargo run --locked --manifest-path scripts/check/Cargo.toml
```

No external conformance suite is used; correctness is shown by the tests in `tests/`.
