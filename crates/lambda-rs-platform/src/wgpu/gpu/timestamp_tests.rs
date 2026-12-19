//! Verify the optional request separately from the device's rendering needs.

use super::*;
use crate::wgpu::{
  command::CommandEncoder,
  instance::InstanceBuilder,
  render_pass::{
    RenderColorAttachments,
    RenderPassBuilder,
  },
  texture::{
    ColorAttachmentTextureBuilder,
    TextureFormat,
  },
};

/// A pass request must not also request timestamps inside passes or encoders.
#[test]
fn supported_pass_timestamps_keep_the_queue_period() {
  let builder = GpuBuilder::new().with_pass_timestamps(true);
  let available = wgpu::Features::IMMEDIATES
    | wgpu::Features::TIMESTAMP_QUERY
    | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS
    | wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES;
  let selected = builder.device_features(available).unwrap();
  assert_eq!(
    selected,
    wgpu::Features::IMMEDIATES | wgpu::Features::TIMESTAMP_QUERY
  );
  assert_eq!(
    builder.timestamp_support(selected, || 2.5),
    PassTimestampSupport::Available {
      nanoseconds_per_tick: 2.5
    }
  );
}

/// An unsupported optional probe must leave the render request intact.
#[test]
fn absent_timestamps_preserve_rendering_features() {
  let builder = GpuBuilder::new().with_pass_timestamps(true);
  let available = wgpu::Features::IMMEDIATES;
  let selected = builder.device_features(available).unwrap();
  assert_eq!(selected, available);
  assert_eq!(
    builder.timestamp_support(selected, || unreachable!()),
    PassTimestampSupport::Unsupported
  );
}

/// Compiling the feature alone never opts a device into profiling.
#[test]
fn disabled_timestamps_skip_the_period_lookup() {
  let available = wgpu::Features::IMMEDIATES | wgpu::Features::TIMESTAMP_QUERY;
  for builder in [
    GpuBuilder::new(),
    GpuBuilder::new()
      .with_pass_timestamps(true)
      .with_pass_timestamps(false),
  ] {
    let selected = builder.device_features(available).unwrap();
    assert_eq!(selected, wgpu::Features::IMMEDIATES);
    assert_eq!(
      builder.timestamp_support(selected, || unreachable!()),
      PassTimestampSupport::Disabled
    );
  }
}

/// Preserve the original required and available sets in the error.
#[test]
fn optional_timestamps_cannot_mask_a_missing_render_feature() {
  let available = wgpu::Features::TIMESTAMP_QUERY;
  let result = GpuBuilder::new()
    .with_pass_timestamps(true)
    .device_features(available);
  let Err(GpuBuildError::MissingFeatures {
    requested,
    available: actual,
  }) = result
  else {
    panic!("expected the required-feature error, got {result:?}");
  };
  assert_eq!(requested, Features(wgpu::Features::IMMEDIATES));
  assert_eq!(actual, Features(available));
}

/// Reject periods that cannot convert timestamp differences to durations.
#[test]
fn unusable_periods_are_explicit() {
  let builder = GpuBuilder::new().with_pass_timestamps(true);
  for period in [0.0, -1.0, f32::NAN, f32::INFINITY] {
    assert_eq!(
      builder.timestamp_support(wgpu::Features::TIMESTAMP_QUERY, || period),
      PassTimestampSupport::InvalidPeriod
    );
  }
}

/// Compare both requests to the actual adapter and queue, then submit an
/// ordinary offscreen clear. Set LAMBDA_REQUIRE_GPU_ADAPTER=1 in hardware CI.
#[test]
fn real_adapter_reports_pass_timestamps_and_renders() {
  let instance = InstanceBuilder::new().build();
  for requested in [false, true] {
    let graphics = match GpuBuilder::new()
      .with_pass_timestamps(requested)
      .build(&instance, None)
    {
      Ok(graphics) => graphics,
      Err(GpuBuildError::AdapterUnavailable)
        if !matches!(
          std::env::var("LAMBDA_REQUIRE_GPU_ADAPTER").as_deref(),
          Ok("1" | "true" | "TRUE")
        ) =>
      {
        eprintln!("Skipping timestamp device check without a GPU adapter");
        return;
      }
      Err(error) => panic!("could not create timestamp test device: {error:?}"),
    };
    let supported = graphics
      .adapter()
      .features()
      .contains(wgpu::Features::TIMESTAMP_QUERY);
    let enabled = graphics
      .device()
      .features()
      .contains(wgpu::Features::TIMESTAMP_QUERY);
    let report = graphics.pass_timestamps();
    let adapter = graphics.adapter().get_info();
    eprintln!(
      "{} ({:?}) requested={requested} supported={supported} enabled={enabled} report={report:?}",
      adapter.name, adapter.backend
    );
    assert_eq!(enabled, requested && supported);
    if !requested {
      assert_eq!(report, PassTimestampSupport::Disabled);
    } else if !supported {
      assert_eq!(report, PassTimestampSupport::Unsupported);
    } else {
      let period = graphics.queue().get_timestamp_period();
      assert!(period.is_finite() && period > 0.0);
      assert_eq!(
        report,
        PassTimestampSupport::Available {
          nanoseconds_per_tick: period
        }
      );
    }

    let target = ColorAttachmentTextureBuilder::new(TextureFormat::RGBA8_UNORM)
      .with_size(4, 4)
      .build(&graphics);
    let mut encoder = CommandEncoder::new(&graphics, Some("timestamp check"));
    let mut colors = RenderColorAttachments::new();
    colors.push_color(target.view_ref());
    {
      let _pass = RenderPassBuilder::new()
        .with_clear_color([0.0, 0.0, 0.0, 1.0])
        .build(&mut encoder, &mut colors, None, None, None, None);
    }
    graphics.submit([encoder.finish()]);
  }
}
