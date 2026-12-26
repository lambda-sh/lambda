//! Damage real continuous files in an isolated recording process.

#![cfg(feature = "segments")]
#![allow(clippy::needless_return)]

use std::{
  fs,
  path::{
    Path,
    PathBuf,
  },
  sync::Mutex,
};

use lambda_profiler::{
  recording::{
    Event,
    ManualConfig,
    ManualSession,
    Payload,
    SessionError,
    Snapshots,
  },
  FrameId,
  SessionReader,
  Stream,
  Timestamp,
};

/// Reject a checkpoint replacement, reject a segment publication, or
/// constrain disk space without exhausting the host filesystem.
#[derive(Clone, Copy)]
enum Fault {
  /// Allow every segment and index update to finish normally.
  None,
  /// Force an index publication failure after writing detail.
  Index,
  /// Prevent a segment from being published at its expected path.
  Segment,
  /// Cap cumulative segment bytes to test recovery at a storage boundary.
  Limit(u64),
}

/// Record three complete files and one tail within the writer queue limit.
///
/// # Arguments
/// - `root` - Temporary location for the recovery fixture.
/// - `fault` - Storage failure to inject during the session.
///
/// # Returns
/// The expected session directory, live snapshots and finalization result.
///
/// # Panics
/// If a previous recording panicked, setup fails or the workload is rejected.
fn capture(
  root: &Path,
  fault: Fault,
) -> (PathBuf, Snapshots, Result<PathBuf, SessionError>) {
  // Only one manual recording can be active in this process. Recovery
  // itself can proceed concurrently in separate directories.
  static RECORDING: Mutex<()> = Mutex::new(());
  let _recording = RECORDING.lock().unwrap();

  let snapshots = Snapshots::default();
  let session = ManualSession::start_publishing(
    ManualConfig {
      directory: root.to_owned(),
      continuous: true,
      max_events: 2,
      threads: 1,
      capacity: 16,
      segment_byte_limit: match fault {
        Fault::Limit(limit) => Some(limit),
        _ => None,
      },
      ..Default::default()
    },
    None,
    None,
    Some((&snapshots, &[Stream::Application])),
    None,
  )
  .unwrap();

  let directory = root.join(session.id().0.to_string());
  match fault {
    Fault::Index => fs::create_dir_all(directory.join("index.json")).unwrap(),
    Fault::Segment => {
      fs::create_dir_all(&directory).unwrap();
      fs::write(directory.join("segments"), b"occupied").unwrap();
    }
    _ => {}
  }

  let mut producer = session.register("game").unwrap();
  for frame in 1..=7 {
    assert!(producer.record_named(Event {
      stream: Stream::Application,
      metric: "game.objects",
      frame: Some(FrameId(frame)),
      time: Timestamp(frame * 10),
      payload: Payload::Counter(frame as f64),
    }));
  }

  drop(producer);
  return (directory, snapshots, session.stop().wait());
}

/// Recover a valid file beyond a stale checkpoint after two missing files.
///
/// # Panics
/// If fixture setup fails, the scan skips the last file or gaps lose order.
#[test]
fn consecutive_gaps_before_an_unindexed_segment() {
  let root = std::env::temp_dir()
    .join(format!("lambda-recovery-gaps-{}", std::process::id()));
  let (path, _, result) = capture(&root, Fault::None);
  result.unwrap();

  let mut checkpoint = SessionReader::open(&path).unwrap().index().clone();
  checkpoint.captures.truncate(2);
  fs::write(
    path.join("index.json"),
    serde_json::to_vec(&checkpoint).unwrap(),
  )
  .unwrap();
  fs::remove_file(path.join("summary.json")).unwrap();
  let segments = path.join("segments");
  fs::remove_file(segments.join("2.lps")).unwrap();
  fs::remove_file(segments.join("3.lps")).unwrap();

  let recovered = SessionReader::recover(&path).unwrap();
  assert_eq!(recovered.index().captures.len(), 2);
  assert_eq!(recovered.frame(FrameId(1)).unwrap().events.len(), 1);
  assert_eq!(recovered.frame(FrameId(7)).unwrap().events.len(), 1);

  let gaps: Vec<_> = recovered
    .issues()
    .iter()
    .filter(|issue| issue.path.starts_with(&segments))
    .map(|issue| (issue.path.clone(), issue.reason.as_str()))
    .collect();
  assert_eq!(
    gaps,
    [
      (segments.join("2.lps"), "gap: missing complete segment"),
      (segments.join("3.lps"), "gap: missing complete segment"),
      (segments.join("4.lps"), "gap: missing records [2, 6)"),
    ]
  );
  fs::remove_dir_all(root).unwrap();
}

/// Report every missing checkpoint entry after the inventory runs out.
///
/// # Panics
/// If setup fails, a missing file is overlooked or a lost capture survives.
#[test]
fn trailing_gaps_and_empty_inventory() {
  let root = std::env::temp_dir()
    .join(format!("lambda-recovery-tail-{}", std::process::id()));
  let (path, _, result) = capture(&root, Fault::None);
  result.unwrap();
  let segments = path.join("segments");

  for remaining in (0..4).rev() {
    fs::remove_file(segments.join(format!("{}.lps", remaining + 1))).unwrap();

    let recovered = SessionReader::recover(&path).unwrap();
    assert_eq!(recovered.index().captures.len(), remaining);
    assert_eq!(recovered.issues().len(), 4 - remaining);
    for (issue, number) in recovered.issues().iter().zip(remaining + 1..=4) {
      assert_eq!(issue.path, segments.join(format!("{number}.lps")));
      assert_eq!(issue.reason, "gap: missing complete segment");
    }
  }
  fs::remove_dir_all(root).unwrap();
}

