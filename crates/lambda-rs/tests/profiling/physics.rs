//! Physics probes must leave both simulation state and queued events intact.

use std::{
  fs,
  process::Command,
  time::Duration,
};

use lambda::{
  physics::{
    Collider2DBuilder,
    CollisionEventKind,
    PhysicsWorld2DBuilder,
    RigidBody2DBuilder,
    RigidBodyType,
  },
  profiling::{
    CounterAggregation,
    ProfileStream,
    ProfilerBuilder,
    SnapshotWindow,
  },
  time::FixedStepSchedulerBuilder,
};
use serde_json::Value;

/// Compare unordered pairs within their own world, then retain the ordered
/// transitions and the exact positions and velocities for comparison.
#[derive(Debug, PartialEq)]
struct Observations {
  /// Body positions recorded in simulation order for comparison.
  positions: Vec<[f32; 2]>,
  /// Body velocities collected alongside the position samples.
  velocities: Vec<[f32; 2]>,
  /// Collision transitions in the order delivered to the application.
  transitions: Vec<CollisionEventKind>,
}

/// Leave the contact unread until after separation. A second drain in the
/// profiler would silently remove one or both events from the application.
///
/// # Arguments
/// - `scheduled` - Use a bounded clock instead of four direct steps.
///
/// # Returns
/// Body positions, velocities and delivered collision transitions in simulation
/// order.
///
/// # Panics
/// If world setup or simulation fails, a query misses or the collision stream
/// differs.
fn simulate(scheduled: bool) -> Observations {
  let mut world = PhysicsWorld2DBuilder::new()
    .with_gravity(0.0, 0.0)
    .with_substeps(4)
    .build()
    .unwrap();
  let floor = RigidBody2DBuilder::new(RigidBodyType::Static)
    .with_position(0.0, -1.0)
    .build(&mut world)
    .unwrap();
  Collider2DBuilder::rectangle(10.0, 0.5)
    .build(&mut world, floor)
    .unwrap();

  let ball = RigidBody2DBuilder::new(RigidBodyType::Dynamic)
    .build(&mut world)
    .unwrap();
  Collider2DBuilder::circle(0.5)
    .build(&mut world, ball)
    .unwrap();

  let mut positions = Vec::new();
  let mut velocities = Vec::new();
  let interval = Duration::try_from_secs_f32(world.timestep_seconds()).unwrap();
  let mut advance = || {
    let step = positions.len();
    if step == 1 {
      ball.set_position(&mut world, 0.0, 4.0).unwrap();
      ball.set_velocity(&mut world, 1.0, 0.0).unwrap();
    }
    world.step();
    let position = ball.position(&world).unwrap();
    positions.push(position);
    velocities.push(ball.velocity(&world).unwrap());
    assert!(world.query_point(position).contains(&ball));
    assert!(world.query_aabb([20.0, 20.0], [21.0, 21.0]).is_empty());
    assert!(world.raycast([0.0, 8.0], [0.0, -1.0], 12.0).is_some());
  };

  if scheduled {
    let mut clock = FixedStepSchedulerBuilder::new(interval).build().unwrap();
    let report = clock
      .advance(interval * 10, |_| {
        advance();
        return Ok::<_, ()>(());
      })
      .unwrap();
    assert_eq!(report.completed, 4);
    assert_eq!(report.dropped, interval * 6);
    clock
      .advance(Duration::ZERO, |_| -> Result<(), ()> {
        panic!("idle frame stepped");
      })
      .unwrap();
  } else {
    for _ in 0..4 {
      advance();
    }
  }

  // Validation exits also close the query guard.
  assert!(world.raycast([0.0, 0.0], [0.0, 0.0], 2.0).is_none());

  let transitions = world
    .collision_events()
    .map(|event| {
      assert!(
        (event.body_a == floor && event.body_b == ball)
          || (event.body_a == ball && event.body_b == floor)
      );
      return event.kind;
    })
    .collect();
  assert_eq!(world.collision_events().count(), 0);

  return Observations {
    positions,
    velocities,
    transitions,
  };
}

