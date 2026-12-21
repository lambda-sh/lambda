//! Current-process observations for the profiler's sampling worker.
//! These platform measures can include shared pages and non-heap memory.

/// Name the native byte counter, or report that this target lacks a probe.
pub const MEASURE: Option<&str> = if cfg!(target_os = "macos") {
  Some("memory.process.macos_resident_bytes")
} else if cfg!(target_os = "linux") {
  Some("memory.process.linux_vm_rss_bytes")
} else if cfg!(windows) {
  Some("memory.process.windows_working_set_bytes")
} else {
  None
};

/// Read the current process's resident size or working set on a worker.
///
/// # Returns
/// The native byte count or `None` for unavailable or incomplete data.
pub fn sample() -> Option<u64> {
  #[cfg(target_os = "macos")]
  {
    let mut information =
      std::mem::MaybeUninit::<libc::proc_taskinfo>::uninit();
    let size = i32::try_from(std::mem::size_of_val(&information)).ok()?;
    // SAFETY: The flavor selects proc_taskinfo and the writable storage
    // has that type's alignment and size. Only read a complete result.
    unsafe {
      let written = libc::proc_pidinfo(
        libc::getpid(),
        libc::PROC_PIDTASKINFO,
        0,
        information.as_mut_ptr().cast(),
        size,
      );
      if written != size {
        return None;
      }
      return Some(information.assume_init().pti_resident_size);
    }
  }

  #[cfg(target_os = "linux")]
  {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    return resident_bytes(&status);
  }

  #[cfg(windows)]
  {
    use windows::Win32::System::{
      ProcessStatus::{
        GetProcessMemoryInfo,
        PROCESS_MEMORY_COUNTERS,
      },
      Threading::GetCurrentProcess,
    };
    let size =
      u32::try_from(std::mem::size_of::<PROCESS_MEMORY_COUNTERS>()).ok()?;
    let mut counters = PROCESS_MEMORY_COUNTERS {
      cb: size,
      ..Default::default()
    };
    // SAFETY: The current process pseudo-handle stays valid throughout
    // the call and the output pointer covers exactly the advertised size.
    unsafe {
      GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size).ok()?;
    }
    return u64::try_from(counters.WorkingSetSize).ok();
  }

  #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
  return None;
}

/// Linux reports VmRSS in 1024-byte units. Reject changed units and overflow.
///
/// # Arguments
/// - `status` - Contents of the Linux process status file.
///
/// # Returns
/// Resident bytes, or `None` for a missing or invalid size, unit or conversion
/// overflow.
#[cfg(any(test, target_os = "linux"))]
fn resident_bytes(status: &str) -> Option<u64> {
  let field = status
    .lines()
    .find_map(|line| line.strip_prefix("VmRSS:"))?;
  let mut fields = field.split_whitespace();
  let value = fields.next()?.parse::<u64>().ok()?;
  if fields.next() != Some("kB") || fields.next().is_some() {
    return None;
  }
  return value.checked_mul(1024);
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Do not substitute virtual size or zero for missing resident bytes.
  #[test]
  fn exact_resident_units() {
    assert_eq!(
      resident_bytes("VmSize: 90 kB\nVmRSS:\t127 kB"),
      Some(130048)
    );
    assert_eq!(resident_bytes("VmRSS: 0 kB"), Some(0));
    for missing in [
      "VmSize: 1 kB",
      "VmRSS: 1",
      "VmRSS: 2 MB",
      "VmRSS: 1 kB extra",
      "VmRSS: 18446744073709551615 kB",
    ] {
      assert_eq!(resident_bytes(missing), None);
    }
  }

  /// Exercise the native call in a real process without a custom allocator.
  #[test]
  fn native_process_measure() {
    let bytes = sample();
    println!("process measure {MEASURE:?}, bytes {bytes:?}");
    if MEASURE.is_some() {
      assert!(bytes.is_some_and(|value| value > 0));
    } else {
      assert_eq!(bytes, None);
    }
  }
}
