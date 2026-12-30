//! The fonts of the interface: compiled into the program, installed on the computer,
//! taken from Apple by `apple_fonts`, or added by the user.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use rust_glass::text::TextEngine;

use crate::apple_fonts;

include!(concat!(env!("OUT_DIR"), "/fonts.rs"));

pub(crate) const APPLE_EMOJI: &str = "Apple Color Emoji";
pub(crate) const KINDS: [&str; 3] = ["ttf", "otf", "ttc"];

/// Offered in the settings when the computer has them: fonts made for interfaces and
/// long reads, out of the hundreds there may be.
const OFFERED: [&str; 24] = [
    "SF Compact Text",
    "New York",
    "Inter",
    "Helvetica Neue",
    "Helvetica",
    "Segoe UI Variable",
    "Segoe UI",
    "Roboto",
    "Noto Sans",
    "Open Sans",
    "Adwaita Sans",
    "Cantarell",
    "Ubuntu",
    "Lato",
    "Montserrat",
    "Poppins",
    "Arial",
    "Calibri",
    "Verdana",
    "Tahoma",
    "Trebuchet MS",
    "DejaVu Sans",
    "Liberation Sans",
    "Georgia",
];

/// What there is to choose from, and what was chosen.
#[derive(Default)]
pub struct Fonts {
    /// Families for the text, those the user added first.
    pub families: Vec<String>,
    /// Families of emoji that can really be drawn.
    pub emoji: Vec<String>,
    /// The interface font when none was chosen, with its cut for titles.
    usual: Option<(String, Option<String>)>,
    chosen: Option<(Option<String>, Option<String>)>,
}

impl Fonts {
    /// Loads the embedded fonts and those in `folder`, and makes San Francisco the
    /// usual font. Whatever is missing keeps the system font. Returns whether San
    /// Francisco is there. Call it again when `folder` has something new.
    pub fn load(&mut self, text: &mut TextEngine, folder: &Path) -> bool {
        if self.usual.is_none() {
            for bytes in FONTS {
                text.add_static_font(bytes);
            }
        }
        if !(text.has_family("SF Pro Text") && text.has_family("SF Pro Display")) {
            let files = [apple_fonts::TEXT, apple_fonts::DISPLAY].map(|name| folder.join(name));
            if files.iter().all(|file| file.is_file()) {
                text.add_font_file(&files[0], Some("SF Pro Text"));
                text.add_font_file(&files[1], Some("SF Pro Display"));
            }
        }
        let mut own = Vec::new();
        for file in added(folder) {
            if text.families_in(&file).is_empty() {
                text.add_font_file(&file, None);
            }
            own.extend(text.families_in(&file).into_iter().next());
        }
        let san_francisco = text.has_family("SF Pro Text");
        if san_francisco {
            let display = "SF Pro Display".to_string();
            let display = text.has_family(&display).then_some(display);
            self.usual = Some(("SF Pro Text".into(), display));
        } else if self.usual.is_none() {
            self.usual = Some((text.sans.clone(), text.display.clone()));
        }
        if text.has_family("SF Mono") {
            text.mono = "SF Mono".into();
        }
        self.emoji = text.emoji_families();
        own.retain(|family| !self.emoji.contains(family));
        let offered = OFFERED.iter().filter(|family| text.has_family(family));
        own.extend(offered.map(|family| family.to_string()));
        self.families = own;
        let mut seen = std::collections::HashSet::new();
        self.families.retain(|family| seen.insert(family.clone()));
        self.chosen = None;
        san_francisco
    }

    /// Draws with the families chosen, or with the usual ones where there is no
    /// choice or its font is gone.
    pub fn choose(&mut self, text: &mut TextEngine, font: &Option<String>, emoji: &Option<String>) {
        let same =
            |chosen: &(Option<String>, Option<String>)| &chosen.0 == font && &chosen.1 == emoji;
        if self.chosen.as_ref().is_some_and(same) {
            return;
        }
        self.chosen = Some((font.clone(), emoji.clone()));
        let there = |family: &&String| text.has_family(family);
        let own = font.as_ref().filter(there).map(|font| (font.clone(), None));
        let emoji = emoji.as_ref().filter(there).cloned();
        if let Some((sans, display)) = own.or_else(|| self.usual.clone()) {
            text.sans = sans;
            text.display = display;
        }
        text.emoji = emoji.unwrap_or_else(|| APPLE_EMOJI.into());
    }
}

/// The font files the user added to `folder`.
fn added(folder: &Path) -> Vec<PathBuf> {
    let files = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let mut files: Vec<PathBuf> = files
        .map(|file| file.path())
        .filter(|file| {
            let name = file.file_name().and_then(|name| name.to_str());
            let ours =
                name.is_none_or(|name| [apple_fonts::TEXT, apple_fonts::DISPLAY].contains(&name));
            let kind = file.extension().and_then(|kind| kind.to_str());
            !ours && kind.is_some_and(|kind| KINDS.contains(&kind.to_lowercase().as_str()))
        })
        .collect();
    files.sort();
    files
}

/// Puts a copy of the font `file` in `folder`, where the app finds it from now on.
pub(crate) fn keep(folder: &Path, file: &Path) -> Result<PathBuf, String> {
    if !is_whole(file) {
        return Err(crate::lang::tr("This file isn't a font.").into());
    }
    let name = file.file_name().ok_or("no name")?;
    let place = folder.join(name);
    if place != file {
        let partial = folder.join("new-font.partial");
        std::fs::create_dir_all(folder)
            .and_then(|()| std::fs::copy(file, &partial))
            .and_then(|_| std::fs::rename(&partial, &place))
            .map_err(|error| error.to_string())?;
    }
    Ok(place)
}

