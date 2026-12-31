//! How full the particle pool is, for whoever shows it: the pass reads its
//! pool's counts back a few frames late, without waiting for the GPU.

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// A count older than this is of a pass that stopped drawing.
const OLD: Duration = Duration::from_secs(1);

/// The pool of the pass that reported last.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoolUse {
    /// Particles alive, of every emitter.
    pub live: u32,
    /// Particles the pool holds (the Particle pool setting).
    pub capacity: u32,
    /// The pool had no room for every particle asked for, within the last
    /// second.
    pub full: bool,
}

struct Report {
    live: u32,
    capacity: u32,
    at: Instant,
    full_at: Option<Instant>,
}

static LAST: Mutex<Option<Report>> = Mutex::new(None);

/// The latest count, `None` while no particles are played.
pub fn latest() -> Option<PoolUse> {
    let last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    let report = last.as_ref()?;
    (report.at.elapsed() < OLD).then(|| PoolUse {
        live: report.live,
        capacity: report.capacity,
        full: report.full_at.is_some_and(|at| at.elapsed() < OLD),
    })
}

/// Takes a count of `live` particles in a pool of `capacity`; `short` when
/// some asked for got no room.
pub fn report(live: u32, capacity: u32, short: bool) {
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    let now = Instant::now();
    // Full comes and goes from step to step as particles die: keep it a while.
    let full_at = if short {
        Some(now)
    } else {
        last.as_ref().and_then(|report| report.full_at)
    };
    *last = Some(Report {
        live,
        capacity,
        at: now,
        full_at,
    });
}

/// The bytes of the pool buffer [`counts`] reads.
#[cfg(feature = "gpu")]
pub(crate) const HEADER_BYTES: u64 = 32;

/// `(live, short)` of a `Pool` header (`shaders/particle_sim.wgsl`): the live
/// particles, and whether the step left some asked for without a free one.
#[cfg(any(feature = "gpu", test))]
pub(crate) fn counts(header: &[u32]) -> (u32, bool) {
    let (live, free, asked, spawn_free) = (header[1], header[2], header[3], header[5]);
    (live, free == 0 || asked > spawn_free)
}

#[cfg(feature = "gpu")]
pub(crate) use readback::PoolReadback;

#[cfg(feature = "gpu")]
mod readback {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    use helio_core::cmd::CommandRecorder;
    use helio_core::gpu_cache::{PooledBuffer, ReadbackPool};

    use super::{counts, report, HEADER_BYTES};

    /// Frames a map may take before the count is given up.
    const PATIENCE: u32 = 120;

    struct Pending {
        buffer: PooledBuffer,
        capacity: u32,
        ready: Arc<AtomicBool>,
        /// Frames since the map was asked for; `None` before it was.
        waited: Option<u32>,
    }

    /// One count at a time on its way back from the GPU.
    pub(crate) struct PoolReadback {
        buffers: ReadbackPool,
        pending: Option<Pending>,
    }

    impl Default for PoolReadback {
        fn default() -> Self {
            Self {
                buffers: ReadbackPool::new("Particle Pool Counts"),
                pending: None,
            }
        }
    }

    impl PoolReadback {
        /// Takes what came back. Call before a frame records, so that the
        /// copy of the frame before is submitted.
        pub(crate) fn harvest(&mut self) {
            let Some(pending) = &mut self.pending else {
                return;
            };
            match &mut pending.waited {
                None => {
                    pending.buffer.map_read(pending.ready.clone());
                    pending.waited = Some(0);
                    return;
                }
                Some(waited) if !pending.ready.load(Ordering::Acquire) => {
                    *waited += 1;
                    if *waited < PATIENCE {
                        return;
                    }
                }
                Some(_) => {
                    if let Ok(bytes) = pending.buffer.slice(..HEADER_BYTES).get_mapped_range() {
                        let (live, short) =
                            counts(&bytemuck::pod_collect_to_vec::<u8, u32>(&bytes));
                        report(live, pending.capacity, short);
                    }
                }
            }
            if let Some(pending) = self.pending.take() {
                pending.buffer.unmap();
            }
        }

        /// Copies the counts of `pool`, once the last ones are back.
        pub(crate) fn copy(
            &mut self,
            device: &wgpu::Device,
            cmds: &mut CommandRecorder<'_>,
            pool: &wgpu::Buffer,
            capacity: u32,
        ) {
            if self.pending.is_some() {
                return;
            }
            let buffer = self.buffers.get(device, HEADER_BYTES);
            cmds.copy_buffer_to_buffer(pool, 0, &buffer, 0, HEADER_BYTES);
            self.pending = Some(Pending {
                buffer,
                capacity,
                ready: Arc::default(),
                waited: None,
            });
        }

        /// Drops the count on its way.
        pub(crate) fn clear(&mut self) {
            self.pending = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_header_tells_when_the_pool_ran_out() {
        // live_before, live, free, asked, jobs, spawn_free
        assert_eq!(counts(&[0, 10, 90, 5, 1, 95]), (10, false));
        assert_eq!(counts(&[0, 100, 0, 0, 0, 0]), (100, true));
        assert_eq!(counts(&[0, 100, 0, 30, 1, 10]), (100, true));
        assert_eq!(counts(&[0, 60, 40, 50, 1, 45]), (60, true));
    }

    #[test]
    fn a_full_pool_stays_told_for_a_while() {
        report(100, 100, true);
        report(90, 100, false);
        assert_eq!(
            latest(),
            Some(PoolUse {
                live: 90,
                capacity: 100,
                full: true
            })
        );
    }
}
