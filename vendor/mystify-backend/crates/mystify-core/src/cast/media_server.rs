//! Ephemeral, token-scoped LAN HTTP server for DLNA / UPnP / Sonos playback.
//!
//! Only explicitly registered media items (and optional artwork) are reachable,
//! under `/<session_token>/<item_key><ext>`, with HTTP `Range` (206) support.

mod mp3;

use mp3::Transcoded;
use ring::rand::{SecureRandom, SystemRandom};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const MAX_CONCURRENT_CLIENTS: usize = 16;
const MAX_HEADER_BYTES: usize = 8 * 1024;
pub(super) const MP3_MIME: &str = "audio/mpeg";

/// The DIDL resource and HTTP responses describe the same seekable MP3.
#[derive(Clone, Copy, Debug)]
pub struct DlnaMp3 {
    pub size: u64,
    pub duration_ms: u64,
    pub sample_rate: u32,
    pub channels: u16,
    pub transcoded: bool,
}

impl DlnaMp3 {
    pub(super) fn features(&self) -> &'static str {
        // Byte seeking, streaming and background transfer, DLNA 1.5.
        if self.transcoded {
            "DLNA.ORG_PN=MP3;DLNA.ORG_OP=01;DLNA.ORG_CI=1;DLNA.ORG_FLAGS=01500000000000000000000000000000"
        } else {
            "DLNA.ORG_PN=MP3;DLNA.ORG_OP=01;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=01500000000000000000000000000000"
        }
    }
}

#[derive(Clone, Debug)]
pub enum MediaEntry {
    Mp3(Arc<Transcoded>),
    FileSlice {
        path: PathBuf,
        start: u64,
        len: u64,
        mime: String,
    },
    Bytes {
        data: Arc<Vec<u8>>,
        mime: String,
    },
}

impl MediaEntry {
    pub fn mp3(decoder: mystify_audio::StreamDecoder) -> Result<Self, String> {
        Ok(Self::Mp3(Arc::new(Transcoded::new(decoder)?)))
    }

    pub(super) fn len(&self) -> Option<u64> {
        match self {
            Self::Mp3(mp3) => mp3.len(),
            Self::FileSlice { len, .. } => Some(*len),
            Self::Bytes { data, .. } => Some(data.len() as u64),
        }
    }

    fn mime(&self) -> &str {
        match self {
            Self::Mp3(_) => MP3_MIME,
            Self::FileSlice { mime, .. } | Self::Bytes { mime, .. } => mime,
        }
    }

    /// A growing Vorbis stream has no final granule yet. Start ordinary
    /// playback immediately. Only bounded probes need bytes before headers.
    fn response_range<'a>(
        &self,
        method: &str,
        range: Option<&'a str>,
    ) -> std::io::Result<Option<&'a str>> {
        if let Self::Mp3(mp3) = self {
            if let Some(error) = mp3.error() {
                return Err(std::io::Error::other(error));
            }
            if mp3.len().is_none() {
                if method == "HEAD" {
                    return Ok(None);
                }
                if let Some((_, end)) = range.and_then(|r| parse_range(r, u64::MAX)) {
                    if !mp3.probe(end + 1)? {
                        return Ok(None);
                    }
                }
            }
        }
        Ok(range)
    }

    fn cancel(&self) {
        if let Self::Mp3(mp3) = self {
            mp3.cancel();
        }
    }

    /// A skipped track must stop the blocking encoder while preparing a TV URL.
    pub(super) async fn sized_mp3(&self, duration_ms: u64) -> Result<DlnaMp3, String> {
        let Self::Mp3(mp3) = self else {
            return Err("expected MP3 encoder".into());
        };
        struct CancelOnDrop<'a>(Option<&'a Transcoded>);
        impl Drop for CancelOnDrop<'_> {
            fn drop(&mut self) {
                if let Some(mp3) = self.0 {
                    mp3.cancel();
                }
            }
        }
        let mut cancel = CancelOnDrop(Some(mp3));
        let encoder = mp3.clone();
        let (size, sample_rate, channels) =
            tokio::task::spawn_blocking(move || encoder.prepare_sized())
                .await
                .map_err(|e| format!("prepare TV audio: {e}"))?
                .map_err(|e| format!("prepare TV audio: {e}"))?;
        cancel.0 = None;
        Ok(DlnaMp3 {
            size,
            duration_ms,
            sample_rate,
            channels,
            transcoded: true,
        })
    }

    /// Wraps a local audio file on disk as-is.
    pub fn from_file(path: impl Into<PathBuf>, mime: impl Into<String>) -> std::io::Result<Self> {
        let path = path.into();
        let len = std::fs::metadata(&path)?.len();
        Ok(Self::FileSlice {
            path,
            start: 0,
            len,
            mime: mime.into(),
        })
    }

    /// Wraps a Spotify decrypted `.ogg` cache file, trimming leading non-Vorbis
    /// metadata pages and trailing zero padding so strict hardware decoders accept it.
    pub fn from_spotify_ogg(path: impl Into<PathBuf>) -> Result<Self, String> {
        let path = path.into();
        let (start, end) = mystify_audio::ogg::ogg_file_bounds(&path)?;
        Ok(Self::FileSlice {
            path,
            start,
            len: end - start,
            mime: "audio/ogg".into(),
        })
    }
}

