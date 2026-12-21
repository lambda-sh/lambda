//! Exercise the same output adapter as a device without requiring speakers.

use std::{
  hint::black_box,
  time::{
    Duration,
    Instant,
  },
};

use super::*;
#[cfg(feature = "profiling-audio")]
use crate::profiling::SnapshotWindow;
use crate::{
  audio::{
    devices::output::write_output,
    playback::PLAYBACK_COMMAND_CAPACITY,
    AudioCallbackInfo,
    AudioOutputWriter,
    AudioSampleFormat,
  },
  profiling::{
    ProfileStream,
    ProfilerBuilder,
  },
};

const FRAMES: usize = 480;
const RATE: u32 = 48_000;

/// Fixed stereo output buffer with two samples per callback frame.
struct Output([f32; FRAMES * 2]);

impl AudioOutputWriter for Output {
  fn channels(&self) -> u16 {
    return 2;
  }
  fn frames(&self) -> usize {
    return FRAMES;
  }
  fn clear(&mut self) {
    self.0.fill(0.0);
  }
  fn set_sample(&mut self, frame: usize, channel: usize, sample: f32) {
    self.0[2 * frame + channel] = sample;
  }
}

/// Create a looping stereo fixture with distinguishable left and right samples.
///
/// # Returns
/// The audio context, live looping instance and controller used by the callback
/// tests.
///
/// # Panics
/// If the test sound or playback instance cannot be created.
fn fixture() -> (
  AudioContext,
  SoundInstance,
  PlaybackController<PLAYBACK_COMMAND_CAPACITY>,
) {
  let mut context = AudioContext {
    _output_device: None,
    command_queue: Arc::new(CommandQueue::new()),
    shared_state: Arc::new(PlaybackSharedState::new()),
    next_instance_id: 1,
    output_sample_rate: RATE,
    output_channels: 2,
  };
  let buffer = SoundBuffer::from_interleaved_samples_for_test(
    vec![0.25, -0.5, 0.75, 0.125],
    RATE,
    2,
  )
  .unwrap();
  let mut instance = context.play_sound(&buffer).unwrap();
  instance.set_looping(true);
  let controller = PlaybackController::new_with_ramp_frames(
    2,
    0,
    context.command_queue.clone(),
    context.shared_state.clone(),
  );
  return (context, instance, controller);
}

/// Render exactly one 10 ms buffer through the production callback boundary.
///
/// # Arguments
/// - `controller` - Controller supplying the playback samples.
/// - `output` - Test destination receiving one stereo buffer.
fn render(
  controller: &mut PlaybackController<PLAYBACK_COMMAND_CAPACITY>,
  output: &mut Output,
) {
  let info = AudioCallbackInfo {
    sample_rate: RATE,
    channels: 2,
    sample_format: AudioSampleFormat::F32,
  };
  write_output(output, info, |writer, _| controller.render(writer));
}

#[cfg(feature = "profiling-audio")]
mod audited {
  use std::{
    alloc::{
      GlobalAlloc,
      Layout,
      System,
    },
    cell::Cell,
    process::Command,
  };

  use super::*;
  use crate::profiling::audio::callback::Callback;

  // This allocator exists only in the test executable. Count operations
  // on the callback thread alone, independently of worker allocations.
  thread_local! {
    static OPERATIONS: Cell<Option<usize>> = const { Cell::new(None) };
  }

  /// Test allocator that counts operations only on the audited thread.
  struct Audit;
  #[global_allocator]
  static ALLOCATOR: Audit = Audit;

  /// Record one allocator operation when the thread-local audit is enabled.
  ///
  /// # Returns
  /// Leaves the count unchanged outside a measurement window.
  fn count() {
    let _ = OPERATIONS.try_with(|counter| {
      if let Some(current) = counter.get() {
        counter.set(Some(current + 1));
      }
    });
  }

