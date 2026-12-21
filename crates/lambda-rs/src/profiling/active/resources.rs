//! Account for logical engine storage at creation and final release.
//! A session intentionally excludes older resources and driver residency.

use super::{
  with_state,
  Aggregation,
  HashSet,
  ManualConfig,
  ManualSession,
  MetricDefinition,
  MetricId,
  MetricKind,
  Payload,
  ProfilerError,
  SessionId,
  State,
  Stream,
};

/// Index the fixed set of disjoint storage classes.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Kind {
  /// Logical storage owned by a buffer.
  Buffer,
  /// Storage of a texture outside the separately tracked attachment classes.
  Texture,
  /// Single-sample attachment receiving resolved color data.
  Resolve,
  /// Color attachment used for rendering.
  Color,
  /// Depth or depth-stencil attachment backing a target.
  Depth,
}

const KEYS: [&str; 5] = [
  "memory.logical.buffer_bytes",
  "memory.logical.texture_bytes",
  "memory.logical.resolve_bytes",
  "memory.logical.color_bytes",
  "memory.logical.depth_bytes",
];
const TOTAL: &str = "memory.logical.tracked_bytes";
const PARTIAL: &str = "memory.logical.partial";

/// Reserve byte gauges before producers begin. The coverage flag applies
/// even when no resource changes occur during the capture.
///
/// # Arguments
/// - `config` - Recorder configuration receiving resource gauges.
/// - `names` - Application counter names already reserved.
///
/// # Returns
/// Success after registering the resource gauges.
///
/// # Errors
/// Reports a duplicate name or exhausted metric dictionary.
pub(super) fn register(
  config: &mut ManualConfig,
  names: &HashSet<String>,
) -> Result<(), ProfilerError> {
  for key in KEYS.into_iter().chain([TOTAL, PARTIAL]) {
    if names.contains(key) || config.metrics.len() == 65_536 {
      return Err(ProfilerError::Invalid(format!(
        "reserve a free resource counter definition for {key}"
      )));
    }
    config.metrics.push(MetricDefinition {
      id: MetricId(config.metrics.len() as u32 + 1),
      key: key.into(),
      unit: if key == PARTIAL { "flag" } else { "bytes" }.into(),
      stream: Stream::Resources,
      kind: MetricKind::Counter,
      aggregation: Aggregation::Last,
    });
  }
  return Ok(());
}

/// Incremental totals require no per-frame enumeration or address registry.
#[derive(Default)]
pub(super) struct Totals {
  /// Live byte counts indexed by the corresponding resource class.
  classes: [u64; KEYS.len()],
  /// Combined bytes across the disjoint tracked classes.
  tracked: u64,
}

/// Coverage excludes objects created before activation or on other threads.
pub(super) fn begin() {
  with_state(|state| {
    state.emit(
      Stream::Resources,
      PARTIAL,
      state.now(),
      Payload::Counter(1.0),
    );
    state.emit(Stream::Resources, TOTAL, state.now(), Payload::Counter(0.0));
  });
}

/// Pair one retirement with a successful creation in the same recording.
#[derive(Debug)]
pub(crate) struct Charge {
  /// Recording credited with the allocation, checked again at release.
  session: SessionId,
  /// Resource class to debit when the last owner drops the backing.
  kind: Kind,
  /// Logical allocation size retained for the matching release.
  bytes: u64,
}

impl Charge {
  /// Compute the size only while the resource stream is active.
  ///
  /// # Arguments
  /// - `kind` - Resource class charged for this allocation.
  /// - `size` - Computes logical bytes, returning `None` for an invalid or
  ///   overflowing size.
  ///
  /// # Returns
  /// A lifetime charge, or `None` when inactive or the size or new balance
  /// cannot be represented.
  pub(crate) fn new(
    kind: Kind,
    size: impl FnOnce() -> Option<u64>,
  ) -> Option<Self> {
    if !ManualSession::is_reserved() {
      return None;
    }
    return with_state(|state| {
      let _ = state.owner.process_interval?;
      let Some(bytes) = size() else {
        state.producer.report_loss(Stream::Resources, state.now());
        return None;
      };
      let charge = Self {
        session: state.session,
        kind,
        bytes,
      };
      if !charge.update(state, true) {
        return None;
      }
      return Some(charge);
    })
    .flatten();
  }

