//! Isolated process for exercising stack capture inside a wrapped allocator.
//! First collect on the main thread before starting any workers. The two
//! named boundary functions also let a debugger count native lock and
//! allocation calls during the cold observation alone.

#![allow(clippy::needless_return)]

use std::{
  alloc::{
    GlobalAlloc,
    Layout,
    System,
  },
  cell::Cell,
  hint::black_box,
  sync::{
    atomic::{
      AtomicUsize,
      Ordering,
    },
    Barrier,
  },
  thread,
};

use lambda::profiling::{
  ProfilerBuilder,
  ProfilingAllocator,
};
use lambda_platform::stack::{
  CaptureError,
  StackTrace,
  MAX_DEPTH,
};

const THREADS: usize = 8;
const REPEATS: usize = 128;
const REQUEST: Layout = Layout::new::<[u8; 31337]>();
type Observation = Result<StackTrace, CaptureError>;

thread_local! {
  // One prepared slot per thread. A full slot must not depend on the
  // consumer making progress. No destructor is needed for these cells.
  static SLOT: Cell<Option<Observation>> = const { Cell::new(None) };
  static INSIDE: Cell<bool> = const { Cell::new(false) };
  static LAST_REQUEST: FinalRequest = const { FinalRequest };
}

static NESTED: AtomicUsize = AtomicUsize::new(0);
static DROPPED: AtomicUsize = AtomicUsize::new(0);
static FINISHED: AtomicUsize = AtomicUsize::new(0);

#[global_allocator]
static ALLOCATOR: ProfilingAllocator<Probe> = ProfilingAllocator::new(Probe);

/// Test allocator that monitors stack capture inside allocation callbacks.
struct Probe;

/// Name the first instruction boundary for the native audit.
#[inline(never)]
#[no_mangle]
fn lambda_stack_check_begin() {
  black_box(1usize);
}

/// Stop the audit before calling the real system allocator.
#[inline(never)]
#[no_mangle]
fn lambda_stack_check_end() {
  black_box(2usize);
}

/// Observe only the controlled request. Any allocation made recursively
/// by the walker must be counted, even when it has a different size.
///
/// # Arguments
/// - `layout` - Allocation layout used to recognize the controlled request and
///   detect recursive calls.
fn observe(layout: Layout) {
  if INSIDE.try_with(Cell::get).unwrap_or(false) {
    NESTED.fetch_add(1, Ordering::Relaxed);
    return;
  }
  if layout != REQUEST {
    return;
  }
  lambda_stack_check_begin();
  let _ = INSIDE.try_with(|inside| {
    inside.set(true);
    let _ = SLOT.try_with(|slot| {
      if slot.get().is_some() {
        DROPPED.fetch_add(1, Ordering::Relaxed);
        return;
      }
      let mut trace = StackTrace::new();
      let result = trace.capture(MAX_DEPTH);
      slot.set(Some(result.map(|()| trace)));
    });
    inside.set(false);
  });
  lambda_stack_check_end();
}

// SAFETY: Every allocation and release is forwarded unchanged to System.
// The default zeroed and resize methods also route through these methods.
unsafe impl GlobalAlloc for Probe {
  unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
    observe(layout);
    return unsafe { System.alloc(layout) };
  }

  unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
    unsafe { System.dealloc(pointer, layout) };
  }
}

/// Keep a recognizable caller in optimized builds and use the result
/// after allocation so that the call cannot become a tail call.
///
/// # Returns
/// True if the known allocation succeeded and was released, false on allocation
/// failure.
#[no_mangle]
#[inline(never)]
fn lambda_known_allocation_site() -> bool {
  // SAFETY: The layout is nonzero. Release a successful request exactly
  // once with the original layout and allocator.
  unsafe {
    let pointer = black_box(ALLOCATOR.alloc(REQUEST));
    if pointer.is_null() {
      return false;
    }
    ALLOCATOR.dealloc(pointer, REQUEST);
  }
  return true;
}

/// Repeat the capture after the producer has returned from its thread.
struct FinalRequest;

impl Drop for FinalRequest {
  fn drop(&mut self) {
    if lambda_known_allocation_site()
      && matches!(SLOT.try_with(Cell::take), Ok(Some(Ok(_))))
    {
      FINISHED.fetch_add(1, Ordering::Relaxed);
    }
  }
}

/// Fill the slot while the consumer is stopped. Then recycle it for
/// concurrent native walks and leave it free for the teardown request.
///
/// # Arguments
/// - `start` - Barrier coordinating producers and the consumer during slot
///   reuse.
///
/// # Returns
/// The trace retained by this producer after concurrent capture.
///
/// # Panics
/// If allocation or stack capture fails or slot ownership is violated.
fn produce(start: &Barrier) -> StackTrace {
  LAST_REQUEST.with(|_| {});
  start.wait();
  assert!(lambda_known_allocation_site());
  for _ in 0..REPEATS {
    assert!(lambda_known_allocation_site());
  }
  let first = SLOT.take().unwrap().unwrap();
  for _ in 0..REPEATS {
    assert!(lambda_known_allocation_site());
    let trace = SLOT.take().unwrap().unwrap();
    assert!((1..=MAX_DEPTH).contains(&trace.addresses().len()));
  }
  return first;
}

/// Resolve the retained observations only after every producer has exited.
///
/// # Arguments
/// - `traces` - Completed traces retained after all allocating threads have
///   exited.
///
/// # Panics
/// If symbol resolution fails or the expected allocation site is missing.
fn check_sites(traces: Vec<StackTrace>) {
  for trace in traces {
    let symbols = trace.symbols().expect("missing symbol descriptions");
    assert_eq!(symbols.len(), trace.addresses().len());
    assert!(
      symbols
        .iter()
        .any(|line| line.contains("lambda_known_allocation_site")),
      "missing allocation site in {symbols:#?}"
    );
  }
}

/// Cargo runs this binary in a process with its own allocator and no test
/// harness workers. Also exercise the active recording guard on each thread.
fn main() {
  assert!(lambda_known_allocation_site());
  let cold = match SLOT.take().expect("first request observed") {
    Ok(trace) => trace,
    Err(reason @ (CaptureError::Disabled | CaptureError::Unsupported)) => {
      println!("Stack capture unavailable: {reason:?}");
      return;
    }
    Err(reason) => panic!("cold walk failed: {reason:?}"),
  };
  let directory =
    std::env::temp_dir().join(format!("lambda-stack-{}", std::process::id()));
  let profiler = ProfilerBuilder::new()
    .with_output_directory(&directory)
    .build()
    .unwrap();
  let recording = profiler.start().unwrap();
  let start = Barrier::new(THREADS);
  let mut traces = vec![cold];
  thread::scope(|scope| {
    let producers: Vec<_> = (0..THREADS)
      .map(|_| scope.spawn(|| produce(&start)))
      .collect();
    for producer in producers {
      traces.push(producer.join().unwrap());
    }
  });
  assert_eq!(FINISHED.load(Ordering::Relaxed), THREADS);
  assert_eq!(DROPPED.load(Ordering::Relaxed), THREADS * REPEATS);
  assert_eq!(NESTED.load(Ordering::Relaxed), 0);
  thread::spawn(move || check_sites(traces)).join().unwrap();
  recording.stop().unwrap().wait().unwrap();
  std::fs::remove_dir_all(directory).unwrap();
  println!(
    "Verified cold and parallel allocation sites, saturation and teardown"
  );
}