#[derive(Clone)]
struct Resource {
    entry: MediaEntry,
    dlna: Option<DlnaMp3>,
}

struct ServerState {
    token: String,
    items: Mutex<HashMap<String, Resource>>,
    hits: AtomicU64,
    active_clients: AtomicUsize,
    stop: AtomicBool,
}

struct ClientGuard(Arc<ServerState>);
impl Drop for ClientGuard {
    fn drop(&mut self) {
        self.0.active_clients.fetch_sub(1, Ordering::AcqRel);
    }
}

pub struct MediaServer {
    port: u16,
    state: Arc<ServerState>,
}

impl MediaServer {
    /// Starts the HTTP server on `0.0.0.0:<port>` (pass `0` for an ephemeral port).
    pub fn start(preferred_port: u16) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("0.0.0.0", preferred_port))
            .or_else(|_| TcpListener::bind(("0.0.0.0", 0)))?;
        let port = listener.local_addr()?.port();
        let state = Arc::new(ServerState {
            token: random_hex(16),
            items: Mutex::new(HashMap::new()),
            hits: AtomicU64::new(0),
            active_clients: AtomicUsize::new(0),
            stop: AtomicBool::new(false),
        });
        let bg = state.clone();
        std::thread::Builder::new()
            .name("mystify-cast-http".into())
            .spawn(move || accept_loop(listener, bg))?;
        Ok(Self { port, state })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Number of valid media GET requests served so far (useful for reachability checks).
    pub fn hits(&self) -> u64 {
        self.state.hits.load(Ordering::Relaxed)
    }

    /// Registers an item and returns its `(key, url)` reachable from `local_ip`.
    pub fn register(&self, entry: MediaEntry, ext: &str, local_ip: Ipv4Addr) -> (String, String) {
        self.register_resource(entry, ext, local_ip, None)
    }

    pub(super) fn register_resource(
        &self,
        entry: MediaEntry,
        ext: &str,
        local_ip: Ipv4Addr,
        dlna: Option<DlnaMp3>,
    ) -> (String, String) {
        if let Some(mp3) = dlna {
            debug_assert_eq!(Some(mp3.size), entry.len());
            debug_assert_eq!(entry.mime(), MP3_MIME);
        }
        let ext = if ext.is_empty() || ext.starts_with('.') {
            ext.to_string()
        } else {
            format!(".{ext}")
        };
        let key = format!("{}{}", random_hex(12), ext);
        self.state
            .items
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone(), Resource { entry, dlna });
        let url = format!(
            "http://{}:{}/{}/{}",
            local_ip, self.port, self.state.token, key
        );
        (key, url)
    }

    pub fn unregister(&self, key: &str) {
        let mut items = self.state.items.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(resource) = items.remove(key) {
            resource.entry.cancel();
        }
    }

    pub fn clear(&self) {
        let mut items = self.state.items.lock().unwrap_or_else(|e| e.into_inner());
        for (_, resource) in items.drain() {
            resource.entry.cancel();
        }
    }

    pub(super) fn error(&self, key: &str) -> Option<String> {
        let items = self.state.items.lock().unwrap_or_else(|e| e.into_inner());
        match &items.get(key)?.entry {
            MediaEntry::Mp3(mp3) => mp3.error(),
            _ => None,
        }
    }
}

