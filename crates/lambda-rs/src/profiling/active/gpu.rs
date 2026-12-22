//! Per-session handoff from render encoding to the recording worker.

use std::sync::{
  atomic::{
    AtomicUsize,
    Ordering,
  },
  mpsc::{
    sync_channel,
    Receiver,
    SyncSender,
  },
  Arc,
};

#[cfg(feature = "profiling-gpu-detail")]
use lambda_platform::wgpu::timestamps::DRAWS;
use lambda_platform::wgpu::{
  command::CommandEncoder,
  gpu::{
    Gpu,
    PassTimestampSupport,
  },
  timestamps::{
    Progress,
    Readback,
    PASSES,
    SUBMISSIONS,
  },
};
use lambda_profiler::{
  recording::{
    GpuPass,
    GpuSource,
    ManualSession,
    PassResult,
  },
  FrameId,
  SessionId,
  Stream,
  ThreadId,
  Timestamp,
};

use super::with_state;
#[cfg(feature = "profiling-gpu-detail")]
const _: () = assert!(DRAWS == lambda_profiler::DRAW_LIMIT as usize);

/// Keep invalid and unavailable pairs in position. Never shift later draws
/// into a missing slot or change the enclosing pass's result.
///
/// # Arguments
/// - `pass` - Parent result whose exhausted draw count is updated in place.
/// - `count` - Number of draws reported for this pass.
/// - `remaining` - Unread draw durations in nanoseconds, advanced in query
///   order.
/// - `unavailable` - Pass-wide failure or unsupported status to propagate to
///   draw results.
/// - `receive` - Consumer receiving individual draw measurements.
#[cfg(feature = "profiling-gpu-detail")]
fn publish_draws(
  pass: &mut GpuPass,
  count: u32,
  remaining: &mut &[Option<u64>],
  unavailable: Option<PassResult>,
  receive: &mut dyn FnMut(GpuPass),
) {
  let length = remaining.len().min(count as usize);
  let (current, rest) = remaining.split_at(length);
  *remaining = rest;
  for (index, duration) in current.iter().enumerate() {
    let result = unavailable.unwrap_or(match duration {
      Some(duration_ns) => PassResult::Measured {
        duration_ns: *duration_ns,
      },
      None => PassResult::Invalid,
    });
    receive(GpuPass {
      draw: Some(index as u32 + 1),
      result,
      ..pass.clone()
    });
  }
  pass.exhausted_draws = count - length as u32;
}

/// The render thread never waits for readback or channel space.
pub(crate) struct Sender {
  /// Nonblocking handoff from the render thread to the device worker.
  queue: SyncSender<Submission>,
  /// Shared count of accepted passes still awaiting terminal results.
  pending: Arc<AtomicUsize>,
}

/// Worker endpoint for the bounded queue and outstanding maps.
pub(crate) struct Source {
  /// Incoming submissions awaiting asynchronous timestamp processing.
  queue: Receiver<Submission>,
  /// Pass count decremented as results complete or expire.
  pending: Arc<AtomicUsize>,
  /// Submissions retained while the device or buffer mapping is pending.
  batches: Vec<Submission>,
}

/// Preallocate both sides before starting the recording.
///
/// # Returns
/// Submission endpoint and worker source sharing a bounded queue.
pub(crate) fn channel() -> (Sender, Source) {
  let (sender, receiver) = sync_channel(SUBMISSIONS);
  let pending = Arc::new(AtomicUsize::new(0));
  return (
    Sender {
      queue: sender,
      pending: pending.clone(),
    },
    Source {
      queue: receiver,
      pending,
      batches: Vec::with_capacity(SUBMISSIONS),
    },
  );
}

/// Report unprocessed passes without driving device callbacks.
///
/// # Returns
/// Number of unprocessed passes, or zero without an active sender.
pub(crate) fn pending() -> usize {
  return with_state(|state| {
    return state
      .sender
      .as_ref()
      .map(|sender| sender.pending.load(Ordering::Relaxed));
  })
  .flatten()
  .unwrap_or(0);
}

