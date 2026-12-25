//! Exercise every subset in its own process, including the all-off control.
//! Only the selected subprocess routes global traffic through the wrapper.

#![allow(clippy::needless_return)]

use std::{
  alloc::{
    GlobalAlloc,
    Layout,
    System,
  },
  fs,
  hint::black_box,
  process::{
    Command,
    Stdio,
  },
  sync::atomic::{
    AtomicBool,
    Ordering,
  },
  thread,
  time::{
    Duration,
    Instant,
  },
};

use lambda::profiling::{
  self,
  AllocationStackPolicy,
  AllocationStackStatus,
  ProcessMemoryStatus,
  ProfileSnapshot,
  ProfileStream,
  Profiler,
  ProfilerBuilder,
  ProfilingAllocator,
  SnapshotWindow,
  StreamStatus,
};
use serde_json::{
  json,
  Value,
};

const CHILD: &str = "LAMBDA_TEST_MEMORY_SELECTION";
const STREAMS: [ProfileStream; 4] = [
  ProfileStream::Resources,
  ProfileStream::Allocations,
  ProfileStream::AllocationScopes,
  ProfileStream::AllocationStacks,
];

static ENABLED: AtomicBool = AtomicBool::new(false);
static WRAPPED: ProfilingAllocator<System> = ProfilingAllocator::new(System);

#[global_allocator]
static ROUTER: TestAllocator = TestAllocator;

/// Preserve the system allocator in the parent and missing-wrapper tests.
struct TestAllocator;

impl TestAllocator {
  /// Both paths use System, including for storage that predates activation.
  ///
  /// # Returns
  /// The profiling wrapper when enabled, otherwise the underlying system
  /// allocator.
  fn selected(&self) -> &'static dyn GlobalAlloc {
    if ENABLED.load(Ordering::Relaxed) {
      return &WRAPPED;
    }
    return &System;
  }
}

// SAFETY: Forward each operation with the original pointer and layout to
// System, directly or through the transparent wrapper, without allocating.
unsafe impl GlobalAlloc for TestAllocator {
  unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
    return unsafe { self.selected().alloc(layout) };
  }

  unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
    return unsafe { self.selected().alloc_zeroed(layout) };
  }

  unsafe fn realloc(
    &self,
    pointer: *mut u8,
    layout: Layout,
    size: usize,
  ) -> *mut u8 {
    return unsafe { self.selected().realloc(pointer, layout, size) };
  }

  unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
    unsafe { self.selected().dealloc(pointer, layout) };
  }
}

/// Wait outside allocation calls and keep the publication alive through stop.
///
/// # Arguments
/// - `profiler` - Handle publishing live memory statistics.
/// - `after` - Exclusive lower bound on the publication sequence.
/// - `resources` - Whether to wait for a positive process reading or explicit
///   lack of support.
///
/// # Returns
/// The next qualifying publication retained by the caller.
///
/// # Panics
/// If no qualifying snapshot arrives within five seconds.
fn publication(
  profiler: &Profiler,
  after: u64,
  resources: bool,
) -> ProfileSnapshot {
  let deadline = Instant::now() + Duration::from_secs(5);
  loop {
    if let Some(view) = profiler.snapshot() {
      if view.sequence() > after
        && (!resources
          || view.process_memory().is_some_and(|reading| {
            reading.bytes.is_some_and(|bytes| bytes > 0)
              || reading.status == ProcessMemoryStatus::Unsupported
          }))
      {
        return view;
      }
    }
    assert!(Instant::now() < deadline, "no new publication");
    thread::sleep(Duration::from_millis(1));
  }
}

/// Allocate through the real process router in the innermost named scope.
///
/// # Arguments
/// - `count` - Number of controlled requests to execute in the nested scope.
///
/// # Panics
/// If an allocation fails.
fn requests(count: usize) {
  let _scope = profiling::scope!("game.matrix");
  let layout = Layout::new::<[u8; 64]>();
  for _ in 0..count {
    // SAFETY: Release the successful nonzero request once with its layout.
    unsafe {
      let pointer = black_box(ROUTER.alloc(layout));
      assert!(!pointer.is_null());
      ROUTER.dealloc(pointer, layout);
    }
  }
}

/// Check stream coverage and the presence of both logical and native gauges.
///
/// # Arguments
/// - `view` - Published measurements for this scenario.
/// - `selected` - Whether the resource stream should be present.
///
/// # Panics
/// If selection, coverage or reported gauges disagree with the scenario.
fn verify_resources(view: &ProfileSnapshot, selected: bool) {
  let memory = view.process_memory();
  assert_eq!(memory.is_some(), selected);
  let partial =
    view.counter("memory.logical.partial", SnapshotWindow::Cumulative);
  assert_eq!(partial.map(|value| value.value), selected.then_some(1.0));
  if let Some(memory) = memory {
    if cfg!(any(target_os = "linux", target_os = "macos", windows)) {
      assert!(memory.bytes.is_some_and(|bytes| bytes > 0));
    } else {
      assert_eq!(memory.status, ProcessMemoryStatus::Unsupported);
    }
  }
}

