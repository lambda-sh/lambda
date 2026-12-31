//! Structural cases built from a synthetic Vorbis silence stream.

use std::io::Cursor;

use symphonia::{
  core::{
    codecs::DecoderOptions,
    formats::{
      FormatOptions,
      FormatReader,
    },
    io::MediaSourceStream,
  },
  default::formats::OggReader,
};

use super::{
  super::{
    decode_ogg_vorbis_bytes,
    decode_track_to_interleaved_f32,
    DecodeExpectation,
  },
  *,
};

/// A minimal setup header with one codebook, a zero-partition floor, one
/// residue, mapping and short-block mode. Every audio packet encodes silence.
const SILENCE_SETUP: [u8; 52] = [
  0x05, 0x76, 0x6f, 0x72, 0x62, 0x69, 0x73, 0x00, 0x42, 0x43, 0x56, 0x01, 0x00,
  0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x28, 0x00,
  0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0xe0, 0x03, 0x00, 0x00, 0x00, 0x00,
  0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
];

/// Recalculate the checksum of a complete synthetic Ogg page.
///
/// # Arguments
/// - `page`: Test page containing at least its fixed-size header.
fn recalculate_crc(page: &mut [u8]) {
  page[22..26].fill(0);
  let mut checksum = Crc32::new(0);
  checksum.process_buf_bytes(page);
  page[22..26].copy_from_slice(&checksum.crc().to_le_bytes());
  return;
}

/// Construct one checksummed Ogg page in a synthetic logical stream.
///
/// # Arguments
/// - `flags`: Ogg page header flags.
/// - `granule`: Absolute granule position.
/// - `sequence`: Sequence number within the logical stream.
/// - `lacing`: Segment size table.
/// - `payload`: Concatenated segment bytes.
///
/// # Returns
/// Complete page bytes with the calculated checksum.
fn make_page(
  flags: u8,
  granule: u64,
  sequence: u32,
  lacing: &[u8],
  payload: &[u8],
) -> Vec<u8> {
  let mut page = b"OggS".to_vec();
  page.extend_from_slice(&[0, flags]);
  page.extend_from_slice(&granule.to_le_bytes());
  page.extend_from_slice(&123_u32.to_le_bytes());
  page.extend_from_slice(&sequence.to_le_bytes());
  page.extend_from_slice(&[0; 4]);
  page.push(lacing.len() as u8);
  page.extend_from_slice(lacing);
  page.extend_from_slice(payload);
  recalculate_crc(&mut page);
  return page;
}

/// Produce a valid 8 kHz mono silence stream with a continued comment packet.
///
/// Four one-byte audio packets use 64-sample short blocks. The first is a
/// priming packet and the remaining three yield 32 frames each.
///
/// # Returns
/// The sequence of four valid Ogg pages, in order.
fn silence_pages() -> [Vec<u8>; 4] {
  let mut identification = b"\x01vorbis".to_vec();
  identification.extend_from_slice(&0_u32.to_le_bytes());
  identification.push(1);
  identification.extend_from_slice(&8000_u32.to_le_bytes());
  identification.extend_from_slice(&[0; 12]);
  identification.extend_from_slice(&[0x66, 1]);

  let mut comment = b"\x03vorbis".to_vec();
  comment.extend_from_slice(&300_u32.to_le_bytes());
  comment.extend_from_slice(&[b'x'; 300]);
  comment.extend_from_slice(&0_u32.to_le_bytes());
  comment.push(1);

  let remaining = &comment[255..];
  let mut continued = remaining.to_vec();
  continued.extend_from_slice(&SILENCE_SETUP);

  return [
    make_page(2, 0, 0, &[identification.len() as u8], &identification),
    make_page(0, u64::MAX, 1, &[255], &comment[..255]),
    make_page(
      1,
      0,
      2,
      &[remaining.len() as u8, SILENCE_SETUP.len() as u8],
      &continued,
    ),
    make_page(4, 96, 3, &[1; 4], &[0; 4]),
  ];
}