impl Drop for MediaServer {
    fn drop(&mut self) {
        self.state.stop.store(true, Ordering::Release);
        self.clear();
        // Unblock listener.accept() immediately.
        let _ = TcpStream::connect_timeout(
            &SocketAddr::from((Ipv4Addr::LOCALHOST, self.port)),
            Duration::from_millis(50),
        );
    }
}

/// Determines which local LAN IPv4 address the OS routes toward `device_ip`.
pub fn route_address_for(device_ip: Ipv4Addr, port: u16) -> Option<Ipv4Addr> {
    let sock = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    sock.connect((device_ip, port)).ok()?;
    match sock.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_unspecified() && !ip.is_loopback() => Some(ip),
        _ => None,
    }
}

/// Parses a single HTTP `Range: bytes=...` header into inclusive `(start, end)`.
pub fn parse_range(header: &str, total: u64) -> Option<(u64, u64)> {
    if total == 0 {
        return None;
    }
    let (unit, ranges) = header.trim().split_once('=')?;
    if !unit.trim().eq_ignore_ascii_case("bytes") {
        return None;
    }
    let spec = ranges.split(',').next()?.trim();
    let (a, b) = spec.split_once('-')?;
    if a.is_empty() {
        let suffix: u64 = b.parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = total.saturating_sub(suffix);
        return Some((start, total - 1));
    }
    let start: u64 = a.parse().ok()?;
    if start >= total {
        return None;
    }
    let end = if b.is_empty() {
        total - 1
    } else {
        b.parse::<u64>().ok()?.min(total - 1)
    };
    (start <= end).then_some((start, end))
}

fn random_hex(num_bytes: usize) -> String {
    let mut buf = vec![0u8; num_bytes];
    let _ = SystemRandom::new().fill(&mut buf);
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

fn accept_loop(listener: TcpListener, state: Arc<ServerState>) {
    for mut stream in listener.incoming().flatten() {
        if state.stop.load(Ordering::Acquire) {
            break;
        }
        let acquired = state
            .active_clients
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < MAX_CONCURRENT_CLIENTS).then_some(n + 1)
            })
            .is_ok();
        if !acquired {
            let _ = write!(
                stream,
                "HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\n\r\n"
            );
            continue;
        }
        let guard = ClientGuard(state.clone());
        let spawned = std::thread::Builder::new()
            .name("mystify-cast-req".into())
            .spawn(move || {
                let _guard = guard;
                handle_client(stream, &_guard.0);
            });
        if spawned.is_err() {
            // `guard` was moved into closure only on success; if spawn failed, Rust drops it cleanly.
        }
    }
}

struct Request {
    line: String,
    range: Option<String>,
    background: bool,
    media_info: bool,
}

fn read_bounded_headers(reader: &mut BufReader<TcpStream>) -> Result<Request, ()> {
    let mut request_line = String::new();
    let mut total_bytes = 0usize;
    let mut read_capped = |r: &mut BufReader<TcpStream>, dst: &mut String| -> Result<usize, ()> {
        dst.clear();
        let remaining = MAX_HEADER_BYTES.saturating_sub(total_bytes);
        if remaining == 0 {
            return Err(());
        }
        let mut limited = r.take(remaining as u64 + 1);
        let n = limited.read_line(dst).map_err(|_| ())?;
        if n > remaining {
            return Err(());
        }
        total_bytes += n;
        Ok(n)
    };

    if read_capped(reader, &mut request_line)? == 0 {
        return Err(());
    }
    let mut range_header = None;
    let mut background = false;
    let mut media_info = false;
    let mut line = String::new();
    for _ in 0..64 {
        let n = read_capped(reader, &mut line)?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            if k.trim().eq_ignore_ascii_case("range") {
                range_header = Some(v.trim().to_string());
            } else if k.trim().eq_ignore_ascii_case("transferMode.dlna.org") {
                background = v.trim().eq_ignore_ascii_case("Background");
            } else if k.trim().eq_ignore_ascii_case("getMediaInfo.sec") {
                media_info = v.trim() == "1";
            }
        }
    }
    Ok(Request {
        line: request_line,
        range: range_header,
        background,
        media_info,
    })
}

