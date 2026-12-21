#![allow(clippy::needless_return)]
//! Audio output demo that plays a short sine wave tone.
//!
//! This demo assumes `lambda-demos-audio` is built with its default features.

use std::{
  thread,
  time::Duration,
};

use lambda::{
  audio::{
    enumerate_output_devices,
    AudioError,
    AudioOutputDeviceBuilder,
  },
  profiling::{
    ProfileStream,
    ProfilerBuilder,
  },
};

/// Close the device before stopping capture so the worker can drain
/// complete buffers even if a device operation returns an error.
///
/// # Returns
/// Success after playback and any requested recording have finished.
///
/// # Errors
/// Propagates errors configuring or finalizing the profiler and opening or
/// using the audio device.
fn main() -> Result<(), Box<dyn std::error::Error>> {
  let recording = if std::env::var("LAMBDA_PROFILE").as_deref() == Ok("manual")
  {
    let profiler = ProfilerBuilder::from_env()
      .with_streams(&[ProfileStream::Audio])
      .build()?;
    Some(profiler.start()?)
  } else {
    None
  };
  let result = play();
  if let Some(recording) = recording {
    let directory = recording.stop()?.wait()?;
    println!("Saved session {}", directory.display());
  }
  result?;
  return Ok(());
}

/// Play the same two seconds of interleaved samples in either mode.
///
/// # Returns
/// Success after playing the tone and releasing the output device.
///
/// # Errors
/// Reports device enumeration or output stream creation failures.
fn play() -> Result<(), AudioError> {
  let devices = enumerate_output_devices()?;

  println!("Available output devices:");
  for device in devices {
    let default_marker = if device.is_default { " (default)" } else { "" };
    println!("  - {}{default_marker}", device.name);
  }

  let frequency_hz = 440.0f32;
  let amplitude = 0.10f32;
  let mut phase_radians = 0.0f32;

  let _device = AudioOutputDeviceBuilder::new()
    .with_label("sine-wave")
    .build_with_output_callback(move |writer, callback_info| {
      let phase_delta = std::f32::consts::TAU * frequency_hz
        / (callback_info.sample_rate as f32);

      for frame_index in 0..writer.frames() {
        let sample = (phase_radians.sin()) * amplitude;
        for channel_index in 0..(writer.channels() as usize) {
          writer.set_sample(frame_index, channel_index, sample);
        }

        phase_radians += phase_delta;
        if phase_radians > std::f32::consts::TAU {
          phase_radians -= std::f32::consts::TAU;
        }
      }

      return;
    })?;

  println!("Playing 440 Hz sine wave for 2 seconds...");
  thread::sleep(Duration::from_secs(2));
  println!("Done.");
  return Ok(());
}
