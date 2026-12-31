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

/// Vorbis stops at the first over-budget packet before its total size is known.
#[cfg(feature = "audio-sound-buffer-vorbis")]
#[test]
fn vorbis_limit_reports_first_excess_as_a_lower_bound() {
  let bytes = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../lambda-rs-platform/assets/audio/slash_vorbis_stereo_48000.ogg"
  ));
  let error = SoundBuffer::from_ogg_bytes_with_options(
    bytes,
    SoundBufferLoadOptions::default().with_max_decoded_bytes(1),
  )
  .unwrap_err();
  assert!(matches!(
    error,
    AudioError::DecodeLimitExceeded {
      maximum_bytes: 1,
      attempted_bytes: 4608,
    }
  ));
  assert!(error.to_string().contains("at least 4608 bytes"));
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

/// Truncation after successful packets must never produce a shortened WAV.
#[cfg(feature = "audio-sound-buffer-wav")]
#[test]
fn wav_rejects_truncated_audio_after_complete_packets() {
  let bytes = wav_bytes(&[0; 6000]);
  assert_eq!(SoundBuffer::from_wav_bytes(&bytes).unwrap().frames(), 6000);

  for length in [bytes.len() - 1, bytes.len() - 2, bytes.len() / 2] {
    let truncated = &bytes[..length];
    assert!(matches!(
      SoundBuffer::from_wav_bytes(truncated),
      Err(AudioError::InvalidData { .. })
    ));
  }
  return;
}

/// WAV format metadata and chunk lengths must be validated before decoding.
#[cfg(feature = "audio-sound-buffer-wav")]
#[test]
fn wav_rejects_invalid_lengths_and_layout() {
  let original = wav_bytes(&[0, 1]);
  for (offset, value) in [
    (4, [0xff; 4]),
    (24, [0; 4]),
    (40, 3_u32.to_le_bytes()),
    (40, 0_u32.to_le_bytes()),
  ] {
    let mut malformed = original.clone();
    malformed[offset..offset + 4].copy_from_slice(&value);
    assert!(matches!(
      SoundBuffer::from_wav_bytes(&malformed),
      Err(AudioError::InvalidData { .. })
    ));
  }

  let mut bad_alignment = original.clone();
  bad_alignment[32..34].copy_from_slice(&0_u16.to_le_bytes());
  assert!(matches!(
    SoundBuffer::from_wav_bytes(&bad_alignment),
    Err(AudioError::InvalidData { .. })
  ));

  let mut unsupported = original;
  unsupported[34..36].copy_from_slice(&8_u16.to_le_bytes());
  assert!(matches!(
    SoundBuffer::from_wav_bytes(&unsupported),
    Err(AudioError::UnsupportedFormat { .. })
  ));
  return;
}

/// Creates a RIFF container from aligned chunk payloads.
///
/// # Arguments
/// - `chunks`: Four-byte chunk identifiers and their unpadded payloads.
///
/// # Returns
/// Complete WAV bytes with size fields and required odd-byte padding.
#[cfg(feature = "audio-sound-buffer-wav")]
fn wav_chunks(chunks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
  let mut bytes = b"RIFF\0\0\0\0WAVE".to_vec();
  for (name, payload) in chunks {
    bytes.extend_from_slice(*name);
    bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    bytes.extend_from_slice(payload);
    if payload.len() % 2 == 1 {
      bytes.push(0);
    }
  }
  let riff_size = (bytes.len() - 8) as u32;
  bytes[4..8].copy_from_slice(&riff_size.to_le_bytes());
  return bytes;
}

/// WAV validates padding without rejecting odd-size PCM24 or ancillary chunks.
#[cfg(feature = "audio-sound-buffer-wav")]
#[test]
fn wav_accepts_odd_pcm24_and_ancillary_chunks() {
  let original = wav_bytes(&[0]);
  let mut format = original[20..36].to_vec();
  format[8..12].copy_from_slice(&132_300_u32.to_le_bytes());
  format[12..14].copy_from_slice(&3_u16.to_le_bytes());
  format[14..16].copy_from_slice(&24_u16.to_le_bytes());

  let bytes = wav_chunks(&[
    (b"fmt ", &format),
    (b"JUNK", &[1, 2, 3]),
    (b"data", &[0, 0, 0]),
  ]);
  let decoded = SoundBuffer::from_wav_bytes(&bytes).unwrap();
  assert_eq!(decoded.frames(), 1);
  assert_eq!(decoded.samples(), &[0.0]);
  assert!(matches!(
    SoundBuffer::from_wav_bytes(&bytes[..bytes.len() - 1]),
    Err(AudioError::InvalidData { .. })
  ));
  return;
}

