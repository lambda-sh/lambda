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
  timestamps::{
    Progress,
    Readback,
    PASSES,
    SUBMISSIONS,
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

/// Vary the two capabilities independently. Encoder timestamps alone
/// cannot bracket an individual draw. A pass-only request must never ask
/// the device for a stronger feature, even in a full build.
#[cfg(feature = "profile-gpu-draw-timestamps")]
#[test]
fn draw_timing_negotiates_only_supported_features() {
  let required = wgpu::Features::IMMEDIATES;
  let passes = wgpu::Features::TIMESTAMP_QUERY;
  let draws = wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES;
  let encoders = wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS;

  for (available, expected, support) in [
    (required, required, DrawTimestampSupport::Unsupported),
    (
      required | draws,
      required,
      DrawTimestampSupport::Unsupported,
    ),
    (
      required | passes | encoders,
      required | passes,
      DrawTimestampSupport::Unsupported,
    ),
    (
      required | passes | encoders | draws,
      required | passes | draws,
      DrawTimestampSupport::Available,
    ),
  ] {
    let builder = GpuBuilder::new()
      .with_pass_timestamps(true)
      .with_draw_timestamps(true);
    let selected = builder.device_features(available).unwrap();
    assert_eq!(selected, expected);
    let clock = builder.timestamp_support(selected, || 2.5);
    assert_eq!(builder.draw_support(selected, clock), support);
    if selected.contains(passes) {
      assert_eq!(
        clock,
        PassTimestampSupport::Available {
          nanoseconds_per_tick: 2.5
        }
      );
    } else {
      assert_eq!(clock, PassTimestampSupport::Unsupported);
    }
  }
}

/// Disabling the clock takes precedence over a draw request. A faulty
/// clock and a missing required rendering feature remain distinct errors.
#[cfg(feature = "profile-gpu-draw-timestamps")]
#[test]
fn draw_support_preserves_opt_out_and_invalid_periods() {
  let available = wgpu::Features::IMMEDIATES
    | wgpu::Features::TIMESTAMP_QUERY
    | wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES;
  let builder = GpuBuilder::new().with_draw_timestamps(true);
  let selected = builder.device_features(available).unwrap();
  assert_eq!(selected, wgpu::Features::IMMEDIATES);
  let disabled = builder.timestamp_support(selected, || unreachable!());
  assert_eq!(
    builder.draw_support(selected, disabled),
    DrawTimestampSupport::Disabled
  );
  let builder = builder.with_pass_timestamps(true);
  assert!(matches!(
    builder.device_features(wgpu::Features::TIMESTAMP_QUERY),
    Err(GpuBuildError::MissingFeatures { .. })
  ));
  let selected = builder.device_features(available).unwrap();
  let invalid = builder.timestamp_support(selected, || f32::NAN);
  assert_eq!(
    builder.draw_support(selected, invalid),
    DrawTimestampSupport::InvalidPeriod
  );
  let standard = builder.with_draw_timestamps(false);
  let selected = standard.device_features(available).unwrap();
  assert!(!selected.contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES));
  assert_eq!(
    standard.draw_support(selected, invalid),
    DrawTimestampSupport::Disabled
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
  for (requested, _detail) in [
    (false, false),
    (true, false),
    #[cfg(feature = "profile-gpu-draw-timestamps")]
    (true, true),
  ] {
    let builder = GpuBuilder::new().with_pass_timestamps(requested);
    #[cfg(feature = "profile-gpu-draw-timestamps")]
    let builder = builder.with_draw_timestamps(_detail);
    let graphics = match builder.build(&instance, None) {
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
      "{} ({:?}) requested={requested} \
       supported={supported} enabled={enabled} report={report:?}",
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

    #[cfg(feature = "profile-gpu-draw-timestamps")]
    {
      let inside = wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES;
      let capable = supported && graphics.adapter().features().contains(inside);
      assert_eq!(
        graphics.device().features().contains(inside),
        _detail && capable
      );
      let expected = if !_detail {
        DrawTimestampSupport::Disabled
      } else if capable {
        DrawTimestampSupport::Available
      } else {
        DrawTimestampSupport::Unsupported
      };
      assert_eq!(graphics.draw_timestamps(), expected);
      eprintln!("draw request={_detail} capability={expected:?}");
    }

    let target = ColorAttachmentTextureBuilder::new(TextureFormat::RGBA8_UNORM)
      .with_size(4, 4)
      .build(&graphics);
    let mut encoder = CommandEncoder::new(&graphics, Some("timestamp check"));
    let available = requested && supported;
    assert_eq!(encoder.enable_pass_timestamps(&graphics), available);
    if available {
      // Hold every remaining lease to fill the pool. Dropping an
      // unfinished encoder must return its slot without a device wait.
      let mut occupied: Vec<_> = (1..SUBMISSIONS)
        .map(|_| {
          let mut other = CommandEncoder::new(&graphics, None);
          assert!(other.enable_pass_timestamps(&graphics));
          return other;
        })
        .collect();
      let mut extra = CommandEncoder::new(&graphics, None);
      assert!(!extra.enable_pass_timestamps(&graphics));
      occupied.pop();
      assert!(extra.enable_pass_timestamps(&graphics));
    }
    let mut colors = RenderColorAttachments::new();
    colors.push_color(target.view_ref());
    {
      let _pass = RenderPassBuilder::new()
        .with_clear_color([0.0, 0.0, 0.0, 1.0])
        .build(&mut encoder, &mut colors, None, None, None, None);
    }
    let readback = encoder.resolve_pass_timestamps();
    graphics.submit([encoder.finish()]);
    assert_eq!(readback.is_some(), available);
    if let Some(mut readback) = readback {
      // A tiny clear may fall below the clock resolution. The full
      // two-pass demo separately verifies positive pass durations.
      let durations = completed(&mut readback);
      assert!(durations[1..].iter().all(Option::is_none));
      drop(readback);
      verify_query_ranges(&graphics);
      if adapter.backend == wgpu::Backend::Metal {
        verify_metal_pairs(&graphics);
        verify_delayed_readback_burst(&graphics);
      }
    }
  }
}

/// Hold every lease while checking that each timestamp belongs to only
/// one pass. Releasing one slot must leave all other ranges reserved.
///
/// # Arguments
/// - `graphics` - Test device with pass timestamps enabled.
///
/// # Panics
/// If query ranges overlap, the pool admits too many leases or a released slot
/// cannot be reused.
fn verify_query_ranges(graphics: &Gpu) {
  let pool = graphics.timestamp_pool.as_ref().unwrap();
  let mut leases = Vec::with_capacity(SUBMISSIONS);
  let mut first = 0;
  for _ in 0..SUBMISSIONS {
    let mut batch = pool.acquire().unwrap();
    for _ in 0..PASSES {
      let pair = batch.pair().unwrap();
      assert_eq!(pair.beginning_of_pass_write_index, Some(first));
      assert_eq!(pair.end_of_pass_write_index, Some(first + 1));
      first += 2;
    }
    assert!(batch.pair().is_none());
    leases.push(batch);
  }
  assert!(pool.acquire().is_none());
  drop(leases.remove(1));
  let mut replacement = pool.acquire().unwrap();
  assert_eq!(
    replacement.pair().unwrap().beginning_of_pass_write_index,
    Some(2 * PASSES as u32)
  );
  assert!(pool.acquire().is_none());
}

/// Reproduce a burst with the worker delayed until every submission has
/// reached the queue. A visible instanced control on Metal started 36
/// frames in 50 ms. Keep that workload independent of the pool capacity
/// so reducing the pool cannot silently shorten the regression test.
///
/// # Arguments
/// - `graphics` - Test device whose submissions share one timestamp pool.
///
/// # Panics
/// If the burst loses a lease or a submitted measurement cannot be read back.
fn verify_delayed_readback_burst(graphics: &Gpu) {
  const BURST: usize = 36;
  let target = ColorAttachmentTextureBuilder::new(TextureFormat::RGBA8_UNORM)
    .with_size(1024, 1024)
    .build(graphics);
  let mut pending = Vec::with_capacity(BURST);
  for submission in 1..=BURST {
    let mut encoder = CommandEncoder::new(graphics, Some("Delayed readback"));
    assert!(
      encoder.enable_pass_timestamps(graphics),
      "timestamp pool exhausted at submission {submission} of {BURST}"
    );
    let mut colors = RenderColorAttachments::new();
    colors.push_color(target.view_ref());
    {
      let _pass = RenderPassBuilder::new()
        .with_clear_color([0.2, 0.3, 0.4, 1.0])
        .build(&mut encoder, &mut colors, None, None, None, None);
    }
    pending.push(encoder.resolve_pass_timestamps().unwrap());
    graphics.submit([encoder.finish()]);
  }
  for mut batch in pending {
    let durations = completed(&mut batch);
    assert!(durations[0].is_some());
    assert!(durations[1..].iter().all(Option::is_none));
  }
}

/// Drive asynchronous callbacks in a test with a finite failure deadline.
///
/// # Arguments
/// - `readback` - Submitted batch whose mapping is advanced on each poll.
///
/// # Returns
/// Pass durations in nanoseconds, with `None` for unused or invalid pairs.
///
/// # Panics
/// If mapping fails or remains pending for five seconds.
pub(super) fn completed(readback: &mut Readback) -> [Option<u64>; PASSES] {
  let mut durations = [None; PASSES];
  let start = std::time::Instant::now();
  while start.elapsed() < std::time::Duration::from_secs(5) {
    match readback.poll(&mut durations) {
      Progress::Pending => std::thread::yield_now(),
      Progress::Ready => return durations,
      Progress::Lost => panic!("timestamp mapping failed"),
    }
  }
  panic!("timestamp mapping timed out");
}

/// A resolve racing the fragment stage can return a zero or the prior
/// submission's end tick. Reuse a slot across sizeable two-pass batches.
///
/// # Arguments
/// - `graphics` - Metal device with a valid timestamp period.
///
/// # Panics
/// If repeated submissions fail to produce the expected valid timestamp pairs.
fn verify_metal_pairs(graphics: &Gpu) {
  let targets = [0, 1].map(|_| {
    return ColorAttachmentTextureBuilder::new(TextureFormat::RGBA8_UNORM)
      .with_size(1024, 1024)
      .build(graphics);
  });
  for submission in 1..=16 {
    let mut encoder = CommandEncoder::new(graphics, Some("Metal pass pairs"));
    assert!(encoder.enable_pass_timestamps(graphics));
    for target in &targets {
      let mut colors = RenderColorAttachments::new();
      colors.push_color(target.view_ref());
      let _pass = RenderPassBuilder::new()
        .with_clear_color([0.2, 0.3, 0.4, 1.0])
        .build(&mut encoder, &mut colors, None, None, None, None);
    }
    let mut readback = encoder.resolve_pass_timestamps().unwrap();
    graphics.submit([encoder.finish()]);
    let durations = completed(&mut readback);
    assert!(
      durations[..2].iter().all(Option::is_some),
      "submission {submission} has stale Metal samples: {:?}",
      &durations[..2]
    );
    assert!(durations[2..].iter().all(Option::is_none));
  }
}
