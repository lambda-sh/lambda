//! Verify the files visible to a parent process after native work exits.

use std::{
  env,
  fs,
  process::Command,
};

use lambda::profiling::{
  SessionReader,
  SnapshotWindow,
};

/// Exercise only native APIs. Repeated setup must share one session, even
/// when the application never runs a window or calls the profiler.
///
/// # Panics
/// If a valid world cannot be constructed or a decoder accepts empty data.
fn native_work() {
  for _ in 0..2 {
    #[cfg(all(feature = "physics-2d", feature = "profiling-physics"))]
    lambda::physics::PhysicsWorld2DBuilder::new()
      .build()
      .unwrap()
      .step();

    #[cfg(all(
      feature = "audio-sound-buffer-wav",
      feature = "profiling-audio"
    ))]
    assert!(lambda::audio::SoundBuffer::from_wav_bytes(&[]).is_err());
  }
}

/// A normal process exit must finish one session, including the final rolling
/// window. Bad launch settings must preserve the application's own results.
///
/// # Panics
/// Fails if the child process, session files or enabled scopes disagree.
#[test]
fn native_exit() {
  const CHILD: &str = "LAMBDA_TEST_NATIVE_EXIT";
  if env::var_os(CHILD).is_some() {
    native_work();
    return;
  }

  for mode in ["manual", "rolling", "off", "invalid"] {
    let root = env::temp_dir()
      .join(format!("lambda-standalone-{}-{mode}", std::process::id()));
    let output = Command::new(env::current_exe().unwrap())
      .args([
        "--exact",
        "profiling::standalone::native_exit",
        "--nocapture",
      ])
      .env(CHILD, "1")
      .env("LAMBDA_PROFILE_DIR", &root)
      .env_remove("LAMBDA_PROFILE_DETAIL")
      .env("LAMBDA_PROFILE", mode)
      .output()
      .unwrap();
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(
      output.status.success()
        && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
      "{mode}: {output:?}"
    );
    assert_eq!(
      errors.matches("unknown LAMBDA_PROFILE").count(),
      usize::from(mode == "invalid")
    );
    if matches!(mode, "off" | "invalid") {
      assert!(!root.exists());
      continue;
    }

    assert!(
      root.is_dir(),
      "{mode}: no session after normal exit. {errors}"
    );
    let mut sessions = fs::read_dir(&root).unwrap();
    let path = sessions.next().unwrap().unwrap().path();
    assert!(sessions.next().is_none());
    let snapshot = SessionReader::open(&path).unwrap().snapshot();
    let trace = if mode == "rolling" {
      let mut captures = fs::read_dir(path.join("captures")).unwrap();
      let window = captures.next().unwrap().unwrap().path();
      assert!(captures.next().is_none());
      window.join("trace.json")
    } else {
      path.join("trace.json")
    };
    let saved: serde_json::Value =
      serde_json::from_slice(&fs::read(trace).unwrap()).unwrap();
    assert_eq!(saved["lambda"]["gaps"], serde_json::json!([]));
    let expected_scopes = [
      #[cfg(all(feature = "physics-2d", feature = "profiling-physics"))]
      "physics.step",
      #[cfg(all(
        feature = "audio-sound-buffer-wav",
        feature = "profiling-audio"
      ))]
      "audio.decode_wav",
    ];

    for name in expected_scopes {
      let scope = snapshot.scope(name, SnapshotWindow::Cumulative).unwrap();
      assert_eq!(scope.count, 2);
      let events = saved["traceEvents"].as_array().unwrap();
      assert_eq!(
        events.iter().filter(|event| event["name"] == name).count(),
        2
      );
    }
    fs::remove_dir_all(root).unwrap();
  }
  return;
}
