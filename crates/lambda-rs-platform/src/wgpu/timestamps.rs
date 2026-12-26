//! Fixed pass-query storage. Only the profiler worker maps and polls buffers.

use std::sync::{
  atomic::{
    AtomicBool,
    AtomicU8,
    AtomicUsize,
    Ordering,
  },
  Arc,
};

use super::gpu::PassTimestampSupport;

/// Maximum number of encoders with outstanding work per device.
///
/// A visible Metal workload started 36 frames in 47.1 ms. Keep room
/// for that burst while the worker waits for completion, resolves the
/// counters and maps the results. The handoff queue and worker use this
/// same bound. At 32 passes per encoder, the two buffers per slot total
/// 64 KiB per enabled device, excluding query sets and driver overhead.
pub const SUBMISSIONS: usize = 64;
/// Maximum number of pass pairs resolved together.
pub const PASSES: usize = 32;
#[cfg(feature = "profile-gpu-draw-timestamps")]
mod draw;
#[cfg(feature = "profile-gpu-draw-timestamps")]
pub use draw::DRAWS;

const QUERIES: u32 = 2 * PASSES as u32;
const POOL_QUERIES: u32 = SUBMISSIONS as u32 * QUERIES;
const _: () = assert!(POOL_QUERIES <= wgpu::QUERY_SET_MAX_QUERIES);
const _: () = assert!(SUBMISSIONS > 0 && SUBMISSIONS <= 64);
const WORD_BITS: usize = usize::BITS as usize;
#[cfg(not(target_pointer_width = "64"))]
const WORD_COUNT: usize = SUBMISSIONS.div_ceil(WORD_BITS);
const PENDING: u8 = 0;
const MAPPED: u8 = 1;
const FAILED: u8 = 2;

/// Tracks exclusive ownership of the fixed submission slots.
#[derive(Debug)]
struct FreeSlots {
  /// One bit per slot, set when available. A 64-bit target uses one word.
  #[cfg(target_pointer_width = "64")]
  available: AtomicUsize,
  /// Availability words used on narrower targets without requiring 64-bit
  /// atomic support.
  #[cfg(not(target_pointer_width = "64"))]
  available: [AtomicUsize; WORD_COUNT],
}

impl FreeSlots {
  /// Mark every submission slot available.
  ///
  /// # Returns
  /// A bitmap with exactly `SUBMISSIONS` free slots.
  fn new() -> Self {
    return Self {
      #[cfg(target_pointer_width = "64")]
      available: AtomicUsize::new(usize::MAX >> (WORD_BITS - SUBMISSIONS)),
      #[cfg(not(target_pointer_width = "64"))]
      available: std::array::from_fn(|word| {
        let valid_bits = (SUBMISSIONS - word * WORD_BITS).min(WORD_BITS);
        return AtomicUsize::new(usize::MAX >> (WORD_BITS - valid_bits));
      }),
    };
  }

  /// Claim a free slot, preferring the lowest available index.
  ///
  /// Concurrent releases into a previously examined word can be observed by
  /// the next acquisition.
  ///
  /// # Returns
  /// The exclusive slot index, or `None` if no free slot was found.
  fn acquire(&self) -> Option<usize> {
    #[cfg(target_pointer_width = "64")]
    return Self::claim_word(&self.available);

    #[cfg(not(target_pointer_width = "64"))]
    {
      for (index, word) in self.available.iter().enumerate() {
        if let Some(bit) = Self::claim_word(word) {
          return Some(index * WORD_BITS + bit);
        }
      }
      return None;
    }
  }

  /// Claim the lowest available bit in one atomic bitmap word.
  ///
  /// # Arguments
  /// - `word` - Availability bits for one contiguous range of submission slots.
  ///
  /// # Returns
  /// The claimed bit index relative to the word, or `None` if it is full.
  #[inline(always)]
  fn claim_word(word: &AtomicUsize) -> Option<usize> {
    let mut available = word.load(Ordering::Relaxed);
    while available != 0 {
      // Claim only the selected bit so changes to unrelated slots do not
      // force a retry. Acquire ordering observes the previous owner's cleanup.
      let bit = available.isolate_lowest_one();
      let previous = word.fetch_and(!bit, Ordering::Acquire);
      if previous & bit != 0 {
        return Some(bit.trailing_zeros() as usize);
      }
      available = previous;
    }
    return None;
  }

