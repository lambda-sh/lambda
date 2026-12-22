//! Bounded, thread-local diagnostics for an individual render phase.
//! No device-wide error handler is replaced and no device poll is required.

use std::{
  future::Future,
  pin::pin,
  task::{
    Context,
    Poll,
    Waker,
  },
};

use super::gpu::Gpu;

/// The first report of one category in the measured phase.
#[derive(Debug, PartialEq, Eq)]
pub enum Report {
  /// No matching report was delivered in this scope.
  Clear,
  /// The backend did not resolve this check immediately.
  Incomplete,
  /// Invalid resources or commands.
  Validation(String),
  /// A driver or device implementation failure.
  Internal(String),
  /// Insufficient memory for the requested operation.
  OutOfMemory(String),
}

/// Error scopes covering work on one device and thread.
///
/// Store the innermost guard first so unwinding also drops the guards
/// in reverse order of creation.
#[must_use]
pub struct RenderChecks {
  /// Memory, internal and validation guards in the order they must be popped.
  guards: [wgpu::ErrorScopeGuard; 3],
}

impl RenderChecks {
  /// Start collecting errors for a single phase.
  ///
  /// # Arguments
  /// - `gpu` - Device used by the operations in the phase.
  ///
  /// # Returns
  /// A thread-bound guard. Finish nested checks before their parent.
  pub fn begin(gpu: &Gpu) -> Self {
    let device = gpu.device();
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
    let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    return Self {
      guards: [memory, internal, validation],
    };
  }

  /// Pop all three scopes without waiting for device work.
  ///
  /// # Returns
  /// One outcome per category. Native backends resolve these scopes on
  /// pop. An unresolved check never counts as a clean result.
  pub fn finish(self) -> [Report; 3] {
    return self.guards.map(|guard| inspect(guard.pop()));
  }
}

/// Poll exactly once. A backend that defers validation cannot hold up
/// the application thread or leak a pending future into a later session.
///
/// # Arguments
/// - `result` - Future returned when the device error scope was popped.
///
/// # Returns
/// The reported backend error, `Report::Clear` for success or
/// `Report::Incomplete` if still pending.
fn inspect(result: impl Future<Output = Option<wgpu::Error>>) -> Report {
  let mut result = pin!(result);
  return match result
    .as_mut()
    .poll(&mut Context::from_waker(Waker::noop()))
  {
    Poll::Pending => Report::Incomplete,
    Poll::Ready(None) => Report::Clear,
    Poll::Ready(Some(error)) => match error {
      wgpu::Error::Validation { .. } => Report::Validation(error.to_string()),
      wgpu::Error::Internal { .. } => Report::Internal(error.to_string()),
      wgpu::Error::OutOfMemory { .. } => Report::OutOfMemory(error.to_string()),
    },
  };
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::wgpu::{
    gpu::GpuBuilder,
    instance::InstanceBuilder,
  };

  /// A result awaiting device progress must be distinct from no error.
  #[test]
  fn deferred_check_is_incomplete() {
    assert_eq!(inspect(std::future::pending()), Report::Incomplete);
    assert_eq!(inspect(std::future::ready(None)), Report::Clear);
  }

  /// A command referencing a destroyed resource is rejected at submission.
  /// A later clean operation must not inherit the previous diagnostic.
  ///
  /// # Panics
  /// Fails if submission acceptance or either error scope is incorrect.
  #[test]
  fn destroyed_buffer_exposes_submission_validation() {
    let instance = InstanceBuilder::new().with_label("render-checks").build();
    let Ok(gpu) = GpuBuilder::new()
      .with_label("render-checks")
      .build(&instance, None)
    else {
      eprintln!("Skipping render diagnostics without a compatible device");
      return;
    };
    let outer = RenderChecks::begin(&gpu);
    let device = gpu.device();
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
      label: Some("destroyed-before-submit"),
      size: 16,
      usage: wgpu::BufferUsages::COPY_DST,
      mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.clear_buffer(&buffer, 0, None);
    let commands = encoder.finish();
    buffer.destroy();
    let check = RenderChecks::begin(&gpu);
    assert!(!gpu.submit_raw([commands]));
    let results = check.finish();
    assert!(
      matches!(&results[2], Report::Validation(reason) if !reason.is_empty()),
      "{results:?}"
    );
    let clean = RenderChecks::begin(&gpu);
    assert!(gpu.submit_raw([]));
    assert!(clean.finish().iter().all(|report| *report == Report::Clear));
    assert!(outer.finish().iter().all(|report| *report == Report::Clear));
    println!("Verified isolated backend rejection and clean submission");
  }
}
