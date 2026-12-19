//! All probe state belongs to the registered thread. No global lock, name
//! lookup or allocation is needed when entering or leaving an operation.

use std::{
  cell::RefCell,
  collections::HashSet,
  thread,
  time::Instant,
};

use lambda_profiler::{
  recording::{
    Event,
    ManualConfig,
    ManualSession,
    Payload,
    Producer,
  },
  Aggregation,
  MetricDefinition,
  MetricId,
  MetricKind,
  ScopeId,
  SessionId,
  Stream,
  Timestamp,
};

use super::{
  translate,
  CounterAggregation,
  Profiler,
  ProfilerBuilder,
  ProfilerError,
};

/// Build the initial dictionary before any measured application work.
pub(super) fn build(
  builder: ProfilerBuilder,
) -> Result<Profiler, ProfilerError> {
  let mut config = ManualConfig::default();
  if let Some(directory) = builder.directory {
    if directory.as_os_str().is_empty() {
      return Err(ProfilerError::Invalid("empty profile directory".into()));
    }
    config.directory = directory;
  }
  if builder.counters.len() > 65_536 {
    return Err(ProfilerError::Invalid(
      "at most 65536 counters are supported".into(),
    ));
  }
  let mut names = HashSet::new();
  for (name, unit, rule) in builder.counters {
    if name.trim().is_empty()
      || name.len() > 256
      || unit.trim().is_empty()
      || unit.len() > 256
    {
      return Err(ProfilerError::Invalid(
        "use nonempty counter names and units up to 256 bytes".into(),
      ));
    }
    if !names.insert(name.clone()) {
      return Err(ProfilerError::Invalid(format!(
        "counter {name} has multiple definitions"
      )));
    }
    config.metrics.push(MetricDefinition {
      id: MetricId(config.metrics.len() as u32 + 1),
      key: name,
      unit,
      stream: Stream::Application,
      kind: MetricKind::Counter,
      aggregation: match rule {
        CounterAggregation::Last => Aggregation::Last,
        CounterAggregation::Sum => Aggregation::Sum,
        CounterAggregation::Maximum => Aggregation::Maximum,
        CounterAggregation::Count => Aggregation::Count,
      },
    });
  }
  return Ok(Profiler { config });
}

/// Identity retained by the guard across early returns and session changes.
pub(super) struct Token {
  session: SessionId,
  scope: ScopeId,
}

struct OpenScope {
  label: &'static str,
  identity: ScopeId,
  start: Timestamp,
  children: u32,
}

struct State {
  session: SessionId,
  origin: Instant,
  producer: Producer,
  stack: Vec<OpenScope>,
  next: u64,
}

thread_local! {
  static CURRENT: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Allocate the bounded stack during thread registration.
pub(super) fn attach(session: &ManualSession) -> Result<(), ProfilerError> {
  let name = thread::current();
  let producer = session
    .register(name.name().unwrap_or("application"))
    .map_err(translate)?;
  CURRENT.replace(Some(State {
    session: session.id(),
    origin: session.origin(),
    producer,
    stack: Vec::with_capacity(128),
    next: 1,
  }));
  return Ok(());
}

/// Unfinished guards cannot provide valid durations. Account for them before
/// the recorder closes admission, then retire the producer.
pub(super) fn detach() {
  if let Some(mut state) = CURRENT.take() {
    let time = state.now();
    state.abandon(0, time);
  }
}

/// An inactive thread must skip even the evaluation of probe arguments.
pub(super) fn enabled() -> bool {
  return CURRENT
    .try_with(|current| {
      return current.try_borrow().is_ok_and(|state| state.is_some());
    })
    .unwrap_or(false);
}

/// A thread in teardown or already inside a probe cannot record recursively.
fn with_state<ResultValue>(
  operation: impl FnOnce(&mut State) -> ResultValue,
) -> Option<ResultValue> {
  return CURRENT
    .try_with(|current| {
      let mut state = current.try_borrow_mut().ok()?;
      return state.as_mut().map(operation);
    })
    .ok()
    .flatten();
}

impl State {
  fn now(&self) -> Timestamp {
    return Timestamp(self.origin.elapsed().as_nanos() as u64);
  }

  /// The recorder accounts for rejected writes in its loss report.
  fn emit(&mut self, label: &'static str, time: Timestamp, payload: Payload) {
    let _ = self.producer.record_named(Event {
      metric: label,
      stream: Stream::Application,
      frame: None,
      time,
      payload,
    });
  }

  /// A manually dropped outer guard invalidates its unfinished children.
  fn abandon(&mut self, index: usize, time: Timestamp) {
    for _ in self.stack.drain(index..) {
      self.producer.report_loss(Stream::Application, time);
    }
  }
}

/// Publish one instantaneous probe on the current thread.
pub(super) fn sample(label: &'static str, value: Option<f64>) {
  with_state(|state| {
    let payload = value.map_or(Payload::Marker, Payload::Counter);
    state.emit(label, state.now(), payload);
  });
}

/// Reserve one entry without growing the preallocated stack.
pub(super) fn enter(label: &'static str) -> Option<Token> {
  return with_state(|state| {
    let start = state.now();
    if let Some(parent) = state.stack.last_mut() {
      parent.children = parent.children.saturating_add(1);
    }
    if state.stack.len() == state.stack.capacity() {
      state.producer.report_loss(Stream::Application, start);
      return None;
    }
    let identity = ScopeId(state.next);
    state.next += 1;
    state.stack.push(OpenScope {
      label,
      identity,
      start,
      children: 0,
    });
    return Some(Token {
      session: state.session,
      scope: identity,
    });
  })
  .flatten();
}

/// Complete only a scope owned by this registration and session.
pub(super) fn exit(token: Token) {
  with_state(|state| {
    if state.session != token.session {
      return;
    }
    let time = state.now();
    if state.stack.last().map(|scope| scope.identity) != Some(token.scope) {
      if let Some(index) = state
        .stack
        .iter()
        .position(|scope| scope.identity == token.scope)
      {
        state.abandon(index, time);
      }
      return;
    }
    if let Some(scope) = state.stack.pop() {
      state.emit(
        scope.label,
        time,
        Payload::Scope {
          id: scope.identity,
          parent: state.stack.last().map(|parent| parent.identity),
          start: scope.start,
          child_count: scope.children,
        },
      );
    }
  });
}
