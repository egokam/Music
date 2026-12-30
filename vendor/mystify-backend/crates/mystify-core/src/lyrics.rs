//! Lyrics from Spotify and from LRCLIB, which often knows when each word is sung.

use crate::catalog::load_track;
use crate::client::ApiClient;
use crate::error::SpotifyError;
use crate::Pathfinder;
use mystify_proto::endpoints::SPCLIENT_BASE;
use quick_xml::events::Event;
use quick_xml::{Reader, XmlVersion};
use serde_json::Value;
use std::time::Duration;

/// LRCLIB asks clients to say who they are.
const LRCLIB_AGENT: &str = concat!("Mystify/", env!("CARGO_PKG_VERSION"));
/// How long community lyrics may still take once Spotify has answered:
/// `[word-synced, line-synced, unsynced-or-empty, spotify-errored]`.
const COMMUNITY_WAIT: [Duration; 4] = [
    Duration::from_millis(350),
    Duration::from_millis(800),
    Duration::from_millis(1800),
    Duration::from_millis(3500),
];
const MAX_LYRICS_API_BYTES: usize = 512 * 1024;
const MAX_LYRICS_DOC_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct LyricLine {
    pub start_ms: u64,
    pub end_ms: Option<u64>,
    pub words: String,
    pub syllables: Vec<Syllable>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_words: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub background_syllables: Vec<Syllable>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_background: bool,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Syllable {
    /// Byte offset in LyricLine::words, matching the text shaper.
    pub start: usize,
    pub start_ms: u64,
    pub end_ms: Option<u64>,
}

fn number(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

// Reject incomplete timing data as a unit: an incorrect character count
// would shift every subsequent highlight, especially for non-ASCII text.
fn parse_syllables(
    line: &Value,
    words: &str,
    from: u64,
    until: Option<u64>,
) -> Option<Vec<Syllable>> {
    let parts = line.get("syllables")?.as_array()?;
    let mut cues = Vec::with_capacity(parts.len());
    let mut chars = words.chars();
    let mut last = from;
    for (index, part) in parts.iter().enumerate() {
        let start_ms = number(part.get("startTimeMs")?)?;
        if start_ms < last
            || (index > 0 && start_ms == last)
            || until.is_some_and(|t| start_ms >= t)
        {
            return None;
        }
        let end_ms = part
            .get("endTimeMs")
            .and_then(number)
            .filter(|&t| t > start_ms);
        let count = usize::try_from(number(part.get("numChars")?)?).ok()?;
        let start = words.len() - chars.as_str().len();
        chars.nth(count.checked_sub(1)?)?;
        cues.push(Syllable {
            start,
            start_ms,
            end_ms,
        });
        last = start_ms;
    }
    chars.as_str().trim().is_empty().then_some(cues)
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Lyrics {
    pub sync_type: String,
    pub lines: Vec<LyricLine>,
    pub provider: Option<String>,
    pub provider_display_name: Option<String>,
    pub language: Option<String>,
    pub is_rtl: bool,
}

fn xml_name(name: &[u8]) -> &[u8] {
    name.rsplit(|b| *b == b':').next().unwrap_or(name)
}

fn push_openlyrics_line(lines: &mut Vec<LyricLine>, text: &mut String) {
    let words = text.trim().to_owned();
    text.clear();
    if !words.is_empty() {
        lines.push(LyricLine {
            words,
            ..Default::default()
        });
    }
}

/// Parse an OpenLyrics 0.6–0.9 XML song into the plain-line lyrics model.
/// Chords and comments are presentation metadata and are intentionally omitted.
pub fn parse_openlyrics(bytes: &[u8]) -> Option<Lyrics> {
    if bytes.len() > 128 * 1024 || !bytes.windows(5).any(|w| w == b"<song") {
        return None;
    }
    let mut reader = Reader::from_reader(bytes);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let mut lines = Vec::new();
    let mut text = String::new();
    let mut in_lyrics = false;
    let mut in_lines = false;
    let mut ignored = 0usize;
    let mut language = None;
    let mut root_seen = false;
    loop {
        match reader.read_event_into(&mut buf).ok()? {
            Event::Start(event) => {
                let qname = event.name();
                let name = xml_name(qname.as_ref());
                match name {
                    b"song" if !root_seen => {
                        root_seen = true;
                        language = event
                            .attributes()
                            .flatten()
                            .find(|a| xml_name(a.key.as_ref()) == b"lang")
                            .and_then(|a| {
                                a.decoded_and_normalized_value(
                                    XmlVersion::Implicit1_0,
                                    reader.decoder(),
                                )
                                .ok()
                                .map(|v| v.into_owned())
                            });
                    }
                    b"lyrics" => in_lyrics = true,
                    b"lines" if in_lyrics => {
                        in_lines = true;
                        text.clear();
                    }
                    b"br" if in_lines && ignored == 0 => {
                        push_openlyrics_line(&mut lines, &mut text);
                    }
                    b"comment" | b"chord" if in_lines => ignored += 1,
                    _ => (),
                }
            }
            Event::Empty(event) => {
                let qname = event.name();
                let name = xml_name(qname.as_ref());
                if name == b"br" && in_lines && ignored == 0 {
                    push_openlyrics_line(&mut lines, &mut text);
                }
            }
            Event::Text(event) if in_lines && ignored == 0 => {
                let decoded = event.decode().ok()?;
                text.push_str(&quick_xml::escape::unescape(&decoded).ok()?);
            }
            Event::CData(event) if in_lines && ignored == 0 => {
                text.push_str(&String::from_utf8_lossy(event.as_ref()));
            }
            Event::End(event) => {
                let qname = event.name();
                let name = xml_name(qname.as_ref());
                match name {
                    b"lines" if in_lines => {
                        push_openlyrics_line(&mut lines, &mut text);
                        in_lines = false;
                    }
                    b"comment" | b"chord" if ignored > 0 => ignored -= 1,
                    b"lyrics" => in_lyrics = false,
                    _ => (),
                }
            }
            Event::Eof => break,
            _ => (),
        }
        buf.clear();
    }
    (root_seen && !lines.is_empty()).then_some(Lyrics {
        sync_type: "UNSYNCED".into(),
        lines,
        provider: Some("openlyrics".into()),
        provider_display_name: Some("OpenLyrics".into()),
        language,
        ..Default::default()
    })
}

fn has_real_line_timings(lines: &[LyricLine]) -> bool {
    !(lines.len() >= 2 && lines.iter().all(|l| l.start_ms == lines[0].start_ms))
}

pub fn parse_lyrics(v: &Value) -> Option<Lyrics> {
    let l = v.get("lyrics")?;
    let mut sync_type = l
        .get("syncType")
        .and_then(|s| s.as_str())
        .unwrap_or("UNSYNCED")
        .to_string();
    let mut lines = Vec::new();
    if let Some(arr) = l.get("lines").and_then(|x| x.as_array()) {
        for line in arr {
            let words = line
                .get("words")
                .and_then(|w| w.as_str())
                .unwrap_or("")
                .to_string();
            let start_ms = line.get("startTimeMs").and_then(number).unwrap_or(0);
            let end_ms = line
                .get("endTimeMs")
                .and_then(number)
                .filter(|&x| x > start_ms);
            lines.push(LyricLine {
                start_ms,
                end_ms,
                syllables: parse_syllables(line, &words, start_ms, end_ms).unwrap_or_default(),
                words,
                ..Default::default()
            });
        }
    }
    if sync_type != "UNSYNCED" && !has_real_line_timings(&lines) {
        sync_type = "UNSYNCED".into();
        for line in &mut lines {
            line.syllables.clear();
            line.background_syllables.clear();
        }
    }
    Some(Lyrics {
        sync_type,
        lines,
        provider: l.get("provider").and_then(|x| x.as_str()).map(String::from),
        provider_display_name: l
            .get("providerDisplayName")
            .and_then(|x| x.as_str())
            .map(String::from),
        language: l.get("language").and_then(|x| x.as_str()).map(String::from),
        is_rtl: l
            .get("isRtlLanguage")
            .and_then(|x| x.as_bool())
            .unwrap_or(false),
    })
}

fn parse_lrc_timestamp(s: &str) -> Option<u64> {
    let (m, seconds) = s.split_once(':')?;
    let (sec, frac) = seconds.split_once('.').unwrap_or((seconds, ""));
    if m.is_empty()
        || sec.is_empty()
        || frac.len() > 3
        || !m
            .bytes()
            .chain(sec.bytes())
            .chain(frac.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let (m, sec) = (m.parse::<u64>().ok()?, sec.parse::<u64>().ok()?);
    if m > 1440 || sec >= 60 {
        return None;
    }
    let ms = if frac.is_empty() {
        0
    } else {
        frac.parse::<u64>().ok()? * 10u64.pow(3 - frac.len() as u32)
    };
    let t = m * 60_000 + sec * 1000 + ms;
    (t <= 86_400_000).then_some(t)
}

/// Splits a line of an enhanced LRC at its word tags, `<00:12.34>`. `None` if it has none.
fn split_word_tags(line: &str, line_ms: u64) -> Option<(String, Vec<LyricLine>)> {
    let joined = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut parts = vec![LyricLine {
        start_ms: line_ms,
        ..Default::default()
    }];
    let (mut text, mut rest) = (String::new(), line);
    while let Some((before, after)) = rest.split_once('<') {
        parts.last_mut()?.words.push_str(before);
        text.push_str(before);
        let tag = after
            .split_once('>')
            .and_then(|(tag, next)| Some((parse_lrc_timestamp(tag)?, next)));
        if let Some((start_ms, next)) = tag {
            parts.push(LyricLine {
                start_ms,
                ..Default::default()
            });
            rest = next;
        } else {
            // An ordinary `<`, as in "I <3 you".
            parts.last_mut()?.words.push('<');
            text.push('<');
            rest = after;
        }
    }
    if parts.len() == 1 {
        return None;
    }
    parts.last_mut()?.words.push_str(rest);
    text.push_str(rest);
    for n in 0..parts.len() {
        parts[n].words = joined(&parts[n].words);
        // A tag without a word says when the word before it ends.
        if n > 0 && parts[n].words.is_empty() {
            parts[n - 1].end_ms = Some(parts[n].start_ms);
        }
    }
    Some((joined(&text), parts))
}

fn normalize_supporting_text(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn append_background(line: &mut LyricLine, text: &str, syls: &[Syllable]) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    let offset = match &mut line.background_words {
        Some(existing) if !existing.is_empty() => {
            existing.push(' ');
            let off = existing.len();
            existing.push_str(text);
            off
        }
        slot => {
            *slot = Some(text.to_owned());
            0
        }
    };
    for s in syls {
        line.background_syllables.push(Syllable {
            start: s.start + offset,
            start_ms: s.start_ms,
            end_ms: s.end_ms,
        });
    }
}

fn parse_ttml_timestamp(raw: &str) -> Option<u64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(ms) = s.strip_suffix("ms") {
        let v = ms.trim().parse::<f64>().ok()?;
        return (v.is_finite() && v >= 0.0 && v <= 86_400_000.0).then_some(v.round() as u64);
    }
    if let Some(sec) = s.strip_suffix('s') {
        let v = sec.trim().parse::<f64>().ok()?;
        return (v.is_finite() && v >= 0.0 && v <= 86_400.0).then_some((v * 1000.0).round() as u64);
    }
    let mut seconds = 0.0f64;
    let parts: Vec<&str> = s.split(':').collect();
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    for part in parts {
        let v = part.trim().parse::<f64>().ok()?;
        if !v.is_finite() || v < 0.0 {
            return None;
        }
        seconds = seconds * 60.0 + v;
    }
    let ms = (seconds * 1000.0).round();
    (ms <= 86_400_000.0).then_some(ms as u64)
}

/// Parse TTML lyrics, preserving `ttm:role="x-bg"` spans as supporting vocals.
pub fn parse_ttml(bytes: &[u8]) -> Option<Lyrics> {
    if bytes.len() > 256 * 1024 {
        return None;
    }
    struct SpanFrame {
        is_bg: bool,
        skip: bool,
        begin: Option<u64>,
        end: Option<u64>,
        has_timed_child: bool,
        text: String,
    }
    let mut reader = Reader::from_reader(bytes);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let mut lines: Vec<LyricLine> = Vec::new();
    let mut plain: Vec<LyricLine> = Vec::new();
    let mut language = None;
    let mut root_seen = false;
    let mut in_body = false;
    let mut in_p = false;
    let mut p_begin: Option<u64> = None;
    let mut p_end: Option<u64> = None;
    let mut p_is_bg = false;
    let mut p_skip = false;
    let mut lead_text = String::new();
    let mut lead_syls: Vec<Syllable> = Vec::new();
    let mut bg_text = String::new();
    let mut bg_syls: Vec<Syllable> = Vec::new();
    let mut spans: Vec<SpanFrame> = Vec::new();

    let push_ws_text = |target: &mut String, s: &str| {
        for ch in s.chars() {
            if ch.is_whitespace() {
                if !target.is_empty() && !target.ends_with(' ') {
                    target.push(' ');
                }
            } else {
                target.push(ch);
            }
        }
    };

    loop {
        match reader.read_event_into(&mut buf).ok()? {
            Event::Start(event) => {
                let qname = event.name();
                let name = xml_name(qname.as_ref());
                let attr = |key: &[u8]| {
                    event
                        .attributes()
                        .flatten()
                        .find(|a| xml_name(a.key.as_ref()) == key)
                        .and_then(|a| {
                            a.decoded_and_normalized_value(
                                XmlVersion::Implicit1_0,
                                reader.decoder(),
                            )
                            .ok()
                            .map(|v| v.into_owned())
                        })
                };
                match name {
                    b"tt" if !root_seen => {
                        root_seen = true;
                        language = attr(b"lang");
                    }
                    b"body" => in_body = true,
                    b"p" if in_body || !root_seen => {
                        in_p = true;
                        p_begin = attr(b"begin").and_then(|v| parse_ttml_timestamp(&v));
                        p_end = attr(b"end").and_then(|v| parse_ttml_timestamp(&v));
                        let role = attr(b"role");
                        p_is_bg = role.as_deref() == Some("x-bg");
                        p_skip = matches!(role.as_deref(), Some("x-translation" | "x-roman"));
                        lead_text.clear();
                        lead_syls.clear();
                        bg_text.clear();
                        bg_syls.clear();
                        spans.clear();
                    }
                    b"span" if in_p => {
                        let role = attr(b"role");
                        let parent_bg = spans.last().map_or(p_is_bg, |f| f.is_bg);
                        let parent_skip = spans.last().map_or(p_skip, |f| f.skip);
                        let begin = attr(b"begin").and_then(|v| parse_ttml_timestamp(&v));
                        let end = attr(b"end").and_then(|v| parse_ttml_timestamp(&v));
                        if begin.is_some() {
                            if let Some(parent) = spans.last_mut() {
                                parent.has_timed_child = true;
                            }
                        }
                        spans.push(SpanFrame {
                            is_bg: parent_bg || role.as_deref() == Some("x-bg"),
                            skip: parent_skip
                                || matches!(role.as_deref(), Some("x-translation" | "x-roman")),
                            begin,
                            end,
                            has_timed_child: false,
                            text: String::new(),
                        });
                    }
                    _ => (),
                }
            }
            Event::Text(event) if in_p => {
                let decoded = event.decode().ok()?;
                let unescaped = quick_xml::escape::unescape(&decoded).ok()?;
                if spans.last().map_or(p_skip, |f| f.skip) {
                    buf.clear();
                    continue;
                }
                if let Some(top) = spans.last_mut().filter(|f| f.begin.is_some()) {
                    top.text.push_str(&unescaped);
                } else {
                    let is_bg = spans.last().map_or(p_is_bg, |f| f.is_bg);
                    let target = if is_bg { &mut bg_text } else { &mut lead_text };
                    push_ws_text(target, &unescaped);
                }
            }
            Event::CData(event) if in_p => {
                let text = String::from_utf8_lossy(event.as_ref());
                if spans.last().map_or(p_skip, |f| f.skip) {
                    buf.clear();
                    continue;
                }
                if let Some(top) = spans.last_mut().filter(|f| f.begin.is_some()) {
                    top.text.push_str(&text);
                } else {
                    let is_bg = spans.last().map_or(p_is_bg, |f| f.is_bg);
                    let target = if is_bg { &mut bg_text } else { &mut lead_text };
                    push_ws_text(target, &text);
                }
            }
            Event::End(event) => {
                let qname = event.name();
                let name = xml_name(qname.as_ref());
                match name {
                    b"span" if in_p => {
                        if let Some(frame) = spans.pop() {
                            if !frame.skip && !frame.has_timed_child {
                                if let Some(start_ms) = frame.begin {
                                    let has_lead_ws = frame.text.starts_with(char::is_whitespace);
                                    let has_trail_ws = frame.text.ends_with(char::is_whitespace);
                                    let piece = frame.text.trim();
                                    if !piece.is_empty() {
                                        let (target_text, target_syls) = if frame.is_bg {
                                            (&mut bg_text, &mut bg_syls)
                                        } else {
                                            (&mut lead_text, &mut lead_syls)
                                        };
                                        if has_lead_ws
                                            && !target_text.is_empty()
                                            && !target_text.ends_with(' ')
                                        {
                                            target_text.push(' ');
                                        }
                                        let byte_start = target_text.len();
                                        target_text.push_str(piece);
                                        target_syls.push(Syllable {
                                            start: byte_start,
                                            start_ms,
                                            end_ms: frame.end.filter(|&e| e > start_ms),
                                        });
                                        if has_trail_ws {
                                            target_text.push(' ');
                                        }
                                    }
                                }
                            }
                        }
                    }
                    b"p" if in_p => {
                        in_p = false;
                        if !p_skip {
                            let lead = lead_text.trim_end().to_owned();
                            let bg = bg_text.trim_end().to_owned();
                            if !lead.is_empty() || !bg.is_empty() {
                                let start = p_begin
                                    .or_else(|| lead_syls.first().map(|s| s.start_ms))
                                    .or_else(|| bg_syls.first().map(|s| s.start_ms));
                                if let Some(start_ms) = start {
                                    if lead.is_empty() && !bg.is_empty() {
                                        let bg_start =
                                            bg_syls.first().map_or(start_ms, |s| s.start_ms);
                                        let bg_end = bg_syls
                                            .last()
                                            .and_then(|s| s.end_ms)
                                            .or(p_end)
                                            .filter(|&e| e > bg_start);
                                        lines.push(LyricLine {
                                            start_ms: bg_start,
                                            end_ms: bg_end,
                                            words: bg,
                                            syllables: std::mem::take(&mut bg_syls),
                                            is_background: true,
                                            ..Default::default()
                                        });
                                    } else {
                                        lines.push(LyricLine {
                                            start_ms,
                                            end_ms: p_end.filter(|&e| e > start_ms),
                                            words: lead,
                                            syllables: std::mem::take(&mut lead_syls),
                                            background_words: (!bg.is_empty()).then_some(bg),
                                            background_syllables: std::mem::take(&mut bg_syls),
                                            is_background: false,
                                            translation: None,
                                        });
                                    }
                                } else if !lead.is_empty() {
                                    plain.push(LyricLine {
                                        words: lead,
                                        background_words: (!bg.is_empty()).then_some(bg),
                                        ..Default::default()
                                    });
                                }
                            }
                        }
                    }
                    b"body" => in_body = false,
                    _ => (),
                }
            }
            Event::Eof => break,
            _ => (),
        }
        buf.clear();
    }

    let mut synced = !lines.is_empty();
    if synced {
        if has_real_line_timings(&lines) {
            lines.sort_by_key(|l| l.start_ms);
        } else {
            synced = false;
            for line in &mut lines {
                line.syllables.clear();
                line.background_syllables.clear();
            }
        }
    } else {
        lines = plain;
    }
    (!lines.is_empty()).then(|| Lyrics {
        sync_type: if synced { "LINE_SYNCED" } else { "UNSYNCED" }.into(),
        lines,
        provider: Some("ttml".into()),
        provider_display_name: Some("TTML".into()),
        language,
        ..Default::default()
    })
}

/// Lyrics from an LRC file, TTML/OpenLyrics XML, or plain text when they are not `timed`.
pub fn parse_lrc(timed: bool, bytes: &[u8]) -> Option<Lyrics> {
    if bytes.len() > 256 * 1024 {
        return None;
    }
    if bytes.windows(5).any(|w| w == b"<song") {
        return parse_openlyrics(bytes);
    }
    if bytes.windows(3).any(|w| w == b"<tt")
        || (bytes.windows(3).any(|w| w == b"<p ") && bytes.windows(4).any(|w| w == b"</p>"))
    {
        if let Some(ttml) = parse_ttml(bytes) {
            return Some(ttml);
        }
    }
    if bytes.len() > 128 * 1024 {
        return None;
    }
    let text = std::str::from_utf8(bytes)
        .ok()?
        .trim_start_matches('\u{feff}');
    let (mut lines, mut plain): (Vec<LyricLine>, Vec<LyricLine>) = (Vec::new(), Vec::new());
    let mut backing_rows: Vec<(String, Vec<Syllable>, u64)> = Vec::new();
    let mut previous: Vec<usize> = Vec::new();
    let mut offset = 0;
    for raw in text.lines().take(2048) {
        let mut rest = raw.trim();
        if rest.is_empty() {
            previous.clear();
            continue;
        }
        if timed {
            if let Some(inner) = rest.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
                if let Some((key, body)) = inner.split_once(':') {
                    if key.trim().eq_ignore_ascii_case("bg") {
                        let body = body.trim();
                        if let Some((bg_text, parts)) = split_word_tags(body, 0) {
                            let bg_text: String = bg_text.chars().take(512).collect();
                            if !bg_text.is_empty() {
                                let syls = cues(&bg_text, &parts).unwrap_or_default();
                                if let Some(onset) = syls.first().map(|s| s.start_ms) {
                                    backing_rows.push((bg_text, syls, onset));
                                }
                            }
                        } else if !body.is_empty() && !previous.is_empty() {
                            let bg_text: String = body.chars().take(512).collect();
                            let norm = normalize_supporting_text(&bg_text);
                            for &idx in &previous {
                                let dup = lines[idx]
                                    .background_words
                                    .as_deref()
                                    .is_some_and(|e| normalize_supporting_text(e) == norm);
                                if !dup {
                                    append_background(&mut lines[idx], &bg_text, &[]);
                                }
                            }
                        }
                        continue;
                    }
                }
            }
        }
        // A line that repeats carries all of its times.
        let mut stamps = Vec::new();
        while timed && stamps.len() < 16 {
            let Some((tag, next)) = rest.strip_prefix('[').and_then(|r| r.split_once(']')) else {
                break;
            };
            let Some(ms) = parse_lrc_timestamp(tag) else {
                break;
            };
            stamps.push(ms);
            rest = next.trim_start();
        }
        if let Some((_, ms)) = rest
            .strip_prefix('[')
            .and_then(|r| r.strip_suffix(']')?.split_once(':'))
            .filter(|(key, _)| timed && key.trim().eq_ignore_ascii_case("offset"))
        {
            offset = ms.trim().parse::<i32>().unwrap_or(0);
        }
        let tagged = stamps.first().and_then(|&ms| split_word_tags(rest, ms));
        let words: String = tagged
            .as_ref()
            .map_or(rest, |(text, _)| text)
            .chars()
            .take(512)
            .collect();
        // Word times belong to one moment of the song, so a line that repeats goes without them.
        let syllables = tagged
            .filter(|_| stamps.len() == 1)
            .and_then(|(_, parts)| cues(&words, &parts))
            .filter(|c| c.first().is_some_and(|c| c.start_ms >= stamps[0]))
            .unwrap_or_default();
        if !stamps.is_empty() {
            previous.clear();
            let room = 2048 - lines.len();
            for start_ms in stamps.into_iter().take(room) {
                previous.push(lines.len());
                lines.push(LyricLine {
                    start_ms,
                    words: words.clone(),
                    syllables: syllables.clone(),
                    ..Default::default()
                });
            }
        } else {
            previous.clear();
            if (!timed || !raw.trim_start().starts_with('[')) && !words.is_empty() {
                plain.push(LyricLine {
                    words,
                    ..Default::default()
                });
            }
        }
    }
    let has_timed = !lines.is_empty() || !backing_rows.is_empty();
    let all_zero =
        lines.len() >= 2 && backing_rows.is_empty() && lines.iter().all(|l| l.start_ms == 0);
    let synced = has_timed && !all_zero;
    if has_timed {
        if lines.is_empty() && !backing_rows.is_empty() {
            let mut seen: Vec<(String, u64)> = Vec::new();
            for (bg_text, bg_syls, onset) in backing_rows.drain(..) {
                let norm = normalize_supporting_text(&bg_text);
                if seen
                    .iter()
                    .any(|(n, ms)| n == &norm && ms.abs_diff(onset) <= 250)
                {
                    continue;
                }
                seen.push((norm, onset));
                let end_ms = bg_syls.last().and_then(|s| s.end_ms).filter(|&e| e > onset);
                lines.push(LyricLine {
                    start_ms: onset,
                    end_ms,
                    words: bg_text,
                    syllables: bg_syls,
                    is_background: true,
                    ..Default::default()
                });
            }
        } else if !backing_rows.is_empty() {
            let mut seen: Vec<(usize, String, u64)> = Vec::new();
            for (bg_text, bg_syls, onset) in backing_rows {
                let mut target = 0usize;
                let tolerance = onset.saturating_add(20);
                for i in 0..lines.len() {
                    let cand = lines[i].start_ms;
                    if cand <= tolerance
                        && (lines[target].start_ms > tolerance || cand >= lines[target].start_ms)
                    {
                        target = i;
                    }
                }
                let norm = normalize_supporting_text(&bg_text);
                if seen
                    .iter()
                    .any(|(t, n, ms)| *t == target && n == &norm && ms.abs_diff(onset) <= 250)
                {
                    continue;
                }
                seen.push((target, norm, onset));
                append_background(&mut lines[target], &bg_text, &bg_syls);
            }
        }
        // A positive offset makes the lyrics come sooner.
        let shift = |ms: &mut u64| *ms = ms.saturating_add_signed(-i64::from(offset));
        for line in &mut lines {
            shift(&mut line.start_ms);
            line.end_ms.iter_mut().for_each(shift);
            line.end_ms = line.end_ms.filter(|t| *t > line.start_ms);
            for cue in &mut line.syllables {
                shift(&mut cue.start_ms);
                cue.end_ms.iter_mut().for_each(shift);
                cue.end_ms = cue.end_ms.filter(|t| *t > cue.start_ms);
            }
            for cue in &mut line.background_syllables {
                shift(&mut cue.start_ms);
                cue.end_ms.iter_mut().for_each(shift);
                cue.end_ms = cue.end_ms.filter(|t| *t > cue.start_ms);
            }
        }
        lines.sort_by_key(|l| l.start_ms);
        lines = pair_translations(lines, all_zero);
    } else {
        lines = plain
    }
    let sync_type = if synced { "LINE_SYNCED" } else { "UNSYNCED" }.into();
    (!lines.is_empty()).then(|| Lyrics {
        sync_type,
        lines,
        ..Default::default()
    })
}

/// Pairs consecutive original/translation lines sharing the same timestamp
/// (or alternating lines in all-`[00:00.00]` bilingual LRC files).
fn pair_translations(lines: Vec<LyricLine>, all_zero: bool) -> Vec<LyricLine> {
    if all_zero && (lines.len() < 4 || lines.len() % 2 != 0) {
        return lines;
    }
    let mut out: Vec<LyricLine> = Vec::with_capacity(lines.len());
    for line in lines {
        let can_pair = out.last().is_some_and(|prev| {
            prev.translation.is_none()
                && !prev.words.trim().is_empty()
                && !line.words.trim().is_empty()
                && prev.words.trim() != line.words.trim()
                && (all_zero || prev.start_ms == line.start_ms)
        });
        if can_pair {
            if let Some(prev) = out.last_mut() {
                prev.translation = Some(line.words);
            }
        } else {
            out.push(line);
        }
    }
    out
}

/// A YAML string on one line.
fn scalar(s: &str) -> Option<String> {
    if let Some(inner) = s.strip_prefix('\'') {
        let inner = inner.strip_suffix('\'')?;
        return (!inner.replace("''", "").contains('\'')).then(|| inner.replace("''", "'"));
    }
    if s.starts_with('"') {
        return serde_json::from_str(s).ok();
    }
    (!s.starts_with(['|', '>', '&', '*', '!', '[', '{'])).then(|| s.to_owned())
}

/// Times of the words of a line. Some files are timed so badly that most of a line passes at once;
/// such a line is better off without them.
fn cues(text: &str, words: &[LyricLine]) -> Option<Vec<Syllable>> {
    const RUSHED_MS: u64 = 50;
    let mut out: Vec<Syllable> = Vec::with_capacity(words.len());
    let mut at = 0;
    for w in words.iter().filter(|w| !w.words.trim().is_empty()) {
        let word = w.words.trim();
        at = text.len() - text[at..].trim_start().len();
        if !text[at..].starts_with(word) || out.last().is_some_and(|c| c.start_ms > w.start_ms) {
            return None;
        }
        out.push(Syllable {
            start: at,
            start_ms: w.start_ms,
            end_ms: w.end_ms.filter(|t| *t > w.start_ms),
        });
        at += word.len();
    }
    let rushed = out
        .windows(2)
        .filter(|w| w[1].start_ms - w[0].start_ms < RUSHED_MS)
        .count();
    (text[at..].trim().is_empty() && rushed * 2 <= out.len()).then_some(out)
}

/// Lines and words of a Lyricsfile, the YAML in which LRCLIB keeps word timings. Reads only the
/// flat form that editors write. For anything else it returns `None`, and the LRC is used instead.
fn parse_lyricsfile(file: &str) -> Option<Vec<LyricLine>> {
    let mut lines: Vec<(LyricLine, Vec<LyricLine>)> = Vec::new();
    let mut margin = None;
    for raw in file
        .lines()
        .skip_while(|l| l.trim_end() != "lines:")
        .skip(1)
    {
        let body = raw.trim_start();
        if body.is_empty() {
            continue;
        }
        let indent = raw.len() - body.len();
        let item = body.strip_prefix("- ");
        if indent == 0 && item.is_none() {
            break;
        }
        let margin = *margin.get_or_insert(indent);
        let of_word = indent > margin + if item.is_some() { 0 } else { 2 };
        if item.is_some() && !of_word {
            lines.push(Default::default())
        }
        let (line, words) = lines.last_mut()?;
        if item.is_some() && of_word {
            words.push(LyricLine::default())
        }
        let target = if of_word {
            words.last_mut().unwrap_or(line)
        } else {
            line
        };
        let (key, value) = item.unwrap_or(body).split_once(':')?;
        let value = value.trim();
        match key.trim() {
            "text" => target.words = scalar(value)?,
            "start_ms" => target.start_ms = value.parse().ok()?,
            "end_ms" => target.end_ms = value.parse().ok(),
            _ => (),
        }
    }
    let lines: Vec<_> = lines
        .into_iter()
        .map(|(line, words)| {
            let text = line.words.trim();
            LyricLine {
                start_ms: line.start_ms,
                end_ms: line.end_ms.filter(|t| *t > line.start_ms),
                syllables: cues(text, &words).unwrap_or_default(),
                words: text.to_owned(),
                ..Default::default()
            }
        })
        .collect();
    (!lines.is_empty() && lines.is_sorted_by_key(|l| l.start_ms)).then_some(lines)
}

fn parse_lrclib(v: &Value) -> Option<Lyrics> {
    let text = |key: &str| v[key].as_str().filter(|s| !s.trim().is_empty());
    let mut l = if v["instrumental"] == true {
        Lyrics::default()
    } else if let Some(lines) = text("lyricsfile")
        .filter(|_| v["hasWordSync"] == true)
        .and_then(parse_lyricsfile)
    {
        Lyrics {
            sync_type: "LINE_SYNCED".into(),
            lines,
            ..Default::default()
        }
    } else {
        let synced = text("syncedLyrics").and_then(|s| parse_lrc(true, s.as_bytes()));
        synced.or_else(|| parse_lrc(false, text("plainLyrics")?.as_bytes()))?
    };
    l.is_rtl = l
        .lines
        .iter()
        .flat_map(|l| l.words.chars())
        .find(|c| c.is_alphabetic())
        .is_some_and(|c| ('\u{590}'..='\u{8ff}').contains(&c));
    l.provider_display_name = Some("LRCLIB".into());
    Some(l)
}

fn fold_latin_diacritic(ch: char) -> char {
    match ch {
        'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' => 'a',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'í' | 'ì' | 'î' | 'ï' => 'i',
        'ó' | 'ò' | 'ô' | 'ö' | 'õ' | 'ø' => 'o',
        'ú' | 'ù' | 'û' | 'ü' => 'u',
        'ñ' => 'n',
        'ç' => 'c',
        'ý' | 'ÿ' => 'y',
        _ => ch,
    }
}

fn normalize_match_name(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut last_space = true;
    for ch in value.chars() {
        let ch = if ('\u{FF01}'..='\u{FF5E}').contains(&ch) {
            char::from_u32(ch as u32 - 0xFEE0).unwrap_or(ch)
        } else {
            ch
        };
        if ch.is_alphanumeric() {
            for lower in ch.to_lowercase() {
                out.push(fold_latin_diacritic(lower));
            }
            last_space = false;
        } else if !last_space {
            out.push(' ');
            last_space = true;
        }
    }
    out.trim().to_owned()
}

fn clean_search_title(title: &str) -> String {
    let mut s = title.trim().to_owned();
    // Strip trailing " - Remastered ..." or " - Single/Radio Edit/Explicit/Clean"
    if let Some((head, tail)) = s.rsplit_once(" - ") {
        let t = tail.trim().to_ascii_lowercase();
        if t.contains("remaster")
            || matches!(
                t.as_str(),
                "single" | "radio edit" | "album version" | "explicit" | "clean"
            )
        {
            s = head.trim().to_owned();
        }
    }
    // Strip trailing "(feat. ...)" / "[feat. ...]" / "(Remastered ...)"
    loop {
        let trimmed = s.trim_end();
        let Some((open, close)) = trimmed.chars().last().and_then(|c| match c {
            ')' => Some(('(', ')')),
            ']' => Some(('[', ']')),
            _ => None,
        }) else {
            break;
        };
        let Some(start) = trimmed.rfind(open) else {
            break;
        };
        let inner = trimmed[start + 1..trimmed.len() - close.len_utf8()]
            .trim()
            .to_ascii_lowercase();
        let drop_it = inner.starts_with("feat.")
            || inner.starts_with("feat ")
            || inner.starts_with("ft.")
            || inner.starts_with("ft ")
            || inner.starts_with("featuring ")
            || inner.starts_with("with ")
            || inner.contains("remaster")
            || inner.contains("official")
            || inner.contains("radio edit")
            || inner.contains("single version")
            || inner.contains("album version")
            || matches!(inner.as_str(), "explicit" | "clean" | "mono" | "stereo");
        if !drop_it {
            break;
        }
        let next = trimmed[..start].trim();
        if next.is_empty() {
            break;
        }
        s = next.to_owned();
    }
    if s.is_empty() {
        title.trim().to_owned()
    } else {
        s
    }
}

fn clean_search_artist(artist: &str) -> String {
    let lower = artist.to_ascii_lowercase();
    for sep in [" feat. ", " feat ", " ft. ", " ft ", " featuring "] {
        if let Some(idx) = lower.find(sep) {
            return artist[..idx].trim().to_owned();
        }
    }
    artist.trim().to_owned()
}

fn contains_phrase(haystack: &str, needle: &str) -> bool {
    if haystack.is_empty() || needle.is_empty() {
        return false;
    }
    if haystack == needle {
        return true;
    }
    haystack.match_indices(needle).any(|(idx, _)| {
        let left_ok = idx == 0 || haystack.as_bytes()[idx - 1] == b' ';
        let end = idx + needle.len();
        let right_ok = end == haystack.len() || haystack.as_bytes()[end] == b' ';
        left_ok && right_ok
    })
}

fn version_tags(raw: &str) -> Vec<&'static str> {
    let norm = normalize_match_name(raw);
    const TAGS: &[(&str, &str)] = &[
        ("remix", "remix"),
        ("mixed", "mixed"),
        ("dj mix", "mixed"),
        ("live", "live"),
        ("acoustic", "acoustic"),
        ("unplugged", "acoustic"),
        ("instrumental", "instrumental"),
        ("karaoke", "karaoke"),
        ("sped up", "sped-up"),
        ("speed up", "sped-up"),
        ("nightcore", "sped-up"),
        ("slowed", "slowed"),
        ("chopped", "slowed"),
        ("screwed", "slowed"),
        ("demo", "demo"),
        ("radio edit", "radio-edit"),
        ("extended", "extended"),
        ("acapella", "acapella"),
        ("a cappella", "acapella"),
        ("cover", "cover"),
        ("tribute", "cover"),
    ];
    let mut out = Vec::new();
    for &(phrase, tag) in TAGS {
        if contains_phrase(&norm, phrase) && !out.contains(&tag) {
            out.push(tag);
        }
    }
    out
}

fn has_version_mismatch(wanted_title: &str, candidate_title: &str) -> bool {
    version_tags(wanted_title) != version_tags(candidate_title)
}

fn titles_compatible(wanted_title: &str, candidate_title: &str) -> bool {
    let want = normalize_match_name(&clean_search_title(wanted_title));
    let got = normalize_match_name(&clean_search_title(candidate_title));
    !want.is_empty() && want == got && !has_version_mismatch(wanted_title, candidate_title)
}

/// Splits a multi-artist credit string into normalized individual artist names
/// (also keeping consecutive comma-joined pairs for names like "Tyler, The Creator").
fn artist_names_set(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let full = normalize_match_name(raw);
    if !full.is_empty() {
        out.push(full);
    }
    let mut comma_parts: Vec<String> = Vec::new();
    for comma_seg in raw.split([',', ';', '、']) {
        let seg_norm = normalize_match_name(comma_seg);
        if !seg_norm.is_empty() {
            comma_parts.push(seg_norm);
        }
        // Further split on "&", "/", and featuring keywords.
        let mut pieces = vec![comma_seg.to_owned()];
        for sep in [
            " & ",
            " / ",
            " feat. ",
            " feat ",
            " ft. ",
            " ft ",
            " featuring ",
            " with ",
            " x ",
            " X ",
        ] {
            let mut next = Vec::new();
            for p in pieces {
                let lower = p.to_ascii_lowercase();
                let sep_lower = sep.to_ascii_lowercase();
                let mut rest_p = p.as_str();
                let mut rest_l = lower.as_str();
                while let Some(idx) = rest_l.find(&sep_lower) {
                    next.push(rest_p[..idx].to_owned());
                    rest_p = &rest_p[idx + sep.len()..];
                    rest_l = &rest_l[idx + sep_lower.len()..];
                }
                next.push(rest_p.to_owned());
            }
            pieces = next;
        }
        for p in pieces {
            for sub in p.split(['&', '/']) {
                let n = normalize_match_name(sub);
                if !n.is_empty() && !out.contains(&n) {
                    out.push(n);
                }
            }
        }
    }
    for pair in comma_parts.windows(2) {
        let joined = format!("{} {}", pair[0], pair[1]);
        if !out.contains(&joined) {
            out.push(joined);
        }
    }
    out
}

fn artists_compatible(wanted_artist: &str, candidate_artist: &str) -> bool {
    let want_set = artist_names_set(&clean_search_artist(wanted_artist));
    if want_set.is_empty() {
        return true;
    }
    let got_set = artist_names_set(candidate_artist);
    if got_set.is_empty() {
        return false;
    }
    want_set.iter().any(|w| got_set.iter().any(|g| g == w))
}

fn album_is_unwanted_variant(
    wanted_title: &str,
    wanted_album: &str,
    candidate_album: &str,
) -> bool {
    if candidate_album.trim().is_empty() {
        return false;
    }
    let cand_tags = version_tags(candidate_album);
    let want_title_tags = version_tags(wanted_title);
    let want_album_tags = version_tags(wanted_album);
    for bad in ["mixed", "cover", "karaoke", "instrumental"] {
        if cand_tags.contains(&bad)
            && !want_title_tags.contains(&bad)
            && !want_album_tags.contains(&bad)
        {
            return true;
        }
    }
    false
}

/// Scores BiniLyrics search candidates by title, artist, duration delta, and timing quality.
/// Strictly requires exact cleaned title match, exact artist match, no version/tribute/mixed
/// mismatch, and duration within 5 seconds.
fn pick_bini_lyrics<'a>(
    results: &'a [Value],
    title: &str,
    artist: &str,
    duration_ms: u64,
) -> Option<&'a Value> {
    let want_sec = duration_ms as f64 / 1000.0;
    let mut best: Option<&Value> = None;
    let mut best_score = f64::NEG_INFINITY;
    for (i, hit) in results.iter().enumerate() {
        let Some(obj) = hit.as_object() else { continue };
        let raw_name = obj.get("track_name").and_then(Value::as_str).unwrap_or("");
        let raw_album = obj.get("album_name").and_then(Value::as_str).unwrap_or("");
        if !titles_compatible(title, raw_name) {
            continue;
        }
        if album_is_unwanted_variant(title, "", raw_album) {
            continue;
        }
        let raw_artist = obj.get("artist_name").and_then(Value::as_str).unwrap_or("");
        if !artists_compatible(artist, raw_artist) {
            continue;
        }
        let mut score = 4.0f64;
        if duration_ms > 0 {
            if let Some(dur) = obj.get("duration").and_then(Value::as_f64) {
                let diff = (dur - want_sec).abs();
                if diff > 5.0 {
                    continue;
                }
                if diff <= 1.5 {
                    score += 3.0;
                } else if diff <= 3.0 {
                    score += 1.5;
                }
            }
        }
        score += match obj
            .get("timing_type")
            .and_then(Value::as_str)
            .map(|s| s.to_ascii_lowercase())
            .as_deref()
        {
            Some("word") => 3.0,
            Some("line") => 1.0,
            Some("none") => -2.0,
            _ => 0.0,
        };
        score -= i as f64 * 0.05;
        if score > best_score {
            best_score = score;
            best = Some(hit);
        }
    }
    best
}

