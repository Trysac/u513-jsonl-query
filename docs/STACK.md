# Stack

## Used

| Tool | Why |
|---|---|
| Rust stable, edition 2024 | `rust-version` 1.88; one toolchain covers build, test, docs and format. |
| Cargo + Cargo.lock | Built-in dependency management with crates.io checksums; gates build with `--locked`. |
| serde_json (>=1,<2) | Parses records and serializes results. |
| memchr (>=2.7,<3) | Finds line breaks in the input buffers. |
| proptest (>=1,<2, dev only) | Property-based tests. |
| rustfmt + clippy | The canonical formatter and linter (`all` and `pedantic`, `-D warnings`). |
| cargo test | Integration, unit and doc tests. |
| cargo-llvm-cov | Line coverage from rustc's own instrumentation. |
| cargo-audit | RustSec advisories for every crate in `Cargo.lock`. |
| Semgrep CE + OSV-Scanner | Static rules and advisories over `Cargo.lock`. |
| gitleaks | Secret scanning locally and in CI. |
| GitHub Actions + Dependabot | CI wrapper over the local gates; dependency updates. |

## Discarded

| Tool | Why not |
|---|---|
| cargo-tarpaulin | Its default engine needs ptrace (a seccomp change in Docker); llvm-cov does not. |
| cargo-deny | cargo-audit covers advisories; licenses and bans can be added via ADR. |
| cargo-fuzz | Needs nightly Rust; a fuzz target can be added via ADR when a parser warrants it. |
| Makefile / shell scripts for gates | Not portable to Windows; the gates are a Rust program in `scripts/check`. |
