//! This standalone executable keeps the test harness and unrelated threads
//! out of exact global allocator measurements.

#![allow(clippy::needless_return)]

use std::{
  alloc::{
    GlobalAlloc,
    Layout,
    System,
  },
  cell::Cell,
  fs,
  ptr,
  sync::atomic::{
    AtomicBool,
    Ordering,
  },
  time::{
    Duration,
    Instant,
  },
};

use lambda::profiling::{
  AllocationTotals,
  ProfileStream,
  ProfilerBuilder,
  ProfilingAllocator,
};
use serde_json::Value;

static REJECT: AtomicBool = AtomicBool::new(false);
thread_local! {
  static NESTED: Cell<bool> = const { Cell::new(false) };
}

struct Controlled;

// SAFETY: System owns all successful allocations. A forced failure leaves
// the caller's original allocation and contents intact.
unsafe impl GlobalAlloc for Controlled {
  unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
    if NESTED.try_with(|flag| flag.replace(false)).unwrap_or(false) {
      // SAFETY: The nested request uses the same valid layout. It is
      // released exactly once and never returned to the caller.
      unsafe {
        let nested = INSTALLED.alloc_zeroed(layout);
        if !nested.is_null() {
          INSTALLED.dealloc(nested, layout);
        }
      }
    }
    if REJECT.load(Ordering::Relaxed) && layout.size() == 513 {
      return ptr::null_mut();
    }
    return unsafe { System.alloc(layout) };
  }

  unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
    return unsafe { System.alloc_zeroed(layout) };
  }

  unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
    unsafe { System.dealloc(pointer, layout) };
  }

  unsafe fn realloc(
    &self,
    pointer: *mut u8,
    layout: Layout,
    size: usize,
  ) -> *mut u8 {
    if REJECT.load(Ordering::Relaxed) && size == 513 {
      return ptr::null_mut();
    }
    return unsafe { System.realloc(pointer, layout, size) };
  }
}

#[global_allocator]
static INSTALLED: ProfilingAllocator<Controlled> =
  ProfilingAllocator::new(Controlled);