/// Require exact counts even after rejecting new reads at the version bound.
///
/// # Arguments
/// - `view` - Snapshot containing the recorded heap measurements.
/// - `mask` - Bit mask selecting the independent memory streams.
/// - `pinned` - Whether the test holds enough earlier versions to limit further
///   publication.
///
/// # Returns
/// A JSON description of the observed heap measurements for comparison.
///
/// # Panics
/// If totals, attribution, stack samples or loss counts differ from
/// expectations.
fn verify_heap(view: &ProfileSnapshot, mask: u8, pinned: bool) -> Value {
  let totals = view.allocation_totals().unwrap();
  assert_eq!(totals.is_some(), mask & 2 != 0);
  if let Some(totals) = totals {
    assert_eq!((totals.allocations, totals.frees), (129, 130));
    assert_eq!((totals.allocated_bytes, totals.freed_bytes), (8256, 8768));
    assert_eq!(totals.net_bytes, -512);
    assert_eq!((totals.starting_bytes, totals.ending_bytes), (None, None));
    assert_eq!(totals.skipped, 0);
  }

  let scoped_bytes = view.allocation_scopes().unwrap().map(|mut groups| {
    let group = groups.next().unwrap();
    assert_eq!(group.scope, Some("game.matrix"));
    assert_eq!(group.allocations, 129);
    assert_eq!(group.bytes, 8256);
    assert!(groups.next().is_none());
    return group.bytes;
  });
  assert_eq!(scoped_bytes.is_some(), mask & 4 != 0);

  let samples = view.allocation_stacks().map(|report| {
    assert_eq!((report.eligible, report.selected), (129, 129));
    if lambda_platform::stack::SUPPORTED {
      assert_eq!(report.status, AllocationStackStatus::Available);
      assert_eq!(report.samples().len(), 129);
      assert!(report.samples().all(|sample| sample.bytes == 64));
    } else {
      assert_eq!(report.status, AllocationStackStatus::Unsupported);
      assert_eq!(report.unsupported, 129);
      assert_eq!(report.samples().len(), 0);
    }
    return report.samples().len();
  });
  assert_eq!(samples.is_some(), mask & 8 != 0);

  let gaps: u64 = STREAMS.iter().map(|&stream| view.dropped(stream)).sum();
  assert_eq!(gaps, 0);

  return json!({
    "mask": mask, "resources": view.process_memory().is_some(),
    "totals": totals.map(|value| value.allocations),
    "scoped_bytes": scoped_bytes, "samples": samples, "pinned": pinned,
    "gaps": gaps,
  });
}