  /// Return a slot after the exclusive owner finishes cleanup.
  ///
  /// # Arguments
  /// - `index` - Slot index previously acquired by the caller, less than
  ///   `SUBMISSIONS`. The caller must release each acquisition exactly once.
  ///
  /// # Panics
  /// May panic if `index` is outside the submission capacity.
  fn release(&self, index: usize) {
    // Preserve the direct single-word release on 64-bit targets.
    #[cfg(target_pointer_width = "64")]
    self.available.fetch_or(1 << index, Ordering::Release);
    #[cfg(not(target_pointer_width = "64"))]
    self.available[index / WORD_BITS]
      .fetch_or(1 << (index % WORD_BITS), Ordering::Release);
  }
}

/// Device resources shared by the pool and every outstanding readback slot.
#[derive(Debug)]
struct PoolResources {
  /// Availability of the slots belonging to this device.
  free_slots: FreeSlots,
  /// Device retained for asynchronous polling and deferred encoding.
  device: wgpu::Device,
  /// Queue retained only on Metal, where query resolution is deferred.
  deferred_queue: Option<wgpu::Queue>,
  /// Nanoseconds per timestamp tick reported by the device.
  period: f32,
}

/// One submission's query range and the buffers used to read its results.
#[derive(Debug)]
struct Slot {
  /// Shared resources that survive the pool while a readback owns this slot.
  resources: Arc<PoolResources>,
  /// Device query set containing the pass pairs for all slots.
  queries: wgpu::QuerySet,
  /// Optional in-pass queries for individual draws in this slot.
  #[cfg(feature = "profile-gpu-draw-timestamps")]
  draws: Option<wgpu::QuerySet>,
  /// First pass query index reserved for this slot in the shared set.
  first_query: u32,
  /// Device buffer receiving resolved timestamp ticks.
  resolve: wgpu::Buffer,
  /// Mappable staging buffer read by the worker after the copy completes.
  readback: wgpu::Buffer,
}

/// Fixed device resources for concurrent timestamp submissions.
#[derive(Debug)]
pub(super) struct Pool {
  /// Independently leased ranges that stay alive through asynchronous reads.
  slots: [Arc<Slot>; SUBMISSIONS],
  /// Shared storage containing the bitmap used to reserve a slot by index.
  resources: Arc<PoolResources>,
}

impl Pool {
  /// Prepare storage once, only on devices with usable timestamps.
  ///
  /// # Arguments
  /// - `device` - Device that owns the query sets and buffers.
  /// - `support` - Negotiated pass timing capability and tick period.
  /// - `queue` - Submission queue used for deferred resolution on Metal.
  /// - `adapter` - Adapter identifying the backend's resolve requirements.
  ///
  /// # Returns
  /// A pool shared by submissions, or `None` without a usable timestamp period.
  pub(super) fn new(
    device: &wgpu::Device,
    support: PassTimestampSupport,
    queue: &wgpu::Queue,
    adapter: &wgpu::Adapter,
  ) -> Option<Self> {
    let PassTimestampSupport::Available {
      nanoseconds_per_tick,
    } = support
    else {
      return None;
    };
    let size = u64::from(QUERIES) * 8;
    #[cfg(feature = "profile-gpu-draw-timestamps")]
    let detail = device
      .features()
      .contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES);
    #[cfg(feature = "profile-gpu-draw-timestamps")]
    let size = if detail {
      size + DRAWS as u64 * 16
    } else {
      size
    };

