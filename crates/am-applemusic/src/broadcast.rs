//! Radio stations of other broadcasters, listed by Apple but sent by them:
//! playlists of MPEG-TS or packed audio, or one endless answer.

use reqwest::{Client, Response};
use url::Url;

use crate::error::{AppleError, Result};
use crate::manifest;
use crate::radio::best_variant;

/// Where a live channel comes from.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Live {
    /// Apple's own: a playlist of encrypted fragments.
    Fragments(Url),
    /// A playlist whose segments are unpacked to plain audio frames.
    Packed(Url),
    /// One request whose answer never ends.
    Endless(Url),
}

impl Live {
    pub(crate) fn playlist(&self) -> Option<&Url> {
        match self {
            Live::Fragments(url) | Live::Packed(url) => Some(url),
            Live::Endless(_) => None,
        }
    }
}

/// Follows lists and master playlists down to the sound itself.
pub(crate) async fn find(http: &Client, start: Url) -> Result<Live> {
    const STEPS: usize = 5;
    let mut url = start;
    for _ in 0..STEPS {
        let answer = open(http, &url).await?;
        // Relative addresses start from where the redirects led.
        let base = answer.url().clone();
        let kind = answer
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !(kind.contains("mpegurl") || kind.contains("scpls")) {
            return Ok(Live::Endless(url));
        }
        let text = answer.text().await?;
        if let Some(variant) = best_variant(&text) {
            url = base.join(&variant)?;
        } else if text.contains("#EXTINF") && text.contains("#EXT-X-") {
            let media = manifest::parse_media(&text);
            if media.map.is_some() || text.contains("METHOD=AES-128") {
                return Err(AppleError::Station("unsupported format".into()));
            }
            return Ok(Live::Packed(base));
        } else {
            let channel = listed(&text)
                .ok_or_else(|| AppleError::Station("the station is off the air".into()))?;
            url = base.join(channel)?;
        }
    }
    Err(AppleError::Station("too many redirects".into()))
}

/// Asks for `url` without a limit on how long the answer takes to end.
pub(crate) async fn open(http: &Client, url: &Url) -> Result<Response> {
    const FOREVER: std::time::Duration = std::time::Duration::from_secs(7 * 24 * 3600);
    let answer = http.get(url.clone()).timeout(FOREVER).send().await?;
    if !answer.status().is_success() {
        return Err(AppleError::Station(format!(
            "the station answers {}",
            answer.status().as_u16()
        )));
    }
    Ok(answer)
}

/// The last address of a `.pls` or of a plain `.m3u`: the channel itself. The
/// ones before are jingles, in another format than one decoder can go on with.
fn listed(text: &str) -> Option<&str> {
    text.lines().rev().map(str::trim).find_map(|line| {
        let address = match line.split_once('=') {
            Some((name, value)) if name.to_ascii_lowercase().starts_with("file") => value,
            _ => line,
        };
        address.starts_with("http").then_some(address)
    })
}

/// The audio frames of a segment, out of what they are wrapped in.
pub(crate) fn unpack(segment: &[u8]) -> Vec<u8> {
    let segment = without_id3(segment);
    if segment.first() == Some(&TS_SYNC) && segment.get(TS_PACKET).is_none_or(|b| *b == TS_SYNC) {
        return audio_of_ts(segment);
    }
    segment.to_vec()
}

const TS_SYNC: u8 = 0x47;
const TS_PACKET: usize = 188;

fn without_id3(data: &[u8]) -> &[u8] {
    if data.len() < 10 || !data.starts_with(b"ID3") {
        return data;
    }
    let size = data[6..10]
        .iter()
        .fold(0usize, |size, byte| (size << 7) | usize::from(byte & 0x7f));
    data.get(10 + size..).unwrap_or_default()
}

/// Joins the payloads of the first audio stream of a transport stream.
fn audio_of_ts(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut audio = None;
    for packet in data.chunks_exact(TS_PACKET) {
        if packet[0] != TS_SYNC {
            continue;
        }
        let pid = u16::from_be_bytes([packet[1] & 0x1f, packet[2]]);
        let starts = packet[1] & 0x40 != 0;
        if packet[3] & 0x10 == 0 {
            continue;
        }
        let skip = if packet[3] & 0x20 != 0 {
            5 + usize::from(packet[4])
        } else {
            4
        };
        let Some(mut payload) = packet.get(skip..) else {
            continue;
        };
        if starts {
            // The ids 0xC0-0xDF are MPEG audio.
            let is_audio =
                payload.len() > 9 && payload.starts_with(&[0, 0, 1]) && payload[3] & 0xe0 == 0xc0;
            if !is_audio || audio.is_some_and(|known| known != pid) {
                continue;
            }
            audio = Some(pid);
            payload = payload
                .get(9 + usize::from(payload[8])..)
                .unwrap_or_default();
        } else if audio != Some(pid) {
            continue;
        }
        out.extend_from_slice(payload);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(pid: u16, starts: bool, payload: &[u8]) -> Vec<u8> {
        let [high, low] = pid.to_be_bytes();
        let mut out = vec![TS_SYNC, high | if starts { 0x40 } else { 0 }, low, 0x30];
        // Padded with an adaptation field, as real streams are.
        let padding = TS_PACKET - 5 - payload.len();
        out.push(padding as u8);
        out.extend(std::iter::repeat_n(0xff, padding));
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn a_transport_stream_gives_only_its_audio() {
        let mut data = packet(0, true, &[0, 0, 0xb0, 0x0d]);
        data.extend(packet(256, true, &[0, 0, 1, 0xe0, 0, 0, 0x80, 0, 0, 9, 9]));
        data.extend(packet(
            257,
            true,
            &[0, 0, 1, 0xc0, 0, 0, 0x80, 0x80, 2, 7, 7, 1, 2],
        ));
        data.extend(packet(256, false, &[9, 9]));
        data.extend(packet(257, false, &[3, 4]));
        assert_eq!(unpack(&data), [1, 2, 3, 4]);
    }

    #[test]
    fn packed_audio_loses_its_tag() {
        let mut data = b"ID3\x04\x00\x00\x00\x00\x00\x02ab".to_vec();
        data.extend([0xff, 0xf1, 5]);
        assert_eq!(unpack(&data), [0xff, 0xf1, 5]);
    }

    #[test]
    fn lists_lead_to_the_channel() {
        let pls = "[playlist]\nFile1=https://a/hello.mp3\nTitle1=A\n\
                   File2=https://a/live?x=1\nFile3=https://a/live?x=1\n";
        assert_eq!(listed(pls), Some("https://a/live?x=1"));
        assert_eq!(listed("# note\nhttp://b/s\n"), Some("http://b/s"));
        assert_eq!(listed("[playlist]\n"), None);
    }
}
