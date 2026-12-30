//! The versioned iTunes bag: a map from keys to the URLs of Apple's services.
//!
//! The desktop client reads `https://init.itunes.apple.com/bag.xml?ix=6`. Its structure
//! is `root["urlBag"][<key>] → URL`. The keys that matter to upload the library are:
//!
//! - `library-update-request`
//! - `library-update-check`
//! - `library-update-accepting-requests`
//! - `genius-opt-out`
//! - `library-auth-service-token-url`

use crate::error::CloudSyncError;
use plist::Value;
use std::io::Cursor;

/// URL of the versioned bag used by the Windows desktop client.
pub const VERSIONED_BAG_URL: &str = "https://init.itunes.apple.com/bag.xml?ix=6";

/// Bag of the library services, downloaded and parsed.
#[derive(Debug, Clone)]
pub struct LibraryBag {
    root: Value,
}

impl LibraryBag {
    /// Downloads the versioned bag with the given client.
    pub async fn fetch(http: &reqwest::Client) -> Result<Self, CloudSyncError> {
        let response = http
            .get(VERSIONED_BAG_URL)
            .send()
            .await
            .map_err(|e| CloudSyncError::transport(&e))?;
        let status = response.status();
        let bytes = response
            .bytes()
            .await
            .map_err(|e| CloudSyncError::transport(&e))?;
        if !status.is_success() {
            return Err(CloudSyncError::Unexpected {
                status: status.as_u16(),
                body: String::from_utf8_lossy(&bytes).chars().take(200).collect(),
            });
        }
        Self::from_plist_bytes(&bytes)
    }

    /// Parses a bag from the bytes of a plist (XML or binary).
    pub fn from_plist_bytes(bytes: &[u8]) -> Result<Self, CloudSyncError> {
        let root = Value::from_reader(Cursor::new(bytes)).map_err(|e| {
            CloudSyncError::Bag(format!("the plist of the bag can't be parsed: {e}"))
        })?;
        if root.as_dictionary().is_none() {
            return Err(CloudSyncError::Bag(
                "the root of the bag is not a dictionary".into(),
            ));
        }
        Ok(Self { root })
    }

    /// Looks up a URL in the bag. The live `ix=6` bag has its keys at the root, older
    /// ones under `urlBag`: try the root first, then the nested one.
    pub fn url(&self, key: &str) -> Option<&str> {
        let root = self.root.as_dictionary()?;
        if let Some(value) = root.get(key).and_then(Value::as_string) {
            return Some(value);
        }
        root.get("urlBag")?.as_dictionary()?.get(key)?.as_string()
    }

    /// `requestLibraryUpdate` endpoint, which opens an upload session.
    pub fn library_update_request(&self) -> Option<&str> {
        self.url("library-update-request")
    }

    /// Endpoint `checkUpdateProcessingStatus` (state of the cloud processing).
    pub fn library_update_check(&self) -> Option<&str> {
        self.url("library-update-check")
    }

    /// Endpoint `libraryUpdateAcceptingRequests`.
    pub fn library_update_accepting_requests(&self) -> Option<&str> {
        self.url("library-update-accepting-requests")
    }

    /// Genius opt-out endpoint, which removes the cloud session.
    pub fn genius_opt_out(&self) -> Option<&str> {
        self.url("genius-opt-out")
    }

    /// URL of the library authentication token service
    /// (`https://radio.itunes.apple.com/libraryauth/token`).
    pub fn library_auth_token(&self) -> Option<&str> {
        self.url("library-auth-service-token-url")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>urlBag</key>
    <dict>
        <key>library-update-request</key>
        <string>https://genius-3.itunes.apple.com/WebObjects/UCGovernor.woa/wa/requestLibraryUpdate</string>
        <key>library-update-check</key>
        <string>https://genius-3.itunes.apple.com/WebObjects/UCGovernor.woa/wa/checkUpdateProcessingStatus</string>
        <key>library-auth-service-token-url</key>
        <string>https://radio.itunes.apple.com/libraryauth/token</string>
    </dict>
</dict>
</plist>"#;

    #[test]
    fn parses_urls_from_fixture() {
        let bag = LibraryBag::from_plist_bytes(FIXTURE.as_bytes()).unwrap();
        assert_eq!(
            bag.library_update_request().unwrap(),
            "https://genius-3.itunes.apple.com/WebObjects/UCGovernor.woa/wa/requestLibraryUpdate"
        );
        assert!(bag
            .library_update_check()
            .unwrap()
            .contains("checkUpdateProcessingStatus"));
        assert!(bag.library_auth_token().unwrap().contains("libraryauth"));
        // A missing key gives None, without panicking.
        assert!(bag.genius_opt_out().is_none());
    }

    #[test]
    fn rejects_non_dictionary_root() {
        let err = LibraryBag::from_plist_bytes(b"<plist><string>no</string></plist>");
        assert!(err.is_err());
    }
}
