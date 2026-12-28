//! Parallel, order-preserving execution of a query over a JSON Lines stream.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;

use memchr::memchr;
use serde_json::Value;

use crate::lang::{AggError, AggState, Query};

const DEFAULT_MAX_RECORD_BYTES: usize = 16 * 1024 * 1024;
const DEFAULT_CHUNK_BYTES: usize = 1024 * 1024;
const DEFAULT_MAX_GROUPS: usize = 1_000_000;
const MAX_THREADS: usize = 256;
const MAX_MESSAGE_CHARS: usize = 200;

/// Why a run stopped.
#[derive(Debug)]
pub enum RunError {
    /// A record is not valid JSON or does not fit the query.
    Record {
        /// One-based line number of the record.
        line: u64,
        /// Short description, at most 200 characters.
        message: String,
    },
    /// A record is longer than the configured maximum.
    RecordTooLong {
        /// One-based line number of the record.
        line: u64,
        /// The limit that was exceeded, in bytes.
        max: usize,
    },
    /// An aggregate saw more distinct groups than allowed.
    TooManyGroups {
        /// The limit that was exceeded.
        max: usize,
    },
    /// Reading the input or writing the output failed.
    Io(io::Error),
}

impl RunError {
    /// Stable machine-readable code of the error.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Record { .. } => "record_invalid",
            Self::RecordTooLong { .. } => "record_too_long",
            Self::TooManyGroups { .. } => "too_many_groups",
            Self::Io(_) => "io",
        }
    }
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Record { line, message } => write!(f, "invalid record at line {line}: {message}"),
            Self::RecordTooLong { line, max } => {
                write!(f, "record at line {line} is longer than {max} bytes")
            }
            Self::TooManyGroups { max } => write!(f, "more than {max} groups"),
            Self::Io(e) => write!(f, "I/O error: {}", e.kind()),
        }
    }
}

impl std::error::Error for RunError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for RunError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Counters of a finished run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Summary {
    /// Records that parsed and evaluated.
    pub records: u64,
    /// Invalid records skipped because of `skip_invalid(true)`.
    pub skipped: u64,
    /// Output lines written.
    pub emitted: u64,
    /// Most chunks alive at the same time; never above `threads * 4`.
    pub peak_chunks: usize,
}

/// Runs a [`Query`] over a stream with several threads, keeping the input order.
#[derive(Debug, Clone)]
pub struct Runner {
    query: Query,
    threads: usize,
    skip_invalid: bool,
    max_record_bytes: usize,
    chunk_bytes: usize,
    max_groups: usize,
}

struct Job {
    start_line: u64,
    data: Vec<u8>,
    error: Option<RunError>,
}

struct ChunkOut {
    out: Vec<u8>,
    state: Option<AggState>,
    records: u64,
    skipped: u64,
    emitted: u64,
    error: Option<RunError>,
}

enum RecErr {
    Bad(String),
    Groups,
}

struct GateState {
    live: usize,
    peak: usize,
    stopped: bool,
}

struct Gate {
    state: Mutex<GateState>,
    cv: Condvar,
    limit: usize,
}

impl Gate {
    fn new(limit: usize) -> Self {
        Self {
            state: Mutex::new(GateState {
                live: 0,
                peak: 0,
                stopped: false,
            }),
            cv: Condvar::new(),
            limit,
        }
    }

    fn lock(&self) -> MutexGuard<'_, GateState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn acquire(&self) -> bool {
        let mut g = self.lock();
        while g.live >= self.limit && !g.stopped {
            g = self.cv.wait(g).unwrap_or_else(PoisonError::into_inner);
        }
        if g.stopped {
            return false;
        }
        g.live += 1;
        g.peak = g.peak.max(g.live);
        true
    }

    fn release(&self) {
        let mut g = self.lock();
        g.live = g.live.saturating_sub(1);
        drop(g);
        self.cv.notify_one();
    }

    fn halt(&self) {
        self.lock().stopped = true;
        self.cv.notify_all();
    }

    fn peak(&self) -> usize {
        self.lock().peak
    }
}

fn clip(s: &str) -> String {
    s.chars().take(MAX_MESSAGE_CHARS).collect()
}

fn write_value<W: Write>(w: &mut W, v: &Value) -> Result<(), RunError> {
    serde_json::to_writer(&mut *w, v).map_err(io::Error::from)?;
    w.write_all(b"\n")?;
    Ok(())
}

