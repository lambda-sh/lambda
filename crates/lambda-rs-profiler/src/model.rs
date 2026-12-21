//! Typed identities prevent accidental joins across unrelated measurements.

use serde::{
  Deserialize,
  Serialize,
};

/// Keep identifiers transparent in JSON and distinct in Rust.
macro_rules! identifier {
  ($name:ident, $storage:ty, $description:literal) => {
    #[doc = $description]
    #[derive(
      Clone,
      Copy,
      Debug,
      Deserialize,
      Eq,
      Hash,
      Ord,
      PartialEq,
      PartialOrd,
      Serialize,
    )]
    #[serde(transparent)]
    pub struct $name(pub $storage);
  };
}

identifier!(SessionId, u64, "Identifies a recording across restarts.");
identifier!(FrameId, u64, "Identifies one logical update in a session.");
identifier!(
  ThreadId,
  u32,
  "Identifies a registered producer in a session."
);
identifier!(
  MetricId,
  u32,
  "Indexes a definition in the session dictionary."
);
identifier!(ScopeId, u64, "Identifies a scope in thread entry order.");
identifier!(
  Timestamp,
  u64,
  "Nanoseconds since the monotonic session origin."
);

/// A selectable source of events with independent coverage.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stream {
  /// User-defined measurements.
  Application,
  /// Event dispatch and component phases.
  Runtime,
  /// Host-side rendering work.
  Render,
  /// Device execution.
  Gpu,
  /// Physics steps and queries.
  Physics,
  /// Audio decoding and playback.
  Audio,
  /// Process memory and logical resources.
  Resources,
  /// Heap activity.
  Allocations,
  /// Allocation volume by scope.
  AllocationScopes,
  /// Allocation call sites.
  AllocationStacks,
}

/// The representation of an observation.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricKind {
  /// A timed operation with nested work.
  Scope,
  /// A numeric observation with an explicit unit.
  Counter,
  /// An instant with no duration.
  Marker,
}

/// How repeated observations combine in a summary.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Aggregation {
  /// Accumulate values.
  Sum,
  /// Count occurrences.
  Count,
  /// Retain the last observed value.
  Last,
  /// Preserve the largest observation.
  Maximum,
}

/// The separator belongs to the engine's key, outside the pass label.
pub(crate) const RENDER_PASS_PREFIX: &str = "render.pass/";

/// A stable metric definition paired with its recording-local identifier.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct MetricDefinition {
  /// The event's compact dictionary reference.
  pub id: MetricId,
  /// Stable name, such as `physics.step`.
  pub key: String,
  /// Source that controls this metric.
  pub stream: Stream,
  /// Interpretation of the payload.
  pub kind: MetricKind,
  /// Nanoseconds (`ns`) for scopes, or a named application unit.
  pub unit: String,
  /// Rule for combining repeated values.
  pub aggregation: Aggregation,
}

/// Describes the availability of a stream during a half-open interval.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverageStatus {
  /// All requested observations are present.
  Complete,
  /// The application did not request this stream.
  Disabled,
  /// The platform lacks a required capability.
  Unsupported,
  /// Results are still in flight.
  Pending,
  /// An explicit policy selected a subset of observations.
  Sampled,
  /// The rolling window no longer retains older detail.
  Expired,
  /// Expected observations were lost.
  Lost,
}

/// Availability of measurements in a portion of a session.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Coverage {
  /// Stream being described.
  pub stream: Stream,
  /// Inclusive start.
  pub start_ns: Timestamp,
  /// Exclusive end.
  pub end_ns: Timestamp,
  /// Reason the range is complete or incomplete.
  pub status: CoverageStatus,
}

/// Cause of a rejected probe when the recorder can distinguish it.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GapReason {
  /// The calling thread has no registered producer.
  UnregisteredThread,
  /// No additional metric names fit in the dictionary.
  RegistryFull,
  /// The name conflicts with another stream or kind.
  ConflictingDefinition,
  /// The name or numeric sample is invalid.
  InvalidProbe,
}

/// Rejections from one producer and stream since the last loss report.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Gap {
  /// Older recordings and general transport losses have no specific reason.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub reason: Option<GapReason>,
  /// Producer that ran out of capacity.
  pub thread: ThreadId,
  /// Affected coverage domain.
  pub stream: Stream,
  /// Timestamp of the first rejected event.
  pub first: Timestamp,
  /// Timestamp of the last rejected event, inclusive.
  pub last: Timestamp,
  /// Number of rejected events in this report.
  pub count: u64,
}
