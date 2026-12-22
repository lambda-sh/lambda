//! Exercise each decoder independently of the device and playback features.

use std::{
  fs,
  process::Command,
};

use lambda::{
  audio::SoundBuffer,
  profiling::{
    ProfileStream,
    ProfilerBuilder,
    SnapshotWindow,
  },
};

/// Decode the same fixtures before and during a recording.
///
/// # Returns
/// Decoded sample bit patterns from the enabled audio formats.
///
/// # Panics
/// If a valid fixture fails to decode or a decoder accepts empty data.
fn samples() -> Vec<u32> {
  let mut samples = Vec::new();
  #[cfg(feature = "audio-sound-buffer-wav")]
  {
    let bytes = include_bytes!(
      "../../../lambda-rs-platform/assets/audio/tone_s16_mono_44100.wav"
    );
    let decoded = SoundBuffer::from_wav_bytes(bytes).unwrap();
    samples.extend(decoded.samples().iter().map(|value| value.to_bits()));
    assert!(SoundBuffer::from_wav_bytes(&[]).is_err());
  }
  #[cfg(feature = "audio-sound-buffer-vorbis")]
  {
    let bytes = include_bytes!(
      "../../../lambda-rs-platform/assets/audio/slash_vorbis_stereo_48000.ogg"
    );
    let decoded = SoundBuffer::from_ogg_bytes(bytes).unwrap();
    samples.extend(decoded.samples().iter().map(|value| value.to_bits()));
    assert!(SoundBuffer::from_ogg_bytes(&[]).is_err());
  }
  return samples;
}

/// A failed decode still closes the timing scope. Isolate the session
/// from other tests that need the process-wide recording slot.
#[test]
fn decode_preserves_samples() {
  const CHILD: &str = "LAMBDA_TEST_AUDIO_DECODE";
  if std::env::var_os(CHILD).is_none() {
    let output = Command::new(std::env::current_exe().unwrap())
      .args([
        "--exact",
        "profiling::audio::decode_preserves_samples",
        "--nocapture",
      ])
      .env(CHILD, "1")
      .output()
      .unwrap();
    assert!(
      output.status.success()
        && String::from_utf8_lossy(&output.stdout)
          .contains("verified decoding"),
      "{output:?}"
    );
    return;
  }

  let expected = samples();
  assert!(!expected.is_empty());
  let root =
    std::env::temp_dir().join(format!("lambda-decode-{}", std::process::id()));

  for stream in [ProfileStream::Application, ProfileStream::Audio] {
    let profiler = ProfilerBuilder::new()
      .with_output_directory(&root)
      .with_streams(&[stream])
      .build()
      .unwrap();
    let recording = profiler.start().unwrap();
    assert_eq!(samples(), expected);
    recording.stop().unwrap().wait().unwrap();
    let view = profiler.snapshot().unwrap();
    assert_eq!(view.dropped(ProfileStream::Audio), 0);
    for (label, compiled) in [
      ("audio.decode_wav", cfg!(feature = "audio-sound-buffer-wav")),
      (
        "audio.decode_ogg",
        cfg!(feature = "audio-sound-buffer-vorbis"),
      ),
    ] {
      let count = view
        .scope(label, SnapshotWindow::Cumulative)
        .map(|totals| totals.count);
      assert_eq!(
        count,
        (compiled && stream == ProfileStream::Audio).then_some(2)
      );
    }
  }

  fs::remove_dir_all(root).unwrap();
  println!("verified decoding");
}