/// Looks for the emoji of Apple among the downloads of the user, and keeps them.
pub(crate) fn find_apple_emoji(folder: &Path) -> Option<PathBuf> {
    let downloads = downloads()?;
    [
        "AppleColorEmoji.ttf",
        "AppleColorEmoji.ttc",
        "Apple Color Emoji.ttc",
        "Apple Color Emoji.ttf",
    ]
    .iter()
    .filter(|name| !folder.join(name).exists())
    .map(|name| downloads.join(name))
    .find(|file| is_whole(file))
    .and_then(|file| keep(folder, &file).ok())
}

/// The folder where browsers put what they download.
fn downloads() -> Option<PathBuf> {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })?;
    let home = PathBuf::from(home);
    let named = std::env::var_os("XDG_CONFIG_HOME").map_or(home.join(".config"), PathBuf::from);
    let named = std::fs::read_to_string(named.join("user-dirs.dirs")).unwrap_or_default();
    Some(named_downloads(&named, &home).unwrap_or_else(|| home.join("Downloads")))
}

/// On Linux the folder has a name in the language of the system.
fn named_downloads(settings: &str, home: &Path) -> Option<PathBuf> {
    let line = settings
        .lines()
        .find_map(|line| line.trim().strip_prefix("XDG_DOWNLOAD_DIR="))?;
    let path = line.trim().trim_matches('"');
    Some(match path.strip_prefix("$HOME") {
        Some(rest) => home.join(rest.trim_start_matches('/')),
        None => PathBuf::from(path),
    })
}

/// Whether `file` is a font with all of its tables: a download may be going on.
fn is_whole(file: &Path) -> bool {
    let check = || -> std::io::Result<bool> {
        let mut file = std::fs::File::open(file)?;
        let length = file.metadata()?.len();
        let mut head = [0u8; 16];
        file.read_exact(&mut head)?;
        if head.starts_with(b"ttcf") {
            let first = u32::from_be_bytes([head[12], head[13], head[14], head[15]]);
            file.seek(SeekFrom::Start(first.into()))?;
            file.read_exact(&mut head[..12])?;
        } else {
            file.seek(SeekFrom::Start(12))?;
        }
        if ![&b"\0\x01\0\0"[..], b"OTTO", b"true"].contains(&&head[..4]) {
            return Ok(false);
        }
        let mut tables = vec![0; usize::from(u16::from_be_bytes([head[4], head[5]])) * 16];
        file.read_exact(&mut tables)?;
        let number = |bytes: &[u8]| {
            bytes
                .iter()
                .fold(0u64, |all, byte| (all << 8) | u64::from(*byte))
        };
        Ok(!tables.is_empty()
            && tables
                .chunks_exact(16)
                .all(|table| number(&table[8..12]) + number(&table[12..]) <= length))
    };
    check().unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A font of one table, `length` bytes long.
    fn font(length: u32) -> Vec<u8> {
        let mut font = b"\0\x01\0\0\0\x01\0\0\0\0\0\0glyf\0\0\0\0".to_vec();
        font.extend(28u32.to_be_bytes());
        font.extend(length.to_be_bytes());
        font.extend([7; 10]);
        font
    }

    #[test]
    fn only_whole_fonts_are_kept() {
        let place = tempfile::tempdir().expect("folder");
        let folder = place.path().join("fonts");
        let write = |name: &str, bytes: &[u8]| {
            let file = place.path().join(name);
            std::fs::write(&file, bytes).expect("file");
            file
        };
        let whole = write("Mine.ttf", &font(10));
        assert!(keep(&folder, &write("half.ttf", &font(11))).is_err());
        assert!(keep(&folder, &write("song.ttf", b"ID3 not a font, just a song")).is_err());
        assert_eq!(keep(&folder, &whole), Ok(folder.join("Mine.ttf")));
        std::fs::write(folder.join(apple_fonts::TEXT), font(10)).expect("file");
        assert_eq!(added(&folder), [folder.join("Mine.ttf")]);
    }

    #[test]
    fn the_downloads_are_found_in_every_language() {
        let home = Path::new("/home/someone");
        let settings = "# made by the system\nXDG_DOWNLOAD_DIR=\"$HOME/Scaricati\"\n";
        assert_eq!(
            named_downloads(settings, home),
            Some(home.join("Scaricati"))
        );
        let settings = "XDG_DOWNLOAD_DIR=\"/data/in\"";
        assert_eq!(named_downloads(settings, home), Some("/data/in".into()));
        assert_eq!(named_downloads("", home), None);
    }

    #[test]
    fn a_choice_is_undone_and_a_missing_font_changes_nothing() {
        let mut text = TextEngine::new();
        let mut fonts = Fonts::default();
        fonts.load(&mut text, Path::new("no such folder"));
        fonts.choose(&mut text, &None, &None);
        let usual = (text.sans.clone(), text.display.clone());
        if let Some(family) = fonts.families.first().cloned() {
            fonts.choose(&mut text, &Some(family.clone()), &None);
            assert_eq!((&text.sans, &text.display), (&family, &None));
        }
        fonts.choose(&mut text, &Some("gone".into()), &Some("gone".into()));
        assert_eq!((text.sans.clone(), text.display.clone()), usual);
        assert_eq!(text.emoji, APPLE_EMOJI);
    }
}
