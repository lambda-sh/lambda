//! Structural validation of a complete single-stream Ogg Vorbis container.

use std::io::SeekFrom;

use symphonia::core::{
  checksum::Crc32,
  io::{
    MediaSource,
    Monitor,
  },
};

use super::{
  map_source_error,
  AudioDecodeError,
};

/// The fixed size of an Ogg page header in bytes.
const PAGE_HEADER_BYTES: usize = 27;
/// Maximum lacing entries carried by one Ogg page.
const MAX_SEGMENTS: usize = 255;
/// Maximum payload bytes carried by one Ogg page.
const MAX_PAGE_BODY_BYTES: usize = MAX_SEGMENTS * 255;
/// Maximum prefix needed to check Vorbis headers without retaining packets.
const IDENTIFICATION_BYTES: usize = 30;

/// Verified stream properties independent of the backend's duration estimate.
pub(super) struct OggCompletion {
  /// Number of complete Vorbis audio packets after the three headers.
  pub(super) audio_packets: u64,
  /// Selected logical stream serial number.
  pub(super) serial: u32,
  /// Frame rate in Hz declared by the Vorbis identification header.
  pub(super) sample_rate: u32,
  /// Number of interleaved channels per frame.
  pub(super) channels: u16,
}

/// Tracks complete packets across Ogg page boundaries using a fixed prefix.
struct PacketValidation {
  /// First bytes of the current packet, sufficient for header validation.
  prefix: [u8; IDENTIFICATION_BYTES],
  /// Length in bytes of the current incomplete packet.
  length: u64,
  /// Number of completed Vorbis header packets, up to three.
  headers: usize,
  /// Number of completed audio packets.
  audio_packets: u64,
  /// Frame rate in Hz from the identification header.
  sample_rate: u32,
  /// Channel count from the identification header.
  channels: u16,
}

/// Describe a malformed Ogg Vorbis stream.
///
/// # Arguments
/// - `details`: Specific structural failure.
///
/// # Returns
/// An invalid-data error containing Ogg Vorbis context.
fn invalid(details: &str) -> AudioDecodeError {
  return AudioDecodeError::InvalidData {
    details: format!("Ogg Vorbis: {details}"),
  };
}

/// Describe a valid but unsupported container or codec configuration.
///
/// # Arguments
/// - `details`: Specific unsupported property.
///
/// # Returns
/// An unsupported-format error containing Ogg Vorbis context.
fn unsupported(details: &str) -> AudioDecodeError {
  return AudioDecodeError::UnsupportedFormat {
    details: format!("Ogg Vorbis: {details}"),
  };
}

impl PacketValidation {
  /// Create an empty packet validator.
  ///
  /// # Returns
  /// A validator with no decoded headers or packets.
  fn new() -> Self {
    return Self {
      prefix: [0; IDENTIFICATION_BYTES],
      length: 0,
      headers: 0,
      audio_packets: 0,
      sample_rate: 0,
      channels: 0,
    };
  }

  /// Accept one lacing segment and validate a packet when it ends.
  ///
  /// # Arguments
  /// - `segment`: One page segment, at most 255 bytes.
  /// - `ends_packet`: Whether the lacing entry is smaller than 255 bytes.
  ///
  /// # Returns
  /// `Ok(())` if packet structure remains valid.
  ///
  /// # Errors
  /// Returns an invalid-data or unsupported-format error for a malformed
  /// or unsupported Vorbis packet.
  fn accept_segment(
    &mut self,
    segment: &[u8],
    ends_packet: bool,
  ) -> Result<(), AudioDecodeError> {
    let stored = self.length.min(IDENTIFICATION_BYTES as u64) as usize;
    let copy_bytes = segment.len().min(IDENTIFICATION_BYTES - stored);
    self.prefix[stored..stored + copy_bytes]
      .copy_from_slice(&segment[..copy_bytes]);
    self.length = self
      .length
      .checked_add(segment.len() as u64)
      .ok_or_else(|| invalid("packet length overflow"))?;

    if !ends_packet {
      return Ok(());
    }

    if self.headers < 3 {
      self.complete_header()?;
      self.headers += 1;
    } else {
      if self.length == 0 || self.prefix[0] & 1 != 0 {
        return Err(invalid("expected a nonempty Vorbis audio packet"));
      }
      self.audio_packets = self
        .audio_packets
        .checked_add(1)
        .ok_or_else(|| invalid("audio packet count overflow"))?;
    }

    self.length = 0;
    return Ok(());
  }