/// A failed write must preserve cumulative aggregates and every published
/// file, while the reported range includes only completed records.
///
/// # Arguments
/// - `root` - Temporary directory for recordings with injected failures.
/// - `first_bytes` - Size of the first complete segment in bytes.
///
/// # Panics
/// If a failure loses committed detail or produces incorrect coverage or
/// totals.
fn storage_errors(root: &Path, first_bytes: u64) {
  for (fault, written, reason) in [
    (Fault::Index, 2, "index.json"),
    (Fault::Segment, 0, "segments"),
    (Fault::Limit(first_bytes), 2, "segment byte limit"),
  ] {
    let (path, snapshots, result) = capture(root, fault);
    let error = result.unwrap_err();
    let message = error.to_string();
    assert!(message.contains(reason), "{message}");
    assert!(message.contains(path.to_str().unwrap()), "{message}");
    assert!(message.contains("writable directory"));

    let SessionError::Continuous { last_saved, .. } = error else {
      panic!("expected a storage report")
    };
    assert_eq!(last_saved, (written != 0).then_some((10, 21)));

    let live = snapshots.latest().unwrap();
    assert!(live.finalized);
    let output = live.summary.continuous.unwrap();
    assert_eq!(
      (output.written, output.unsaved, output.dropped),
      (written, 7 - written, 0)
    );
    assert_eq!(live.summary.counters[0].samples, 7);
    assert_eq!(live.summary.gaps[0].count, 7 - written);
    assert_eq!(live.summary.gaps[0].last, Timestamp(70));

    if written > 0 {
      let recovered = SessionReader::recover(&path).unwrap();
      assert_eq!(recovered.index().captures.len(), 1);
      assert_eq!(recovered.last_saved(), Some(10..21));
      assert_eq!(recovered.frame(FrameId(1)).unwrap().events.len(), 1);
      assert!(!recovered.issues().is_empty());
    }

    if matches!(fault, Fault::Limit(_)) {
      assert_eq!(output.bytes, first_bytes);
      assert_eq!(SessionReader::open(&path).unwrap().summary(), &live.summary);
      assert!(!path.join("segments/2.lps").exists());
    }
  }
}

/// A scan has to find unindexed files without trusting invalid metadata,
/// accepting a duplicate or replacing evidence on disk.
#[test]
fn interrupted_recordings_and_failed_publication() {
  let root = std::env::temp_dir()
    .join(format!("lambda-recovery-{}", std::process::id()));
  let (path, _, result) = capture(&root, Fault::None);
  assert_eq!(result.unwrap(), path);
  let original = SessionReader::open(&path).unwrap();
  let expected = original.index();
  let verified = SessionReader::recover(&path).unwrap();
  assert_eq!(verified.index(), expected);
  assert!(verified.issues().is_empty());
  let segments = path.join("segments");
  storage_errors(&root, fs::metadata(segments.join("1.lps")).unwrap().len());

  // Leave the previous index in place and interrupt before publication.
  let mut stale = expected.clone();
  stale.captures.truncate(2);
  let index = path.join("index.json");
  fs::write(&index, serde_json::to_vec(&stale).unwrap()).unwrap();
  fs::remove_file(path.join("summary.json")).unwrap();
  fs::write(path.join("index.json.partial"), b"{").unwrap();
  let recovered = SessionReader::recover(&path).unwrap();
  assert_eq!(recovered.index(), expected);
  assert_eq!(recovered.last_saved(), Some(70..71));
  assert!(!recovered.issues().is_empty());
  assert_eq!(
    fs::read(&index).unwrap(),
    serde_json::to_vec(&stale).unwrap()
  );
  fs::remove_file(&index).unwrap();
  fs::copy(segments.join("1.lps"), segments.join("5.lps")).unwrap();
  fs::write(segments.join("6.lps.partial"), b"incomplete").unwrap();
  let recovered = SessionReader::recover(&path).unwrap();
  assert_eq!(recovered.index(), expected);
  assert_eq!(recovered.frame(FrameId(1)).unwrap().events.len(), 1);

  let final_path = segments.join("4.lps");
  let bytes = fs::read(&final_path).unwrap();
  fs::write(&final_path, &bytes[..bytes.len() - 1]).unwrap();
  let recovered = SessionReader::recover(&path).unwrap();
  assert_eq!(recovered.index().captures.len(), 3);
  assert_eq!(recovered.last_saved(), Some(50..61));
  assert!(recovered
    .issues()
    .iter()
    .any(|issue| issue.path == final_path && issue.reason.contains("byte")));
  fs::write(&final_path, bytes).unwrap();

  // Keep reading past a corrupt middle segment. The last file remains
  // independently usable even with neither summary nor index.
  let middle = segments.join("2.lps");
  let original_bytes = fs::read(&middle).unwrap();
  for (offset, reason) in [
    (4, "version"),
    (8, "size limit"),
    (original_bytes.len() - 1, "checksum"),
  ] {
    let mut damaged = original_bytes.clone();
    if offset == 8 {
      damaged[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
    } else {
      damaged[offset] ^= 1;
    }
    fs::write(&middle, &damaged).unwrap();
    let recovered = SessionReader::recover(&path).unwrap();
    assert_eq!(recovered.index().captures.len(), 3);
    assert_eq!(recovered.last_saved(), Some(70..71));
    assert!(!recovered.frame(FrameId(3)).unwrap().available());
    assert_eq!(recovered.frame(FrameId(7)).unwrap().events.len(), 1);
    assert!(recovered.issues().iter().any(|issue| issue.path == middle
      && issue.reason.contains("gap")
      && issue.reason.contains(reason)
      && issue.reason.contains("byte")));
    assert_eq!(fs::read(&middle).unwrap(), damaged);
  }
  fs::remove_dir_all(root).unwrap();
}
