//! Independent frame-time benchmark. Run from the workspace root with
//! `cargo bench -p lambda-rs --bench profiler_overhead -- --scene simulation`
//! and append `--mode off --frames 10000`. For an instrumented binary add
//! `--features profiling-runtime` before `--` and select `--mode inactive`
//! or `--mode recording`. Standard output is one JSON
//! document per run. Frame numbers start at one after warmup.
//!
//! For release comparisons build with `--features profiling` and run
//! `inactive`, `rolling` and `automatic` against the compiled-out `off`.
//! Include `physics-2d` on both sides for the physics workload. Windowless
//! runs have no deliberate waits or presentations. Their intervals measure
//! active work, and only runtime-driven scenes evaluate hitch triggers.
//!
//! Use `--scene physics` with `physics-2d` to measure a fixed 2D world.
//! Compare `off` against `inactive` and `recording` with `profiling-physics`,
//! then `detail` with `profiling-physics-detail`.
//!
//! For surface workloads use `--scene instanced` or `--scene offscreen`.
//! Compare `off` against `inactive`, `rolling` and `automatic` with
//! `profiling-render,profiling-runtime`. The `errors` mode additionally
//! requires `profiling-render-errors` and measures its cost in isolation.

#![allow(clippy::needless_return)]

mod workload;

use std::{
  env,
  process::ExitCode,
  time::Instant,
};

/// Keep the timer independent of the engine and serialize after measurement.
///
/// # Returns
/// A successful exit status after printing the report, or failure when
/// measurement fails.
fn main() -> ExitCode {
  let arguments: Vec<_> = env::args().collect();
  let origin = Instant::now();
  match workload::measure(&arguments, || origin.elapsed()) {
    Ok(report) => {
      println!("{report}");
      return ExitCode::SUCCESS;
    }
    Err(error) => {
      eprintln!("profiler_overhead: {error}");
      return ExitCode::FAILURE;
    }
  }
}
