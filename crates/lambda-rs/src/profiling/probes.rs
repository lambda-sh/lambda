//! Select macros when compiling Lambda. The caller never tests Cargo flags.

use std::{
  marker::PhantomData,
  rc::Rc,
};

#[cfg(feature = "profiling-core")]
use super::active;

/// Thread-bound guard returned by `scope!`. Bind it until the measured
/// operation ends. Returning early also closes the scope.
#[must_use]
pub struct ScopeGuard {
  /// Open scope, absent when this probe did not begin recording.
  #[cfg(feature = "profiling-core")]
  pub(super) token: Option<active::Token>,
  /// Keep scope exit on the same thread as entry.
  local: PhantomData<Rc<()>>,
}

impl ScopeGuard {
  /// Share the same exit path for engine and application scopes.
  ///
  /// # Arguments
  /// - `token` - Optional identity of a successfully opened scope.
  ///
  /// # Returns
  /// A guard that closes the supplied scope on drop or remains inert without a
  /// token.
  #[cfg(feature = "profiling-core")]
  pub(super) fn from_token(token: Option<active::Token>) -> Self {
    return Self {
      token,
      local: PhantomData,
    };
  }

  /// Construct a guard for a skipped measurement.
  ///
  /// # Returns
  /// An inert guard with no recording state.
  #[doc(hidden)]
  #[inline]
  pub fn inactive() -> Self {
    return Self {
      #[cfg(feature = "profiling-core")]
      token: None,
      local: PhantomData,
    };
  }

  /// Check thread registration before evaluating macro arguments.
  ///
  /// # Returns
  /// True if the current thread accepts measurements.
  #[cfg(feature = "profiling-core")]
  #[doc(hidden)]
  #[inline]
  pub fn enabled() -> bool {
    return super::ManualSession::is_reserved() && active::enabled();
  }

  /// Check whether a scope label is needed for timing or
  /// allocation attribution.
  ///
  /// # Returns
  /// True when the registered thread consumes application scope labels.
  #[cfg(feature = "profiling-core")]
  #[doc(hidden)]
  pub fn scope_enabled() -> bool {
    return super::ManualSession::is_reserved() && active::scopes_enabled();
  }

  /// Enter a scope on the current thread.
  ///
  /// # Arguments
  /// - `label` - Static application metric name.
  ///
  /// # Returns
  /// A guard that closes this scope when dropped.
  #[cfg(feature = "profiling-core")]
  #[doc(hidden)]
  #[inline]
  pub fn enter(label: &'static str) -> Self {
    if !super::ManualSession::is_reserved() {
      return Self::inactive();
    }
    return Self::from_token(active::enter(label));
  }

  /// Publish a probe without a duration.
  ///
  /// # Arguments
  /// - `label` - Static application metric name.
  /// - `value` - Numeric sample or no value for an instant.
  ///
  /// # Returns
  /// No value. The consumer handles delivery and loss reporting.
  #[cfg(feature = "profiling-core")]
  #[doc(hidden)]
  pub fn sample(label: &'static str, value: Option<f64>) {
    active::sample(label, value);
  }
}

#[cfg(feature = "profiling-core")]
impl Drop for ScopeGuard {
  #[inline]
  fn drop(&mut self) {
    if let Some(token) = self.token.take() {
      active::exit(token);
    }
  }
}

/// Measure a named operation until the returned guard leaves scope.
#[cfg(feature = "profiling-core")]
#[macro_export]
macro_rules! lambda_profile_scope {
  // A literal needs no evaluation guard. Enter checks registration while
  // opening the scope, avoiding a second thread-local lookup.
  ($label:literal $(,)?) => {{
    $crate::profiling::ScopeGuard::enter($label)
  }};
  ($label:expr $(,)?) => {{
    if $crate::profiling::ScopeGuard::scope_enabled() {
      $crate::profiling::ScopeGuard::enter($label)
    } else {
      $crate::profiling::ScopeGuard::inactive()
    }
  }};
}

/// Type-check the label and return an inert guard without evaluating it.
#[cfg(not(feature = "profiling-core"))]
#[macro_export]
macro_rules! lambda_profile_scope {
  ($label:expr $(,)?) => {{
    // Probe-only bindings must count as used even in compiled-out builds.
    if false {
      let _: &'static str = $label;
    }
    $crate::profiling::ScopeGuard::inactive()
  }};
}

/// Record a numeric sample. Summaries use the latest observation unless
/// `ProfilerBuilder::with_counter` specifies another rule.
#[cfg(feature = "profiling-core")]
#[macro_export]
macro_rules! lambda_profile_counter {
  ($label:expr, $value:expr $(,)?) => {{
    if $crate::profiling::ScopeGuard::enabled() {
      $crate::profiling::ScopeGuard::sample(
        $label,
        ::core::option::Option::Some(($value) as f64),
      );
    }
  }};
}

/// Type-check the label and numeric sample without evaluating either.
#[cfg(not(feature = "profiling-core"))]
#[macro_export]
macro_rules! lambda_profile_counter {
  ($label:expr, $value:expr $(,)?) => {{
    if false {
      let _: &'static str = $label;
      let _ = ($value) as f64;
    }
  }};
}

/// Mark an instant on the recording timeline.
#[cfg(feature = "profiling-core")]
#[macro_export]
macro_rules! lambda_profile_marker {
  ($label:expr $(,)?) => {{
    if $crate::profiling::ScopeGuard::enabled() {
      $crate::profiling::ScopeGuard::sample(
        $label,
        ::core::option::Option::None,
      );
    }
  }};
}

/// Type-check the marker label without evaluating it.
#[cfg(not(feature = "profiling-core"))]
#[macro_export]
macro_rules! lambda_profile_marker {
  ($label:expr $(,)?) => {{
    if false {
      let _: &'static str = $label;
    }
  }};
}
