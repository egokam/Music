//! Engine errors.
//!
//! Grouped so the UI can decide what is fatal: a decode hiccup may skip a track,
//! while an output failure usually stops playback.

use am_core::CoreError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum EngineError {
    #[error(transparent)]
    Core(#[from] CoreError),
    #[error("output: {0}")]
    Output(#[from] am_output::OutputError),
    #[error("source: {0}")]
    Source(String),
    #[error("nothing is loaded")]
    NothingLoaded,
    #[error("engine thread is gone")]
    EngineGone,
    #[error("unsupported source format: {0}")]
    UnsupportedFormat(String),
    #[error("seek to {0:?} is outside the track")]
    SeekOutOfRange(std::time::Duration),
    #[error("decoder: {0}")]
    Decode(String),
}

pub type Result<T> = std::result::Result<T, EngineError>;
