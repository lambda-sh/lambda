//! Benchmark acceptance checks using short deterministic inputs.

use lambda as engine;

#[cfg(feature = "profiling-allocation-scopes")]
#[path = "../../benches/text_rendering/allocation.rs"]
mod allocation;
#[path = "../../benches/text_rendering/comparison.rs"]
mod comparison;
#[path = "../../benches/text_rendering/driver.rs"]
mod driver;
#[path = "../../benches/text_rendering/report.rs"]
mod report;
#[path = "../../benches/text_rendering/workload.rs"]
mod workload;

use serde_json::json;
use workload::{
  Fixture,
  Timings,
  Workload,
  CASES,
};

/// Exercises each measured operation through the native driver's fixtures.
///
/// # Panics
/// Panics when any workload cannot run or times an unrelated operation.
#[test]
fn every_workload_produces_its_own_operation_samples() {
  for (name, workload) in CASES {
    let mut setup = Timings::default();
    let mut scene = Fixture::new(workload, &mut setup).unwrap();
    assert!(setup.fonts.is_some() && setup.layout.is_some());
    for frame in [0, 3] {
      let mut time = Timings::default();
      let _batch = scene.batch(frame, false, &mut time).unwrap();
      assert_eq!(time.hit.is_some(), workload == Workload::Select, "{name}");
      assert_eq!(time.selection.is_some(), time.hit.is_some());
      assert_eq!(
        time.layout.is_some(),
        matches!(workload, Workload::Resize | Workload::Score),
        "{name}"
      );
      assert_eq!(
        time.paint.is_some(),
        matches!(workload, Workload::Recolor | Workload::Tint),
      );
      assert_eq!(
        scene.oversized(frame).is_some(),
        workload == Workload::Pressure && frame == 3
      );
    }
  }
}

/// Ensures that incomplete work cannot pass as a faster compatible redraw.
///
/// # Panics
/// Panics when the validator accepts missing or unexpected work.
#[test]
fn missing_glyphs_rejected_draws_and_uploads_fail_the_gate() {
  let warm = json!({
    "render.encoded_instances": 10_000,
    "render.encoded_draws": 1,
    "render.instances": 10_000,
    "render.draws": 1,
    "render.skipped": 0,
    "render.rejected": 0,
    "render.failed_lists": 0,
    "render.text.instance_bytes": 600_000,
    "prepare_count": 1,
    "render.acquire_attempts": 1,
    "render.text.prepare_ns": 1200,
    "render.text.place_ns": 300,
    "render.text.transfer_ns": 400,
    "runtime.presentations": 1,
    "render.text.atlas_bytes": 1_048_576,
    "render.text.scratch_bytes": 1_200_000,
    "render.text.misses": 0,
    "render.text.glyph_bytes": 0,
    "render.text.rasterizations": 0,
    "render.text.fields": 0,
    "render.text.evictions": 0
  });
  assert!(report::verify(&warm, Workload::Redraw, 0, 16, 32).is_ok());
  // After 32 warmup frames the first two sizes are resident. The third
  // requires exactly one eviction, even if all other counters agree.
  let mut pressure = warm.clone();
  pressure["render.encoded_instances"] = json!(1);
  pressure["render.instances"] = json!(1);
  pressure["render.text.instance_bytes"] = json!(60);
  pressure["render.text.atlas_bytes"] = json!(2_097_152);
  assert!(report::verify(&pressure, Workload::Pressure, 0, 2, 32).is_ok());
  assert!(report::verify(&pressure, Workload::Pressure, 2, 2, 32).is_err());
  pressure["render.text.misses"] = json!(1);
  pressure["render.text.rasterizations"] = json!(1);
  pressure["render.text.rasterize_ns"] = json!(500);
  pressure["render.text.glyph_bytes"] = json!(400_000);
  pressure["render.text.evictions"] = json!(1);
  assert!(report::verify(&pressure, Workload::Pressure, 2, 2, 32).is_ok());
  assert!(report::verify(&pressure, Workload::Pressure, 0, 2, 32).is_err());

  for (field, value) in [
    ("render.encoded_instances", 9_999),
    ("render.encoded_draws", 2),
    ("render.failed_lists", 1),
    ("render.rejected", 1),
    ("render.skipped", 1),
    ("render.text.layouts", 1),
    ("render.text.glyph_bytes", 100),
    ("render.text.atlas_bytes", 17 * 1_048_576),
    ("prepare_count", 0),
  ] {
    let mut wrong = warm.clone();
    wrong[field] = json!(value);
    assert!(
      report::verify(&wrong, Workload::Redraw, 0, 16, 32).is_err(),
      "{field}"
    );
  }
}

/// Allows a full CLI check in the integration process without opening a window.
///
/// # Panics
/// Panics if the driver accepts an unknown option.
#[test]
fn invalid_run_is_rejected_before_window_creation() {
  assert!(driver::run(vec!["--bad".into(), "value".into()]).is_err());
}

mod comparisons;
