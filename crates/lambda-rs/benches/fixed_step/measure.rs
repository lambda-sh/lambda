//! Use identical warmup, sampling and reporting for both dispatch paths.

use std::time::{
  Duration,
  Instant,
};

/// Reference interval chosen to divide both stall durations exactly.
pub(crate) const STEP: Duration = Duration::from_millis(20);

/// Durations with zero, one and four ticks, then two sustained overloads.
pub(crate) const CASES: [Duration; 5] = [
  Duration::ZERO,
  STEP,
  Duration::from_millis(80),
  Duration::from_secs(1),
  Duration::from_secs(86_400),
];

/// Print three independent distributions of amortized nanoseconds per frame.
///
/// # Arguments
/// - `label` - Workload and stack description.
/// - `frame` - A single frame with its inputs prepared outside the timer.
pub(crate) fn measure(label: &str, mut frame: impl FnMut()) {
  for _ in 0..500 {
    frame();
  }
  print!("{label} median/p95 ns");
  for _ in 0..3 {
    let mut samples = [0.0; 100];
    for sample in &mut samples {
      let start = Instant::now();
      for _ in 0..100 {
        frame();
      }
      *sample = start.elapsed().as_nanos() as f64 / 100.0;
    }
    samples.sort_unstable_by(f64::total_cmp);
    print!(
      " {:.2}/{:.2}",
      (samples[49] + samples[50]) / 2.0,
      samples[94]
    );
  }
  println!();
}
