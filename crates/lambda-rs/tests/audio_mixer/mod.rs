//! Check the opt-in mixer builder without requiring a physical device.

use lambda::audio::{
  AudioContextBuilder,
  AudioError,
};

/// Reject invalid limits and formats before attempting to open a stream.
///
/// # Panics
/// Fails if the public error loses the rejected configuration.
#[test]
fn rejects_invalid_configuration() {
  for count in [0, 257] {
    assert!(matches!(
      AudioContextBuilder::new().build_mixer(count),
      Err(AudioError::InvalidData { details })
        if details.contains(&count.to_string()) && details.contains("1..=256")
    ));
  }

  assert!(matches!(
    AudioContextBuilder::new()
      .with_sample_rate(0)
      .build_mixer(32),
    Err(AudioError::InvalidSampleRate { requested: 0 })
  ));
  for channels in [0, 9] {
    assert!(matches!(
      AudioContextBuilder::new().with_channels(channels).build_mixer(32),
      Err(AudioError::InvalidChannels { requested }) if requested == channels
    ));
  }
  return;
}
