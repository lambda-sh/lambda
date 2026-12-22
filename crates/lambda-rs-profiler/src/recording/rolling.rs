//! Bounded rolling detail. The producer only submits a timestamp. The
//! consumer owns eviction and freezing, and a separate writer owns the
//! immutable copy until publication completes.

mod automatic;
mod writer;

use std::{
  collections::{
    BTreeMap,
    VecDeque,
  },
  mem::size_of,
  path::{
    Path,
    PathBuf,
  },
  sync::{
    atomic::{
      AtomicBool,
      Ordering,
    },
    mpsc::{
      sync_channel,
      Receiver,
      SyncSender,
    },
    Arc,
  },
  time::{
    Duration,
    Instant,
  },
};

use automatic::Automatic;
pub use automatic::{
  Hitch,
  HitchBasis,
};
use writer::{
  Pending,
  Writer,
};

use super::{
  trace,
  Event,
  GpuPass,
  RecorderError,
  SessionClock,
  SessionError,
};
use crate::{
  Summary,
  ThreadId,
  Timestamp,
};

/// Maximum retained time and bytes for one history window.
#[derive(Clone, Copy, Debug)]
pub struct HistoryLimits {
  /// Session-clock duration of recent detail.
  pub duration: Duration,
  /// Storage budget per window, including owned device labels.
  pub bytes: usize,
}

impl HistoryLimits {
  /// Check both bounds before any worker or session starts.
  ///
  /// # Arguments
  /// - `events` - Additional upper bound on the number of stored entries.
  ///
  /// # Returns
  /// Maximum entries in a window, accounting for the largest pass label.
  ///
  /// # Errors
  /// Rejects invalid durations or an unrepresentable or empty buffer.
  pub fn capacity(self, events: usize) -> Result<usize, SessionError> {
    if self.duration.is_zero() || self.duration.as_nanos() > i64::MAX as u128 {
      return Err(SessionError::Invalid(
        "history duration must fit in 1 to i64::MAX nanoseconds",
      ));
    }
    // The dictionary accepts labels up to 256 bytes. Charge the maximum
    // even for host events so the limit holds for any mix of streams.
    let capacity = events.min(self.bytes / (size_of::<Entry>() + 256));
    if capacity == 0 || std::alloc::Layout::array::<Entry>(capacity).is_err() {
      return Err(SessionError::Invalid(
        "history bytes must fit at least one entry in addressable memory",
      ));
    }
    return Ok(capacity);
  }
}

type Outcome = Result<PathBuf, SessionError>;

/// Pollable completion of one rolling save, independent of session stop.
pub struct SavedCapture {
  /// Completion flag observable without waiting on the result channel.
  done: Arc<AtomicBool>,
  /// Single response containing the capture path or publication error.
  result: Receiver<Outcome>,
}

impl SavedCapture {
  /// Check completion without waiting on the writer.
  ///
  /// # Returns
  /// True after either successful publication or a write failure.
  pub fn is_finished(&self) -> bool {
    return self.done.load(Ordering::Acquire);
  }

  /// Wait for a requested window outside the recording callback.
  ///
  /// # Returns
  /// The directory containing the saved trace.
  ///
  /// # Errors
  /// Reports a publication failure or interrupted worker.
  pub fn wait(self) -> Outcome {
    return self
      .result
      .recv()
      .map_err(|_| SessionError::Recorder(RecorderError::ConsumerFailed))?;
  }
}

/// One request to retain the history preceding a specific time.
struct Request {
  /// Exclusive end of the requested interval in session nanoseconds.
  end: u64,
  /// Shared admission flag held until this request finishes.
  busy: Arc<AtomicBool>,
  /// Status flag visible to the caller through the save handle.
  done: Arc<AtomicBool>,
  /// Channel returning the publication result to the caller.
  reply: SyncSender<Outcome>,
}

impl Drop for Request {
  fn drop(&mut self) {
    self.busy.store(false, Ordering::Release);
    self.done.store(true, Ordering::Release);
  }
}