  // SAFETY: The counter never allocates. All layouts and pointers pass
  // unchanged to the system allocator, including its default realloc path.
  unsafe impl GlobalAlloc for Audit {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
      count();
      // SAFETY: Forward the valid layout provided by the caller.
      return unsafe { System.alloc(layout) };
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
      count();
      // SAFETY: This allocation came from System with the same layout.
      unsafe { System.dealloc(pointer, layout) };
    }
  }

  /// Isolate the session reservation and compare rendered bits even with
  /// a retained snapshot, a full command queue and a stale callback.
  #[test]
  fn playback_is_unchanged() {
    const CHILD: &str = "LAMBDA_AUDIO_PROBE_CHILD";
    if std::env::var_os(CHILD).is_none() {
      let test = concat!(
        "audio::playback::context::measurements::audited::",
        "playback_is_unchanged",
      );
      let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(CHILD, "1")
        .output()
        .unwrap();
      assert!(
        output.status.success()
          && String::from_utf8_lossy(&output.stdout)
            .contains("verified playback"),
        "{output:?}"
      );
      return;
    }

    let root =
      std::env::temp_dir().join(format!("lambda-audio-{}", std::process::id()));
    let mut reference = Output([0.0; FRAMES * 2]);
    let (_, _, mut controller) = fixture();
    render(&mut controller, &mut reference);
    assert!(reference.0.iter().any(|sample| *sample != 0.0));
    let mut late = None::<Callback>;
    for detailed in [
      false,
      #[cfg(feature = "profiling-audio-detail")]
      true,
    ] {
      let mut builder = ProfilerBuilder::new()
        .with_output_directory(&root)
        .with_streams(&[ProfileStream::Audio]);
      if detailed {
        builder = builder.with_detail(&[ProfileStream::Audio]);
      }
      let profiler = builder.build().unwrap();
      let recording = profiler.start().unwrap();
      if let Some(callback) = late.take() {
        callback.finish(FRAMES, RATE);
      }
      let (context, mut instance, mut controller) = fixture();
      let mut output = Output([0.0; FRAMES * 2]);
      let mut controller = std::thread::spawn(move || {
        OPERATIONS.set(Some(0));
        render(&mut controller, &mut output);
        assert_eq!(OPERATIONS.replace(None), Some(0));
        assert_eq!(output.0.map(f32::to_bits), reference.0.map(f32::to_bits));
        return controller;
      })
      .join()
      .unwrap();
      let deadline = Instant::now() + Duration::from_secs(5);
      let window = SnapshotWindow::Cumulative;
      let held = loop {
        if let Some(snapshot) = profiler.snapshot() {
          if snapshot.counter("audio.callbacks", window).is_some() {
            break snapshot;
          }
        }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
      };
      instance.pause();
      instance.play();
      instance.set_volume(0.5);
      instance.set_pitch(1.0);
      instance.set_looping(false);
      let mut output = Output([0.0; FRAMES * 2]);
      render(&mut controller, &mut output);
      while context
        .command_queue
        .push(PlaybackCommand::StopCurrent)
        .is_ok()
      {}
      instance.stop();
      assert!(context
        .command_queue
        .push(PlaybackCommand::StopCurrent)
        .is_err());
      late = Callback::begin();
      let directory = recording.stop().unwrap().wait().unwrap();
      assert!(Callback::begin().is_none());
      assert_eq!(held.counter("audio.callbacks", window).unwrap().value, 1.0);
      let final_view = profiler.snapshot().unwrap();
      assert_eq!(final_view.dropped(ProfileStream::Audio), 0);
      for (name, value) in [
        ("audio.callbacks", 2.0),
        ("audio.budget_ns", 10_000_000.0),
        ("audio.queue_failures", 1.0),
        ("audio.plays", 2.0),
      ] {
        assert_eq!(
          final_view.counter(name, window).unwrap().value,
          value,
          "{name}"
        );
      }
      assert_eq!(
        final_view
          .counter("audio.callback_ns", window)
          .unwrap()
          .samples,
        2
      );
      for operation in [
        "play_sound",
        "set_looping",
        "play",
        "pause",
        "stop",
        "set_pitch",
        "set_volume",
      ] {
        assert_eq!(
          final_view
            .scope(&format!("audio.{operation}"), window)
            .is_some(),
          detailed
        );
      }
      let trace: serde_json::Value = serde_json::from_slice(
        &std::fs::read(directory.join("trace.json")).unwrap(),
      )
      .unwrap();
      assert!(trace["traceEvents"]
        .as_array()
        .unwrap()
        .iter()
        .all(|event| !event["name"].as_str().unwrap().contains("underrun")));
    }
    std::fs::remove_dir_all(root).unwrap();
    println!("verified playback");
  }
}

