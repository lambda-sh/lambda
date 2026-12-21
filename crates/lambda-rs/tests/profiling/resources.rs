//! Check logical ownership against real engine allocations and native bindings.

use std::{
  fs,
  process::Command,
  time::{
    Duration,
    Instant,
  },
};

use lambda::{
  profiling::{
    ProfileStream,
    Profiler,
    ProfilerBuilder,
    SnapshotWindow,
  },
  render::{
    bind::{
      BindGroupBuilder,
      BindGroupLayoutBuilder,
      BindingVisibility,
    },
    buffer::{
      BufferBuilder,
      Usage,
    },
    gpu::{
      Gpu,
      GpuBuilder,
    },
    instance::InstanceBuilder,
    targets::offscreen::{
      OffscreenTarget,
      OffscreenTargetBuilder,
    },
    texture::{
      DepthFormat,
      TextureBuilder,
      TextureFormat,
    },
  },
};
use serde_json::Value;

/// Build a resolve texture and two four-sample attachments.
///
/// # Arguments
/// - `device` - Test device used to create the offscreen attachments.
/// - `width` - Target width in physical pixels.
///
/// # Returns
/// A multisampled target with color, depth and resolve storage.
///
/// # Panics
/// If the adapter cannot create the required four-sample target.
fn target(device: &Gpu, width: u32) -> OffscreenTarget {
  return OffscreenTargetBuilder::new()
    .with_color(TextureFormat::Rgba8Unorm, width, 4)
    .with_depth(DepthFormat::Depth32Float)
    .with_multi_sample(4)
    .build(device)
    .expect("resource accounting requires four-sample color and depth");
}

/// Wait for a new publication, never a particular system memory reading.
///
/// # Arguments
/// - `profiler` - Handle publishing resource counters.
/// - `bytes` - Expected live logical storage in bytes.
/// - `after` - Exclusive lower bound on the snapshot sequence.
///
/// # Returns
/// Sequence number of the matching publication.
///
/// # Panics
/// If no match arrives within five seconds or coverage and loss checks fail.
fn expect_live(profiler: &Profiler, bytes: u64, after: u64) -> u64 {
  let deadline = Instant::now() + Duration::from_secs(5);
  loop {
    if let Some(view) = profiler.snapshot() {
      if view.sequence() > after {
        let count = |key| {
          return view
            .counter(key, SnapshotWindow::Cumulative)
            .map(|entry| entry.value);
        };
        if count("memory.logical.tracked_bytes") == Some(bytes as f64) {
          assert_eq!(count("memory.logical.partial"), Some(1.0));
          assert_eq!(view.dropped(ProfileStream::Resources), 0);
          return view.sequence();
        }
      }
    }
    assert!(Instant::now() < deadline, "expected {bytes} live bytes");
    std::thread::sleep(Duration::from_millis(1));
  }
}

/// Reconstruct changes without including process memory in logical totals.
///
/// # Arguments
/// - `trace` - Saved trace containing resource counter events.
/// - `key` - Metric name whose successive values should be extracted.
///
/// # Returns
/// Recorded byte counts in trace order.
///
/// # Panics
/// If the event array or a matching counter value is malformed.
fn values(trace: &Value, key: &str) -> Vec<u64> {
  return trace["traceEvents"]
    .as_array()
    .unwrap()
    .iter()
    .filter(|event| event["name"] == key && event["ph"] == "C")
    .map(|event| event["args"]["value"].as_f64().unwrap() as u64)
    .collect();
}

/// Isolate singleton profiler ownership. Use a real group surviving its
/// source texture and buffer, then resize and cross a session boundary.
#[test]
fn shared_backing_lifetime() {
  const CHILD: &str = "LAMBDA_TEST_RESOURCE_LIFETIME";
  if std::env::var_os(CHILD).is_none() {
    let output = Command::new(std::env::current_exe().unwrap())
      .args([
        "--exact",
        "profiling::resources::shared_backing_lifetime",
        "--nocapture",
      ])
      .env(CHILD, "1")
      .output()
      .unwrap();
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(
      output.status.success() && report.contains("verified resource sequence"),
      "{output:?}"
    );
    println!("{report}");
    return;
  }

  let instance = InstanceBuilder::new().build();
  let device = GpuBuilder::new()
    .build(&instance, None)
    .expect("a real test device");
  let root = std::env::temp_dir()
    .join(format!("lambda-resources-{}", std::process::id()));
  let profiler = ProfilerBuilder::new()
    .with_output_directory(&root)
    .with_streams(&[ProfileStream::Resources])
    .build()
    .unwrap();
  let before = target(&device, 4);
  let recording = profiler.start().unwrap();
  drop(before);
  let first = target(&device, 4);
  let shared = first.color_texture().clone();
  let sequence = expect_live(&profiler, 576, 0);
  let buffer = BufferBuilder::new()
    .with_usage(Usage::UNIFORM)
    .build(&device, vec![0_u32; 4])
    .unwrap();
  let layout = BindGroupLayoutBuilder::new()
    .with_uniform(0, BindingVisibility::Vertex)
    .with_sampled_texture(1)
    .build(&device);
  let group = BindGroupBuilder::new()
    .with_layout(&layout)
    .with_uniform(0, &buffer, 0, None)
    .with_texture(1, &shared)
    .build(&device);
  let retained = group.clone();
  drop(shared);
  drop(group);
  drop(buffer);
  drop(first);
  let sequence = expect_live(&profiler, 80, sequence);
  drop(retained);
  let sequence = expect_live(&profiler, 0, sequence);

  let mut resized = target(&device, 4);
  assert_eq!(resized.size(), (4, 4));
  resized = target(&device, 8);
  assert_eq!(resized.size(), (8, 4));
  expect_live(&profiler, 1152, sequence);
  drop(resized);

  let volume = TextureBuilder::new_3d(TextureFormat::Rgba8Unorm)
    .with_size_3d(2, 3, 4)
    .build(&device)
    .unwrap();
  let directory = recording.stop().unwrap().wait().unwrap();
  let trace: Value = serde_json::from_reader(
    fs::File::open(directory.join("trace.json")).unwrap(),
  )
  .unwrap();
  assert_eq!(
    values(&trace, "memory.logical.resolve_bytes"),
    [64, 0, 64, 192, 128, 0]
  );
  for key in ["memory.logical.color_bytes", "memory.logical.depth_bytes"] {
    assert_eq!(values(&trace, key), [256, 0, 256, 768, 512, 0]);
  }
  assert_eq!(values(&trace, "memory.logical.buffer_bytes"), [16, 0]);
  assert_eq!(values(&trace, "memory.logical.texture_bytes"), [96]);
  let totals = values(&trace, "memory.logical.tracked_bytes");
  assert_eq!(&totals[..9], &[0, 64, 320, 576, 592, 336, 80, 64, 0]);
  assert_eq!(totals.last(), Some(&96));
  assert_eq!(
    profiler
      .snapshot()
      .unwrap()
      .dropped(ProfileStream::Resources),
    0
  );

  let restarted = profiler.start().unwrap();
  drop(volume);
  let directory = restarted.stop().unwrap().wait().unwrap();
  let trace: Value = serde_json::from_reader(
    fs::File::open(directory.join("trace.json")).unwrap(),
  )
  .unwrap();
  assert_eq!(values(&trace, "memory.logical.tracked_bytes"), [0]);
  assert_eq!(values(&trace, "memory.logical.partial"), [1]);
  assert!(values(&trace, "memory.logical.texture_bytes").is_empty());
  println!("verified resource sequence {totals:?}");
  fs::remove_dir_all(root).unwrap();
}