impl Request {
  /// Release the slot before delivering the completion. A caller may
  /// immediately request another window after wait returns.
  ///
  /// # Arguments
  /// - `outcome` - Saved path or recording failure to deliver to the requester.
  fn complete(self, outcome: Outcome) {
    let reply = self.reply.clone();
    drop(self);
    let _ = reply.try_send(outcome);
  }
}

/// A thread's bounded endpoint for explicit rolling saves.
#[derive(Clone)]
pub struct SaveHandle {
  /// Session clock used to timestamp a request on its originating thread.
  clock: SessionClock,
  /// Admission flag preventing two saves from freezing the same storage.
  busy: Arc<AtomicBool>,
  /// Bounded handoff to the consumer that owns the rolling history.
  queue: SyncSender<Request>,
}

impl SaveHandle {
  /// Request the window ending on the current session clock.
  ///
  /// # Returns
  /// A completion that remains valid across subsequent recording activity.
  ///
  /// # Errors
  /// Reports a pending save or an unavailable consumer without waiting.
  pub fn save_recent(&self) -> Result<SavedCapture, SessionError> {
    if self
      .busy
      .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
      .is_err()
    {
      return Err(SessionError::Invalid(
        "a capture is pending, retry after publication",
      ));
    }
    let end = self.clock.elapsed_ns();
    let (reply, result) = sync_channel(1);
    let done = Arc::new(AtomicBool::new(false));
    self
      .queue
      .try_send(Request {
        end,
        busy: self.busy.clone(),
        done: done.clone(),
        reply,
      })
      .map_err(|_| SessionError::Invalid("rolling session has ended"))?;
    return Ok(SavedCapture { done, result });
  }
}

/// Completed host observations and device results share a single budget.
#[derive(Clone)]
enum Entry {
  /// Host observation, producer identity and stable occurrence ordinal.
  Host(ThreadId, Event, u64),
  /// Device measurement associated with its original submission.
  Device(GpuPass),
}

impl Entry {
  /// Late device results belong to the original submission.
  ///
  /// # Returns
  /// Session time in nanoseconds using submission time for device work.
  fn time(&self) -> u64 {
    return match self {
      Self::Host(_, event, _) => event.time.0,
      Self::Device(pass) => pass.submitted.0,
    };
  }
}

/// Keep the newest observations by session time, preserving ties in arrival
/// order. Late workers and device results can precede the newest sample.
///
/// # Arguments
/// - `items` - Preallocated history in chronological order.
/// - `floor` - Earliest complete nanosecond after eviction.
/// - `capacity` - Maximum entries, fixed before recording.
/// - `entry` - New observation, possibly older than the retained window.
fn retain(
  items: &mut VecDeque<Entry>,
  floor: &mut u64,
  capacity: usize,
  entry: Entry,
) {
  let time = entry.time();
  if time < *floor {
    return;
  }
  if items.len() == capacity {
    if let Some(oldest) = items.front() {
      *floor = oldest.time().min(time).saturating_add(1);
      while items.front().is_some_and(|item| item.time() < *floor) {
        items.pop_front();
      }
    }
    if time < *floor {
      return;
    }
  }

  if items.back().is_none_or(|last| last.time() <= time) {
    items.push_back(entry);
  } else {
    let position = items.partition_point(|item| item.time() <= time);
    items.insert(position, entry);
  }
}

/// A range being assembled while accepted observations drain.
struct Frozen {
  /// Save operation whose time bounds and completion handle remain live.
  request: Request,
  /// Wall-clock instant used to bound the wait for late results.
  accepted: Instant,
  /// Desired start in nanoseconds, possibly before the session origin.
  requested_start: i128,
  /// Earliest retained session nanosecond within the requested range.
  start: u64,
  /// Bounded observations preserved while newer events continue to arrive.
  items: VecDeque<Entry>,
  /// Whether the consumer has allowed a full sweep since accepting the save.
  swept: bool,
}

