//! CPU rendering observations. Keep counts on the encoder until its
//! command list either reaches the queue or is abandoned.

use std::ops::Range;

use lambda_platform::wgpu::gpu::Gpu;
#[cfg(feature = "profiling-render-errors")]
use lambda_platform::wgpu::render_errors::{
  RenderChecks,
  Report,
};

use super::{
  with_state,
  Aggregation,
  FrameId,
  ManualSession,
  Payload,
  SessionId,
  State,
  Stream,
};
use crate::{
  profiling::ScopeGuard,
  render::RenderError,
};

/// The runtime and renderer tests share one process-wide recording slot.
#[cfg(test)]
pub(crate) static TEST_SESSION: std::sync::Mutex<()> =
  std::sync::Mutex::new(());

/// Built-in counter keys, units and aggregation rules in registration order.
pub(super) const COUNTERS: &[(&str, &str, Aggregation)] = &[
  ("render.acquire_attempts", "count", Aggregation::Sum),
  ("render.acquire_retries", "count", Aggregation::Sum),
  ("render.attempts", "count", Aggregation::Sum),
  ("render.skipped", "count", Aggregation::Sum),
  ("render.rejected", "count", Aggregation::Sum),
  ("render.encoded_draws", "count", Aggregation::Sum),
  ("render.encoded_instances", "count", Aggregation::Sum),
  ("render.draws", "count", Aggregation::Sum),
  ("render.instances", "count", Aggregation::Sum),
  ("render.failed_lists", "count", Aggregation::Sum),
  #[cfg(feature = "text-rendering")]
  ("render.text.layouts", "count", Aggregation::Sum),
  #[cfg(feature = "text-rendering")]
  ("render.text.misses", "count", Aggregation::Sum),
  #[cfg(feature = "text-rendering")]
  ("render.text.rasterizations", "count", Aggregation::Sum),
  #[cfg(feature = "text-rendering")]
  ("render.text.fields", "count", Aggregation::Sum),
  #[cfg(feature = "text-rendering")]
  ("render.text.evictions", "count", Aggregation::Sum),
  #[cfg(feature = "text-rendering")]
  ("render.text.glyph_bytes", "bytes", Aggregation::Sum),
  #[cfg(feature = "text-rendering")]
  ("render.text.instance_bytes", "bytes", Aggregation::Sum),
  #[cfg(feature = "text-rendering")]
  ("render.text.atlas_bytes", "bytes", Aggregation::Maximum),
  #[cfg(feature = "text-rendering")]
  ("render.text.scratch_bytes", "bytes", Aggregation::Maximum),
  #[cfg(feature = "profiling-render-errors")]
  ("render.backend_checks", "count", Aggregation::Sum),
  #[cfg(feature = "profiling-render-errors")]
  ("render.backend_errors", "count", Aggregation::Sum),
];

/// Only a selected stream may read the clock or open backend scopes.
///
/// # Arguments
/// - `observe` - Operation to run with the active render state.
///
/// # Returns
/// The operation result, or `None` if render profiling or thread state is
/// unavailable.
fn active<T>(observe: impl FnOnce(&mut State) -> T) -> Option<T> {
  if !ManualSession::is_reserved() {
    return None;
  }
  return with_state(|state| {
    return state
      .owner
      .selection
      .enabled(Stream::Render)
      .then(|| observe(state));
  })
  .flatten();
}

/// Open a CPU phase independently of device timestamp support.
///
/// # Arguments
/// - `name` - Static name of the host rendering phase.
///
/// # Returns
/// A timing guard, inert when the rendering stream is disabled.
pub(crate) fn phase(name: &'static str) -> ScopeGuard {
  if !ManualSession::is_reserved() {
    return ScopeGuard::inactive();
  }
  return ScopeGuard::from_token(
    with_state(|state| {
      let component = state.stack.last().and_then(|scope| scope.component);
      #[cfg(feature = "profiling-render-detail")]
      let component = state.render_component.or(component);
      state.open_selected(
        name,
        Stream::Render,
        component,
        state.owner.selection.enabled(Stream::Render),
      )
    })
    .flatten(),
  );
}