fn handle_client(mut stream: TcpStream, state: &ServerState) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));

    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });

    let Ok(Request {
        line: request_line,
        range: range_header,
        background,
        media_info,
    }) = read_bounded_headers(&mut reader)
    else {
        let _ = write!(
            stream,
            "HTTP/1.1 431 Request Header Fields Too Large\r\nConnection: close\r\n\r\n"
        );
        return;
    };
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_target = parts.next().unwrap_or("");
    let http10 = parts.next() == Some("HTTP/1.0");
    let path = raw_target.split('?').next().unwrap_or("");

    let cors = "Access-Control-Allow-Origin: *\r\n\
                Access-Control-Allow-Methods: GET, HEAD, OPTIONS\r\n\
                Access-Control-Allow-Headers: Range, Content-Type\r\n\
                Access-Control-Expose-Headers: Content-Range, Content-Length, Accept-Ranges\r\n\
                Access-Control-Allow-Private-Network: true\r\n";

    if method == "OPTIONS" {
        let _ = write!(
            stream,
            "HTTP/1.1 204 No Content\r\n{cors}Connection: close\r\n\r\n"
        );
        return;
    }
    if method != "GET" && method != "HEAD" {
        let _ = write!(
            stream,
            "HTTP/1.1 405 Method Not Allowed\r\n{cors}Connection: close\r\n\r\n"
        );
        return;
    }

    let trimmed_path = path.trim_start_matches('/');
    let Some((token, key)) = trimmed_path.split_once('/') else {
        let _ = write!(
            stream,
            "HTTP/1.1 404 Not Found\r\n{cors}Connection: close\r\n\r\n"
        );
        return;
    };
    if token != state.token {
        let _ = write!(
            stream,
            "HTTP/1.1 403 Forbidden\r\n{cors}Connection: close\r\n\r\n"
        );
        return;
    }
    let entry = state
        .items
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(key)
        .cloned();
    let Some(Resource { entry, dlna }) = entry else {
        let _ = write!(
            stream,
            "HTTP/1.1 404 Not Found\r\n{cors}Connection: close\r\n\r\n"
        );
        return;
    };

    // Only GET uses Range. In particular, a HEAD probe needs the whole file size.
    let requested = if method == "HEAD" {
        None
    } else {
        range_header.as_deref()
    };
    let Ok(range) = entry.response_range(method, requested) else {
        let _ = write!(
            stream,
            "HTTP/1.1 500 Internal Server Error\r\nConnection: close\r\n\r\n"
        );
        return;
    };
    let total = entry.len();
    let (status, start, length, range_line) = if let Some(rh) = range {
        let Some((start, end)) = parse_range(rh, total.unwrap_or(u64::MAX)) else {
            let unsatisfied = total
                .map(|n| format!("Content-Range: bytes */{n}\r\n"))
                .unwrap_or_default();
            let _ = write!(stream, "HTTP/1.1 416 Range Not Satisfiable\r\n{cors}{unsatisfied}Connection: close\r\n\r\n");
            return;
        };
        let size = total.map_or_else(|| "*".into(), |n| n.to_string());
        (
            "206 Partial Content",
            start,
            Some(end - start + 1),
            format!("Content-Range: bytes {start}-{end}/{size}\r\n"),
        )
    } else {
        ("200 OK", 0, total, String::new())
    };
    // Close-delimit when the count is unknown. Never substitute a duration
    // estimate or the size of the original file for the encoded length.
    let length_line = length
        .map(|n| format!("Content-Length: {n}\r\n"))
        .unwrap_or_default();

    let dlna_lines = match &dlna {
        Some(profile) => {
            let mode = if background {
                "Background"
            } else {
                "Streaming"
            };
            let mut headers = format!(
                "contentFeatures.dlna.org: {}\r\ntransferMode.dlna.org: {mode}\r\n",
                profile.features()
            );
            if media_info && profile.duration_ms != 0 {
                headers.push_str(&format!(
                    "MediaInfo.sec: SEC_Duration={};\r\n",
                    profile.duration_ms
                ));
            }
            headers
        }
        None => String::new(),
    };

    let version = if http10 && dlna.is_some() {
        "HTTP/1.0"
    } else {
        "HTTP/1.1"
    };
    let header = format!(
        "{version} {status}\r\n\
         {cors}\
         Content-Type: {}\r\n\
         Accept-Ranges: bytes\r\n\
         {length_line}\
         {range_line}\
         {dlna_lines}\
         Cache-Control: no-store\r\n\
         Connection: close\r\n\r\n",
        entry.mime()
    );
    if matches!(entry, MediaEntry::Mp3(_)) {
        // Send the first short frame without waiting for an ACK of the headers.
        let _ = stream.set_nodelay(true);
    }
    if stream.write_all(header.as_bytes()).is_err() {
        return;
    }
    if method == "HEAD" || length == Some(0) {
        return;
    }
    state.hits.fetch_add(1, Ordering::Relaxed);

    let content_len = length.unwrap_or(u64::MAX);
    match entry {
        MediaEntry::Mp3(mp3) => {
            let _ = mp3.write_range(start, content_len, &mut stream);
        }
        MediaEntry::Bytes { data, .. } => {
            let _ = stream.write_all(&data[start as usize..(start + content_len) as usize]);
        }
        MediaEntry::FileSlice {
            path, start: base, ..
        } => {
            let _ = stream_file_range(&path, base + start, content_len, &mut stream);
        }
    }
}

