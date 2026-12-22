//! Windowless programs have no runtime boundary at which to drain the writer.
//! Transfer only the consumer controls to process storage. The producer and
//! its thread-bound guard never cross threads.

use std::{
  io::Write,
  marker::PhantomData,
  sync::{
    atomic::{
      AtomicUsize,
      Ordering,
    },
    Mutex,
    Once,
  },
};

use super::{
  configured,
  CaptureMode,
  ProfilerError,
  Recording,
};
use crate::profiling::{
  translate,
  CaptureCompletion,
  ManualSession,
};

/// Number of component construction or event loop scopes in this process.
static RUNTIMES: AtomicUsize = AtomicUsize::new(0);

/// Prevent a native constructor from competing with runtime launch policy.
#[must_use]
pub(crate) struct RuntimeScope {
  /// Only `enter` can create a guard and balance the decrement in Drop.
  _private: (),
}

impl RuntimeScope {
  /// Reserve launch decisions for the runtime, including nested setup.
  ///
  /// # Returns
  /// A guard that restores standalone eligibility on ordinary or early exit.
  pub(crate) fn enter() -> Self {
    RUNTIMES.fetch_add(1, Ordering::AcqRel);
    return Self { _private: () };
  }
}

impl Drop for RuntimeScope {
  fn drop(&mut self) {
    RUNTIMES.fetch_sub(1, Ordering::AcqRel);
  }
}

/// Transferable publication controls for a single standalone session.
struct Standalone {
  /// Exclusive consumer and shutdown controls, independent of producer state.
  session: ManualSession,
  /// Save the last rolling window before closing admission.
  save_window: bool,
}

/// The owning runtime or the process exit callback consumes these once.
static PENDING: Mutex<Option<Standalone>> = Mutex::new(None);

/// Take the shutdown controls without holding a lock during publication.
///
/// # Returns
/// The standalone session, if neither shutdown path has claimed it.
fn take() -> Option<Standalone> {
  return PENDING
    .lock()
    .unwrap_or_else(|error| error.into_inner())
    .take();
}

/// Transfer an earlier native launch into the owning thread's event loop.
///
/// # Arguments
/// - `owner` - Current thread's owner handle, absent on unrelated threads.
///
/// # Returns
/// The thread-bound recording and whether to save its last rolling window.
pub(super) fn claim(
  owner: Option<&super::Profiler>,
) -> Option<(Recording, bool)> {
  owner?;
  let pending = take()?;
  let recording = Recording {
    session: Some(pending.session),
    local: PhantomData,
  };
  return Some((recording, pending.save_window));
}

/// Drain the writer after normal process exit, even if the original
/// producer's thread-local state has already been destroyed.
///
/// # Returns
/// Success after any remaining session and its rolling capture are published.
///
/// # Errors
/// Reports a rejected window or a failed write after waiting for shutdown.
fn publish() -> Result<(), ProfilerError> {
  let Some(pending) = take() else {
    return Ok(());
  };

  #[cfg(all(feature = "profiling-audio", feature = "audio-output-device"))]
  crate::profiling::audio::callback::deactivate();

  let capture = pending.save_window.then(|| {
    return CaptureCompletion::request(pending.session.saver());
  });
  pending.session.stop().wait().map_err(translate)?;
  if let Some(request) = capture {
    request?.wait()?;
  }
  return Ok(());
}

/// Keep failures inside the native callback, including errors writing stderr.
extern "C" fn at_exit() {
  let _ = std::panic::catch_unwind(|| {
    if let Err(error) = publish() {
      let _ = writeln!(
        std::io::stderr(),
        "Lambda profiler finalization failed: {error}"
      );
    }
  });
}

/// Install the normal-exit fallback before admitting any measurements.
///
/// # Returns
/// Success when disabled or when the process owns a new recording.
///
/// # Errors
/// Reports invalid launch settings, unavailable cleanup or startup failure.
fn begin() -> Result<(), ProfilerError> {
  let Some(profiler) = configured()? else {
    return Ok(());
  };
  if !lambda_platform::process::on_exit(at_exit) {
    return Err(ProfilerError::Recording(
      "cannot register normal-exit cleanup for native profiling".into(),
    ));
  }

  let mut recording = profiler.start()?;
  let mut pending = PENDING.lock().unwrap_or_else(|error| error.into_inner());
  *pending = recording.session.take().map(|session| Standalone {
    session,
    save_window: profiler.mode() == CaptureMode::Rolling,
  });
  return Ok(());
}

/// Read launch settings once on first standalone setup. Never call from a
/// device callback, a world step or a render command.
pub(crate) fn setup() {
  static LAUNCH: Once = Once::new();
  if ManualSession::is_reserved() || RUNTIMES.load(Ordering::Acquire) != 0 {
    return;
  }
  LAUNCH.call_once(|| {
    if let Err(error) = begin() {
      let _ =
        writeln!(std::io::stderr(), "Lambda profiler launch failed: {error}");
    }
  });
}
