//! Bounded XML helpers and DIDL-Lite metadata generation for DLNA / UPnP and Sonos.

use crate::cast::media_server::DlnaMp3;
use std::net::Ipv4Addr;

/// Rejects anything that is not plain `http://` on a private IPv4 LAN address
/// without embedded credentials. Prevents SSRF from malicious device descriptions.
pub fn validate_lan_url(raw: &str, base: Option<&str>) -> Result<String, String> {
    let resolved = if raw.starts_with("http://") || raw.starts_with("https://") {
        raw.to_string()
    } else if let Some(b) = base {
        let base_url = reqwest::Url::parse(b).map_err(|e| format!("invalid base URL: {e}"))?;
        base_url
            .join(raw)
            .map_err(|e| format!("invalid relative URL: {e}"))?
            .to_string()
    } else {
        return Err("missing base URL for relative receiver path".into());
    };

    let url = reqwest::Url::parse(&resolved).map_err(|e| format!("invalid URL: {e}"))?;
    if url.scheme() != "http" {
        return Err("unsupported receiver scheme (expected http)".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("receiver URL must not contain credentials".into());
    }
    let host = url.host_str().ok_or("receiver URL missing host")?;
    let ip: Ipv4Addr = host
        .parse()
        .map_err(|_| "receiver host must be a private IPv4 address")?;
    if !(ip.is_private() || ip.is_link_local()) {
        return Err(format!("refusing non-LAN receiver address {ip}"));
    }
    Ok(url.into())
}

/// Strips illegal XML 1.0 control characters and escapes `& < > " '`.
pub fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\u{0000}'..='\u{0008}'
            | '\u{000B}'
            | '\u{000C}'
            | '\u{000E}'..='\u{001F}'
            | '\u{FFFE}'
            | '\u{FFFF}' => continue,
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Formats seconds as `HH:MM:SS` for UPnP `Seek` and DIDL-Lite `duration`.
pub fn format_timestamp(seconds: u64) -> String {
    let h = seconds / 3600;
    let m = (seconds / 60) % 60;
    let s = seconds % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

/// Parses `HH:MM:SS` (or `H:MM:SS.fff`) returned by `GetPositionInfo` into seconds.
pub fn parse_timestamp(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("NOT_IMPLEMENTED") {
        return None;
    }
    let mut parts = trimmed.split(':');
    let h: f64 = parts.next()?.parse().ok()?;
    let m: f64 = parts.next()?.parse().ok()?;
    let s: f64 = parts.next()?.parse().ok()?;
    Some(h * 3600.0 + m * 60.0 + s)
}

#[derive(Clone, Debug)]
pub struct TrackMeta {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    /// Prefer a public HTTPS artwork URL (e.g. `i.scdn.co`) for Spotify tracks so
    /// Sonos apps reliably fetch it; for local files use `/getaa?u=...` or LAN HTTP.
    pub artwork_url: Option<String>,
    pub media_url: String,
    pub mime: String,
    pub duration_secs: Option<u64>,
    /// Exact properties of the MP3 resource for a legacy DLNA receiver.
    pub dlna_mp3: Option<DlnaMp3>,
}

/// Builds a DIDL-Lite XML fragment for `SetAVTransportURI` / `AddURIToQueue`.
///
/// When `sonos_queue_id` is `Some(n)`, emits the extra Sonos-expected fields:
/// unique item id, `<dc:creator>`, `duration` attribute on `<res>`, and
/// `RINCON_AssociatedZPUDN` descriptor so the Sonos app renders track info & cover art.
pub fn build_didl(item: &TrackMeta, sonos_queue_id: Option<u64>) -> String {
    let sonos = sonos_queue_id.is_some();
    let mp3 = item.dlna_mp3.as_ref().filter(|_| !sonos);
    let item_id = match sonos_queue_id {
        Some(n) => n.to_string(),
        None if mp3.is_some() => "1".into(),
        None => item.id.clone(),
    };
    let duration = item.duration_secs.filter(|&d| d >= 1);
    let mut attrs = String::new();
    if let Some(audio) = mp3 {
        attrs = format!(
            r#" size="{}" sampleFrequency="{}" nrAudioChannels="{}""#,
            audio.size, audio.sample_rate, audio.channels
        );
        if audio.transcoded {
            // UPnP resource bitrate is in bytes per second.
            attrs.push_str(r#" bitrate="24000""#);
        }
        if audio.duration_ms != 0 {
            let secs = audio.duration_ms / 1000;
            attrs.push_str(&format!(
                r#" duration="{}:{:02}:{:02}.{:03}""#,
                secs / 3600,
                (secs / 60) % 60,
                secs % 60,
                audio.duration_ms % 1000
            ));
        }
    } else if let Some(secs) = duration.filter(|_| sonos) {
        attrs = format!(r#" duration="{}""#, format_timestamp(secs));
    }

    let mut xml = String::with_capacity(512);
    xml.push_str(
        r#"<DIDL-Lite xmlns="urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:upnp="urn:schemas-upnp-org:metadata-1-0/upnp/">"#,
    );
    xml.push_str(&format!(
        r#"<item id="{}" parentID="0" restricted="1">"#,
        escape_xml(&item_id)
    ));
    xml.push_str(&format!("<dc:title>{}</dc:title>", escape_xml(&item.title)));
    if sonos || mp3.is_some() {
        xml.push_str(&format!(
            "<dc:creator>{}</dc:creator>",
            escape_xml(&item.artist)
        ));
    }
    xml.push_str("<upnp:class>object.item.audioItem.musicTrack</upnp:class>");
    xml.push_str(&format!(
        "<upnp:artist>{}</upnp:artist>",
        escape_xml(&item.artist)
    ));
    xml.push_str(&format!(
        "<upnp:album>{}</upnp:album>",
        escape_xml(&item.album)
    ));
    if let Some(art) = item
        .artwork_url
        .as_deref()
        .filter(|s| mp3.is_none() && !s.is_empty())
    {
        xml.push_str(&format!(
            "<upnp:albumArtURI>{}</upnp:albumArtURI>",
            escape_xml(art)
        ));
    }
    xml.push_str(&format!(
        r#"<res protocolInfo="http-get:*:{}:{}"{}>{}</res>"#,
        escape_xml(&item.mime),
        mp3.map_or("*", DlnaMp3::features),
        attrs,
        escape_xml(&item.media_url)
    ));
    if sonos {
        xml.push_str(
            r#"<desc id="cdudn" nameSpace="urn:schemas-rinconnetworks-com:metadata-1-0/">RINCON_AssociatedZPUDN</desc>"#,
        );
    }
    xml.push_str("</item></DIDL-Lite>");
    xml
}

/// Builds a SOAP 1.1 envelope. Values are XML-escaped automatically (so passing
/// raw DIDL-Lite XML as an arg value properly double-escapes it inside SOAP).
pub fn build_soap_envelope(service_type: &str, action: &str, args: &[(&str, &str)]) -> String {
    let mut body = String::with_capacity(512);
    body.push_str(r#"<?xml version="1.0" encoding="utf-8"?>"#);
    body.push_str(r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><s:Body>"#);
    body.push_str(&format!(r#"<u:{action} xmlns:u="{service_type}">"#));
    for (k, v) in args {
        body.push_str(&format!("<{k}>{}</{k}>", escape_xml(v)));
    }
    body.push_str(&format!("</u:{action}></s:Body></s:Envelope>"));
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lan_url_allows_private_http_and_blocks_public_or_creds() {
        assert!(
            validate_lan_url("http://192.168.1.40:1400/xml/device_description.xml", None).is_ok()
        );
        assert!(validate_lan_url(
            "/MediaRenderer/AVTransport/Control",
            Some("http://10.0.0.5:1400/desc.xml")
        )
        .is_ok());
        assert!(validate_lan_url("http://8.8.8.8/desc.xml", None).is_err());
        assert!(validate_lan_url("https://192.168.1.40/desc.xml", None).is_err());
        assert!(validate_lan_url("http://user:pass@192.168.1.40/desc.xml", None).is_err());
    }

    #[test]
    fn sonos_didl_includes_creator_duration_art_and_desc() {
        let meta = TrackMeta {
            id: "spotify:track:123".into(),
            title: "Tom & Jerry".into(),
            artist: "Miles Davis".into(),
            album: "Kind of Blue".into(),
            artwork_url: Some("https://i.scdn.co/image/abc".into()),
            media_url: "http://192.168.1.10:3422/media/tok/key.flac".into(),
            mime: "audio/flac".into(),
            duration_secs: Some(325),
            dlna_mp3: None,
        };
        let xml = build_didl(&meta, Some(7));
        assert!(xml.contains(r#"id="7""#));
        assert!(xml.contains("<dc:title>Tom &amp; Jerry</dc:title>"));
        assert!(xml.contains("<dc:creator>Miles Davis</dc:creator>"));
        assert!(xml.contains("<upnp:albumArtURI>https://i.scdn.co/image/abc</upnp:albumArtURI>"));
        assert!(xml.contains(r#"duration="00:05:25""#));
        assert!(xml.contains("RINCON_AssociatedZPUDN"));
    }

    #[test]
    fn samsung_didl_describes_the_served_mp3_without_external_art() {
        let audio = DlnaMp3 {
            size: 5_160_384,
            duration_ms: 215_000,
            sample_rate: 44_100,
            channels: 2,
            transcoded: true,
        };
        let mut meta = TrackMeta {
            id: "spotify:track:123".into(),
            title: "A & B".into(),
            artist: "C < D".into(),
            album: "Example".into(),
            artwork_url: Some("https://example.invalid/art.jpg".into()),
            media_url: "http://192.168.1.10:3422/tok/key.mp3".into(),
            mime: "audio/mpeg".into(),
            duration_secs: Some(215),
            dlna_mp3: Some(audio),
        };
        let xml = build_didl(&meta, None);
        assert!(xml.contains(r#"<item id="1" parentID="0""#));
        assert!(xml.contains("<dc:creator>C &lt; D</dc:creator>"));
        assert!(xml.contains(&format!(
            r#"protocolInfo="http-get:*:audio/mpeg:{}""#,
            audio.features()
        )));
        assert!(xml.contains(r#"duration="0:03:35.000""#));
        assert!(xml.contains(r#"size="5160384""#));
        assert!(xml.contains(r#"sampleFrequency="44100""#));
        assert!(xml.contains(r#"nrAudioChannels="2""#));
        assert!(xml.contains(r#"bitrate="24000""#));
        assert!(!xml.contains("albumArtURI"));

        let sonos = build_didl(&meta, Some(9));
        assert!(sonos.contains(r#"id="9""#));
        assert!(sonos.contains(r#"duration="00:03:35""#));
        assert!(sonos.contains("albumArtURI") && !sonos.contains("DLNA.ORG"));

        meta.dlna_mp3 = Some(DlnaMp3 {
            transcoded: false,
            duration_ms: 0,
            ..audio
        });
        meta.duration_secs = None;
        let passthrough = build_didl(&meta, None);
        assert!(!passthrough.contains("bitrate=") && !passthrough.contains("duration="));
        assert!(passthrough.contains("DLNA.ORG_CI=0"));

        meta.dlna_mp3 = None;
        let generic = build_didl(&meta, None);
        assert!(generic.contains(r#"id="spotify:track:123""#));
        assert!(generic.contains(r#"protocolInfo="http-get:*:audio/mpeg:*""#));
        assert!(generic.contains("albumArtURI") && !generic.contains("dc:creator"));
    }

    #[test]
    fn soap_double_escapes_didl() {
        let didl = "<DIDL-Lite><dc:title>A &amp; B</dc:title></DIDL-Lite>";
        let env = build_soap_envelope(
            "urn:schemas-upnp-org:service:AVTransport:1",
            "AddURIToQueue",
            &[("EnqueuedURIMetaData", didl)],
        );
        assert!(env.contains(
            "&lt;DIDL-Lite&gt;&lt;dc:title&gt;A &amp;amp; B&lt;/dc:title&gt;&lt;/DIDL-Lite&gt;"
        ));
    }
}