/// Preserve component identity through command submission even when the
/// runtime timing stream is disabled or its preparation scope has ended.
#[cfg(feature = "profiling-render-detail")]
pub(crate) struct Component {
  /// Session whose component binding is restored on drop.
  session: SessionId,
  /// Enclosing component index, absent outside component callbacks.
  previous: Option<usize>,
}

#[cfg(feature = "profiling-render-detail")]
impl Drop for Component {
  fn drop(&mut self) {
    with_state(|state| {
      if state.session == self.session {
        state.render_component = self.previous;
      }
    });
  }
}

/// Bind the callback to its one-based runtime instance until the guard drops.
///
/// # Arguments
/// - `profiler` - Profiler attached to the application runtime.
/// - `index` - Zero-based index in the runtime component stack.
///
/// # Returns
/// A component binding guard, or `None` if render detail is disabled or the
/// active session does not match.
///
/// # Panics
/// In checked builds if a component index of ~usize::MAX~ is converted to a
/// one-based identifier.
#[cfg(feature = "profiling-render-detail")]
pub(crate) fn component(
  profiler: Option<&super::Profiler>,
  index: usize,
) -> Option<Component> {
  let profiler = profiler?;
  if !profiler.selection.detailed(Stream::Render) {
    return None;
  }
  return active(|state| {
    if !std::sync::Arc::ptr_eq(&state.owner.config, &profiler.config) {
      return None;
    }
    return Some(Component {
      session: state.session,
      previous: state.render_component.replace(index + 1),
    });
  })
  .flatten();
}

/// Open a command or upload only when explicitly selected. Each scope id
/// is also its position in producer entry order, even for equal timestamps.
///
/// # Arguments
/// - `name` - Static key of the encoding or upload operation.
///
/// # Returns
/// A scope guard that stays inactive without rendering detail.
#[cfg(feature = "profiling-render-detail")]
pub(crate) fn operation(name: &'static str) -> ScopeGuard {
  return detail(name, None);
}

/// Group command timings under a unique pass scope. Named passes retain
/// the label through the worker's dictionary lookup.
///
/// # Arguments
/// - `pass` - Render pass providing the optional shared label.
///
/// # Returns
/// A guard grouping command measurements for the pass when detail is active.
#[cfg(feature = "profiling-render-detail")]
pub(crate) fn pass(
  pass: &crate::render::render_pass::RenderPass,
) -> ScopeGuard {
  return detail("render.pass", Some(pass));
}

/// Open a detailed CPU render scope and retain its pass label when available.
///
/// # Arguments
/// - `name` - Static key of the render operation.
/// - `pass` - Pass providing the optional shared label.
///
/// # Returns
/// A scope guard that stays inert when detail is disabled.
#[cfg(feature = "profiling-render-detail")]
fn detail(
  name: &'static str,
  pass: Option<&crate::render::render_pass::RenderPass>,
) -> ScopeGuard {
  return ScopeGuard::from_token(
    active(|state| {
      if !state.owner.selection.detailed(Stream::Render) {
        return None;
      }
      let token = state.open_selected(
        name,
        Stream::Render,
        state.render_component,
        true,
      )?;
      if let (Some(pass), Some(scope)) = (pass, state.stack.last_mut()) {
        scope.pass_label = pass.profiling_label();
      }
      return Some(token);
    })
    .flatten(),
  );
}

/// Count actual calls, including a second attempt after surface recovery.
///
/// # Arguments
/// - `retry` - Whether this call retries a failed acquisition.
pub(crate) fn acquisition(retry: bool) {
  active(|state| {
    let time = state.now();
    state.emit(
      Stream::Render,
      "render.acquire_attempts",
      time,
      Payload::Counter(1.0),
    );
    if retry {
      state.emit(
        Stream::Render,
        "render.acquire_retries",
        time,
        Payload::Counter(1.0),
      );
    }
  });
}

