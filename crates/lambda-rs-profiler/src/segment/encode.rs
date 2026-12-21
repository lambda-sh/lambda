//! Version-one encoding runs on the disk worker. Fixed-width integer
//! fields preserve exact session clocks and keep common events compact.

use super::{
  checksum,
  invalid,
  io,
  Payload,
  SegmentHeader,
  SegmentRecord,
  MAGIC,
  MAX_BYTES,
  VERSION,
};

impl SegmentHeader {
  /// Encode a bounded batch and protect its entire contents with one
  /// checksum. Lengths exclude their own four-byte prefix.
  ///
  /// # Arguments
  /// - `records` - Ordered batch described by this segment header.
  ///
  /// # Returns
  /// Complete encoded segment including the checksum.
  ///
  /// # Errors
  /// Reports serialization failure or an oversized record or segment.
  pub(crate) fn encode(
    &self,
    records: &[SegmentRecord],
  ) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&VERSION.to_le_bytes());
    bytes.extend_from_slice(&[0; 8]);
    serde_json::to_writer(&mut bytes, self)?;
    let body = bytes.len();
    for record in records {
      let position = bytes.len();
      bytes.extend_from_slice(&[0; 4]);
      record.encode(&mut bytes)?;
      let length = u32::try_from(bytes.len() - position - 4)
        .map_err(|_| invalid("record too long"))?;
      bytes[position..position + 4].copy_from_slice(&length.to_le_bytes());
    }
    if bytes.len() + 4 > MAX_BYTES as usize {
      return Err(invalid("segment too large"));
    }
    let records = (bytes.len() - body) as u32;
    bytes[8..12].copy_from_slice(&((body - 16) as u32).to_le_bytes());
    bytes[12..16].copy_from_slice(&records.to_le_bytes());
    let integrity = checksum(&bytes);
    bytes.extend_from_slice(&integrity.to_le_bytes());
    return Ok(bytes);
  }
}

impl SegmentRecord {
  /// Each record begins with its kind, thread and host timestamp. The
  /// optional frame, parent and component use separate presence bits.
  ///
  /// # Arguments
  /// - `bytes` - Destination extended with this record's bytes.
  ///
  /// # Returns
  /// Success after appending the complete tagged record.
  ///
  /// # Errors
  /// Propagates errors serializing a device measurement.
  fn encode(&self, bytes: &mut Vec<u8>) -> io::Result<()> {
    let (thread, time) = self.origin();

    bytes.push(match self {
      Self::Host(_, event) => match event.payload {
        Payload::Marker => 0,
        Payload::Queue { .. } => 4,
        Payload::Counter(_) => 1,
        Payload::Scope { .. } => 2,
      },
      Self::Device(_) => 3,
    });
    bytes.extend_from_slice(&thread.0.to_le_bytes());
    bytes.extend_from_slice(&time.0.to_le_bytes());

    match self {
      Self::Device(pass) => serde_json::to_writer(bytes, pass)?,
      Self::Host(_, event) => {
        let flags = bytes.len();
        bytes.push(u8::from(event.frame.is_some()));
        bytes.extend_from_slice(
          &event.frame.map_or(0, |frame| frame.0).to_le_bytes(),
        );
        bytes.extend_from_slice(&event.metric.0.to_le_bytes());

        match event.payload {
          Payload::Marker => {}
          Payload::Queue {
            submission,
            presentation,
          } => {
            bytes.extend_from_slice(&submission.to_le_bytes());
            bytes.extend_from_slice(&presentation.unwrap_or(0).to_le_bytes());
          }
          Payload::Counter(value) => {
            bytes.extend_from_slice(&value.to_le_bytes())
          }
          Payload::Scope {
            id,
            parent,
            start,
            child_count,
            component,
          } => {
            bytes[flags] |= u8::from(parent.is_some()) << 1
              | u8::from(component.is_some()) << 2;
            bytes.extend_from_slice(&id.0.to_le_bytes());
            bytes.extend_from_slice(
              &parent.map_or(0, |identity| identity.0).to_le_bytes(),
            );
            bytes.extend_from_slice(&start.0.to_le_bytes());
            bytes.extend_from_slice(&child_count.to_le_bytes());
            bytes.extend_from_slice(
              &(component.unwrap_or(0) as u64).to_le_bytes(),
            );
          }
        }
      }
    }

    return Ok(());
  }
}
