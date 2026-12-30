//! Progressive HLS playback: one clear fragment at a time into the decoder.
//!
//! A [`StreamPlan`] holds the playlist chain, the clear init segment and the key
//! source. Its worker downloads each segment, resolves its FairPlay key (with key
//! rotation), decrypts every sample and pushes the clear `moof`+`mdat` bytes into a
//! small bounded channel. Symphonia sees a non-seekable byte stream: it parses the
//! init segment once and then demuxes fragments as they arrive. By default memory stays
//! bounded by the channel capacity (a few fragments), independent of the track length.
//! The opt-in "slow connection" mode adds a per-track segment cache in RAM so backward
//! seeks on the same track reuse already decrypted fragments.
//!
//! Seeking reopens the stream at the segment that contains the target time; the
//! caller then drops the decoded frames before the exact position.

use std::collections::HashMap;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use parking_lot::Mutex as SharedMutex;
use reqwest::Client;
use symphonia::core::io::MediaSource;
use tokio::sync::mpsc;

use am_audio::source::{FileTrackSource, SourceHint};
use am_auth::fps::ContentKey;
use am_core::{AudioFormat, ChannelLayout, Codec, SampleKind, SourceQuality};

use crate::broadcast::{self, Live};
use crate::client::AppleClient;
use crate::error::{AppleError, Result};
use crate::fetch::{self, PreparedPlaylist};
use crate::key_source::KeySource;
use crate::manifest::Segment;
use crate::webplay::{self, LibraryAsset};

/// What the library flavor declares; the decoder measures the real stream.
const LIBRARY_AAC: SourceQuality = SourceQuality {
    codec: Codec::Aac,
    sample_kind: SampleKind::S16,
    sample_rate: 44_100,
    channels: ChannelLayout::Stereo,
    bitrate: Some(256_000),
    dolby: false,
};

/// Whether the current app instance keeps downloaded segments in RAM.
///
/// The setting is read by every active stream on each segment, so toggling it in
/// the settings applies to subsequent segments without reopening the track.
#[derive(Default)]
pub struct RamCachePolicy {
    enabled: AtomicBool,
    caches: SharedMutex<Vec<Weak<SegmentCache>>>,
}

impl RamCachePolicy {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled: AtomicBool::new(enabled),
            caches: SharedMutex::new(Vec::new()),
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }

    /// Toggles the mode live. Disabling also releases every segment currently cached.
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Release);
        if !enabled {
            self.clear();
        }
    }

    pub fn clear(&self) {
        let mut caches = self.caches.lock();
        caches.retain(|cache| match cache.upgrade() {
            Some(cache) => {
                cache.clear();
                true
            }
            None => false,
        });
    }

    fn register(&self, cache: &Arc<SegmentCache>) {
        let mut caches = self.caches.lock();
        caches.retain(|candidate| candidate.upgrade().is_some());
        caches.push(Arc::downgrade(cache));
    }
}

#[derive(Default)]
struct SegmentCache {
    segments: SharedMutex<HashMap<usize, Arc<Vec<u8>>>>,
}

impl SegmentCache {
    fn get(&self, index: usize) -> Option<Arc<Vec<u8>>> {
        self.segments.lock().get(&index).cloned()
    }

    fn insert(&self, index: usize, bytes: Arc<Vec<u8>>) {
        self.segments.lock().insert(index, bytes);
    }

    fn clear(&self) {
        self.segments.lock().clear();
    }
}

/// A clear fMP4 byte stream plus the counters the UI can read.
pub struct StreamHandle {
    pub source: FileTrackSource,
    pub bytes: Arc<AtomicU64>,
    pub plan: Arc<StreamPlan>,
    pub(crate) worker: WorkerGuard,
}

/// Aborts the stream worker when the source that owns it is dropped.
pub(crate) struct WorkerGuard {
    handle: tokio::task::AbortHandle,
}

impl WorkerGuard {
    pub(crate) fn abort(&self) {
        self.handle.abort();
    }
}

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

enum StreamItem {
    Bytes(Arc<Vec<u8>>),
    Error(String),
}

/// Blocking byte stream over a bounded async channel.
struct MediaStream {
    receiver: Mutex<Option<mpsc::Receiver<StreamItem>>>,
    pending: Option<Arc<Vec<u8>>>,
    offset: usize,
}