impl Frozen {
  /// Include queued data preceding the request, excluding the right edge.
  ///
  /// # Arguments
  /// - `entry` - Observation to test against this frozen window.
  /// - `capacity` - Maximum number of entries retained for the save.
  fn include(&mut self, entry: &Entry, capacity: usize) {
    let time = entry.time();
    if time < self.start || time >= self.request.end {
      return;
    }
    retain(&mut self.items, &mut self.start, capacity, entry.clone());
  }
}

/// Only background writers add completed descriptors. No event payloads
/// are retained by the index after a rolling save.
type Catalog = Arc<std::sync::Mutex<Vec<crate::CaptureEntry>>>;

/// All mutable history is private to the recording worker.
pub(super) struct History {
  /// State for grouping threshold crossings into linked capture parts.
  automatic: Automatic,
  /// Recent host and device observations subject to time and count limits.
  entries: VecDeque<Entry>,
  /// Next host event identity, independent of timestamp collisions.
  next_ordinal: u64,
  /// Largest observed number of entries in the rolling queue.
  peak: usize,
  /// Maximum observations retained in this history.
  limit: usize,
  /// Requested lookback duration in nanoseconds.
  duration_ns: u64,
  /// Earliest eligible session nanosecond after expiry or eviction.
  floor: u64,
  /// Sequence used to identify capture directories within the session.
  number: u64,
  /// Admission flag shared by the consumer and manual save handle.
  busy: Arc<AtomicBool>,
  /// Incoming save requests from the recording owner.
  requests: Receiver<Request>,
  /// Window held for an accepted manual request awaiting late data.
  frozen: Option<Frozen>,
  /// Writer shared by the session's manual and automatic captures.
  publisher: Writer,
  /// Outstanding manual publication, joined before reusing its resources.
  writer: Option<Pending<()>>,
}

impl History {
  /// Report actual retained entry storage, excluding separate frozen saves.
  ///
  /// # Arguments
  /// - `buffers` - Recorder statistics receiving this history's storage size.
  pub(super) fn measure(&self, buffers: &mut crate::RecorderBuffers) {
    buffers.detail_capacity = self.limit;
    buffers.detail_peak = self.peak;
    buffers.detail_bytes =
      (self.entries.capacity() * size_of::<Entry>()) as u64;
  }

  /// Allocate the rolling queue once before recording.
  ///
  /// # Arguments
  /// - `config` - History duration and storage budget.
  /// - `events` - Maximum number of events permitted by the session.
  /// - `clock` - Session clock used to timestamp requests.
  /// - `prepare_heap` - Whether to isolate background writes from heap
  ///   accounting.
  ///
  /// # Returns
  /// The prepared history and a handle for requesting saves.
  ///
  /// # Errors
  /// Reports invalid limits, insufficient memory or writer setup failure.
  pub(super) fn prepare(
    config: HistoryLimits,
    events: usize,
    clock: SessionClock,
    prepare_heap: bool,
  ) -> Result<(Self, SaveHandle), SessionError> {
    let limit = config.capacity(events)?;
    let mut entries = VecDeque::new();
    entries.try_reserve_exact(limit).map_err(|_| {
      SessionError::Invalid("reduce history bytes or max_events")
    })?;
    let (queue, requests) = sync_channel(1);
    let busy = Arc::new(AtomicBool::new(false));
    let handle = SaveHandle {
      clock,
      busy: busy.clone(),
      queue,
    };
    let publisher = Writer::prepare(prepare_heap)?;
    return Ok((
      Self {
        automatic: Automatic::new(publisher.clone()),
        publisher,
        entries,
        next_ordinal: 0,
        peak: 0,
        limit,
        duration_ns: config.duration.as_nanos() as u64,
        floor: 0,
        number: 0,
        busy,
        requests,
        frozen: None,
        writer: None,
      },
      handle,
    ));
  }

