use std::{
  cell::UnsafeCell,
  mem::MaybeUninit,
  sync::{
    atomic::{
      AtomicU32,
      AtomicU64,
      AtomicU8,
      AtomicUsize,
      Ordering,
    },
    Arc,
  },
};

use super::{
  PlaybackState,
  PLAYBACK_COMMAND_CAPACITY,
};
use crate::audio::SoundBuffer;

/// A fixed-capacity, single-producer/single-consumer queue.
///
/// The queue is designed for real-time audio callbacks:
/// - `push` and `pop` MUST NOT block.
/// - `pop` MUST NOT allocate.
///
/// # Safety
/// This type is only sound when used as SPSC (exactly one producer thread and
/// one consumer thread).
pub(super) struct CommandQueue<T, const CAPACITY: usize> {
  buffer: [UnsafeCell<MaybeUninit<T>>; CAPACITY],
  head: AtomicUsize,
  tail: AtomicUsize,
}

unsafe impl<T: Send, const CAPACITY: usize> Send for CommandQueue<T, CAPACITY> {}
unsafe impl<T: Send, const CAPACITY: usize> Sync for CommandQueue<T, CAPACITY> {}

impl<T, const CAPACITY: usize> CommandQueue<T, CAPACITY> {
  /// Create a new empty queue.
  ///
  /// # Returns
  /// A queue with a fixed capacity.
  pub(super) fn new() -> Self {
    assert!(CAPACITY > 0, "command queue capacity must be non-zero");

    return Self {
      buffer: std::array::from_fn(|_| {
        return UnsafeCell::new(MaybeUninit::uninit());
      }),
      head: AtomicUsize::new(0),
      tail: AtomicUsize::new(0),
    };
  }

  /// Attempt to enqueue a value.
  ///
  /// # Arguments
  /// - `value`: The value to enqueue.
  ///
  /// # Returns
  /// `Ok(())` when the value was enqueued. `Err(value)` when the queue is full.
  pub(super) fn push(&self, value: T) -> Result<(), T> {
    let head = self.head.load(Ordering::Acquire);
    let tail = self.tail.load(Ordering::Relaxed);

    if tail.wrapping_sub(head) >= CAPACITY {
      return Err(value);
    }

    let index = tail % CAPACITY;
    let slot = self.buffer[index].get();
    unsafe {
      (&mut *slot).write(value);
    }

    self.tail.store(tail.wrapping_add(1), Ordering::Release);
    return Ok(());
  }

  /// Snapshot pending work from the sole consumer before draining.
  ///
  /// # Returns
  /// The bounded count published before the tail load.
  #[cfg(test)]
  pub(super) fn pending(&self) -> usize {
    let head = self.head.load(Ordering::Relaxed);
    return self.tail.load(Ordering::Acquire).wrapping_sub(head);
  }

  /// Attempt to dequeue a value.
  ///
  /// # Returns
  /// `Some(value)` when a value is available, otherwise `None`.
  pub(super) fn pop(&self) -> Option<T> {
    let tail = self.tail.load(Ordering::Acquire);
    let head = self.head.load(Ordering::Relaxed);

    if head == tail {
      return None;
    }

    let index = head % CAPACITY;
    let slot = self.buffer[index].get();
    let value = unsafe { (&*slot).assume_init_read() };

    self.head.store(head.wrapping_add(1), Ordering::Release);
    return Some(value);
  }
}

impl<T, const CAPACITY: usize> Drop for CommandQueue<T, CAPACITY> {
  fn drop(&mut self) {
    let tail = self.tail.load(Ordering::Relaxed);
    let mut head = self.head.load(Ordering::Relaxed);

    while head != tail {
      let index = head % CAPACITY;
      let slot = self.buffer[index].get();
      unsafe {
        std::ptr::drop_in_place((&mut *slot).as_mut_ptr());
      }
      head = head.wrapping_add(1);
    }

    return;
  }
}

/// Commands produced by `SoundInstance` transport operations.
#[derive(Debug)]
pub(super) enum PlaybackCommand {
  StopCurrent,
  SetBuffer {
    instance_id: u64,
    buffer: Arc<SoundBuffer>,
  },
  SetLooping {
    instance_id: u64,
    looping: bool,
  },
  Play {
    instance_id: u64,
  },
  Pause {
    instance_id: u64,
  },
  Stop {
    instance_id: u64,
  },
}

