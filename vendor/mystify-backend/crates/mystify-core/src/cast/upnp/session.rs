//! High-level UPnP / DLNA / Sonos playback session.
//!
//! Owns the ephemeral LAN `MediaServer`, prepares Spotify or local tracks,
//! drives `UpnpController`, and exposes simple async playback commands for the UI.

use super::controller::{TransportState, UpnpController};
use super::soap::{http_client, probe_sonos_artwork, UpnpDevice};
use super::xml::TrackMeta;
use crate::cache::AudioCache;
use crate::cast::media_server::{DlnaMp3, MediaEntry, MediaServer, MP3_MIME};
use crate::catalog::Track;
use crate::spclient::SpClient;
use crate::ApiClient;
use mystify_audio::{GrowingAudio, StreamDecoder};
use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::oneshot;

mod progress;
use progress::SamsungProgress;

const MAX_REGISTERED_MEDIA: usize = 2;

/// Dropping a registration also stops an unfinished download. The existing
/// download guard wakes any decoder still waiting for source bytes.
struct Download(tokio::task::JoinHandle<()>);

impl Drop for Download {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct Registered {
    uri: String,
    key: String,
    _download: Option<Download>,
}

async fn start_download(
    api: &ApiClient,
    cache: &AudioCache,
    uri: &str,
) -> Result<(Arc<GrowingAudio>, Download), String> {
    let sp = SpClient::new(api.clone());
    let cache = cache.clone();
    let uri = uri.to_owned();
    let (tx, rx) = oneshot::channel();
    let download = Download(tokio::spawn(async move {
        let mut ready = Some(tx);
        let result = sp
            .stream_audio(&uri, Some(&cache), |_, audio| {
                if let Some(tx) = ready.take() {
                    let _ = tx.send(Ok(audio));
                }
            })
            .await;
        // Before the callback, errors go to the caller. Afterwards the
        // decoder sees failures directly through GrowingAudio.
        if let Some(tx) = ready {
            let _ = tx.send(
                result
                    .map(|(_, audio)| audio)
                    .map_err(|e| format!("download track: {e}")),
            );
        }
    }));
    let audio = rx.await.map_err(|_| "cast download stopped")??;
    Ok((audio, download))
}

/// Probe and decode off the async runtime. The TV profile also needs the
/// exact size before SetAVTransportURI, even for a still-arriving song.
async fn prepare_audio(
    api: &ApiClient,
    cache: &AudioCache,
    track: &Track,
    local_path: Option<&Path>,
    sized: bool,
) -> Result<(MediaEntry, Option<Download>, Option<DlnaMp3>), String> {
    let uri = &track.uri;
    let duration_ms = track.duration_ms;
    let mut download = None;
    let open = if let Some(path) = local_path {
        let path = path.to_owned();
        tokio::task::spawn_blocking(move || {
            let decoder = StreamDecoder::file(&path)?;
            // Only standalone MPEG-1 MP3s can go straight to a legacy speaker.
            // An MP4 container can also hold an MP3 audio track.
            if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("mp3"))
                && decoder.is_mp3()
                && matches!(decoder.sample_rate(), 32_000 | 44_100 | 48_000)
            {
                let file = MediaEntry::from_file(path, MP3_MIME).map_err(|e| e.to_string())?;
                let info = sized.then(|| DlnaMp3 {
                    size: file.len().expect("local file has a length"),
                    duration_ms,
                    sample_rate: decoder.sample_rate(),
                    channels: decoder.channel_count() as u16,
                    transcoded: false,
                });
                return Ok((file, info));
            }
            MediaEntry::mp3(decoder).map(|entry| (entry, None))
        })
    } else if crate::local_files::is_local_uri(uri) {
        return Err("local file is not registered".into());
    } else if let Some((_, file)) = cache.open(uri) {
        cache.touch(uri);
        tokio::task::spawn_blocking(move || {
            MediaEntry::mp3(StreamDecoder::cached(file)?).map(|entry| (entry, None))
        })
    } else {
        let (audio, task) = start_download(api, cache, uri).await?;
        download = Some(task);
        tokio::task::spawn_blocking(move || {
            MediaEntry::mp3(StreamDecoder::growing(audio)?).map(|entry| (entry, None))
        })
    };
    let (entry, mut profile) = open.await.map_err(|e| format!("open cast audio: {e}"))??;
    if sized && profile.is_none() {
        profile = Some(entry.sized_mp3(duration_ms).await?);
    }
    Ok((entry, download, profile))
}