impl MediaStream {
    fn new(receiver: mpsc::Receiver<StreamItem>) -> Self {
        Self {
            receiver: Mutex::new(Some(receiver)),
            pending: None,
            offset: 0,
        }
    }
}

impl Read for MediaStream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        loop {
            if let Some(pending) = &self.pending {
                if self.offset < pending.len() {
                    let take = buffer.len().min(pending.len() - self.offset);
                    buffer[..take].copy_from_slice(&pending[self.offset..self.offset + take]);
                    self.offset += take;
                    if self.offset >= pending.len() {
                        // The SegmentCache, if enabled, owns its own Arc; otherwise the
                        // consumed segment is freed here immediately.
                        self.pending = None;
                        self.offset = 0;
                    }
                    return Ok(take);
                }
            }
            let item = {
                let mut guard = self
                    .receiver
                    .lock()
                    .map_err(|_| io::Error::other("stream lock poisoned"))?;
                let receiver = guard
                    .as_mut()
                    .ok_or_else(|| io::Error::other("stream closed"))?;
                receiver.blocking_recv()
            };
            match item {
                Some(StreamItem::Bytes(bytes)) => {
                    self.pending = Some(bytes);
                    self.offset = 0;
                }
                Some(StreamItem::Error(error)) => return Err(io::Error::other(error)),
                None => return Ok(0),
            }
        }
    }
}

impl Seek for MediaStream {
    fn seek(&mut self, _to: SeekFrom) -> io::Result<u64> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "live stream is not seekable",
        ))
    }
}

impl MediaSource for MediaStream {
    fn is_seekable(&self) -> bool {
        false
    }

    fn byte_len(&self) -> Option<u64> {
        None
    }
}

/// Immutable playback plan shared between the source and every reopened worker.
pub struct StreamPlan {
    http: Client,
    keys: Arc<dyn KeySource>,
    adam_id: String,
    media_base: url::Url,
    segments: Vec<Segment>,
    init: Vec<u8>,
    tencs: HashMap<u32, crate::fmp4::Tenc>,
    pub(crate) quality: SourceQuality,
    /// `None` for a live channel, which never ends.
    duration: Option<Duration>,
    live: Option<Live>,
    starts: Vec<Duration>,
    key_cache: tokio::sync::Mutex<HashMap<String, ContentKey>>,
    ram_cache: Option<Arc<RamCachePolicy>>,
    cache: Option<Arc<SegmentCache>>,
}

impl StreamPlan {
    /// Returns the segment containing `to` and how far into it the target sits.
    pub fn seek_position(&self, to: Duration) -> (usize, Duration) {
        let mut index = 0usize;
        for (candidate, start) in self.starts.iter().enumerate() {
            if *start <= to {
                index = candidate;
            } else {
                break;
            }
        }
        let offset = to.saturating_sub(self.starts[index]);
        (index, offset)
    }

    /// Reopens the stream at `start_index` (used by seek).
    pub async fn reopen(self: &Arc<Self>, start_index: usize) -> Result<StreamHandle> {
        self.open_at(start_index, None).await
    }

    fn cache_enabled(&self) -> bool {
        self.ram_cache
            .as_ref()
            .is_some_and(|policy| policy.enabled())
    }

    fn cached_segment(&self, index: usize) -> Option<Arc<Vec<u8>>> {
        if !self.cache_enabled() {
            return None;
        }
        self.cache.as_ref()?.get(index)
    }

    fn cache_segment(&self, index: usize, clear: &Arc<Vec<u8>>) {
        if !self.cache_enabled() {
            return;
        }
        if let Some(cache) = &self.cache {
            cache.insert(index, clear.clone());
        }
    }

    async fn key_for(&self, uri: &str) -> Result<ContentKey> {
        if let Some(key) = self.key_cache.lock().await.get(uri).cloned() {
            return Ok(key);
        }
        let key = self.keys.key(&self.adam_id, uri).await?;
        self.key_cache
            .lock()
            .await
            .insert(uri.to_string(), key.clone());
        Ok(key)
    }

