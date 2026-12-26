//! Check downstream feature resolution outside Lambda's workspace.

use std::{
  fs,
  path::Path,
  process::{
    Command,
    Output,
  },
};

/// Runs Cargo in the isolated workspace using only cached dependencies.
///
/// # Arguments
/// - `directory` - Staged fixture with its own lockfile and target directory.
/// - `feature` - Consumer feature, or an empty string for disabled text.
/// - `arguments` - Cargo subcommand and its options.
///
/// # Returns
/// Captured status and diagnostics, including expected compilation failures.
///
/// # Panics
/// Fails if Cargo cannot start.
fn cargo(directory: &Path, feature: &str, arguments: &[&str]) -> Output {
  let mut command = Command::new(env!("CARGO"));
  command
    .current_dir(directory)
    .args(arguments)
    .args(["--offline", "--color", "never"])
    .env("CARGO_TARGET_DIR", directory.join("target"));

  if !feature.is_empty() {
    command.args(["--features", feature]);
  }

  return command.output().expect("start the consumer build");
}

/// Verifies public feature boundaries with the workspace's cached versions.
///
/// Stage the sample beside the crate's build outputs to avoid writing into
/// the test sources. Stage the fonts as application-owned assets.
/// Seed the consumer from the workspace lockfile so every configuration
/// uses the same cached dependencies without contacting the registry.
///
/// # Panics
/// Fails if staging, resolution or execution fails, if profiling is enabled,
/// or if a negative build fails for an unrelated reason.
#[test]
fn downstream_feature_boundaries() {
  let root = Path::new(env!("CARGO_MANIFEST_DIR"));
  let source = root.join("tests/text_features");
  let directory = root.join("target/text_features");
  fs::create_dir_all(directory.join("overlay")).unwrap();

  let fonts = directory.join("fonts");
  fs::create_dir_all(&fonts).unwrap();
  for name in ["latin-variable.ttf", "latin-bold.ttf", "arabic.ttf"] {
    fs::copy(
      Path::new(font_fixture_path!("")).join(name),
      fonts.join(name),
    )
    .unwrap();
  }

  for file in [
    "Cargo.toml",
    "consumer.rs",
    "unavailable.rs",
    "overlay/Cargo.toml",
    "overlay/lib.rs",
  ] {
    fs::copy(source.join(file), directory.join(file)).unwrap();
  }
  fs::copy(root.join("../../Cargo.lock"), directory.join("Cargo.lock"))
    .unwrap();

  for (spec, heading, output) in [
    ("text-rendering", "#### Example", "example.rs"),
    ("viewport-and-scissor", "### Behavior", "panel.rs"),
  ] {
    let path = root.join(format!("../../docs/specs/rendering/{spec}.md"));
    let specification = fs::read_to_string(path).unwrap();
    let (_, section) =
      specification.split_once(heading).expect("example section");
    let (_, code) = section.split_once("```rust").expect("Rust example");
    let (example, _) = code.split_once("```").expect("end of example");
    fs::write(directory.join(output), example).unwrap();
  }

  for feature in ["", "layout", "typed", "complete", "unified"] {
    let tree = cargo(&directory, feature, &["tree", "--format", "{p} {f}"]);
    assert!(tree.status.success(), "{tree:?}");
    let graph = String::from_utf8(tree.stdout).unwrap();
    assert!(!graph.contains("lambda-rs-profiler"), "{feature}: {graph}");
    assert!(!graph.contains("profiling-"), "{feature}: {graph}");

    let consumer = cargo(&directory, feature, &["run", "--bin", "consumer"]);
    assert!(consumer.status.success(), "{feature}: {consumer:?}");

    let expected: &[&str] = match feature {
      "" => &["lambda::text", "lambda::render::text", "DrawText"],
      "layout" => &["lambda::render::text", "DrawText", "build_markup"],
      "typed" => &["build_markup"],
      _ => continue,
    };
    let negative =
      cargo(&directory, feature, &["build", "--bin", "unavailable"]);
    assert!(!negative.status.success(), "{feature}: unexpected success");
    let diagnostics = String::from_utf8(negative.stderr).unwrap();
    let errors: Vec<_> = diagnostics
      .lines()
      .filter(|line| line.starts_with("error["))
      .collect();
    assert_eq!(errors.len(), expected.len(), "{feature}: {diagnostics}");

    for item in expected {
      assert!(
        errors.iter().any(|error| {
          (error.starts_with("error[E0432]")
            || error.starts_with("error[E0599]"))
            && error.contains(&format!("`{item}`"))
        }),
        "{feature}: expected a missing {item} in {diagnostics}"
      );
    }
  }
}
