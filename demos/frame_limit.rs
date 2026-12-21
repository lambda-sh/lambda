#![allow(clippy::needless_return)]

//! Shared launch behavior for demos without their own command-line parser.

use std::{
  ffi::OsString,
  num::NonZeroU64,
};

use lambda::{
  runtime::{
    start_runtime,
    Runtime,
  },
  runtimes::ApplicationRuntimeBuilder,
};

/// Reject malformed limits before creating a window or starting a session.
///
/// # Arguments
/// - `arguments` - Demo arguments after the executable name.
///
/// # Returns
/// The positive frame limit, or `None` when launched without arguments.
///
/// # Errors
/// Rejects unknown or extra arguments and missing, invalid or zero counts.
fn parse(
  mut arguments: impl Iterator<Item = OsString>,
) -> Result<Option<NonZeroU64>, &'static str> {
  let Some(option) = arguments.next() else {
    return Ok(None);
  };
  if option != "--frames" {
    return Err("expected --frames N or no arguments");
  }
  let frames = arguments
    .next()
    .and_then(|value| value.to_str()?.parse::<NonZeroU64>().ok())
    .ok_or("--frames requires a positive integer")?;
  if arguments.next().is_some() {
    return Err("specify only one --frames N argument");
  }
  return Ok(Some(frames));
}

/// Run a demo interactively or stop after an explicit update count.
///
/// # Arguments
/// - `builder` - The configured demo, including any default frame limit.
///
/// # Returns
/// Success after the runtime exits. An explicit `--frames N` overrides the
/// demo default and propagates runtime errors to the benchmark supervisor.
///
/// # Errors
/// Returns invalid arguments or the bounded runtime's launch
/// or recording error.
pub fn run_demo(
  builder: ApplicationRuntimeBuilder,
) -> Result<(), Box<dyn std::error::Error>> {
  if let Some(frames) = parse(std::env::args_os().skip(1))? {
    builder.with_frame_limit(frames).build().run()?;
  } else {
    start_runtime(builder.build());
  }
  return Ok(());
}

#[cfg(test)]
mod tests {
  use super::*;

  /// An omitted limit preserves interactive and scripted defaults.
  #[test]
  fn optional_positive_frame_limit() {
    assert_eq!(parse(std::iter::empty()), Ok(None));
    assert_eq!(
      parse(["--frames", "3"].into_iter().map(OsString::from)),
      Ok(NonZeroU64::new(3))
    );
  }

  /// Never silently fall back to an unlimited run on a typo.
  #[test]
  fn invalid_limits_stop_before_launch() {
    for arguments in [
      "--frame 5",
      "--frames",
      "--frames 0",
      "--frames -1",
      "--frames 1.5",
      "--frames 18446744073709551616",
      "--frames 2 --frames 3",
    ] {
      assert!(parse(arguments.split_whitespace().map(OsString::from)).is_err());
    }
  }
}
