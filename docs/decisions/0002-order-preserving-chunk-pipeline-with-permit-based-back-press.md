# Order-preserving chunk pipeline with permit-based back-pressure

Status: accepted (generated, pending human review)

## Context

Querying very large JSON Lines files needs several cores, the output must keep the input order, and memory must not grow with the input size.

## Decision

The reader thread cuts the stream into chunks of whole lines and tags them with a sequence number. Worker threads evaluate chunks independently. The calling thread reorders results by sequence number and writes them. A gate of threads*4 permits is taken before a chunk is read and returned after it is written, which bounds live chunks. Aggregates are computed per chunk and merged in sequence order. Chunk boundaries do not depend on the thread count.

## Consequences

Output is byte-identical for any thread count, including floating-point sums. Memory is bounded by threads*4 chunks plus the group tables. A slow chunk can delay output but never reorders it. Reading and writing each use one thread, and the reader must be Send.
