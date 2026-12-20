//! Engine-independent measurements shared by Lambda and its offline tools.
//!
//! Persisted identifiers belong to one session. Compare separate sessions by
//! metric definition, never by the order in which a program registered names.
//!
//! The default build only reads and analyzes measurements. The optional
//! `record` feature adds bounded thread buffers and a background consumer.
//! The `record-all` bundle enables all recorder features.

#![allow(clippy::needless_return)]

mod attribution;
mod heap;
mod model;
mod process;
#[cfg(feature = "record")]
pub mod recording;
mod scopes;
mod session;
mod stacks;
mod summary;
mod trends;
pub use attribution::{
  AllocationGroup,
  AllocationReport,
  ALLOCATION_SCOPE_LIMIT,
};
pub use heap::{
  HeapReport,
  HeapTotals,
};
pub use model::*;
pub use process::{
  ProcessMemory,
  ProcessReading,
};
pub use scopes::{
  summarize_scopes,
  ScopeSpan,
  ScopeTotals,
};
pub use session::{
  CaptureEntry,
  FrameDetail,
  ReadError,
  SessionIndex,
  SessionReader,
};
pub use stacks::{
  StackFrame,
  StackPolicy,
  StackReport,
  StackSample,
  StackStatus,
  STACK_CAPACITY,
};
pub use summary::{
  CounterValue,
  DrawSupport,
  GpuTotals,
  Recent,
  SessionMetadata,
  Summary,
  SummaryError,
  SUMMARY_VERSION,
};
pub use trends::{
  FrameBucket,
  FrameHistory,
  FramePeak,
  Percentile,
};
