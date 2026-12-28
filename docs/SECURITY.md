# Security

## Threat model

Input files and queries are untrusted. The library never executes input and contains no `unsafe` code.

Defended:

- Oversized records: a record longer than `max_record_bytes` (16 MiB by default) is rejected while reading, without buffering the rest of the line.
- Oversized queries: text above 64 KiB is rejected; nesting depth is limited to 32 and the number of terms (pipeline stages plus `and`, `or` and `not`) to 256.
- Memory during streaming: at most `threads * 4` chunks are alive; `group_by` tables are capped by `max_groups` (one million by default).
- Error output: messages are at most 200 characters and describe the failure; evaluation errors do not echo record data.

Not defended:

- Deep JSON is limited only by serde_json's own recursion limit (128 levels); deeper records are reported as invalid records, and this limit is not configurable here.
- Aggregates over many distinct keys can use memory up to `max_groups` groups, which is a configured limit, not a hard memory cap.
- Input is read in full for a valid record; the crate does not sandbox, time-limit or memory-limit evaluation of a query; repeated object construction can multiply the size of a record.
- Output files are written as given; the program does not verify their integrity.

Report vulnerabilities as described in the root `SECURITY.md`.
