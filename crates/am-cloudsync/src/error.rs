//! Errors of the cloud sync flow.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum CloudSyncError {
    /// The versioned bag lacks the expected keys or can't be parsed.
    #[error("invalid bag: {0}")]
    Bag(String),

    /// The body of the request or answer isn't a valid plist.
    #[error("invalid plist: {0}")]
    Plist(String),

    /// Unexpected HTTP answer from the service.
    #[error("unexpected answer {status}: {body}")]
    Unexpected { status: u16, body: String },

    /// Transport error (connection, redirect, timeout...).
    #[error("transport: {0}")]
    Transport(String),

    /// The server didn't recognise the Store session.
    #[error("Store session not accepted: {0}")]
    Rejected(String),

    /// Apple no longer accepts the saved credentials: only the user can fix it, with
    /// email and password.
    #[error("sign in to the Apple account again ({0})")]
    SignIn(String),

    /// Error from the authentication crate (anisette, SAP, Store).
    #[error(transparent)]
    Auth(#[from] am_auth::AuthError),
}

impl CloudSyncError {
    /// true if trying again is useless until the user signs in again.
    pub fn needs_sign_in(&self) -> bool {
        matches!(self, CloudSyncError::SignIn(_))
    }

    /// true if Apple's servers are overloaded: they will answer in a while.
    pub fn is_busy(&self) -> bool {
        let status = match self {
            Self::Unexpected { status, .. } => *status,
            Self::Auth(am_auth::AuthError::Unexpected(status, _)) => *status,
            _ => return false,
        };
        status == 429 || (500..600).contains(&status)
    }

    /// Shortcut for transport errors.
    pub fn transport<E: std::fmt::Display>(err: &E) -> Self {
        CloudSyncError::Transport(err.to_string())
    }
}
