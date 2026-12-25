//! Run a short local suite or select one case with `--workload redraw`.
//! Local runs check work counts and give rough timings. Pass `--baseline`
//! for the full reference workload before comparing saved measurements.
//! Use `--frames` and `--warmup` to customize a local run.
//! Pin the reference machine with `--hardware`, `--driver` and `--backend`.
//! Save standard output as JSON Lines. Use `--check-allocations` with the
//! allocation build to isolate warm redraws. See `comparison` for paired
//! timing checks on two sets of saved reports.

#![allow(clippy::needless_return)]

#[macro_use]
#[path = "../../tests/support/fonts.rs"]
mod font_fixtures;

use lambda as engine;
#[cfg(feature = "profiling-allocation-scopes")]
mod allocation;
mod comparison;
mod driver;
mod report;
mod workload;

use std::process::ExitCode;

/// Attribute heap traffic only in this dedicated benchmark executable.
#[cfg(feature = "profiling-allocation-scopes")]
#[global_allocator]
static ALLOCATOR: lambda::profiling::ProfilingAllocator<std::alloc::System> =
  lambda::profiling::ProfilingAllocator::new(std::alloc::System);

/// Reports each workload on standard output after it has finished.
///
/// # Returns
/// Success only when the full requested run was validated.
fn main() -> ExitCode {
  match driver::run(std::env::args().skip(1).collect()) {
    Ok(()) => return ExitCode::SUCCESS,
    Err(error) => {
      eprintln!("text_rendering: {error}");
      return ExitCode::FAILURE;
    }
  }
}
