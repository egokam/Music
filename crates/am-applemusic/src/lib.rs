//! Apple Music integration.
//!
//! ## What this crate is
//!
//! The only place in the app that knows Apple exists. It implements the full
//! third-party playback path:
//!
//! ```text
//! sign in -> catalog -> rendition -> download -> FairPlay decrypt -> audio source
//! ```
//!
//! ## What it deliberately does *not* hide
//!
//! Lossless access is not an official Apple feature for desktop clients, so the
//! measurement (which quality a manifest really declared) is exposed as
//! [`manifest`] types and never assumed. A track with no lossless rendition reports
//! that plainly instead of pretending.
//!
//! ## Layers
//!
//! | Module | Role |
//! |---|---|
//! | [`auth`] | developer token scrape, user token parsing |
//! | [`client`] | the web API requests |
//! | [`manifest`] | master/media playlist parsing, rendition selection |
//! | [`key_source`] | FairPlay context acquisition |
//! | [`fetch`] | ranged download, sample decryption, clear fMP4 out |
//! | [`track`] | the result as an engine `TrackSource` |
//! | [`lyrics`] | TTML/LRC conversion |

pub mod account;
pub mod activity;
pub mod artist;
pub mod auth;
mod avatar;
mod broadcast;
pub mod browse;
pub mod client;
pub mod download;
pub mod error;
pub mod fetch;
pub mod fmp4;
pub mod home;
pub mod key_source;
pub mod link;
pub mod lyrics;
pub mod manifest;
pub mod model;
pub mod motion;
mod pins;
mod playlist_edit;
pub mod radio;
pub mod search;
pub mod session;
pub mod stream;
pub mod track;
pub mod track_actions;
pub mod video;
mod webplay;

pub use account::AccountInfo;
pub use avatar::AccountProfile;
pub use client::{AppleClient, ClientConfig};
pub use download::{download_track, DownloadReport};
pub use error::{AppleError, Result};
pub use key_source::{FpsKeySource, KeySource};
pub use model::{AlbumResource, ArtistResource, PlaylistResource, SearchResponse, SongResource};
pub use session::{Session, SessionStore};
pub use stream::RamCachePolicy;
pub use track::AppleTrackSource;

/// Default `l=` language.
pub const DEFAULT_LANGUAGE: &str = "en-US";

/// Convert a duration to whole milliseconds.
pub fn to_millis(d: std::time::Duration) -> u64 {
    d.as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn millis_helper() {
        assert_eq!(to_millis(std::time::Duration::from_millis(1234)), 1234);
    }

    #[test]
    fn default_language_is_valid() {
        assert_eq!(DEFAULT_LANGUAGE.len(), 5);
    }
}