fn stream_file_range(
    path: &Path,
    offset: u64,
    mut remaining: u64,
    out: &mut TcpStream,
) -> std::io::Result<()> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(offset))?;
    let mut buf = [0u8; 32 * 1024];
    while remaining > 0 {
        let want = (remaining as usize).min(buf.len());
        let n = file.read(&mut buf[..want])?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])?;
        remaining -= n as u64;
    }
    Ok(())
}

#[cfg(test)]
mod mp3_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_and_invalid_ranges() {
        assert_eq!(parse_range("bytes=0-99", 500), Some((0, 99)));
        assert_eq!(parse_range("bytes=100-", 500), Some((100, 499)));
        assert_eq!(parse_range("bytes=-50", 500), Some((450, 499)));
        assert_eq!(parse_range("bytes=500-600", 500), None);
        assert_eq!(parse_range("bytes=200-100", 500), None);
    }

    #[tokio::test]
    async fn serves_full_and_ranged_bytes_and_rejects_bad_token() {
        let server = MediaServer::start(0).unwrap();
        let payload = b"0123456789abcdef".to_vec();
        let (_key, url) = server.register(
            MediaEntry::Bytes {
                data: Arc::new(payload.clone()),
                mime: "audio/flac".into(),
            },
            ".flac",
            Ipv4Addr::LOCALHOST,
        );

        let client = reqwest::Client::new();
        let full = client.get(&url).send().await.unwrap();
        assert_eq!(full.status(), 200);
        assert_eq!(full.bytes().await.unwrap().as_ref(), payload.as_slice());

        let partial = client
            .get(&url)
            .header("Range", "bytes=4-9")
            .send()
            .await
            .unwrap();
        assert_eq!(partial.status(), 206);
        assert_eq!(
            partial.headers().get("content-range").unwrap(),
            "bytes 4-9/16"
        );
        assert_eq!(partial.bytes().await.unwrap().as_ref(), b"456789");
        assert_eq!(server.hits(), 2);

        let bad_url = url.replace(&server.state.token, "wrongtoken");
        let denied = client.get(&bad_url).send().await.unwrap();
        assert_eq!(denied.status(), 403);

        // Oversized header without newline is rejected cleanly instead of growing unboundedly.
        let mut raw = TcpStream::connect((Ipv4Addr::LOCALHOST, server.port())).unwrap();
        raw.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let junk = vec![b'A'; MAX_HEADER_BYTES + 256];
        let _ = raw.write_all(&junk);
        let mut resp = String::new();
        let _ = raw.read_to_string(&mut resp);
        assert!(
            resp.starts_with("HTTP/1.1 431"),
            "unexpected response: {resp}"
        );
    }
}