/// Translate the negotiated capability before handing the submission to
/// the worker. Pool exhaustion and delayed maps do not change support.
///
/// # Arguments
/// - `graphics` - Device whose negotiated timestamp features are being
///   reported.
///
/// # Returns
/// The recorder's draw capability status for this device.
#[cfg(feature = "profiling-gpu-detail")]
fn draw_support(graphics: &Gpu) -> lambda_profiler::DrawSupport {
  use lambda_platform::wgpu::gpu::DrawTimestampSupport;
  use lambda_profiler::DrawSupport;

  return match graphics.draw_timestamps() {
    DrawTimestampSupport::Disabled => DrawSupport::Disabled,
    DrawTimestampSupport::Unsupported => DrawSupport::Unsupported,
    DrawTimestampSupport::InvalidPeriod => DrawSupport::InvalidPeriod,
    DrawTimestampSupport::Available => DrawSupport::Available,
  };
}

/// One encoder's original identifiers and labels, retained across frames.
pub(crate) struct Submission {
  /// Originating recording, retained across delayed device callbacks.
  session: SessionId,
  /// Frame that initiated the queue submission.
  frame: FrameId,
  /// Submitting producer used for attributing gaps.
  thread: ThreadId,
  /// Host timestamp of submission, independent of the device clock.
  submitted: Timestamp,
  /// Session-local submission sequence shared with presentation markers.
  number: u64,
  /// Pass names in encoding order, retained until results are delivered.
  labels: [Option<Arc<str>>; PASSES],
  /// Number of passes encountered, including any beyond the query budget.
  count: usize,
  /// Draw timestamp capability when detail was requested.
  #[cfg(feature = "profiling-gpu-detail")]
  draw_support: Option<lambda_profiler::DrawSupport>,
  /// Reason shared by passes that could not acquire a timestamp range.
  unavailable: Option<PassResult>,
  /// Device query lease retained until readback finishes or expires.
  readback: Option<Readback>,
}

impl Submission {
  /// Start only inside a frame belonging to the attached profiler.
  ///
  /// # Arguments
  /// - `graphics` - Device providing pass and draw query support.
  /// - `encoder` - Encoder that will write the current submission's timestamps.
  ///
  /// # Returns
  /// Submission state including any timing limitation, or `None` outside a
  /// registered GPU frame.
  pub(crate) fn begin(
    graphics: &Gpu,
    encoder: &mut CommandEncoder,
  ) -> Option<Self> {
    if !ManualSession::is_reserved() {
      return None;
    }

    return with_state(|state| {
      state.sender.as_ref()?;
      let frame = state.frame?;
      let unavailable = match graphics.pass_timestamps() {
        PassTimestampSupport::Disabled => Some(PassResult::Disabled),
        PassTimestampSupport::Unsupported => Some(PassResult::Unsupported),
        PassTimestampSupport::InvalidPeriod => Some(PassResult::Invalid),
        PassTimestampSupport::Available { .. } => {
          if encoder.enable_pass_timestamps(graphics) {
            None
          } else {
            Some(PassResult::Exhausted)
          }
        }
      };

      #[cfg(feature = "profiling-gpu-detail")]
      if state.owner.selection.detailed(Stream::Gpu) {
        encoder.enable_draw_timestamps();
      }
      return Some(Self {
        session: state.session,
        frame,
        thread: state.producer.thread(),
        submitted: Timestamp(0),
        number: 0,
        labels: std::array::from_fn(|_| None),
        count: 0,
        #[cfg(feature = "profiling-gpu-detail")]
        draw_support: state
          .owner
          .selection
          .detailed(Stream::Gpu)
          .then(|| draw_support(graphics)),
        unavailable,
        readback: None,
      });
    })
    .flatten();
  }

  /// Keep names in query order. Additional passes still render normally.
  ///
  /// # Arguments
  /// - `label` - Optional shared name retained until the pass result is
  ///   collected.
  pub(crate) fn pass(&mut self, label: Option<Arc<str>>) {
    if let Some(slot) = self.labels.get_mut(self.count) {
      *slot = label;
    } else {
      with_state(|state| {
        if state.session == self.session {
          let time = state.now();
          state.producer.report_loss(Stream::Gpu, time);
        }
      });
    }
    self.count += 1;
  }

  /// Hand off only after queue submission. A stale encoder has no right
  /// to publish results to a new recording on the same thread.
  ///
  /// # Arguments
  /// - `readback` - Asynchronous timestamp batch, absent when queries were
  ///   unavailable.
  pub(crate) fn submit(mut self, readback: Option<Readback>) {
    if self.count == 0 {
      return;
    }
    with_state(|state| {
      if state.session != self.session {
        return;
      }
      self.submitted = state.now();
      let Some(sender) = &mut state.sender else {
        return;
      };
      self.number = state.submission;
      self.readback = readback;
      let count = self.count.min(PASSES);
      if !sender.enqueue(self) {
        let time = state.now();
        for _ in 0..count {
          state.producer.report_loss(Stream::Gpu, time);
        }
      }
    });
  }

