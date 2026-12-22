//! Keep the harness and unrelated allocator traffic outside the measurement.

#![allow(clippy::needless_return)]

use std::{
  alloc::{
    GlobalAlloc,
    Layout,
    System,
  },
  fs,
  path::Path,
  ptr,
  sync::{
    atomic::{
      AtomicPtr,
      Ordering,
    },
    Barrier,
  },
};

use lambda::profiling::{
  self,
  ProfileStream,
  ProfilerBuilder,
  ProfilingAllocator,
};
use serde_json::Value;

#[global_allocator]
static INSTALLED: ProfilingAllocator<System> = ProfilingAllocator::new(System);

/// Use a fixed valid layout for the controlled byte sequence.
///
/// # Arguments
/// - `size` - Requested allocation size in bytes.
///
/// # Returns
/// A layout with 16-byte alignment.
///
/// # Panics
/// If the requested size cannot form a valid layout.
fn layout(size: usize) -> Layout {
  return Layout::from_size_align(size, 16).unwrap();
}

/// Exercise the scope guard's early-return path after a successful resize.
///
/// # Arguments
/// - `fail` - Whether to exit the nested scope through the error path.
///
/// # Returns
/// Success after completing the normal child workload.
///
/// # Errors
/// Returns the deliberate early return when requested.
///
/// # Panics
/// If the controlled allocation or resize fails.
fn child(fail: bool) -> Result<(), &'static str> {
  let label = "game.child";
  let _child = profiling::scope!(label);
  // SAFETY: All layouts are nonzero. Replacement consumes the old storage.
  unsafe {
    let original = INSTALLED.alloc_zeroed(layout(128));
    assert!(!original.is_null());
    let replacement = INSTALLED.realloc(original, layout(128), 256);
    assert!(!replacement.is_null());
    INSTALLED.dealloc(replacement, layout(256));
  }
  if fail {
    return Err("early return");
  }
  return Ok(());
}

/// Record the same requests with and without application time. A prestarted
/// worker releases one parent allocation and makes its own unscoped request.
///
/// # Arguments
/// - `root` - Temporary parent directory for the recorded fixture.
/// - `timing` - Whether to collect application scope durations.
/// - `totals` - Whether to collect heap totals alongside attribution.
///
/// # Panics
/// If recording fails or scope attribution, request totals or stored
/// observations differ.
fn record(root: &Path, timing: bool, totals: bool) {
  let mut streams = vec![ProfileStream::AllocationScopes];
  if timing {
    streams.push(ProfileStream::Application);
  }
  if totals {
    streams.push(ProfileStream::Allocations);
  }

  let profiler = ProfilerBuilder::new()
    .with_output_directory(root)
    .with_streams(&streams)
    .build()
    .unwrap();

  let boundary = Barrier::new(2);
  let transfer = AtomicPtr::new(ptr::null_mut());

  let path = std::thread::scope(|threads| {
    threads.spawn(|| {
      boundary.wait();
      boundary.wait();
      // SAFETY: The parent has transferred exclusive ownership and will
      // not touch this pointer again. Both requests use their exact layout.
      unsafe {
        INSTALLED.dealloc(transfer.load(Ordering::Acquire), layout(64));
        let unscoped = INSTALLED.alloc(layout(16));
        assert!(!unscoped.is_null());
        INSTALLED.dealloc(unscoped, layout(16));
      }
      boundary.wait();
      boundary.wait();
    });

    boundary.wait();
    let recording = profiler.start().unwrap();
    {
      let _parent = profiling::scope!("game.parent");
      // SAFETY: Release the first request here. Transfer the other to the
      // worker after the child's guard has been dropped by the early exit.
      unsafe {
        let pointer = INSTALLED.alloc(layout(32));
        assert!(!pointer.is_null());
        INSTALLED.dealloc(pointer, layout(32));
        assert_eq!(child(true), Err("early return"));
        let sent = INSTALLED.alloc(layout(64));
        assert!(!sent.is_null());
        transfer.store(sent, Ordering::Release);
      }
      boundary.wait();
      boundary.wait();
    }

    let completion = recording.stop().unwrap();
    boundary.wait();
    return completion.wait().unwrap();
  });

  let snapshot = profiler.snapshot().unwrap();
  assert_eq!(snapshot.dropped(ProfileStream::AllocationScopes), 0);
  let mut groups = snapshot
    .allocation_scopes()
    .unwrap()
    .unwrap()
    .map(|group| (group.scope, group.stream, group.allocations, group.bytes))
    .collect::<Vec<_>>();
  groups.sort_by_key(|group| group.0);
  assert_eq!(
    groups,
    vec![
      (None, None, 1, 16),
      (Some("game.child"), Some(ProfileStream::Application), 2, 384),
      (Some("game.parent"), Some(ProfileStream::Application), 2, 96),
    ]
  );

  let activity = snapshot.allocation_totals().unwrap();
  assert_eq!(activity.is_some(), totals);
  if let Some(activity) = activity {
    assert_eq!((activity.allocations, activity.frees), (5, 5));
    assert_eq!((activity.allocated_bytes, activity.freed_bytes), (496, 496));
  }

  let summary: Value =
    serde_json::from_reader(fs::File::open(path.join("summary.json")).unwrap())
      .unwrap();
  let trace: Value =
    serde_json::from_reader(fs::File::open(path.join("trace.json")).unwrap())
      .unwrap();
  assert_eq!(
    summary["allocation_scopes"],
    trace["lambda"]["allocation_scopes"]
  );
  assert_eq!(
    summary["scopes"].as_array().unwrap().len(),
    if timing { 2 } else { 0 }
  );
  assert!(summary["gaps"].as_array().unwrap().is_empty());
  assert_eq!(summary.get("heap").is_some(), totals);

  println!("verified attribution {}", summary["allocation_scopes"]);
}