  /// Check for a new boundary before allowing fresh events to evict
  /// earlier detail. Only the consumer copies retained storage.
  fn accept(&mut self) {
    if self.frozen.is_some() || !self.busy.load(Ordering::Acquire) {
      return;
    }
    let Ok(request) = self.requests.try_recv() else {
      return;
    };
    let mut items = VecDeque::new();
    if items.try_reserve_exact(self.limit).is_err() {
      request.complete(Err(SessionError::Invalid(
        "insufficient memory to freeze history",
      )));
      return;
    }
    let mut frozen = Frozen {
      requested_start: i128::from(request.end) - i128::from(self.duration_ns),
      start: request
        .end
        .saturating_sub(self.duration_ns)
        .max(self.floor)
        .min(request.end),
      request,
      accepted: Instant::now(),
      items,
      swept: false,
    };
    for entry in &self.entries {
      frozen.include(entry, self.limit);
    }
    self.frozen = Some(frozen);
  }

  /// Expiration affects only retained detail. Never manufacture a loss
  /// when an old observation leaves the configured time or byte window.
  ///
  /// # Arguments
  /// - `now` - Current session time in nanoseconds used to compute the
  ///   retention cutoff.
  fn expire(&mut self, now: u64) {
    self.floor = self.floor.max(now.saturating_sub(self.duration_ns));
    while self
      .entries
      .front()
      .is_some_and(|entry| entry.time() < self.floor)
    {
      self.entries.pop_front();
    }
  }

  /// Preserve queued observations for the in-flight save before eviction.
  ///
  /// # Arguments
  /// - `entry` - Timed entry to retain and offer to pending captures.
  /// - `output` - Session context for any automatic part that fills during
  ///   insertion.
  fn push(&mut self, entry: Entry, output: Output<'_>) {
    self
      .automatic
      .observe(&entry, self.limit, output, &mut self.number);
    self.accept();
    if let Some(frozen) = &mut self.frozen {
      frozen.include(&entry, self.limit);
    }
    let time = entry.time();
    self.expire(time);
    retain(&mut self.entries, &mut self.floor, self.limit, entry);
    self.peak = self.peak.max(self.entries.len());
  }

  /// Assign an ordinal before routing a host event to overlapping windows.
  ///
  /// # Arguments
  /// - `thread` - Producer that recorded the observation.
  /// - `event` - Observation with its original timestamp.
  /// - `output` - Destination and metadata for any completed window.
  ///
  /// # Returns
  /// Returns after updating the bounded history.
  pub(super) fn event(
    &mut self,
    thread: ThreadId,
    event: Event,
    output: Output<'_>,
  ) {
    // Assign once, before a trigger can split a group of same-tick events.
    let ordinal = self.next_ordinal;
    self.next_ordinal += 1;
    self.push(Entry::Host(thread, event, ordinal), output);
  }

  /// Retain a device result using its original submission time.
  ///
  /// # Arguments
  /// - `pass` - Completed measurement with its owned pass label.
  /// - `output` - Destination and metadata for any completed window.
  ///
  /// # Returns
  /// Returns once the result has been offered to eligible windows.
  pub(super) fn pass(&mut self, mut pass: GpuPass, output: Output<'_>) {
    // Bound owned label storage even if the source reused a large string.
    pass.label = pass.label.into_boxed_str().into_string();
    self.push(Entry::Device(pass), output);
  }

