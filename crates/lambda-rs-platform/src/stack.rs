//! Fixed-size call stacks for allocation probes.
//!
//! Only a verified native walker may run inside an allocator. Keep the
//! capability check available when the native code is compiled out so a
//! caller can distinguish missing build support from an unsupported target.

#[cfg(feature = "profile-stack-capture")]
mod slot;
#[cfg(feature = "profile-stack-capture")]
pub use slot::StackSlot;

/// Whether this target has a verified allocator-safe native walker.
pub const SUPPORTED: bool = cfg!(all(
  feature = "profile-stack-capture",
  target_os = "macos",
  target_arch = "aarch64"
));

/// Maximum number of addresses retained in one observation.
pub const MAX_DEPTH: usize = 32;

/// Reason a stack observation could not be recorded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureError {
  /// The platform crate was built without `profile-stack-capture`.
  Disabled,
  /// This target has no verified allocator-safe implementation.
  Unsupported,
  /// The requested depth was outside the range from one to `MAX_DEPTH`.
  InvalidDepth,
  /// The native walker returned no usable frames.
  Unavailable,
}

/// Caller-owned storage for a bounded stack, suitable for a prepared slot.
///
/// Addresses refer to the current process. Resolve them before unloading
/// their images. The spare entry distinguishes a truncated stack from one
/// which happens to exactly fill the caller's requested depth.
#[derive(Clone, Copy)]
pub struct StackTrace {
  /// Return addresses in walk order, with one extra slot to detect truncation.
  addresses: [usize; MAX_DEPTH + 1],
  /// Number of addresses visible to the caller, excluding the extra slot.
  length: usize,
  /// Whether the walk exceeded the requested depth.
  truncated: bool,
}

impl StackTrace {
  /// Prepare an empty slot without allocating memory.
  ///
  /// # Returns
  /// Storage for one stack observation.
  pub const fn new() -> Self {
    return Self {
      addresses: [0; MAX_DEPTH + 1],
      length: 0,
      truncated: false,
    };
  }

  /// Collect the current thread's native return addresses into this slot.
  ///
  /// This operation neither resolves symbols nor queues work. The caller
  /// must skip real-time audio callbacks and guard against reentry.
  ///
  /// # Arguments
  /// - `depth` - Number of frames to retain, from one to [`MAX_DEPTH`].
  ///
  /// # Returns
  /// Success when at least one address was captured.
  ///
  /// # Errors
  /// Returns [`CaptureError`] for an invalid depth, missing support, or
  /// failed walk. No frames from an earlier use remain visible on error.
  pub fn capture(&mut self, depth: usize) -> Result<(), CaptureError> {
    self.length = 0;
    self.truncated = false;
    if !(1..=MAX_DEPTH).contains(&depth) {
      return Err(CaptureError::InvalidDepth);
    }

    #[cfg(all(
      feature = "profile-stack-capture",
      target_os = "macos",
      target_arch = "aarch64"
    ))]
    {
      let count = native::walk(&mut self.addresses, depth + 1);
      if count == 0 || count > depth + 1 {
        return Err(CaptureError::Unavailable);
      }
      self.length = count.min(depth);
      self.truncated = count > depth;
      return Ok(());
    }
    #[cfg(not(feature = "profile-stack-capture"))]
    return Err(CaptureError::Disabled);
    #[cfg(all(
      feature = "profile-stack-capture",
      not(all(target_os = "macos", target_arch = "aarch64"))
    ))]
    return Err(CaptureError::Unsupported);
  }

  /// Borrow the valid portion of this observation.
  ///
  /// # Returns
  /// Return addresses in order, starting with the innermost frame.
  pub fn addresses(&self) -> &[usize] {
    return &self.addresses[..self.length];
  }

  /// Report whether the walker found a frame beyond the requested limit.
  ///
  /// # Returns
  /// True when at least one additional frame was observed.
  pub fn truncated(&self) -> bool {
    return self.truncated;
  }

  /// Resolve this observation on a background consumer.
  ///
  /// This can allocate and take loader locks. Never call it from an
  /// allocator hook or a real-time callback.
  ///
  /// # Returns
  /// One platform description per address, or `None` for an empty stack
  /// or failed lookup. Stripped images may provide only offsets.
  pub fn symbols(&self) -> Option<Vec<String>> {
    #[cfg(all(
      feature = "profile-stack-capture",
      target_os = "macos",
      target_arch = "aarch64"
    ))]
    if self.length != 0 {
      return native::symbols(self.addresses());
    }
    return None;
  }
}

