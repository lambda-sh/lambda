//! Public sound buffer loading and decoded budget regressions.

use lambda::audio::{
  AudioError,
  SoundBuffer,
  SoundBufferLoadOptions,
};

#[cfg(feature = "audio-sound-buffer-wav")]
/// Creates an in-memory mono PCM16 WAV with the specified samples.
///
/// # Arguments
/// - `samples`: Signed 16-bit samples at 44,100 Hz.
///
/// # Returns
/// Complete RIFF/WAVE bytes containing the given samples.
fn wav_bytes(samples: &[i16]) -> Vec<u8> {
  let data_bytes = (samples.len() * 2) as u32;
  let mut bytes = Vec::new();

  bytes.extend_from_slice(b"RIFF");
  bytes.extend_from_slice(&(36 + data_bytes).to_le_bytes());
  bytes.extend_from_slice(b"WAVEfmt ");
  bytes.extend_from_slice(&16_u32.to_le_bytes());
  bytes.extend_from_slice(&1_u16.to_le_bytes());
  bytes.extend_from_slice(&1_u16.to_le_bytes());
  bytes.extend_from_slice(&44_100_u32.to_le_bytes());
  bytes.extend_from_slice(&88_200_u32.to_le_bytes());
  bytes.extend_from_slice(&2_u16.to_le_bytes());
  bytes.extend_from_slice(&16_u16.to_le_bytes());
  bytes.extend_from_slice(b"data");
  bytes.extend_from_slice(&data_bytes.to_le_bytes());

  for sample in samples {
    bytes.extend_from_slice(&sample.to_le_bytes());
  }

  return bytes;
}

/// The default options must enforce the documented per-buffer budget.
#[test]
fn default_budget_is_128_mib() {
  assert_eq!(
    SoundBufferLoadOptions::default().max_decoded_bytes(),
    128 * 1024 * 1024
  );
  return;
}

/// WAV loads succeed at the exact limit and fail at a smaller byte budget.
#[cfg(feature = "audio-sound-buffer-wav")]
#[test]
fn wav_load_reports_decoded_budget() {
  let bytes = wav_bytes(&[0, 1, -1, 100]);
  let default = SoundBuffer::from_wav_bytes(&bytes).unwrap();
  let accepted = SoundBuffer::from_wav_bytes_with_options(
    &bytes,
    SoundBufferLoadOptions::default().with_max_decoded_bytes(16),
  )
  .unwrap();

  assert_eq!(default, accepted);
  assert_eq!(accepted.frames(), 4);

  let rejected = SoundBuffer::from_wav_bytes_with_options(
    &bytes,
    SoundBufferLoadOptions::default().with_max_decoded_bytes(15),
  );
  assert!(matches!(
    rejected,
    Err(AudioError::DecodeLimitExceeded {
      maximum_bytes: 15,
      attempted_bytes: 16
    })
  ));
  return;
}

/// Vorbis loads use the actual expanded sample count to enforce the budget.
#[cfg(feature = "audio-sound-buffer-vorbis")]
#[test]
fn vorbis_load_reports_decoded_budget() {
  let bytes = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../lambda-rs-platform/assets/audio/slash_vorbis_stereo_48000.ogg"
  ));
  let default = SoundBuffer::from_ogg_bytes(bytes).unwrap();
  let payload_bytes = std::mem::size_of_val(default.samples());
  let accepted = SoundBuffer::from_ogg_bytes_with_options(
    bytes,
    SoundBufferLoadOptions::default().with_max_decoded_bytes(payload_bytes),
  )
  .unwrap();

  assert_eq!(default, accepted);
  let rejected = SoundBuffer::from_ogg_bytes_with_options(
    bytes,
    SoundBufferLoadOptions::default().with_max_decoded_bytes(payload_bytes - 1),
  );
  assert!(matches!(
    rejected,
    Err(AudioError::DecodeLimitExceeded { .. })
  ));
  return;
}

/// File and byte loading must return identical decoded WAV data.
#[cfg(feature = "audio-sound-buffer-wav")]
#[test]
fn wav_file_matches_bytes_and_reports_missing_path() {
  let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
    .join("../lambda-rs-platform/assets/audio/tone_s16_mono_44100.wav");
  let bytes = std::fs::read(&path).unwrap();
  assert_eq!(
    SoundBuffer::from_wav_file(&path).unwrap(),
    SoundBuffer::from_wav_bytes(&bytes).unwrap()
  );

  let missing = path.with_extension("missing");
  let result = SoundBuffer::from_wav_file(&missing);
  assert!(
    matches!(result, Err(AudioError::Io { path: Some(path), .. }) if path == missing)
  );
  return;
}

/// File and byte loading must return identical decoded Vorbis data.
#[cfg(feature = "audio-sound-buffer-vorbis")]
#[test]
fn vorbis_file_matches_bytes() {
  let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
    .join("../lambda-rs-platform/assets/audio/slash_vorbis_stereo_48000.ogg");
  let bytes = std::fs::read(&path).unwrap();
  assert_eq!(
    SoundBuffer::from_ogg_file(&path).unwrap(),
    SoundBuffer::from_ogg_bytes(&bytes).unwrap()
  );
  return;
}

/// Loading with the wrong format must not silently select another codec.
#[cfg(all(
  feature = "audio-sound-buffer-wav",
  feature = "audio-sound-buffer-vorbis"
))]
#[test]
fn mismatched_containers_are_unsupported() {
  let wav = wav_bytes(&[0, 1]);
  let ogg = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../lambda-rs-platform/assets/audio/slash_vorbis_stereo_48000.ogg"
  ));
  assert!(matches!(
    SoundBuffer::from_ogg_bytes(&wav),
    Err(AudioError::UnsupportedFormat { .. })
  ));
  assert!(matches!(
    SoundBuffer::from_wav_bytes(ogg),
    Err(AudioError::UnsupportedFormat { .. })
  ));
  return;
}
