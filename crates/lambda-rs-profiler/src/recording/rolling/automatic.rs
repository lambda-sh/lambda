//! Assemble hitch windows in producer order. Once published, a part is
//! immutable. A later overlap can still extend the same logical capture.

use super::{
  write_window,
  Entry,
  History,
  Outcome,
  Output,
  Pending,
  SessionError,
  VecDeque,
  Window,
  Writer,
};
use crate::FrameId;

/// Measurement used to distinguish a hitch from intentional sleep.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HitchBasis {
  /// Start-to-start pacing during continuous polling.
  Interval,
  /// Pacing after subtracting the measured wait for events.
  ExcludingWait,
  /// Pacing after subtracting the measured scheduled sleep.
  ExcludingWaitUntil,
  /// Measured work only while waiting for events between updates.
  ActiveWait,
  /// Measured work only while waiting for a scheduled wakeup.
  ActiveWaitUntil,
}

/// Fixed-size reason recorded at the next update start.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Hitch {
  /// Update that just finished.
  pub frame: FrameId,
  /// Session time at the next update start.
  pub at_ns: u64,
  /// Unadjusted start-to-start time including any idle wait.
  pub interval_ns: u64,
  /// Measurement compared with the inclusive threshold.
  pub measured_ns: u64,
  /// Source of the measurement.
  pub basis: HitchBasis,
  /// Minimum duration that triggers a save.
  pub threshold_ns: u64,
  /// Requested time after this trigger.
  pub tail_ns: u64,
}

/// A session-local chain. Each trigger and observation appears in one part.
#[derive(serde::Serialize)]
pub(super) struct Link {
  /// Session-local identifier shared by every part of this capture.
  capture: u64,
  /// Sequence number of the preceding immutable part, if one exists.
  previous_part: Option<u64>,
  /// Whether publication split a capture that was still active.
  continues: bool,
  /// Threshold crossings represented by this part.
  reasons: Vec<Hitch>,
}

/// Bounded portion of an automatic capture awaiting publication.
struct Part {
  /// Identifier shared with any earlier parts of this capture.
  capture: u64,
  /// Published part immediately preceding this one, if any.
  previous_part: Option<u64>,
  /// Desired start in nanoseconds before clipping to available history.
  requested_start: i128,
  /// Inclusive session time in nanoseconds after excluding earlier parts.
  start: u64,
  /// Exclusive end in nanoseconds, extended when trigger tails overlap.
  end: u64,
  /// Events belonging to this part, bounded by the history limit.
  items: VecDeque<Entry>,
  /// Triggers whose reasons will be stored with this part.
  reasons: Vec<Hitch>,
}

/// Link a later hitch to the preceding capture without replaying its events.
#[derive(Clone, Copy)]
struct CompletedPart {
  /// Identity shared by all parts of this logical capture.
  capture: u64,
  /// Sequence number of the part that closed the capture.
  number: u64,
  /// Exclusive end of the covered interval in session nanoseconds.
  end_ns: u64,
}

/// Track the active capture and the last published interval across sweeps.
#[derive(Default)]
pub(super) struct Automatic {
  /// Session time in nanoseconds saved before the next producer sweep.
  pub(super) watermark: u64,
  /// Mutable history and tail for the current group of hitches.
  active: Option<Part>,
  /// Only the latest tail can overlap a future request because trigger
  /// times increase and the history duration stays fixed.
  last_completed: Option<CompletedPart>,
  /// Publication strategy shared with manual history saves.
  publisher: Writer,
  /// Outstanding publication whose result must be collected before reuse.
  writer: Option<Pending<Outcome>>,
  /// Capture failure retained for finalization.
  error: Option<SessionError>,
}

impl History {
  /// Merge a live tail or link to an immutable part without replaying
  /// observations already covered by that part.
  ///
  /// # Arguments
  /// - `hitch` - Threshold crossing with its frame identity and requested tail.
  /// - `output` - Session context for publishing an earlier or full part.
  pub(in crate::recording) fn trigger(
    &mut self,
    hitch: Hitch,
    output: Output<'_>,
  ) {
    let automatic = &mut self.automatic;
    if automatic.error.is_some() {
      return;
    }

    let requested_start =
      i128::from(hitch.at_ns) - i128::from(self.duration_ns);
    let end = hitch.at_ns.saturating_add(hitch.tail_ns);
    if let Some(part) = &automatic.active {
      if hitch.at_ns >= part.end {
        automatic.seal(
          part.end,
          false,
          output.gpu_enabled,
          output,
          &mut self.number,
        );
      } else if part.reasons.len() == self.limit {
        automatic.seal(hitch.at_ns, true, true, output, &mut self.number);
      }
    }
    if automatic.error.is_some() {
      return;
    }

    if let Some(part) = &mut automatic.active {
      part.end = part.end.max(end);
      part.reasons.push(hitch);
      return;
    }

    let previous = automatic
      .last_completed
      .filter(|part| requested_start < i128::from(part.end_ns));
    let capture = previous.map_or_else(|| self.number + 1, |part| part.capture);
    let covered = previous.map_or(0, |part| part.end_ns);
    let start = hitch
      .at_ns
      .saturating_sub(self.duration_ns)
      .max(covered)
      .max(self.floor)
      .min(end);

    let mut items = VecDeque::new();
    if items.try_reserve_exact(self.limit).is_err() {
      automatic.error = Some(SessionError::Invalid(
        "insufficient memory for hitch history",
      ));
      return;
    }
    items.extend(
      self
        .entries
        .iter()
        .filter(|entry| {
          let time = entry.time();
          return time >= start && time < end;
        })
        .cloned(),
    );

    automatic.active = Some(Part {
      capture,
      previous_part: previous.map(|part| part.number),
      requested_start,
      start,
      end,
      items,
      reasons: vec![hitch],
    });
  }
}