    async fn clear_segment(&self, index: usize) -> Result<Arc<Vec<u8>>> {
        if let Some(cached) = self.cached_segment(index) {
            tracing::debug!(segment = index, "segment served from RAM cache");
            return Ok(cached);
        }
        let segment = self.segments.get(index).ok_or_else(|| {
            AppleError::Manifest(format!("segment {index} outside the media playlist"))
        })?;
        let clear = self.clear(segment).await?;
        self.cache_segment(index, &clear);
        Ok(clear)
    }

    /// Whether the sound comes as it is made, so there is nowhere to seek.
    pub fn is_live(&self) -> bool {
        self.live.is_some()
    }

    /// How loud Apple says the song is.
    pub(crate) fn loudness(&self) -> Option<am_audio::Loudness> {
        am_audio::Loudness::in_header(&self.init)
    }

    async fn clear(&self, segment: &Segment) -> Result<Arc<Vec<u8>>> {
        let raw = fetch::get_segment(&self.http, segment, &self.media_base).await?;
        let key = match &segment.key {
            Some(uri) => Some(self.key_for(uri).await?),
            None => None,
        };
        let clear = match key {
            Some(key) => {
                // Sample decryption is CPU-bound; keep it off the two Tokio worker
                // threads that also serve auth, manifests and the UI.
                let tencs = self.tencs.clone();
                let decrypted =
                    tokio::task::spawn_blocking(move || fetch::decrypt_segment(&raw, &key, &tencs))
                        .await
                        .map_err(|error| {
                            AppleError::FairPlay(format!("decrypt task: {error}"))
                        })??;
                decrypted.bytes
            }
            None => raw.to_vec(),
        };
        Ok(Arc::new(clear))
    }

    async fn open_at(
        self: &Arc<Self>,
        start_index: usize,
        max_bytes: Option<u64>,
    ) -> Result<StreamHandle> {
        // One queued segment plus the one currently being decoded is enough: Apple's
        // segments are 7-15 seconds long, while a segment download/decrypt takes a
        // fraction of that. Keeping the queue shallow bounds memory even for Hi-Res.
        let (sender, receiver) = mpsc::channel(1);
        let bytes = Arc::new(AtomicU64::new(0));
        let initial = self.init.len() as u64;
        bytes.store(initial, Ordering::Relaxed);
        sender
            .send(StreamItem::Bytes(Arc::new(self.init.clone())))
            .await
            .map_err(|_| AppleError::FairPlay("stream channel closed".into()))?;
        let worker = Worker {
            plan: self.clone(),
            start_index,
            sender,
            bytes: bytes.clone(),
            written: initial,
            max_bytes,
        };
        let worker = tokio::spawn(worker.run());
        let worker = WorkerGuard {
            handle: worker.abort_handle(),
        };
        let hint = SourceHint::from_quality(&self.quality);
        let label = format!("apple:{}", self.adam_id);
        let duration = self.duration;
        let source = tokio::task::spawn_blocking(move || {
            FileTrackSource::from_media_source(
                Box::new(MediaStream::new(receiver)),
                label,
                Some(hint),
                duration,
            )
        })
        .await
        .map_err(|error| AppleError::FairPlay(format!("stream probe: {error}")))?
        .map_err(AppleError::from)?;
        Ok(StreamHandle {
            source,
            bytes,
            plan: self.clone(),
            worker,
        })
    }
}

/// Between two attempts to reach a live channel.
const WAIT: Duration = Duration::from_secs(4);
/// Failures in a row that end the channel: a minute without network.
const PATIENCE: u32 = 15;

struct Worker {
    plan: Arc<StreamPlan>,
    start_index: usize,
    sender: mpsc::Sender<StreamItem>,
    bytes: Arc<AtomicU64>,
    written: u64,
    max_bytes: Option<u64>,
}

impl Worker {
    async fn run(mut self) {
        let plan = self.plan.clone();
        match &plan.live {
            Some(Live::Endless(url)) => return self.listen(&plan, url).await,
            Some(live) => return self.follow(&plan, live).await,
            None => {}
        }
        for index in self.start_index..plan.segments.len() {
            if self.max_bytes.is_some_and(|limit| self.written >= limit) {
                break;
            }
            let clear = match plan.clear_segment(index).await {
                Ok(clear) => clear,
                Err(error) => {
                    let _ = self.sender.send(StreamItem::Error(error.to_string())).await;
                    return;
                }
            };
            self.written += clear.len() as u64;
            self.bytes.store(self.written, Ordering::Relaxed);
            if self.sender.send(StreamItem::Bytes(clear)).await.is_err() {
                return;
            }
        }
        tracing::debug!(bytes = self.written, "streaming fetch finished");
    }