pub(super) type PlaybackCommandQueue =
  CommandQueue<PlaybackCommand, PLAYBACK_COMMAND_CAPACITY>;

/// Shared, queryable state for the active playback slot.
pub(super) struct PlaybackSharedState {
  active_instance_id: AtomicU64,
  state: AtomicU8,
  master_volume_bits: AtomicU32,
  instance_volume_bits: AtomicU32,
  instance_pitch_bits: AtomicU32,
}

impl PlaybackSharedState {
  /// Create a new shared playback state initialized to `Stopped`.
  ///
  /// # Returns
  /// A shared state container initialized to instance id `0` and `Stopped`.
  pub(super) fn new() -> Self {
    return Self {
      active_instance_id: AtomicU64::new(0),
      state: AtomicU8::new(playback_state_to_u8(PlaybackState::Stopped)),
      master_volume_bits: AtomicU32::new(1.0_f32.to_bits()),
      instance_volume_bits: AtomicU32::new(1.0_f32.to_bits()),
      instance_pitch_bits: AtomicU32::new(1.0_f32.to_bits()),
    };
  }

  /// Set the active instance id.
  ///
  /// # Arguments
  /// - `instance_id`: The active instance id.
  ///
  /// # Returns
  /// `()` after updating the active instance id.
  pub(super) fn set_active_instance_id(&self, instance_id: u64) {
    self
      .active_instance_id
      .store(instance_id, Ordering::Release);
    return;
  }

  /// Return the active instance id.
  ///
  /// # Returns
  /// The active instance id.
  pub(super) fn active_instance_id(&self) -> u64 {
    return self.active_instance_id.load(Ordering::Acquire);
  }

  /// Set the observable playback state.
  ///
  /// # Arguments
  /// - `state`: The state to store.
  ///
  /// # Returns
  /// `()` after updating the stored playback state.
  pub(super) fn set_state(&self, state: PlaybackState) {
    self
      .state
      .store(playback_state_to_u8(state), Ordering::Release);
    return;
  }

  /// Return the observable playback state.
  ///
  /// # Returns
  /// The stored playback state.
  pub(super) fn state(&self) -> PlaybackState {
    let value = self.state.load(Ordering::Acquire);
    return playback_state_from_u8(value);
  }

  /// Pause or resume a live voice without overwriting concurrent completion.
  ///
  /// # Arguments
  /// - `playing` - Resume a paused voice when true, otherwise pause playback.
  #[cfg(test)]
  pub(super) fn request_playing(&self, playing: bool) {
    let (before, after) = if playing {
      (PlaybackState::Paused, PlaybackState::Playing)
    } else {
      (PlaybackState::Playing, PlaybackState::Paused)
    };
    let _ = self.state.compare_exchange(
      playback_state_to_u8(before),
      playback_state_to_u8(after),
      Ordering::AcqRel,
      Ordering::Acquire,
    );
    return;
  }

  /// Set the global/master volume.
  ///
  /// # Arguments
  /// - `volume`: Master volume where `1.0` is normal, `0.0` is silent, and
  ///   values > `1.0` amplify.
  ///
  /// # Returns
  /// `()` after updating the master volume.
  pub(super) fn set_master_volume(&self, volume: f32) {
    let normalized = normalize_volume(volume);
    self
      .master_volume_bits
      .store(normalized.to_bits(), Ordering::Release);
    return;
  }

  /// Return the global/master volume.
  ///
  /// # Returns
  /// The current master volume.
  pub(super) fn master_volume(&self) -> f32 {
    let bits = self.master_volume_bits.load(Ordering::Acquire);
    let value = f32::from_bits(bits);
    return normalize_volume(value);
  }

  /// Set the per-instance volume for the active playback slot.
  ///
  /// This is stored separately from master volume and is intended to model
  /// `SoundInstance::set_volume` while the playback system supports only one
  /// active sound at a time.
  ///
  /// # Arguments
  /// - `volume`: Instance volume where `1.0` is normal, `0.0` is silent, and
  ///   values > `1.0` amplify.
  ///
  /// # Returns
  /// `()` after updating the per-instance volume.
  pub(super) fn set_instance_volume(&self, volume: f32) {
    let normalized = normalize_volume(volume);
    self
      .instance_volume_bits
      .store(normalized.to_bits(), Ordering::Release);
    return;
  }

