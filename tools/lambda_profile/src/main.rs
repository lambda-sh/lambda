//! Read saved Lambda sessions without enabling the recorder or the engine.

#![allow(clippy::needless_return)]

mod comparison;
mod summary;

use std::{
  env,
  error::Error,
  fs::{
    self,
    File,
  },
  io::{
    self,
    BufWriter,
    Write,
  },
  ops::Range,
  path::{
    Path,
    PathBuf,
  },
  process::ExitCode,
};

use args::{
  ArgsError,
  Argument,
  ArgumentParser,
  ArgumentType,
  ParsedArgs,
};
use lambda_profiler::SessionReader;

type Failure = Box<dyn Error>;

/// Publish a complete sibling file without replacing an existing recording.
/// A hard link creates the destination atomically even with racing writers.
///
/// # Arguments
/// - `path` - New final destination for the artifact.
/// - `encode` - Callback serializing the artifact into the temporary sibling
///   file.
///
/// # Returns
/// Success after the complete file is linked at the destination.
///
/// # Errors
/// Reports directory, temporary file, encoding, flush or publication failure,
/// including an existing destination.
fn publish(
  path: &Path,
  encode: impl FnOnce(&mut BufWriter<File>) -> Result<(), Failure>,
) -> Result<(), Failure> {
  let temporary = path.with_added_extension("partial");
  if let Some(parent) = path
    .parent()
    .filter(|directory| !directory.as_os_str().is_empty())
  {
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

/// The recorder publishes summary.json last. A checkpoint can exist long
/// before the session finishes. Break equal publication times by path.
///
/// # Arguments
/// - `root` - Directory containing local session folders.
///
/// # Returns
/// Directory of the most recently published session summary.
///
/// # Errors
/// Reports inaccessible entries, timestamp errors or a lack of completed
/// sessions.
fn latest(root: &Path) -> Result<PathBuf, Failure> {
  let entries = fs::read_dir(root)
    .map_err(|error| format!("cannot list {}: {error}", root.display()))?;
  let mut newest = None;
  for entry in entries {
    let entry = entry?;
    if !entry.file_type()?.is_dir() {
      continue;
    }
    let path = entry.path().join("summary.json");
    let metadata = match fs::metadata(&path) {
      Ok(metadata) if metadata.is_file() => metadata,
      Ok(_) => continue,
      Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
      Err(error) => return Err(format!("{}: {error}", path.display()).into()),
    };
    let candidate = (metadata.modified()?, entry.path());
    if newest.as_ref().is_none_or(|previous| &candidate > previous) {
      newest = Some(candidate);
    }
  }
  return newest.map(|(_, path)| path).ok_or_else(|| {
    format!("no finalized sessions in {}", root.display()).into()
  });
}

/// Keep the selected identity off the pipe carrying the report.
///
/// # Arguments
/// - `selector` - Explicit session directory or the special selector `latest`.
///
/// # Returns
/// A validated reader for the resolved local session.
///
/// # Errors
/// Reports lookup, file access or session validation failure.
fn open_session(selector: &str) -> Result<SessionReader, Failure> {
  let directory = if selector == "latest" {
    let root = env::var_os("LAMBDA_PROFILE_DIR")
      .map(PathBuf::from)
      .unwrap_or_else(|| PathBuf::from(".cache/lambda/profiles"));
    latest(&root)?
  } else {
    PathBuf::from(selector)
  };
  let reader = SessionReader::open(&directory)?;
  eprintln!(
    "session {} ({})",
    reader.summary().session.0,
    directory.display()
  );
  return Ok(reader);
}

/// Each command reads the same session selector.
///
/// # Arguments
/// - `name` - Subcommand name used on the command line.
/// - `description` - Help text describing this operation.
///
/// # Returns
/// A subcommand parser accepting a session path or `latest`.
fn command(name: &str, description: &str) -> ArgumentParser {
  return ArgumentParser::new(name)
    .with_description(description)
    .with_argument(
      Argument::new("session")
        .as_positional()
        .is_required(true)
        .with_description("Session directory or latest"),
    );
}

/// Describe the command line switch for machine-readable output.
///
/// # Returns
/// The argument definition used by the command parser.
fn machine_output() -> Argument {
  return Argument::new("--json")
    .with_type(ArgumentType::Boolean)
    .with_description("Write machine-readable JSON to standard output");
}

/// Convert whole units exactly, rejecting overflow before opening a session.
///
/// # Arguments
/// - `options` - Parsed export options containing both time bounds.
///
/// # Returns
/// The requested half-open interval in session nanoseconds.
///
/// # Errors
/// Rejects missing bounds, unsupported time units, invalid numbers or
/// conversion overflow.
fn export_range(options: &ParsedArgs) -> Result<Range<u64>, ArgsError> {
  let timestamp = |name: &str| {
    let value = options
      .get_string(name)
      .ok_or_else(|| ArgsError::MissingRequired(name.to_owned()))?;
    let digits =
      value.trim_end_matches(|letter: char| letter.is_ascii_alphabetic());
    let scale = match &value[digits.len()..] {
      "s" => Some(1_000_000_000),
      "ms" => Some(1_000_000),
      "us" => Some(1_000),
      "ns" => Some(1),
      _ => None,
    };
    return digits
      .parse::<u64>()
      .ok()
      .zip(scale)
      .and_then(|(amount, scale)| amount.checked_mul(scale))
      .ok_or_else(|| ArgsError::InvalidValue {
        name: name.to_owned(),
        expected: "whole session time in s, ms, us or ns (e.g. 42s)".into(),
        value,
      });
  };
  return Ok(timestamp("--from")?..timestamp("--to")?);
}

/// Lambda's argument parser consumes positional values after the terminator.
/// Keep option values together before forwarding bare session paths.
///
/// # Arguments
/// - `arguments` - Command line including the executable name.
///
/// # Returns
/// The selected subcommand and parsed option and positional values.
///
/// # Errors
/// Reports help requests, missing commands or values and malformed arguments.
fn parse(arguments: Vec<String>) -> Result<ParsedArgs, ArgsError> {
  let summary = command("summary", "Show a session directory or latest run.")
    .with_argument(machine_output());

  let baseline = command("baseline", "Save a portable performance baseline.")
    .with_argument(
      Argument::new("--out")
        .is_required(true)
        .with_description("New baseline file"),
    );

  let compare = command("compare", "Compare a session to a saved baseline.")
    .with_argument(
      Argument::new("reference")
        .as_positional()
        .is_required(true)
        .with_description("Portable baseline file"),
    )
    .with_argument(
      Argument::new("--strict")
        .with_type(ArgumentType::Boolean)
        .with_description("Reject missing or incompatible measurements"),
    )
    .with_argument(machine_output());

  let export =
    command("export", "Write a Chrome trace for a session interval.")
      .with_argument(
        Argument::new("--from")
          .is_required(true)
          .with_description("Inclusive start in s, ms, us or ns (e.g. 42s)"),
      )
      .with_argument(
        Argument::new("--to")
          .is_required(true)
          .with_description("Exclusive end in s, ms, us or ns (e.g. 49s)"),
      )
      .with_argument(
        Argument::new("--out")
          .is_required(true)
          .with_description("New trace file"),
      );

  let parser = ArgumentParser::new("lambda-profile")
    .with_description("Inspect saved Lambda profiling sessions.")
    .with_subcommand(summary)
    .with_subcommand(baseline)
    .with_subcommand(compare)
    .with_subcommand(export);

  let mut tokens = arguments.into_iter();
  let mut options: Vec<_> = tokens.by_ref().take(2).collect();
  let mut positional = Vec::new();
  while let Some(token) = tokens.next() {
    if token == "--" {
      positional.extend(tokens);
      break;
    } else if matches!(token.as_str(), "--out" | "--from" | "--to") {
      let value = tokens
        .next()
        .filter(|value| !value.starts_with('-'))
        .ok_or_else(|| ArgsError::MissingValue(token.clone()))?;
      options.push(format!("{token}={value}"));
    } else if token.starts_with('-') {
      options.push(token);
    } else {
      positional.push(token);
    }
  }

  options.push("--".to_owned());
  options.extend(positional);

  let parsed = parser.parse(&options)?;
  if parsed.subcommand().is_none() {
    return Err(ArgsError::MissingRequired("command (try --help)".into()));
  }

  return Ok(parsed);
}

/// Parse errors are usage failures. Opening, decoding and writing a report
/// are execution failures and keep their originating path where available.
///
/// # Returns
/// Success for help or a completed command, status 2 for invalid usage or
/// failure for an incompatible strict comparison.
///
/// # Errors
/// Propagates argument decoding, session access, analysis, export and output
/// failures.
fn run() -> Result<ExitCode, Failure> {
  let arguments = env::args_os()
    .map(|token| token.into_string())
    .collect::<Result<Vec<_>, _>>()
    .map_err(|token| format!("invalid UTF-8 argument {token:?}"))?;
  let mut output = io::stdout().lock();
  let parsed = match parse(arguments) {
    Ok(parsed) => parsed,
    Err(ArgsError::HelpRequested(usage)) => {
      write!(output, "{usage}")?;
      return Ok(ExitCode::SUCCESS);
    }
    Err(error) => {
      eprintln!("lambda-profile: {error}");
      return Ok(ExitCode::from(2));
    }
  };

  let Some((command, options)) = parsed.subcommand() else {
    return Err("expected a profiling command".into());
  };
  let selector = options.get_string("session").ok_or("missing session")?;

  if command == "export" {
    let range = match export_range(options) {
      Ok(range) => range,
      Err(error) => {
        eprintln!("lambda-profile: {error}");
        return Ok(ExitCode::from(2));
      }
    };
    let reader = open_session(&selector)?;
    let file = options.get_string("--out").ok_or("missing destination")?;
    publish(Path::new(&file), |writer| {
      reader.export_trace(range, writer)?;
      return Ok(());
    })?;
    return Ok(ExitCode::SUCCESS);
  }

  let reader = open_session(&selector)?;
  let machine = options.get_bool("--json").unwrap_or(false);
  match command {
    "summary" => summary::write_report(reader.summary(), machine, &mut output)?,
    "baseline" => {
      let file = options.get_string("--out").ok_or("missing destination")?;
      comparison::save(&reader, Path::new(&file))?;
    }
    "compare" => {
      let path = options.get_string("reference").ok_or("missing reference")?;
      let valid =
        comparison::compare(&reader, Path::new(&path), machine, &mut output)?;
      if !valid && options.get_bool("--strict").unwrap_or(false) {
        output.flush()?;
        return Ok(ExitCode::FAILURE);
      }
    }
    _ => return Err("unknown command".into()),
  }

  output.flush()?;
  return Ok(ExitCode::SUCCESS);
}

/// Dispatch an offline profiling command and report failures.
///
/// # Returns
/// The process status for success, invalid syntax or command failure.
fn main() -> ExitCode {
  return match run() {
    Ok(status) => status,
    Err(error) => {
      eprintln!("lambda-profile: {error}");
      ExitCode::FAILURE
    }
  };
}
