//! Exercise startup and frame dispatch without creating a window.

use std::{
  cell::RefCell,
  rc::Rc,
};

use super::{
  fixed_step::{
    Entry,
    Lifecycle,
  },
  *,
};
use crate::{
  render::{
    command::RenderCommand,
    RenderContext,
  },
  time::{
    FixedStepReport,
    FixedStepScheduler,
    FixedStepSchedulerBuilder,
    TickRetention,
  },
};

/// Chronological callbacks shared by the test stack.
type Log = Rc<RefCell<Vec<(usize, &'static str)>>>;

/// A component that can opt in or decline without changing its type.
struct Probe {
  /// Position used to compare event order.
  index: usize,
  /// All calls across participating and ordinary components.
  log: Log,
  /// Clock supplied to the first factory invocation.
  clock: RefCell<Result<Option<FixedStepScheduler>, String>>,
  /// Fail the next variable update before time is credited.
  fail_update: bool,
  /// One-based lifetime tick to fail, or zero for success.
  fail_tick: usize,
  /// Number of callbacks already started.
  ticks: usize,
  /// Optional real work to attribute to each tick.
  #[cfg(all(feature = "physics-2d", feature = "profiling-physics"))]
  world: Option<crate::physics::PhysicsWorld2D>,
}

impl Probe {
  /// Create a probe with a fresh clock or ordinary dispatch.
  ///
  /// # Arguments
  /// - `log` - Shared trace of callback order.
  /// - `index` - Component position.
  /// - `millis` - Tick length in milliseconds, zero for no clock.
  ///
  /// # Returns
  /// A probe with no injected failures.
  fn new(log: &Log, index: usize, millis: u64) -> Self {
    let clock = (millis > 0).then(|| {
      return FixedStepSchedulerBuilder::new(Duration::from_millis(millis))
        .build()
        .unwrap();
    });
    return Self {
      index,
      log: log.clone(),
      clock: RefCell::new(Ok(clock)),
      fail_update: false,
      fail_tick: 0,
      ticks: 0,
      #[cfg(all(feature = "physics-2d", feature = "profiling-physics"))]
      world: None,
    };
  }
}

impl Component<ComponentResult, String> for Probe {
  /// Supply the configured clock exactly once.
  ///
  /// # Returns
  /// The optional preconfigured clock.
  ///
  /// # Errors
  /// Returns an injected setup failure or a duplicate request error.
  fn create_fixed_step_scheduler(
    &self,
  ) -> Result<Option<FixedStepScheduler>, String> {
    self.log.borrow_mut().push((self.index, "setup"));
    return self.clock.replace(Err("repeated setup".into()));
  }

  /// Record the ordinary update.
  ///
  /// # Arguments
  /// - `_elapsed` - Full frame duration.
  ///
  /// # Returns
  /// Success when the update may proceed.
  ///
  /// # Errors
  /// Reports an injected one-shot failure.
  fn on_update(
    &mut self,
    _elapsed: &Duration,
  ) -> Result<ComponentResult, String> {
    self.log.borrow_mut().push((self.index, "update"));
    if std::mem::take(&mut self.fail_update) {
      return Err("update error".into());
    }
    return Ok(ComponentResult::Success);
  }

  /// Record a started tick.
  ///
  /// # Arguments
  /// - `_interval` - Configured tick duration.
  ///
  /// # Returns
  /// Success after a simulated mutation.
  ///
  /// # Errors
  /// Fails at the requested tick.
  fn on_fixed_update(&mut self, _interval: Duration) -> Result<(), String> {
    self.log.borrow_mut().push((self.index, "tick"));
    self.ticks += 1;
    #[cfg(all(feature = "physics-2d", feature = "profiling-physics"))]
    if let Some(world) = &mut self.world {
      world.step();
    }
    if self.ticks == self.fail_tick {
      return Err("tick error".into());
    }
    return Ok(());
  }

  /// Record successful advances, including idle frames.
  ///
  /// # Arguments
  /// - `_report` - Final accounting for this advance.
  fn on_fixed_step_report(&mut self, _report: FixedStepReport) {
    self.log.borrow_mut().push((self.index, "report"));
  }

  /// Stand in for a native attachment.
  ///
  /// # Arguments
  /// - `_context` - Unused render state.
  ///
  /// # Returns
  /// Success without resource creation.
  ///
  /// # Errors
  /// Never fails.
  fn on_attach(
    &mut self,
    _context: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    return Ok(ComponentResult::Success);
  }

  /// Stand in for native resource cleanup.
  ///
  /// # Arguments
  /// - `_context` - Unused render state.
  ///
  /// # Returns
  /// Success without resource destruction.
  ///
  /// # Errors
  /// Never fails.
  fn on_detach(
    &mut self,
    _context: &mut RenderContext,
  ) -> Result<ComponentResult, String> {
    return Ok(ComponentResult::Success);
  }

  /// Supply an empty draw list.
  ///
  /// # Arguments
  /// - `_context` - Unused render state.
  ///
  /// # Returns
  /// No commands.
  fn on_render(&mut self, _context: &mut RenderContext) -> Vec<RenderCommand> {
    return Vec::new();
  }
}

/// Run an update and capture actual draw eligibility and diagnostics.
///
/// # Arguments
/// - `entries` - Initialized components in stack order.
/// - `log` - Destination for permitted draws.
/// - `millis` - Measured frame duration in milliseconds.
///
/// # Returns
/// Failures in dispatch order.
fn frame(entries: &mut [Entry], log: &Log, millis: u64) -> Vec<String> {
  let mut errors = Vec::new();
  FrameLoop::new(EventLoopPolicy::Poll).run_frame(
    entries,
    &Duration::from_millis(millis),
    #[cfg(feature = "profiling-runtime")]
    &crate::profiling::RuntimeFrame::begin(None, EventLoopPolicy::Poll),
    #[cfg(feature = "profiling-render-detail")]
    None,
    |index, _| log.borrow_mut().push((index, "render")),
    |error| errors.push(error),
  );
  return errors;
}

/// Ensure mixed stacks retain direct dispatch and fractional time on resume.
#[test]
fn one_clock_per_participant() {
  let log = Log::default();
  let mut entries: Vec<Entry> = vec![
    Box::new(Probe::new(&log, 0, 10)),
    Box::new(Probe::new(&log, 1, 0)),
    Box::new(Probe::new(&log, 2, 20)),
  ];
  let ordinary = std::ptr::from_ref(entries[1].as_ref()).cast::<()>();
  let mut lifecycle = Lifecycle::default();
  for elapsed in [25, 5] {
    assert!(lifecycle.resume(
      &mut entries,
      || {},
      |_, _| Ok(ComponentResult::Success),
      |error| panic!("{error}")
    ));
    assert!(frame(&mut entries, &log, elapsed).is_empty());
  }
  assert_eq!(
    ordinary,
    std::ptr::from_ref(entries[1].as_ref()).cast::<()>()
  );
  assert_eq!(
    *log.borrow(),
    [
      (0, "setup"),
      (1, "setup"),
      (2, "setup"),
      (0, "update"),
      (0, "tick"),
      (0, "tick"),
      (0, "report"),
      (0, "render"),
      (1, "update"),
      (1, "render"),
      (2, "update"),
      (2, "tick"),
      (2, "report"),
      (2, "render"),
      (0, "update"),
      (0, "tick"),
      (0, "report"),
      (0, "render"),
      (1, "update"),
      (1, "render"),
      (2, "update"),
      (2, "report"),
      (2, "render"),
    ]
  );
}

/// A factory failure blocks frames without losing ownership or the first error.
#[test]
fn startup_failure_keeps_all_attached_entries() {
  let log = Log::default();
  let broken = Probe::new(&log, 1, 0);
  *broken.clock.borrow_mut() = Err("bad clock".into());
  let mut entries: Vec<Entry> = vec![
    Box::new(Probe::new(&log, 0, 10)),
    Box::new(broken),
    Box::new(Probe::new(&log, 2, 0)),
  ];
  let mut lifecycle = Lifecycle::default();
  let mut first = None;
  let mut record = |error| {
    first.get_or_insert(error);
  };
  assert!(!lifecycle.resume(
    &mut entries,
    || {},
    |_, _| Ok(ComponentResult::Success),
    &mut record
  ));
  assert_eq!(entries.len(), 3);

  let mut detached = Vec::new();
  for _ in 0..2 {
    lifecycle.detach(
      |index| {
        detached.push(index);
        return Err("detach failed".into());
      },
      &mut record,
    );
  }
  assert_eq!(detached, [0, 1, 2]);
  assert_eq!(first.unwrap(), "Component 1 clock setup failed: bad clock");
}

/// Reject failed frames without crediting time, drawing or blocking siblings.
#[test]
fn failures_are_local_and_contextual() {
  let log = Log::default();
  let mut update = Probe::new(&log, 0, 10);
  update.fail_update = true;
  let mut tick = Probe::new(&log, 1, 10);
  tick.fail_tick = 2;
  let overflow = Probe::new(&log, 2, 0);
  let mut clock = FixedStepSchedulerBuilder::new(Duration::from_nanos(1))
    .with_max_ticks_per_update(1)
    .with_retention(TickRetention::KeepAll)
    .build()
    .unwrap();
  clock.advance(Duration::MAX, |_| Ok::<_, ()>(())).unwrap();
  *overflow.clock.borrow_mut() = Ok(Some(clock));
  let mut entries: Vec<Entry> = vec![
    Box::new(update),
    Box::new(tick),
    Box::new(overflow),
    Box::new(Probe::new(&log, 3, 0)),
  ];
  assert!(Lifecycle::default().resume(
    &mut entries,
    || {},
    |_, _| Ok(ComponentResult::Success),
    |error| panic!("{error}")
  ));
  log.borrow_mut().clear();

  let errors = frame(&mut entries, &log, 40);
  assert_eq!(errors.len(), 3);
  assert!(errors[0].contains("Component 0 on_update failed"));
  assert!(errors[1].contains("Component 1 advance failed: fixed tick 2"));
  assert!(errors[1].contains("completed: 1"));
  assert!(errors[2].contains("Component 2 advance failed: cannot add"));
  assert_eq!(
    *log.borrow(),
    [
      (0, "update"),
      (1, "update"),
      (1, "tick"),
      (1, "tick"),
      (2, "update"),
      (3, "update"),
      (3, "render")
    ]
  );

  log.borrow_mut().clear();
  assert!(frame(&mut entries, &log, 0).is_empty());
  assert!(!log.borrow().contains(&(0, "tick")));
  assert!(log.borrow().contains(&(2, "tick")));
}

/// A zero-area surface suppresses drawing alone. Offscreen work continues.
#[test]
fn fixed_ticks_do_not_spend_extra_frames() {
  let log = Log::default();
  let mut entries: Vec<Entry> = vec![
    Box::new(Probe::new(&log, 0, 10)),
    Box::new(Probe::new(&log, 1, 0)),
  ];
  assert!(Lifecycle::default().resume(
    &mut entries,
    || {},
    |_, _| Ok(ComponentResult::Success),
    |error| panic!("{error}")
  ));
  let presentation = Presentation {
    zero_sized: true,
    ..Default::default()
  };
  let mut limit = NonZeroU64::new(1);
  let mut draws = Vec::new();
  FrameLoop::new(EventLoopPolicy::Wait).run_frame(
    &mut entries,
    &Duration::from_secs(1),
    #[cfg(feature = "profiling-runtime")]
    &crate::profiling::RuntimeFrame::begin(None, EventLoopPolicy::Wait),
    #[cfg(feature = "profiling-render-detail")]
    None,
    |index, _| {
      if presentation.should_render(index == 0, Instant::now()) {
        draws.push(index);
      }
    },
    |error| panic!("{error}"),
  );
  assert_eq!(draws, [1]);
  assert_eq!(
    log
      .borrow()
      .iter()
      .filter(|entry| **entry == (0, "tick"))
      .count(),
    4
  );
  assert!(log.borrow().contains(&(0, "report")));
  assert!(finish_frame(&mut limit));
}

/// Verify real steps stay in their owning frame even on callback failure.
#[cfg(all(feature = "physics-2d", feature = "profiling-physics"))]
#[test]
fn scheduled_physics_frames() {
  use std::{
    fs,
    process::Command,
  };

  use crate::profiling::{
    ProfileStream,
    ProfilerBuilder,
    RuntimeFrame,
  };

  // The recording slot is process-wide. Run this test in isolation.
  const CHILD: &str = "LAMBDA_TEST_SCHEDULED_PHYSICS";
  if std::env::var_os(CHILD).is_none() {
    let output = Command::new(std::env::current_exe().unwrap())
      .args(["scheduled_physics_frames", "--nocapture"])
      .env(CHILD, "1")
      .output()
      .unwrap();
    assert!(
      output.status.success()
        && String::from_utf8_lossy(&output.stdout)
          .contains("verified scheduled frames"),
      "{output:?}"
    );
    return;
  }

  let root =
    std::env::temp_dir().join(format!("lambda-ticks-{}", std::process::id()));
  let builder = ProfilerBuilder::new()
    .with_streams(&[
      ProfileStream::Physics,
      #[cfg(feature = "profiling-runtime")]
      ProfileStream::Runtime,
    ])
    .with_output_directory(&root);
  #[cfg(feature = "profiling-physics-detail")]
  let builder = builder.with_detail(&[ProfileStream::Physics]);
  let profiler = builder.build().unwrap();
  let log = Log::default();
  let mut solver = Probe::new(&log, 1, 20);
  solver.world = Some(
    crate::physics::PhysicsWorld2DBuilder::new()
      .with_timestep_seconds(0.02)
      .with_substeps(4)
      .build()
      .unwrap(),
  );
  solver.fail_tick = 5;
  let empty = Probe::new(&log, 2, 0);
  *empty.clock.borrow_mut() = Ok(Some(
    FixedStepSchedulerBuilder::new(Duration::from_millis(20))
      .with_retention(TickRetention::KeepAll)
      .build()
      .unwrap(),
  ));
  let mut entries: Vec<Entry> = vec![
    Box::new(Probe::new(&log, 0, 0)),
    Box::new(solver),
    Box::new(empty),
  ];
  assert!(Lifecycle::default().resume(
    &mut entries,
    || {},
    |_, _| Ok(ComponentResult::Success),
    |error| panic!("{error}")
  ));
  let recording = profiler.start().unwrap();
  let mut draws = Vec::new();
  let mut errors = Vec::new();
  for millis in [205, 0, 15] {
    let guard = RuntimeFrame::begin(Some(&profiler), EventLoopPolicy::Poll);
    FrameLoop::new(EventLoopPolicy::Poll).run_frame(
      &mut entries,
      &Duration::from_millis(millis),
      #[cfg(feature = "profiling-runtime")]
      &guard,
      #[cfg(feature = "profiling-render-detail")]
      None,
      |index, _| draws.push(index),
      |error| errors.push(error),
    );
    drop(guard);
  }
  assert_eq!(draws, [0, 1, 2, 0, 1, 2, 0, 2]);
  assert_eq!(errors.len(), 1);
  assert!(errors[0].contains("tick error"));
  assert_eq!(
    log
      .borrow()
      .iter()
      .filter(|entry| **entry == (2, "tick"))
      .count(),
    11
  );
  let directory = recording.stop().unwrap().wait().unwrap();
  let trace: serde_json::Value = serde_json::from_reader(
    fs::File::open(directory.join("trace.json")).unwrap(),
  )
  .unwrap();
  let events = trace["traceEvents"].as_array().unwrap();
  for (frame, count) in [(1, 4), (2, 0), (3, 1)] {
    let named = |name: &str| {
      events
        .iter()
        .filter(|event| {
          event["lambda"]["frame"] == frame && event["name"] == name
        })
        .collect::<Vec<_>>()
    };
    let steps = named("physics.step");
    assert_eq!(steps.len(), count);
    assert_eq!(
      named("physics.substep").len(),
      if cfg!(feature = "profiling-physics-detail") {
        count * 4
      } else {
        0
      }
    );
    let updates = named("runtime.component.update");
    if cfg!(feature = "profiling-runtime") {
      assert_eq!(updates.len(), 3);
      for component in 1..=3 {
        let update = updates
          .iter()
          .find(|event| event["lambda"]["component"] == component)
          .unwrap();
        assert!(update["dur"].is_number());
        if component == 2 {
          assert!(steps
            .iter()
            .all(|step| step["lambda"]["parent"] == update["lambda"]["scope"]));
        }
      }
    } else {
      assert!(updates.is_empty());
    }
  }
  fs::remove_dir_all(root).unwrap();
  println!("verified scheduled frames");
}
