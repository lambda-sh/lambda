//! Runtime observations use the attached session's clock and thread.
//! Dispatch totals span the events between updates. Listener scopes are
//! optional so standard capture cost does not grow with listener count.

use lambda_platform::winit::winit_exports::StartCause;

use super::{
  pacing::Wait,
  with_state,
  Aggregation,
  EventLoopPolicy,
  FrameId,
  HashSet,
  ManualConfig,
  ManualSession,
  MetricDefinition,
  MetricId,
  MetricKind,
  Payload,
  Profiler,
  ProfilerError,
  RuntimeFrame,
  SessionId,
  State,
  Stream,
  Timestamp,
};
use crate::profiling::ScopeGuard;

/// Reserve units and aggregation rules before accepting any observations.
///
/// # Arguments
/// - `config` - Configuration receiving frame and dispatch counters.
/// - `names` - Counter names already reserved for the application.
///
/// # Returns
/// Success when all runtime counters have been registered.
///
/// # Errors
/// Reports an incompatible name or insufficient metric capacity.
pub(super) fn register(
  config: &mut ManualConfig,
  names: &HashSet<String>,
) -> Result<(), ProfilerError> {
  for (key, unit, aggregation) in [
    ("runtime.interval_ns", "ns", Aggregation::Last),
    ("runtime.wait_ns", "ns", Aggregation::Sum),
    ("runtime.deadline_wait_ns", "ns", Aggregation::Sum),
    ("runtime.cancelled_wait_ns", "ns", Aggregation::Sum),
    ("runtime.dispatch_ns", "ns", Aggregation::Sum),
    ("runtime.events", "count", Aggregation::Sum),
    ("runtime.updates", "count", Aggregation::Sum),
    ("runtime.submissions", "count", Aggregation::Sum),
    ("runtime.presentations", "count", Aggregation::Sum),
  ] {
    if names.contains(key) || config.metrics.len() == 65_536 {
      return Err(ProfilerError::Invalid(format!(
        "reserve a free counter definition for {key}"
      )));
    }
    config.metrics.push(MetricDefinition {
      id: MetricId(config.metrics.len() as u32 + 1),
      key: key.into(),
      stream: Stream::Runtime,
      kind: MetricKind::Counter,
      unit: unit.into(),
      aggregation,
    });
  }
  return Ok(());
}

/// Accumulate runtime activity until a frame or dispatch boundary.
#[derive(Default)]
pub(super) struct Activity {
  /// Total event dispatch nanoseconds awaiting publication.
  dispatch_ns: u64,
  /// Dispatched events included in the next aggregate.
  events: u64,
  /// Queue submissions during the active frame, including offscreen work.
  submissions: u64,
  /// Surface presentations during the active frame.
  presentations: u64,
  /// Monotonic presentation identifier across all frames in this session.
  presentation_id: u64,
}

impl State {
  /// Emit one link per submitted list, including offscreen work.
  pub(super) fn submitted(&mut self) {
    self.activity.submissions += 1;
    self.emit(
      Stream::Runtime,
      "runtime.submitted",
      self.now(),
      Payload::Queue {
        submission: self.submission,
        presentation: None,
      },
    );
  }

  /// Close the previous interval before switching the thread's frame.
  ///
  /// # Arguments
  /// - `policy` - Event loop policy used to classify waiting in the preceding
  ///   interval.
  pub(super) fn start_update(&mut self, policy: EventLoopPolicy) {
    let start = self
      .frame_scope
      .as_ref()
      .and_then(|_| self.stack.last())
      .map(|scope| scope.start);
    let interval = self.pacing.begin(
      FrameId(self.next_frame),
      start.map(|time| time.0),
      policy,
    );
    let Some(time) = start else { return };
    self.flush_dispatch(time);
    let Some(interval) = interval else { return };
    self.frame = Some(interval.frame);
    self.counter("runtime.interval_ns", time, interval.duration);
    if let Some(wait) = interval.wait {
      self.counter(wait.label, time, wait.duration);
    } else if !matches!(policy, EventLoopPolicy::Poll) {
      self.emit(
        Stream::Runtime,
        "runtime.wait_unknown",
        time,
        Payload::Marker,
      );
    }
    if let Some(hitch) = self
      .owner
      .automatic
      .and_then(|settings| interval.hitch(settings))
    {
      let _ = self.producer.trigger(hitch);
    }
    self.frame = None;
  }

