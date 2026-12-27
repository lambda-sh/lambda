//! Exercise the same output adapter as a device without requiring speakers.

use std::{
  hint::black_box,
  time::{
    Duration,
    Instant,
  },
};

use super::*;
#[cfg(feature = "audio-mixer")]
use crate::audio::AudioMixer;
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

/// Native-equivalent metadata for the in-memory writer.
const FORMAT: AudioCallbackInfo = AudioCallbackInfo {
  sample_rate: RATE,
  channels: 2,
  sample_format: AudioSampleFormat::F32,
};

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
  write_output(output, FORMAT, |writer, _| controller.render(writer));
  return;
}

/// Verify replacement and restart through the real context and callback.
///
/// # Panics
/// Fails if a replaced handle remains active or restart skips frame zero.
#[test]
fn context_replaces_and_restarts_the_current_sound() {
  let (mut context, mut previous, mut controller) = fixture();
  let mut output = Output([0.0; FRAMES * 2]);
  render(&mut controller, &mut output);
  assert!(previous.is_playing());

  let mut samples = vec![0.25; FRAMES * 2];
  samples[0] = -0.75;
  let buffer =
    SoundBuffer::from_interleaved_samples_for_test(samples, RATE, 2).unwrap();
  let mut current = context.play_sound(&buffer).unwrap();
  previous.stop();
  previous.set_volume(0.0);
  assert!(previous.is_stopped());

  render(&mut controller, &mut output);
  assert_eq!(output.0.as_slice(), buffer.samples());
  current.stop();
  render(&mut controller, &mut output);
  assert!(current.is_stopped());
  assert_eq!(output.0, [0.0; FRAMES * 2]);

  // The first restart follows an explicit stop, the second a natural end.
  for _ in 0..2 {
    current.play();
    render(&mut controller, &mut output);
    assert_eq!(output.0.as_slice(), buffer.samples());
    render(&mut controller, &mut output);
    assert!(current.is_stopped());
    assert_eq!(output.0, [0.0; FRAMES * 2]);
  }

  return;
}

/// Share one test allocator across independently enabled callback audits.
/// The mixer must also pass its allocation check with profiling disabled.
#[cfg(any(feature = "profiling-audio", feature = "audio-mixer"))]
mod audited {
  use std::process::Command;

  use super::*;
  use crate::allocation_audit::OPERATIONS;
  #[cfg(feature = "profiling-audio")]
  use crate::profiling::audio::callback::Callback;

  /// Audit every callback phase after releasing the caller's sample owners.
  ///
  /// # Panics
  /// Fails on heap traffic, incomplete retirement or a missing child check.
  #[cfg(feature = "audio-mixer")]
  #[test]
  fn mixer_allocation() {
    const CHILD: &str = "LAMBDA_AUDIO_PROBE_CHILD";
    if std::env::var_os(CHILD).is_none() {
      let output = Command::new(std::env::current_exe().unwrap())
        .args(["mixer_allocation", "--nocapture"])
        .env(CHILD, "1")
        .output()
        .unwrap();
      assert!(
        output.status.success()
          && String::from_utf8_lossy(&output.stdout).contains("verified mixer"),
        "{output:?}"
      );
      return;
    }

    OPERATIONS.set(Some(0));
    drop(black_box(Box::new(1_u32)));
    assert_eq!(OPERATIONS.replace(None), Some(2));

    let audit = || {
      let (mut mixer, mut renderer) =
        AudioMixer::prepare_without_device(256, RATE, 2).unwrap();
      let mut output = Output([0.0; FRAMES * 2]);
      let mut callback = || {
        OPERATIONS.set(Some(0));
        write_output(&mut output, FORMAT, |writer, info| {
          renderer.render(writer, info)
        });
        assert_eq!(OPERATIONS.replace(None), Some(0));
      };

      let buffer =
        SoundBuffer::from_interleaved_samples_for_test(vec![0.25; 4], RATE, 2)
          .unwrap();
      let mut held = mixer.play(&buffer).unwrap().unwrap();
      held.set_looping(true);
      for index in 1..256 {
        let mut sound = mixer.play(&buffer).unwrap().unwrap();
        if index == 1 {
          sound.pause();
        }
      }
      drop(buffer);
      assert_eq!(mixer.active_voice_count(), 256);
      callback();
      callback();
      assert_eq!(mixer.active_voice_count(), 1);
      held.pause();
      callback();
      // Audit the fully silent paused state separately from its fade.
      callback();
      assert_eq!(mixer.active_voice_count(), 1);
      held.play();
      callback();
      held.stop();
      drop(held);
      callback();
      assert_eq!(mixer.active_voice_count(), 0);

      let mut reused = mixer
        .play(
          &SoundBuffer::from_interleaved_samples_for_test(
            vec![0.5; 2],
            RATE,
            2,
          )
          .unwrap(),
        )
        .unwrap()
        .unwrap();
      reused.set_looping(true);
      callback();
      drop(reused);
      callback();
      assert_eq!(mixer.active_voice_count(), 0);
    };
    audit();
    #[cfg(feature = "profiling-audio")]
    {
      let profiler = ProfilerBuilder::new()
        .with_streams(&[ProfileStream::Audio])
        .build()
        .unwrap();
      let recording = profiler.start().unwrap();
      audit();
      recording.stop().unwrap().wait().unwrap();
      assert_eq!(
        profiler
          .snapshot()
          .unwrap()
          .counter("audio.callbacks", SnapshotWindow::Cumulative)
          .unwrap()
          .value,
        8.0
      );
    }
    println!("verified mixer");
    return;
  }

