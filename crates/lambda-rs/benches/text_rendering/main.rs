//! Run all text workloads in independent processes or select one with
//! `--workload redraw`. Short runs via `--frames 4` are smoke checks only.

#![allow(clippy::needless_return)]

use lambda as engine;
mod driver;
mod report;
mod workload;

use std::process::ExitCode;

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