  /// Wait for one complete producer sweep after accepting the request.
  /// Late device work has the same bounded grace period as session stop.
  ///
  /// # Arguments
  /// - `now` - Current session time in nanoseconds.
  /// - `pending` - Whether asynchronous observations are still pending.
  /// - `finished` - Whether the producer drain is final.
  /// - `output` - Session data needed to publish completed windows.
  pub(super) fn poll(
    &mut self,
    now: u64,
    pending: bool,
    finished: bool,
    output: Output<'_>,
  ) {
    self.accept();
    // A trigger may have arrived just after the consumer swept its ring.
    // Only expire history through a watermark preceding a complete sweep.
    let watermark = if finished {
      now
    } else {
      self.automatic.watermark
    };
    self.automatic.watermark = now;
    self
      .automatic
      .poll(watermark, pending, finished, output, &mut self.number);
    self.expire(watermark);

    let Output {
      root,
      summary,
      names,
      ..
    } = output;
    let Some(frozen) = &mut self.frozen else {
      return;
    };
    if !finished
      && (!frozen.swept
        || (pending && frozen.accepted.elapsed() < Duration::from_millis(250)))
    {
      frozen.swept = true;
      return;
    }

    let Some(frozen) = self.frozen.take() else {
      return;
    };
    let names = match names.lock() {
      Ok(values) => values.clone(),
      Err(_) => {
        frozen
          .request
          .complete(Err(SessionError::Invalid("thread registry unavailable")));
        return;
      }
    };

    self.number += 1;
    let directory = root
      .join(summary.session.0.to_string())
      .join("captures")
      .join(self.number.to_string());
    let summary = summary.clone();
    let catalog = self.publisher.1.clone();

    self.writer = self
      .publisher
      .submit("lambda-capture", move || {
        let end = frozen.request.end;
        let result = write_window(
          &catalog,
          &directory,
          summary,
          &names,
          frozen.items,
          Window {
            requested_start_ns: frozen.requested_start,
            requested_end_ns: end,
            actual_start_ns: frozen.start,
            actual_end_ns: end,
            gpu_pending: pending,
            automatic: None,
          },
        );
        frozen.request.complete(result);
      })
      .ok();
  }

  /// Read the completed file list after joining the writers.
  ///
  /// # Returns
  /// Completed capture entries taken from the shared catalog.
  ///
  /// # Errors
  /// Reports an unavailable capture index.
  pub(super) fn captures(
    &self,
  ) -> Result<Vec<crate::CaptureEntry>, SessionError> {
    let mut catalog = self
      .publisher
      .1
      .lock()
      .map_err(|_| SessionError::Invalid("capture index unavailable"))?;
    catalog.sort_by_key(|entry| entry.start_ns);
    return Ok(std::mem::take(&mut *catalog));
  }

  /// Complete an accepted save before final session publication.
  ///
  /// # Returns
  /// Success after joining the explicit and automatic publication workers.
  ///
  /// # Errors
  /// Reports a failed worker or an automatic capture failure.
  pub(super) fn finish(&mut self) -> Result<(), SessionError> {
    if let Some(writer) = self.writer.take() {
      writer.finish()?;
    }
    return self.automatic.finish();
  }
}

/// Immutable publication inputs borrowed only by the consumer.
#[derive(Clone, Copy)]
pub(super) struct Output<'a> {
  /// Session directory under which capture files are published.
  pub root: &'a Path,
  /// Current dictionary, coverage and aggregates borrowed for publication.
  pub summary: &'a Summary,
  /// Producer labels shared with the running session.
  pub names: &'a super::manual::Names,
  /// Whether the capture may still receive asynchronous device results.
  pub gpu_enabled: bool,
}

/// Half-open session offsets. Negative requests identify time before launch.
#[derive(serde::Serialize)]
pub(super) struct Window {
  /// Requested lower bound relative to the origin, which can be negative.
  requested_start_ns: i128,
  /// Exclusive requested end in session nanoseconds.
  requested_end_ns: u64,
  /// First retained session nanosecond after clipping to available history.
  pub(super) actual_start_ns: u64,
  /// Exclusive end of available detail in session nanoseconds.
  pub(super) actual_end_ns: u64,
  /// Whether unresolved device results remained at publication.
  gpu_pending: bool,
  /// Link and trigger reasons for an automatic capture part, when applicable.
  #[serde(skip_serializing_if = "Option::is_none")]
  automatic: Option<automatic::Link>,
}