  /// Retire a batch once, even if completion arrives during the final drain.
  ///
  /// # Arguments
  /// - `expire` - Whether to mark unfinished work as timed out.
  /// - `receive` - Consumer receiving the terminal pass and draw results.
  ///
  /// # Returns
  /// True after delivery, false while the query batch is still pending.
  fn collect(
    &mut self,
    expire: bool,
    receive: &mut dyn FnMut(GpuPass),
  ) -> bool {
    let mut durations = [None; PASSES];
    let unavailable = if let Some(reason) = self.unavailable {
      Some(reason)
    } else if expire {
      Some(PassResult::TimedOut)
    } else {
      match self
        .readback
        .as_mut()
        .map(|batch| batch.poll(&mut durations))
      {
        Some(Progress::Ready) => None,
        Some(Progress::Pending) => return false,
        Some(Progress::Lost) | None => Some(PassResult::Lost),
      }
    };
    #[cfg(feature = "profiling-gpu-detail")]
    let mut draw_times = [None; DRAWS];
    #[cfg(feature = "profiling-gpu-detail")]
    if unavailable.is_none() {
      if let Some(batch) = &self.readback {
        batch.read_draws(&mut draw_times);
      }
    }

    #[cfg(feature = "profiling-gpu-detail")]
    let mut remaining = draw_times.as_slice();
    for (index, duration) in durations.into_iter().take(self.count).enumerate()
    {
      let label = self.labels[index]
        .as_deref()
        .filter(|name| name.len() <= 256 && !name.trim().is_empty())
        .unwrap_or("unnamed");
      let result = unavailable.unwrap_or(match duration {
        Some(duration_ns) => PassResult::Measured { duration_ns },
        None => PassResult::Invalid,
      });

      let pass = GpuPass {
        draw: None,
        exhausted_draws: 0,
        session: self.session,
        frame: self.frame,
        submission: self.number,
        pass: index + 1,
        label: label.to_owned(),
        #[cfg(feature = "profiling-gpu-detail")]
        draw_support: self.draw_support,
        #[cfg(not(feature = "profiling-gpu-detail"))]
        draw_support: None,
        result,
        thread: self.thread,
        submitted: self.submitted,
      };

      #[cfg(feature = "profiling-gpu-detail")]
      let mut pass = pass;
      #[cfg(feature = "profiling-gpu-detail")]
      if let Some(batch) = &self.readback {
        publish_draws(
          &mut pass,
          batch.draw_count(index),
          &mut remaining,
          unavailable,
          receive,
        );
      }

      receive(pass);
    }

    return true;
  }
}

impl Sender {
  /// Count before sending so a fast consumer cannot underflow the gauge.
  ///
  /// # Arguments
  /// - `batch` - Submitted batch to transfer to the device worker.
  ///
  /// # Returns
  /// True if the queue accepted the batch, false if full or disconnected.
  fn enqueue(&self, batch: Submission) -> bool {
    let count = batch.count.min(PASSES);
    self.pending.fetch_add(count, Ordering::Relaxed);
    if self.queue.try_send(batch).is_err() {
      self.pending.fetch_sub(count, Ordering::Relaxed);
      return false;
    }
    return true;
  }
}