/// A valid continued mono stream decodes all audio packets into silence.
#[test]
fn mono_continued_packet_decodes_exactly() {
  let bytes = silence_pages().concat();
  let completion = validate_ogg(&mut Cursor::new(&bytes)).unwrap();
  assert_eq!(completion.audio_packets, 4);
  assert_eq!(completion.channels, 1);
  assert_eq!(completion.sample_rate, 8000);

  let decoded = decode_ogg_vorbis_bytes(&bytes).unwrap();
  assert_eq!(decoded.samples.len(), 96);
  assert_eq!(decoded.channels, 1);
  assert_eq!(decoded.sample_rate, 8000);
  assert!(decoded.samples.iter().all(|sample| *sample == 0.0));
  return;
}

/// Neither complete nor partial audio may share the setup header's page.
#[test]
fn setup_must_finish_its_page() {
  let pages = silence_pages();
  let setup_page = &pages[2];
  let payload_start = PAGE_HEADER_BYTES + usize::from(setup_page[26]);
  for length in [1, 255] {
    let mut lacing = setup_page[PAGE_HEADER_BYTES..payload_start].to_vec();
    let mut payload = setup_page[payload_start..].to_vec();
    lacing.push(length);
    payload.resize(payload.len() + usize::from(length), 0);

    let mut bytes = pages[..2].concat();
    bytes.extend_from_slice(&make_page(1, 0, 2, &lacing, &payload));
    if length == 255 {
      bytes.extend_from_slice(&make_page(5, 96, 3, &[1; 4], &[0; 4]));
    } else {
      bytes.extend_from_slice(&make_page(4, 96, 3, &[1; 3], &[0; 3]));
    }
    assert!(matches!(
      validate_ogg(&mut Cursor::new(bytes)),
      Err(AudioDecodeError::InvalidData { details })
        if details.contains("new page after setup")
    ));
  }
  return;
}

/// Completed headers after identification also require a zero granule.
#[test]
fn completed_header_page_rejects_nonzero_granule() {
  let mut pages = silence_pages();
  pages[2][6..14].copy_from_slice(&1_u64.to_le_bytes());
  recalculate_crc(&mut pages[2]);
  assert!(matches!(
    decode_ogg_vorbis_bytes(&pages.concat()),
    Err(AudioDecodeError::InvalidData { .. })
  ));
  return;
}

/// A stream with incomplete pages or without a verified EOS must fail.
#[test]
fn incomplete_streams_are_invalid() {
  let pages = silence_pages();
  let bytes = pages.concat();
  for length in [bytes.len() - 10, bytes.len() - 1, pages[0].len() + 40] {
    assert!(matches!(
      decode_ogg_vorbis_bytes(&bytes[..length]),
      Err(AudioDecodeError::InvalidData { .. })
    ));
  }

  let mut missing_eos = pages;
  missing_eos[3][5] = 0;
  recalculate_crc(&mut missing_eos[3]);
  assert!(matches!(
    decode_ogg_vorbis_bytes(&missing_eos.concat()),
    Err(AudioDecodeError::InvalidData { .. })
  ));
  return;
}

/// Lost or reordered pages and broken continuation must fail even with valid CRCs.
#[test]
fn discontinuous_pages_are_invalid() {
  let pages = silence_pages();
  let lost = [&pages[0][..], &pages[2], &pages[3]].concat();
  assert!(matches!(
    decode_ogg_vorbis_bytes(&lost),
    Err(AudioDecodeError::InvalidData { .. })
  ));
  let reordered = [&pages[0][..], &pages[2], &pages[1], &pages[3]].concat();
  assert!(matches!(
    decode_ogg_vorbis_bytes(&reordered),
    Err(AudioDecodeError::InvalidData { .. })
  ));

  let mut discontinuous = pages;
  discontinuous[2][5] = 0;
  recalculate_crc(&mut discontinuous[2]);
  assert!(matches!(
    decode_ogg_vorbis_bytes(&discontinuous.concat()),
    Err(AudioDecodeError::InvalidData { .. })
  ));
  return;
}