fn mark_rtl(l: &mut Lyrics) {
    l.is_rtl = l
        .lines
        .iter()
        .flat_map(|line| line.words.chars())
        .find(|c| c.is_alphabetic())
        .is_some_and(|c| ('\u{590}'..='\u{8ff}').contains(&c));
}

fn is_safe_public_https_url(url: &reqwest::Url) -> bool {
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    let Some(raw_host) = url.host_str() else {
        return false;
    };
    let unbracketed = raw_host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(raw_host);
    if let Ok(ip) = unbracketed.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(ip) => {
                !(ip.is_loopback()
                    || ip.is_private()
                    || ip.is_link_local()
                    || ip.is_broadcast()
                    || ip.is_documentation()
                    || ip.is_unspecified()
                    || ip.is_multicast()
                    || (ip.octets()[0] == 100 && (ip.octets()[1] & 0xc0) == 64))
            }
            std::net::IpAddr::V6(ip) => {
                if let Some(v4) = ip.to_ipv4_mapped() {
                    return !(v4.is_loopback()
                        || v4.is_private()
                        || v4.is_link_local()
                        || v4.is_unspecified());
                }
                let seg0 = ip.segments()[0];
                let unique_local = (seg0 & 0xfe00) == 0xfc00;
                let link_local = (seg0 & 0xffc0) == 0xfe80;
                !(ip.is_loopback()
                    || ip.is_unspecified()
                    || ip.is_multicast()
                    || unique_local
                    || link_local)
            }
        };
    }
    let lower = raw_host.trim_end_matches('.').to_ascii_lowercase();
    !lower.is_empty()
        && lower != "localhost"
        && !lower.ends_with(".localhost")
        && !lower.ends_with(".local")
        && !lower.ends_with(".internal")
        && !lower.ends_with(".lan")
        && lower.contains('.')
}