  /// Count completed operations once, including updates without any draws.
  ///
  /// # Arguments
  /// - `time` - Session timestamp marking the end of active frame work.
  pub(super) fn finish_update(&mut self, time: Timestamp) {
    self.counter("runtime.updates", time, 1);
    self.counter("runtime.submissions", time, self.activity.submissions);
    self.counter("runtime.presentations", time, self.activity.presentations);
    self.activity.submissions = 0;
    self.activity.presentations = 0;
  }

  /// Publish one aggregate on the runtime stream.
  ///
  /// # Arguments
  /// - `name` - Registered runtime metric name.
  /// - `time` - Timestamp for the completed aggregate.
  /// - `value` - Observed count or duration in the metric's unit.
  ///
  /// # Returns
  /// Hands the observation to the current producer.
  fn counter(&mut self, name: &'static str, time: Timestamp, value: u64) {
    self.emit(Stream::Runtime, name, time, Payload::Counter(value as f64));
  }

  /// These events occurred outside an update. Keep the aggregate unframed.
  ///
  /// # Arguments
  /// - `time` - Session time assigned to the accumulated event measurements.
  pub(super) fn flush_dispatch(&mut self, time: Timestamp) {
    if self.activity.events != 0 {
      self.counter("runtime.events", time, self.activity.events);
      self.counter("runtime.dispatch_ns", time, self.activity.dispatch_ns);
      self.activity.events = 0;
      self.activity.dispatch_ns = 0;
    }
  }
}

/// Only the attached runtime can contribute startup and event measurements.
///
/// # Arguments
/// - `profiler` - Handle attached to the runtime that produced the event.
/// - `observe` - Callback to run with the matching thread state.
///
/// # Returns
/// The callback result, or `None` without a matching active registration.
fn attached<T>(
  profiler: Option<&Profiler>,
  observe: impl FnOnce(&mut State) -> T,
) -> Option<T> {
  let profiler = profiler?;
  if !profiler.runtime || !ManualSession::is_reserved() {
    return None;
  }
  return with_state(|state| {
    return std::sync::Arc::ptr_eq(&profiler.config, &state.owner.config)
      .then(|| observe(state));
  })
  .flatten();
}

impl RuntimeFrame {
  /// Cover window, device and runtime setup even on an early return.
  ///
  /// # Arguments
  /// - `profiler` - Handle attached before runtime initialization.
  ///
  /// # Returns
  /// A guard covering setup, inert when no matching measurement is active.
  pub(crate) fn startup(profiler: Option<&Profiler>) -> ScopeGuard {
    let Some(profiler) = profiler.filter(|_| ManualSession::is_reserved())
    else {
      return ScopeGuard::inactive();
    };
    return ScopeGuard::from_token(
      with_state(|state| {
        if !std::sync::Arc::ptr_eq(&profiler.config, &state.owner.config) {
          return None;
        }
        return state.open_selected(
          "runtime.startup",
          Stream::Runtime,
          None,
          profiler.runtime,
        );
      })
      .flatten(),
    );
  }

  /// Record the platform's wait duration without mixing its absolute
  /// clock origin with the session clock.
  ///
  /// # Arguments
  /// - `profiler` - Handle attached to the runtime receiving the event.
  /// - `cause` - Platform wake reason including any wait timing.
  pub(crate) fn wake(profiler: Option<&Profiler>, cause: StartCause) {
    if matches!(cause, StartCause::Poll | StartCause::Init) {
      return;
    }
    attached(profiler, |state| {
      let (start, label) = match cause {
        StartCause::ResumeTimeReached { start, .. } => {
          (start, "runtime.deadline_wait_ns")
        }
        StartCause::WaitCancelled {
          start,
          requested_resume: Some(_),
        } => (start, "runtime.cancelled_wait_ns"),
        StartCause::WaitCancelled {
          start,
          requested_resume: None,
        } => (start, "runtime.wait_ns"),
        _ => return,
      };
      state.pacing.wake(Wait {
        label,
        duration: start.elapsed().as_nanos() as u64,
      });
    });
  }