  /// Validate a completed Vorbis header in its required order.
  ///
  /// # Returns
  /// `Ok(())` if the packet matches the expected header and the initial
  /// identification metadata is supported.
  ///
  /// # Errors
  /// Returns invalid data for malformed or out-of-order headers and an
  /// unsupported-format error for an incompatible codec or channel layout.
  fn complete_header(&mut self) -> Result<(), AudioDecodeError> {
    if self.length < 7 || &self.prefix[1..7] != b"vorbis" {
      if self.headers == 0 {
        return Err(unsupported("the logical stream is not Vorbis"));
      }
      return Err(invalid("missing Vorbis header signature"));
    }
    let expected_type = match self.headers {
      0 => 1,
      1 => 3,
      _ => 5,
    };
    if self.prefix[0] != expected_type {
      return Err(invalid(
        "Vorbis headers are not in identification, comment, setup order",
      ));
    }

    if self.headers == 0 {
      if self.length != IDENTIFICATION_BYTES as u64 {
        return Err(invalid("invalid identification header length"));
      }
      let version = u32::from_le_bytes([
        self.prefix[7],
        self.prefix[8],
        self.prefix[9],
        self.prefix[10],
      ]);
      if version != 0 {
        return Err(unsupported("unsupported Vorbis version"));
      }
      self.channels = u16::from(self.prefix[11]);
      self.sample_rate = u32::from_le_bytes([
        self.prefix[12],
        self.prefix[13],
        self.prefix[14],
        self.prefix[15],
      ]);
      if self.channels == 0 || self.sample_rate == 0 {
        return Err(invalid("channel count and sample rate must be positive"));
      }
      if self.channels > 2 {
        return Err(unsupported("only mono and stereo are supported"));
      }

      let short_block = self.prefix[28] & 0x0f;
      let long_block = self.prefix[28] >> 4;
      if !(6..=13).contains(&short_block)
        || !(short_block..=13).contains(&long_block)
        || self.prefix[29] & 1 == 0
      {
        return Err(invalid(
          "invalid identification block sizes or framing flag",
        ));
      }
    }
    return Ok(());
  }
}

