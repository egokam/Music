//! Platform integration.
//!
//! Small and explicit: what the rest of the app needs to know about the machine it runs
//! on, plus a media-session hook that a future SMTC/MPRIS backend can implement without
//! the player learning about either.

use std::sync::Arc;

use thiserror::Error;

/// Operating system family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Windows,
    Linux,
    MacOs,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformInfo {
    pub os: Os,
    pub arch: &'static str,
    /// Whether the current desktop prefers a dark theme.
    pub dark_preferred: bool,
}

impl PlatformInfo {
    pub fn current() -> Self {
        let os = match std::env::consts::OS {
            "windows" => Os::Windows,
            "linux" => Os::Linux,
            "macos" => Os::MacOs,
            _ => Os::Other,
        };
        Self {
            os,
            arch: std::env::consts::ARCH,
            dark_preferred: true,
        }
    }

    /// Whether exclusive output is compiled for this target.
    pub fn supports_exclusive(&self) -> bool {
        matches!(self.os, Os::Windows | Os::Linux | Os::MacOs)
    }

    pub fn label(&self) -> String {
        format!("{:?} / {}", self.os, self.arch)
    }
}

/// One media-control message.
#[derive(Debug, Clone, PartialEq)]
pub enum MediaUpdate {
    Track {
        title: String,
        artist: String,
        album: String,
        cover_url: Option<String>,
    },
    Position {
        position_ms: u64,
        duration_ms: Option<u64>,
    },
    Playing(bool),
    Stopped,
}

/// Receiver for media-session updates.
pub trait MediaControls: Send + Sync {
    fn push(&self, update: MediaUpdate);
    fn describe(&self) -> String;
}

/// Does nothing; the app always works without an OS media session.
#[derive(Debug, Default)]
pub struct NullMediaControls;

impl MediaControls for NullMediaControls {
    fn push(&self, _update: MediaUpdate) {
        tracing::trace!("media update (no backend)");
    }

    fn describe(&self) -> String {
        "none".to_string()
    }
}

/// Shared handle used by the player.
pub type MediaSink = Arc<dyn MediaControls>;

/// Opens a url in the system browser/association.
pub fn open_url(url: &str) -> Result<(), PlatformError> {
    let allowed = ["https://", "http://", "ms-settings:"];
    if !allowed.iter().any(|start| url.starts_with(start)) {
        return Err(PlatformError::Unsupported);
    }
    let status = match PlatformInfo::current().os {
        // Asked directly, without a shell that would read the address, and
        // without waiting for the browser to come up.
        Os::Windows => {
            let asked = std::process::Command::new("rundll32.exe")
                .args(["url.dll,FileProtocolHandler", url])
                .spawn();
            return asked.map(|_| ()).map_err(PlatformError::Io);
        }
        Os::Linux => std::process::Command::new("xdg-open").arg(url).status(),
        Os::MacOs => std::process::Command::new("open").arg(url).status(),
        Os::Other => return Err(PlatformError::Unsupported),
    };
    match status {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(PlatformError::Exit(s.code().unwrap_or(-1))),
        Err(e) => Err(PlatformError::Io(e)),
    }
}

/// Reveals a path in the file manager.
pub fn reveal_path(path: &std::path::Path) -> Result<(), PlatformError> {
    let target = path.display().to_string();
    match PlatformInfo::current().os {
        Os::Windows => {
            let status = std::process::Command::new("explorer").arg(&target).status();
            status.map(|_| ()).map_err(PlatformError::Io)
        }
        Os::Linux => {
            let parent = path.parent().unwrap_or(path).display().to_string();
            let status = std::process::Command::new("xdg-open").arg(parent).status();
            status.map(|_| ()).map_err(PlatformError::Io)
        }
        Os::MacOs => {
            let status = std::process::Command::new("open")
                .args(["-R", &target])
                .status();
            status.map(|_| ()).map_err(PlatformError::Io)
        }
        Os::Other => Err(PlatformError::Unsupported),
    }
}

#[derive(Debug, Error)]
pub enum PlatformError {
    #[error("unsupported on this platform")]
    Unsupported,
    #[error("process exited with {0}")]
    Exit(i32),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

/// Formats a duration as `m:ss`.
pub fn format_duration(ms: Option<u64>) -> String {
    match ms {
        None => "--:--".to_string(),
        Some(ms) => {
            let total = ms / 1000;
            format!("{}:{:02}", total / 60, total % 60)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_reports_an_os() {
        let info = PlatformInfo::current();
        assert!(matches!(
            info.os,
            Os::Windows | Os::Linux | Os::MacOs | Os::Other
        ));
        assert!(!info.label().is_empty());
    }

    #[test]
    fn duration_formatting_pads() {
        assert_eq!(format_duration(Some(65_000)), "1:05");
        assert_eq!(format_duration(Some(3_600_000)), "60:00");
        assert_eq!(format_duration(None), "--:--");
    }

    #[test]
    fn null_controls_describe_themselves() {
        let sink = NullMediaControls;
        sink.push(MediaUpdate::Stopped);
        assert_eq!(sink.describe(), "none");
    }
}
