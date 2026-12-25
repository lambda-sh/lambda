//! Match the exact benchmark fixtures to post-shaping work and output.

use super::{
  submission::tests::{
    context,
    pixels,
  },
  State,
};
use crate as engine;
use crate::render::{
  command::{
    RenderCommand,
    RenderDestination,
  },
  targets::offscreen::OffscreenTargetBuilder,
  viewport::ViewportBuilder,
};

#[path = "../../../benches/text_rendering/workload.rs"]
mod workload;

use workload::{
  Fixture,
  Timings,
  Workload,
  CASES,
  EXTENT,
};

/// Replays representative benchmark frames on a readable target.
///
/// Check the actual shaped and culled instance counts, the one-run
/// requirement, visible pixels and reproducibility after eviction.
///
/// # Panics
/// Panics on missing required hardware, invalid geometry, wrong counts,
/// unexpectedly successful oversized lists or changed replay pixels.
#[test]
fn text_benchmark_counts_and_pixels_match_the_pinned_workloads() {
  let Some(mut renderer) = context(1) else {
    return;
  };
  let [width, height] = EXTENT;
  let target = OffscreenTargetBuilder::new()
    .with_color(renderer.surface_format(), width, height)
    .build(renderer.gpu())
    .unwrap();
  let handle = renderer.attach_offscreen_target(target);
  let list = |batch| {
    vec![
      RenderCommand::BeginRenderPassTo {
        render_pass: 0,
        viewport: ViewportBuilder::new().build(width, height),
        destination: RenderDestination::Offscreen(handle),
      },
      RenderCommand::DrawText { batch },
      RenderCommand::EndRenderPass,
    ]
  };

  for (name, workload) in CASES {
    renderer.text = State::new(2 * 1024 * 1024, 65_536);
    let mut fixture = Fixture::new(workload, &mut Timings::default()).unwrap();
    let mut first = None;
    let frames: &[usize] = match workload {
      Workload::Pressure => &[0, 1, 2, 3, 0],
      Workload::Camera => &[0, 127, 255, 0],
      Workload::Scroll => &[0, 1, 16, 0],
      _ => &[0, 1, 2, 0],
    };
    for &frame in frames {
      if let Some(batch) = fixture.oversized(frame) {
        assert!(renderer.try_render(list(batch)).is_err());
      }
      let mut timing = Timings::default();
      let commands = list(fixture.batch(frame, false, &mut timing).unwrap());
      renderer.prepare_text(&commands).unwrap();
      let storage = renderer.text.storage.as_ref().unwrap();
      assert_eq!(
        storage.instances.len(),
        workload.visible(),
        "{name} frame {frame}"
      );
      assert_eq!(storage.runs.len(), 1, "{name} frame {frame}");
      renderer.text.submitted(false);
      assert!(!renderer.try_render(commands).unwrap());
      let image = pixels(&renderer, handle);
      assert!(
        image.as_chunks::<4>().0.iter().any(|pixel| pixel[3] > 0),
        "{name}"
      );
      if frame == 0 {
        if let Some(reference) = first.as_ref() {
          assert!(&image == reference, "{name} replay");
        } else {
          first = Some(image);
        }
      }
    }
    assert!(workload.builds() <= 1);
  }
}
