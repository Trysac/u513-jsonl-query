// The README is the crate documentation, so its usage example runs as a doc test.
#![doc = include_str!("../README.md")]
#![warn(missing_docs)]

pub mod cli;
mod exec;
mod lang;

pub use exec::{RunError, Runner, Summary};
pub use lang::{EvalError, MAX_QUERY_BYTES, Query, QueryError};
