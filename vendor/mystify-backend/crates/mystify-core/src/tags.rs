//! What Spotify calls the sound of a song: genres, moods and what people listen to it for.

use crate::mix::{entries, TEMPO_BATCH};
use crate::proto::{first_bytes, parse_fields};
use crate::{SpClient, SpotifyError};
use std::collections::HashMap;

/// Kind of `extended-metadata`.
const TRACK_DESCRIPTOR: u64 = 6;
/// Tracks per request.
pub const TAG_BATCH: usize = TEMPO_BATCH;
/// The strongest words of a song say enough. The rest would put it under nearly every filter.
const MAX_TAGS: usize = 8;
/// Genre, mood and activity. Others name instruments, times and eras.
const WANTED: std::ops::RangeInclusive<u8> = 1..=3;

/// The words for one song in lower case, the strongest first.
fn parse_tags(value: &[u8]) -> Vec<String> {
    let mut all: Vec<(f32, String)> = Vec::new();
    for word in parse_fields(value)
        .unwrap_or_default()
        .into_iter()
        .filter(|f| f.num == 1 && f.wire == 2)
    {
        let Ok(fields) = parse_fields(word.bytes) else {
            continue;
        };
        let text = first_bytes(&fields, 1)
            .and_then(|b| std::str::from_utf8(b).ok())
            .unwrap_or_default()
            .trim()
            .to_lowercase();
        let weight = fields
            .iter()
            .find(|f| f.num == 2 && f.wire == 5)
            .and_then(|f| f.bytes.try_into().ok())
            .map_or(0., f32::from_le_bytes);
        // Small numbers, either one by one or packed into one field.
        let types: Vec<u8> = fields
            .iter()
            .filter(|f| f.num == 3)
            .flat_map(|f| {
                if f.wire == 0 {
                    vec![f.varint as u8]
                } else {
                    f.bytes.to_vec()
                }
            })
            .collect();
        let wanted = types.is_empty() || types.iter().any(|t| WANTED.contains(t));
        if wanted && !text.is_empty() && !all.iter().any(|(_, t)| *t == text) {
            all.push((weight, text));
        }
    }
    all.sort_by(|a, b| b.0.total_cmp(&a.0));
    all.into_iter()
        .take(MAX_TAGS)
        .map(|(_, text)| text)
        .collect()
}

impl SpClient {
    /// Genres, moods and activities of up to [`TAG_BATCH`] tracks by URI. Songs without any have an empty list.
    pub async fn tags(
        &self,
        uris: &[String],
    ) -> Result<HashMap<String, Vec<String>>, SpotifyError> {
        let raw = self.extended_metadata(uris, TRACK_DESCRIPTOR).await?;
        let mut all: HashMap<_, _> = uris.iter().map(|u| (u.clone(), Vec::new())).collect();
        all.extend(
            entries(&raw)?
                .into_iter()
                .map(|(uri, value)| (uri, parse_tags(value))),
        );
        Ok(all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::{field_bytes, field_string, field_varint};

    fn word(text: &str, weight: f32, types: &[u8], packed: bool) -> Vec<u8> {
        let mut out = Vec::new();
        field_string(&mut out, 1, text);
        out.push(2 << 3 | 5);
        out.extend(weight.to_le_bytes());
        if packed {
            field_bytes(&mut out, 3, types);
        } else {
            types
                .iter()
                .for_each(|t| field_varint(&mut out, 3, u64::from(*t)));
        }
        out
    }

    #[test]
    fn genres_moods_and_activities_are_read_by_weight() {
        let mut value = Vec::new();
        for w in [
            word("Chill", 0.4, &[2], true),
            word("piano", 0.9, &[4], true),
            word("indie rock", 0.8, &[1], false),
            word("chill", 0.3, &[2, 3], true),
            word("odd", 0.1, &[], true),
        ] {
            field_bytes(&mut value, 1, &w);
        }
        assert_eq!(parse_tags(&value), ["indie rock", "chill", "odd"]);
        assert!(
            parse_tags(&[0xff, 0x01]).is_empty(),
            "nonsense has no words"
        );
    }
}