/// A payload change that invalidates the page checksum must fail.
#[test]
fn checksum_mismatch_is_invalid() {
  let mut bytes = silence_pages().concat();
  *bytes.last_mut().unwrap() ^= 1;
  assert!(matches!(
    decode_ogg_vorbis_bytes(&bytes),
    Err(AudioDecodeError::InvalidData { .. })
  ));
  return;
}

/// Additional logical streams must be rejected with an explicit format error.
#[test]
fn additional_logical_streams_are_unsupported() {
  let mut multiplexed = silence_pages();
  multiplexed[1][14..18].copy_from_slice(&456_u32.to_le_bytes());
  recalculate_crc(&mut multiplexed[1]);
  assert!(matches!(
    decode_ogg_vorbis_bytes(&multiplexed.concat()),
    Err(AudioDecodeError::UnsupportedFormat { .. })
  ));

  let pages = silence_pages();
  let mut chained = pages.concat();
  let mut next = pages[0].clone();
  next[14..18].copy_from_slice(&456_u32.to_le_bytes());
  recalculate_crc(&mut next);
  chained.extend_from_slice(&next);
  assert!(matches!(
    decode_ogg_vorbis_bytes(&chained),
    Err(AudioDecodeError::UnsupportedFormat { .. })
  ));
  return;
}

/// A missing decoded packet must invalidate completion independently of EOF.
#[test]
fn decoder_rejects_packet_count_mismatch() {
  let bytes = silence_pages().concat();
  let stream =
    MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
  let mut format =
    OggReader::try_new(stream, &FormatOptions::default()).unwrap();
  let (track_id, codec_parameters) = {
    let track = format.default_track().unwrap();
    (track.id, track.codec_params.clone())
  };
  let mut decoder = symphonia::default::get_codecs()
    .make(&codec_parameters, &DecoderOptions::default())
    .unwrap();

  let result = decode_track_to_interleaved_f32(
    &mut format,
    track_id,
    &mut *decoder,
    "Ogg Vorbis",
    DecodeExpectation {
      frames: None,
      packets: Some(5),
      sample_rate: 8000,
      channels: 1,
    },
    Vec::new(),
    4096,
  );
  assert!(
    matches!(result, Err(AudioDecodeError::InvalidData { details }) if details.contains("incomplete decode"))
  );
  return;
}

/// A continued audio packet counts once even though it crosses page boundaries.
#[test]
fn continued_audio_packet_is_counted_once() {
  let pages = silence_pages();
  let mut bytes = pages[..3].concat();
  bytes.extend_from_slice(&make_page(0, u64::MAX, 3, &[255], &[0; 255]));
  bytes.extend_from_slice(&make_page(5, 96, 4, &[1; 4], &[0; 4]));

  let expected = validate_ogg(&mut Cursor::new(&bytes)).unwrap();
  assert_eq!(expected.audio_packets, 4);
  let audio = decode_ogg_vorbis_bytes(&bytes).unwrap();
  assert_eq!(audio.samples.len(), 96);
  assert!(audio.samples.iter().all(|sample| *sample == 0.0));
  return;
}

/// Trailing bytes and illegal terminal granule positions invalidate completion.
#[test]
fn terminal_page_requires_valid_granule_and_exact_extent() {
  let pages = silence_pages();
  let mut bytes = pages.concat();
  bytes.push(0);
  assert!(matches!(
    decode_ogg_vorbis_bytes(&bytes),
    Err(AudioDecodeError::InvalidData { .. })
  ));

  let mut unknown_granule = pages;
  unknown_granule[3][6..14].copy_from_slice(&u64::MAX.to_le_bytes());
  recalculate_crc(&mut unknown_granule[3]);
  assert!(matches!(
    decode_ogg_vorbis_bytes(&unknown_granule.concat()),
    Err(AudioDecodeError::InvalidData { .. })
  ));
  return;
}
