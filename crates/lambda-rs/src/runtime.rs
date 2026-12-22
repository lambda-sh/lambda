//! Runtime definition & functions for executing lambda applications.

use std::fmt::Debug;

use logging;

/// A runtime is an important but simple type in lambda that is responsible for
/// executing the application. The event loop for the application is started
/// within the runtime and should live for the duration of the application.
pub trait Runtime<RuntimeResult, RuntimeError>
where
  RuntimeResult: Sized + Debug,
  RuntimeError: Sized + Debug,
{
  type Component;
  fn on_start(&mut self);
  fn on_stop(&mut self);
  fn run(self) -> Result<RuntimeResult, RuntimeError>;
}

/// Run the application and finish pending profile writes before logging exit.
///
/// # Arguments
/// - `runtime` - The application that owns the calling thread until shutdown.
///
/// # Returns
/// Returns after success or failure. The runtime result is logged.
pub fn start_runtime<R: Sized + Debug, E: Sized + Debug, T: Runtime<R, E>>(
  runtime: T,
) {
  #[cfg(feature = "profiling-core")]
  let (runtime_result, published) =
    lambda_profiler::recording::finish_on_return(|| runtime.run());
  #[cfg(feature = "profiling-core")]
  if !published {
    logging::error!(
      "Profiler publication failed. Check the recording completion for details."
    );
  }
  #[cfg(not(feature = "profiling-core"))]
  let runtime_result = runtime.run();
  match runtime_result {
    Ok(_) => {
      logging::info!("Runtime finished successfully.");
    }
    Err(e) => {
      logging::fatal!("Runtime panicked because: {:?}", e);
    }
  }
}
