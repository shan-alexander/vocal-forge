//! A lock-free single-producer / single-consumer sample queue.
//!
//! The audio callback must never block or allocate, so it can't share a
//! `Mutex<Vec<f32>>` with the UI thread. [`Ring`] stores samples as `f32` bit
//! patterns in atomics: the producer overwrites the oldest data when the
//! consumer falls behind (counting the loss in [`Ring::overruns`]) and the
//! consumer drains whatever is available. There is no `unsafe` code.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering, fence};

/// Fixed-capacity overwrite-oldest sample queue (one producer, one consumer).
#[derive(Debug)]
pub struct Ring {
    buf: Box<[AtomicU32]>,
    /// Total samples ever written (published after the data is in place).
    head: AtomicU64,
    /// Total samples written *or about to be* (published before the data is
    /// overwritten), so the reader can tell when a slot it copied was stale.
    reserve: AtomicU64,
    /// Total samples ever consumed (or skipped as lost).
    tail: AtomicU64,
    overruns: AtomicU64,
}

impl Ring {
    /// A queue holding up to `capacity` samples (at least 1).
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            buf: (0..cap).map(|_| AtomicU32::new(0)).collect(),
            head: AtomicU64::new(0),
            reserve: AtomicU64::new(0),
            tail: AtomicU64::new(0),
            overruns: AtomicU64::new(0),
        }
    }

    /// Maximum number of samples held.
    pub fn capacity(&self) -> usize {
        self.buf.len()
    }

    /// Producer side: append samples, overwriting the oldest if full.
    /// Wait-free; never allocates.
    pub fn push(&self, samples: impl IntoIterator<Item = f32>) {
        let cap = self.buf.len() as u64;
        let mut h = self.head.load(Ordering::Relaxed);
        // Seqlock-style protocol: announce the new extent, then write, then publish.
        // The iterator is collected lazily in small batches so the announced
        // extent is exact without allocating.
        let mut batch = [0f32; 64];
        let mut it = samples.into_iter();
        loop {
            let mut n = 0;
            for slot in batch.iter_mut() {
                match it.next() {
                    Some(v) => {
                        *slot = v;
                        n += 1;
                    }
                    None => break,
                }
            }
            if n == 0 {
                break;
            }
            self.reserve.store(h + n as u64, Ordering::Relaxed);
            fence(Ordering::Release);
            for v in &batch[..n] {
                self.buf[(h % cap) as usize].store(v.to_bits(), Ordering::Relaxed);
                h += 1;
            }
            self.head.store(h, Ordering::Release);
        }
    }

    /// Consumer side: append every available sample to `out`.
    ///
    /// Returns the number of samples that were lost because the producer
    /// lapped the consumer.
    pub fn drain_into(&self, out: &mut Vec<f32>) -> usize {
        let cap = self.buf.len() as u64;
        let head = self.head.load(Ordering::Acquire);
        let mut tail = self.tail.load(Ordering::Relaxed);
        let mut lost = 0u64;
        if head - tail > cap {
            lost += head - tail - cap;
            tail = head - cap;
        }
        let start = out.len();
        out.reserve((head - tail) as usize);
        for i in tail..head {
            out.push(f32::from_bits(
                self.buf[(i % cap) as usize].load(Ordering::Relaxed),
            ));
        }
        // If the producer lapped us while we were reading, the oldest samples
        // we copied may have been overwritten mid-read: discard them.
        fence(Ordering::Acquire);
        let reserved = self.reserve.load(Ordering::Relaxed);
        let clobbered = reserved.saturating_sub(tail + cap).min(head - tail);
        if clobbered > 0 {
            out.drain(start..start + clobbered as usize);
            lost += clobbered;
        }
        self.tail.store(head, Ordering::Relaxed);
        if lost > 0 {
            self.overruns.fetch_add(lost, Ordering::Relaxed);
        }
        lost as usize
    }

    /// Total samples lost to overruns so far.
    pub fn overruns(&self) -> u64 {
        self.overruns.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn drains_in_order_and_empties() {
        let r = Ring::new(8);
        r.push([1.0, 2.0, 3.0]);
        let mut out = vec![];
        assert_eq!(r.drain_into(&mut out), 0);
        assert_eq!(out, [1.0, 2.0, 3.0]);
        out.clear();
        assert_eq!(r.drain_into(&mut out), 0);
        assert!(out.is_empty());
        r.push([4.0]);
        r.drain_into(&mut out);
        assert_eq!(out, [4.0]);
    }

    #[test]
    fn overwrites_oldest_and_counts_loss() {
        let r = Ring::new(4);
        r.push((0..10).map(|i| i as f32));
        let mut out = vec![];
        assert_eq!(r.drain_into(&mut out), 6);
        assert_eq!(out, [6.0, 7.0, 8.0, 9.0]);
        assert_eq!(r.overruns(), 6);
        out.clear();
        r.push([10.0, 11.0]);
        assert_eq!(r.drain_into(&mut out), 0);
        assert_eq!(out, [10.0, 11.0]);
    }

    #[test]
    fn exactly_full_is_not_an_overrun() {
        let r = Ring::new(4);
        r.push([1.0, 2.0, 3.0, 4.0]);
        let mut out = vec![];
        assert_eq!(r.drain_into(&mut out), 0);
        assert_eq!(out.len(), 4);
        assert_eq!(Ring::new(0).capacity(), 1);
    }

    #[test]
    fn preserves_nan_and_negative_zero_bits() {
        let r = Ring::new(4);
        r.push([f32::NAN, -0.0, f32::INFINITY]);
        let mut out = vec![];
        r.drain_into(&mut out);
        assert!(out[0].is_nan());
        assert!(out[1].is_sign_negative() && out[1] == 0.0);
        assert_eq!(out[2], f32::INFINITY);
    }

    /// A producer thread racing a draining consumer: samples that arrive must be
    /// in strictly increasing order with no corruption, and every sample is
    /// either delivered or counted as lost.
    #[test]
    fn concurrent_producer_consumer_is_consistent() {
        let r = Arc::new(Ring::new(512));
        const N: usize = 400_000;
        let p = r.clone();
        let producer = std::thread::spawn(move || {
            for chunk in (0..N).collect::<Vec<_>>().chunks(97) {
                p.push(chunk.iter().map(|&i| i as f32));
            }
        });
        let mut got = Vec::new();
        let mut lost = 0usize;
        let mut buf = Vec::new();
        while !producer.is_finished()
            || r.head.load(Ordering::Acquire) > r.tail.load(Ordering::Relaxed)
        {
            buf.clear();
            lost += r.drain_into(&mut buf);
            got.extend_from_slice(&buf);
            std::thread::yield_now();
        }
        producer.join().unwrap();
        assert!(
            got.windows(2).all(|w| w[1] > w[0]),
            "out of order or duplicated"
        );
        assert!(
            got.iter()
                .all(|&v| v >= 0.0 && v < N as f32 && v.fract() == 0.0)
        );
        assert_eq!(
            got.len() + lost,
            N,
            "every sample delivered or counted lost"
        );
    }
}
