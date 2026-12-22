//! Exercise the application's global allocator in a dedicated test executable.
//! The parent launches a fresh process for each path so start and teardown
//! cannot inherit observation state from a previous run.

#![allow(clippy::needless_return)]

use std::{
  alloc::{
    GlobalAlloc,
    Layout,
    System,
  },
  cell::Cell,
  process::Command,
  ptr,
  sync::atomic::{
    AtomicBool,
    Ordering,
  },
};

#[cfg(feature = "profiling-allocator")]
use lambda::profiling::{
  ProfilerBuilder,
  ProfilingAllocator,
};

/// Only record calls on the test thread during the controlled sequence.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Calls {
  /// Number of ordinary allocation calls received by the test allocator.
  allocate: usize,
  /// Number of zeroed allocation requests forwarded to the allocator.
  zeroed: usize,
  /// Number of reallocation attempts, including forced failures.
  resize: usize,
  /// Number of deallocations received by the test allocator.
  release: usize,
}

thread_local! {
  static OBSERVED: Cell<Option<Calls>> = const { Cell::new(None) };
  static REENTER: Cell<bool> = const { Cell::new(false) };
  static FINAL_REQUEST: FinalRequest = const { FinalRequest };
}

static FINISHED: AtomicBool = AtomicBool::new(false);

/// Observe the operation selected by the wrapper, including nested calls.
///
/// # Arguments
/// - `change` - Callback updating the current thread's observed allocator
///   calls.
fn observe(change: impl FnOnce(&mut Calls)) {
  let _ = OBSERVED.try_with(|slot| {
    if let Some(mut counts) = slot.get() {
      change(&mut counts);
      slot.set(Some(counts));
    }
  });
}

/// Reject this allocation size on the instrumented thread only.
///
/// # Arguments
/// - `size` - Requested allocation size in bytes.
///
/// # Returns
/// True for the injected 513-byte failure on the observed thread.
fn reject(size: usize) -> bool {
  return size == 513
    && OBSERVED
      .try_with(|slot| slot.get().is_some())
      .unwrap_or(false);
}

/// Allocator that counts forwarded operations and exercises failure paths.
struct Controlled;

// SAFETY: Every successful operation delegates to System with the original
// arguments. A simulated failure leaves storage and ownership unchanged.
unsafe impl GlobalAlloc for Controlled {
  unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
    observe(|calls| calls.allocate = calls.allocate.wrapping_add(1));
    if reject(layout.size()) {
      return ptr::null_mut();
    }
    if REENTER
      .try_with(|flag| flag.replace(false))
      .unwrap_or(false)
    {
      // SAFETY: Reset the flag first and use the same nonzero layout for
      // the nested operation. Release only successfully returned storage.
      unsafe {
        let nested = INSTALLED.alloc_zeroed(layout);
        if !nested.is_null() {
          INSTALLED.dealloc(nested, layout);
        }
      }
    }
    return unsafe { System.alloc(layout) };
  }

  unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
    observe(|calls| calls.zeroed = calls.zeroed.wrapping_add(1));
    if reject(layout.size()) {
      return ptr::null_mut();
    }
    return unsafe { System.alloc_zeroed(layout) };
  }

  unsafe fn realloc(
    &self,
    pointer: *mut u8,
    layout: Layout,
    size: usize,
  ) -> *mut u8 {
    observe(|calls| calls.resize = calls.resize.wrapping_add(1));
    if reject(size) {
      return ptr::null_mut();
    }
    return unsafe { System.realloc(pointer, layout, size) };
  }

  unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
    observe(|calls| calls.release = calls.release.wrapping_add(1));
    unsafe { System.dealloc(pointer, layout) };
  }
}

#[cfg(feature = "profiling-allocator")]
#[global_allocator]
static INSTALLED: ProfilingAllocator<Controlled> =
  ProfilingAllocator::new(Controlled);

#[cfg(not(feature = "profiling-allocator"))]
#[global_allocator]
static INSTALLED: Controlled = Controlled;

/// Force an allocation while the thread is destroying local state.
struct FinalRequest;

