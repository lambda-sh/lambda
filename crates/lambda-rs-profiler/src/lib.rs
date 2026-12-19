//! Engine-independent measurements shared by Lambda and its offline tools.
//!
//! Persisted identifiers belong to one session. Compare separate sessions by
//! metric definition, never by the order in which a program registered names.

#![allow(clippy::needless_return)]

mod model;
mod scopes;
mod summary;

pub use model::*;
pub use scopes::{
  summarize_scopes,
  ScopeSpan,
  ScopeTotals,
};
pub use summary::{
  Summary,
  SummaryError,
  SUMMARY_VERSION,
};
