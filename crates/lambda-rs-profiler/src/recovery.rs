//! Explicit, read-only recovery for incomplete continuous sessions. An
//! index is a checkpoint, not a guarantee that all later files were lost.

use std::{
  collections::BTreeSet,
  fs::{
    self,
    File,
  },
  path::{
    Path,
    PathBuf,
  },
};

use crate::{
  session::{
    bytes,
    INDEX_BYTES,
    INDEX_LIMIT,
  },
  FrameDetail,
  FrameId,
  ReadError,
  Segment,
  SessionId,
  SessionIndex,
  SessionReader,
  Summary,
};

/// The verified subset of a continuous recording. Recovery never marks
/// a session finalized or derives a complete summary from partial detail.
#[derive(Debug)]
pub struct RecoveredSession {
  /// Directory containing the surviving continuous recording files.
  root: PathBuf,
  /// Reconstructed lookup entries for independently readable segments.
  index: SessionIndex,
  /// File or decoding errors encountered while rebuilding the index.
  issues: Vec<ReadError>,
}

impl RecoveredSession {
  /// Inspect intact segment ranges in original sequence.
  ///
  /// # Returns
  /// The reconstructed inventory, excluding partial and damaged files.
  pub fn index(&self) -> &SessionIndex {
    return &self.index;
  }

  /// Inspect skipped artifacts and uncovered intervals.
  ///
  /// # Returns
  /// Paths and reasons, including byte offsets when known.
  pub fn issues(&self) -> &[ReadError] {
    return &self.issues;
  }

  /// Inspect the last intact file in publication order.
  ///
  /// # Returns
  /// Its half-open time range in nanoseconds if any file survived.
  pub fn last_saved(&self) -> Option<std::ops::Range<u64>> {
    return self
      .index
      .captures
      .last()
      .map(|entry| entry.start_ns..entry.end_ns);
  }

  /// Inspect the remaining observations linked to an update.
  ///
  /// # Arguments
  /// - `frame` - Original frame identifier in this session.
  ///
  /// # Returns
  /// Surviving measurements. Check [`Self::issues`] for missing detail.
  ///
  /// # Errors
  /// Reports a segment that became unreadable after the scan.
  pub fn frame(&self, frame: FrameId) -> Result<FrameDetail, ReadError> {
    return SessionReader::inspect(&self.root, &self.index, frame, None);
  }
}

/// Read either checkpoint or final index within the normal metadata budget.
/// Only use its identity and count. Never follow paths from a damaged index.
///
/// # Arguments
/// - `path` - Location of a session checkpoint or final index.
///
/// # Returns
/// Validated continuous session index.
///
/// # Errors
/// Reports a missing, unreadable or invalid index or unsupported entries.
fn checkpoint(path: &Path) -> Result<SessionIndex, ReadError> {
  let data = bytes(path, INDEX_BYTES)?
    .ok_or_else(|| ReadError::new(path, "missing session index"))?;
  let index: SessionIndex = serde_json::from_slice(&data)
    .map_err(|cause| ReadError::new(path, cause))?;
  if index.version != 1 || index.captures.len() > INDEX_LIMIT {
    return Err(ReadError::new(
      path,
      format!(
        "invalid index length or unsupported version {}",
        index.version
      ),
    ));
  }
  for (position, entry) in index.captures.iter().enumerate() {
    if entry.path != format!("segments/{}.lps", position + 1)
      || !entry.complete
      || entry.start_ns >= entry.end_ns
    {
      return Err(ReadError::new(path, "invalid continuous checkpoint entry"));
    }
  }
  return Ok(index);
}

/// Limit directory traversal and reject alternate file names and links.
/// File numbers are bounded before being used to infer missing ranges.
///
/// # Arguments
/// - `directory` - Segment directory to inspect without following links.
/// - `issues` - Destination for recoverable entry errors.
///
/// # Returns
/// Sorted set of recognized segment numbers.
///
/// # Errors
/// Reports an inaccessible or invalid directory or traversal beyond the entry
/// bound.
fn inventory(
  directory: &Path,
  issues: &mut Vec<ReadError>,
) -> Result<BTreeSet<usize>, ReadError> {
  let failure = |cause| ReadError::new(directory, cause);
  let mut numbers = BTreeSet::new();

  if !fs::symlink_metadata(directory).map_err(failure)?.is_dir() {
    return Err(ReadError::new(
      directory,
      "expected a local segments directory",
    ));
  }

  for (position, item) in fs::read_dir(directory).map_err(failure)?.enumerate()
  {
    if position > INDEX_LIMIT {
      return Err(ReadError::new(
        directory,
        "segment directory exceeds entry limit",
      ));
    }
    let item = item.map_err(failure)?;
    let name = item.file_name();
    let name = name.to_string_lossy();
    let number = name
      .strip_suffix(".lps")
      .and_then(|prefix| prefix.parse::<usize>().ok());
    if let Some(number) = number {
      if (1..=INDEX_LIMIT).contains(&number)
        && name == format!("{number}.lps")
        && item.file_type().map_err(failure)?.is_file()
      {
        numbers.insert(number);
        continue;
      }
    }
    issues.push(ReadError::new(
      &item.path(),
      "skipped partial or noncanonical segment",
    ));
  }

  return Ok(numbers);
}

