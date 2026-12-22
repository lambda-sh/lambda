//! Verify startup accounting in its own process before launching any workers.

#![allow(clippy::needless_return)]

mod controlled;

use std::{
  alloc::{
    GlobalAlloc,
    Layout,
    System,
  },
  fs,
};

use controlled::{
  Controlled,
  Earlier,
};
use lambda::profiling::{
  ProfileStream,
  ProfilerBuilder,
  ProfilingAllocator,
  StartupHeap,
};
use serde_json::Value;

#[global_allocator]
static INSTALLED: ProfilingAllocator<Controlled> =
  ProfilingAllocator::new(Controlled).with_startup_accounting();

/// Require a real balance even if no session has been created yet.
///
/// # Returns
/// Current live requested bytes accounted for since startup.
///
/// # Panics
/// If the startup balance is unavailable or incomplete.
fn live() -> u64 {
  let StartupHeap::Live(bytes) = INSTALLED.startup_heap() else {
    panic!("startup accounting lost coverage");
  };
  return bytes;
}

/// Verify actual process totals without assuming Rust starts with an empty
/// heap. Only reserve the difference up to the example's starting balance.
fn main() {
  assert_eq!(
    ProfilingAllocator::new(System).startup_heap(),
    StartupHeap::Disabled
  );
  let directory =
    std::env::temp_dir().join(format!("lambda-startup-{}", std::process::id()));
  let profiler = ProfilerBuilder::new()
    .with_output_directory(&directory)
    .with_streams(&[
      ProfileStream::Application,
      #[cfg(feature = "profiling-allocations")]
      ProfileStream::Allocations,
    ])
    .build()
    .unwrap();
  let earlier = Earlier::new();
  let remaining = usize::try_from(500_000_000 - live()).unwrap();
  let layout = Layout::from_size_align(remaining, 16).unwrap();
  // SAFETY: The layout is nonzero. Release the untouched reservation once
  // after capture, using the same allocator and layout.
  let padding = unsafe { INSTALLED.alloc(layout) };
  assert!(!padding.is_null());
  assert_eq!(live(), 500_000_000);
  let recording = profiler.start().unwrap();
  earlier.exercise();
  let path = recording.stop().unwrap().wait().unwrap();
  unsafe { INSTALLED.dealloc(padding, layout) };
  let snapshot = profiler.snapshot().unwrap();
  let summary: Value =
    serde_json::from_reader(fs::File::open(path.join("summary.json")).unwrap())
      .unwrap();
  #[cfg(feature = "profiling-allocations")]
  {
    let totals = snapshot.allocation_totals().unwrap().unwrap();
    assert_eq!(totals.starting_bytes, Some(500_000_000));
    assert_eq!(totals.ending_bytes, Some(480_000_000));
    assert_eq!(totals.allocated_bytes, 80_000_000);
    assert_eq!(totals.freed_bytes, 100_000_000);
    assert_eq!(totals.net_bytes, -20_000_000);
    assert!(!totals.startup_incomplete);
    assert_eq!(totals.skipped, 0);
    let trace: Value =
      serde_json::from_reader(fs::File::open(path.join("trace.json")).unwrap())
        .unwrap();
    assert_eq!(trace["lambda"]["heap"], summary["heap"]);
    assert_eq!(summary["heap"]["starting_bytes"], 500_000_000);
    assert_eq!(summary["heap"]["ending_bytes"], 480_000_000);
    assert!(summary["gaps"].as_array().unwrap().is_empty());
    println!("verified startup {}", summary["heap"]);
  }
  #[cfg(not(feature = "profiling-allocations"))]
  {
    assert!(snapshot.allocation_totals().unwrap().is_none());
    assert!(summary.get("heap").is_none());
    assert!(ProfilerBuilder::new()
      .with_allocation_totals(true)
      .build()
      .is_err());
    println!("verified independent startup accounting without totals");
  }

  // Earlier session work and its output are outside the next measurement.
  // Measure only a known allocation and replacement between captures.
  let before = live();
  let small = Layout::from_size_align(1024, 16).unwrap();
  let large = Layout::from_size_align(4096, 16).unwrap();
  // SAFETY: Both layouts are valid and use the same alignment. A successful
  // replacement takes ownership of the old allocation.
  unsafe {
    let pointer = INSTALLED.alloc_zeroed(small);
    assert!(!pointer.is_null());
    assert_eq!(live(), before + 1024);
    let grown = INSTALLED.realloc(pointer, small, large.size());
    assert!(!grown.is_null());
    assert_eq!(live(), before + 4096);
    INSTALLED.dealloc(grown, large);
  }
  assert_eq!(live(), before);

  // Losing an observation before capture invalidates the live balance.
  // Later successful operations must not restore a made-up absolute total.
  controlled::reenter();
  assert_eq!(INSTALLED.startup_heap(), StartupHeap::Incomplete);
  let recording = profiler.start().unwrap();
  // SAFETY: Release the returned storage once using the original layout.
  unsafe {
    let pointer = INSTALLED.alloc(small);
    assert!(!pointer.is_null());
    INSTALLED.dealloc(pointer, small);
  }
  let path = recording.stop().unwrap().wait().unwrap();
  assert_eq!(INSTALLED.startup_heap(), StartupHeap::Incomplete);
  #[cfg(feature = "profiling-allocations")]
  {
    let totals = profiler
      .snapshot()
      .unwrap()
      .allocation_totals()
      .unwrap()
      .unwrap();
    assert!(totals.startup_incomplete);
    assert_eq!((totals.starting_bytes, totals.ending_bytes), (None, None));
    assert_eq!((totals.allocated_bytes, totals.freed_bytes), (1024, 1024));
    assert_eq!(totals.skipped, 0);
    let summary: Value = serde_json::from_reader(
      fs::File::open(path.join("summary.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(summary["heap"]["startup_incomplete"], true);
    assert_eq!(summary["heap"]["starting_bytes"], Value::Null);
    assert_eq!(summary["heap"]["ending_bytes"], Value::Null);
  }
  assert!(path.is_dir());
  println!("verified between-session changes and incomplete startup coverage");
  fs::remove_dir_all(directory).unwrap();
}