impl Automatic {
  /// Share any prestarted writer with explicit rolling saves.
  ///
  /// # Arguments
  /// - `publisher` - Writer shared with explicit history saves.
  ///
  /// # Returns
  /// An idle automatic capture state using the supplied writer.
  pub(super) fn new(publisher: Writer) -> Self {
    return Self {
      publisher,
      ..Self::default()
    };
  }

  /// Split full detail on the consumer. Equal timestamps can straddle
  /// parts, so each part owns distinct records within the logical range.
  ///
  /// # Arguments
  /// - `entry` - Observation to include if it falls inside the active part.
  /// - `limit` - Maximum number of observations per part.
  /// - `output` - Session context used when publishing a full part.
  /// - `number` - Last allocated capture number, advanced on publication.
  pub(super) fn observe(
    &mut self,
    entry: &Entry,
    limit: usize,
    output: Output<'_>,
    number: &mut u64,
  ) {
    let Some(part) = &self.active else { return };
    let time = entry.time();
    if time < part.start || time >= part.end {
      return;
    }
    if part.items.len() == limit {
      self.seal(time, true, true, output, number);
    }
    if let Some(part) = &mut self.active {
      part.items.push_back(entry.clone());
    }
  }

  /// A stop cuts the tail at the recording boundary. A completed tail
  /// can be published even if the application is now idle.
  ///
  /// # Arguments
  /// - `now` - Current time in session nanoseconds.
  /// - `pending` - Whether device results may still arrive.
  /// - `finished` - Whether shutdown requires closing the tail early.
  /// - `output` - Session context for the completed part.
  /// - `number` - Shared sequence advanced when sealing the part.
  pub(super) fn poll(
    &mut self,
    now: u64,
    pending: bool,
    finished: bool,
    output: Output<'_>,
    number: &mut u64,
  ) {
    if let Some(part) = &self.active {
      if finished || now >= part.end {
        self.seal(now.min(part.end), false, pending, output, number);
      }
    }
  }

  /// Hand off at most one part at a time. Only the background consumer
  /// joins the prior writer. Producers always use their bounded rings.
  ///
  /// # Arguments
  /// - `boundary` - Exclusive end of this part in session nanoseconds.
  /// - `split` - Whether to continue the capture in another part.
  /// - `pending` - Whether outstanding device results may be missing.
  /// - `output` - Publication context for the current recording.
  /// - `number` - Shared sequence used to assign the next part number.
  fn seal(
    &mut self,
    boundary: u64,
    split: bool,
    pending: bool,
    output: Output<'_>,
    number: &mut u64,
  ) {
    let Some(mut part) = self.active.take() else {
      return;
    };
    if let Err(error) = self.finish() {
      self.error = Some(error);
      return;
    }
    let Ok(names) = output.names.lock().map(|values| values.clone()) else {
      self.error = Some(SessionError::Invalid("thread registry unavailable"));
      return;
    };

    *number += 1;
    let summary = output.summary.clone();
    let directory = output
      .root
      .join(summary.session.0.to_string())
      .join("captures")
      .join(number.to_string());

    let items = std::mem::take(&mut part.items);
    // A late device result may have an earlier timestamp than an event
    // already in the part. Preserve all accepted records across a split.
    let end = if split {
      items
        .iter()
        .map(|entry| entry.time().saturating_add(1))
        .max()
        .unwrap_or(boundary)
        .max(boundary)
        .min(part.end)
    } else {
      boundary
    };
    let window = Window {
      requested_start_ns: part.requested_start,
      requested_end_ns: part.end,
      actual_start_ns: part.start.min(end),
      actual_end_ns: end,
      gpu_pending: pending && output.gpu_enabled,
      automatic: Some(Link {
        capture: part.capture,
        previous_part: part.previous_part,
        continues: split,
        reasons: std::mem::take(&mut part.reasons),
      }),
    };

    if split {
      part.previous_part = Some(*number);
      if part.items.try_reserve_exact(items.capacity()).is_ok() {
        self.active = Some(part);
      } else {
        self.error = Some(SessionError::Invalid(
          "insufficient memory to extend hitch history",
        ));
      }
    } else {
      self.last_completed = Some(CompletedPart {
        capture: part.capture,
        number: *number,
        end_ns: part.end,
      });
    }

    let catalog = self.publisher.1.clone();
    match self.publisher.submit("lambda-hitch", move || {
      return write_window(
        &catalog, &directory, summary, &names, items, window,
      );
    }) {
      Ok(worker) => self.writer = Some(worker),
      Err(cause) => self.error = Some(SessionError::Recorder(cause)),
    }
  }

  /// Report a failed part while allowing publication of the session summary.
  ///
  /// # Returns
  /// Success after the final automatic writer completes.
  ///
  /// # Errors
  /// Reports a worker failure or an error retained while saving a part.
  pub(super) fn finish(&mut self) -> Result<(), SessionError> {
    if let Some(writer) = self.writer.take() {
      writer.finish()??;
    }
    if let Some(error) = self.error.take() {
      return Err(error);
    }
    return Ok(());
  }
}