/// Encodes interleaved f32 PCM samples into a standard 16-bit PCM WAV byte buffer.
/// Used for test tones and diagnostics.
pub fn encode_wav_16bit(sample_rate: u32, channels: u16, samples: &[f32]) -> Vec<u8> {
    let data_bytes = (samples.len() * 2) as u32;
    let byte_rate = sample_rate * channels as u32 * 2;
    let block_align = channels * 2;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        let clamped = s.clamp(-1.0, 1.0);
        let pcm = (clamped * 32767.0).round() as i16;
        out.extend_from_slice(&pcm.to_le_bytes());
    }
    out
}

pub struct UpnpSession {
    server: MediaServer,
    controller: UpnpController,
    registered: VecDeque<Registered>,
    current_uri: Option<String>,
    samsung: Option<SamsungProgress>,
}

impl UpnpSession {
    pub async fn connect(device: &UpnpDevice) -> Result<Self, String> {
        let controller = UpnpController::connect(device).await?;
        Self::with_controller(controller)
    }

    fn with_controller(controller: UpnpController) -> Result<Self, String> {
        let server = MediaServer::start(0).map_err(|e| format!("media server start: {e}"))?;
        Ok(Self {
            server,
            controller,
            registered: VecDeque::with_capacity(MAX_REGISTERED_MEDIA + 1),
            current_uri: None,
            samsung: None,
        })
    }

    pub fn device(&self) -> &UpnpDevice {
        self.controller.device()
    }

    pub fn server_hits(&self) -> u64 {
        self.server.hits()
    }

    fn unregister(&mut self, uri: &str) {
        if let Some(pos) = self.registered.iter().position(|item| item.uri == uri) {
            if let Some(item) = self.registered.remove(pos) {
                self.server.unregister(&item.key);
            }
        }
    }

    /// Prepares a Spotify or local track, registers it on the LAN HTTP server,
    /// and returns a ready `TrackMeta` (with Sonos-friendly artwork URL).
    pub async fn prepare_track(
        &mut self,
        api: &ApiClient,
        cache: &AudioCache,
        track: &Track,
        local_path: Option<&Path>,
    ) -> Result<TrackMeta, String> {
        let sized = self.device().is_samsung_d_tv();
        let (entry, download, dlna_mp3) =
            prepare_audio(api, cache, track, local_path, sized).await?;
        // Only passthrough files still have embedded artwork for Sonos to probe.
        let embedded = matches!(entry, MediaEntry::FileSlice { .. });
        self.unregister(&track.uri);
        let (key, media_url) =
            self.server
                .register_resource(entry, ".mp3", self.controller.local_ip(), dlna_mp3);
        self.registered.push_back(Registered {
            uri: track.uri.clone(),
            key,
            _download: download,
        });
        if self.registered.len() > MAX_REGISTERED_MEDIA {
            if let Some(item) = self.registered.pop_front() {
                self.server.unregister(&item.key);
            }
        }

        let mut artwork_url = track.art.pick(640);
        if artwork_url.is_none() && embedded && self.controller.device().sonos {
            if let Some(av) = self.controller.device().services.get("AVTransport") {
                let client = http_client();
                artwork_url = probe_sonos_artwork(&client, &av.control_url, &media_url).await;
            }
        }

        let album = track
            .album
            .as_ref()
            .map(|a| a.name.clone())
            .unwrap_or_default();
        let duration_secs = (track.duration_ms >= 1000).then_some(track.duration_ms / 1000);

        Ok(TrackMeta {
            id: track.uri.clone(),
            title: track.title.clone(),
            artist: track.artist_names.clone(),
            album,
            artwork_url,
            media_url,
            mime: MP3_MIME.into(),
            duration_secs,
            dlna_mp3,
        })
    }