impl GpuSource for Source {
  fn poll(&mut self, expire: bool, receive: &mut dyn FnMut(GpuPass)) -> bool {
    // Bound each visit, including when unsupported devices produce an
    // uninterrupted stream of immediately available status reports.
    for _ in 0..SUBMISSIONS {
      let Ok(mut batch) = self.queue.try_recv() else {
        break;
      };
      if self.batches.len() == SUBMISSIONS {
        batch.unavailable = Some(PassResult::Exhausted);
        batch.collect(expire, receive);
        self
          .pending
          .fetch_sub(batch.count.min(PASSES), Ordering::Relaxed);
      } else {
        self.batches.push(batch);
      }
    }
    self.batches.retain_mut(|batch| {
      if !batch.collect(expire, receive) {
        return true;
      }
      self
        .pending
        .fetch_sub(batch.count.min(PASSES), Ordering::Relaxed);
      return false;
    });
    return !self.batches.is_empty();
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// A submission with one named pass and no physical device.
  ///
  /// # Arguments
  /// - `number` - Submission identifier for this test batch.
  /// - `unavailable` - Optional device status to report without a physical
  ///   readback.
  ///
  /// # Returns
  /// A synthetic single-pass submission with the requested status.
  fn submission(number: u64, unavailable: Option<PassResult>) -> Submission {
    let mut batch = Submission {
      session: SessionId(44),
      frame: FrameId(7),
      thread: ThreadId(1),
      submitted: Timestamp(100),
      number,
      labels: std::array::from_fn(|_| None),
      count: 0,
      #[cfg(feature = "profiling-gpu-detail")]
      draw_support: Some(lambda_profiler::DrawSupport::Unsupported),
      unavailable,
      readback: None,
    };
    batch.pass(Some(Arc::from("offscreen-pass")));
    return batch;
  }

  /// One missing pair cannot affect its neighbors. The second pass
  /// restarts numbering while consuming the same finite array.
  #[cfg(feature = "profiling-gpu-detail")]
  #[test]
  fn draw_positions_survive_gaps_and_exhaustion() {
    let mut batch = submission(4, None);
    batch.draw_support = Some(lambda_profiler::DrawSupport::Available);
    let mut parent = None;
    batch.collect(true, &mut |pass| parent = Some(pass));
    let mut parent = parent.unwrap();
    parent.result = PassResult::Measured { duration_ns: 70 };
    let mut remaining = [Some(2), None, Some(4), Some(5)].as_slice();
    let mut records = Vec::new();
    publish_draws(&mut parent, 3, &mut remaining, None, &mut |draw| {
      records.push(draw)
    });
    assert_eq!(parent.exhausted_draws, 0);
    assert_eq!(records[1].result, PassResult::Invalid);
    assert_eq!(records[2].draw, Some(3));
    assert_eq!(records[2].result, PassResult::Measured { duration_ns: 4 });
    parent.pass = 2;
    publish_draws(
      &mut parent,
      3,
      &mut remaining,
      Some(PassResult::TimedOut),
      &mut |draw| records.push(draw),
    );
    assert_eq!(records.len(), 4);
    assert_eq!(records[3].draw, Some(1));
    assert_eq!(records[3].pass, 2);
    assert_eq!(records[3].result, PassResult::TimedOut);
    assert_eq!(parent.exhausted_draws, 2);
    assert_eq!(parent.result, PassResult::Measured { duration_ns: 70 });
  }

  /// A paused worker cannot block rendering or leave a phantom pending count.
  #[test]
  fn bounded_queue_reports_pending_and_recovers_after_saturation() {
    let (sender, mut source) = channel();
    for number in 1..=SUBMISSIONS {
      assert!(
        sender.enqueue(submission(number as u64, Some(PassResult::Exhausted)))
      );
    }
    assert!(!sender.enqueue(submission(99, None)));
    assert_eq!(sender.pending.load(Ordering::Relaxed), SUBMISSIONS);
    let mut results = Vec::new();
    assert!(!source.poll(false, &mut |pass| results.push(pass)));
    assert_eq!(results.len(), SUBMISSIONS);
    assert_eq!(sender.pending.load(Ordering::Relaxed), 0);
    for (index, pass) in results.iter().enumerate() {
      assert_eq!(pass.session, SessionId(44));
      assert_eq!(pass.frame, FrameId(7));
      assert_eq!(pass.submission, index as u64 + 1);
      assert_eq!(pass.pass, 1);
      assert_eq!(pass.result, PassResult::Exhausted);
      #[cfg(feature = "profiling-gpu-detail")]
      assert_eq!(
        pass.draw_support,
        Some(lambda_profiler::DrawSupport::Unsupported)
      );
    }
    assert!(sender.enqueue(submission(100, None)));
    assert!(!source.poll(false, &mut |pass| results.push(pass)));
    assert_eq!(results.last().unwrap().result, PassResult::Lost);
  }

  /// Cancellation preserves terminal capability reports and expires only
  /// outstanding measurements. A second drain cannot send duplicates.
  #[test]
  fn expiration_distinguishes_unavailable_and_unfinished_passes() {
    let (sender, mut source) = channel();
    assert!(sender.enqueue(submission(1, Some(PassResult::Unsupported))));
    assert!(sender.enqueue(submission(2, None)));
    let mut results = Vec::new();
    assert!(!source.poll(true, &mut |pass| results.push(pass.result)));
    assert!(!source.poll(true, &mut |pass| results.push(pass.result)));
    assert_eq!(results, [PassResult::Unsupported, PassResult::TimedOut]);
    assert_eq!(sender.pending.load(Ordering::Relaxed), 0);
  }
}
