//! The language of the interface. Texts are written in English in the code, and
//! `translations.txt` holds them in the other languages of the sign-in screen.

use std::collections::HashMap;
use std::fmt::Display;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

/// One text per paragraph: the English one, then a line for each language as
/// `tag text`. A text without a language is shown in English.
const FILE: &str = include_str!("translations.txt");

/// Tags of the sign-in languages other than English, in the order of a row.
const TAGS: [&str; 10] = [
    "it",
    "zh-Hans-CN",
    "zh-Hant-TW",
    "ja",
    "es-ES",
    "fr-FR",
    "de-DE",
    "ru",
    "pt-BR",
    "ko",
];
/// The language of the texts in the code.
pub(crate) const DEFAULT: &str = "en-GB";
const ENGLISH: usize = usize::MAX;

type Table = HashMap<&'static str, [Option<&'static str>; TAGS.len()]>;

static CURRENT: AtomicUsize = AtomicUsize::new(ENGLISH);

fn table() -> &'static Table {
    static TABLE: OnceLock<Table> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = Table::new();
        let mut row: Option<&mut [Option<&'static str>; TAGS.len()]> = None;
        for line in FILE.lines() {
            if line.is_empty() {
                row = None;
            } else if let Some(row) = row.as_deref_mut() {
                let Some((tag, text)) = line.split_once(' ') else {
                    continue;
                };
                if let Some(at) = TAGS.iter().position(|known| known.starts_with(tag)) {
                    row[at] = Some(text);
                }
            } else {
                row = Some(table.entry(line).or_default());
            }
        }
        table
    })
}

/// Shows the interface in the language with this `tag`, English if unknown.
pub(crate) fn set(tag: &str) {
    let language = TAGS.iter().position(|known| *known == tag);
    CURRENT.store(language.unwrap_or(ENGLISH), Ordering::Relaxed);
}

/// The English `text` in the language chosen by the user. What follows a `|`
/// is never shown: it tells apart words that are the same only in English.
pub(crate) fn tr(text: &'static str) -> &'static str {
    #[cfg(test)]
    if let Some(language) = tests::LANGUAGE.get() {
        return translated(text, language);
    }
    translated(text, CURRENT.load(Ordering::Relaxed))
}

/// [`tr`] for a text that comes from elsewhere, unchanged if it is not known.
pub(crate) fn known(text: String) -> String {
    let found = table().get_key_value(text.as_str());
    found.map_or(text, |(english, _)| tr(english).to_string())
}

fn translated(text: &'static str, language: usize) -> &'static str {
    let english = text.split('|').next().unwrap_or(text);
    if language == ENGLISH {
        return english;
    }
    let row = table().get(text);
    row.and_then(|row| row[language]).unwrap_or(english)
}

/// [`tr`], with `{0}`, `{1}`… replaced by `values`.
pub(crate) fn fill(text: &'static str, values: &[&dyn Display]) -> String {
    let mut out = String::new();
    let mut rest = tr(text);
    while let Some((before, after)) = rest.split_once('{') {
        out.push_str(before);
        let place = after.split_once('}').and_then(|(index, after)| {
            let value = values.get(index.parse::<usize>().ok()?)?;
            Some((value, after))
        });
        match place {
            Some((value, after)) => {
                out.push_str(&value.to_string());
                rest = after;
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out + rest
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::Cell;
    use std::path::Path;

    const ITALIAN: usize = 0;

    thread_local! {
        /// Language of this test alone, while the others run in English.
        pub(crate) static LANGUAGE: Cell<Option<usize>> = const { Cell::new(None) };
    }

    pub(crate) fn only_here(tag: &str) {
        let language = TAGS.iter().position(|known| *known == tag);
        LANGUAGE.set(Some(language.unwrap_or(ENGLISH)));
    }

    /// Every text given to `tr` or `fill` in the file.
    fn texts(source: &str) -> Vec<String> {
        let mut found = Vec::new();
        for call in ["tr(", "fill("] {
            for (at, _) in source.match_indices(call) {
                let name = source[..at].chars().next_back();
                let rest = source[at + call.len()..].trim_start();
                let Some(rest) = rest.strip_prefix('"') else {
                    continue;
                };
                if name.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                    continue;
                }
                let mut text = String::new();
                let mut chars = rest.chars().peekable();
                while let Some(c) = chars.next().filter(|c| *c != '"') {
                    if c != '\\' {
                        text.push(c);
                    } else if chars
                        .next_if(|next| *next == '\n' || *next == '\r')
                        .is_some()
                    {
                        while chars.next_if(|next| next.is_whitespace()).is_some() {}
                    } else {
                        text.extend(chars.next());
                    }
                }
                found.push(text);
            }
        }
        found
    }

    fn missing(folder: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(folder).expect("sources") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                missing(&path, out);
            } else if path.extension().is_some_and(|kind| kind == "rs")
                && !path.ends_with("lang.rs")
            {
                let source = std::fs::read_to_string(&path).expect("source");
                let known = |text: &String| table().contains_key(text.as_str());
                out.extend(texts(&source).into_iter().filter(|text| !known(text)));
            }
        }
    }

    #[test]
    fn every_text_is_translated() {
        let mut lost = Vec::new();
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        missing(&source, &mut lost);
        assert!(lost.is_empty(), "without translation: {lost:#?}");
        for (text, row) in table() {
            assert!(row[ITALIAN].is_some(), "no Italian for {text}");
        }
    }

    #[test]
    fn the_sign_in_languages_are_all_here() {
        let offered = crate::glass::LANGUAGES.iter().map(|language| language.tag);
        for tag in offered.filter(|tag| *tag != DEFAULT) {
            assert!(TAGS.contains(&tag), "{tag}");
        }
        assert_eq!(crate::glass::LANGUAGES.len(), TAGS.len() + 1);
    }

    #[test]
    fn values_follow_the_order_of_the_language() {
        only_here("ja");
        assert_eq!(fill("{0} of {1} songs", &[&2, &9]), "9曲中2曲");
        // Without a word in that language, English is used.
        assert_eq!(tr("Station not found."), "Station not found.");
        only_here(DEFAULT);
        assert_eq!(fill("{0} of {1} songs", &[&2, &9]), "2 of 9 songs");
    }
}