    pub async fn play_prepared(&mut self, meta: &TrackMeta) -> Result<(), String> {
        if self.samsung.as_ref().is_some_and(|tv| !tv.stopped) {
            self.controller.stop_for_replacement().await?;
        }
        self.controller.play_track(meta).await?;
        self.samsung = self
            .device()
            .is_samsung_d_tv()
            .then(|| SamsungProgress::new(meta));
        if let Some(old) = self
            .current_uri
            .replace(meta.id.clone())
            .filter(|uri| uri != &meta.id)
        {
            self.unregister(&old);
        }
        Ok(())
    }

    pub async fn queue_prepared(&mut self, meta: &TrackMeta) -> Result<(), String> {
        self.controller.queue_next(meta).await
    }

    pub async fn pause(&mut self) -> Result<(), String> {
        if let Some(tv) = &mut self.samsung {
            tv.interrupt();
        }
        self.controller.pause().await
    }

    pub async fn resume(&mut self) -> Result<(), String> {
        if let Some(tv) = &mut self.samsung {
            tv.stopped = false;
            tv.interrupt();
        }
        self.controller.resume().await
    }

    pub async fn seek(&mut self, seconds: u64) -> Result<(), String> {
        if let Some(tv) = &mut self.samsung {
            tv.seek(seconds);
        }
        self.controller.seek(seconds).await
    }

    pub async fn set_volume(&self, percent: u8) -> Result<(), String> {
        self.controller.set_volume(percent).await
    }

    pub async fn get_volume(&self) -> Result<u8, String> {
        self.controller.get_volume().await
    }

    /// Late decode and encoder failures happen after the speaker has started.
    pub fn media_error(&self) -> Option<String> {
        let uri = self.current_uri.as_ref()?;
        let item = self.registered.iter().find(|item| &item.uri == uri)?;
        self.server.error(&item.key)
    }

    pub async fn poll(&self) -> Result<TransportState, String> {
        self.controller.poll_state().await
    }

    /// Some Samsung TVs loop the single MP3 instead of staying stopped. Silence
    /// that replay immediately, even when the queue is empty or still loading.
    pub async fn poll_playback(&mut self) -> Result<TransportState, String> {
        let mut state = self.poll().await?;
        if let Some(tv) = &mut self.samsung {
            if tv.restarted(&state) {
                self.controller.stop_for_replacement().await?;
                tv.stopped = true;
                state.state = "STOPPED".into();
                state.position_secs = None;
            }
        }
        Ok(state)
    }

    pub async fn stop(&mut self) -> Result<(), String> {
        let result = self.controller.stop().await;
        self.server.clear();
        self.registered.clear();
        self.current_uri = None;
        self.samsung = None;
        result
    }
}

