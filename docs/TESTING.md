# Testing

## Running

```sh
cargo test                                                    # unit, integration, property and doc tests
cargo llvm-cov                                                # the same with a coverage summary
cargo run --locked --manifest-path scripts/check/Cargo.toml   # every gate, as CI runs it
```

## Test files

- `tests/api.rs`: tests of the public API from outside the crate. It covers query parsing and syntax error offsets, query size, depth and term limits, paths (indexing, negative indexes, iteration, optional `?`), `evaluate` results and errors, object construction, `select` with comparisons and the value order, the aggregates `count`, `sum`, `min`, `max` and `group_by`, invalid records with their line numbers, and `parallel_output_equals_the_single_thread_output`, which compares output for 1 and 4 threads over several chunk sizes and queries.
- `tests/cli.rs`: tests of the command line front end.
- `tests/fixtures/sample.txt`: a fixture kept in the repository.
- Doc tests: the README usage example is compiled and run as a doc test through `#![doc = include_str!("../README.md")]`.

## Policy

- Tests in `tests/` use the public API only and assert returned values and returned errors.
- Tests are deterministic: no network, no wall clock, no dependence on test order.
- Line coverage of the library is measured with `cargo llvm-cov`; the gate in `scripts/check` requires at least 80 %.

## Layout

Integration tests live in `tests/`. Fixtures go in `tests/fixtures/`.