/// Serialize an isolated copy, keeping its original session and frame links.
///
/// # Arguments
/// - `catalog` - Shared index to update after publication.
/// - `directory` - Numbered capture directory.
/// - `summary` - Session summary to restrict to the window.
/// - `names` - Producer names used to label trace tracks.
/// - `items` - Retained observations owned by this save.
/// - `window` - Requested and actual capture boundaries and trigger metadata.
///
/// # Returns
/// Path to the published window.
///
/// # Errors
/// Reports an invalid directory, trace write failure or unavailable or full
/// index.
fn write_window(
  catalog: &Catalog,
  directory: &Path,
  mut summary: Summary,
  names: &BTreeMap<ThreadId, String>,
  items: VecDeque<Entry>,
  window: Window,
) -> Outcome {
  let start = window.actual_start_ns;
  let end = window.actual_end_ns;
  let mut events = Vec::new();
  let mut passes = Vec::new();
  for item in items {
    match item {
      Entry::Host(thread, event, ordinal) => {
        if event.time.0 < start || event.time.0 >= end {
          continue;
        }
        events.push((thread, event, ordinal));
      }
      Entry::Device(pass)
        if pass.submitted.0 >= start && pass.submitted.0 < end =>
      {
        passes.push(pass)
      }
      Entry::Device(_) => {}
    }
  }

  summary.elapsed_ns = end;
  summary.gaps.retain_mut(|gap| {
    if gap.last.0 < start || gap.first.0 >= end {
      return false;
    }
    gap.first = Timestamp(gap.first.0.max(start));
    gap.last = Timestamp(gap.last.0.min(end.saturating_sub(1)));
    return true;
  });
  summary.coverage = trace::coverage(&summary, &[], window.gpu_pending);
  summary.coverage.retain_mut(|range| {
    range.start_ns.0 = range.start_ns.0.max(start);
    return range.start_ns < range.end_ns;
  });

  passes.sort_unstable_by_key(|pass| (pass.submission, pass.pass, pass.draw));
  let number = directory
    .file_name()
    .and_then(|name| name.to_str())
    .ok_or(SessionError::Invalid("invalid capture directory"))?;
  let entry = trace::descriptor(
    format!("captures/{number}/trace.json"),
    start,
    end,
    window.gpu_pending,
    &events,
    &passes,
  );
  trace::write_trace(
    directory,
    &summary,
    names,
    &mut events,
    &passes,
    Some(&window),
  )?;

  let mut entries = catalog
    .lock()
    .map_err(|_| SessionError::Invalid("capture index unavailable"))?;
  if entries.len() >= crate::session::INDEX_LIMIT {
    return Err(SessionError::Invalid(
      "capture index full, start a new session",
    ));
  }
  entries.push(entry);
  return Ok(directory.to_owned());
}

#[cfg(test)]
mod tests {
  use super::*;

  /// A save cannot enqueue a second copy when the worker is stalled.
  #[test]
  fn stalled_consumer_bounds_requests_and_releases_abandoned_handles() {
    let limits = HistoryLimits {
      duration: Duration::from_secs(5),
      bytes: 4096,
    };
    assert!(HistoryLimits {
      duration: Duration::ZERO,
      ..limits
    }
    .capacity(1)
    .is_err());
    assert!(HistoryLimits { bytes: 0, ..limits }.capacity(1).is_err());
    assert_eq!(limits.capacity(1).unwrap(), 1);
    let (history, handle) =
      History::prepare(limits, 1, SessionClock::new(None), false).unwrap();
    let save = handle.save_recent().unwrap();
    assert!(!save.is_finished());
    assert!(handle.save_recent().is_err());
    drop(history);
    assert!(save.is_finished());
    assert!(save.wait().is_err());
    assert!(handle.save_recent().is_err());
  }

  /// A delayed device batch must not displace a newer retained submission.
  #[test]
  fn device_eviction_uses_submission_time() {
    use crate::{
      recording::PassResult,
      FrameId,
      SessionId,
      Timestamp,
    };

    let mut entries = VecDeque::with_capacity(2);
    let mut floor = 0;
    for time in [100, 80, 70, 90] {
      let entry = Entry::Device(GpuPass {
        session: SessionId(1),
        thread: ThreadId(1),
        frame: FrameId(1),
        submission: time,
        pass: 1,
        label: "world".into(),
        draw: None,
        exhausted_draws: 0,
        draw_support: None,
        result: PassResult::Measured { duration_ns: 5 },
        submitted: Timestamp(time),
      });
      retain(&mut entries, &mut floor, 2, entry);
    }

    assert_eq!(floor, 81);
    assert_eq!(
      entries.iter().map(Entry::time).collect::<Vec<_>>(),
      [90, 100]
    );
  }
}
