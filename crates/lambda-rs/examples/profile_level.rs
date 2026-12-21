//! Measure one level buffer in an application that installs its own wrapper.
//!
//! ```sh
//! cargo run -p lambda-rs --example profile_level \
//!   --features profiling-allocations
//! ```

#![allow(clippy::needless_return)]

use std::alloc::System;

use lambda::profiling::{
  ProfileStream,
  ProfilerBuilder,
  ProfilerError,
  ProfilingAllocator,
};

#[global_allocator]
static ALLOCATOR: ProfilingAllocator<System> = ProfilingAllocator::new(System);

/// Create, use, and release a level before inspecting the final snapshot.
///
/// # Returns
/// Success after stopping the recording and inspecting any available totals.
///
/// # Errors
/// Reports profiler configuration, session or heap measurement failures.
fn main() -> Result<(), ProfilerError> {
  let profiler = ProfilerBuilder::new()
    .with_streams(&[ProfileStream::Allocations])
    .with_allocation_totals(true)
    .build()?;
  let recording = profiler.start()?;
  let level = vec![0_u8; 1_048_576];
  std::hint::black_box(&level);
  drop(level);
  let directory = recording.stop()?.wait()?;
  if let Some(snapshot) = profiler.snapshot() {
    if let Some(totals) = snapshot.allocation_totals()? {
      println!(
        "Allocated {} bytes, freed {} bytes, net {} bytes",
        totals.allocated_bytes, totals.freed_bytes, totals.net_bytes
      );
    }
  }
  println!("Saved session {}", directory.display());
  return Ok(());
}