/// Excess labels cause a visible gap and cannot charge the enclosing scope.
///
/// # Arguments
/// - `root` - Temporary output directory for the label exhaustion run.
///
/// # Panics
/// If setup fails or an excess label is silently attributed to a parent.
fn exhausted_registry(root: &Path) {
  let labels: Vec<&'static str> = (0..257)
    .map(|index| {
      let label: &'static str =
        Box::leak(format!("game.label.{index}").into_boxed_str());
      return label;
    })
    .collect();
  let profiler = ProfilerBuilder::new()
    .with_output_directory(root)
    .with_streams(&[ProfileStream::AllocationScopes])
    .build()
    .unwrap();
  let recording = profiler.start().unwrap();
  for &label in &labels {
    let _guard = profiling::scope!(label);
    // SAFETY: The request is released once with its original layout.
    unsafe {
      let pointer = INSTALLED.alloc(layout(8));
      assert!(!pointer.is_null());
      INSTALLED.dealloc(pointer, layout(8));
    }
  }
  recording.stop().unwrap().wait().unwrap();
  let view = profiler.snapshot().unwrap();
  assert_eq!(view.dropped(ProfileStream::AllocationScopes), 1);
  assert_eq!(view.allocation_scopes().unwrap().unwrap().count(), 256);
  println!("verified bounded registry and visible loss");
}

