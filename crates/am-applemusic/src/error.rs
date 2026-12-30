//! Apple Music integration errors.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum AppleError {
    #[error("http: {}", am_core::error_chain(.0))]
    Http(#[from] reqwest::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("url: {0}")]
    Url(#[from] url::ParseError),
    #[error("no developer token could be found in the web bundle")]
    TokenNotFound,
    #[error("developer token is malformed")]
    BadToken,
    #[error("the account has no Music-User-Token; sign in first")]
    NoUserToken,
    #[error("request rejected by Apple: {status} {body}")]
    Rejected { status: u16, body: String },
    #[error("storefront `{0}` is invalid")]
    Storefront(String),
    #[error("no playable rendition for this track ({0})")]
    NoRendition(String),
    #[error("cannot move a playlist track from {from} to {to}: the playlist has {count}")]
    BadMove {
        from: usize,
        to: usize,
        count: usize,
    },
    #[error("manifest: {0}")]
    Manifest(String),
    #[error("station: {0}")]
    Station(String),
    #[error("byte range {start}+{len} is invalid for a {total} byte file")]
    BadRange { start: u64, len: u64, total: u64 },
    #[error("FairPlay: {0}")]
    FairPlay(String),
    #[error("key source: {0}")]
    KeySource(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("audio: {0}")]
    Audio(#[from] am_audio::EngineError),
}

pub type Result<T> = std::result::Result<T, AppleError>;
