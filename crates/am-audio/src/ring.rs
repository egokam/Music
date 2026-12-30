//! Lock-free single-producer single-consumer byte ring.
//!
//! The decoder thread is the producer and the audio callback the consumer, so the
//! ring is allocation-free on both sides and never blocks the callback for longer
//! than a copy. Capacity is in bytes and is rounded up to a power of two so the
//! wrap-around is a mask instead of a modulo.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

pub struct RingBuffer {
    data: Box<[AtomicUsize]>,
    capacity: usize,
    read: AtomicUsize,
    write: AtomicUsize,
    /// Bytes pushed but not yet consumed, for fast emptiness checks.
    len: AtomicUsize,
}

impl RingBuffer {
    /// Allocates a ring of at least `bytes`, rounded up to a power of two.
    pub fn with_capacity(bytes: usize) -> Arc<Self> {
        let capacity = bytes.max(1024).next_power_of_two();
        let mut data = Vec::with_capacity(capacity);
        data.resize_with(capacity, || AtomicUsize::new(0));
        Arc::new(Self {
            data: data.into_boxed_slice(),
            capacity,
            read: AtomicUsize::new(0),
            write: AtomicUsize::new(0),
            len: AtomicUsize::new(0),
        })
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn len(&self) -> usize {
        self.len.load(Ordering::Acquire)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn free(&self) -> usize {
        self.capacity - self.len()
    }

    /// Pushes as much of `input` as fits; returns the number of bytes accepted.
    pub fn push(&self, input: &[u8]) -> usize {
        let room = self.free();
        let n = input.len().min(room);
        if n == 0 {
            return 0;
        }
        let mut write = self.write.load(Ordering::Relaxed);
        for &byte in &input[..n] {
            self.data[write & (self.capacity - 1)].store(usize::from(byte), Ordering::Relaxed);
            write = write.wrapping_add(1);
        }
        self.write.store(write, Ordering::Release);
        self.len.fetch_add(n, Ordering::Release);
        n
    }

    /// Pops as much as `out` can hold; returns the number of bytes produced.
    pub fn pop(&self, out: &mut [u8]) -> usize {
        let available = self.len();
        let n = out.len().min(available);
        if n == 0 {
            return 0;
        }
        let mut read = self.read.load(Ordering::Relaxed);
        for slot in out.iter_mut().take(n) {
            *slot = self.data[read & (self.capacity - 1)].load(Ordering::Relaxed) as u8;
            read = read.wrapping_add(1);
        }
        self.read.store(read, Ordering::Release);
        self.len.fetch_sub(n, Ordering::Release);
        n
    }

    /// Like [`Self::pop`], but only takes whole frames of `frame_bytes`.
    ///
    /// The producer can leave a frame half written. Consuming that half would shift
    /// every later sample, which plays as loud noise until the ring is cleared.
    pub fn pop_frames(&self, out: &mut [u8], frame_bytes: usize) -> usize {
        let step = frame_bytes.max(1);
        let n = out.len().min(self.len()) / step * step;
        self.pop(&mut out[..n])
    }

    /// Drops everything buffered.
    pub fn clear(&self) {
        let w = self.write.load(Ordering::Acquire);
        self.read.store(w, Ordering::Release);
        self.len.store(0, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fifo_order_is_preserved() {
        let ring = RingBuffer::with_capacity(4096);
        assert_eq!(ring.push(&[1, 2, 3, 4]), 4);
        assert_eq!(ring.len(), 4);
        let mut out = [0u8; 2];
        assert_eq!(ring.pop(&mut out), 2);
        assert_eq!(out, [1, 2]);
        assert_eq!(ring.len(), 2);
    }

    #[test]
    fn push_stops_when_full_without_overwriting() {
        let ring = RingBuffer::with_capacity(1024);
        let big = vec![7u8; ring.capacity() + 100];
        let accepted = ring.push(&big);
        assert_eq!(accepted, ring.capacity());
        assert_eq!(ring.free(), 0);
        assert_eq!(ring.push(&[9u8]), 0);
    }

    #[test]
    fn pop_beyond_length_is_bounded() {
        let ring = RingBuffer::with_capacity(4096);
        ring.push(&[1, 2, 3]);
        let mut out = [0u8; 8];
        assert_eq!(ring.pop(&mut out), 3);
        assert_eq!(ring.pop(&mut out), 0);
        assert_eq!(&out[..3], &[1, 2, 3]);
    }

    #[test]
    fn clear_discards_pending() {
        let ring = RingBuffer::with_capacity(4096);
        ring.push(&[5; 100]);
        ring.clear();
        assert!(ring.is_empty());
        assert_eq!(ring.free(), ring.capacity());
    }

    #[test]
    fn wraps_around() {
        let ring = RingBuffer::with_capacity(1024);
        let cap = ring.capacity();
        let mut out = vec![0u8; cap];
        // Advance the read head, then push past the end of the linear region.
        ring.push(&vec![1u8; cap - 8]);
        assert_eq!(ring.pop(&mut out), cap - 8);
        assert_eq!(ring.push(&[2u8; 32]), 32);
        let mut small = [0u8; 32];
        assert_eq!(ring.pop(&mut small), 32);
        assert!(small.iter().all(|&b| b == 2));
    }
}