/// Real backend allocations should identify the simulation step even when
/// the application selected no physics timings or counters.
///
/// # Arguments
/// - `root` - Output directory for the isolated physics session.
///
/// # Panics
/// If simulation or recording fails or the step loses its allocation
/// attribution.
#[cfg(all(feature = "profiling-physics", feature = "physics-2d"))]
fn engine_step(root: &Path) {
  use lambda::physics::{
    Collider2DBuilder,
    PhysicsWorld2DBuilder,
    RigidBody2DBuilder,
    RigidBodyType,
  };
  let mut world = PhysicsWorld2DBuilder::new().build().unwrap();
  let body = RigidBody2DBuilder::new(RigidBodyType::Dynamic)
    .build(&mut world)
    .unwrap();
  Collider2DBuilder::circle(0.5)
    .build(&mut world, body)
    .unwrap();
  let profiler = ProfilerBuilder::new()
    .with_output_directory(root)
    .with_streams(&[ProfileStream::AllocationScopes])
    .build()
    .unwrap();
  let recording = profiler.start().unwrap();
  world.step();
  let path = recording.stop().unwrap().wait().unwrap();
  let view = profiler.snapshot().unwrap();
  assert!(view
    .allocation_scopes()
    .unwrap()
    .unwrap()
    .any(|group| group.scope == Some("physics.step")
      && group.stream == Some(ProfileStream::Physics)
      && group.allocations > 0
      && group.bytes > 0));
  let summary: Value =
    serde_json::from_reader(fs::File::open(path.join("summary.json")).unwrap())
      .unwrap();
  assert!(summary["scopes"].as_array().unwrap().is_empty());
  assert!(summary["counters"].as_array().unwrap().is_empty());
  println!("verified physics origin without timings");
}

/// Keep a worker scope open across a restart that reuses its label slot.
///
/// # Arguments
/// - `root` - Local directory shared by both sessions.
///
/// # Panics
/// If registration or recording fails, or stale attribution survives.
fn stale_worker(root: &Path) {
  let builder = ProfilerBuilder::new()
    .with_output_directory(root)
    .with_streams(&[
      ProfileStream::AllocationScopes,
      #[cfg(feature = "profiling-allocation-stacks")]
      ProfileStream::AllocationStacks,
    ]);
  #[cfg(feature = "profiling-allocation-stacks")]
  let builder =
    builder.with_allocation_stacks(profiling::AllocationStackPolicy {
      every: 1,
      scope: Some("old"),
      ..Default::default()
    });
  let profiler = builder.build().unwrap();
  let first = profiler.start().unwrap();
  let barrier = Barrier::new(2);
  let worker = profiler.clone();
  std::thread::scope(|threads| {
    threads.spawn(|| {
      let _registration = worker.register_thread().unwrap();
      let _old = profiling::scope!("old");
      barrier.wait();
      barrier.wait();

      let request = layout(512);
      // SAFETY: This nonzero block is released with the original layout.
      unsafe {
        let pointer = INSTALLED.alloc(request);
        assert!(!pointer.is_null());
        INSTALLED.dealloc(pointer, request);
      }
      barrier.wait();
    });
    barrier.wait();
    first.stop().unwrap().wait().unwrap();
    let second = profiler.start().unwrap();
    drop(profiling::scope!("replacement"));
    barrier.wait();
    barrier.wait();
    second.stop().unwrap().wait().unwrap();
  });

  let snapshot = profiler.snapshot().unwrap();
  let mut groups = snapshot.allocation_scopes().unwrap().unwrap();
  assert!(groups.all(|group| group.scope.is_none()));
  assert!(snapshot
    .allocation_scopes()
    .unwrap()
    .unwrap()
    .any(|group| group.bytes >= 512));
  #[cfg(feature = "profiling-allocation-stacks")]
  assert_eq!(snapshot.allocation_stacks().unwrap().eligible, 0);
  println!("verified stale worker attribution and filters");
}

/// Use distinct sessions so stale scope state cannot leak across selection.
fn main() {
  let directory =
    std::env::temp_dir().join(format!("lambda-origins-{}", std::process::id()));
  record(&directory, false, false);
  record(&directory, true, false);
  #[cfg(feature = "profiling-allocations")]
  record(&directory, true, true);
  exhausted_registry(&directory);
  stale_worker(&directory);
  #[cfg(all(feature = "profiling-physics", feature = "physics-2d"))]
  engine_step(&directory);
  fs::remove_dir_all(directory).unwrap();
}