/// Counts a completed layout where it was built, including before a frame.
#[cfg(feature = "text-rendering")]
pub(crate) fn text_layout() {
  active(|state| {
    state.emit(
      Stream::Render,
      "render.text.layouts",
      state.now(),
      Payload::Counter(1.0),
    );
  });
}

/// Work already performed for a list, independent of queue acceptance.
#[cfg(feature = "text-rendering")]
#[derive(Default)]
pub(crate) struct TextWork {
  /// Unique nonresident image keys after clipping and deduplication.
  pub(crate) misses: usize,
  /// Masks generated, including the sources of distance fields.
  pub(crate) rasterizations: usize,
  /// Distance conversions completed from a generated mask.
  pub(crate) fields: usize,
  /// Previously resident entries actually removed on commit or recovery.
  pub(crate) evictions: usize,
  /// Single-channel image bytes queued including all four gutters.
  pub(crate) glyph_bytes: usize,
  /// Bytes of visible instances initialized or updated by this list.
  pub(crate) instance_bytes: usize,
  /// Current allocated page bytes across both techniques.
  pub(crate) atlas_bytes: usize,
  /// Reserved text planning and upload payload, excluding allocator metadata.
  pub(crate) scratch_bytes: usize,
}

#[cfg(feature = "text-rendering")]
impl TextWork {
  /// Reports one observation per counter without emitting per-glyph events.
  pub(crate) fn record(self) {
    active(|state| {
      let time = state.now();
      for (name, value) in [
        ("render.text.misses", self.misses),
        ("render.text.rasterizations", self.rasterizations),
        ("render.text.fields", self.fields),
        ("render.text.evictions", self.evictions),
        ("render.text.glyph_bytes", self.glyph_bytes),
        ("render.text.instance_bytes", self.instance_bytes),
        ("render.text.atlas_bytes", self.atlas_bytes),
        ("render.text.scratch_bytes", self.scratch_bytes),
      ] {
        state.emit(Stream::Render, name, time, Payload::Counter(value as f64));
      }
    });
  }
}

/// Every attempted draw starts as rejected. The successful path classifies
/// it as either an empty range or an encoded draw after all engine checks.
#[derive(Default)]
pub(crate) struct Counts {
  /// Draw commands encountered before validation and range checks.
  attempts: u64,
  /// Valid commands skipped because an element or instance range was empty.
  skipped: u64,
  /// Nonempty draws accepted by the encoder.
  encoded: u64,
  /// Sum of instance range lengths for accepted draws.
  instances: u64,
}

impl Counts {
  /// Count a draw before validation can reject or skip it.
  ///
  /// # Returns
  /// Leaves the draw classified as rejected until it is accepted.
  pub(crate) fn attempt(&mut self) {
    self.attempts += 1;
  }

  /// Account only for nonempty ranges even when release builds elide
  /// the validation checks that normally skip empty draws.
  ///
  /// # Arguments
  /// - `elements` - Vertex or index range accepted for encoding.
  /// - `instances` - Instance range associated with the draw.
  pub(crate) fn accepted(
    &mut self,
    elements: &Range<u32>,
    instances: &Range<u32>,
  ) {
    if elements.start > elements.end || instances.start > instances.end {
      return;
    }
    if elements.is_empty() || instances.is_empty() {
      self.skipped += 1;
      return;
    }
    self.encoded += 1;
    self.instances += u64::from(instances.end - instances.start);
  }