/// Validate page extent, integrity and logical packet completion.
///
/// The preflight reuses one bounded page buffer and one packet prefix even
/// when packets extend across page boundaries. It does not decode or retain
/// the encoded audio packets.
///
/// # Arguments
/// - `source`: Unchanged, seekable Ogg source.
///
/// # Returns
/// Expected logical stream metadata and audio packet count with the source
/// rewound to its beginning.
///
/// # Errors
/// Returns invalid data for malformed or incomplete pages and packets,
/// unsupported format for a different codec or multiple logical streams,
/// or an I/O error when the source cannot be read or sought.
pub(super) fn validate_ogg(
  source: &mut dyn MediaSource,
) -> Result<OggCompletion, AudioDecodeError> {
  let file_bytes = source
    .seek(SeekFrom::End(0))
    .map_err(|error| map_source_error("Ogg Vorbis", error))?;
  source
    .seek(SeekFrom::Start(0))
    .map_err(|error| map_source_error("Ogg Vorbis", error))?;

  let mut position = 0_u64;
  let mut serial = None;
  let mut sequence = 0_u32;
  let mut terminal = false;
  let mut last_granule = None;
  let mut packets = PacketValidation::new();
  let mut body = [0; MAX_PAGE_BODY_BYTES];
  let mut lacing = [0; MAX_SEGMENTS];

  while position < file_bytes {
    let mut header = [0; PAGE_HEADER_BYTES];
    source
      .read_exact(&mut header)
      .map_err(|error| map_source_error("Ogg page header", error))?;
    if &header[..4] != b"OggS" {
      return Err(if serial.is_none() {
        unsupported("expected Ogg container")
      } else {
        invalid("missing page capture pattern")
      });
    }
    if header[4] != 0 || header[5] & !0x07 != 0 {
      return Err(invalid("invalid page version or header flags"));
    }

    let page_serial =
      u32::from_le_bytes([header[14], header[15], header[16], header[17]]);
    let page_sequence =
      u32::from_le_bytes([header[18], header[19], header[20], header[21]]);
    let continued = header[5] & 0x01 != 0;
    let first = header[5] & 0x02 != 0;
    let last = header[5] & 0x04 != 0;
    match serial {
      None => {
        if !first || continued {
          return Err(invalid("first page must begin a logical stream"));
        }
        serial = Some(page_serial);
      }
      Some(previous) => {
        if page_serial != previous {
          return Err(unsupported("multiplexed or chained logical streams"));
        }
        if first || terminal {
          return Err(invalid("unexpected page after stream boundary"));
        }
      }
    }
    if page_sequence != sequence || continued != (packets.length != 0) {
      return Err(invalid(
        "page sequence or packet continuation is inconsistent",
      ));
    }
    sequence = sequence.wrapping_add(1);

    let segments = &mut lacing[..header[26] as usize];
    source
      .read_exact(segments)
      .map_err(|error| map_source_error("Ogg lacing", error))?;
    let body_bytes: usize =
      segments.iter().map(|length| usize::from(*length)).sum();
    let payload = &mut body[..body_bytes];
    source
      .read_exact(payload)
      .map_err(|error| map_source_error("Ogg page payload", error))?;
    position = position
      .checked_add((PAGE_HEADER_BYTES + segments.len() + body_bytes) as u64)
      .ok_or_else(|| invalid("page position overflow"))?;

    let checksum =
      u32::from_le_bytes([header[22], header[23], header[24], header[25]]);
    header[22..26].fill(0);
    let mut crc = Crc32::new(0);
    crc.process_buf_bytes(&header);
    crc.process_buf_bytes(segments);
    crc.process_buf_bytes(payload);
    if checksum != crc.crc() {
      return Err(invalid("page checksum mismatch"));
    }

    let header_page = packets.headers < 3;
    let mut body_position = 0;
    let mut finished_packets = false;
    for segment_length in segments {
      let length = usize::from(*segment_length);
      let segment_end = body_position + length;
      let ends_packet = length < 255;
      packets
        .accept_segment(&payload[body_position..segment_end], ends_packet)?;
      finished_packets |= ends_packet;
      body_position = segment_end;
    }

    if first
      && (packets.headers != 1
        || packets.length != 0
        || packets.audio_packets != 0)
    {
      return Err(invalid(
        "beginning-of-stream page must contain only the identification header",
      ));
    }

    // Even the first segment of a continued audio packet needs a fresh page.
    if header_page
      && packets.headers == 3
      && (packets.audio_packets != 0 || packets.length != 0)
    {
      return Err(invalid("audio must begin on a new page after setup"));
    }

    let granule = u64::from_le_bytes([
      header[6], header[7], header[8], header[9], header[10], header[11],
      header[12], header[13],
    ]);
    if granule == u64::MAX && finished_packets {
      return Err(invalid(
        "page completes packets but has no granule position",
      ));
    }
    if header_page && finished_packets && granule != 0 {
      return Err(invalid(
        "pages completing Vorbis headers must have zero granule position",
      ));
    }
    if granule != u64::MAX {
      if granule > i64::MAX as u64
        || last_granule.is_some_and(|previous| granule < previous)
        || (!finished_packets && packets.length != 0)
      {
        return Err(invalid("invalid or decreasing page granule position"));
      }
      last_granule = Some(granule);
    }
    if last {
      if granule == u64::MAX || packets.length != 0 {
        return Err(invalid(
          "end-of-stream page does not complete its final packet",
        ));
      }
      terminal = true;
    }
  }

  let serial = serial.ok_or_else(|| invalid("missing logical stream"))?;
  if position != file_bytes
    || !terminal
    || packets.headers != 3
    || packets.audio_packets == 0
  {
    return Err(invalid(
      "missing complete Vorbis headers, audio packets or terminal EOS page",
    ));
  }
  source
    .seek(SeekFrom::Start(0))
    .map_err(|error| map_source_error("Ogg Vorbis", error))?;

  return Ok(OggCompletion {
    audio_packets: packets.audio_packets,
    serial,
    sample_rate: packets.sample_rate,
    channels: packets.channels,
  });
}

#[cfg(test)]
mod tests;
