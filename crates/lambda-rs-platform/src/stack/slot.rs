//! Fixed storage for a producer's completed native stack.

use std::sync::atomic::{
  AtomicBool,
  AtomicUsize,
  Ordering::{
    Acquire,
    Relaxed,
    Release,
  },
};

use super::{
  StackTrace,
  MAX_DEPTH,
};

/// Transfer one native observation without allocating or taking locks.
///
/// Reserve a separate slot for each writer. Reuse only after all producers
/// and readers of the prior session have retired.
#[derive(Default)]
pub struct StackSlot {
  /// Raw addresses copied by the writer before it publishes the length.
  addresses: [AtomicUsize; MAX_DEPTH],
  /// Whether the original walk continued beyond the retained frames.
  truncated: AtomicBool,
  /// Published frame count. A release store makes the prefix readable.
  length: AtomicUsize,
}

impl StackSlot {
  /// Retire any observation before admitting another session.
  pub fn clear(&self) {
    self.length.store(0, Release);
  }

  /// Publish a completed stack without resolving its addresses.
  ///
  /// # Arguments
  /// - `trace` - The result of a successful native capture.
  pub fn publish(&self, trace: &StackTrace) {
    for (slot, &address) in self.addresses.iter().zip(trace.addresses()) {
      slot.store(address, Relaxed);
    }
    self.truncated.store(trace.truncated(), Relaxed);
    self.length.store(trace.addresses().len(), Release);
  }

  /// Copy the published stack on the background worker.
  ///
  /// # Returns
  /// A complete observation, or `None` until publication.
  pub fn read(&self) -> Option<StackTrace> {
    let length = self.length.load(Acquire);
    if length == 0 {
      return None;
    }
    let mut trace = StackTrace::new();
    for (word, slot) in
      trace.addresses.iter_mut().zip(&self.addresses).take(length)
    {
      *word = slot.load(Relaxed);
    }
    trace.length = length;
    trace.truncated = self.truncated.load(Relaxed);
    return Some(trace);
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// A reused slot must preserve truncation and hide old addresses.
  #[test]
  fn publish_and_retire_a_stack() {
    let slot = StackSlot::default();
    assert!(slot.read().is_none());
    let mut trace = StackTrace::new();
    trace.addresses[0] = 42;
    trace.length = 1;
    trace.truncated = true;
    slot.publish(&trace);
    let result = slot.read().unwrap();
    assert_eq!(result.addresses(), &[42]);
    assert!(result.truncated());
    slot.clear();
    assert!(slot.read().is_none());
  }
}
