//! One ordered writer owns all capture files and their completed descriptors.

use std::{
  sync::mpsc::TrySendError,
  thread::JoinHandle,
};

use super::{
  sync_channel,
  write_window,
  BTreeMap,
  Entry,
  Output,
  PathBuf,
  Receiver,
  RecorderError,
  Request,
  SessionError,
  Summary,
  SyncSender,
  ThreadId,
  Timestamp,
  VecDeque,
  Window,
};
use crate::{
  recording::{
    loss,
    spawn_worker,
  },
  CaptureEntry,
  Gap,
  Stream,
};

/// Bound the number of frozen parts retained during a storage stall.
const WAITING: usize = 8;

/// Immutable input for one explicit save or automatic part.
struct Job {
  /// Directory numbered in submission order.
  directory: PathBuf,
  /// Definitions and coverage at the time the part was sealed.
  summary: Summary,
  /// Producer labels frozen with this window.
  names: BTreeMap<ThreadId, String>,
  /// Observations limited to one history buffer.
  items: VecDeque<Entry>,
  /// Bounds and links to earlier parts, if any.
  window: Window,
  /// Explicit completion handle, absent for automatic recordings.
  request: Option<Request>,
}

/// Completed files remain available even when a later part fails.
#[derive(Default)]
pub(in crate::recording) struct Catalog {
  /// Successfully published descriptors sorted by session time at shutdown.
  pub(in crate::recording) entries: Vec<CaptureEntry>,
  /// First automatic failure. Later parts cannot link across a failed write.
  pub(in crate::recording) error: Option<SessionError>,
}

/// Single consumer endpoint shared by explicit saves and automatic captures.
pub(super) struct Writer {
  /// Last accepted part number, including explicit saves.
  pub(super) number: u64,
  /// Bounded handoff to the session worker.
  queue: SyncSender<Box<Job>>,
  /// Joined only after the consumer has drained the last producer.
  worker: JoinHandle<Catalog>,
  /// Observations rejected while the worker was unavailable.
  losses: Vec<Gap>,
}

impl Writer {
  /// Start the storage worker before the measured interval.
  ///
  /// # Arguments
  /// - `heap` - Wait for heap accounting isolation before returning.
  ///
  /// # Returns
  /// A bounded queue and the worker that owns its catalog.
  ///
  /// # Errors
  /// Reports failure to start the worker.
  pub(super) fn prepare(heap: bool) -> Result<Self, SessionError> {
    let (queue, jobs) = sync_channel(WAITING);
    let worker = spawn_worker("lambda-capture", heap, move || {
      return publish(jobs);
    })
    .map_err(SessionError::Recorder)?;

    return Ok(Self {
      number: 0,
      queue,
      worker,
      losses: Vec::new(),
    });
  }

  /// Transfer a frozen window without waiting for disk or earlier jobs.
  ///
  /// # Arguments
  /// - `output` - Recording root, summary and registered thread names.
  /// - `items` - Bounded observations owned by the window.
  /// - `window` - Clipped interval and automatic links.
  /// - `request` - Explicit completion, if a caller requested the save.
  ///
  /// # Returns
  /// Success once the job has a permanent sequence number.
  ///
  /// # Errors
  /// Returns the completion and failure on a registry or queue error.
  pub(super) fn submit(
    &mut self,
    output: Output<'_>,
    items: VecDeque<Entry>,
    window: Window,
    request: Option<Request>,
  ) -> Result<(), (Option<Request>, SessionError)> {
    let Ok(names) = output.names.lock().map(|names| names.clone()) else {
      return Err((
        request,
        SessionError::Invalid("thread registry unavailable"),
      ));
    };
    let number = self.number + 1;
    let directory = output
      .root
      .join(output.summary.session.0.to_string())
      .join("captures")
      .join(number.to_string());
    let job = Box::new(Job {
      directory,
      summary: output.summary.clone(),
      names,
      items,
      window,
      request,
    });
    if let Err(rejected) = self.queue.try_send(job) {
      let (job, cause) = match rejected {
        TrySendError::Full(job) => (
          job,
          SessionError::Invalid(
            "capture writer queue full, reduce detail or save less often",
          ),
        ),
        TrySendError::Disconnected(job) => {
          (job, SessionError::Recorder(RecorderError::ConsumerFailed))
        }
      };
      for item in job.items {
        let time = Timestamp(item.time());
        let (thread, stream) = match item {
          Entry::Host(thread, event, _) => (thread, event.stream),
          Entry::Device(pass) => (pass.thread, Stream::Gpu),
        };
        loss::record(
          &mut self.losses,
          Gap {
            thread,
            stream,
            first: time,
            last: time,
            count: 1,
            reason: None,
          },
        );
      }
      return Err((job.request, cause));
    }
    self.number = number;
    return Ok(());
  }

