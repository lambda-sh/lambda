//! Independent frame-time benchmark. Run from the workspace root with
//! `cargo bench -p lambda-rs --bench profiler_overhead -- --scene simulation`
//! and append `--mode off --frames 10000`. Standard output is one JSON
//! document per run. Frame numbers start at one after warmup.

#![allow(clippy::needless_return)]

mod workload;

use std::{
  env,
  process::ExitCode,
  time::Instant,
};

/// Keep the timer independent of the engine and serialize after measurement.
fn main() -> ExitCode {
  let arguments: Vec<_> = env::args().collect();
  let origin = Instant::now();
  match workload::run(&arguments, || origin.elapsed()) {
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