  /// Count a presentation only after handing the frame to the surface.
  pub(crate) fn presented() {
    if !ManualSession::is_reserved() {
      return;
    }
    with_state(|state| {
      if state.frame.is_some() && state.owner.runtime {
        // RenderContext presents synchronously after the successful
        // submission. Acquisition retries never reach this boundary.
        state.activity.presentations += 1;
        state.activity.presentation_id += 1;
        state.emit(
          Stream::Runtime,
          "runtime.presented",
          state.now(),
          Payload::Queue {
            submission: state.submission,
            presentation: Some(state.activity.presentation_id),
          },
        );
      }
    });
  }

  /// Accumulate dispatch cost and optionally record each delivered event.
  ///
  /// # Arguments
  /// - `profiler` - Handle attached to the runtime dispatching the event.
  /// - `event` - Translated event about to be delivered to listeners.
  ///
  /// # Returns
  /// A guard accumulating dispatch time and optionally timing this event.
  pub(crate) fn dispatch(
    profiler: Option<&Profiler>,
    event: &crate::events::Events,
  ) -> Dispatch {
    #[cfg(not(feature = "profiling-runtime-detail"))]
    let _ = event;
    #[cfg(feature = "profiling-runtime-detail")]
    let name = match event {
      crate::events::Events::Window { .. } => "runtime.event.window",
      crate::events::Events::Keyboard { .. } => "runtime.event.keyboard",
      crate::events::Events::Mouse { .. } => "runtime.event.mouse",
      crate::events::Events::Runtime { .. } => "runtime.event.runtime",
      crate::events::Events::Component { .. } => "runtime.event.component",
    };
    let timing = attached(profiler, |state| (state.session, state.now()));
    return Dispatch {
      timing,
      #[cfg(feature = "profiling-runtime-detail")]
      _event: Self::operation(profiler, name, None),
    };
  }

  /// Scope one component operation only when explicitly selected.
  ///
  /// # Arguments
  /// - `profiler` - Handle selecting detailed runtime instrumentation.
  /// - `label` - Static key for this operation.
  /// - `index` - Optional zero-based position of the receiving component.
  ///
  /// # Returns
  /// A guard for the operation, inert outside a matching detailed recording.
  #[cfg(feature = "profiling-runtime-detail")]
  pub(crate) fn operation(
    profiler: Option<&Profiler>,
    label: &'static str,
    index: Option<usize>,
  ) -> ScopeGuard {
    if !profiler.is_some_and(|handle| handle.runtime_detail) {
      return ScopeGuard::inactive();
    }
    return ScopeGuard::from_token(
      attached(profiler, |state| {
        state.open_selected(
          label,
          Stream::Runtime,
          index.map(|index| index + 1),
          true,
        )
      })
      .flatten(),
    );
  }
}

/// Charge all exits, including a listener error, to the original session.
pub(crate) struct Dispatch {
  /// Recording and entry timestamp used to measure dispatch on drop.
  timing: Option<(SessionId, Timestamp)>,
  /// Detailed event scope held across all listener callbacks.
  #[cfg(feature = "profiling-runtime-detail")]
  _event: ScopeGuard,
}

impl Drop for Dispatch {
  fn drop(&mut self) {
    if let Some((session, start)) = self.timing {
      with_state(|state| {
        if state.session == session {
          let elapsed = state.now().0.saturating_sub(start.0);
          state.activity.events += 1;
          state.activity.dispatch_ns =
            state.activity.dispatch_ns.saturating_add(elapsed);
        }
      });
    }
  }
}
