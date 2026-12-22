//! Engine-independent measurements shared by Lambda and its offline tools.
//!
//! Persisted identifiers belong to one session. Compare separate sessions by
//! metric definition, never by the order in which a program registered names.
//!
//! The default build only reads and analyzes measurements. The optional
//! `record` feature adds bounded thread buffers and a background consumer.
//! Enable `segments` for the bounded continuous writer. Reading segments
//! requires no recording features. The `record-all` bundle includes both.

#![allow(clippy::needless_return)]

mod attribution;
mod baseline;
pub mod event;
mod export;
mod heap;
mod model;
mod process;
#[cfg(feature = "record")]
pub mod recording;
mod recovery;
pub use recovery::RecoveredSession;
mod scopes;
mod segment;
mod session;
pub use segment::{
  Segment,
  SegmentHeader,
  SegmentRecord,
  SegmentStatistics,
};
mod stacks;
mod summary;
mod trends;
pub use attribution::{
  AllocationGroup,
  AllocationReport,
  ALLOCATION_SCOPE_LIMIT,
};
pub use baseline::{
  Baseline,
  Change,
  Comparison,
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
  DrawTotals,
  GpuTotals,
  Recent,
  RecorderBuffers,
  SessionMetadata,
  Summary,
  SummaryError,
  DRAW_LIMIT,
  SUMMARY_VERSION,
};
pub use trends::{
  FrameBucket,
  FrameHistory,
  FramePeak,
  Percentile,
};