  /// Isolate the session reservation and compare rendered bits even with
  /// a retained snapshot, a full command queue and a stale callback.
  ///
  /// # Panics
  /// Fails on a changed sample, unexpected heap operation or lost record.
  #[cfg(feature = "profiling-audio")]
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
    return;
  }
}

/// Use a release test executable and run this case alone. Measure only
/// output work. Leave a gap between bursts so worker scheduling stays
/// independent of the callback and no wall clock drives sample generation.
///
/// # Panics
/// Fails on invalid configuration, incomplete output or recording loss.
#[test]
#[ignore = "release comparison with LAMBDA_AUDIO_BENCH and --exact"]
fn callback_overhead() {
  let (_, _, mut controller) = fixture();
  measure_callbacks(|output| render(&mut controller, output));
  return;
}

/// Measure the production callback with 32 audible looping voices.
///
/// # Panics
/// Fails if any voice expires, audio is silent or measurements are lost.
#[cfg(feature = "audio-mixer")]
#[test]
#[ignore = "32-voice release baseline with LAMBDA_AUDIO_BENCH and --exact"]
fn mixer_callback_baseline() {
  let (mut mixer, mut renderer) =
    AudioMixer::prepare_without_device(32, RATE, 2).unwrap();
  let buffer = SoundBuffer::from_interleaved_samples_for_test(
    vec![0.01, -0.02, 0.02, -0.01, 0.005, -0.005],
    RATE,
    2,
  )
  .unwrap();
  let mut handles = Vec::with_capacity(32);
  for index in 0..32 {
    let mut handle = mixer.play(&buffer).unwrap().unwrap();
    handle.set_pitch(0.5 + index as f32 / 32.0);
    handle.set_looping(true);
    handles.push(handle);
  }

  let mut intervals = measure_callbacks(|output| {
    write_output(output, FORMAT, |writer, info| renderer.render(writer, info));
  });
  assert_eq!(mixer.active_voice_count(), 32);
  assert!(handles.iter().all(SoundInstance::is_playing));
  assert_eq!(intervals.len(), 10_000);
  intervals.sort_unstable();
  println!(
    "32 voices, median {} ns, p99 {} ns, max {} ns, over 10 ms {}",
    (intervals[4999] + intervals[5000]) as f64 / 2.0,
    intervals[9899],
    intervals[9999],
    intervals
      .iter()
      .filter(|&&value| value > 10_000_000)
      .count(),
  );
  return;
}

/// Time identical batches with an independent clock and report output bits.
///
/// # Arguments
/// - `callback` - Renders 480 stereo frames per invocation.
///
/// # Returns
/// The 10,000 measured durations in nanoseconds, excluding warmup and gaps.
///
/// # Panics
/// Fails on invalid mode, silent output or incomplete recording.
fn measure_callbacks(mut callback: impl FnMut(&mut Output)) -> Vec<u64> {
  let mode = std::env::var("LAMBDA_AUDIO_BENCH").unwrap();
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
    callback(&mut output);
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
    callback(&mut output);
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

  assert!(output.0.iter().any(|sample| *sample != 0.0));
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
  return intervals;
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
