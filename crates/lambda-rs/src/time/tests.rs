//! Exact accounting, validation order and failure boundaries.
use super::*;

/// Check builder precedence, positive settings and the final override.
#[test]
fn validates_final_settings_in_order() {
  for limit in [0, 1] {
    assert_eq!(
      FixedStepSchedulerBuilder::new(Duration::ZERO)
        .with_max_ticks_per_update(limit)
        .build()
        .unwrap_err(),
      FixedStepConfigError::ZeroInterval
    );
  }
  let interval = Duration::from_millis(20);
  assert_eq!(
    FixedStepSchedulerBuilder::new(interval)
      .with_max_ticks_per_update(0)
      .build()
      .unwrap_err(),
    FixedStepConfigError::ZeroTickLimit
  );
  let clock = FixedStepSchedulerBuilder::new(interval)
    .with_max_ticks_per_update(0)
    .with_max_ticks_per_update(1)
    .build()
    .unwrap();
  assert_eq!(clock.interval(), interval);
}

/// Confirm that idle advances preserve partial ticks and stalls are bounded.
#[test]
fn exact_boundaries_and_default_limit() {
  let interval = Duration::from_millis(20);
  let mut clock = FixedStepSchedulerBuilder::new(interval).build().unwrap();
  for (elapsed, count, remainder, dropped) in
    [(0, 0, 0, 0), (205, 4, 5, 120), (0, 0, 5, 0), (15, 1, 0, 0)]
  {
    let report = clock
      .advance(Duration::from_millis(elapsed), |step| {
        assert_eq!(step, interval);
        return Ok::<_, ()>(());
      })
      .unwrap();
    assert_eq!(
      report,
      FixedStepReport {
        started: count,
        completed: count,
        retained: Duration::ZERO,
        remainder: Duration::from_millis(remainder),
        dropped: Duration::from_millis(dropped),
      }
    );
  }
}

/// Verify full-width division and atomic rejection before any callback.
#[test]
fn overflow_preserves_wide_backlog() {
  let interval = Duration::from_nanos(1);
  let mut clock = FixedStepSchedulerBuilder::new(interval)
    .with_max_ticks_per_update(1)
    .with_retention(TickRetention::KeepAll)
    .build()
    .unwrap();
  let mut calls = 0;
  let mut record = |_| {
    calls += 1;
    return Ok::<_, ()>(());
  };
  let first = clock.advance(Duration::MAX, &mut record).unwrap();
  assert_eq!(first.started, 1);
  assert_eq!(first.retained, Duration::MAX - interval);

  let elapsed = interval * 2;
  assert_eq!(
    clock.advance(elapsed, &mut record),
    Err(FixedStepError::TimeOverflow {
      pending: first.retained,
      elapsed
    })
  );
  let next = clock.advance(Duration::ZERO, &mut record).unwrap();
  assert_eq!(next.retained, first.retained - interval);
  assert_eq!(calls, 2);
}

/// A failed second tick has already mutated state and must never replay.
#[test]
fn charges_failed_ticks_before_retaining_unstarted_work() {
  let interval = Duration::from_secs(1);
  for (policy, kept) in [
    (TickRetention::Discard, 0),
    (TickRetention::KeepUpTo(0), 0),
    (TickRetention::KeepUpTo(1), 1),
    (TickRetention::KeepAll, 2),
  ] {
    let mut clock = FixedStepSchedulerBuilder::new(interval)
      .with_retention(policy)
      .build()
      .unwrap();
    let mut mutations = 0;
    let error = clock
      .advance(interval * 4, |_| {
        mutations += 1;
        if mutations == 2 {
          return Err(std::io::Error::other("step failed"));
        }
        return Ok(());
      })
      .unwrap_err();
    assert_eq!(error.source().unwrap().to_string(), "step failed");
    assert!(error.to_string().contains("tick 2"));
    let FixedStepError::Tick { report, .. } = error else {
      panic!("expected callback failure");
    };
    assert_eq!(
      report,
      FixedStepReport {
        started: 2,
        completed: 1,
        retained: interval * kept,
        remainder: Duration::ZERO,
        dropped: interval * (2 - kept),
      }
    );
    assert_eq!(mutations, 2);

    let drained = clock.advance(Duration::ZERO, |_| Ok::<_, ()>(())).unwrap();
    assert_eq!(drained.started, kept);
  }
}

/// Compare every report to repeated subtraction over sustained overload,
/// intermittent failures, catch-up without elapsed time and uneven frames.
#[test]
fn agrees_with_subtraction_model() {
  let interval = Duration::from_millis(20);
  for (policy, maximum) in [
    (TickRetention::Discard, 0),
    (TickRetention::KeepUpTo(0), 0),
    (TickRetention::KeepUpTo(2), 2),
    (TickRetention::KeepAll, usize::MAX),
  ] {
    let mut clock = FixedStepSchedulerBuilder::new(interval)
      .with_retention(policy)
      .build()
      .unwrap();
    let mut pending = Duration::ZERO;
    let frames = [205, 20, 17, 0, 3, 9, 51]
      .into_iter()
      .chain([205; 100])
      .chain([0; 300]);

    for (index, millis) in frames.enumerate() {
      let elapsed = Duration::from_millis(millis);
      let total = pending + elapsed;
      let fail_second = index % 7 == 3;
      let mut expected = FixedStepReport::default();
      pending = total;
      while pending >= interval && expected.started < 4 {
        pending -= interval;
        expected.started += 1;
        if fail_second && expected.started == 2 {
          break;
        }
        expected.completed += 1;
      }

      let mut kept = 0;
      while pending >= interval {
        pending -= interval;
        if kept < maximum {
          expected.retained += interval;
          kept += 1;
        } else {
          expected.dropped += interval;
        }
      }
      expected.remainder = pending;
      pending += expected.retained;

      let mut calls = 0;
      let result = clock.advance(elapsed, |_| {
        calls += 1;
        if fail_second && calls == 2 {
          return Err(index);
        }
        return Ok(());
      });
      assert_eq!(calls, expected.started);
      let report = match result {
        Ok(report) => {
          assert_eq!(expected.completed, expected.started);
          report
        }
        Err(FixedStepError::Tick { source, report }) => {
          assert_eq!(source, index);
          assert_eq!(expected.completed + 1, expected.started);
          report
        }
        Err(error) => panic!("unexpected error: {error}"),
      };
      assert_eq!(report, expected, "{policy:?} frame {index}");
      assert_eq!(
        total,
        interval * report.started
          + report.dropped
          + report.retained
          + report.remainder
      );
    }
    assert!(pending < interval);
  }
}