/// Allocate 80 decimal megabytes and release 100, with 20 predating capture.
/// The first ten megabytes become forty after a failed resize attempt.
fn main() {
  let directory =
    std::env::temp_dir().join(format!("lambda-heap-{}", std::process::id()));
  let profiler = ProfilerBuilder::new()
    .with_output_directory(&directory)
    .with_allocation_totals(true)
    .with_streams(&[ProfileStream::Allocations])
    .build()
    .unwrap();
  let layout = |bytes| Layout::from_size_align(bytes, 16).unwrap();
  // SAFETY: Each request has a valid layout. The old pointer remains live
  // after failed reallocation and is consumed by successful replacement.
  let earlier = unsafe { INSTALLED.alloc(layout(20_000_000)) };
  assert!(!earlier.is_null());
  let recording = profiler.start().unwrap();
  unsafe {
    let original = INSTALLED.alloc(layout(10_000_000));
    assert!(!original.is_null());
    original.write(0x5a);
    REJECT.store(true, Ordering::Relaxed);
    assert!(INSTALLED.alloc(layout(513)).is_null());
    assert!(INSTALLED
      .realloc(original, layout(10_000_000), 513)
      .is_null());
    REJECT.store(false, Ordering::Relaxed);
    assert_eq!(original.read(), 0x5a);
    let grown = INSTALLED.realloc(original, layout(10_000_000), 40_000_000);
    assert!(!grown.is_null());
    assert_eq!(grown.read(), 0x5a);
    let zeroed = INSTALLED.alloc_zeroed(layout(30_000_000));
    assert!(!zeroed.is_null());
    assert_eq!(zeroed.read(), 0);
    INSTALLED.dealloc(earlier, layout(20_000_000));
    INSTALLED.dealloc(grown, layout(40_000_000));
    INSTALLED.dealloc(zeroed, layout(30_000_000));
  }
  let expected = AllocationTotals {
    allocations: 3,
    zeroed_allocations: 1,
    reallocations: 1,
    frees: 4,
    allocated_bytes: 80_000_000,
    freed_bytes: 100_000_000,
    net_bytes: -20_000_000,
    starting_bytes: None,
    ending_bytes: None,
    skipped: 0,
  };
  let deadline = Instant::now() + Duration::from_secs(5);
  let live = loop {
    if let Some(snapshot) = profiler.snapshot() {
      if snapshot
        .allocation_totals()
        .unwrap()
        .is_some_and(|totals| totals.frees >= 4)
      {
        break snapshot;
      }
    }
    assert!(Instant::now() < deadline);
    std::thread::sleep(Duration::from_millis(1));
  };
  let completion = recording.stop().unwrap();
  let outside = vec![0_u8; 4096];
  std::hint::black_box(&outside);
  drop(outside);
  let path = completion.wait().unwrap();
  assert_eq!(live.allocation_totals().unwrap(), Some(expected));
  let final_view = profiler.snapshot().unwrap();
  assert_eq!(final_view.allocation_totals().unwrap(), Some(expected));
  assert_eq!(final_view.dropped(ProfileStream::Allocations), 0);
  let summary: Value =
    serde_json::from_reader(fs::File::open(path.join("summary.json")).unwrap())
      .unwrap();
  let trace: Value =
    serde_json::from_reader(fs::File::open(path.join("trace.json")).unwrap())
      .unwrap();
  assert_eq!(trace["lambda"]["heap"], summary["heap"]);
  assert_eq!(summary["heap"]["net_bytes"], expected.net_bytes);
  assert_eq!(summary["heap"]["status"], "measured");
  assert!(summary["gaps"].as_array().unwrap().is_empty());
  let last = trace["traceEvents"]
    .as_array()
    .unwrap()
    .iter()
    .rev()
    .find(|event| event["name"] == "heap.net_bytes")
    .unwrap();
  assert_eq!(last["args"]["value"].as_f64(), Some(-20_000_000.0));
  println!("verified heap {}", summary["heap"]);

  let restarted = profiler.start().unwrap();
  let empty = restarted.stop().unwrap().wait().unwrap();
  let trace: Value =
    serde_json::from_reader(fs::File::open(empty.join("trace.json")).unwrap())
      .unwrap();
  assert!(!trace["traceEvents"]
    .as_array()
    .unwrap()
    .iter()
    .any(|event| event["ph"] == "C"));
  assert_eq!(
    profiler
      .snapshot()
      .unwrap()
      .allocation_totals()
      .unwrap()
      .unwrap()
      .allocations,
    0
  );

  let recursive = profiler.start().unwrap();
  NESTED.set(true);
  // SAFETY: Release the non-null allocation with its original layout.
  unsafe {
    let pointer = INSTALLED.alloc(layout(512));
    assert!(!pointer.is_null());
    INSTALLED.dealloc(pointer, layout(512));
  }
  recursive.stop().unwrap().wait().unwrap();
  let view = profiler.snapshot().unwrap();
  let totals = view.allocation_totals().unwrap().unwrap();
  assert_eq!(
    (totals.allocations, totals.frees, totals.skipped),
    (1, 1, 2)
  );
  assert_eq!(view.dropped(ProfileStream::Allocations), 2);
  println!("verified restart, skipped recursion and capture boundaries");
  verify_application_thread(&directory);
  fs::remove_dir_all(directory).unwrap();
}

/// Start the application worker before capture and keep it alive past stop.
/// Rust's own thread setup may allocate. Only the explicit request belongs
/// to this interval, even when a process sampler starts alongside the recorder.
fn verify_application_thread(directory: &std::path::Path) {
  let profiler = ProfilerBuilder::new()
    .with_output_directory(directory)
    .with_streams(&[
      ProfileStream::Allocations,
      #[cfg(feature = "profiling-resources")]
      ProfileStream::Resources,
    ])
    .build()
    .unwrap();
  let boundary = std::sync::Barrier::new(2);
  std::thread::scope(|threads| {
    threads.spawn(|| {
      let layout = Layout::from_size_align(64, 8).unwrap();
      boundary.wait();
      boundary.wait();
      // SAFETY: The request has a valid size and alignment and the returned
      // allocation is released once with the same layout.
      unsafe {
        let pointer = INSTALLED.alloc(layout);
        assert!(!pointer.is_null());
        INSTALLED.dealloc(pointer, layout);
      }
      boundary.wait();
      boundary.wait();
    });
    boundary.wait();
    let recording = profiler.start().unwrap();
    boundary.wait();
    boundary.wait();
    let completion = recording.stop().unwrap();
    boundary.wait();
    completion.wait().unwrap();
  });
  let view = profiler.snapshot().unwrap();
  let totals = view.allocation_totals().unwrap().unwrap();
  assert_eq!(
    (totals.allocations, totals.frees, totals.skipped),
    (1, 1, 0)
  );
  assert_eq!((totals.allocated_bytes, totals.freed_bytes), (64, 64));
  println!("verified a 64-byte request on a second application thread");
}