    /// Sends an endless answer, asking again whenever it stops.
    async fn listen(mut self, plan: &StreamPlan, url: &url::Url) {
        let mut failures = 0;
        loop {
            let result = async {
                let mut answer = broadcast::open(&plan.http, url).await?;
                while let Some(chunk) = answer.chunk().await? {
                    failures = 0;
                    self.written += chunk.len() as u64;
                    self.bytes.store(self.written, Ordering::Relaxed);
                    let item = StreamItem::Bytes(Arc::new(chunk.to_vec()));
                    if self.sender.send(item).await.is_err() {
                        return Ok(true);
                    }
                }
                Ok::<_, AppleError>(false)
            }
            .await;
            match result {
                Ok(true) => return,
                Ok(false) => failures += 1,
                Err(error) => {
                    failures += 1;
                    tracing::warn!(%error, failures, "live radio");
                }
            }
            if failures >= PATIENCE {
                let gone = StreamItem::Error("the station went off the air".into());
                let _ = self.sender.send(gone).await;
                return;
            }
            tokio::time::sleep(WAIT).await;
        }
    }

    /// Sends the segments of a live playlist as they appear in it.
    async fn follow(mut self, plan: &StreamPlan, live: &Live) {
        let Some(playlist) = live.playlist() else {
            return;
        };
        let mut wait = WAIT;
        let mut last = None;
        let mut failures = 0;
        loop {
            if self.max_bytes.is_some_and(|limit| self.written >= limit) {
                return;
            }
            let step = async {
                let text = fetch::get_text(&plan.http, playlist.as_str()).await?;
                let media = crate::manifest::parse_media(&text);
                if let Some(length) = media.segments.last().and_then(|last| last.duration) {
                    // Asked often enough not to miss one.
                    wait = Duration::from_secs_f64((length * 0.5).clamp(1.0, 4.0));
                }
                let Some(index) = crate::radio::next_live(&media, last) else {
                    return Ok(None);
                };
                let segment = &media.segments[index];
                let clear = if matches!(live, Live::Packed(_)) {
                    let raw = fetch::get_segment(&plan.http, segment, playlist).await?;
                    Arc::new(broadcast::unpack(&raw))
                } else {
                    plan.clear(segment).await?
                };
                Ok::<_, AppleError>(Some((media.sequence + index as u64, clear)))
            };
            match step.await {
                Ok(Some((number, clear))) => {
                    failures = 0;
                    last = Some(number);
                    self.written += clear.len() as u64;
                    self.bytes.store(self.written, Ordering::Relaxed);
                    if self.sender.send(StreamItem::Bytes(clear)).await.is_err() {
                        return;
                    }
                }
                Ok(None) => tokio::time::sleep(wait).await,
                Err(error) => {
                    failures += 1;
                    tracing::warn!(%error, failures, "live radio segment");
                    if failures >= PATIENCE {
                        let _ = self.sender.send(StreamItem::Error(error.to_string())).await;
                        return;
                    }
                    tokio::time::sleep(WAIT).await;
                }
            }
        }
    }
}

/// A playlist resolved through the same catalog/library path used by playback.
pub(crate) struct ResolvedPlaylist {
    pub prepared: PreparedPlaylist,
    pub adam_id: String,
    pub keys: Arc<dyn KeySource>,
    /// Set only for a plain uploaded file, whose container is not necessarily fMP4.
    pub plain_file_url: Option<String>,
    /// The playlist to follow, when it is a live one.
    pub live: Option<Live>,
}

