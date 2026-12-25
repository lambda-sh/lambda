//! A standalone positive control and exclusive render allocation totals.

use std::{
  error::Error,
  hint::black_box,
  path::{
    Path,
    PathBuf,
  },
};

use lambda::profiling::{
  self,
  ProfileSnapshot,
  ProfileStream,
  ProfilerBuilder,
  SessionReader,
  SnapshotWindow,
};
use serde_json::{
  json,
  Value,
};

use super::workload::{
  Timings,
  Workload,
};

/// An application-only scope in a separate recording.
const CONTROL: &str = "text.benchmark.control";

/// Confirms that the executable counts one known request, even after release.
///
/// # Returns
/// The independently verified control session directory.
///
/// # Errors
/// Rejects missing, disabled, dropped, overflowed or incorrect attribution.
pub(super) fn control() -> Result<PathBuf, Box<dyn Error>> {
  let profiler = ProfilerBuilder::new()
    .with_streams(&[ProfileStream::AllocationScopes])
    .build()?;
  let recording = profiler.start()?;
  {
    let _scope = profiling::scope!(CONTROL);
    drop(black_box(Box::new([0_u8; 64])));
  }
  let directory = recording.stop()?.wait()?;
  let snapshot = profiler.snapshot().ok_or("missing control snapshot")?;
  let volume = totals(&snapshot, ProfileStream::Application, &[CONTROL])?;
  if volume != (1, 64) {
    return Err(
      format!("expected one 64-byte control allocation, got {volume:?}").into(),
    );
  }
  return Ok(directory.canonicalize()?);
}

/// Adds exclusive scope groups, counting a successful resize at its new size.
///
/// # Arguments
/// - `snapshot`: Final publication for one isolated process.
/// - `stream`: Subsystem owning the target scopes.
/// - `names`: Parent and child labels inside the measured boundary.
///
/// # Returns
/// Successful requests and requested bytes, including freed storage.
///
/// # Errors
/// Rejects incomplete, disabled, overflowed or unavailable attribution.
fn totals(
  snapshot: &ProfileSnapshot,
  stream: ProfileStream,
  names: &[&str],
) -> Result<(u64, u64), Box<dyn Error>> {
  if !snapshot.is_final()
    || snapshot.dropped(ProfileStream::AllocationScopes) != 0
  {
    return Err("incomplete allocation observation".into());
  }
  let groups = snapshot
    .allocation_scopes()?
    .ok_or("allocation scopes disabled")?;
  let mut requests = 0_u64;
  let mut bytes = 0_u64;
  for group in groups {
    if group.stream == Some(stream)
      && group.scope.is_some_and(|name| names.contains(&name))
    {
      requests = requests
        .checked_add(group.allocations)
        .ok_or("request overflow")?;
      bytes = bytes.checked_add(group.bytes).ok_or("byte overflow")?;
    }
  }
  return Ok((requests, bytes));
}

/// Validates the real preparation scope independently of its allocation count.
///
/// This boundary ends before resource creation, image generation, queue
/// staging and transfers. Placement is its only nested production phase.
///
/// # Arguments
/// - `directory`: Final manual recording for the measured workload.
/// - `control`: Validated positive control recording.
/// - `workload`: Operation exercised in the measured run.
/// - `timings`: One entry per interval, excluding the closing presentation.
///
/// # Returns
/// Allocation evidence including the additional closing frame and retries.
///
/// # Errors
/// Rejects gaps, missing preparation, invalid attribution or any request
/// inside a warmed, unchanged redraw.
pub(super) fn measure(
  directory: &Path,
  control: &Path,
  workload: Workload,
  timings: &[Timings],
) -> Result<Value, Box<dyn Error>> {
  let snapshot = SessionReader::open(directory)?.snapshot();
  let expected = (timings.len()
    + 1
    + timings.iter().filter(|row| row.rejection.is_some()).count())
    as u64;
  let scopes = ["render.text.prepare", "render.text.place"];
  for name in scopes {
    let observed = snapshot
      .scope(name, SnapshotWindow::Cumulative)
      .ok_or_else(|| format!("missing {name}"))?;
    if observed.count != expected {
      return Err(
        format!(
          "{name} executed {} times, expected {expected}",
          observed.count
        )
        .into(),
      );
    }
  }
  let (requests, bytes) = totals(&snapshot, ProfileStream::Render, &scopes)?;
  if workload == Workload::Redraw && (requests != 0 || bytes != 0) {
    return Err(
      format!("warm preparation made {requests} requests for {bytes} bytes")
        .into(),
    );
  }
  return Ok(json!({
    "control_session": control,
    "control_requests": 1,
    "control_bytes": 64,
    "preparations": expected,
    "requests": requests,
    "bytes": bytes,
    "dropped": 0,
  }));
}