  /// Emit absolute gauges so a later event can restore the latest value
  /// after buffer exhaustion. Never wrap a size or attribute a stale drop.
  ///
  /// # Arguments
  /// - `state` - Active recording state containing the per-class and total
  ///   gauges.
  /// - `created` - True to add this allocation, false to release it.
  ///
  /// # Returns
  /// True if both balances were updated, false after reporting arithmetic
  /// overflow or underflow.
  fn update(&self, state: &mut State, created: bool) -> bool {
    let index = self.kind as usize;
    let apply = |value: u64| {
      if created {
        return value.checked_add(self.bytes);
      }
      return value.checked_sub(self.bytes);
    };
    let time = state.now();
    let totals = &mut state.resources;
    let (Some(class), Some(tracked)) =
      (apply(totals.classes[index]), apply(totals.tracked))
    else {
      state.producer.report_loss(Stream::Resources, time);
      return false;
    };
    totals.classes[index] = class;
    totals.tracked = tracked;
    state.emit(
      Stream::Resources,
      KEYS[index],
      time,
      Payload::Counter(class as f64),
    );
    state.emit(
      Stream::Resources,
      TOTAL,
      time,
      Payload::Counter(tracked as f64),
    );
    return true;
  }
}

impl Drop for Charge {
  fn drop(&mut self) {
    with_state(|state| {
      if self.session == state.session {
        self.update(state, false);
      }
    });
  }
}

/// Stored inside the renderer's existing reference count. Clones and bind
/// groups share this charge without allocating a separate tracking object.
#[derive(Debug)]
pub(crate) struct Backing<Value> {
  /// Underlying resource shared across every view of this backing.
  pub(crate) value: Value,
  /// Single lifetime charge released with the final backing reference.
  pub(crate) charge: Option<Charge>,
}

impl<Value> std::ops::Deref for Backing<Value> {
  type Target = Value;

  fn deref(&self) -> &Self::Target {
    return &self.value;
  }
}

/// Count unpadded texels. Volume depth shrinks with each mip, whereas the
/// number of independent array layers stays fixed at every level.
///
/// # Arguments
/// - `dimensions` - Base width, height and volume depth in texels.
/// - `layers` - Number of independent array layers.
/// - `levels` - Mip level count including the base level.
/// - `samples` - Samples per texel.
/// - `bytes_per_texel` - Storage bytes per sample.
///
/// # Returns
/// Unpadded logical bytes, or `None` for invalid dimensions, an invalid mip
/// chain or overflow.
pub(crate) fn texture_bytes(
  dimensions: [u32; 3],
  layers: u32,
  levels: u32,
  samples: u32,
  bytes_per_texel: u32,
) -> Option<u64> {
  if dimensions.contains(&0)
    || layers == 0
    || samples == 0
    || bytes_per_texel == 0
  {
    return None;
  }
  let [mut width, mut height, mut depth] = dimensions.map(u64::from);
  if levels == 0 || levels > width.max(height).max(depth).ilog2() + 1 {
    return None;
  }
  let mut texels = 0_u64;
  for _ in 0..levels {
    let level = width.checked_mul(height)?.checked_mul(depth)?;
    texels = texels.checked_add(level)?;
    width = (width / 2).max(1);
    height = (height / 2).max(1);
    depth = (depth / 2).max(1);
  }
  return texels
    .checked_mul(layers.into())?
    .checked_mul(samples.into())?
    .checked_mul(bytes_per_texel.into());
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Four array layers keep their size across the 4x4, 2x2 and 1x1 mips.
  /// A 3D texture reduces all three dimensions independently.
  #[test]
  fn mip_chain_and_layers() {
    assert_eq!(texture_bytes([4, 4, 1], 4, 3, 1, 4), Some(336));
    assert_eq!(texture_bytes([4, 4, 4], 1, 3, 1, 4), Some(292));
    assert_eq!(texture_bytes([7, 2, 1], 2, 3, 1, 2), Some(72));
    assert_eq!(texture_bytes([4, 4, 1], 1, 1, 4, 4), Some(256));
    assert_eq!(texture_bytes([0, 2, 1], 1, 1, 1, 4), None);
    assert_eq!(texture_bytes([4, 4, 1], 1, 4, 1, 4), None);
    assert_eq!(texture_bytes([u32::MAX; 3], 1, 1, 1, 4), None);
    assert_eq!(texture_bytes([u32::MAX, u32::MAX, 1], 1, 1, 1, 4), None);
  }
}
