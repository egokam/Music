//! Adapter from Mystify's complete lyrics engine to the renderer's lyric model.

use std::path::Path;

use am_applemusic::lyrics::{LyricLine, Syllable};
use mystify_core::lyrics::{Lyrics as MystifyLyrics, Syllable as MystifySyllable};

#[derive(Debug, Clone, Default)]
pub struct Lyrics {
    pub lines: Vec<LyricLine>,
    pub provider: Option<String>,
}

pub fn from_mystify(source: MystifyLyrics) -> Lyrics {
    let provider = source
        .provider_display_name
        .or(source.provider)
        .map(|name| match name.to_ascii_lowercase().as_str() {
            "spotify" => "Spotify".to_string(),
            "lyricsplus" => "LyricsPlus".to_string(),
            "binilyrics" => "BiniLyrics".to_string(),
            "lrclib" => "LRCLIB".to_string(),
            "openlyrics" => "OpenLyrics".to_string(),
            _ => name,
        });
    let lines = source
        .lines
        .into_iter()
        .map(|line| {
            let begin = seconds(line.start_ms);
            let end = line.end_ms.map(seconds);
            let main_syllables = if line.is_background {
                Vec::new()
            } else {
                timed_parts(&line.words, &line.syllables, line.end_ms)
            };
            let background = if line.is_background {
                timed_parts(&line.words, &line.syllables, line.end_ms)
            } else if let Some(text) = line
                .background_words
                .as_deref()
                .filter(|text| !text.trim().is_empty())
            {
                let timed = timed_parts(text, &line.background_syllables, line.end_ms);
                if timed.is_empty() {
                    vec![Syllable {
                        begin,
                        end: end.unwrap_or(begin + 0.6),
                        text: text.trim().to_string(),
                        space_after: true,
                    }]
                } else {
                    timed
                }
            } else {
                Vec::new()
            };
            LyricLine {
                begin,
                end,
                text: if line.is_background {
                    String::new()
                } else {
                    line.words
                },
                translation: line.translation,
                word_timed: !main_syllables.is_empty(),
                syllables: main_syllables,
                background,
                opposite: source.is_rtl,
            }
        })
        .collect();
    Lyrics { lines, provider }
}

/// Reads a Mystify-compatible local `.ttml`/`.lrc`/`.txt` sidecar, then falls
/// back to embedded lyrics tags. It performs no network request or file scan.
pub fn from_local_path(path: &Path) -> Lyrics {
    let parsed = mystify_audio::local::read_lyric_sidecar(path).and_then(|(timed, bytes)| {
        let decoded = mystify_audio::text::decode(&bytes);
        mystify_core::lyrics::parse_lrc(timed, decoded.as_bytes())
    });
    let parsed = parsed.or_else(|| {
        let text = mystify_audio::local::probe_embedded_lyrics(path)?;
        let timed = text.contains('[') && text.contains(':');
        mystify_core::lyrics::parse_lrc(timed, text.as_bytes())
    });
    let Some(mut parsed) = parsed else {
        return Lyrics::default();
    };
    parsed.provider = Some("local_file".into());
    parsed.provider_display_name = Some("Local file".into());
    from_mystify(parsed)
}

fn timed_parts(text: &str, cues: &[MystifySyllable], line_end_ms: Option<u64>) -> Vec<Syllable> {
    if cues.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(cues.len());
    for (index, cue) in cues.iter().enumerate() {
        if cue.start > text.len() || !text.is_char_boundary(cue.start) {
            return Vec::new();
        }
        let next = cues.get(index + 1).map(|next| next.start);
        let end_at = next.unwrap_or(text.len());
        if end_at < cue.start || end_at > text.len() || !text.is_char_boundary(end_at) {
            return Vec::new();
        }
        let raw = &text[cue.start..end_at];
        let part = raw.trim();
        if part.is_empty() {
            continue;
        }
        let begin = seconds(cue.start_ms);
        let end_ms = cue
            .end_ms
            .or_else(|| cues.get(index + 1).map(|next| next.start_ms))
            .or(line_end_ms)
            .unwrap_or_else(|| cue.start_ms.saturating_add(400));
        out.push(Syllable {
            begin,
            end: seconds(end_ms).max(begin),
            text: part.to_string(),
            space_after: raw.chars().last().is_some_and(char::is_whitespace),
        });
    }
    out
}

fn seconds(ms: u64) -> f64 {
    ms as f64 / 1000.0
}
