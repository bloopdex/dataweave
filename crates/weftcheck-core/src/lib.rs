//! Weftcheck core: the canonical model, the mapping language, the compiler, and the executor and verifier
//! written against adapter traits. No I/O happens here except through those traits.

pub mod adapter;
pub mod compat;
pub mod engines;
pub mod error;
pub mod events;
pub mod expr;
pub mod json;
pub mod model;
pub mod plan;
pub mod run;
pub mod verify;

pub use error::{Diagnostic, Error, ErrorKind, Result, Severity};

/// The tool version, single-sourced from the workspace manifest.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub mod spec;