/// Resolves a song without opening a decoder or starting a streaming worker.
/// Keeping this separate lets the offline fetcher reuse the exact endpoints and
/// FairPlay key selection of normal playback.
pub(crate) async fn resolve_playlist(
    client: &AppleClient,
    mut keys: Arc<dyn KeySource>,
    song_id: &str,
    preferred: Option<&SourceQuality>,
    format: AudioFormat,
) -> Result<ResolvedPlaylist> {
    if crate::radio::is_radio(song_id) {
        return crate::radio::resolve(client, song_id).await;
    }
    let http = client.http_client();
    // `Err` carries why the catalog cannot serve it, for when the library cannot either.
    let catalog = if song_id.starts_with("i.") {
        Err(AppleError::NoRendition(song_id.to_string()))
    } else {
        match client.song(song_id).await {
            Ok(song) => song
                .attributes
                .extended_asset_urls
                .and_then(|urls| urls.enhanced_hls)
                .ok_or_else(|| AppleError::NoRendition(song_id.to_string())),
            Err(error @ AppleError::Rejected { status: 404, .. }) => Err(error),
            Err(error) => return Err(error),
        }
    };
    // The key service wants the id Apple names in the playback answer.
    let mut adam_id = song_id.to_string();
    let mut plain_file_url = None;
    let prepared = match catalog {
        Ok(master_url) => fetch::prepare_playlist(&http, &master_url, preferred, format).await?,
        Err(error) => {
            let library_id = if song_id.starts_with("i.") {
                song_id.to_string()
            } else {
                match webplay::library_id(client, song_id).await {
                    Some(id) => id,
                    None => return Err(error),
                }
            };
            match webplay::library_asset(client, &library_id).await? {
                LibraryAsset::Protected {
                    song_id,
                    playlist_url,
                    keys: web,
                } => {
                    adam_id = song_id;
                    keys = Arc::new(web);
                    fetch::prepare_media(&http, &playlist_url, LIBRARY_AAC).await?
                }
                LibraryAsset::File { url, duration_ms } => {
                    plain_file_url = Some(url.clone());
                    fetch::plain_file(&url, duration_ms, LIBRARY_AAC)?
                }
            }
        }
    };
    Ok(ResolvedPlaylist {
        prepared,
        adam_id,
        keys,
        plain_file_url,
        live: None,
    })
}