    let buffer = |label, usage| {
      return device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage,
        mapped_at_creation: false,
      });
    };
    // Metal allocates a native counter sample buffer per query set.
    // Share one set across submissions and reserve disjoint ranges.
    // Mapping and cancellation remain independent for each readback.
    let queries = device.create_query_set(&wgpu::QuerySetDescriptor {
      label: Some("Lambda pass timestamps"),
      ty: wgpu::QueryType::Timestamp,
      count: POOL_QUERIES,
    });

    let resources = Arc::new(PoolResources {
      free_slots: FreeSlots::new(),
      device: device.clone(),
      deferred_queue: (adapter.get_info().backend == wgpu::Backend::Metal)
        .then(|| queue.clone()),
      period: nanoseconds_per_tick,
    });
    let slots = std::array::from_fn(|index| {
      return Arc::new(Slot {
        resources: resources.clone(),
        queries: queries.clone(),
        // The pass set already uses the maximum portable query count.
        #[cfg(feature = "profile-gpu-draw-timestamps")]
        draws: detail.then(|| {
          device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("Lambda draw timestamps"),
            ty: wgpu::QueryType::Timestamp,
            count: DRAWS as u32 * 2,
          })
        }),
        first_query: index as u32 * QUERIES,
        resolve: buffer(
          "Lambda query resolve",
          wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
        ),
        readback: buffer(
          "Lambda query readback",
          wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        ),
      });
    });

    return Some(Self { slots, resources });
  }

  /// Never wait for an older submission. Dropping a lease releases its slot.
  /// A lease retains the device resources through its slot.
  ///
  /// # Returns
  /// An exclusive lease on a free slot, or `None` if no slot could be claimed.
  pub(super) fn acquire(&self) -> Option<Readback> {
    let index = self.resources.free_slots.acquire()?;
    return Some(Readback {
      slot: self.slots[index].clone(),
      used: 0,
      #[cfg(feature = "profile-gpu-draw-timestamps")]
      draws: None,
      mapping: None,
      completed: None,
    });
  }
}

/// Exclusive ownership of one encoder's timestamp pairs until readback ends.
#[derive(Debug)]
pub struct Readback {
  /// Completion flag shared with the callback for the original submission.
  completed: Option<Arc<AtomicBool>>,
  /// Leased range and its shared device resources, held through readback.
  slot: Arc<Slot>,
  /// Number of pass query indices reserved, two per measured pass.
  used: u32,
  /// Optional draw counts and query offsets for this submission.
  #[cfg(feature = "profile-gpu-draw-timestamps")]
  draws: Option<draw::Batch>,
  /// Mapping status shared with the callback once a read has been requested.
  mapping: Option<Arc<AtomicU8>>,
}

/// Progress of a nonblocking readback attempt.
#[derive(Debug, PartialEq, Eq)]
pub enum Progress {
  /// The device has more work to do.
  Pending,
  /// The destination contains the available durations.
  Ready,
  /// Mapping or device polling failed.
  Lost,
}

