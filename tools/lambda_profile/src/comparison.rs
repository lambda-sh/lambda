//! Publish portable baselines and render comparisons from the shared reader.

use std::{
  fs::File,
  io::Write,
  path::Path,
};

use lambda_profiler::{
  Baseline,
  SessionReader,
};

use super::{
  publish,
  Failure,
};

/// The exporter never reads raw session files or copies the index.
///
/// # Arguments
/// - `reader` - Opened session whose validated summary supplies the
///   measurements.
/// - `path` - New destination for the portable baseline.
///
/// # Returns
/// Success after publishing the baseline at the requested path.
///
/// # Errors
/// Reports incompatible summary data, serialization errors or failure to
/// publish the file.
pub(super) fn save(reader: &SessionReader, path: &Path) -> Result<(), Failure> {
  let baseline = Baseline::from_summary(reader.summary())?;
  return publish(path, |writer| {
    baseline.write(writer)?;
    return Ok(());
  });
}

/// Emit all usable measurements before the caller applies strict status.
///
/// # Arguments
/// - `reader` - Session whose measurements are compared with the reference.
/// - `path` - Portable reference baseline to read.
/// - `machine` - Whether to emit JSON instead of a text comparison.
/// - `output` - Destination for the comparison report.
///
/// # Returns
/// True when no incompatibilities were found, false when the report contains
/// errors.
///
/// # Errors
/// Reports baseline read or validation failure, comparison failure or an output
/// error.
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
