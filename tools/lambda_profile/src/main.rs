//! Read saved Lambda sessions without enabling the recorder or the engine.

#![allow(clippy::needless_return)]

mod summary;

use std::{
  env,
  error::Error,
  fs,
  io::{
    self,
    Write,
  },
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

/// The recorder publishes summary.json last. A checkpoint can exist long
/// before the session finishes. Break equal publication times by path.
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

/// Lambda's argument parser consumes positional values after the terminator.
/// Accept bare paths and a terminator for dash-prefixed paths.
fn parse(arguments: Vec<String>) -> Result<ParsedArgs, ArgsError> {
  let summary = ArgumentParser::new("summary")
    .with_description("Show a session directory or latest finalized run.")
    .with_argument(
      Argument::new("session")
        .as_positional()
        .is_required(true)
        .with_description("Session directory or latest"),
    )
    .with_argument(
      Argument::new("--json")
        .with_type(ArgumentType::Boolean)
        .with_description("Write machine-readable JSON to standard output"),
    );
  let parser = ArgumentParser::new("lambda-profile")
    .with_description("Inspect saved Lambda profiling sessions.")
    .with_subcommand(summary);
  let mut tokens = arguments.into_iter();
  let mut options: Vec<_> = tokens.by_ref().take(2).collect();
  let mut positional = Vec::new();
  while let Some(token) = tokens.next() {
    if token == "--" {
      positional.extend(tokens);
      break;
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
  let Some(("summary", options)) = parsed.subcommand() else {
    return Err("expected summary command".into());
  };
  let selector = options.get_string("session").ok_or("missing session")?;
  let reader = open_session(&selector)?;
  summary::write_report(
    reader.summary(),
    options.get_bool("--json").unwrap_or(false),
    &mut output,
  )?;
  output.flush()?;
  return Ok(ExitCode::SUCCESS);
}

fn main() -> ExitCode {
  return match run() {
    Ok(status) => status,
    Err(error) => {
      eprintln!("lambda-profile: {error}");
      ExitCode::FAILURE
    }
  };
}
