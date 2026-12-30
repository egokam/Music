//! The covers held by the renderer. Each one takes memory for as long as it
//! lives, so only the most recently drawn are kept.

use std::cell::Cell;
use std::collections::HashMap;

use rust_glass::prelude::{Color, ImageId};

/// Covers kept beyond the ones on screen: enough to scroll back and forth
/// without downloading again.
pub(super) const CAPACITY: usize = 200;
/// Memory the kept covers may take, as the large ones weigh far more than rows.
const BUDGET: usize = 128 * 1024 * 1024;

pub(super) struct Cover {
    pub image: ImageId,
    /// The blurred copy drawn behind the lyrics.
    pub backdrop: Option<ImageId>,
    /// The color the interface takes while its song is in the player.
    pub color: Option<Color>,
    bytes: usize,
    used: Cell<u64>,
}

#[derive(Default)]
pub(super) struct ArtworkCache {
    covers: HashMap<String, Cover>,
    frame: u64,
}

impl ArtworkCache {
    pub fn contains(&self, url: &str) -> bool {
        self.covers.contains_key(url)
    }

    /// Inserts a texture and returns the previous one, if any. The caller must
    /// remove the returned GPU image; dropping a `Cover` alone does not free it.
    pub fn insert(
        &mut self,
        url: String,
        image: ImageId,
        backdrop: Option<ImageId>,
    ) -> Option<Cover> {
        let used = Cell::new(self.frame);
        let cover = Cover {
            image,
            backdrop,
            color: None,
            bytes: 0,
            used,
        };
        self.covers.insert(url, cover)
    }

    pub fn set_color(&mut self, url: &str, color: Color) {
        if let Some(cover) = self.covers.get_mut(url) {
            cover.color = Some(color);
        }
    }

    pub fn set_bytes(&mut self, url: &str, bytes: usize) {
        if let Some(cover) = self.covers.get_mut(url) {
            cover.bytes = bytes;
        }
    }

    /// Forgets every cover, whose images are already gone, and returns their
    /// addresses.
    pub fn clear(&mut self) -> Vec<String> {
        self.covers.drain().map(|(url, _)| url).collect()
    }

    /// The cover of `url`, marked as drawn in this frame.
    pub fn get(&self, url: &str) -> Option<&Cover> {
        let cover = self.covers.get(url)?;
        cover.used.set(self.frame);
        Some(cover)
    }

    /// The cover of `url` for something that may be scrolled out of sight, which
    /// therefore does not keep it alive.
    pub fn peek(&self, url: &str) -> Option<&Cover> {
        self.covers.get(url)
    }

    /// Starts a new frame and takes out the covers drawn longest ago until
    /// `capacity` are left, within the memory budget. Those drawn in the last
    /// frame always stay.
    pub fn next_frame(&mut self, capacity: usize) -> Vec<(String, Cover)> {
        let drawn = self.frame;
        self.frame += 1;
        let mut excess = self.covers.len().saturating_sub(capacity);
        let mut bytes: usize = self.covers.values().map(|cover| cover.bytes).sum();
        if excess == 0 && bytes <= BUDGET {
            return Vec::new();
        }
        let mut old: Vec<(u64, String)> = self
            .covers
            .iter()
            .filter(|(_, cover)| cover.used.get() < drawn)
            .map(|(url, cover)| (cover.used.get(), url.clone()))
            .collect();
        old.sort();
        let mut evicted = Vec::new();
        for (_, url) in old {
            if excess == 0 && bytes <= BUDGET {
                break;
            }
            if let Some((url, cover)) = self.covers.remove_entry(&url) {
                excess = excess.saturating_sub(1);
                bytes -= cover.bytes;
                evicted.push((url, cover));
            }
        }
        evicted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled(count: u32) -> ArtworkCache {
        let mut cache = ArtworkCache::default();
        for n in 0..count {
            cache.next_frame(usize::MAX);
            let _ = cache.insert(n.to_string(), ImageId(n), None);
        }
        cache
    }

    fn urls(evicted: &[(String, Cover)]) -> Vec<&str> {
        evicted.iter().map(|(url, _)| url.as_str()).collect()
    }

    #[test]
    fn the_cover_drawn_longest_ago_goes_first() {
        let mut cache = filled(4);
        cache.get("0");
        assert_eq!(urls(&cache.next_frame(2)), ["1", "2"]);
        assert!(cache.contains("0") && cache.contains("3"));
    }

    #[test]
    fn large_covers_are_freed_before_the_count_is_reached() {
        let mut cache = filled(3);
        for n in ["0", "1", "2"] {
            cache.set_bytes(n, BUDGET / 2);
        }
        assert_eq!(urls(&cache.next_frame(10)), ["0"]);
    }

    #[test]
    fn peeking_does_not_keep_a_cover() {
        let mut cache = filled(3);
        cache.peek("0");
        assert_eq!(urls(&cache.next_frame(2)), ["0"]);
    }

    #[test]
    fn covers_on_screen_stay_even_over_capacity() {
        let mut cache = filled(3);
        cache.next_frame(usize::MAX);
        for n in ["0", "1", "2"] {
            cache.get(n);
        }
        assert!(cache.next_frame(1).is_empty());
    }
}

#[cfg(test)]
mod replacement_tests {
    use super::*;

    #[test]
    fn replacing_a_cover_returns_the_old_gpu_images() {
        let mut cache = ArtworkCache::default();
        assert!(cache
            .insert("cover".into(), ImageId(1), Some(ImageId(2)))
            .is_none());
        let previous = cache
            .insert("cover".into(), ImageId(3), Some(ImageId(4)))
            .expect("previous texture");
        assert_eq!(previous.image.0, 1);
        assert_eq!(previous.backdrop.map(|image| image.0), Some(2));
    }
}
