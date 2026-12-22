//! Exercise late device callbacks in an isolated session-owning process.

#![cfg(feature = "record")]
#![allow(clippy::needless_return)]

use std::{
  fs::{
    self,
    File,
  },
  sync::{
    Arc,
    OnceLock,
  },
};

use lambda_profiler::{
  recording::{
    finish_on_return,
    GpuPass,
    GpuSource,
    ManualConfig,
    ManualSession,
    PassResult,
    Snapshots,
  },
  CoverageStatus,
  DrawSupport,
  FrameId,
  GpuTotals,
  SessionId,
  Stream,
  Summary,
  ThreadId,
  Timestamp,
};

/// Older pass summaries carry no draw information. Reopening them must
/// preserve this distinction from an explicit unsupported capability.
#[test]
fn pass_only_summaries_omit_draw_support() {
  let previous = serde_json::json!({
    "measured": 2, "total_ns": 99, "disabled": 0, "unsupported": 0,
    "invalid": 0, "lost": 0, "timed_out": 0, "exhausted": 0
  });
  let totals: GpuTotals = serde_json::from_value(previous.clone()).unwrap();
  assert_eq!(totals.draw_support, None);
  assert_eq!(serde_json::to_value(totals).unwrap(), previous);
}

/// Simulate a device completing a specific submission only after restart.
struct Delayed {
  /// Recording identifier supplied when the test starts the session.
  session: Arc<OnceLock<SessionId>>,
  /// Signal used to release the delayed device measurement.
  ready: Arc<OnceLock<()>>,
  /// Whether the simulated device has already delivered its result.
  complete: bool,
}

impl GpuSource for Delayed {
  fn poll(&mut self, expire: bool, receive: &mut dyn FnMut(GpuPass)) -> bool {
    if self.complete {
      return false;
    }
    if !expire && self.ready.get().is_none() {
      return true;
    }
    let result = if expire {
      PassResult::TimedOut
    } else {
      PassResult::Measured { duration_ns: 77 }
    };
    receive(GpuPass {
      session: *self.session.get().unwrap(),
      frame: FrameId(12),
      submission: 24,
      pass: 2,
      label: "post-pass".into(),
      draw: None,
      exhausted_draws: 0,
      draw_support: Some(DrawSupport::Unsupported),
      result,
      thread: ThreadId(1),
      submitted: Timestamp(1),
    });
    self.complete = true;
    return false;
  }
}

/// Check restart isolation, bounded finalization, coverage and persisted
/// durations independently of the render backend.
#[test]
fn late_passes_stay_in_their_original_recording() {
  let directory =
    std::env::temp_dir().join(format!("lambda-passes-{}", std::process::id()));
  let config = ManualConfig {
    directory: directory.clone(),
    ..ManualConfig::default()
  };
  let snapshots = Snapshots::default();
  let start = || {
    let session = Arc::new(OnceLock::new());
    let ready = Arc::new(OnceLock::new());
    let source = Delayed {
      session: session.clone(),
      ready: ready.clone(),
      complete: false,
    };
    let recording = ManualSession::start_publishing(
      config.clone(),
      None,
      Some(Box::new(source)),
      Some((&snapshots, &[Stream::Gpu])),
      None,
    )
    .unwrap();
    session.set(recording.id()).unwrap();
    return (recording, ready);
  };
  let (first, ready) = start();
  let original = first.id();
  // The source stays blocked until the next session starts. The timeout
  // guards test liveness only. No device duration uses wall-clock time.
  let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
  let held = loop {
    if let Some(snapshot) = snapshots.latest() {
      if snapshot.gpu_pending && !snapshot.summary.coverage.is_empty() {
        break snapshot;
      }
    }
    assert!(std::time::Instant::now() < deadline);
    std::thread::yield_now();
  };
  assert!(!held.finalized);
  assert_eq!(held.summary.session, original);
  assert_eq!(held.summary.coverage[0].status, CoverageStatus::Pending);
  let previous = first.stop();
  let (second, _blocked) = start();
  assert_ne!(original, second.id());
  ready.set(()).unwrap();
  let saved = previous.wait().unwrap();
  let summary =
    Summary::read(File::open(saved.join("summary.json")).unwrap()).unwrap();
  assert_eq!(summary.session, original);
  assert_eq!(summary.gpu["post-pass"].total_ns, 77);
  assert_eq!(summary.gpu["post-pass"].measured, 1);
  assert_eq!(
    summary.gpu["post-pass"].draw_support,
    Some(DrawSupport::Unsupported)
  );
  assert!(summary.gaps.is_empty());
  let trace: serde_json::Value =
    serde_json::from_reader(File::open(saved.join("trace.json")).unwrap())
      .unwrap();
  let pass = &trace["lambda"]["gpu_passes"][0];
  // This pass has no host event to supply the index range.
  let history = lambda_profiler::SessionReader::open(&saved).unwrap();
  let detail = history.frame(original, FrameId(12)).unwrap();
  assert_eq!(detail.passes, vec![pass.clone()]);
  assert!(detail.events.is_empty());
  assert!(history.frame(second.id(), FrameId(12)).is_err());
  assert_eq!(pass["session"], original.0);
  assert_eq!(pass["frame"], 12);
  assert_eq!(pass["submission"], 24);
  assert_eq!(pass["pass"], 2);
  assert_eq!(pass["duration_ns"], 77);
  assert_eq!(pass["draw_support"], "unsupported");
  assert!(pass.get("draws").is_none());
  assert!(pass.get("ts").is_none());
  assert!(trace["traceEvents"].as_array().unwrap().is_empty());

  // Keep the handle outside the runtime. Shutdown must publish the
  // timed-out device result before control reaches the host.
  let saved = directory.join(second.id().0.to_string());
  let (completion, published) = finish_on_return(|| second.stop());
  assert!(published);
  assert!(saved.join("summary.json").is_file());
  assert_eq!(completion.wait().unwrap(), saved);
  let summary =
    Summary::read(File::open(saved.join("summary.json")).unwrap()).unwrap();
  let finalized = snapshots.latest().unwrap();
  assert!(finalized.finalized);
  assert!(!finalized.gpu_pending);
  assert!(held.gpu_pending);
  assert_eq!(finalized.summary, summary);
  assert_eq!(
    finalized.summary.gpu["post-pass"].draw_support,
    Some(DrawSupport::Unsupported)
  );
  assert_eq!(summary.gpu["post-pass"].timed_out, 1);
  assert_eq!(summary.gpu["post-pass"].measured, 0);
  assert_eq!(summary.gaps[0].stream, Stream::Gpu);
  assert!(summary
    .coverage
    .iter()
    .any(|range| range.status == CoverageStatus::Lost));
  // With the prior sessions closed, verify that a successful pass with
  // unsupported draws is complete in the live and persisted views.
  let (third, ready) = start();
  ready.set(()).unwrap();
  let saved = third.stop().wait().unwrap();
  let published = snapshots.latest().unwrap();
  let reopened =
    Summary::read(File::open(saved.join("summary.json")).unwrap()).unwrap();
  assert!(published.finalized);
  assert_eq!(published.summary, reopened);
  let pass = &published.summary.gpu["post-pass"];
  assert_eq!(pass.draw_support, Some(DrawSupport::Unsupported));
  assert_eq!((pass.measured, pass.total_ns, pass.unsupported), (1, 77, 0));
  assert!(published.summary.gaps.is_empty());
  fs::remove_dir_all(directory).unwrap();
}
