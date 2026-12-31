//! Opt-in release benchmark for the actual finishing operation.

#[path = "../../tests/support/export_benchmark.rs"]
mod support;

use std::{
  hint::black_box,
  time::Instant,
};

use support::{
  run_samples,
  save_proof,
  Case,
};

use super::*;

/// Exercise `Window::finish` with fresh logical inputs for each timed call.
/// The unchanged host event allocation is reused outside the timed region.
///
/// # Panics
/// If a fixture or selected result differs from the expected workload.
#[test]
#[ignore = "opt-in release performance measurement"]
fn benchmark_finish() {
  let case = Case::from_environment();
  let range = case.range();
  let devices = case.devices();
  let expected = case.expected(&devices);
  let template: BTreeMap<_, _> = devices
    .iter()
    .map(|device| {
      let key = (
        device["submission"].as_u64().unwrap(),
        1,
        device["draw"].as_u64().map(|draw| draw as u32),
      );
      (key, device.clone())
    })
    .collect();
  let mut events: Vec<_> = (0..case.events)
    .map(|index| Selected {
      start: (index as u64 + 1) * 1000,
      order: u64::MAX,
      event: case.event(index),
    })
    .collect();

  // A carried counter is appended after legacy membership is resolved.
  let carried = json!({"ph": "C", "name": "state", "tid": 1, "ts": 0,
    "lambda": {"metric": 5, "frame": null}, "args": {"value": 1}});
  let mut finish = |save: bool| {
    let mut window = Window {
      events: std::mem::take(&mut events),
      passes: template.clone(),
      ..Window::default()
    };
    if !case.complete() {
      window.carried.insert((1, 5), (0, carried.clone()));
    }
    let before = Instant::now();
    black_box(&mut window)
      .finish(black_box(&range), black_box(case.complete()));
    let elapsed = before.elapsed().as_nanos();
    black_box(&window);
    assert_eq!(
      window.events.len(),
      case.events + usize::from(!case.complete())
    );
    assert!(window
      .passes
      .keys()
      .map(|key| key.0)
      .eq(expected.iter().copied()));
    if save {
      let proof = json!({"events": window.events.iter().map(|entry| &entry.event).collect::<Vec<_>>(),
        "devices": window.passes.values().collect::<Vec<_>>()});
      save_proof(&serde_json::to_vec(&proof).unwrap());
    }
    if !case.complete() {
      assert_eq!(
        window.events.remove(0).event["lambda"]["carried_from_ns"],
        0
      );
    }
    // The remaining markers started in chronological order and retain that
    // order. Reset the input by moving the allocation into the next window.
    events = window.events;
    return elapsed;
  };
  finish(true);
  run_samples(case.counts(&devices), |repeats| {
    return (0..repeats).map(|_| finish(false)).sum();
  });
}
