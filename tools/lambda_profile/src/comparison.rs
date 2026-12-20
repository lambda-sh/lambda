//! Publish portable baselines and render comparisons from the shared reader.

use std::{
  fs::{
    self,
    File,
  },
  io::{
    BufWriter,
    Write,
  },
  path::Path,
};

use lambda_profiler::{
  Baseline,
  SessionReader,
};

use super::Failure;

/// Publish a complete sibling file without replacing an existing recording.
/// A hard link creates the destination atomically even with racing writers.
pub(super) fn publish(
  path: &Path,
  encode: impl FnOnce(&mut BufWriter<File>) -> Result<(), Failure>,
) -> Result<(), Failure> {
  let temporary = path.with_added_extension("partial");
  if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
    fs::create_dir_all(parent)
      .map_err(|error| format!("{}: {error}", parent.display()))?;
  }
  let file = File::create_new(&temporary)
    .map_err(|error| format!("{}: {error}", temporary.display()))?;
  let finish = || -> Result<(), Failure> {
    let mut writer = BufWriter::new(file);
    encode(&mut writer)?;
    writer.flush()?;
    drop(writer);
    fs::hard_link(&temporary, path)?;
    return Ok(());
  };
  let result = finish();
  if let Err(error) = fs::remove_file(&temporary) {
    eprintln!("cannot remove {}: {error}", temporary.display());
  }
  return result.map_err(|error| format!("{}: {error}", path.display()).into());
}

/// The exporter never reads raw session files or copies the index.
pub(super) fn save(reader: &SessionReader, path: &Path) -> Result<(), Failure> {
  let baseline = Baseline::from_summary(reader.summary())?;
  return publish(path, |writer| {
    baseline.write(writer)?;
    return Ok(());
  });
}

/// Emit all usable measurements before the caller applies strict status.
pub(super) fn compare(
  reader: &SessionReader,
  path: &Path,
  machine: bool,
  output: &mut impl Write,
) -> Result<bool, Failure> {
  let source =
    File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
  let reference = Baseline::read(source)
    .map_err(|error| format!("{}: {error}", path.display()))?;
  let report = reference.compare(reader.summary())?;
  for message in &report.warnings {
    eprintln!("warning: {message}");
  }
  for message in &report.errors {
    eprintln!("incompatible: {message}");
  }
  if machine {
    serde_json::to_writer(&mut *output, &report)?;
    writeln!(output)?;
  } else {
    for row in &report.changes {
      let percent = row.percent.map_or_else(
        || "zero baseline".to_owned(),
        |value| format!("{value:+.2}%"),
      );
      let note = if row.estimated { " (estimated)" } else { "" };
      writeln!(
        output,
        "{} {}  {} -> {} {}  {:+} ({percent}){note}",
        row.key, row.statistic, row.previous, row.current, row.unit, row.change
      )?;
    }
  }
  return Ok(report.errors.is_empty());
}