#[cfg(test)]
mod switching;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cast::upnp::discovery;
    use crate::cast::upnp::xml::build_didl;
    use std::fs;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    #[test]
    fn encodes_valid_wav_header() {
        let wav = encode_wav_16bit(44100, 2, &[0.0, 0.5, -0.5, 0.0]);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(wav.len(), 44 + 8);
    }

    #[tokio::test]
    async fn samsung_d_tv_can_probe_seek_and_replay_the_same_mp3() {
        let dir = tempfile::tempdir().unwrap();
        let cache = AudioCache::new(dir.path(), 1024 * 1024);
        let api = ApiClient::new("");
        let controller = UpnpController::loopback("UA46D6600");
        let mut session = UpnpSession::with_controller(controller).unwrap();
        let track = Track {
            uri: "spotify:track:fixture".into(),
            title: "A & B".into(),
            duration_ms: 12_000,
            ..Default::default()
        };
        let source = include_bytes!("../../../../mystify-audio/testdata/sweep.ogg");
        cache.put(&track.uri, 1, source).unwrap();
        let meta = session
            .prepare_track(&api, &cache, &track, None)
            .await
            .unwrap();
        let profile = meta.dlna_mp3.unwrap();
        assert!(profile.transcoded && profile.size > 200_000);
        let xml = build_didl(&meta, None);
        assert!(xml.contains(&format!(r#"size="{}""#, profile.size)));
        assert!(xml.contains(r#"duration="0:00:12.000""#));
        assert!(xml.contains("http-get:*:audio/mpeg:DLNA.ORG_PN=MP3;DLNA.ORG_OP=01;DLNA.ORG_CI=1"));
        let client = http_client();
        let url = &meta.media_url;
        let head = client
            .head(url)
            .header("getcontentFeatures.dlna.org", "1")
            .header("getMediaInfo.sec", "1")
            .send()
            .await
            .unwrap();
        assert_eq!(head.status(), 200);
        assert_eq!(head.headers()["content-length"], profile.size.to_string());
        assert_eq!(
            head.headers()["contentfeatures.dlna.org"],
            profile.features()
        );
        assert_eq!(head.headers()["mediainfo.sec"], "SEC_Duration=12000;");
        assert_eq!(head.headers()["transfermode.dlna.org"], "Streaming");
        assert!(head.bytes().await.unwrap().is_empty());
        assert_eq!(session.server_hits(), 0);

        let tail = client
            .get(url)
            .header("Range", "bytes=-128")
            .header("transferMode.dlna.org", "Background")
            .send()
            .await
            .unwrap();
        assert_eq!(tail.status(), 206);
        assert_eq!(tail.headers()["transfermode.dlna.org"], "Background");
        assert_eq!(tail.headers()["content-length"], "128");
        let tail = tail.bytes().await.unwrap();
        let full = client
            .get(url)
            .header("Range", "bytes=0-2147483647")
            .send()
            .await
            .unwrap();
        assert_eq!(full.status(), 206);
        assert_eq!(
            full.headers()["contentfeatures.dlna.org"],
            profile.features()
        );
        assert_eq!(full.headers()["content-type"], "audio/mpeg");
        assert_eq!(full.headers()["accept-ranges"], "bytes");
        assert_eq!(
            full.headers()["content-range"],
            format!("bytes 0-{}/{}", profile.size - 1, profile.size)
        );
        assert_eq!(full.content_length(), Some(profile.size));
        let full = full.bytes().await.unwrap();
        assert_eq!(full.len() as u64, profile.size);
        assert_eq!(&full[full.len() - 128..], tail.as_ref());
        let decoded = mystify_audio::decode_file_bytes(full.to_vec(), "mp3").unwrap();
        assert!(decoded.duration_ms().abs_diff(track.duration_ms) < 100);
        assert_eq!(decoded.sample_rate, profile.sample_rate);
        assert_eq!(decoded.channels, profile.channels);

        let file = dir.path().join("local.mp3");
        fs::write(&file, &full).unwrap();
        let local = session
            .prepare_track(&api, &cache, &track, Some(&file))
            .await
            .unwrap();
        let direct = local.dlna_mp3.unwrap();
        assert!(!direct.transcoded && direct.size == profile.size);
        assert!(build_didl(&local, None).contains("DLNA.ORG_CI=0"));
        let response = client.get(&local.media_url).send().await.unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(
            response.headers()["contentfeatures.dlna.org"],
            direct.features()
        );
        assert_eq!(response.bytes().await.unwrap(), full);
    }

    #[tokio::test]
    async fn cast_url_metadata_and_body_agree_and_existing_mp3_is_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let cache = AudioCache::new(dir.path(), 1024 * 1024);
        let api = ApiClient::new("");
        let mut session = UpnpSession::with_controller(UpnpController::loopback("")).unwrap();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let track = Track {
            uri: "spotify:track:test".into(),
            title: "A & B".into(),
            artist_names: "Test Artist".into(),
            duration_ms: 12_000,
            ..Default::default()
        };
        let source = include_bytes!("../../../../mystify-audio/testdata/sweep.ogg");
        cache.put(&track.uri, 1, source).unwrap();
        let meta = session
            .prepare_track(&api, &cache, &track, None)
            .await
            .unwrap();
        assert!(meta.media_url.ends_with(".mp3"));
        assert!(meta.dlna_mp3.is_none());
        for queue in [None, Some(1)] {
            let xml = build_didl(&meta, queue);
            assert!(xml.contains("http-get:*:audio/mpeg:*"));
            assert!(xml.contains("A &amp; B") && xml.contains("Test Artist"));
        }
        // Cache eviction must not invalidate the open decoder.
        cache.remove(&track.uri);
        let response = client.get(&meta.media_url).send().await.unwrap();
        assert_eq!(response.headers()["content-type"], "audio/mpeg");
        let mp3 = response.bytes().await.unwrap();
        assert!(mp3.starts_with(&[0xff, 0xfb]));

        let path = dir.path().join("track.MP3");
        fs::write(&path, &mp3).unwrap();
        let local = session
            .prepare_track(&api, &cache, &track, Some(&path))
            .await
            .unwrap();
        assert_eq!(
            client.get(meta.media_url).send().await.unwrap().status(),
            404
        );
        let response = client.get(&local.media_url).send().await.unwrap();
        assert_eq!(response.bytes().await.unwrap(), mp3);

        // The extension alone must never turn another format into an MP3.
        fs::write(&path, encode_wav_16bit(44100, 1, &[0.1; 4096])).unwrap();
        let wave = session
            .prepare_track(&api, &cache, &track, Some(&path))
            .await
            .unwrap();
        let response = client.get(wave.media_url).send().await.unwrap();
        assert!(response.bytes().await.unwrap().starts_with(&[0xff, 0xfb]));
        fs::write(&path, b"broken file").unwrap();
        assert!(session
            .prepare_track(&api, &cache, &track, Some(&path))
            .await
            .is_err());
    }

    /// Plays a soft 5-second test tone on your first discovered Sonos speaker with
    /// title, artist, album, and HTTPS cover art so you can inspect it in the Sonos app.
    #[tokio::test]
    #[ignore = "plays 5s test audio on a real LAN Sonos speaker"]
    async fn live_sonos_metadata_and_playback() {
        let found = std::thread::spawn(|| {
            let stop = AtomicBool::new(false);
            let mut found = Vec::new();
            std::thread::scope(|s| {
                s.spawn(|| {
                    std::thread::sleep(Duration::from_secs(4));
                    stop.store(true, Ordering::Relaxed);
                });
                discovery::search(&stop, Vec::new(), |list| found = list);
            });
            found
        })
        .join()
        .unwrap();

        let sonos = found
            .into_iter()
            .find(|d| d.sonos)
            .expect("no Sonos speaker found on LAN");
        println!("Connecting to Sonos: {} ({})", sonos.name, sonos.host);

        let mut session = UpnpSession::connect(&sonos).await.expect("connect");

        // 5-second soft 440 Hz stereo sine wave (low amplitude so it's gentle).
        let sr = 44100u32;
        let frames = sr as usize * 5;
        let mut pcm = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let t = i as f32 / sr as f32;
            let env = (t * 4.0).min(1.0) * ((5.0 - t) * 4.0).clamp(0.0, 1.0);
            let s = (2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.12 * env;
            pcm.push(s);
            pcm.push(s);
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tone.wav");
        fs::write(&path, encode_wav_16bit(sr, 2, &pcm)).unwrap();
        let track = Track {
            uri: "mystify:test:tone".into(),
            title: "Mystify Sonos Test".into(),
            artist_names: "Mystify Desktop".into(),
            album: Some(crate::catalog::AlbumRef {
                name: "Cast Verification".into(),
                ..Default::default()
            }),
            duration_ms: 5_000,
            ..Default::default()
        };
        let cache = AudioCache::new(dir.path(), 1024 * 1024);
        let mut meta = session
            .prepare_track(&ApiClient::new(""), &cache, &track, Some(&path))
            .await
            .unwrap();
        meta.artwork_url =
            Some("https://i.scdn.co/image/ab67616d0000b27349d694203245f241a1bcaa72".into());
        println!("Serving test MP3 at: {}", meta.media_url);
        session.play_prepared(&meta).await.expect("play_prepared");
        tokio::time::sleep(Duration::from_secs(6)).await;
        let st = session.poll().await.expect("poll");
        println!(
            "Transport after playback: {:?}, server hits: {}",
            st,
            session.server_hits()
        );
        let _ = session.stop().await;
        assert!(
            session.server_hits() > 0,
            "Sonos did not fetch the audio (check Windows Firewall)"
        );
    }
}