/// The missing-wrapper case requests all four streams on an unwrapped process.
///
/// # Arguments
/// - `mask` - Bit mask selecting the four memory streams.
/// - `missing` - Whether to bypass the profiling allocator.
///
/// # Panics
/// If recording fails or live and persisted stream results violate the selected
/// policy.
fn run_case(mask: u8, missing: bool) {
  ENABLED.store(!missing, Ordering::Relaxed);
  let root =
    std::env::temp_dir().join(format!("lambda-matrix-{}", std::process::id()));
  let mut streams = vec![ProfileStream::Application];
  for (bit, stream) in STREAMS.into_iter().enumerate() {
    if mask & (1 << bit) != 0 {
      streams.push(stream);
    }
  }

  let mut builder = ProfilerBuilder::new()
    .with_output_directory(&root)
    .with_streams(&streams);
  if mask & 8 != 0 {
    builder = builder.with_allocation_stacks(AllocationStackPolicy {
      every: 1,
      ..Default::default()
    });
  }
  let profiler = builder.build().unwrap();

  let guidance = profiler.allocator_diagnostic();
  assert_eq!(guidance.is_some(), missing);
  if let Some(guidance) = guidance {
    assert!(guidance.contains("ProfilingAllocator"));
  }

  let resources = mask & 1 != 0;
  let pinned = mask == 15 && !missing;
  let mut held = Vec::with_capacity(3);

  let earlier = Layout::new::<[u8; 512]>();
  // SAFETY: Retain this nonzero request until after capture starts.
  let pointer = unsafe { black_box(ROUTER.alloc(earlier)) };
  assert!(!pointer.is_null());

  let recording = profiler.start().unwrap();
  // SAFETY: Release the sole live allocation with its original layout.
  unsafe { ROUTER.dealloc(pointer, earlier) };
  requests(1);
  let first = publication(&profiler, 0, resources);
  verify_resources(&first, resources);

  if pinned {
    assert_eq!(first.allocation_totals().unwrap().unwrap().allocations, 1);
    let second = publication(&profiler, first.sequence(), true);
    let third = publication(&profiler, second.sequence(), true);
    held.push(second);
    held.push(third);
  }
  held.push(first);

  requests(128);
  let path = recording.stop().unwrap().wait().unwrap();
  if pinned {
    // The final publication is newer. A fourth view cannot be issued yet.
    assert!(profiler.snapshot().is_none());
    assert_eq!(held[2].allocation_totals().unwrap().unwrap().allocations, 1);
  }
  drop(held);

  let view = profiler.snapshot().unwrap();
  assert!(view.is_final());
  verify_resources(&view, resources);

  let saved: Value =
    serde_json::from_reader(fs::File::open(path.join("summary.json")).unwrap())
      .unwrap();
  let trace: Value =
    serde_json::from_reader(fs::File::open(path.join("trace.json")).unwrap())
      .unwrap();
  let fields = [
    "process_memory",
    "heap",
    "allocation_scopes",
    "allocation_stacks",
  ];
  for (stream, field) in STREAMS.into_iter().zip(fields) {
    let selected = streams.contains(&stream);
    assert_eq!(view.coverage(stream).next().is_some(), selected);
    assert_eq!(saved.get(field).is_some(), selected);
    if stream != ProfileStream::Resources {
      assert_eq!(saved.get(field), trace["lambda"].get(field));
    }
  }

  assert!(saved["gaps"].as_array().unwrap().is_empty());
  if missing {
    for &stream in &STREAMS[1..] {
      assert_eq!(
        view.coverage(stream).next().unwrap().status,
        StreamStatus::Unsupported
      );
    }
    assert!(view.allocation_totals().is_err());
    assert!(view.allocation_scopes().is_err());
    assert_eq!(
      view.allocation_stacks().unwrap().status,
      AllocationStackStatus::MissingAllocator
    );
    println!("verified wrapper guidance and independent resources");
  } else {
    println!("memory row {}", verify_heap(&view, mask, pinned));
  }

  fs::remove_dir_all(root).unwrap();
}

/// Give a blocked allocator a finite deadline independent of the child.
///
/// # Arguments
/// - `case` - Scenario name passed to the isolated executable.
///
/// # Returns
/// Standard output from the completed child process.
///
/// # Panics
/// If the process cannot run, stalls, returns an error or emits invalid UTF-8.
fn run_child(case: &str) -> String {
  let mut child = Command::new(std::env::current_exe().unwrap())
    .args([
      "--exact",
      stringify!(independent_memory_streams),
      "--nocapture",
    ])
    .env(CHILD, case)
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .unwrap();
  let deadline = Instant::now() + Duration::from_secs(15);
  while child.try_wait().unwrap().is_none() {
    if Instant::now() >= deadline {
      child.kill().unwrap();
      child.wait().unwrap();
      panic!("allocation or finalization stalled in case {case}");
    }
    thread::sleep(Duration::from_millis(5));
  }
  let output = child.wait_with_output().unwrap();
  assert!(output.status.success(), "case {case}: {output:?}");
  return String::from_utf8(output.stdout).unwrap();
}

/// Collect exactly one report per mask and reject a silently skipped child.
///
/// Accept the test name prefix that libtest writes before uncaptured output
/// when tests are serialized.
///
/// # Panics
/// If a child fails, emits a missing, duplicate or malformed report, or
/// reports observations inconsistent with its selected mask.
#[test]
fn independent_memory_streams() {
  if let Ok(case) = std::env::var(CHILD) {
    if case == "missing" {
      run_case(15, true);
    } else {
      run_case(case.parse().unwrap(), false);
    }
    return;
  }

  let test_prefix =
    concat!("test ", stringify!(independent_memory_streams), " ... ");
  let mut rows = Vec::new();
  for mask in 0..16 {
    let report = run_child(&mask.to_string());
    let mut reported_rows = report.lines().filter_map(|line| {
      line
        .strip_prefix(test_prefix)
        .unwrap_or(line)
        .strip_prefix("memory row ")
    });
    let line = reported_rows.next().unwrap_or_else(|| {
      panic!("missing memory row for mask {mask}: {report}")
    });
    assert!(
      reported_rows.next().is_none(),
      "multiple memory rows for mask {mask}: {report}"
    );
    let row: Value = serde_json::from_str(line).unwrap();
    assert_eq!(row["mask"], mask);
    rows.push(row);
  }
  assert_eq!(rows.len(), 16);
  let missing = run_child("missing");
  assert!(
    missing.contains("verified wrapper guidance and independent resources")
  );
  println!("verified memory matrix {}", Value::Array(rows));
  println!("verified missing wrapper and stalled reader");
}