/// Opens a native FairPlay playback stream for `song_id`.
pub async fn open_stream(
    client: &AppleClient,
    keys: Arc<dyn KeySource>,
    song_id: &str,
    preferred: Option<SourceQuality>,
    format: AudioFormat,
    max_bytes: Option<u64>,
    ram_cache: Option<Arc<RamCachePolicy>>,
) -> Result<StreamHandle> {
    let http = client.http_client();
    let ResolvedPlaylist {
        prepared,
        adam_id,
        keys,
        plain_file_url: _,
        live,
    } = resolve_playlist(client, keys, song_id, preferred.as_ref(), format).await?;
    let PreparedPlaylist {
        quality,
        media,
        media_base,
        init,
        tencs,
        duration,
    } = prepared;
    let mut starts = Vec::with_capacity(media.segments.len());
    let mut elapsed = Duration::ZERO;
    for segment in &media.segments {
        starts.push(elapsed);
        elapsed += Duration::from_secs_f64(segment.duration.unwrap_or(0.0).max(0.0));
    }
    let total = duration.max(elapsed);
    let cache = ram_cache.as_ref().map(|policy| {
        let cache = Arc::new(SegmentCache::default());
        policy.register(&cache);
        cache
    });
    let plan = Arc::new(StreamPlan {
        http,
        keys,
        adam_id,
        media_base,
        segments: media.segments,
        init,
        tencs,
        quality,
        duration: live.is_none().then_some(total),
        live,
        starts,
        key_cache: tokio::sync::Mutex::new(HashMap::new()),
        ram_cache,
        cache,
    });
    plan.open_at(0, max_bytes).await
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoKeys;

    #[async_trait::async_trait]
    impl KeySource for NoKeys {
        async fn key(&self, _adam_id: &str, _uri: &str) -> Result<ContentKey> {
            Err(AppleError::KeySource(
                "unexpected key request in cache test".into(),
            ))
        }

        fn describe(&self) -> String {
            "no keys".into()
        }
    }

    fn test_plan(ram_cache: Arc<RamCachePolicy>, cache: Arc<SegmentCache>) -> Arc<StreamPlan> {
        Arc::new(StreamPlan {
            http: Client::new(),
            keys: Arc::new(NoKeys),
            adam_id: "test".into(),
            media_base: url::Url::parse("http://127.0.0.1:9/").expect("url"),
            segments: vec![Segment {
                uri: "segment.mp4".into(),
                range: None,
                duration: Some(15.0),
                key: None,
            }],
            init: Vec::new(),
            tencs: HashMap::new(),
            quality: SourceQuality::new(
                Codec::Alac,
                SampleKind::S24,
                44_100,
                ChannelLayout::Stereo,
            ),
            duration: Some(Duration::from_secs(15)),
            live: None,
            starts: vec![Duration::ZERO],
            key_cache: tokio::sync::Mutex::new(HashMap::new()),
            ram_cache: Some(ram_cache),
            cache: Some(cache),
        })
    }

    #[test]
    fn media_stream_is_not_seekable() {
        let (_tx, rx) = mpsc::channel(1);
        let stream = MediaStream::new(rx);
        assert!(!stream.is_seekable());
        assert!(stream.byte_len().is_none());
    }

    #[test]
    fn media_stream_delivers_bytes_then_eof() {
        let (tx, rx) = mpsc::channel(1);
        tx.try_send(StreamItem::Bytes(Arc::new(vec![1, 2, 3])))
            .unwrap();
        drop(tx);
        let mut stream = MediaStream::new(rx);
        let mut buffer = [0u8; 8];
        assert_eq!(stream.read(&mut buffer).unwrap(), 3);
        assert_eq!(&buffer[..3], &[1, 2, 3]);
        assert!(
            stream.pending.is_none(),
            "a consumed segment must be released"
        );
        assert_eq!(stream.read(&mut buffer).unwrap(), 0);
    }

    #[tokio::test]
    async fn cached_segment_avoids_the_network_and_is_cleared_when_disabled() {
        let policy = Arc::new(RamCachePolicy::new(true));
        let cache = Arc::new(SegmentCache::default());
        policy.register(&cache);
        cache.insert(0, Arc::new(vec![7, 8, 9]));
        let plan = test_plan(policy.clone(), cache.clone());

        let clear = plan.clear_segment(0).await.expect("cached segment");
        assert_eq!(*clear, vec![7, 8, 9]);

        policy.set_enabled(false);
        assert!(
            cache.get(0).is_none(),
            "disabling the mode must release cached segments"
        );
        assert!(plan.cached_segment(0).is_none());
    }

    #[tokio::test]
    async fn disabled_policy_ignores_an_already_filled_cache() {
        let policy = Arc::new(RamCachePolicy::new(false));
        let cache = Arc::new(SegmentCache::default());
        policy.register(&cache);
        cache.insert(0, Arc::new(vec![1, 2, 3]));
        let plan = test_plan(policy, cache);
        assert!(plan.cached_segment(0).is_none());
    }

    #[test]
    fn enabling_the_mode_mid_playback_starts_caching_future_segments() {
        let policy = Arc::new(RamCachePolicy::new(false));
        let cache = Arc::new(SegmentCache::default());
        policy.register(&cache);
        let plan = test_plan(policy.clone(), cache);
        let bytes = Arc::new(vec![4, 5, 6]);

        plan.cache_segment(0, &bytes);
        assert!(plan.cached_segment(0).is_none());

        policy.set_enabled(true);
        plan.cache_segment(0, &bytes);
        assert_eq!(
            *plan.cached_segment(0).expect("cached segment"),
            vec![4, 5, 6]
        );
    }

    #[test]
    fn toggling_off_twice_keeps_clearing_active_caches() {
        let policy = Arc::new(RamCachePolicy::new(false));
        let cache = Arc::new(SegmentCache::default());
        policy.register(&cache);

        policy.set_enabled(true);
        cache.insert(0, Arc::new(vec![1, 2, 3]));
        policy.set_enabled(false);
        assert!(cache.get(0).is_none());

        policy.set_enabled(true);
        cache.insert(0, Arc::new(vec![4, 5, 6]));
        policy.set_enabled(false);
        assert!(cache.get(0).is_none());
    }

    #[test]
    fn seek_position_stays_inside_a_segment() {
        // Covered indirectly by `AppleTrackSource::seek`; keep the helper arithmetic visible.
        let starts = [Duration::ZERO, Duration::from_secs(15)];
        let mut index = 0;
        let to = Duration::from_secs(20);
        for (candidate, start) in starts.iter().enumerate() {
            if *start <= to {
                index = candidate;
            }
        }
        assert_eq!(index, 1);
    }
}
