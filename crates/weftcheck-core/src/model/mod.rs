//! The canonical model shared by every component (ADR-003).

pub mod calendar;
pub mod schema;
pub mod value;

pub use schema::{CanonicalType, Column, Dataset, Engine, ForeignKey, Identity, Table};
pub use value::{Bounded, Dec, Value};