  /// Failed lists retain evidence of what was attempted and encoded.
  ///
  /// # Arguments
  /// - `submitted` - Whether the command list reached the submission queue.
  ///
  /// # Returns
  /// Eight named counts separating attempted, encoded, rejected and submitted
  /// work.
  fn totals(&self, submitted: bool) -> [(&'static str, u64); 8] {
    return [
      ("render.attempts", self.attempts),
      ("render.skipped", self.skipped),
      (
        "render.rejected",
        self.attempts - self.skipped - self.encoded,
      ),
      ("render.encoded_draws", self.encoded),
      ("render.encoded_instances", self.instances),
      ("render.draws", if submitted { self.encoded } else { 0 }),
      (
        "render.instances",
        if submitted { self.instances } else { 0 },
      ),
      ("render.failed_lists", u64::from(!submitted)),
    ];
  }
}

/// Identifies work even when a pass returns early or submission unwinds.
pub(crate) struct Batch {
  /// Recording that owns this command list's observations.
  session: SessionId,
  /// Initiating update when the list was created inside a frame.
  frame: Option<FrameId>,
  /// Draw attempts and outcomes accumulated during encoding.
  pub(crate) counts: Counts,
  /// Whether the completed command list reached the queue.
  pub(crate) submitted: bool,
}

impl Batch {
  /// Capture one session identity for both successful and abandoned lists.
  ///
  /// # Returns
  /// A new batch bound to the current session and frame, or `None` when
  /// rendering measurements are inactive.
  pub(crate) fn begin() -> Option<Self> {
    return active(|state| Self {
      session: state.session,
      frame: state.frame,
      counts: Counts::default(),
      submitted: false,
    });
  }
}

impl Drop for Batch {
  fn drop(&mut self) {
    with_state(|state| {
      if state.session != self.session || state.frame != self.frame {
        return;
      }
      let time = state.now();
      for (name, value) in self.counts.totals(self.submitted) {
        state.emit(Stream::Render, name, time, Payload::Counter(value as f64));
      }
      if self.submitted {
        state.emit(Stream::Render, "render.cpu_handoff", time, Payload::Marker);
      }
    });
  }
}

/// One optional diagnostic check for either encoding or submission.
pub(crate) struct CheckedPhase {
  /// CPU timing guard kept alive for the duration of this phase.
  timing: ScopeGuard,
  /// Optional backend error scopes covering the same operations.
  #[cfg(feature = "profiling-render-errors")]
  checks: Option<RenderChecks>,
}

impl CheckedPhase {
  /// Start backend checks only when the application explicitly requests them.
  ///
  /// # Arguments
  /// - `label` - Static metric key of the rendering phase.
  /// - `gpu` - Device on which to open optional backend error scopes.
  ///
  /// # Returns
  /// A phase guard with backend checks only when error tracking is active.
  pub(crate) fn begin(label: &'static str, gpu: &Gpu) -> Self {
    let timing = phase(label);
    #[cfg(not(feature = "profiling-render-errors"))]
    let _ = gpu;
    return Self {
      timing,
      #[cfg(feature = "profiling-render-errors")]
      checks: active(|state| state.owner.render_errors)
        .unwrap_or(false)
        .then(|| RenderChecks::begin(gpu)),
    };
  }

