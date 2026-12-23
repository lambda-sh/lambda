//! Parse the verification scenario before allocating runtime resources.

use std::{
  ffi::OsString,
  num::NonZeroU64,
};

/// Optional controls for repeatable runs of the profiler demo.
#[derive(Default)]
pub(super) struct Options {
  /// Whether to start a manual recording for this run.
  pub(super) capture: bool,
  /// Whether to exercise the simulation without requiring a recording.
  pub(super) smoke: bool,
  /// Whether to request detailed runtime measurements.
  pub(super) detail: bool,
  /// Whether to install the observer alongside the simulation.
  pub(super) two_components: bool,
  /// Whether to fail attachment before the first update.
  pub(super) fail_attach: bool,
  /// Whether to exercise shutdown after an update failure.
  pub(super) fail_first: bool,
  /// Optional positive update budget for repeatable runs.
  pub(super) frames: Option<NonZeroU64>,
}

impl Options {
  /// Validate the update limit before opening a window or starting a session.
  ///
  /// # Arguments
  /// - `arguments` - Demo options following the executable name.
  ///
  /// # Returns
  /// The requested capture settings, simulation options and optional frame
  /// limit.
  ///
  /// # Errors
  /// Rejects unknown arguments, repeated frame limits and missing, invalid
  /// or zero counts.
  pub(super) fn parse(
    mut arguments: impl Iterator<Item = OsString>,
  ) -> Result<Self, &'static str> {
    let mut options = Self::default();
    while let Some(argument) = arguments.next() {
      match argument.to_str() {
        Some("--capture") => options.capture = true,
        Some("--runtime-detail") => {
          options.capture = true;
          options.detail = true;
        }
        Some("--two-components") => options.two_components = true,
        Some("--smoke") => options.smoke = true,
        Some("--fail-attach") => options.fail_attach = true,
        Some("--fail-first-update") => options.fail_first = true,
        Some("--frames") => {
          if options.frames.is_some() {
            return Err("specify --frames only once");
          }
          let frames = arguments
            .next()
            .and_then(|value| value.to_str()?.parse().ok())
            .ok_or("--frames requires a positive integer")?;
          options.frames = Some(frames);
        }
        _ => {
          return Err(
            "expected --capture, --runtime-detail, --two-components, \
             --smoke, --fail-attach, --fail-first-update or --frames N",
          );
        }
      }
    }

    return Ok(options);
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// A finite run does not implicitly opt into the profiling scenario.
  #[test]
  fn frame_limit_is_independent_of_capture() {
    let defaults = Options::parse(std::iter::empty()).unwrap();
    assert!(defaults.frames.is_none());
    let limited =
      Options::parse(["--frames", "1"].into_iter().map(OsString::from))
        .unwrap();
    assert_eq!(limited.frames, NonZeroU64::new(1));
    assert!(!limited.capture && !limited.smoke && !limited.fail_first);
    let capture = Options::parse(
      ["--capture", "--frames", "6", "--fail-first-update"]
        .into_iter()
        .map(OsString::from),
    )
    .unwrap();
    assert_eq!(capture.frames, NonZeroU64::new(6));
    assert!(capture.capture && capture.fail_first);
  }

  /// Selecting detail requests a capture. A second listener alone does not.
  #[test]
  fn runtime_detail_is_explicit() {
    let detail =
      Options::parse(["--runtime-detail"].into_iter().map(OsString::from))
        .unwrap();
    assert!(detail.capture && detail.detail);
    let second =
      Options::parse(["--two-components"].into_iter().map(OsString::from))
        .unwrap();
    assert!(second.two_components && !second.capture && !second.detail);
  }

  /// Unknown flags must fail before a mistyped limit opens a window.
  #[test]
  fn unknown_options_stop_before_launch() {
    for option in ["--frame", "--capture-all", "extra"] {
      let arguments = ["--smoke", "--frames", "2", option];
      assert!(
        Options::parse(arguments.into_iter().map(OsString::from)).is_err()
      );
    }
  }

  /// Invalid frame limits must never silently start an unlimited run.
  #[test]
  fn reject_invalid_frame_limits() {
    for arguments in [
      "--frames",
      "--frames 0",
      "--frames -1",
      "--frames 1.5",
      "--frames --capture",
      "--frames 18446744073709551616",
      "--frames 1 --frames 2",
    ] {
      assert!(
        Options::parse(arguments.split_whitespace().map(OsString::from))
          .is_err(),
        "{arguments}"
      );
    }
  }
}