impl Readback {
  /// Assign consecutive beginning and end indices in encoding order.
  ///
  /// # Returns
  /// The next pair of pass writes borrowing the query set, or `None` if the
  /// batch is full.
  pub(super) fn pair(&mut self) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
    if self.used == QUERIES {
      return None;
    }
    let first = self.slot.first_query + self.used;
    self.used += 2;
    return Some(wgpu::RenderPassTimestampWrites {
      query_set: &self.slot.queries,
      beginning_of_pass_write_index: Some(first),
      end_of_pass_write_index: Some(first + 1),
    });
  }

  /// Seal the batch. Metal needs a separate resolve after GPU completion.
  ///
  /// # Arguments
  /// - `encoder` - Encoder receiving the resolve commands on backends that
  ///   allow immediate resolution.
  ///
  /// # Returns
  /// True for a batch with queries to read, including deferred resolves. False
  /// for an empty batch.
  pub(super) fn resolve(&self, encoder: &mut wgpu::CommandEncoder) -> bool {
    if self.used == 0 {
      return false;
    }
    if self.slot.resources.deferred_queue.is_none() {
      self.encode_resolve(encoder);
    }
    return true;
  }

  /// Resolve only the written prefix and copy it to host-visible storage.
  ///
  /// # Arguments
  /// - `encoder` - Encoder receiving the resolve and copy for the populated
  ///   query range.
  fn encode_resolve(&self, encoder: &mut wgpu::CommandEncoder) {
    let first = self.slot.first_query;
    encoder.resolve_query_set(
      &self.slot.queries,
      first..first + self.used,
      &self.slot.resolve,
      0,
    );
    encoder.copy_buffer_to_buffer(
      &self.slot.resolve,
      0,
      &self.slot.readback,
      0,
      u64::from(self.used) * 8,
    );
    #[cfg(feature = "profile-gpu-draw-timestamps")]
    self.resolve_draws(encoder);
  }

  /// Metal can run the counter resolve before the render pass finishes
  /// writing its fragment sample. A later map cannot repair stale data.
  /// Register the completion callback on the worker after submission and
  /// keep this slot leased until both the resolve and readback finish.
  ///
  /// # Returns
  /// `Progress::Pending` while submitted work runs, `Progress::Lost` on polling
  /// or submission failure, or `Progress::Ready` when mapping can begin.
  fn resolve_on_completion(&mut self) -> Progress {
    let Some(queue) = &self.slot.resources.deferred_queue else {
      return Progress::Ready;
    };
    let completed = self.completed.get_or_insert_with(|| {
      let completed = Arc::new(AtomicBool::new(false));
      let signal = completed.clone();
      queue.on_submitted_work_done(move || {
        signal.store(true, Ordering::Release);
      });
      return completed;
    });
    if self
      .slot
      .resources
      .device
      .poll(wgpu::PollType::Poll)
      .is_err()
    {
      return Progress::Lost;
    }
    if !completed.load(Ordering::Acquire) {
      return Progress::Pending;
    }
    let mut encoder = self.slot.resources.device.create_command_encoder(
      &wgpu::CommandEncoderDescriptor {
        label: Some("Lambda deferred timestamp resolve"),
      },
    );
    self.encode_resolve(&mut encoder);
    if queue.submit([encoder.finish()]).is_none() {
      return Progress::Lost;
    }
    return Progress::Ready;
  }

  /// Drive deferred resolution and mapping without waiting for the device.
  ///
  /// # Arguments
  /// - `durations` - Output nanoseconds in pass order. Invalid pairs remain
  ///   absent. Call only on a worker after submitting the command buffer.
  ///
  /// # Returns
  /// Pending until the map completes, ready for valid mapped storage, or
  /// lost on submission, polling, mapping or range access failure.
  pub fn poll(&mut self, durations: &mut [Option<u64>; PASSES]) -> Progress {
    if self.mapping.is_none() {
      match self.resolve_on_completion() {
        Progress::Ready => {}
        progress => return progress,
      }
    }

    let pass_bytes = u64::from(self.used) * 8;
    #[cfg(feature = "profile-gpu-draw-timestamps")]
    let bytes = self.draw_end().unwrap_or(pass_bytes);
    #[cfg(not(feature = "profile-gpu-draw-timestamps"))]
    let bytes = pass_bytes;

    let buffer = &self.slot.readback;
    let flag = self.mapping.get_or_insert_with(|| {
      // Each mapping has a distinct flag. A cancelled callback cannot
      // signal a later owner of the same slot.
      let flag = Arc::new(AtomicU8::new(PENDING));
      let callback = flag.clone();
      buffer.map_async(wgpu::MapMode::Read, 0..bytes, move |result| {
        callback.store(
          if result.is_ok() { MAPPED } else { FAILED },
          Ordering::Release,
        );
      });
      return flag;
    });

    if self
      .slot
      .resources
      .device
      .poll(wgpu::PollType::Poll)
      .is_err()
    {
      return Progress::Lost;
    }

    match flag.load(Ordering::Acquire) {
      PENDING => return Progress::Pending,
      MAPPED => {
        let Ok(view) = buffer.get_mapped_range(0..pass_bytes) else {
          return Progress::Lost;
        };
        let (pairs, _) = view.as_chunks::<16>();
        for (duration, pair) in durations.iter_mut().zip(pairs) {
          let mut start = [0; 8];
          let mut end = [0; 8];
          start.copy_from_slice(&pair[..8]);
          end.copy_from_slice(&pair[8..]);
          *duration = elapsed(
            u64::from_ne_bytes(start),
            u64::from_ne_bytes(end),
            self.slot.resources.period,
            self.slot.resources.deferred_queue.is_some(),
          );
        }
        return Progress::Ready;
      }
      _ => return Progress::Lost,
    }
  }
}