/// Only the exact extensible PCM header may precede the decoded samples.
#[cfg(feature = "audio-sound-buffer-wav")]
#[test]
fn wav_requires_exact_extensible_pcm16_header() {
  let original = wav_bytes(&[0, 16384]);
  let mut format = original[20..36].to_vec();
  format[..2].copy_from_slice(&0xfffe_u16.to_le_bytes());
  format.extend_from_slice(&22_u16.to_le_bytes());
  format.extend_from_slice(&16_u16.to_le_bytes());
  format.extend_from_slice(&1_u32.to_le_bytes());
  format.extend_from_slice(&[
    1, 0, 0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113,
  ]);

  let bytes = wav_chunks(&[(b"fmt ", &format), (b"data", &original[44..])]);
  assert_eq!(
    SoundBuffer::from_wav_bytes(&bytes).unwrap(),
    SoundBuffer::from_wav_bytes(&original).unwrap()
  );

  // An embedded data chunk after the declared extension must never be
  // interpreted as audio in place of the actual top-level data chunk.
  format.extend_from_slice(b"data\x04\0\0\0\0\0\0\0");
  let oversized = wav_chunks(&[(b"fmt ", &format), (b"data", &original[44..])]);
  assert!(matches!(
    SoundBuffer::from_wav_bytes(&oversized),
    Err(AudioError::InvalidData { .. })
  ));
  return;
}

/// Removing bytes from the existing Vorbis fixture must fail, even after
/// earlier audio packets decode successfully.
#[cfg(feature = "audio-sound-buffer-vorbis")]
#[test]
fn vorbis_rejects_truncated_terminal_page() {
  let bytes = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../lambda-rs-platform/assets/audio/slash_vorbis_stereo_48000.ogg"
  ));
  let complete = SoundBuffer::from_ogg_bytes(bytes).unwrap();
  assert_eq!(complete.frames(), 53_824);
  assert!(matches!(
    SoundBuffer::from_ogg_bytes(&bytes[..bytes.len() - 10]),
    Err(AudioError::InvalidData { .. })
  ));
  return;
}

/// A sparse WAV exceeding the default decoded budget is rejected before its
/// encoded audio data is fully read or decoded.
#[cfg(feature = "audio-sound-buffer-wav")]
#[test]
fn default_wav_file_limit_rejects_oversized_payload() {
  use std::io::Write;

  let maximum_bytes = SoundBufferLoadOptions::default().max_decoded_bytes();
  let encoded_bytes = (maximum_bytes / 2 + 2) as u32;
  let mut header = wav_bytes(&[]);
  header[4..8].copy_from_slice(&(36 + encoded_bytes).to_le_bytes());
  header[40..44].copy_from_slice(&encoded_bytes.to_le_bytes());

  let path = std::env::temp_dir().join(format!(
    "lambda-audio-limit-{}-{}.wav",
    std::process::id(),
    std::time::SystemTime::now()
      .duration_since(std::time::UNIX_EPOCH)
      .unwrap()
      .as_nanos()
  ));
  let mut file = std::fs::OpenOptions::new()
    .write(true)
    .create_new(true)
    .open(&path)
    .unwrap();
  file.write_all(&header).unwrap();
  file.set_len(u64::from(encoded_bytes) + 44).unwrap();
  drop(file);

  let result = SoundBuffer::from_wav_file(&path);
  std::fs::remove_file(&path).unwrap();
  assert!(
    matches!(result, Err(AudioError::DecodeLimitExceeded { maximum_bytes: limit, attempted_bytes }) if limit == maximum_bytes && attempted_bytes == maximum_bytes as u64 + 4)
  );
  return;
}
