# Architecture

## Overview

`trysac-jsonl-query` has three layers:

- `lang`: parser and evaluator of the query language. A query is a list of filter stages (path, object construction, select) with an optional final aggregate. Parsing is recursive descent with a nesting depth limit (32), a term limit (256) and a 64 KiB size limit; syntax errors carry a byte offset.
- `exec`: the `Runner`. The reading thread splits the input into chunks of whole lines (about 1 MiB by default), worker threads parse and evaluate each chunk, and the calling thread writes results in chunk order.
- `cli`: argument parsing and exit codes. `src/main.rs` only collects the arguments and forwards them to `cli::run`.

## Back-pressure

A gate counts live chunks. The reader takes a permit before reading a chunk, and the writer returns it after the chunk's output has been written. With `threads * 4` permits, memory use stays bounded whatever the input size; `Summary::peak_chunks` reports the high-water mark.

## Order and determinism

Chunks carry a sequence number and the writer reorders them with a map. Chunk boundaries do not depend on the thread count. Aggregates are computed per chunk and merged in sequence order, so output is byte-identical for any thread count.

## Limits

Records above `max_record_bytes` (16 MiB by default) are rejected while reading, before the rest of the line is buffered. `group_by` holds at most `max_groups` (one million by default) groups. Error messages hold at most 200 characters.