  /// Preserve the renderer's existing error path. A diagnostic belongs to
  /// the phase that produced it, never to every draw in the command list.
  ///
  /// # Returns
  /// Success when checks are disabled or no backend error was reported.
  ///
  /// # Errors
  /// Returns the first backend failure detected during this phase.
  pub(crate) fn finish(self) -> Result<(), RenderError> {
    #[cfg(feature = "profiling-render-errors")]
    if let Some(checks) = self.checks {
      report(checks.finish())?;
    }
    drop(self.timing);
    return Ok(());
  }
}

/// Record category markers before closing the phase. Leave unresolved
/// checks visible as lost coverage and propagate actual errors to the caller.
///
/// # Arguments
/// - `reports` - Validation, internal and memory reports for the same render
///   phase.
///
/// # Returns
/// Success if no definite error was reported. Pending checks are recorded as
/// gaps.
///
/// # Errors
/// Returns the first confirmed backend failure as a render configuration error.
#[cfg(feature = "profiling-render-errors")]
fn report(reports: [Report; 3]) -> Result<(), RenderError> {
  let mut first = None;
  let mut failures = 0;
  let mut complete = true;

  for result in reports {
    let (name, reason) = match result {
      Report::Clear => continue,
      Report::Incomplete => {
        complete = false;
        active(|state| {
          let time = state.now();
          state.emit(
            Stream::Render,
            "render.check_incomplete",
            time,
            Payload::Marker,
          );
          state.producer.report_loss(Stream::Render, time);
        });
        continue;
      }
      Report::Validation(reason) => ("render.validation_error", reason),
      Report::Internal(reason) => ("render.internal_error", reason),
      Report::OutOfMemory(reason) => ("render.out_of_memory", reason),
    };
    failures += 1;
    first.get_or_insert(reason);
    active(|state| {
      state.emit(Stream::Render, name, state.now(), Payload::Marker)
    });
  }

  active(|state| {
    let time = state.now();
    if complete {
      state.emit(
        Stream::Render,
        "render.backend_checks",
        time,
        Payload::Counter(1.0),
      );
    }
    if complete || failures > 0 {
      state.emit(
        Stream::Render,
        "render.backend_errors",
        time,
        Payload::Counter(f64::from(failures)),
      );
    }
  });

  if let Some(reason) = first {
    return Err(RenderError::Configuration(reason));
  }
  return Ok(());
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Simulate a backend reporting an error after accepting a command buffer.
  /// Do not infer a failing draw index or count it as a successful handoff.
  #[cfg(feature = "profiling-render-errors")]
  #[test]
  fn backend_error_reaches_the_renderer_and_aborts_the_batch() {
    use crate::profiling::{
      ProfilerBuilder,
      SnapshotWindow,
    };

    let _reservation = TEST_SESSION.lock().unwrap();
    let root = std::env::temp_dir()
      .join(format!("lambda-rejected-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();

    let profiler = ProfilerBuilder::new()
      .with_output_directory(&root)
      .with_render_error_tracking(true)
      .build()
      .unwrap();
    let recording = profiler.start().unwrap();

    {
      let mut batch = Batch::begin().unwrap();
      batch.counts.attempt();
      batch.counts.accepted(&(0..6), &(0..100));
      let _submit = phase("render.submit");
      let error = report([
        Report::Clear,
        Report::Clear,
        Report::Validation("destroyed buffer".into()),
      ])
      .unwrap_err();
      assert!(matches!(
        error,
        RenderError::Configuration(reason) if reason == "destroyed buffer"
      ));
    }
    recording.stop().unwrap().wait().unwrap();

    let snapshot = profiler.snapshot().unwrap();
    let value = |key| {
      snapshot
        .counter(key, SnapshotWindow::Cumulative)
        .unwrap()
        .value
    };

    assert_eq!(value("render.backend_checks"), 1.0);
    assert_eq!(value("render.backend_errors"), 1.0);
    assert_eq!(value("render.encoded_instances"), 100.0);
    assert_eq!(value("render.rejected"), 0.0);
    assert_eq!(value("render.failed_lists"), 1.0);
    assert_eq!(value("render.draws"), 0.0);
    assert_eq!(value("render.instances"), 0.0);

    std::fs::remove_dir_all(root).unwrap();
  }

  /// A pass error following a valid draw invalidates the entire handoff.
  #[test]
  fn successful_and_aborted_lists_keep_separate_counts() {
    let mut counts = Counts::default();
    counts.attempt();
    counts.accepted(&(0..6), &(5..105));
    counts.attempt();
    counts.accepted(&(0..6), &(2..2));
    counts.attempt();
    counts.accepted(&(0..0), &(0..1));
    counts.attempt();
    let totals = |submitted| {
      counts
        .totals(submitted)
        .into_iter()
        .collect::<std::collections::BTreeMap<_, _>>()
    };
    for submitted in [true, false] {
      let result = totals(submitted);
      assert_eq!(result["render.attempts"], 4);
      assert_eq!(result["render.skipped"], 2);
      assert_eq!(result["render.rejected"], 1);
      assert_eq!(result["render.encoded_draws"], 1);
      assert_eq!(result["render.encoded_instances"], 100);
      assert_eq!(result["render.draws"], u64::from(submitted));
      assert_eq!(result["render.instances"], if submitted { 100 } else { 0 });
      assert_eq!(result["render.failed_lists"], u64::from(!submitted));
    }
  }
}
