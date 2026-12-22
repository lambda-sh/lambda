//! Optional monotonic nanosecond readings for high-frequency measurements.

/// Select a clock that returns nanoseconds directly on supported platforms.
///
/// # Returns
/// A process-wide monotonic time source on macOS. Other platforms return
/// `None` so the caller can use its portable clock. No sampling occurs here.
pub fn nanosecond_clock() -> Option<fn() -> u64> {
  #[cfg(target_os = "macos")]
  return Some(uptime_nanoseconds);
  #[cfg(not(target_os = "macos"))]
  return None;
}

/// Read Darwin uptime directly, without converting through a timespec.
///
/// # Returns
/// Nanoseconds on the Darwin uptime clock.
#[cfg(target_os = "macos")]
fn uptime_nanoseconds() -> u64 {
  // Darwin's <time.h> defines CLOCK_UPTIME_RAW as clockid_t value 8.
  const CLOCK_UPTIME_RAW: u32 = 8;
  unsafe extern "C" {
    fn clock_gettime_nsec_np(clock: u32) -> u64;
  }
  // SAFETY: This system function takes a valid clock identifier by value.
  // It has no pointer, ownership, or thread-affinity requirements.
  return unsafe { clock_gettime_nsec_np(CLOCK_UPTIME_RAW) };
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
  use std::time::{
    Duration,
    Instant,
  };

  /// Bracket a real uptime interval with independent reads. Allow for
  /// clock resolution without assuming the scheduler wakes on time.
  #[test]
  fn uptime_is_monotonic_and_measured_in_nanoseconds() {
    let read = super::nanosecond_clock().unwrap();
    let before = Instant::now();
    let start = read();
    let after = Instant::now();
    let mut previous = start;
    for _ in 0..1024 {
      let current = read();
      assert!(current >= previous);
      previous = current;
    }
    std::thread::sleep(Duration::from_millis(5));
    let lower = after.elapsed();
    let end = read();
    let upper = before.elapsed();
    let measured = Duration::from_nanos(end - start);
    let tolerance = Duration::from_micros(1);
    assert!(measured + tolerance >= lower);
    assert!(measured <= upper + tolerance);
  }
}