fn read_line<B: BufRead>(
    rd: &mut B,
    buf: &mut Vec<u8>,
    max: usize,
    line: u64,
) -> Result<bool, RunError> {
    let base = buf.len();
    let mut len = 0usize;
    loop {
        let avail = match rd.fill_buf() {
            Ok(a) => a,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                buf.truncate(base);
                return Err(e.into());
            }
        };
        if avail.is_empty() {
            if len == 0 {
                return Ok(false);
            }
            buf.push(b'\n');
            return Ok(true);
        }
        let (take, found) = match memchr(b'\n', avail) {
            Some(i) => (i, true),
            None => (avail.len(), false),
        };
        if len + take > max {
            buf.truncate(base);
            return Err(RunError::RecordTooLong { line, max });
        }
        buf.extend_from_slice(&avail[..take]);
        rd.consume(take + usize::from(found));
        len += take;
        if found {
            buf.push(b'\n');
            return Ok(true);
        }
    }
}

impl Runner {
    /// Creates a runner with one thread, 16 MiB records and a million groups at most.
    #[must_use]
    pub fn new(query: Query) -> Self {
        Self {
            query,
            threads: 1,
            skip_invalid: false,
            max_record_bytes: DEFAULT_MAX_RECORD_BYTES,
            chunk_bytes: DEFAULT_CHUNK_BYTES,
            max_groups: DEFAULT_MAX_GROUPS,
        }
    }

    /// Sets the number of worker threads (clamped to 1..=256).
    #[must_use]
    pub fn threads(mut self, n: usize) -> Self {
        self.threads = n.clamp(1, MAX_THREADS);
        self
    }

    /// Counts invalid records in [`Summary::skipped`] instead of stopping.
    #[must_use]
    pub fn skip_invalid(mut self, yes: bool) -> Self {
        self.skip_invalid = yes;
        self
    }

    /// Sets the longest accepted record in bytes (default 16 MiB).
    #[must_use]
    pub fn max_record_bytes(mut self, n: usize) -> Self {
        self.max_record_bytes = n;
        self
    }

    /// Sets the target chunk size in bytes (default 1 MiB, at least 1).
    #[must_use]
    pub fn chunk_bytes(mut self, n: usize) -> Self {
        self.chunk_bytes = n.max(1);
        self
    }

    /// Sets the most distinct groups `group_by` may hold (default one million).
    #[must_use]
    pub fn max_groups(mut self, n: usize) -> Self {
        self.max_groups = n;
        self
    }

    /// Streams `reader` through the query and writes the results to `writer` in input order.
    ///
    /// The output is byte-identical for every thread count. At most `threads * 4` chunks are
    /// alive at once, and an aggregate keeps memory proportional to its groups.
    ///
    /// # Errors
    ///
    /// Returns [`RunError`] for the first invalid record (unless `skip_invalid(true)`), a record
    /// above the size limit, too many groups, or an I/O failure.
    pub fn run<R: Read + Send, W: Write>(&self, reader: R, writer: W) -> Result<Summary, RunError> {
        let mut writer = writer;
        let gate = Gate::new(self.threads * 4);
        let (job_tx, job_rx) = mpsc::channel::<(u64, Job)>();
        let (res_tx, res_rx) = mpsc::channel::<(u64, ChunkOut)>();
        let job_rx = Mutex::new(job_rx);
        let result = thread::scope(|s| {
            let (gate_ref, rx_ref) = (&gate, &job_rx);
            for _ in 0..self.threads {
                let tx = res_tx.clone();
                s.spawn(move || self.worker(rx_ref, &tx));
            }
            drop(res_tx);
            s.spawn(move || self.read_loop(reader, gate_ref, &job_tx));
            let outcome = self.drain(res_rx, gate_ref, &mut writer);
            gate_ref.halt();
            outcome
        });
        result.map(|mut summary| {
            summary.peak_chunks = gate.peak();
            summary
        })
    }

    fn read_loop<R: Read>(&self, reader: R, gate: &Gate, tx: &Sender<(u64, Job)>) {
        let mut rd = BufReader::with_capacity(64 * 1024, reader);
        let mut seq = 0u64;
        let mut line = 1u64;
        loop {
            if !gate.acquire() {
                return;
            }
            let start_line = line;
            let mut data = Vec::new();
            let mut error = None;
            let mut done = false;
            while data.len() < self.chunk_bytes {
                match read_line(&mut rd, &mut data, self.max_record_bytes, line) {
                    Ok(true) => line += 1,
                    Ok(false) => {
                        done = true;
                        break;
                    }
                    Err(e) => {
                        error = Some(e);
                        done = true;
                        break;
                    }
                }
            }
            if data.is_empty() && error.is_none() {
                gate.release();
                return;
            }
            let job = Job {
                start_line,
                data,
                error,
            };
            if tx.send((seq, job)).is_err() || done {
                return;
            }
            seq += 1;
        }
    }