/// Use a release test executable and run this case alone. Measure only
/// output work. Leave a gap between bursts so worker scheduling stays
/// independent of the callback and no wall clock drives sample generation.
#[test]
#[ignore = "release comparison with LAMBDA_AUDIO_BENCH and --exact"]
fn callback_overhead() {
  let mode = std::env::var("LAMBDA_AUDIO_BENCH").unwrap();
  let (_, _, mut controller) = fixture();
  let mut output = Output([0.0; FRAMES * 2]);
  let mut intervals = Vec::with_capacity(10000);

  let profiler = match mode.as_str() {
    "off" if !cfg!(feature = "profiling-core") => None,
    "inactive" | "recording" if cfg!(feature = "profiling-audio") => Some(
      ProfilerBuilder::new()
        .with_streams(&[ProfileStream::Audio])
        .build()
        .unwrap(),
    ),
    _ => panic!(
      "choose off without probes, inactive or recording with profiling-audio"
    ),
  };

  for _ in 0..256 {
    render(&mut controller, &mut output);
  }

  let recording = profiler
    .as_ref()
    .filter(|_| mode == "recording")
    .map(|handle| handle.start().unwrap());
  for index in 0..10000 {
    if index % 32 == 0 {
      std::thread::sleep(Duration::from_millis(2));
    }
    let start = Instant::now();
    render(&mut controller, &mut output);
    black_box(&output);
    intervals.push(u64::try_from(start.elapsed().as_nanos()).unwrap());
  }

  #[cfg(not(feature = "profiling-audio"))]
  assert!(recording.is_none());
  #[cfg(feature = "profiling-audio")]
  if let Some(recording) = recording {
    let directory = recording.stop().unwrap().wait().unwrap();
    let view = profiler.unwrap().snapshot().unwrap();
    assert_eq!(view.dropped(ProfileStream::Audio), 0);
    assert_eq!(
      view
        .counter("audio.callbacks", SnapshotWindow::Cumulative)
        .unwrap()
        .value,
      10000.0
    );
    println!("Saved session {}", directory.display());
  }

  let checksum = output.0.iter().fold(0_u64, |value, sample| {
    value
      .wrapping_mul(31)
      .wrapping_add(u64::from(sample.to_bits()))
  });
  println!(
    "Report {}",
    serde_json::json!({
      "mode": mode,
      "checksum": checksum,
      "intervals_ns": intervals,
    })
  );
}

/// Compare standard playback monitoring with individual operation timings.
/// Run this release test alone with LAMBDA_AUDIO_BENCH set to recording
/// or detail. Batch the inexpensive volume changes to amortize clock reads.
/// This control path never opens an output device or changes system volume.
#[cfg(feature = "profiling-audio-detail")]
#[test]
#[ignore = "release comparison with LAMBDA_AUDIO_BENCH and --exact"]
fn playback_operation_overhead() {
  const BATCHES: usize = 128;
  const OPERATIONS: usize = 256;

  let mode = std::env::var("LAMBDA_AUDIO_BENCH").unwrap();
  let builder = ProfilerBuilder::new()
    .with_limits(crate::profiling::RecordingLimits {
      threads: 1,
      capacity: BATCHES * OPERATIONS,
      max_events: BATCHES * OPERATIONS,
    })
    .with_streams(&[ProfileStream::Audio]);
  let profiler = match mode.as_str() {
    "recording" => builder,
    "detail" => builder.with_detail(&[ProfileStream::Audio]),
    _ => panic!("choose recording or detail"),
  }
  .build()
  .unwrap();

  let (mut context, _instance, _controller) = fixture();
  let mut intervals = Vec::with_capacity(BATCHES);
  let mut batch = || {
    for index in 0..OPERATIONS {
      let volume = if index % 2 == 0 { 0.25 } else { 0.75 };
      context.set_master_volume(black_box(volume));
    }
  };

  for _ in 0..8 {
    batch();
  }

  let recording = profiler.start().unwrap();
  for _ in 0..BATCHES {
    let start = Instant::now();
    batch();
    intervals.push(u64::try_from(start.elapsed().as_nanos()).unwrap());
  }

  let directory = recording.stop().unwrap().wait().unwrap();
  assert_eq!(context.master_volume(), 0.75);

  let view = profiler.snapshot().unwrap();
  assert_eq!(view.dropped(ProfileStream::Audio), 0);
  let measured = view
    .scope("audio.set_master_volume", SnapshotWindow::Cumulative)
    .map(|scope| scope.count);
  let expected = u64::try_from(BATCHES * OPERATIONS).unwrap();
  assert_eq!(measured, (mode == "detail").then_some(expected));

  println!("Saved session {}", directory.display());
  println!(
    "Report {}",
    serde_json::json!({
      "mode": mode,
      "operations_per_batch": OPERATIONS,
      "intervals_ns": intervals,
    })
  );
}
