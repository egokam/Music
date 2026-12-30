//! Verifies that the realtime bridge callback does not allocate on the heap.
//!
//! The allocator counter is process-wide, but this test binary has only this test,
//! so any allocation after warm-up must come from the callback or the decode thread.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use am_audio::engine::{Deck, Mixer, MixerPacker};
use am_audio::TrackSource;
use am_core::{ChannelLayout, Codec, SampleKind, SourceQuality};
use am_output::Packer;
use parking_lot::Mutex;

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

struct EndlessS24;

impl TrackSource for EndlessS24 {
    fn describe(&self) -> String {
        "endless S24 silence".into()
    }

    fn quality(&self) -> SourceQuality {
        SourceQuality::new(Codec::Alac, SampleKind::S24, 44_100, ChannelLayout::Stereo)
    }

    fn duration(&self) -> Option<Duration> {
        None
    }

    fn read(&mut self, out: &mut [u8]) -> am_audio::Result<usize> {
        out.fill(0);
        Ok(out.len())
    }

    fn seek(&mut self, _to: Duration) -> am_audio::Result<()> {
        Ok(())
    }

    fn is_exhausted(&self) -> bool {
        false
    }
}

#[test]
fn bridge_callback_does_not_allocate_after_warmup() {
    use am_audio::Effect;
    let capacity = 1 << 20;
    let deck = Deck::start(Box::new(EndlessS24), capacity);
    let deadline = Instant::now() + Duration::from_secs(2);
    while deck.ring.len() < capacity / 2 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!deck.ring.is_empty(), "decoder did not fill the ring");

    let mixer = Arc::new(Mutex::new(Mixer::new(1.0)));
    mixer.lock().a = Some(deck);
    let sink = am_output::DeviceFormat::new(SampleKind::S24, 192_000, 2);
    let (mut packer, _slot) = MixerPacker::new(mixer.clone(), sink);
    let frames = 480;
    let mut out = vec![0u8; frames * 8];
    for _ in 0..200 {
        packer.fill(&mut out, frames);
    }

    // The room is made the first time it is asked for.
    mixer.lock().effect = Effect::new(1.5, 1.0);
    for _ in 0..50 {
        packer.fill(&mut out, frames);
    }

    ALLOCATIONS.store(0, Ordering::Relaxed);
    let mut slowest = Duration::ZERO;
    for turn in 0..2_000 {
        if turn % 40 == 0 {
            // Somebody plays with the sliders.
            let part = (turn / 40 % 5) as f32 / 4.0;
            mixer.lock().effect = Effect::new(0.5 + part, 0.2 + part * 0.8);
        }
        let begins = Instant::now();
        packer.fill(&mut out, frames);
        slowest = slowest.max(begins.elapsed());
    }
    let allocated = ALLOCATIONS.load(Ordering::Relaxed);
    println!("slowest callback: {slowest:?}");
    assert_eq!(allocated, 0, "the realtime callback allocated on the heap");
}
