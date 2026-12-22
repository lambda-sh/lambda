//! Probe values shared by online producers and offline segment readers.

use serde::{
  Deserialize,
  Serialize,
};
use serde_json::{
  json,
  Value,
};

use crate::{
  DrawSupport,
  FrameId,
  MetricId,
  ScopeId,
  SessionId,
  Stream,
  ThreadId,
  Timestamp,
};

/// Data carried by a probe without owning strings or allocating storage.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Payload {
  /// An instantaneous occurrence.
  Marker,
  /// A queue submission or the surface presentation it produced.
  Queue {
    /// One-based identifier shared with asynchronous device measurements.
    submission: u64,
    /// Present only after a successful surface handoff.
    presentation: Option<u64>,
  },
  /// A numeric sample in the definition's unit.
  Counter(f64),
  /// A completed scope. The enclosing event carries its end timestamp.
  Scope {
    /// Entry order on this producer.
    id: ScopeId,
    /// Enclosing scope on the same thread.
    parent: Option<ScopeId>,
    /// Monotonic entry timestamp.
    start: Timestamp,
    /// Number of children entered, including any lost completions.
    child_count: u32,
    /// One-based component instance in the runtime stack, when applicable.
    component: Option<usize>,
  },
}

/// A fixed-size observation referencing a metric identifier or label.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Event<Metric = MetricId> {
  /// Coverage domain, also retained when a full ring rejects the event.
  pub stream: Stream,
  /// Dictionary reference for this observation.
  pub metric: Metric,
  /// Initiating frame, if any.
  pub frame: Option<FrameId>,
  /// Timestamp of emission relative to the recording origin.
  pub time: Timestamp,
  /// Probe-specific value.
  pub payload: Payload,
}

/// Outcome of a single submitted render pass.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PassResult {
  /// A verified difference on the device clock.
  Measured {
    /// Elapsed nanoseconds without an implied host start time.
    duration_ns: u64,
  },
  /// The device was created without a timestamp request.
  Disabled,
  /// The adapter cannot write timestamps.
  Unsupported,
  /// The pool had no free query pair.
  Exhausted,
  /// The period or timestamp difference was invalid.
  Invalid,
  /// The device failed to return the pair.
  Lost,
  /// The session's bounded final drain expired.
  TimedOut,
}

/// Original pass or draw identity and its terminal measurement.
///
/// Each draw occupies a separate bounded record. Keeping its own identity
/// lets partial captures retain a draw even after the parent expires.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GpuPass {
  /// Recording that submitted the work.
  pub session: SessionId,
  /// Frame that initiated the submission.
  pub frame: FrameId,
  /// One-based submission within this recording.
  pub submission: u64,
  /// One-based pass index within the submission.
  pub pass: usize,
  /// One-based nonempty draw within this pass. Absent for the pass itself.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub draw: Option<u32>,
  /// Draws beyond the submission budget, counted on the parent pass only.
  #[serde(default, skip_serializing_if = "is_zero")]
  pub exhausted_draws: u32,
  /// Owned display name resolved on the worker.
  pub label: String,
  /// Original device capability when the session requested GPU detail.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub draw_support: Option<DrawSupport>,
  /// Terminal status and duration when available.
  #[serde(flatten)]
  pub result: PassResult,
  /// Host thread for reporting losses.
  #[serde(skip_serializing)]
  pub thread: ThreadId,
  /// Host submission time for loss accounting only.
  #[serde(skip_serializing)]
  pub submitted: Timestamp,
}

/// Omit the draw overflow count when every eligible draw fit.
///
/// # Arguments
/// - `count` - Number of draws beyond the submission budget.
///
/// # Returns
/// True when the serialized field can be omitted.
fn is_zero(count: &u32) -> bool {
  return *count == 0;
}

impl GpuPass {
  /// Validate the bounded draw identity before indexing aggregates.
  ///
  /// # Returns
  /// True if the pass and optional draw indices agree with the recorded
  /// capabilities and result.
  pub(crate) fn valid_identity(&self) -> bool {
    return self.pass != 0
      && self.submission != 0
      && match self.draw {
        None => {
          self.exhausted_draws == 0
            || self.draw_support == Some(DrawSupport::Available)
        }
        Some(draw) => {
          (1..=crate::DRAW_LIMIT).contains(&draw)
            && self.draw_support == Some(DrawSupport::Available)
            && self.exhausted_draws == 0
            && !matches!(
              self.result,
              PassResult::Measured { duration_ns: 0 }
                | PassResult::Disabled
                | PassResult::Unsupported
            )
        }
      };
  }

  /// Check persisted device links and the bounded pass label.
  ///
  /// # Arguments
  /// - `session` - Identity required by the containing recording.
  ///
  /// # Returns
  /// True when both segment and short capture readers can use the result.
  pub(crate) fn valid_record(&self, session: SessionId) -> bool {
    return self.valid_identity()
      && self.session == session
      && !self.label.is_empty()
      && self.label.len() <= 256;
  }

  /// Keep host submission time distinct from the device measurement.
  ///
  /// # Returns
  /// A JSON measurement with the submission time in nanoseconds.
  pub(crate) fn trace_value(&self) -> Value {
    let mut pass = json!(self);
    pass["submitted_ns"] = json!(self.submitted);
    return pass;
  }
}

/// Keep Lambda fields outside counter arguments. Chrome interprets every
/// numeric argument of a counter as an additional series.
///
/// # Arguments
/// - `thread` - Recording thread that owns the event.
/// - `event` - Observation with timing and frame identity.
/// - `name` - Metric name resolved from the session dictionary.
///
/// # Returns
/// A Chrome trace event with separate Lambda metadata.
pub(crate) fn trace_event(thread: ThreadId, event: Event, name: &str) -> Value {
  let mut entry = json!({
    "pid": 1, "tid": thread, "name": name, "cat": event.stream,
    "lambda": {
      "frame": event.frame,
      "metric": event.metric,
      "end_ns": event.time
    },
    "ts": event.time.0 as f64 / 1000.0,
  });

  match event.payload {
    Payload::Marker | Payload::Queue { .. } => {
      if let Payload::Queue {
        submission,
        presentation,
      } = event.payload
      {
        entry["lambda"]["submission"] = json!(submission);
        if let Some(identity) = presentation {
          entry["lambda"]["presentation"] = json!(identity);
        }
      }
      entry["ph"] = json!("I");
      entry["s"] = json!("t");
    }
    Payload::Counter(value) => {
      entry["ph"] = json!("C");
      entry["args"] = json!({ "value": value });
    }
    Payload::Scope {
      start,
      id,
      parent,
      component,
      ..
    } => {
      entry["ph"] = json!("X");
      entry["ts"] = json!(start.0 as f64 / 1000.0);
      entry["dur"] = json!((event.time.0 - start.0) as f64 / 1000.0);
      entry["lambda"]["start_ns"] = json!(start);
      entry["lambda"]["scope"] = json!(id);
      entry["lambda"]["parent"] = json!(parent);
      if let Some(frame) = event.frame {
        entry["args"] = json!({ "frame": frame });
      }
      if let Some(instance) = component {
        entry["lambda"]["component"] = json!(instance);
        entry["args"]["component"] = json!(instance);
      }
    }
  }

  return entry;
}