async fn load_binilyrics(
    api: &ApiClient,
    title: &str,
    artist: &str,
    duration_ms: u64,
) -> Option<Lyrics> {
    let seconds = (duration_ms as f64 / 1000.).round().to_string();
    let url = reqwest::Url::parse_with_params(
        "https://lrc.red/api/v1",
        [
            ("track", title),
            ("artist", artist),
            ("duration", seconds.as_str()),
        ],
    )
    .ok()?;
    let bytes = api
        .get_public_bytes_limited(
            url.as_str(),
            &[("User-Agent", LRCLIB_AGENT)],
            MAX_LYRICS_API_BYTES,
        )
        .await
        .ok()?;
    let body: Value = serde_json::from_slice(&bytes).ok()?;
    let results = body.get("results")?.as_array()?;
    let hit = pick_bini_lyrics(results, title, artist, duration_ms)?;
    let lyrics_url = hit.get("lyricsUrl")?.as_str()?;
    let parsed_url = reqwest::Url::parse(lyrics_url).ok()?;
    if !is_safe_public_https_url(&parsed_url) {
        return None;
    }
    let raw = api
        .get_public_bytes_limited(
            parsed_url.as_str(),
            &[("User-Agent", LRCLIB_AGENT)],
            MAX_LYRICS_DOC_BYTES,
        )
        .await
        .ok()?;
    let mut l = parse_lrc(true, &raw)?;
    mark_rtl(&mut l);
    l.provider = Some("binilyrics".into());
    l.provider_display_name = Some("BiniLyrics".into());
    Some(l)
}