  /// Close admission and drain every accepted window in order.
  ///
  /// # Arguments
  /// - `summary` - Final recording receiving any rejected observations.
  ///
  /// # Returns
  /// Completed files and any automatic storage failure.
  ///
  /// # Errors
  /// Reports a worker panic during publication.
  pub(super) fn finish(
    self,
    summary: &mut Summary,
  ) -> Result<Catalog, SessionError> {
    drop(self.queue);
    for gap in self.losses {
      loss::record(&mut summary.gaps, gap);
    }
    let mut catalog = self
      .worker
      .join()
      .map_err(|_| SessionError::Recorder(RecorderError::ConsumerFailed))?;
    catalog.entries.sort_by_key(|entry| entry.start_ns);
    return Ok(catalog);
  }
}

/// Publish in order so a linked part can never precede its predecessor.
///
/// # Arguments
/// - `jobs` - Frozen saves until the recorder closes admission.
///
/// # Returns
/// The catalog of completed writes and the first automatic failure.
fn publish(jobs: Receiver<Box<Job>>) -> Catalog {
  #[cfg(test)]
  assert!(crate::recording::is_recorder_thread());
  let mut catalog = Catalog::default();
  for job in jobs {
    if job.request.is_none() && catalog.error.is_some() {
      continue;
    }
    let result = write_window(
      &mut catalog.entries,
      &job.directory,
      job.summary,
      &job.names,
      job.items,
      job.window,
    );
    if let Some(request) = job.request {
      request.complete(result);
    } else if let Err(error) = result {
      catalog.error = Some(error);
    }
  }
  return catalog;
}

#[cfg(test)]
mod tests {
  use std::time::Duration;

  use super::{
    super::{
      History,
      HistoryLimits,
      Hitch,
      HitchBasis,
      SessionClock,
    },
    *,
  };
  use crate::{
    event::{
      Event,
      Payload,
    },
    FrameId,
    MetricId,
  };

  /// Stalled storage must leave collection running, reject overflow with
  /// exact timestamps and drain accepted parts on the isolated heap worker.
  #[test]
  fn stalled_storage_keeps_collecting_and_preserves_accepted_parts() {
    let root = std::env::temp_dir()
      .join(format!("lambda-stalled-parts-{}", std::process::id()));
    let mut summary = Summary::read(
      include_bytes!("../../../tests/fixtures/summary.json").as_slice(),
    )
    .unwrap();
    let names = Default::default();
    let output = Output {
      root: &root,
      summary: &summary,
      names: &names,
      gpu_enabled: false,
    };
    let (mut history, handle) = History::prepare(
      HistoryLimits {
        duration: Duration::from_secs(1),
        bytes: 4096,
      },
      1,
      SessionClock::new(None),
      true,
    )
    .unwrap();

    // Withhold delivery until collection has filled the entire queue.
    let (queue, waiting) = sync_channel(2);
    let delivery = std::mem::replace(&mut history.writer.queue, queue);
    history.trigger(
      Hitch {
        frame: FrameId(1),
        at_ns: 1,
        interval_ns: 1,
        measured_ns: 1,
        threshold_ns: 1,
        basis: HitchBasis::Interval,
        tail_ns: 100,
      },
      output,
    );
    for time in 1..=5 {
      history.event(
        ThreadId(1),
        Event {
          time: Timestamp(time),
          metric: MetricId(3),
          frame: Some(FrameId(1)),
          payload: Payload::Scope {
            id: crate::ScopeId(time),
            parent: None,
            start: Timestamp(time - 1),
            child_count: 0,
            component: None,
          },
          stream: Stream::Application,
        },
        output,
      );
    }
    assert_eq!(history.writer.number, 2);
    assert_eq!(history.entries.back().unwrap().time(), 5);
    assert_eq!(history.writer.losses.len(), 1);
    assert_eq!(history.writer.losses[0].first, Timestamp(3));

    while handle.clock.elapsed_ns() <= 5 {
      std::thread::yield_now();
    }
    let save = handle.save_recent().unwrap();
    history.poll(6, false, true, output);
    assert!(save.is_finished());
    assert!(save.wait().unwrap_err().to_string().contains("queue full"));

    history.writer.queue = delivery;
    for job in waiting {
      history.writer.queue.send(job).unwrap();
    }

    let catalog = history.finish(&mut summary).unwrap();
    assert_eq!(catalog.entries.len(), 2);
    assert!(catalog.error.unwrap().to_string().contains("queue full"));
    assert_eq!(summary.gaps[0].last, Timestamp(3));
    assert_eq!(summary.gaps[0].count, 1);
    assert_eq!(summary.gaps[1].first, Timestamp(5));
    std::fs::remove_dir_all(root).unwrap();
  }
}
