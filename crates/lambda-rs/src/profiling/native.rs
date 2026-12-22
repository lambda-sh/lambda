//! Resolve native capture ownership before creating any runtime devices.

mod standalone;
pub(crate) use standalone::{
  setup,
  RuntimeScope,
};

use super::{
  active,
  CaptureMode,
  ProfileStream,
  Profiler,
  ProfilerBuilder,
  ProfilerError,
  Recording,
};

/// Select the standard streams and any requested extra detail at launch.
///
/// # Returns
/// A prepared handle, or none for an unset or disabled launch.
///
/// # Errors
/// Reports malformed settings and requests unsupported by this build.
fn configured() -> Result<Option<Profiler>, ProfilerError> {
  let mut builder = ProfilerBuilder::from_env();
  if matches!(builder.mode, Some(Ok(CaptureMode::Off))) {
    return Ok(None);
  }

  if let Some(detail) = std::env::var_os("LAMBDA_PROFILE_DETAIL") {
    let names = detail.to_str().ok_or_else(|| {
      ProfilerError::Invalid(
        "LAMBDA_PROFILE_DETAIL must be valid Unicode".into(),
      )
    })?;
    for name in names.split(',').map(str::trim) {
      let stream = match name {
        "runtime" => ProfileStream::Runtime,
        "render" => ProfileStream::Render,
        "gpu" => ProfileStream::Gpu,
        "physics" => ProfileStream::Physics,
        "audio" => ProfileStream::Audio,
        "render-errors" => {
          builder = builder.with_render_error_tracking(true);
          continue;
        }
        _ => {
          return Err(ProfilerError::Invalid(format!(
            "unknown LAMBDA_PROFILE_DETAIL value {name:?}, choose runtime, \
             render, gpu, physics, audio or render-errors"
          )));
        }
      };
      builder.detail.push(stream);
    }
  }
  return builder.build().map(Some);
}

/// Save the final window of a rolling launch without a caller-held handle.
///
/// # Arguments
/// - `recording` - Session owned by Lambda.
/// - `save_window` - Whether to retain the most recent rolling history.
///
/// # Returns
/// Success once publication has completed outside the event loop.
///
/// # Errors
/// Reports a failed recording or window write. Always finish the session
/// even if the save request fails.
fn finish(
  recording: Recording,
  save_window: bool,
) -> Result<(), ProfilerError> {
  let capture = save_window.then(|| recording.save_recent());
  recording.stop()?.wait()?;
  if let Some(request) = capture {
    request?.wait()?;
  }
  return Ok(());
}

/// Run the application with one chosen owner and finalize on ordinary errors.
///
/// # Arguments
/// - `attached` - Optional application configuration, including explicit off.
/// - `run_loop` - Runtime entry point that receives the selected handle.
///
/// # Returns
/// Success when the loop and any Lambda-owned publication both succeed.
///
/// # Errors
/// Reports configuration, startup, runtime or publication failures. Preserve
/// the original runtime error if shutdown also fails.
pub(crate) fn run(
  attached: Option<Profiler>,
  run_loop: impl FnOnce(Option<Profiler>) -> Result<(), String>,
) -> Result<(), String> {
  let _scope = RuntimeScope::enter();
  let owner = active::owner();
  let earlier = standalone::claim(owner.as_ref());
  let (handle, recording, save_window) = if let Some(profiler) = attached {
    // An explicit configuration supersedes earlier windowless work.
    if let Some((recording, rolling)) = earlier {
      finish(recording, rolling).map_err(|error| error.to_string())?;
    }
    let recording = profiler.launch().map_err(|error| error.to_string())?;
    (profiler, recording, false)
  } else if let Some(profiler) = owner {
    let Some((recording, rolling)) = earlier else {
      return run_loop(Some(profiler));
    };
    (profiler, Some(recording), rolling)
  } else {
    let Some(profiler) = configured().map_err(|error| error.to_string())?
    else {
      return run_loop(None);
    };
    let save_window = profiler.mode() == CaptureMode::Rolling;
    let recording = profiler.start().map_err(|error| error.to_string())?;
    (profiler, Some(recording), save_window)
  };

  let result = run_loop(Some(handle));
  if let Some(recording) = recording {
    if let Err(error) = finish(recording, save_window) {
      if result.is_ok() {
        return Err(error.to_string());
      }
      logging::error!("Profiler finalization failed: {}", error);
    }
  }
  return result;
}

#[cfg(test)]
mod tests;