impl SessionReader {
  /// Reconstruct an inventory after interruption or damage.
  ///
  /// Every complete segment is checked independently, even after a gap
  /// or beyond the last published index. No file is modified.
  ///
  /// # Arguments
  /// - `directory` - Local continuous session directory.
  ///
  /// # Returns
  /// Verified segment ranges, readable frames and explicit diagnostics.
  ///
  /// # Errors
  /// Reports an unusable directory, excessive file count, or unknown session.
  pub fn recover(
    directory: impl AsRef<Path>,
  ) -> Result<RecoveredSession, ReadError> {
    let root = directory.as_ref().to_owned();
    let mut issues = Vec::new();

    let path = root.join("summary.json");
    let mut identity = None;
    let mut expected = 0;
    match File::open(&path)
      .map_err(|cause| ReadError::new(&path, cause))
      .and_then(|file| {
        Summary::read(file).map_err(|cause| ReadError::new(&path, cause))
      }) {
      Ok(summary) => {
        if summary.continuous.is_none() {
          return Err(ReadError::new(
            &path,
            "recovery requires a continuous recording",
          ));
        }
        identity = Some(summary.session);
        expected = summary.capture_count.min(INDEX_LIMIT);
        for gap in summary.gaps {
          issues.push(ReadError::new(
            &path,
            format!(
              "gap in {:?}: {} missing observations at {}..={} ns",
              gap.stream, gap.count, gap.first.0, gap.last.0
            ),
          ));
        }
      }
      Err(error) => issues.push(error),
    }

    let path = root.join("index.json");
    match checkpoint(&path) {
      Ok(index) if identity.is_none_or(|session| session == index.session) => {
        identity = Some(index.session);
        expected = expected.max(index.captures.len());
      }
      Ok(_) => {
        issues.push(ReadError::new(&path, "index belongs to another recording"))
      }
      Err(error) => issues.push(error),
    }

    let folder = root.join("segments");
    let files = if identity.is_some()
      && !folder
        .try_exists()
        .map_err(|cause| ReadError::new(&folder, cause))?
    {
      BTreeSet::new()
    } else {
      inventory(&folder, &mut issues)?
    };
    if identity.is_none() {
      identity = root
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.parse::<u64>().ok())
        .map(SessionId);
    }

    let mut captures = Vec::new();
    let mut next = 0;
    let last_number = expected.max(files.last().copied().unwrap_or(0));
    let mut available = files.iter().copied().peekable();

    for number in 1..=last_number {
      let path = folder.join(format!("{number}.lps"));
      // Keep the next file across gaps, but consume a match even if its
      // contents fail validation so later files remain reachable.
      if available.next_if_eq(&number).is_none() {
        issues.push(ReadError::new(&path, "gap: missing complete segment"));
        continue;
      }

      let header = match Segment::open(&path) {
        Ok(segment) => segment.header,
        Err(error) => {
          issues.push(ReadError::new(&path, format!("gap: {}", error.reason)));
          continue;
        }
      };
      if header.number != number as u64
        || identity.is_some_and(|session| session != header.session)
        || header.first_record < next
      {
        issues.push(ReadError::new(
          &path,
          "gap: conflicting session, sequence or record ordinal",
        ));
        continue;
      }

      identity = Some(header.session);
      if header.first_record > next {
        issues.push(ReadError::new(
          &path,
          format!("gap: missing records [{next}, {})", header.first_record),
        ));
      }

      next = header.first_record + header.count as u64;
      captures.push(header.entry());
    }

    let session = identity.ok_or_else(|| {
      ReadError::new(
        &folder,
        "no intact session identity, use an undamaged copy",
      )
    })?;
    if captures.len() > expected {
      issues.push(ReadError::new(
        &path,
        "recovered complete files beyond the last checkpoint",
      ));
    }

    return Ok(RecoveredSession {
      root,
      index: SessionIndex {
        version: 1,
        session,
        captures,
      },
      issues,
    });
  }
}
