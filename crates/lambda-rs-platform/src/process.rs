//! Native process lifecycle hooks for applications without a runtime.

/// Register a callback to run on normal process termination.
///
/// The callback must remain available for the life of the executable.
/// It must tolerate missing thread-local state and must never unwind.
///
/// # Arguments
/// - `callback` - Process-lifetime function invoked by the C runtime.
///
/// # Returns
/// True if the system accepted the callback. Unsupported targets return false.
pub fn on_exit(callback: extern "C" fn()) -> bool {
  #[cfg(any(unix, windows))]
  {
    unsafe extern "C" {
      fn atexit(callback: extern "C" fn()) -> std::ffi::c_int;
    }
    // SAFETY: The C runtime takes a non-null function pointer with no
    // arguments or captures. Registration does not borrow application data.
    return unsafe { atexit(callback) == 0 };
  }
  #[cfg(not(any(unix, windows)))]
  {
    let _ = callback;
    return false;
  }
}
