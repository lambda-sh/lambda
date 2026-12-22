//! Exercise real stack capture in an isolated process with exact heap traffic.

#![allow(clippy::needless_return)]

use std::{
  alloc::{
    GlobalAlloc,
    Layout,
    System,
  },
  fs,
  hint::black_box,
  path::Path,
};

use lambda::profiling::{
  self,
  AllocationStackPolicy,
  AllocationStackStatus,
  ProfileStream,
  ProfilerBuilder,
  ProfilingAllocator,
  StreamStatus,
};
use serde_json::Value;

#[global_allocator]
static INSTALLED: ProfilingAllocator<System> = ProfilingAllocator::new(System);

/// Retain a recognizable frame in both debug and optimized binaries.
///
/// # Arguments
/// - `bytes` - Size of the recognizable allocation in bytes.
///
/// # Panics
/// If the layout is invalid or the allocation fails.
#[no_mangle]
#[inline(never)]
fn lambda_known_heap_site(bytes: usize) {
  let layout = Layout::from_size_align(black_box(bytes), 16).unwrap();
  // SAFETY: The layout is nonzero. Release exactly once using the same
  // allocator and original layout after a successful allocation.
  unsafe {
    let pointer = black_box(INSTALLED.alloc(layout));
    assert!(!pointer.is_null());
    INSTALLED.dealloc(pointer, layout);
  }
}

/// Check selection, retention and totals against a fixed request sequence.
/// Scope selection must work without timing or allocation attribution.
///
/// # Arguments
/// - `root` - Output root for the isolated stack recording.
/// - `policy` - Sampling rate, filters, depth and capacity to exercise.
/// - `expected` - Expected ordinals of selected allocation requests.
/// - `totals` - Whether to verify independent heap totals.
/// - `large` - Whether the expected samples belong to the larger requests.
///
/// # Panics
/// If recording, selection, symbol checks, loss reporting or persisted results
/// differ.
fn record(
  root: &Path,
  policy: AllocationStackPolicy,
  expected: &[u64],
  totals: bool,
  large: bool,
) {
  let mut streams = vec![ProfileStream::AllocationStacks];
  if totals {
    streams.push(ProfileStream::Allocations);
  }

  let profiler = ProfilerBuilder::new()
    .with_output_directory(root)
    .with_streams(&streams)
    .with_allocation_stacks(policy)
    .build()
    .unwrap();
  let recording = profiler.start().unwrap();

  {
    let _parent = profiling::scope!("game.load");
    lambda_known_heap_site(1024);
    {
      let _child = profiling::scope!("game.texture");
      lambda_known_heap_site(if large { 65536 } else { 1024 });
    }
    lambda_known_heap_site(1024);
  }
  for _ in 0..5 {
    lambda_known_heap_site(1024);
  }

  let directory = recording.stop().unwrap().wait().unwrap();
  let snapshot = profiler.snapshot().unwrap();
  let report = snapshot.allocation_stacks().unwrap();

  let eligible = match policy.scope {
    Some("game.load") => 2,
    Some(_) => 1,
    None if large => 1,
    None => 8,
  };
  assert_eq!(report.eligible, eligible);
  assert_eq!(report.selected, expected.len() as u64);
  assert_eq!(
    (report.failed, report.skipped, report.excluded_audio),
    (0, 0, 0)
  );
  assert!(snapshot.allocation_scopes().unwrap().is_none());

  let activity = snapshot.allocation_totals().unwrap();
  assert_eq!(activity.is_some(), totals);
  if let Some(activity) = activity {
    let bytes = if large { 7 * 1024 + 65536 } else { 8 * 1024 };
    assert_eq!((activity.allocations, activity.frees), (8, 8));
    assert_eq!(
      (activity.allocated_bytes, activity.freed_bytes),
      (bytes, bytes)
    );
    assert_eq!(activity.skipped, 0);
  }

  let stream = ProfileStream::AllocationStacks;
  if lambda_platform::stack::SUPPORTED {
    assert_eq!(report.status, AllocationStackStatus::Available);
    let retained = expected.len().min(policy.capacity);
    let dropped = (expected.len() - retained) as u64;
    assert_eq!(report.samples().len(), retained);
    assert_eq!(report.dropped, dropped);
    assert_eq!(report.unsupported, 0);
    assert_eq!(snapshot.dropped(stream), dropped);
    if policy.every > 1 {
      assert_eq!(
        snapshot.coverage(stream).next().unwrap().status,
        StreamStatus::Sampled
      );
    }
    for (sample, &ordinal) in report.samples().zip(expected) {
      assert_eq!(sample.ordinal, ordinal);
      assert_eq!(sample.bytes, if large { 65536 } else { 1024 });
      assert!((1..=policy.depth).contains(&sample.frames().len()));
      if policy.depth == 1 {
        assert!(sample.truncated);
        assert_eq!(report.truncated, retained as u64);
      } else {
        assert!(
          sample.frames().any(|(_, symbol)| {
            symbol.is_some_and(|line| line.contains("lambda_known_heap_site"))
          }),
          "{sample:?}"
        );
      }
    }
  } else {
    assert_eq!(report.status, AllocationStackStatus::Unsupported);
    assert_eq!(report.unsupported, report.selected);
    assert_eq!(report.samples().len(), 0);
    assert_eq!(report.dropped, 0);
    assert_eq!(
      snapshot.coverage(stream).next().unwrap().status,
      StreamStatus::Unsupported
    );
  }

  let file = fs::File::open(directory.join("summary.json")).unwrap();
  let saved = lambda_profiler::Summary::read(file).unwrap();
  assert!(saved.scopes.is_empty());

  let summary = saved.allocation_stacks.unwrap();
  assert_eq!(summary.eligible, report.eligible);
  assert_eq!(summary.samples.len(), report.samples().len());
  assert_eq!(summary.policy.seed, policy.seed);
  assert_eq!(summary.policy.scope.as_deref(), policy.scope);

  let trace: Value = serde_json::from_reader(
    fs::File::open(directory.join("trace.json")).unwrap(),
  )
  .unwrap();
  assert_eq!(
    trace["lambda"]["allocation_stacks"],
    serde_json::to_value(&summary).unwrap()
  );
  if policy.every == 2 {
    println!("verified sampled {}", trace["lambda"]["allocation_stacks"]);
  }
}

