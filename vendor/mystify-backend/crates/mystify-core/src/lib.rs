//! Core transport/client layer for the Rust Spotify engine.
//! Phase 0: token loading, spclient REST, pathfinder persisted GraphQL.

pub mod actions;
pub mod auth;
pub mod cache;
pub mod canvas;
pub mod cast;
pub mod catalog;
pub mod client;
pub mod cloud_import;
pub mod dj;
pub mod downloads;
pub mod error;
pub mod friends;
pub mod jam;
pub mod local_files;
pub mod login;
pub mod lyrics;
pub mod mix;
pub mod pathfinder;
pub mod playlist_signals;
pub mod playplay;
pub mod podcast;
mod proto;
pub mod proxy;
pub mod readings;
pub mod releases;
pub mod spclient;
pub mod tags;
pub mod time_zone;
pub mod user_data;
pub mod util;

pub use auth::{AccessToken, AuthSession, Dbrts};
pub use cache::AudioCache;
pub use client::ApiClient;
pub use error::SpotifyError;
pub use login::{
    await_device_login, load_stored_session, refresh_stored_session, save_stored_session,
    start_device_login, StoredSession,
};
pub use pathfinder::Pathfinder;
pub use spclient::{AutoplayContext, SpClient};
