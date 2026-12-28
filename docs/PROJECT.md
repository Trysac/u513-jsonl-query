# Project record

## Objective

Streams JSON Lines files through a small jq-like query language, uses several threads and keeps the input order in the output, so that a few events can be found in a large log without loading it whole.

## Scope

- In scope: the query language (paths, indexing, iteration, optional `?`, pipes, object construction, `select` with `and`, `or`, `not` and comparisons, and the aggregates `count`, `sum`, `min`, `max`, `group_by`), the order-preserving multi-threaded `Runner`, typed errors, and the `trysac-jsonl-query` command line program that reads standard input when no file is given.
- Out of scope: user-defined functions, regular expressions, editing files in place, and compatibility with the whole jq language. Dependencies beyond serde_json, memchr and proptest (dev) need an accepted ADR.

## Timeline

| Date | Event                                                 |
| ---- | ----------------------------------------------------- |
| 2026 | Repository created from the factory utility template. |

## Effort metrics

| Metric                  | Value               |
| ----------------------- | ------------------- |
| Tokens (input / output) | 243895 / 112010     |
| Hours (human)           | pending measurement |
| Cost (USD)              | 0.7107              |