struct CommunityCandidate {
    lyrics: Lyrics,
    /// True when the provider returned matching track title + artist metadata
    /// (or used an exact-match endpoint like LRCLIB `/api/get`).
    /// Candidates without verified metadata are only accepted when cross-verified
    /// against Spotify's official lyrics.
    metadata_verified: bool,
}

fn parse_lyricsplus_duration_ms(meta: &serde_json::Map<String, Value>) -> Option<u64> {
    if let Some(raw) = meta.get("totalDuration").and_then(Value::as_str) {
        if let Some(ms) = parse_ttml_timestamp(raw) {
            return Some(ms);
        }
    }
    if let Some(dur) = meta
        .get("duration")
        .and_then(Value::as_f64)
        .filter(|d| d.is_finite() && *d > 0.0)
    {
        return Some((if dur > 10_000.0 { dur } else { dur * 1000.0 }).round() as u64);
    }
    None
}

fn parse_lyricsplus_checked(
    body: &Value,
    wanted_title: &str,
    wanted_artist: &str,
    wanted_album: &str,
    duration_ms: u64,
) -> Option<CommunityCandidate> {
    let mut has_title = false;
    let mut has_artist = false;
    if let Some(meta) = body.get("metadata").and_then(Value::as_object) {
        if let Some(got_title) = meta
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if !wanted_title.is_empty() && !titles_compatible(wanted_title, got_title) {
                return None;
            }
            has_title = true;
        }
        if let Some(got_artist) = meta
            .get("artist")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if !wanted_artist.is_empty() && !artists_compatible(wanted_artist, got_artist) {
                return None;
            }
            has_artist = true;
        }
        if let Some(got_album) = meta
            .get("album")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if album_is_unwanted_variant(wanted_title, wanted_album, got_album) {
                return None;
            }
        }
        if duration_ms > 0 {
            if let Some(got_ms) = parse_lyricsplus_duration_ms(meta) {
                if got_ms.abs_diff(duration_ms) > 5_000 {
                    return None;
                }
            }
        }
    }
    // Reject tracks whose lyrics extend far past the Spotify track's duration (different/longer song).
    if duration_ms > 0 {
        if let Some(raw) = body.get("lyrics").and_then(Value::as_array) {
            let max_t = raw
                .iter()
                .filter_map(|item| item.get("time").and_then(Value::as_f64))
                .filter(|t| t.is_finite() && *t >= 0.0)
                .map(|t| t.round() as u64)
                .max()
                .unwrap_or(0);
            if max_t > duration_ms + 8_000 {
                return None;
            }
        }
    }
    let lyrics = parse_lyricsplus(body, duration_ms)?;
    Some(CommunityCandidate {
        lyrics,
        metadata_verified: has_title && has_artist,
    })
}

fn is_qq_credit_line(text: &str, start_ms: u64, end_ms: Option<u64>) -> bool {
    let t = text.trim();
    if start_ms > 2_000 {
        return false;
    }
    let short_dur = end_ms.is_some_and(|e| e.saturating_sub(start_ms) <= 100);
    if t.ends_with(':') || t.ends_with('：') {
        return short_dur || start_ms <= 500;
    }
    short_dur
        && (t.contains("作词") || t.contains("作曲") || t.contains("编曲") || t.contains("制作人"))
}

fn parse_lyricsplus(body: &Value, duration_ms: u64) -> Option<Lyrics> {
    let raw = body.get("lyrics")?.as_array()?;
    let static_type = body.get("type").and_then(Value::as_str).is_some_and(|t| {
        matches!(
            t.to_ascii_lowercase().as_str(),
            "static" | "none" | "plain" | "unsynced"
        )
    });
    let mut lines = Vec::new();
    for item in raw {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let time_f = match obj
            .get("time")
            .and_then(Value::as_f64)
            .filter(|t| t.is_finite() && *t >= 0.0)
        {
            Some(t) => t,
            None if static_type => 0.0,
            None => continue,
        };
        let line_start = time_f.round() as u64;
        if duration_ms > 0 && line_start > duration_ms + 5000 {
            continue;
        }
        let line_dur = obj
            .get("duration")
            .and_then(Value::as_f64)
            .filter(|d| d.is_finite() && *d > 0.0)
            .map(|d| d.round() as u64);
        let line_end = line_dur.map(|d| line_start + d);

        let mut lead_text = String::new();
        let mut lead_syls = Vec::new();
        let mut bg_text = String::new();
        let mut bg_syls = Vec::new();

        if let Some(syls) = obj.get("syllabus").and_then(Value::as_array) {
            for syl in syls {
                let Some(s) = syl.as_object() else { continue };
                let Some(t) = s
                    .get("time")
                    .and_then(Value::as_f64)
                    .filter(|t| t.is_finite() && *t >= 0.0)
                else {
                    continue;
                };
                let text = s.get("text").and_then(Value::as_str).unwrap_or("");
                if text.is_empty() {
                    continue;
                }
                let start_ms = t.round() as u64;
                if duration_ms > 0 && start_ms > duration_ms + 5000 {
                    continue;
                }
                let end_ms = s
                    .get("duration")
                    .and_then(Value::as_f64)
                    .filter(|d| d.is_finite() && *d > 0.0)
                    .map(|d| start_ms + d.round() as u64);
                let is_bg = s
                    .get("isBackground")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let (buf, out) = if is_bg {
                    (&mut bg_text, &mut bg_syls)
                } else {
                    (&mut lead_text, &mut lead_syls)
                };
                let piece = if buf.is_empty() {
                    text.trim_start()
                } else {
                    text
                };
                if piece.is_empty() {
                    continue;
                }
                let start = buf.len();
                buf.push_str(piece);
                out.push(Syllable {
                    start,
                    start_ms,
                    end_ms,
                });
            }
        }

        let lead_clean = lead_text.trim_end().to_owned();
        let bg_clean = bg_text.trim_end().to_owned();
        if !lead_clean.is_empty() {
            let start_ms = lead_syls
                .first()
                .map_or(line_start, |s| s.start_ms.min(line_start));
            let end_ms = line_end.or_else(|| lead_syls.last().and_then(|s| s.end_ms));
            if lines.len() < 3 && is_qq_credit_line(&lead_clean, start_ms, end_ms) {
                continue;
            }
            if !lead_syls.windows(2).all(|w| w[0].start_ms <= w[1].start_ms) {
                lead_syls.clear();
            }
            if !bg_syls.windows(2).all(|w| w[0].start_ms <= w[1].start_ms) {
                bg_syls.clear();
            }
            lines.push(LyricLine {
                start_ms,
                end_ms,
                words: lead_clean,
                syllables: lead_syls,
                background_words: (!bg_clean.is_empty()).then_some(bg_clean),
                background_syllables: bg_syls,
                is_background: false,
                translation: None,
            });
        } else if !bg_clean.is_empty() {
            if !bg_syls.windows(2).all(|w| w[0].start_ms <= w[1].start_ms) {
                bg_syls.clear();
            }
            lines.push(LyricLine {
                start_ms: bg_syls.first().map_or(line_start, |s| s.start_ms),
                end_ms: bg_syls.last().and_then(|s| s.end_ms).or(line_end),
                words: bg_clean,
                syllables: bg_syls,
                background_words: None,
                background_syllables: Vec::new(),
                is_background: true,
                translation: None,
            });
        } else {
            let fallback = obj.get("text").and_then(Value::as_str).unwrap_or("").trim();
            if !fallback.is_empty()
                && !(lines.len() < 3 && is_qq_credit_line(fallback, line_start, line_end))
            {
                lines.push(LyricLine {
                    start_ms: line_start,
                    end_ms: line_end,
                    words: fallback.to_owned(),
                    syllables: Vec::new(),
                    background_words: None,
                    background_syllables: Vec::new(),
                    is_background: false,
                    translation: None,
                });
            }
        }
    }
    if lines.is_empty() {
        return None;
    }
    let synced = !static_type && has_real_line_timings(&lines);
    if synced {
        lines.sort_by_key(|l| l.start_ms);
    } else {
        for line in &mut lines {
            line.syllables.clear();
            line.background_syllables.clear();
        }
    }
    let mut l = Lyrics {
        sync_type: if synced { "LINE_SYNCED" } else { "UNSYNCED" }.into(),
        lines,
        provider: Some("lyricsplus".into()),
        provider_display_name: Some("LyricsPlus".into()),
        ..Default::default()
    };
    mark_rtl(&mut l);
    Some(l)
}