impl Default for StackTrace {
  fn default() -> Self {
    return Self::new();
  }
}

#[cfg(all(
  feature = "profile-stack-capture",
  target_os = "macos",
  target_arch = "aarch64"
))]
mod native {
  use std::ffi::{
    c_char,
    c_int,
    c_void,
    CStr,
  };

  unsafe extern "C" {
    fn backtrace_from_fp(
      start: *mut c_void,
      addresses: *mut *mut c_void,
      count: c_int,
    ) -> c_int;
    fn backtrace_symbols(
      addresses: *const *mut c_void,
      count: c_int,
    ) -> *mut *mut c_char;
    fn free(pointer: *mut c_void);
  }

  /// Use Darwin's direct synchronous walk. The ordinary backtrace entry
  /// point can dispatch to a process-installed callback of unknown cost.
  ///
  /// # Arguments
  /// - `storage` - Preallocated destination for native return addresses.
  /// - `limit` - Maximum number of frames to request.
  ///
  /// # Returns
  /// Number of addresses written, bounded by the slice length and zero on
  /// failure.
  pub(super) fn walk(storage: &mut [usize], limit: usize) -> usize {
    let capacity = storage.len().min(limit).min(c_int::MAX as usize);
    // SAFETY: A null start selects the current frame. The destination
    // holds capacity pointer-sized, aligned words. Darwin writes at most
    // that many addresses. No pointer is dereferenced by Rust.
    let written = unsafe {
      backtrace_from_fp(
        std::ptr::null_mut(),
        storage.as_mut_ptr().cast(),
        capacity as c_int,
      )
    };
    return written.max(0) as usize;
  }

  /// Copy descriptions before releasing Darwin's single result block.
  ///
  /// # Arguments
  /// - `addresses` - Native return addresses in stack order.
  ///
  /// # Returns
  /// Owned descriptions in input order, or `None` if the count exceeds the
  /// platform limit or lookup fails.
  pub(super) fn symbols(addresses: &[usize]) -> Option<Vec<String>> {
    let count = c_int::try_from(addresses.len()).ok()?;
    // SAFETY: These words hold the native addresses returned by the
    // walker, in the pointer-sized layout required by execinfo.h.
    let descriptions =
      unsafe { backtrace_symbols(addresses.as_ptr().cast(), count) };
    if descriptions.is_null() {
      return None;
    }
    // SAFETY: A successful call owns one block containing count pointers
    // and the corresponding nul-terminated strings. Copy all text before
    // freeing the block exactly once.
    let lines = unsafe {
      std::slice::from_raw_parts(descriptions, addresses.len())
        .iter()
        .map(|&line| CStr::from_ptr(line).to_string_lossy().into_owned())
        .collect()
    };
    unsafe { free(descriptions.cast()) };
    return Some(lines);
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Reject an invalid depth before any native call, even on reuse.
  #[test]
  fn invalid_depth_clears_previous_observation() {
    let mut slot = StackTrace::new();
    for limit in [0, MAX_DEPTH + 1, usize::MAX] {
      slot.length = 1;
      slot.truncated = true;
      assert_eq!(slot.capture(limit), Err(CaptureError::InvalidDepth));
      assert!(slot.addresses().is_empty());
      assert!(!slot.truncated());
      assert!(slot.symbols().is_none());
    }
  }

  /// A one-frame limit exercises the lookahead word on a real stack.
  /// Other configurations must explicitly explain missing coverage.
  #[test]
  fn bounded_capture_or_explicit_capability_gap() {
    let mut slot = StackTrace::default();
    let result = slot.capture(1);
    eprintln!(
      "Allocation stack capture on {}-{}: {result:?}",
      std::env::consts::OS,
      std::env::consts::ARCH,
    );
    if !cfg!(feature = "profile-stack-capture") {
      assert_eq!(result, Err(CaptureError::Disabled));
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
      assert_eq!(result, Ok(()));
      assert_eq!(slot.addresses().len(), 1);
      assert_ne!(slot.addresses()[0], 0);
      assert!(slot.truncated());
      slot.capture(MAX_DEPTH).unwrap();
      assert!((2..=MAX_DEPTH).contains(&slot.addresses().len()));
      return;
    } else {
      assert_eq!(result, Err(CaptureError::Unsupported));
    }
    assert!(slot.addresses().is_empty());
    assert!(!slot.truncated());
  }
}