  /// Return the per-instance volume for the active playback slot.
  ///
  /// # Returns
  /// The current per-instance volume.
  pub(super) fn instance_volume(&self) -> f32 {
    let bits = self.instance_volume_bits.load(Ordering::Acquire);
    let value = f32::from_bits(bits);
    return normalize_volume(value);
  }

  /// Set the per-instance pitch/playback speed for the active playback slot.
  ///
  /// Pitch is expressed as a playback rate multiplier:
  /// - `1.0` is normal speed
  /// - `0.5` is half speed
  /// - `2.0` is double speed
  ///
  /// # Arguments
  /// - `pitch`: Requested playback rate multiplier.
  ///
  /// # Returns
  /// `()` after updating the per-instance pitch.
  pub(super) fn set_instance_pitch(&self, pitch: f32) {
    let normalized = normalize_pitch(pitch);
    self
      .instance_pitch_bits
      .store(normalized.to_bits(), Ordering::Release);
    return;
  }

  /// Return the per-instance pitch/playback speed for the active playback slot.
  ///
  /// # Returns
  /// The current playback rate multiplier.
  pub(super) fn instance_pitch(&self) -> f32 {
    let bits = self.instance_pitch_bits.load(Ordering::Acquire);
    let value = f32::from_bits(bits);
    return normalize_pitch(value);
  }
}

fn playback_state_to_u8(state: PlaybackState) -> u8 {
  match state {
    PlaybackState::Stopped => {
      return 0;
    }
    PlaybackState::Playing => {
      return 1;
    }
    PlaybackState::Paused => {
      return 2;
    }
  }
}

fn playback_state_from_u8(value: u8) -> PlaybackState {
  match value {
    1 => {
      return PlaybackState::Playing;
    }
    2 => {
      return PlaybackState::Paused;
    }
    _ => {
      return PlaybackState::Stopped;
    }
  }
}

/// Normalize a volume scalar into a safe, deterministic value.
///
/// This helper is used for both per-instance and master volume normalization.
/// The public API is infallible, so invalid inputs are mapped to sensible
/// defaults.
///
/// Normalization rules
/// - Non-finite values (NaN, +/-Inf) map to `1.0`.
/// - Negative values clamp to `0.0`.
/// - Values >= `0.0` are returned unchanged (including values > `1.0`).
///
/// # Arguments
/// - `volume`: Candidate volume value.
///
/// # Returns
/// A normalized volume scalar.
fn normalize_volume(volume: f32) -> f32 {
  if !volume.is_finite() {
    return 1.0;
  }

  if volume < 0.0 {
    return 0.0;
  }

  return volume;
}

/// Normalize a pitch scalar into a safe, deterministic value.
///
/// Pitch is used as a playback rate multiplier, so non-positive values would
/// stall or reverse playback. The public API is infallible, so invalid inputs
/// are mapped to sensible defaults.
///
/// Normalization rules
/// - Non-finite values (NaN, +/-Inf) map to `1.0`.
/// - Values <= `0.0` clamp to a small positive epsilon.
/// - Values > `0.0` are returned unchanged.
///
/// # Arguments
/// - `pitch`: Candidate pitch value.
///
/// # Returns
/// A normalized pitch scalar guaranteed to be finite and > `0.0`.
fn normalize_pitch(pitch: f32) -> f32 {
  const PITCH_EPSILON: f32 = 0.001;

  if !pitch.is_finite() {
    return 1.0;
  }

  if pitch <= 0.0 {
    return PITCH_EPSILON;
  }

  return pitch;
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Command queues MUST preserve FIFO ordering.
  #[test]
  fn command_queue_preserves_order() {
    let queue: CommandQueue<u32, 8> = CommandQueue::new();

    queue.push(1).unwrap();
    queue.push(2).unwrap();
    queue.push(3).unwrap();

    assert_eq!(queue.pop(), Some(1));
    assert_eq!(queue.pop(), Some(2));
    assert_eq!(queue.pop(), Some(3));
    assert!(queue.pop().is_none());
    return;
  }

  /// Command queues MUST reject pushes when full.
  #[test]
  fn command_queue_rejects_when_full() {
    let queue: CommandQueue<u32, 2> = CommandQueue::new();

    assert!(queue.push(10).is_ok());
    assert!(queue.push(11).is_ok());
    assert!(matches!(queue.push(12), Err(12)));

    assert_eq!(queue.pop(), Some(10));
    assert_eq!(queue.pop(), Some(11));
    assert!(queue.pop().is_none());
    return;
  }
}