async fn load_lyricsplus(
    api: &ApiClient,
    title: &str,
    artist: &str,
    match_artists: &str,
    album: &str,
    duration_ms: u64,
) -> Option<CommunityCandidate> {
    let seconds = (duration_ms as f64 / 1000.).round().to_string();
    let mut query = vec![
        ("title", title),
        ("artist", artist),
        ("duration", seconds.as_str()),
    ];
    if !album.is_empty() {
        query.push(("album", album));
    }
    let url =
        reqwest::Url::parse_with_params("https://lyricsplus.binimum.org/v2/lyrics/get", query)
            .ok()?;
    let bytes = api
        .get_public_bytes_limited(
            url.as_str(),
            &[("User-Agent", LRCLIB_AGENT)],
            MAX_LYRICS_API_BYTES,
        )
        .await
        .ok()?;
    let body: Value = serde_json::from_slice(&bytes).ok()?;
    parse_lyricsplus_checked(&body, title, match_artists, album, duration_ms)
}

fn pick_lrclib_search(
    results: &[Value],
    title: &str,
    artist: &str,
    album: &str,
    duration_ms: u64,
) -> Option<Lyrics> {
    let want_sec = duration_ms as f64 / 1000.0;
    let want_album = normalize_match_name(album);
    let mut best: Option<((u8, u8, bool, i64), Lyrics)> = None;
    for hit in results {
        let Some(obj) = hit.as_object() else { continue };
        if obj.get("instrumental").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let raw_name = obj.get("trackName").and_then(Value::as_str).unwrap_or("");
        let raw_artist = obj.get("artistName").and_then(Value::as_str).unwrap_or("");
        let raw_album = obj.get("albumName").and_then(Value::as_str).unwrap_or("");
        if !titles_compatible(title, raw_name) {
            continue;
        }
        if !artists_compatible(artist, raw_artist) {
            continue;
        }
        if album_is_unwanted_variant(title, album, raw_album) {
            continue;
        }
        let mut dur_bucket = 1u8;
        let mut neg_diff_ms = 0i64;
        if duration_ms > 0 {
            if let Some(dur) = obj.get("duration").and_then(Value::as_f64) {
                let diff = (dur - want_sec).abs();
                if diff > 5.0 {
                    continue;
                }
                dur_bucket = if diff <= 1.5 {
                    3
                } else if diff <= 3.0 {
                    2
                } else {
                    1
                };
                neg_diff_ms = -((diff * 1000.0).round() as i64);
            }
        }
        let Some(lyrics) = parse_lrclib(hit) else {
            continue;
        };
        if lyrics.lines.is_empty() {
            continue;
        }
        let prec = precision(&lyrics);
        let album_exact = !want_album.is_empty() && normalize_match_name(raw_album) == want_album;
        let key = (prec, dur_bucket, album_exact, neg_diff_ms);
        if best.as_ref().is_none_or(|(best_key, _)| key > *best_key) {
            best = Some((key, lyrics));
        }
    }
    best.map(|(_, l)| l)
}

async fn load_lrclib(
    api: &ApiClient,
    title: &str,
    artist: &str,
    match_artists: &str,
    album: &str,
    duration_ms: u64,
) -> Option<CommunityCandidate> {
    let seconds = (duration_ms as f64 / 1000.).round().to_string();
    let query = [
        ("track_name", title),
        ("artist_name", artist),
        ("album_name", album),
        ("duration", &seconds),
    ];
    let exact = match reqwest::Url::parse_with_params("https://lrclib.net/api/get", query) {
        Ok(url) => api
            .get_public_bytes_limited(
                url.as_str(),
                &[("User-Agent", LRCLIB_AGENT)],
                MAX_LYRICS_API_BYTES,
            )
            .await
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|v| parse_lrclib(&v)),
        Err(_) => None,
    };
    if let Some(lyrics) = &exact {
        if precision(lyrics) >= 2 {
            return Some(CommunityCandidate {
                lyrics: exact.unwrap(),
                metadata_verified: true,
            });
        }
    }
    // Exact album lookup missed or only returned unsynced text; search for the same
    // recording under alternate albums/capitalization on LRCLIB.
    let clean_title = clean_search_title(title);
    let clean_artist = clean_search_artist(artist);
    let searched = match reqwest::Url::parse_with_params(
        "https://lrclib.net/api/search",
        [
            ("track_name", clean_title.as_str()),
            ("artist_name", clean_artist.as_str()),
        ],
    ) {
        Ok(url) => api
            .get_public_bytes_limited(
                url.as_str(),
                &[("User-Agent", LRCLIB_AGENT)],
                MAX_LYRICS_API_BYTES,
            )
            .await
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|v| {
                v.as_array().and_then(|arr| {
                    pick_lrclib_search(arr, title, match_artists, album, duration_ms)
                })
            }),
        Err(_) => None,
    };
    let best = match (exact, searched) {
        (Some(a), Some(b)) => {
            if precision(&b) > precision(&a) {
                b
            } else {
                a
            }
        }
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => return None,
    };
    Some(CommunityCandidate {
        lyrics: best,
        metadata_verified: true,
    })
}

fn strip_parens(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = 0usize;
    for ch in s.chars() {
        match ch {
            '(' | '[' | '（' | '【' => depth += 1,
            ')' | ']' | '）' | '】' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out
}

fn is_silent_lyric(words: &str) -> bool {
    !words
        .chars()
        .any(|c| !c.is_whitespace() && !matches!(c, '♪' | '♫' | '♩' | '♬' | '•' | '·'))
}

fn lyric_tokens(text: &str) -> Vec<String> {
    let norm = normalize_match_name(text);
    if norm.is_empty() {
        return Vec::new();
    }
    let mut tokens = Vec::new();
    for word in norm.split_whitespace() {
        if word.chars().any(|c| matches!(c, '\u{2e80}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{ac00}'..='\u{d7af}')) {
            for ch in word.chars() {
                tokens.push(ch.to_string());
            }
        } else {
            tokens.push(word.to_owned());
        }
    }
    tokens
}

fn token_overlap_ratio(a: &[String], b: &[String]) -> (f64, f64) {
    if a.is_empty() || b.is_empty() {
        return (0.0, 0.0);
    }
    let mut counts: std::collections::HashMap<&str, usize> =
        std::collections::HashMap::with_capacity(b.len());
    for tok in b {
        *counts.entry(tok.as_str()).or_insert(0) += 1;
    }
    let mut matched = 0usize;
    for tok in a {
        if let Some(c) = counts.get_mut(tok.as_str()) {
            if *c > 0 {
                *c -= 1;
                matched += 1;
            }
        }
    }
    (
        matched as f64 / a.len() as f64,
        matched as f64 / b.len() as f64,
    )
}

fn lines_text_similar(sp_full: &str, sp_clean: &str, cand_full: &str, cand_clean: &str) -> bool {
    if (!sp_full.is_empty() && sp_full == cand_full)
        || (!sp_clean.is_empty() && sp_clean == cand_clean)
        || (!sp_clean.is_empty() && sp_clean == cand_full)
        || (!sp_full.is_empty() && sp_full == cand_clean)
    {
        return true;
    }
    let a = lyric_tokens(if sp_clean.is_empty() {
        sp_full
    } else {
        sp_clean
    });
    let b = lyric_tokens(if cand_clean.is_empty() {
        cand_full
    } else {
        cand_clean
    });
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let (rec, prec) = token_overlap_ratio(&a, &b);
    let dice = if rec + prec > 0.0 {
        2.0 * rec * prec / (rec + prec)
    } else {
        0.0
    };
    dice >= 0.72
}

#[derive(Clone, Copy, Debug)]
struct SpotifyAlignment {
    /// Median signed offset (`spotify_ms - candidate_ms`) to align the candidate's
    /// master leading silence with Spotify's exact audio stream.
    shift_ms: i64,
    /// Median absolute residual error after applying `shift_ms`.
    residual_ms: u64,
}

fn shift_lyrics(l: &mut Lyrics, shift_ms: i64) {
    if shift_ms == 0 {
        return;
    }
    let shift = |ms: &mut u64| *ms = ms.saturating_add_signed(shift_ms);
    for line in &mut l.lines {
        shift(&mut line.start_ms);
        line.end_ms.iter_mut().for_each(shift);
        line.end_ms = line.end_ms.filter(|&e| e > line.start_ms);
        for cue in &mut line.syllables {
            shift(&mut cue.start_ms);
            cue.end_ms.iter_mut().for_each(shift);
            cue.end_ms = cue.end_ms.filter(|&e| e > cue.start_ms);
        }
        for cue in &mut line.background_syllables {
            shift(&mut cue.start_ms);
            cue.end_ms.iter_mut().for_each(shift);
            cue.end_ms = cue.end_ms.filter(|&e| e > cue.start_ms);
        }
    }
}

/// Checks whether a community lyrics candidate matches Spotify's official exact-track lyrics
/// in both text and timestamps (across the whole song, including the final third and ending).
/// Returns `Some(SpotifyAlignment)` when tightly aligned (up to a small constant master offset),
/// or `None` if mismatched, jittery, or drifted.
fn spotify_alignment(spotify: &Lyrics, candidate: &Lyrics) -> Option<SpotifyAlignment> {
    if spotify.lines.is_empty() {
        return Some(SpotifyAlignment {
            shift_ms: 0,
            residual_ms: 0,
        });
    }
    let sp_leads: Vec<(u64, String, String)> = spotify
        .lines
        .iter()
        .filter(|l| !l.is_background && !is_silent_lyric(&l.words))
        .map(|l| {
            let full = normalize_match_name(&l.words);
            let clean = normalize_match_name(&strip_parens(&l.words));
            (l.start_ms, full, clean)
        })
        .filter(|(_, f, _)| !f.is_empty())
        .collect();
    let cand_leads: Vec<(u64, String, String)> = candidate
        .lines
        .iter()
        .filter(|l| !l.is_background && !is_silent_lyric(&l.words))
        .map(|l| {
            let mut combined = l.words.clone();
            if let Some(bg) = l
                .background_words
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                combined.push(' ');
                combined.push_str(bg);
            }
            let full = normalize_match_name(&combined);
            let clean = normalize_match_name(&strip_parens(&l.words));
            (l.start_ms, full, clean)
        })
        .filter(|(_, f, _)| !f.is_empty())
        .collect();

    if sp_leads.is_empty() {
        return Some(SpotifyAlignment {
            shift_ms: 0,
            residual_ms: 0,
        });
    }
    if cand_leads.is_empty() {
        return None;
    }

    let sp_tokens: Vec<String> = sp_leads
        .iter()
        .flat_map(|(_, f, _)| lyric_tokens(f))
        .collect();
    let cand_tokens: Vec<String> = cand_leads
        .iter()
        .flat_map(|(_, f, _)| lyric_tokens(f))
        .collect();
    let (recall, prec) = token_overlap_ratio(&sp_tokens, &cand_tokens);
    if recall < 0.55 || prec < 0.50 {
        return None;
    }

    if spotify.sync_type == "UNSYNCED" || candidate.sync_type == "UNSYNCED" || sp_leads.len() < 3 {
        return Some(SpotifyAlignment {
            shift_ms: 0,
            residual_ms: 0,
        });
    }

    let n = sp_leads.len().min(300);
    let m = cand_leads.len().min(300);
    let mut dp = vec![vec![0u16; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            let skip = dp[i + 1][j].max(dp[i][j + 1]);
            let take = if lines_text_similar(
                &sp_leads[i].1,
                &sp_leads[i].2,
                &cand_leads[j].1,
                &cand_leads[j].2,
            ) {
                dp[i + 1][j + 1] + 1
            } else {
                0
            };
            dp[i][j] = skip.max(take);
        }
    }

    let mut pairs: Vec<(u64, u64)> = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < n && j < m {
        if lines_text_similar(
            &sp_leads[i].1,
            &sp_leads[i].2,
            &cand_leads[j].1,
            &cand_leads[j].2,
        ) && dp[i][j] == dp[i + 1][j + 1] + 1
        {
            let mut best_j = j;
            let mut best_diff = sp_leads[i].0.abs_diff(cand_leads[j].0);
            let mut k = j + 1;
            while k < m && dp[i][k] == dp[i][j] {
                if lines_text_similar(
                    &sp_leads[i].1,
                    &sp_leads[i].2,
                    &cand_leads[k].1,
                    &cand_leads[k].2,
                ) && dp[i][k] == dp[i + 1][k + 1] + 1
                {
                    let d = sp_leads[i].0.abs_diff(cand_leads[k].0);
                    if d < best_diff {
                        best_diff = d;
                        best_j = k;
                    }
                }
                k += 1;
            }
            pairs.push((sp_leads[i].0, cand_leads[best_j].0));
            i += 1;
            j = best_j + 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }

    let min_anchors = (n * 3 / 10).max(3).min(n);
    if pairs.len() < min_anchors {
        return None;
    }

    // Compute median signed master offset (Spotify - candidate).
    let mut deltas: Vec<i64> = pairs.iter().map(|&(s, c)| s as i64 - c as i64).collect();
    deltas.sort_unstable();
    let shift_ms = deltas[deltas.len() / 2];
    if shift_ms.abs() > 2_500 {
        return None;
    }

    // Check residual consistency after aligning any constant master offset
    // (allowing Musixmatch's natural ~200-500ms human-tap variance while still
    // rejecting drifted, AI-mangled, or wrong-edit timings).
    let mut residuals: Vec<u64> = pairs
        .iter()
        .map(|&(s, c)| s.abs_diff(c.saturating_add_signed(shift_ms)))
        .collect();
    residuals.sort_unstable();
    let res_median = residuals[residuals.len() / 2];
    let res_p80 = residuals[(residuals.len() * 4 / 5).min(residuals.len() - 1)];
    if res_median > 600 || res_p80 > 1_100 {
        return None;
    }

    // Guard the final third and ending against gradual drift or shortened edits.
    let tail_start = (pairs.len() * 2 / 3).min(pairs.len().saturating_sub(2));
    let mut tail_res: Vec<u64> = pairs[tail_start..]
        .iter()
        .map(|&(s, c)| s.abs_diff(c.saturating_add_signed(shift_ms)))
        .collect();
    tail_res.sort_unstable();
    let tail_median = tail_res[tail_res.len() / 2];
    let last_res = pairs
        .last()
        .map_or(0, |&(s, c)| s.abs_diff(c.saturating_add_signed(shift_ms)));
    if tail_median > 650 || last_res > 1_400 {
        return None;
    }

    let sp_end = sp_leads.last().map_or(0, |l| l.0);
    let cand_end = cand_leads
        .last()
        .map_or(0, |l| l.0)
        .saturating_add_signed(shift_ms);
    if cand_end + 3_500 < sp_end || cand_end > sp_end + 5_000 {
        return None;
    }

    Some(SpotifyAlignment {
        shift_ms,
        residual_ms: res_median,
    })
}

fn pick_best_lyrics(
    spotify: Result<Lyrics, SpotifyError>,
    candidates: Vec<CommunityCandidate>,
) -> Result<Lyrics, SpotifyError> {
    match spotify {
        Ok(sp) => {
            let sp_prec = precision(&sp);
            let mut best: Option<(u8, SpotifyAlignment, Lyrics)> = None;
            for cand in candidates {
                let p = precision(&cand.lyrics);
                if p <= sp_prec {
                    continue;
                }
                let Some(align) = spotify_alignment(&sp, &cand.lyrics) else {
                    continue;
                };
                let better = best.as_ref().is_none_or(|(bp, ba, _)| {
                    p > *bp
                        || (p == *bp
                            && (align.residual_ms, align.shift_ms.unsigned_abs())
                                < (ba.residual_ms, ba.shift_ms.unsigned_abs()))
                });
                if better {
                    best = Some((p, align, cand.lyrics));
                }
            }
            Ok(match best {
                Some((_, align, mut c)) => {
                    // Only shift when there is a real master leading-silence difference (>700ms);
                    // smaller offsets are typically Musixmatch's human tap latency (~200-450ms)
                    // and shouldn't delay crisp waveform-aligned word timings.
                    if align.shift_ms.abs() > 700 {
                        shift_lyrics(&mut c, align.shift_ms);
                    }
                    c
                }
                None => sp,
            })
        }
        Err(err) => candidates
            .into_iter()
            .filter(|c| c.metadata_verified)
            .map(|c| c.lyrics)
            .max_by_key(precision)
            .ok_or(err),
    }
}

async fn fetch_community_into(
    api: &ApiClient,
    track_uri: &str,
    track_hint: Option<crate::catalog::Track>,
    tx: tokio::sync::mpsc::UnboundedSender<CommunityCandidate>,
) {
    let t = match track_hint
        .filter(|t| !t.title.trim().is_empty() && !t.artist_names.trim().is_empty())
    {
        Some(hint) => hint,
        None => match load_track(&Pathfinder::new(api.clone()), track_uri).await {
            Ok(track) => track,
            Err(_) => return,
        },
    };
    let artist = t.artists.first().map_or(&t.artist_names, |a| &a.name);
    let match_artists = if !t.artist_names.trim().is_empty() {
        t.artist_names.as_str()
    } else {
        artist
    };
    let album = t.album.as_ref().map_or("", |a| &a.name);
    let lp = load_lyricsplus(api, &t.title, artist, match_artists, album, t.duration_ms);
    let bini = async {
        load_binilyrics(api, &t.title, match_artists, t.duration_ms)
            .await
            .map(|lyrics| CommunityCandidate {
                lyrics,
                metadata_verified: true,
            })
    };
    let lrc = load_lrclib(api, &t.title, artist, match_artists, album, t.duration_ms);
    tokio::pin!(lp, bini, lrc);
    let (mut lp_done, mut bini_done, mut lrc_done) = (false, false, false);
    let deadline = tokio::time::sleep(Duration::from_secs(4));
    tokio::pin!(deadline);
    while !(lp_done && bini_done && lrc_done) {
        let cand = tokio::select! {
            res = &mut lp, if !lp_done => { lp_done = true; res }
            res = &mut bini, if !bini_done => { bini_done = true; res }
            res = &mut lrc, if !lrc_done => { lrc_done = true; res }
            _ = &mut deadline => break,
        };
        if let Some(c) = cand {
            if tx.send(c).is_err() {
                break;
            }
        }
    }
}

fn has_supporting_vocals(l: &Lyrics) -> bool {
    l.lines.iter().any(|line| {
        line.is_background
            || line
                .background_words
                .as_deref()
                .is_some_and(|w| !w.trim().is_empty())
    })
}

/// How closely lyrics follow the song: empty, unsynced, line-synced, word-synced,
/// or word-synced with supporting vocals.
fn precision(l: &Lyrics) -> u8 {
    let leads: Vec<_> = l.lines.iter().filter(|l| !l.is_background).collect();
    let total = if leads.is_empty() {
        l.lines.len()
    } else {
        leads.len()
    };
    let timed = if leads.is_empty() {
        l.lines.iter().filter(|l| !l.syllables.is_empty()).count()
    } else {
        leads.iter().filter(|l| !l.syllables.is_empty()).count()
    };
    match l.sync_type.as_str() {
        _ if l.lines.is_empty() => 0,
        "UNSYNCED" => 1,
        _ if timed * 2 <= total => 2,
        _ if has_supporting_vocals(l) => 4,
        _ => 3,
    }
}

/// Loads the lyrics of a track (`spotify:track:<id>`) from whoever has them timed more closely
/// while staying aligned with Spotify's official lyrics when available.
pub async fn load_lyrics(api: &ApiClient, track_uri: &str) -> Result<Lyrics, SpotifyError> {
    load_lyrics_with_track(api, track_uri, None).await
}

/// Like [`load_lyrics`], reusing known track metadata to skip a redundant `getTrack` call.
pub async fn load_lyrics_with_track(
    api: &ApiClient,
    track_uri: &str,
    track_hint: Option<&crate::catalog::Track>,
) -> Result<Lyrics, SpotifyError> {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let api_bg = api.clone();
    let uri_bg = track_uri.to_owned();
    let hint_bg = track_hint.cloned();
    let community_task = tokio::spawn(async move {
        fetch_community_into(&api_bg, &uri_bg, hint_bg, tx).await;
    });

    let spotify = load_spotify(api, track_uri).await;
    let mut candidates = Vec::new();
    while let Ok(c) = rx.try_recv() {
        candidates.push(c);
    }

    let spotify_prec = spotify.as_ref().map(precision).unwrap_or(0);
    let already_have_max = match &spotify {
        Ok(sp) => candidates
            .iter()
            .any(|c| precision(&c.lyrics) == 4 && spotify_alignment(sp, &c.lyrics).is_some()),
        Err(_) => candidates
            .iter()
            .any(|c| c.metadata_verified && precision(&c.lyrics) == 4),
    };

    if spotify_prec < 4 && !already_have_max {
        let wait = if spotify.is_err() {
            COMMUNITY_WAIT[3]
        } else if spotify_prec >= 3 {
            COMMUNITY_WAIT[0]
        } else if spotify_prec == 2 {
            COMMUNITY_WAIT[1]
        } else {
            COMMUNITY_WAIT[2]
        };
        let deadline = tokio::time::sleep(wait);
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                maybe = rx.recv() => match maybe {
                    Some(c) => {
                        let is_max = precision(&c.lyrics) == 4
                            && match &spotify {
                                Ok(sp) => spotify_alignment(sp, &c.lyrics).is_some(),
                                Err(_) => c.metadata_verified,
                            };
                        candidates.push(c);
                        if is_max {
                            break;
                        }
                    }
                    None => break,
                },
                _ = &mut deadline => break,
            }
        }
    }

    community_task.abort();
    pick_best_lyrics(spotify, candidates)
}

