//! A bounded SPSC ring for one probe channel (SK6, SD11, SINV4).

use std::cell::UnsafeCell;
use std::sync::{
    Arc,
    atomic::{AtomicU64, AtomicUsize, Ordering},
};

pub const SAMPLE_RING_CAPACITY: usize = 65_536;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Sample {
    pub t: f64,
    pub y: f64,
}

pub struct SampleRing {
    slots: Box<[UnsafeCell<Sample>]>,
    read: AtomicUsize,
    written: AtomicUsize,
    dropped: AtomicU64,
}

// SAFETY: The unique producer owns free slots and the unique consumer owns published
// slots. Release stores publish writes and return slots after reads. The other
// endpoint acquires the corresponding cursor before accessing those slots.
unsafe impl Sync for SampleRing {}

pub struct SampleRingProducer(Arc<SampleRing>);
pub struct SampleRingConsumer(Arc<SampleRing>);

impl SampleRing {
    /// Creates one channel and returns its unique endpoints.
    pub fn split() -> (SampleRingProducer, SampleRingConsumer) {
        let ring = Arc::new(Self {
            slots: (0..SAMPLE_RING_CAPACITY)
                .map(|_| UnsafeCell::new(Sample::default()))
                .collect(),
            read: AtomicUsize::new(0),
            written: AtomicUsize::new(0),
            dropped: AtomicU64::new(0),
        });
        (
            SampleRingProducer(Arc::clone(&ring)),
            SampleRingConsumer(ring),
        )
    }
}

impl SampleRingProducer {
    /// Returns false and drops the incoming sample when all slots are occupied.
    pub fn push(&mut self, sample: Sample) -> bool {
        let ring = &self.0;
        let written = ring.written.load(Ordering::Relaxed);
        let read = ring.read.load(Ordering::Acquire);
        if written.wrapping_sub(read) == SAMPLE_RING_CAPACITY {
            // The producer is the sole writer. Saturate to keep the count monotonic.
            let dropped = ring.dropped.load(Ordering::Relaxed);
            ring.dropped
                .store(dropped.saturating_add(1), Ordering::Relaxed);
            return false;
        }
        // SAFETY: The acquired read cursor grants exclusive access to this free slot.
        unsafe { *ring.slots[written & (SAMPLE_RING_CAPACITY - 1)].get() = sample };
        ring.written
            .store(written.wrapping_add(1), Ordering::Release);
        true
    }

    pub fn dropped_count(&self) -> u64 {
        self.0.dropped.load(Ordering::Relaxed)
    }
}

impl SampleRingConsumer {
    pub fn pop(&mut self) -> Option<Sample> {
        let ring = &self.0;
        let read = ring.read.load(Ordering::Relaxed);
        if read == ring.written.load(Ordering::Acquire) {
            return None;
        }
        // SAFETY: The slot is published and remains ours until the release below.
        let sample = unsafe { *ring.slots[read & (SAMPLE_RING_CAPACITY - 1)].get() };
        ring.read.store(read.wrapping_add(1), Ordering::Release);
        Some(sample)
    }

    pub fn dropped_count(&self) -> u64 {
        self.0.dropped.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;
    use std::thread;

    struct CountingAlloc;

    thread_local! {
        static ALLOCATIONS: Cell<Option<usize>> = const { Cell::new(None) };
    }

    #[global_allocator]
    static ALLOCATOR: CountingAlloc = CountingAlloc;

    // SAFETY: The allocator forwards the original pointer and layout to System.
    unsafe impl GlobalAlloc for CountingAlloc {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let _ = ALLOCATIONS.try_with(|count| count.set(count.get().map(|n| n + 1)));
            unsafe { System.alloc(layout) }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            unsafe { System.dealloc(ptr, layout) }
        }
    }

    fn sample(i: usize) -> Sample {
        Sample {
            t: i as f64,
            y: -(i as f64),
        }
    }

    #[test]
    fn sinv4_push_pop_and_overrun_do_not_allocate() {
        let (mut tx, mut rx) = SampleRing::split();
        ALLOCATIONS.with(|count| count.set(Some(0)));
        for i in 0..SAMPLE_RING_CAPACITY {
            assert!(tx.push(sample(i)));
        }
        assert!(!tx.push(sample(SAMPLE_RING_CAPACITY)));
        for i in 0..SAMPLE_RING_CAPACITY {
            assert_eq!(rx.pop(), Some(sample(i)));
        }
        assert_eq!(rx.pop(), None);
        for i in 0..SAMPLE_RING_CAPACITY {
            assert!(tx.push(sample(i)));
        }
        for i in 0..SAMPLE_RING_CAPACITY {
            assert_eq!(rx.pop(), Some(sample(i)));
        }
        assert_eq!(rx.pop(), None);
        assert_eq!(ALLOCATIONS.with(|count| count.replace(None)), Some(0));
    }

    #[test]
    fn sinv4_concurrent_fifo_and_exact_drops() {
        const FORCED_DROPS: usize = 109;
        const ATTEMPTS: usize = 12 * SAMPLE_RING_CAPACITY;
        let (mut tx, mut rx) = SampleRing::split();
        let start = std::sync::Barrier::new(2);
        let finished = std::sync::atomic::AtomicBool::new(false);
        thread::scope(|scope| {
            let producer = scope.spawn(|| {
                // Guarantee overrun while the consumer is stalled.
                let mut accepted = Vec::with_capacity(ATTEMPTS);
                for i in 0..SAMPLE_RING_CAPACITY + FORCED_DROPS {
                    if tx.push(sample(i)) {
                        accepted.push(sample(i));
                    }
                }
                assert_eq!(accepted.len(), SAMPLE_RING_CAPACITY);
                assert_eq!(tx.dropped_count(), FORCED_DROPS as u64);
                start.wait();
                for i in SAMPLE_RING_CAPACITY + FORCED_DROPS..ATTEMPTS {
                    if tx.push(sample(i)) {
                        accepted.push(sample(i));
                    }
                }
                finished.store(true, Ordering::Release);
                accepted
            });
            let mut received = Vec::with_capacity(ATTEMPTS);
            start.wait();
            while !finished.load(Ordering::Acquire) {
                if let Some(value) = rx.pop() {
                    received.push(value);
                } else {
                    thread::yield_now();
                }
            }
            while let Some(value) = rx.pop() {
                received.push(value);
            }
            assert_eq!(received, producer.join().unwrap());
            assert_eq!(rx.dropped_count() as usize, ATTEMPTS - received.len());
        });
    }
}
