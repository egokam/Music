//! Detect a receiver looping our one resource between two transport polls.
use super::{TrackMeta, TransportState};

pub(super) struct SamsungProgress {
    resource: String,
    duration: f64,
    last_playing: Option<f64>,
    seek: Option<(f64, u8)>,
    pub(super) stopped: bool,
}

impl SamsungProgress {
    pub(super) fn new(meta: &TrackMeta) -> Self {
        Self {
            resource: meta.media_url.clone(),
            duration: meta.dlna_mp3.map_or_else(
                || meta.duration_secs.unwrap_or_default() as f64,
                |mp3| mp3.duration_ms as f64 / 1000.,
            ),
            last_playing: None,
            seek: None,
            stopped: false,
        }
    }

    pub(super) fn interrupt(&mut self) {
        self.last_playing = None;
        self.seek = None;
    }

    pub(super) fn seek(&mut self, seconds: u64) {
        self.last_playing = None;
        // The first few responses may still describe the pre-seek position.
        self.seek = Some((seconds as f64, 3));
    }

    pub(super) fn restarted(&mut self, state: &TransportState) -> bool {
        if self.stopped || state.error_occurred || state.state == "TRANSITIONING" {
            return false;
        }
        if state.state != "PLAYING" {
            self.last_playing = None;
            return false;
        }
        if !matches!(state.current_uri.as_str(), "" | "NOT_IMPLEMENTED")
            && state.current_uri != self.resource
        {
            self.last_playing = None;
            return false;
        }
        let Some(pos) = state.position_secs else {
            return false;
        };
        if let Some((target, remaining)) = self.seek.take() {
            if (pos - target).abs() > 3. && remaining > 1 {
                self.seek = Some((target, remaining - 1));
                return false;
            }
        }
        // The TV reports whole seconds and can revise the duration after loading.
        // Compare against the duration *before* the reset. Keep the last playing
        // sample across TRANSITIONING, which can briefly report 0/0.
        let window = 3.0_f64.min(self.duration / 3.);
        if self.duration > 0.
            && pos <= window
            && self
                .last_playing
                .is_some_and(|prev| prev >= self.duration - window && prev > pos + 1.)
        {
            return true;
        }
        self.last_playing = Some(pos);
        if state.duration_secs > 0. {
            self.duration = state.duration_secs;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(position_secs: f64) -> TransportState {
        TransportState {
            state: "PLAYING".into(),
            position_secs: Some(position_secs),
            duration_secs: 180.,
            current_uri: "A".into(),
            ..Default::default()
        }
    }

    #[test]
    fn only_an_unrequested_return_from_the_end_of_our_resource_counts() {
        let mut tv = SamsungProgress {
            resource: "A".into(),
            duration: 180.,
            last_playing: None,
            seek: None,
            stopped: false,
        };
        assert!(!tv.restarted(&sample(0.)));
        assert!(!tv.restarted(&sample(90.)));
        assert!(!tv.restarted(&sample(0.)));
        assert!(!tv.restarted(&sample(179.)));
        tv.seek(0);
        assert!(!tv.restarted(&sample(180.)));
        assert!(!tv.restarted(&sample(0.)));
        assert!(!tv.restarted(&sample(179.)));
        assert!(!tv.restarted(&TransportState {
            state: "PAUSED_PLAYBACK".into(),
            ..sample(0.)
        }));
        assert!(!tv.restarted(&sample(1.)));
        assert!(!tv.restarted(&sample(179.)));
        assert!(!tv.restarted(&TransportState {
            current_uri: "B".into(),
            ..sample(0.)
        }));
        assert!(!tv.restarted(&sample(179.)));
        assert!(!tv.restarted(&sample(180.)));
        assert!(!tv.restarted(&TransportState {
            position_secs: None,
            ..sample(0.)
        }));
        assert!(tv.restarted(&sample(1.)));
    }
}