async fn load_spotify(api: &ApiClient, track_uri: &str) -> Result<Lyrics, SpotifyError> {
    let id = track_uri
        .strip_prefix("spotify:track:")
        .unwrap_or(track_uri);
    let url = format!(
        "{SPCLIENT_BASE}/color-lyrics/v2/track/{id}?format=json&vocalRemoval=false&market=from_token"
    );
    let v = api.get_json(&url).await?;
    parse_lyrics(&v).ok_or_else(|| SpotifyError::Status {
        status: 200,
        body: "lyrics response has no `lyrics` field".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pairs_same_timestamp_translations_in_lrc() {
        let lrc = b"\
[00:20.70] Ah, I couldn't bear the pain
[00:20.70] Ah, no pude soportar el dolor
[00:20.70] I long to be released
[00:20.70] Anhelo liberarme
[00:30.28] Hold on...
[00:30.28] Resiste...
";
        let l = parse_lrc(true, lrc).unwrap();
        assert_eq!(l.sync_type, "LINE_SYNCED");
        assert_eq!(l.lines.len(), 3);
        assert_eq!(l.lines[0].words, "Ah, I couldn't bear the pain");
        assert_eq!(
            l.lines[0].translation.as_deref(),
            Some("Ah, no pude soportar el dolor")
        );
        assert_eq!(l.lines[1].words, "I long to be released");
        assert_eq!(l.lines[1].translation.as_deref(), Some("Anhelo liberarme"));
        assert_eq!(l.lines[2].words, "Hold on...");
        assert_eq!(l.lines[2].translation.as_deref(), Some("Resiste..."));
    }

    #[test]
    fn treats_all_zero_bilingual_lrc_as_unsynced_pairs() {
        let lrc = b"\
[00:00.00] First line
[00:00.00] Primera linea
[00:00.00] Second line
[00:00.00] Segunda linea
";
        let l = parse_lrc(true, lrc).unwrap();
        assert_eq!(l.sync_type, "UNSYNCED");
        assert_eq!(l.lines.len(), 2);
        assert_eq!(l.lines[0].translation.as_deref(), Some("Primera linea"));
        assert_eq!(l.lines[1].translation.as_deref(), Some("Segunda linea"));
    }

    #[test]
    fn parses_synced_lyrics() {
        let v = json!({"lyrics": {
            "syncType": "LINE_SYNCED",
            "provider": "musixmatch",
            "providerDisplayName": "Musixmatch",
            "language": "en",
            "isRtlLanguage": false,
            "lines": [
                {"startTimeMs": "1000", "words": "Hello", "endTimeMs": "0"},
                {"startTimeMs": "2500", "words": "World", "endTimeMs": "4000"}
            ]
        }});
        let l = parse_lyrics(&v).unwrap();
        assert_eq!(l.sync_type, "LINE_SYNCED");
        assert_eq!(l.lines.len(), 2);
        assert_eq!(l.lines[0].start_ms, 1000);
        assert_eq!(l.lines[0].end_ms, None);
        assert_eq!(l.lines[1].words, "World");
        assert_eq!(l.lines[1].end_ms, Some(4000));
        assert_eq!(l.provider.as_deref(), Some("musixmatch"));
    }

    #[test]
    fn parses_openlyrics_xml() {
        let xml = br#"<?xml version="1.0"?>
            <song xmlns="http://openlyrics.info/namespace/2009/song" version="0.9" xml:lang="en">
              <properties><titles><title>Grace</title></titles></properties>
              <lyrics><verse name="v1"><lines><chord name="G"/>Amazing <comment>note</comment>grace<br/>How sweet the sound</lines></verse></lyrics>
            </song>"#;
        let l = parse_lrc(false, xml).unwrap();
        assert_eq!(l.sync_type, "UNSYNCED");
        assert_eq!(l.provider_display_name.as_deref(), Some("OpenLyrics"));
        assert_eq!(l.language.as_deref(), Some("en"));
        assert_eq!(
            l.lines
                .iter()
                .map(|line| line.words.as_str())
                .collect::<Vec<_>>(),
            ["Amazing grace", "How sweet the sound"]
        );
    }

    #[test]
    fn syllable_offsets_are_utf8_and_bad_cues_fall_back_to_lines() {
        let mut line = json!({"syllables": [
            {"startTimeMs":"1000", "numChars":2},
            {"startTimeMs":1300, "numChars":"2", "endTimeMs":1700}
        ]});
        let parts = parse_syllables(&line, "тест", 1000, None).unwrap();
        assert_eq!(parts[1].start, "те".len());
        assert_eq!(parts[1].end_ms, Some(1700));
        assert!(parse_syllables(&line, "тесто", 1000, None).is_none());
        line["syllables"][1]["startTimeMs"] = json!(999);
        assert!(parse_syllables(&line, "тест", 1000, None).is_none());
    }

    fn lyricsfile(lines: &str) -> Value {
        json!({"hasWordSync": true, "syncedLyrics": "[00:01.00] From the LRC", "lyricsfile": format!("version: '1.0'\nmetadata:\n  title: x\nlines:\n{lines}plain: |\n  - text: no line\n")})
    }

    #[test]
    fn word_timings_are_read_from_both_styles_of_quotes() {
        let single = "- text: Say \"don't\" uh-uh\n  start_ms: 1000\n  end_ms: 3000\n  words:\n  - text: 'Say '\n    start_ms: 1000\n  - text: '\"don''t\" '\n    start_ms: 1400\n  - text: uh-\n    start_ms: 1900\n  - text: uh\n    start_ms: 2200\n";
        let double = "  - text: \"Тёмная ночь \"\n    start_ms: 4000\n    words:\n      - text: \"Тёмная \"\n        start_ms: 4000\n        end_ms: 4300\n      - text: \"ночь \"\n        start_ms: 4400\n    end_ms: 5000\n";
        let l = parse_lrclib(&lyricsfile(single)).unwrap();
        assert_eq!(l.lines[0].words, "Say \"don't\" uh-uh");
        assert_eq!(
            l.lines[0]
                .syllables
                .iter()
                .map(|s| (s.start, s.start_ms))
                .collect::<Vec<_>>(),
            [(0, 1000), (4, 1400), (12, 1900), (15, 2200)]
        );
        let l = parse_lrclib(&lyricsfile(double)).unwrap();
        assert_eq!(
            (l.lines.len(), l.lines[0].words.as_str(), l.lines[0].end_ms),
            (1, "Тёмная ночь", Some(5000))
        );
        assert_eq!(
            (
                l.lines[0].syllables[1].start,
                l.lines[0].syllables[0].end_ms
            ),
            ("Тёмная ".len(), Some(4300))
        );
        assert_eq!(precision(&l), 3);
    }

    #[test]
    fn words_that_all_pass_at_once_are_dropped() {
        let starts = [38_400, 41_134, 41_155, 41_182, 41_201];
        let words: String = ["They", "told", "him", "don't", "come"]
            .iter()
            .zip(starts)
            .map(|(w, at)| format!("  - text: \"{w} \"\n    start_ms: {at}\n"))
            .collect();
        let l = parse_lrclib(&lyricsfile(&format!(
            "- text: They told him don't come\n  start_ms: 38400\n  words:\n{words}"
        )))
        .unwrap();
        assert_eq!(
            (
                l.lines[0].start_ms,
                l.lines[0].syllables.len(),
                precision(&l)
            ),
            (38_400, 0, 2)
        );
    }

    #[test]
    fn what_the_lyricsfile_parser_cannot_read_comes_from_the_lrc() {
        for lines in [
            "- text: 'broken over\n    two lines'\n  start_ms: 1\n",
            "- text: |\n    block\n  start_ms: 1\n",
            "- text: a\n  start_ms: soon\n",
            "",
        ] {
            assert_eq!(
                parse_lrclib(&lyricsfile(lines)).unwrap().lines[0].words,
                "From the LRC",
                "{lines:?}"
            );
        }
        assert!(parse_lrclib(&json!({"instrumental": true}))
            .unwrap()
            .lines
            .is_empty());
        assert!(parse_lrclib(&json!({"instrumental": false, "plainLyrics": null})).is_none());
        assert_eq!(
            precision(&parse_lrclib(&json!({"plainLyrics": "One\nTwo"})).unwrap()),
            1
        );
    }

    fn starts(line: &LyricLine) -> Vec<(usize, u64, Option<u64>)> {
        line.syllables
            .iter()
            .map(|s| (s.start, s.start_ms, s.end_ms))
            .collect()
    }

    #[test]
    fn word_tags_of_an_lrc_become_word_timings() {
        let l = parse_lrc(true, "[00:01.00] <00:01.00> Тёмная <00:01.40> ночь <00:02.10>\n[00:03.00]Hel<00:03.30>lo <00:03.60>you".as_bytes()).unwrap();
        assert_eq!(
            (l.lines[0].words.as_str(), l.lines[1].words.as_str()),
            ("Тёмная ночь", "Hello you")
        );
        assert_eq!(
            starts(&l.lines[0]),
            [(0, 1000, None), ("Тёмная ".len(), 1400, Some(2100))]
        );
        assert_eq!(
            starts(&l.lines[1]),
            [(0, 3000, None), (3, 3300, None), (6, 3600, None)]
        );
        assert_eq!(precision(&l), 3);
    }

    #[test]
    fn unusable_word_tags_still_leave_clean_lines() {
        // Out of order, before the line, and in a line that repeats.
        for text in [
            "[00:05.00]<00:05.00>One <00:04.00>two",
            "[00:05.00]<00:02.00>One <00:05.50>two",
            "[00:05.00][00:09.00]<00:05.00>One <00:05.50>two",
        ] {
            let l = parse_lrc(true, text.as_bytes()).unwrap();
            assert!(
                l.lines
                    .iter()
                    .all(|l| l.words == "One two" && l.syllables.is_empty()),
                "{text}"
            );
        }
        for text in ["I <3 you", "a < b > c", "<b>bold</b>", "two  spaces"] {
            assert_eq!(
                parse_lrc(true, format!("[00:01.00]{text}").as_bytes())
                    .unwrap()
                    .lines[0]
                    .words,
                text
            );
        }
        let long = format!("[00:01.00]<00:01.00>{} <00:02.00>end", "я".repeat(600));
        let l = parse_lrc(true, long.as_bytes()).unwrap();
        assert_eq!(
            (l.lines[0].words.chars().count(), l.lines[0].syllables.len()),
            (512, 0)
        );
    }

    #[test]
    fn lrc_offset_moves_lines_and_words() {
        let at = |offset: &str| {
            let l = parse_lrc(
                true,
                format!(
                    "[{offset}]\n[00:01.00]<00:01.00>One <00:01.50>two <00:02.00>\n[00:04.00]Three"
                )
                .as_bytes(),
            )
            .unwrap();
            (
                l.lines[0].start_ms,
                starts(&l.lines[0])[1],
                l.lines[1].start_ms,
            )
        };
        assert_eq!(at("offset:+500"), (500, (4, 1000, Some(1500)), 3500));
        assert_eq!(at("Offset: -250"), (1250, (4, 1750, Some(2250)), 4250));
        assert_eq!(at("offset:3000"), (0, (4, 0, None), 1000));
        for ignored in ["offset:soon", "offset:", "offset:99999999999", "ar:500"] {
            assert_eq!(
                at(ignored),
                (1000, (4, 1500, Some(2000)), 4000),
                "{ignored}"
            );
        }
    }

    #[test]
    fn missing_lyrics_field_returns_none() {
        assert!(parse_lyrics(&json!({"error": "not found"})).is_none());
    }

    #[test]
    fn parses_enhanced_lrc_supporting_vocals() {
        let lrc = concat!(
            "[00:15.00]<00:15.00>First <00:16.00>lead<00:17.00>\n",
            "[bg:<00:17.00>Supporting <00:19.00>voice<00:22.00>]\n",
            "[00:19.00]Second lead\n",
            "[bg:Untimed harmony]\n",
        );
        let l = parse_lrc(true, lrc.as_bytes()).unwrap();
        assert_eq!(l.lines.len(), 2);
        assert_eq!(
            l.lines[0].background_words.as_deref(),
            Some("Supporting voice")
        );
        assert_eq!(l.lines[0].background_syllables.len(), 2);
        assert_eq!(l.lines[0].background_syllables[0].start_ms, 17_000);
        assert_eq!(l.lines[0].background_syllables[1].end_ms, Some(22_000));
        assert_eq!(
            l.lines[1].background_words.as_deref(),
            Some("Untimed harmony")
        );
        assert!(l.lines[1].background_syllables.is_empty());
    }

    #[test]
    fn parses_background_only_lrc_without_losing_rows() {
        let lrc = "[bg:<00:17.00>Independent <00:18.00>harmony<00:20.00>]\n";
        let l = parse_lrc(true, lrc.as_bytes()).unwrap();
        assert_eq!(l.sync_type, "LINE_SYNCED");
        assert_eq!(l.lines.len(), 1);
        assert!(l.lines[0].is_background);
        assert_eq!(l.lines[0].words, "Independent harmony");
        assert_eq!(l.lines[0].start_ms, 17_000);
    }

    #[test]
    fn parses_ttml_with_x_bg_supporting_vocals() {
        let ttml = br#"<?xml version="1.0" encoding="UTF-8"?>
        <tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata" xml:lang="en">
          <body>
            <div>
              <p begin="00:15.902" end="00:17.660">
                <span begin="00:15.902" end="00:16.564">Lead</span> <span begin="00:16.564" end="00:16.900">A</span>
                <span ttm:role="x-bg"><span begin="00:16.732" end="00:17.660">(Harmony A)</span></span>
                <span ttm:role="x-translation">Ignored translation</span>
              </p>
              <p begin="00:18.000" end="00:20.000">
                <span ttm:role="x-bg"><span begin="00:18.000" end="00:20.000">Standalone bg</span></span>
              </p>
            </div>
          </body>
        </tt>"#;
        let l = parse_lrc(true, ttml).unwrap();
        assert_eq!(l.sync_type, "LINE_SYNCED");
        assert_eq!(l.language.as_deref(), Some("en"));
        assert_eq!(l.lines.len(), 2);
        assert_eq!(l.lines[0].words, "Lead A");
        assert!(!l.lines[0].is_background);
        assert_eq!(l.lines[0].background_words.as_deref(), Some("(Harmony A)"));
        assert_eq!(l.lines[0].background_syllables.len(), 1);
        assert_eq!(l.lines[0].background_syllables[0].start_ms, 16_732);
        assert_eq!(l.lines[0].background_syllables[0].end_ms, Some(17_660));
        assert!(l.lines[1].is_background);
        assert_eq!(l.lines[1].words, "Standalone bg");
        assert_eq!(l.lines[1].start_ms, 18_000);
    }

    #[test]
    fn bini_scorer_prefers_word_timed_exact_match_and_rejects_mismatches() {
        let results = vec![
            json!({"track_name": "Wrong Song", "artist_name": "Other", "duration": 120, "timing_type": "word", "lyricsUrl": "https://a"}),
            json!({"track_name": "Pump It", "artist_name": "Black Eyed Peas", "duration": 213, "timing_type": "line", "lyricsUrl": "https://b"}),
            json!({"track_name": "Pump It", "artist_name": "Black Eyed Peas", "duration": 213.4, "timing_type": "word", "lyricsUrl": "https://c"}),
        ];
        let picked = pick_bini_lyrics(
            &results,
            "Pump It (Remastered 2020)",
            "Black Eyed Peas",
            213_000,
        )
        .unwrap();
        assert_eq!(picked["lyricsUrl"], "https://c");
        assert!(pick_bini_lyrics(&results[..1], "Pump It", "Black Eyed Peas", 213_000).is_none());
    }

    #[test]
    fn precision_prefers_supporting_vocals_over_lead_only_word_sync() {
        let lead_only = parse_lrc(
            true,
            b"[00:01.00]<00:01.00>Hello <00:01.50>world<00:02.00>\n",
        )
        .unwrap();
        let with_bg = parse_lrc(
            true,
            b"[00:01.00]<00:01.00>Hello <00:01.50>world<00:02.00>\n[bg:<00:01.50>echo<00:02.00>]\n",
        )
        .unwrap();
        assert_eq!(precision(&lead_only), 3);
        assert_eq!(precision(&with_bg), 4);
    }

    #[test]
    fn parses_lyricsplus_supporting_vocals() {
        let body = json!({
            "type": "Word",
            "lyrics": [{
                "time": 15902,
                "duration": 1758,
                "text": "And pump it (Louder)",
                "syllabus": [
                    {"time": 15902, "duration": 173, "text": "And "},
                    {"time": 16075, "duration": 297, "text": "pump "},
                    {"time": 16372, "duration": 192, "text": "it "},
                    {"time": 16732, "duration": 464, "text": "(Loud", "isBackground": true},
                    {"time": 17196, "duration": 464, "text": "er)", "isBackground": true}
                ]
            }]
        });
        let l = parse_lyricsplus(&body, 213_000).unwrap();
        assert_eq!(l.lines.len(), 1);
        assert_eq!(l.lines[0].words, "And pump it");
        assert_eq!(l.lines[0].background_words.as_deref(), Some("(Louder)"));
        assert_eq!(l.lines[0].background_syllables.len(), 2);
        assert_eq!(l.lines[0].background_syllables[0].start_ms, 16732);
        assert_eq!(l.lines[0].background_syllables[1].end_ms, Some(17660));
        assert_eq!(precision(&l), 4);
    }

    #[test]
    fn rejects_unsafe_lyrics_urls() {
        let ok = |u: &str| is_safe_public_https_url(&reqwest::Url::parse(u).unwrap());
        assert!(ok("https://lrc.red/lyrics/123.lrc"));
        assert!(ok("https://cdn.example.com/path/song.ttml"));
        assert!(!ok("http://lrc.red/lyrics/123.lrc"));
        assert!(!ok("https://user@lrc.red/lyrics/123.lrc"));
        assert!(!ok("https://127.0.0.1/secret"));
        assert!(!ok("https://192.168.1.1/admin"));
        assert!(!ok("https://10.0.0.1/internal"));
        assert!(!ok("https://169.254.169.254/latest/meta-data"));
        assert!(!ok("https://[::1]/secret"));
        assert!(!ok("https://localhost/secret"));
        assert!(!ok("https://printer.local/status"));
    }

    #[test]
    fn rejects_nightmare_by_randy_alice_cooper_false_match() {
        // Exact real-world false positive from LyricsPlus/lrc.red for "Nightmare" by "Randy" (4:05).
        let lp_false_hit = json!({
            "type": "Line",
            "metadata": {
                "source": "lrc.red",
                "title": "Welcome to My Nightmare",
                "artist": "B. Kulick, P. Soussan, P. Taylor, Randy Castillo",
                "album": "Humanary Stew: A Tribute to Alice Cooper",
                "totalDuration": "4:44.100"
            },
            "lyrics": [
                {"time": 17570, "duration": 3000, "text": "Welcome to my nightmare"},
                {"time": 21420, "duration": 3000, "text": "I think you're gonna like it"}
            ]
        });
        assert!(
            parse_lyricsplus_checked(&lp_false_hit, "Nightmare", "Randy", "", 245_000).is_none()
        );

        // Exact real-world BiniLyrics results for "Nightmare" by "Randy" (4:05) must all be rejected.
        let bini_results = vec![
            json!({"album_name": "Humanary Stew: A Tribute to Alice Cooper", "artist_name": "B. Kulick, P. Soussan, P. Taylor, Randy Castillo", "duration": 311, "timing_type": "line", "track_name": "Welcome to My Nightmare", "lyricsUrl": "https://a"}),
            json!({"album_name": "holloween - EP", "artist_name": "Randy Provolone", "duration": 156, "timing_type": "line", "track_name": "nightmare", "lyricsUrl": "https://b"}),
            json!({"album_name": "Nightmare - Single", "artist_name": "Randy Fenrir", "duration": 221, "timing_type": "none", "track_name": "Nightmare", "lyricsUrl": "https://c"}),
            json!({"album_name": "Randy Cool", "artist_name": "Randy Cool", "duration": 247, "timing_type": "none", "track_name": "Lexucao", "lyricsUrl": "https://d"}),
        ];
        assert!(pick_bini_lyrics(&bini_results, "Nightmare", "Randy", 245_000).is_none());

        // Multi-artist & comma-in-artist-name matches must still work.
        assert!(artists_compatible(
            "Kanye West",
            "¥$, Kanye West, Ty Dolla $ign"
        ));
        assert!(artists_compatible(
            "¥$, Kanye West, Ty Dolla $ign",
            "Kanye West"
        ));
        assert!(artists_compatible(
            "Tyler, The Creator",
            "Tyler, The Creator, Kali Uchis"
        ));
        assert!(!artists_compatible("Randy", "Randy Castillo"));
        assert!(!artists_compatible("Randy", "Randy Provolone"));
        assert!(!titles_compatible("Nightmare", "Welcome to My Nightmare"));
        assert!(titles_compatible("FE!N", "FE!N (feat. Playboi Carti)"));
    }

    #[test]
    fn bini_scorer_rejects_wrong_artist_duration_and_remixes() {
        let wrong_song = vec![json!({
            "track_name": "Completely Different",
            "artist_name": "Other Artist",
            "duration": 180,
            "timing_type": "word",
            "lyricsUrl": "https://a"
        })];
        assert!(pick_bini_lyrics(&wrong_song, "My Track", "My Artist", 180_000).is_none());

        let wrong_dur = vec![json!({
            "track_name": "Intro",
            "artist_name": "Kanye West",
            "duration": 19,
            "timing_type": "word",
            "lyricsUrl": "https://b"
        })];
        assert!(pick_bini_lyrics(&wrong_dur, "Intro", "Kanye West", 90_000).is_none());

        let remix_and_mixed = vec![
            json!({"track_name": "Blinding Lights (Mixed)", "artist_name": "The Weeknd", "duration": 200, "timing_type": "word", "lyricsUrl": "https://mixed"}),
            json!({"track_name": "Blinding Lights (Major Lazer Remix)", "artist_name": "The Weeknd", "duration": 199, "timing_type": "word", "lyricsUrl": "https://remix"}),
        ];
        assert!(
            pick_bini_lyrics(&remix_and_mixed, "Blinding Lights", "The Weeknd", 200_000).is_none()
        );
    }

    #[test]
    fn lyricsplus_checked_rejects_mismatched_metadata_and_strips_credits() {
        let wrong = json!({
            "metadata": { "title": "Other Song", "artist": "Someone Else" },
            "lyrics": [{ "time": 1000, "duration": 2000, "text": "Hello" }]
        });
        assert!(
            parse_lyricsplus_checked(&wrong, "Real Song", "Real Artist", "", 180_000).is_none()
        );

        let qq = json!({
            "metadata": { "source": "QQ Music" },
            "lyrics": [
                { "time": 120, "duration": 25, "text": "Artist：" },
                { "time": 200, "duration": 30, "text": "作词：Writer" },
                { "time": 5000, "duration": 2000, "text": "Real first line" }
            ]
        });
        let parsed = parse_lyricsplus_checked(&qq, "Real Song", "Artist", "", 180_000).unwrap();
        assert!(!parsed.metadata_verified);
        assert_eq!(parsed.lyrics.lines.len(), 1);
        assert_eq!(parsed.lyrics.lines[0].words, "Real first line");
    }

    fn mk_lyrics(provider: &str, lines: &[(&str, u64, bool, Option<&str>)]) -> Lyrics {
        Lyrics {
            sync_type: "LINE_SYNCED".into(),
            provider: Some(provider.into()),
            lines: lines
                .iter()
                .map(|&(words, start_ms, with_syl, bg)| LyricLine {
                    start_ms,
                    end_ms: Some(start_ms + 2000),
                    words: words.into(),
                    syllables: if with_syl {
                        vec![Syllable {
                            start: 0,
                            start_ms,
                            end_ms: Some(start_ms + 500),
                        }]
                    } else {
                        Vec::new()
                    },
                    background_words: bg.map(str::to_owned),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn pick_best_lyrics_rejects_wrong_song_tail_drift_and_unverified_fallback() {
        let spotify = mk_lyrics(
            "musixmatch",
            &[
                ("First line of the song", 10_000, false, None),
                ("Second line right here", 20_000, false, None),
                ("Third line in the middle", 60_000, false, None),
                ("Fourth line near the end", 120_000, false, None),
                ("Final line of the song (yeah)", 170_000, false, None),
            ],
        );

        let drifted_tail = CommunityCandidate {
            metadata_verified: true,
            lyrics: mk_lyrics(
                "lyricsplus",
                &[
                    ("First line of the song", 10_100, true, None),
                    ("Second line right here", 20_400, true, None),
                    ("Third line in the middle", 58_000, true, None),
                    ("Fourth line near the end", 112_000, true, None),
                    ("Final line of the song", 155_000, true, Some("(yeah)")),
                ],
            ),
        };
        let picked = pick_best_lyrics(Ok(spotify.clone()), vec![drifted_tail]).unwrap();
        assert_eq!(picked.provider.as_deref(), Some("musixmatch"));

        let aligned = CommunityCandidate {
            metadata_verified: false,
            lyrics: mk_lyrics(
                "lyricsplus",
                &[
                    ("First line of the song", 10_150, true, None),
                    ("Second line right here", 20_100, true, None),
                    ("Third line in the middle", 59_800, true, None),
                    ("Fourth line near the end", 120_200, true, None),
                    ("Final line of the song", 170_100, true, Some("(yeah)")),
                ],
            ),
        };
        // Unverified candidate IS allowed when Spotify cross-verification confirms it matches.
        let picked = pick_best_lyrics(Ok(spotify), vec![aligned]).unwrap();
        assert_eq!(picked.provider.as_deref(), Some("lyricsplus"));

        // When Spotify has NO lyrics, unverified empty-metadata candidates are rejected.
        let unverified = CommunityCandidate {
            metadata_verified: false,
            lyrics: mk_lyrics(
                "lyricsplus",
                &[("Some unverified song", 10_000, true, None)],
            ),
        };
        let err = SpotifyError::Status {
            status: 404,
            body: "not found".into(),
        };
        assert!(pick_best_lyrics(Err(err), vec![unverified]).is_err());
    }

    #[test]
    fn static_and_all_zero_lyrics_stay_unsynced_instead_of_jumping_to_end() {
        // LyricsPlus Static response with time=0 on every line (e.g. Stormbringer by Ostrogoth).
        let lp_static = json!({
            "type": "Static",
            "metadata": { "source": "lrc.red", "title": "Stormbringer", "artist": "Ostrogoth" },
            "lyrics": [
                {"time": 0, "duration": 0, "text": "Stormbringer"},
                {"time": 0, "duration": 0, "text": "You're such a stormbringer"},
                {"time": 0, "duration": 0, "text": "Your suspicion!"}
            ]
        });
        let cand =
            parse_lyricsplus_checked(&lp_static, "Stormbringer", "Ostrogoth", "", 275_000).unwrap();
        assert_eq!(cand.lyrics.sync_type, "UNSYNCED");
        assert_eq!(precision(&cand.lyrics), 1);

        // Even if type is omitted or says "Line", all-zero timestamps must stay UNSYNCED.
        let lp_zero = json!({
            "type": "Line",
            "lyrics": [
                {"time": 0, "duration": 0, "text": "Line 1"},
                {"time": 0, "duration": 0, "text": "Line 2"}
            ]
        });
        let l = parse_lyricsplus(&lp_zero, 200_000).unwrap();
        assert_eq!(l.sync_type, "UNSYNCED");
        assert_eq!(precision(&l), 1);

        // Spotify/Musixmatch returning LINE_SYNCED with all startTimeMs=0 must also normalize to UNSYNCED.
        let sp_zero = json!({"lyrics": {
            "syncType": "LINE_SYNCED",
            "lines": [
                {"startTimeMs": "0", "words": "First"},
                {"startTimeMs": "0", "words": "Last"}
            ]
        }});
        let sp = parse_lyrics(&sp_zero).unwrap();
        assert_eq!(sp.sync_type, "UNSYNCED");
        assert_eq!(precision(&sp), 1);
    }

    #[test]
    fn auto_aligns_constant_master_offset_and_rejects_jittery_sync() {
        let spotify = mk_lyrics(
            "musixmatch",
            &[
                ("First line of the song", 10_000, false, None),
                ("Second line right here", 20_000, false, None),
                ("Third line in the middle", 60_000, false, None),
                ("Fourth line near the end", 120_000, false, None),
                ("Final line of the song", 170_000, false, None),
            ],
        );

        // Consistently 900ms early (different Apple Music master leading silence) -> auto-shifted +900ms.
        let early_master = CommunityCandidate {
            metadata_verified: true,
            lyrics: mk_lyrics(
                "lyricsplus",
                &[
                    ("First line of the song", 9_100, true, None),
                    ("Second line right here", 19_120, true, None),
                    ("Third line in the middle", 59_080, true, None),
                    ("Fourth line near the end", 119_100, true, None),
                    ("Final line of the song", 169_100, true, None),
                ],
            ),
        };
        let picked = pick_best_lyrics(Ok(spotify.clone()), vec![early_master]).unwrap();
        assert_eq!(picked.provider.as_deref(), Some("lyricsplus"));
        assert_eq!(picked.lines[0].start_ms, 10_000);
        assert_eq!(picked.lines[0].syllables[0].start_ms, 10_000);
        assert_eq!(picked.lines[4].start_ms, 170_000);

        // Jittery AI-aligned source (alternating early and late) -> rejected, keeps Spotify.
        let jittery = CommunityCandidate {
            metadata_verified: true,
            lyrics: mk_lyrics(
                "binilyrics",
                &[
                    ("First line of the song", 9_100, true, None),
                    ("Second line right here", 20_900, true, None),
                    ("Third line in the middle", 59_000, true, None),
                    ("Fourth line near the end", 121_000, true, None),
                    ("Final line of the song", 169_000, true, None),
                ],
            ),
        };
        let picked = pick_best_lyrics(Ok(spotify), vec![jittery]).unwrap();
        assert_eq!(picked.provider.as_deref(), Some("musixmatch"));
    }

    #[test]
    fn lrclib_search_folds_accents_and_prefers_synced_matching_duration() {
        assert!(titles_compatible(
            "Canción De Las Simples Cosas",
            "Cancion de las simples cosas"
        ));
        assert!(artists_compatible("Mercedes Sosa", "Mercedes Sosa"));

        let results = vec![
            json!({
                "trackName": "Canción De Las Simples Cosas",
                "artistName": "Mercedes Sosa",
                "albumName": "A Quién Doy",
                "duration": 171.0,
                "plainLyrics": "Uno se despide\nLo mismo que un árbol"
            }),
            json!({
                "trackName": "Canción de las Simples Cosas (En Vivo)",
                "artistName": "Mercedes Sosa",
                "albumName": "Acústico en Suiza",
                "duration": 171.0,
                "syncedLyrics": "[00:10.00] Uno se despide\n[00:22.00] Lo mismo que un árbol"
            }),
            json!({
                "trackName": "Cancion De Las Simples Cosas",
                "artistName": "Mercedes Sosa",
                "albumName": "Serenata Para La Tierra De Uno",
                "duration": 155.0,
                "syncedLyrics": "[00:08.00] Uno se despide\n[00:20.00] Lo mismo que un árbol"
            }),
            json!({
                "trackName": "Canción De Las Simples Cosas",
                "artistName": "Mercedes Sosa",
                "albumName": "Siempre - Una Vida En Canciones",
                "duration": 171.0,
                "syncedLyrics": "[00:09.90] Uno se despide\n[00:22.79] Lo mismo que un árbol"
            }),
        ];

        let picked = pick_lrclib_search(
            &results,
            "Canción De Las Simples Cosas",
            "Mercedes Sosa",
            "A Quién Doy",
            171_000,
        )
        .unwrap();
        assert_eq!(picked.sync_type, "LINE_SYNCED");
        assert_eq!(picked.lines[0].start_ms, 9_900);
        assert_eq!(picked.lines[1].start_ms, 22_790);

        let spotify_unsynced = Lyrics {
            sync_type: "UNSYNCED".into(),
            lines: vec![
                LyricLine {
                    words: "Uno se despide".into(),
                    ..Default::default()
                },
                LyricLine {
                    words: "Lo mismo que un árbol".into(),
                    ..Default::default()
                },
            ],
            provider: Some("musixmatch".into()),
            ..Default::default()
        };
        let upgraded = pick_best_lyrics(
            Ok(spotify_unsynced),
            vec![CommunityCandidate {
                lyrics: picked,
                metadata_verified: true,
            }],
        )
        .unwrap();
        assert_eq!(upgraded.sync_type, "LINE_SYNCED");
        assert_eq!(upgraded.provider_display_name.as_deref(), Some("LRCLIB"));
    }
}