impl Drop for Readback {
  /// Cancel any outstanding mapping before releasing the slot for reuse.
  fn drop(&mut self) {
    if self
      .mapping
      .as_ref()
      .is_some_and(|flag| flag.load(Ordering::Acquire) != FAILED)
    {
      // Also cancels an outstanding map when the recording expires.
      self.slot.readback.unmap();
    }
    self
      .slot
      .resources
      .free_slots
      .release((self.slot.first_query / QUERIES) as usize);
  }
}

/// Subtract integer ticks before scaling to preserve small differences.
///
/// # Arguments
/// - `start` - Beginning timestamp in device ticks.
/// - `end` - Ending timestamp in device ticks.
/// - `period` - Nanoseconds per device tick.
/// - `metal` - Whether to reject Metal's unwritten and error sentinel values.
///
/// # Returns
/// Rounded elapsed nanoseconds, or `None` for invalid, reversed, zero or
/// out-of-range measurements.
fn elapsed(start: u64, end: u64, period: f32, metal: bool) -> Option<u64> {
  // Reject an unwritten Metal sample or MTLCounterErrorValue before
  // subtraction. Either can otherwise produce a plausible positive delta.
  if metal && (start == 0 || end == u64::MAX) {
    return None;
  }
  let ticks = end.checked_sub(start)?;
  let nanos = (ticks as f64 * f64::from(period)).round();
  if nanos > 0.0 && nanos < u64::MAX as f64 {
    return Some(nanos as u64);
  }
  return None;
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Reuse available slots in index order, including the 32-bit word boundary
  /// and the highest bitmap bit.
  ///
  /// # Panics
  /// Fails if a slot is omitted, acquired twice, or returned out of order.
  #[test]
  fn free_slots_preserve_index_order_and_capacity() {
    let free_slots = FreeSlots::new();
    for index in 0..SUBMISSIONS {
      assert_eq!(free_slots.acquire(), Some(index));
    }
    assert_eq!(free_slots.acquire(), None);

    for index in [SUBMISSIONS - 1, 0, SUBMISSIONS / 2, SUBMISSIONS / 2 - 1] {
      free_slots.release(index);
    }
    for index in [0, SUBMISSIONS / 2 - 1, SUBMISSIONS / 2, SUBMISSIONS - 1] {
      assert_eq!(free_slots.acquire(), Some(index));
    }
    assert_eq!(free_slots.acquire(), None);
  }

  /// Concurrent callers must never reserve the same slot or lose a release,
  /// even when more callers compete than there are free slots.
  ///
  /// # Panics
  /// Fails if a worker panics, claims an occupied slot, or loses a release.
  #[test]
  fn concurrent_acquisition_preserves_exclusive_ownership() {
    use std::{
      sync::Barrier,
      thread,
    };

    const WORKERS: usize = 8;
    const ROUNDS: usize = 128;
    const AVAILABLE: usize = 4;
    let free_slots = FreeSlots::new();
    let occupied: [AtomicBool; SUBMISSIONS] =
      std::array::from_fn(|_| AtomicBool::new(false));
    for (index, slot) in
      occupied.iter().take(SUBMISSIONS - AVAILABLE).enumerate()
    {
      assert_eq!(free_slots.acquire(), Some(index));
      slot.store(true, Ordering::Relaxed);
    }

    let barrier = Barrier::new(WORKERS);
    let (acquired, duplicates) = thread::scope(|scope| {
      let workers: Vec<_> = (0..WORKERS)
        .map(|_| {
          return scope.spawn(|| {
            let mut acquired = 0;
            let mut duplicates = 0;
            for _ in 0..ROUNDS {
              barrier.wait();
              let slot = free_slots.acquire();
              if let Some(index) = slot {
                acquired += 1;
                if occupied[index].swap(true, Ordering::Relaxed) {
                  duplicates += 1;
                }
              }

              // Hold successful acquisitions until all callers have tried.
              barrier.wait();
              if let Some(index) = slot {
                occupied[index].store(false, Ordering::Relaxed);
                free_slots.release(index);
              }
            }
            return (acquired, duplicates);
          });
        })
        .collect();

      let mut acquired = 0;
      let mut duplicates = 0;
      for worker in workers {
        let (worker_acquired, worker_duplicates) = worker.join().unwrap();
        acquired += worker_acquired;
        duplicates += worker_duplicates;
      }
      return (acquired, duplicates);
    });

    assert_eq!(acquired, ROUNDS * AVAILABLE);
    assert_eq!(duplicates, 0);
    for index in SUBMISSIONS - AVAILABLE..SUBMISSIONS {
      assert_eq!(free_slots.acquire(), Some(index));
    }
    assert_eq!(free_slots.acquire(), None);
  }

  /// Acquiring and releasing slots concurrently must preserve capacity and
  /// exclusive ownership when threads return their slots at different times.
  ///
  /// # Panics
  /// Fails if a caller cannot acquire a slot, a slot is shared, or a release
  /// fails to restore capacity.
  #[test]
  fn concurrent_reuse_preserves_free_slots() {
    use std::{
      sync::Barrier,
      thread,
    };

    const WORKERS: usize = 8;
    let free_slots = FreeSlots::new();
    let occupied: [AtomicBool; SUBMISSIONS] =
      std::array::from_fn(|_| AtomicBool::new(false));
    let barrier = Barrier::new(WORKERS);

    thread::scope(|scope| {
      for _ in 0..WORKERS {
        scope.spawn(|| {
          barrier.wait();
          for _ in 0..1024 {
            let index = free_slots.acquire().unwrap();
            assert!(!occupied[index].swap(true, Ordering::Relaxed));
            occupied[index].store(false, Ordering::Relaxed);
            free_slots.release(index);
          }
        });
      }
    });

    assert!(occupied.iter().all(|slot| !slot.load(Ordering::Relaxed)));
    for index in 0..SUBMISSIONS {
      assert_eq!(free_slots.acquire(), Some(index));
    }
    assert_eq!(free_slots.acquire(), None);
  }

  /// A failed map must release its slot without publishing stale samples.
  /// The next lease must also be able to release its slot after pool removal.
  ///
  /// # Panics
  /// Fails if the worker publishes durations or cannot reuse the slot.
  #[test]
  fn failed_map_releases_the_query_range() {
    use crate::wgpu::{
      gpu::GpuBuilder,
      instance::InstanceBuilder,
    };

    let instance = InstanceBuilder::new().build();
    let Ok(graphics) = GpuBuilder::new()
      .with_pass_timestamps(true)
      .build(&instance, None)
    else {
      eprintln!("Skipping mapping test without a compatible adapter");
      return;
    };
    let Some(pool) = graphics.timestamp_pool else {
      eprintln!("Skipping mapping test without pass timestamps");
      return;
    };

    let mut readback = pool.acquire().unwrap();
    let first = readback.pair().unwrap().beginning_of_pass_write_index;
    // Stand in for a failed map callback without losing the test device.
    readback.mapping = Some(Arc::new(AtomicU8::new(FAILED)));
    let mut durations = [None; PASSES];
    assert_eq!(readback.poll(&mut durations), Progress::Lost);
    assert_eq!(durations, [None; PASSES]);
    drop(readback);

    let mut next = pool.acquire().unwrap();
    assert_eq!(next.pair().unwrap().beginning_of_pass_write_index, first);
    assert!(next.mapping.is_none());

    let resources = pool.resources.clone();
    drop(pool);
    assert_eq!(resources.free_slots.acquire(), Some(1));
    drop(next);
    assert_eq!(resources.free_slots.acquire(), Some(0));
  }

  /// A submitted readback retains the shared device resources through its
  /// slot, allowing it to finish after the GPU and pool are dropped.
  ///
  /// # Panics
  /// Fails if acquisition clones the shared resources, a submitted mapping
  /// fails or times out, or the resources outlive their last owner.
  #[test]
  fn submitted_readback_retains_resources_until_drop() {
    use std::time::{
      Duration,
      Instant,
    };

    use crate::wgpu::{
      command::CommandEncoder,
      gpu::{
        GpuBuildError,
        GpuBuilder,
      },
      instance::InstanceBuilder,
      render_pass::{
        RenderColorAttachments,
        RenderPassBuilder,
      },
      texture::{
        ColorAttachmentTextureBuilder,
        TextureFormat,
      },
    };

    let instance = InstanceBuilder::new().build();
    let graphics = match GpuBuilder::new()
      .with_pass_timestamps(true)
      .build(&instance, None)
    {
      Ok(graphics) => graphics,
      Err(GpuBuildError::AdapterUnavailable)
        if !matches!(
          std::env::var("LAMBDA_REQUIRE_GPU_ADAPTER").as_deref(),
          Ok("1" | "true" | "TRUE")
        ) =>
      {
        eprintln!("Skipping readback lifetime test without a GPU adapter");
        return;
      }
      Err(error) => panic!("could not create timestamp test device: {error:?}"),
    };
    let Some(pool) = graphics.timestamp_pool.as_ref() else {
      eprintln!("Skipping readback lifetime test without pass timestamps");
      return;
    };

    let resources = Arc::downgrade(&pool.resources);
    let owners = Arc::strong_count(&pool.resources);
    let target = ColorAttachmentTextureBuilder::new(TextureFormat::RGBA8_UNORM)
      .with_size(1024, 1024)
      .build(&graphics);
    let mut encoder = CommandEncoder::new(&graphics, Some("Readback lifetime"));
    assert!(encoder.enable_pass_timestamps(&graphics));
    assert_eq!(Arc::strong_count(&pool.resources), owners);
    {
      let mut colors = RenderColorAttachments::new();
      colors.push_color(target.view_ref());
      let _pass = RenderPassBuilder::new()
        .with_clear_color([0.2, 0.3, 0.4, 1.0])
        .build(&mut encoder, &mut colors, None, None, None, None);
    }
    let mut readback = encoder.resolve_pass_timestamps().unwrap();
    graphics.submit([encoder.finish()]);

    drop(target);
    drop(graphics);
    assert_eq!(resources.strong_count(), 1);

    let mut durations = [None; PASSES];
    let started = Instant::now();
    loop {
      match readback.poll(&mut durations) {
        Progress::Ready => break,
        Progress::Lost => panic!("timestamp mapping failed after pool drop"),
        Progress::Pending => {
          assert!(started.elapsed() < Duration::from_secs(5));
          std::thread::yield_now();
        }
      }
    }
    assert!(durations[1..].iter().all(Option::is_none));

    drop(readback);
    assert!(resources.upgrade().is_none());
  }

  /// Preserve small tick differences and reject invalid or overflowing pairs.
  #[test]
  fn only_valid_differences_become_durations() {
    assert_eq!(elapsed(u64::MAX - 10, u64::MAX, 1.5, false), Some(15));
    assert_eq!(elapsed(0, 150, 1.0, true), None);
    assert_eq!(elapsed(u64::MAX - 10, u64::MAX, 1.0, true), None);
    assert_eq!(elapsed(9, 8, 1.0, false), None);
    assert_eq!(elapsed(9, 9, 1.0, false), None);
    assert_eq!(elapsed(0, u64::MAX, 2.0, false), None);
    assert_eq!(elapsed(1, 3, f32::NAN, false), None);
  }
}