    fn worker(&self, rx: &Mutex<Receiver<(u64, Job)>>, tx: &Sender<(u64, ChunkOut)>) {
        loop {
            let msg = rx.lock().unwrap_or_else(PoisonError::into_inner).recv();
            let Ok((seq, job)) = msg else {
                return;
            };
            let out = self.process(job);
            if tx.send((seq, out)).is_err() {
                return;
            }
        }
    }

    fn process(&self, job: Job) -> ChunkOut {
        let mut out = ChunkOut {
            out: Vec::new(),
            state: self.query.new_state(),
            records: 0,
            skipped: 0,
            emitted: 0,
            error: None,
        };
        let data = &job.data;
        let mut pos = 0usize;
        let mut line = job.start_line;
        while pos < data.len() {
            let end = memchr(b'\n', &data[pos..]).map_or(data.len(), |i| pos + i);
            let raw = &data[pos..end];
            pos = end + 1;
            let this = line;
            line += 1;
            let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
            if raw.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            match self.record(raw, &mut out) {
                Ok(()) => out.records += 1,
                Err(RecErr::Groups) => {
                    out.error = Some(RunError::TooManyGroups {
                        max: self.max_groups,
                    });
                    return out;
                }
                Err(RecErr::Bad(message)) => {
                    if self.skip_invalid {
                        out.skipped += 1;
                    } else {
                        out.error = Some(RunError::Record {
                            line: this,
                            message,
                        });
                        return out;
                    }
                }
            }
        }
        out.error = job.error;
        out
    }

    fn record(&self, raw: &[u8], out: &mut ChunkOut) -> Result<(), RecErr> {
        let value: Value =
            serde_json::from_slice(raw).map_err(|e| RecErr::Bad(clip(&e.to_string())))?;
        let results = self
            .query
            .evaluate_owned(value)
            .map_err(|e| RecErr::Bad(clip(e.message())))?;
        if let Some(state) = out.state.as_mut() {
            for v in &results {
                self.query
                    .feed(state, v, self.max_groups)
                    .map_err(|e| match e {
                        AggError::Eval(x) => RecErr::Bad(clip(x.message())),
                        AggError::Groups => RecErr::Groups,
                    })?;
            }
        } else {
            for v in &results {
                if serde_json::to_writer(&mut out.out, v).is_ok() {
                    out.out.push(b'\n');
                    out.emitted += 1;
                }
            }
        }
        Ok(())
    }

    fn drain<W: Write>(
        &self,
        rx: Receiver<(u64, ChunkOut)>,
        gate: &Gate,
        w: &mut W,
    ) -> Result<Summary, RunError> {
        let mut pending = BTreeMap::new();
        let mut next = 0u64;
        let mut summary = Summary::default();
        let mut total: Option<AggState> = None;
        for (seq, chunk) in rx {
            pending.insert(seq, chunk);
            while let Some(c) = pending.remove(&next) {
                next += 1;
                gate.release();
                self.absorb(c, w, &mut summary, &mut total)?;
            }
        }
        if let Some(state) = total.or_else(|| self.query.new_state()) {
            for v in state.finish() {
                write_value(w, &v)?;
                summary.emitted += 1;
            }
        }
        w.flush()?;
        Ok(summary)
    }

    fn absorb<W: Write>(
        &self,
        c: ChunkOut,
        w: &mut W,
        summary: &mut Summary,
        total: &mut Option<AggState>,
    ) -> Result<(), RunError> {
        w.write_all(&c.out)?;
        summary.records += c.records;
        summary.skipped += c.skipped;
        summary.emitted += c.emitted;
        if let Some(e) = c.error {
            return Err(e);
        }
        if let Some(state) = c.state {
            match total.as_mut() {
                Some(t) => {
                    t.merge(state, self.max_groups)
                        .map_err(|_| RunError::TooManyGroups {
                            max: self.max_groups,
                        })?;
                }
                None => *total = Some(state),
            }
        }
        Ok(())
    }
}