/// Isolate the process-wide recording slot from other integration tests.
#[test]
fn physics_preserves_delivery() {
  const CHILD: &str = "LAMBDA_TEST_PHYSICS_RECORDING";
  if std::env::var_os(CHILD).is_none() {
    let output = Command::new(std::env::current_exe().unwrap())
      .args([
        "--exact",
        "profiling::physics::physics_preserves_delivery",
        "--nocapture",
      ])
      .env(CHILD, "1")
      .output()
      .unwrap();
    assert!(
      output.status.success()
        && String::from_utf8_lossy(&output.stdout)
          .contains("verified physics delivery"),
      "{output:?}"
    );
    return;
  }

  let root =
    std::env::temp_dir().join(format!("lambda-physics-{}", std::process::id()));
  let reference = simulate(false);
  assert_eq!(simulate(true), reference);
  assert_eq!(
    reference.transitions,
    [CollisionEventKind::Started, CollisionEventKind::Ended]
  );
  assert!(ProfilerBuilder::new()
    .with_counter("physics.steps", "count", CounterAggregation::Sum)
    .build()
    .is_err());

  for (enabled, detailed) in [
    (false, false),
    (true, false),
    #[cfg(feature = "profiling-physics-detail")]
    (true, true),
  ] {
    let stream = if enabled {
      ProfileStream::Physics
    } else {
      ProfileStream::Application
    };
    let mut builder = ProfilerBuilder::new()
      .with_streams(&[stream])
      .with_output_directory(&root);
    if detailed {
      builder = builder.with_detail(&[stream]);
    }
    let profiler = builder.build().unwrap();
    let recording = profiler.start().unwrap();
    assert_eq!(simulate(true), reference);
    let directory = recording.stop().unwrap().wait().unwrap();
    let trace: Value = serde_json::from_reader(
      fs::File::open(directory.join("trace.json")).unwrap(),
    )
    .unwrap();
    let events = trace["traceEvents"].as_array().unwrap();
    let named = |name: &str| {
      events
        .iter()
        .filter(|event| event["name"] == name)
        .collect::<Vec<_>>()
    };
    let snapshot = profiler.snapshot().unwrap();
    let window = SnapshotWindow::Cumulative;
    assert_eq!(snapshot.dropped(ProfileStream::Physics), 0);
    if !enabled {
      assert!(!events.iter().any(|event| event["name"]
        .as_str()
        .is_some_and(|name| name.starts_with("physics."))));
      assert!(snapshot.counter("physics.steps", window).is_none());
      continue;
    }
    for (key, expected) in [
      ("physics.steps", 4.0),
      ("physics.bodies", 2.0),
      ("physics.collisions", 2.0),
    ] {
      let counter = snapshot.counter(key, window).unwrap();
      assert_eq!(counter.samples, 4);
      assert_eq!(counter.value, expected);
    }
    let collisions: Vec<_> = named("physics.collisions")
      .iter()
      .map(|event| event["args"]["value"].as_f64().unwrap())
      .collect();
    assert_eq!(collisions, [1.0, 1.0, 0.0, 0.0]);
    assert_eq!(named("physics.step").len(), 4);
    let substeps = named("physics.substep");
    assert_eq!(substeps.len(), if detailed { 16 } else { 0 });
    for step in named("physics.step") {
      assert_eq!(
        substeps
          .iter()
          .filter(|child| child["lambda"]["parent"] == step["lambda"]["scope"])
          .count(),
        if detailed { 4 } else { 0 }
      );
    }
    for (query, count) in [
      ("physics.query_point", 4),
      ("physics.query_aabb", 4),
      ("physics.raycast", 5),
    ] {
      assert_eq!(named(query).len(), if detailed { count } else { 0 });
    }
  }
  fs::remove_dir_all(root).unwrap();
  println!("verified physics delivery");
}
