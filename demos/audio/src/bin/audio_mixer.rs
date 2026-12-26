#![allow(clippy::needless_return)]
//! Play overlapping effects while independently controlling a quiet loop.

use std::{
  error::Error,
  thread::sleep,
  time::Duration,
};

use lambda::audio::{
  enumerate_output_devices,
  AudioContextBuilder,
  SoundBuffer,
};

/// Demonstrate independent pitch, pause, playback lifetime and master gain.
///
/// # Returns
/// Success after the loop stops and all discarded effects finish.
///
/// # Errors
/// Reports fixture, device, admission, transport or retirement failures.
fn main() -> Result<(), Box<dyn Error>> {
  let source = SoundBuffer::from_ogg_bytes(include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../crates/lambda-rs-platform/assets/audio/slash_vorbis_stereo_48000.ogg"
  )))?;
  let mut mixer = AudioContextBuilder::new()
    .with_label("Mixer demo")
    .build_mixer(32)?;
  if mixer.active_voice_count() != 0 || mixer.master_volume() != 1.0 {
    return Err("expected an empty mixer at unity gain".into());
  }
  for device in enumerate_output_devices()? {
    if device.is_default {
      println!("Playing 48 kHz stereo on {}", device.name);
    }
  }

  let mut background = mixer.play(&source)?.ok_or("no slot for the loop")?;
  background.set_looping(true);
  background.set_volume(0.2);
  background.set_pitch(0.8);
  sleep(Duration::from_millis(750));

  for index in 0..4 {
    let mut effect = mixer.play(&source)?.ok_or("no slot for the effect")?;
    effect.set_volume(0.6);
    effect.set_pitch(1.4);
    drop(effect);
    sleep(Duration::from_millis(120));

    if mixer.active_voice_count() < 2 {
      return Err(
        "expected the effect and loop to occupy separate slots".into(),
      );
    }
    match index {
      0 => background.pause(),
      1 => background.play(),
      2 => mixer.set_master_volume(0.4),
      _ => background.stop(),
    }
    println!(
      "Loop {:?}, master {}, occupied {}",
      background.state(),
      mixer.master_volume(),
      mixer.active_voice_count()
    );
    sleep(Duration::from_millis(450));
  }

  sleep(Duration::from_millis(750));
  if mixer.active_voice_count() != 0 {
    return Err("expected all voices to retire after the final effect".into());
  }
  println!("All voices retired");
  return Ok(());
}