impl Drop for FinalRequest {
  fn drop(&mut self) {
    let layout = Layout::new::<u64>();
    // SAFETY: The nonzero allocation is released once using its own layout.
    unsafe {
      let pointer = INSTALLED.alloc_zeroed(layout);
      if !pointer.is_null() {
        let zeroed = pointer.cast::<u64>().read() == 0;
        INSTALLED.dealloc(pointer, layout);
        FINISHED.store(zeroed, Ordering::Release);
      }
    }
  }
}

/// Verify layouts, exact method dispatch, success, failure and ownership.
///
/// # Arguments
/// - `allocator` - Allocator under test with controlled failures and call
///   accounting.
///
/// # Panics
/// If a layout is invalid or allocation behavior, ownership or dispatch differs
/// from the contract.
fn exercise(allocator: &impl GlobalAlloc) {
  let small = Layout::from_size_align(128, 64).unwrap();
  let large = Layout::from_size_align(512, 64).unwrap();
  let failure = Layout::from_size_align(513, 64).unwrap();
  OBSERVED.set(Some(Calls::default()));
  REENTER.set(true);
  // SAFETY: All layouts have positive sizes. Only the current live pointer
  // is accessed, and only initialized bytes are read after resizing.
  unsafe {
    let pointer = allocator.alloc(small);
    assert!(!pointer.is_null() && pointer.align_offset(64) == 0);
    pointer.write_bytes(0x5a, small.size());
    let grown = allocator.realloc(pointer, small, large.size());
    assert!(!grown.is_null() && grown.align_offset(64) == 0);
    assert_eq!(std::slice::from_raw_parts(grown, 128), &[0x5a; 128]);
    let failed = allocator.realloc(grown, large, failure.size());
    assert!(failed.is_null());
    assert_eq!(std::slice::from_raw_parts(grown, 128), &[0x5a; 128]);
    let shrunk = allocator.realloc(grown, large, small.size());
    assert!(!shrunk.is_null() && shrunk.align_offset(64) == 0);
    assert_eq!(std::slice::from_raw_parts(shrunk, 128), &[0x5a; 128]);
    allocator.dealloc(shrunk, small);

    let zeroed = allocator.alloc_zeroed(small);
    assert!(!zeroed.is_null() && zeroed.align_offset(64) == 0);
    assert_eq!(std::slice::from_raw_parts(zeroed, 128), &[0; 128]);
    allocator.dealloc(zeroed, small);
    assert!(allocator.alloc(failure).is_null());
    assert!(allocator.alloc_zeroed(failure).is_null());
  }
  let calls = OBSERVED.replace(None).unwrap();
  assert_eq!(
    calls,
    Calls {
      allocate: 2,
      zeroed: 3,
      resize: 3,
      release: 3
    }
  );
}

/// Compare direct and installed allocators in independent processes.
#[test]
fn allocator_contract() {
  const MODE: &str = "LAMBDA_TEST_ALLOCATOR_MODE";

  match std::env::var(MODE).as_deref() {
    Ok("direct") => exercise(&Controlled),
    Ok("installed") => {
      exercise(&INSTALLED);
      #[cfg(feature = "profiling-allocator")]
      let (recording, directory) = {
        let directory = std::env::temp_dir()
          .join(format!("lambda-allocator-{}", std::process::id()));
        let profiler = ProfilerBuilder::new()
          .with_output_directory(&directory)
          .build()
          .unwrap();
        let recording = profiler.start().unwrap();
        exercise(&INSTALLED);
        (recording, directory)
      };
      std::thread::spawn(|| FINAL_REQUEST.with(|_| {}))
        .join()
        .unwrap();
      assert!(FINISHED.load(Ordering::Acquire));
      #[cfg(feature = "profiling-allocator")]
      {
        recording.stop().unwrap().wait().unwrap();
        std::fs::remove_dir_all(directory).unwrap();
        exercise(&INSTALLED);
      }
    }
    _ => {
      for mode in ["direct", "installed"] {
        let output = Command::new(std::env::current_exe().unwrap())
          .args(["--exact", "allocator_contract", "--nocapture"])
          .env(MODE, mode)
          .output()
          .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
          output.status.success() && stdout.contains("1 passed"),
          "{mode} allocator failed: {stdout} {stderr}"
        );
        assert!(
          stderr.is_empty(),
          "unexpected allocator diagnostics: {stderr}"
        );
      }
    }
  }
}