/// Verify alternating sessions cannot reuse frames or leave the hook active.
fn main() {
  let directory = std::env::temp_dir()
    .join(format!("lambda-stack-selection-{}", std::process::id()));
  let all = AllocationStackPolicy {
    every: 1,
    ..Default::default()
  };
  let totals = cfg!(feature = "profiling-allocations");
  for seed in [17, 42, 17] {
    let expected = if seed % 2 == 1 {
      [1, 3, 5, 7]
    } else {
      [0, 2, 4, 6]
    };
    record(
      &directory,
      AllocationStackPolicy {
        every: 2,
        seed,
        ..all
      },
      &expected,
      totals,
      false,
    );
  }
  record(
    &directory,
    AllocationStackPolicy {
      minimum_bytes: 65536,
      maximum_bytes: 65536,
      ..all
    },
    &[0],
    totals,
    true,
  );
  record(
    &directory,
    AllocationStackPolicy {
      scope: Some("game.texture"),
      ..all
    },
    &[0],
    totals,
    false,
  );
  record(
    &directory,
    AllocationStackPolicy {
      scope: Some("game.load"),
      ..all
    },
    &[0, 1],
    totals,
    false,
  );
  let expected = [0, 1, 2, 3, 4, 5, 6, 7];
  record(&directory, all, &expected, false, false);
  record(
    &directory,
    AllocationStackPolicy { depth: 1, ..all },
    &expected,
    totals,
    false,
  );
  record(
    &directory,
    AllocationStackPolicy { capacity: 2, ..all },
    &expected,
    totals,
    false,
  );
  record(&directory, all, &expected, totals, false);

  let profiler = ProfilerBuilder::new()
    .with_output_directory(&directory)
    .build()
    .unwrap();
  let recording = profiler.start().unwrap();
  lambda_known_heap_site(1024);
  recording.stop().unwrap().wait().unwrap();
  assert!(profiler.snapshot().unwrap().allocation_stacks().is_none());
  fs::remove_dir_all(directory).unwrap();
  println!("verified stack selection, retention, restart and totals={totals}");
}
