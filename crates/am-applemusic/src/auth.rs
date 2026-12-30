//! Credentials: the developer token and the Music-User-Token.
//!
//! The developer token is not issued to us by Apple: the public web bundle carries a
//! privileged one. So the flow is the same one every third-party client uses:
//!
//! 1. GET `https://music.apple.com` and locate the current `assets/index~*.js`.
//! 2. Scan that bundle for a JWT (`eyJ…`) and use it as a Bearer token.
//! 3. Keep the cookie `media-user-token` for account-scoped calls.
//!
//! Both are cached with their expiry so a restart does not hit the network.

use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::error::{AppleError, Result};

/// Host that serves the web bundle.
pub const WEB_ORIGIN: &str = "https://music.apple.com";

/// Refresh this long before the JWT `exp` claim.
pub const DEFAULT_REFRESH_SKEW: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Credentials {
    /// `Bearer` value for every API call.
    pub developer_token: String,
    /// Account cookie, needed for library and favourites.
    pub user_token: Option<String>,
    /// Storefront taken from the account, when known.
    pub storefront: Option<String>,
    /// Expiry of the developer token.
    pub expires_at: Option<SystemTime>,
}

impl Credentials {
    pub fn new(developer_token: impl Into<String>) -> Self {
        Self {
            developer_token: developer_token.into(),
            user_token: None,
            storefront: None,
            expires_at: None,
        }
    }

    /// Whether the developer token should be refreshed.
    pub fn needs_refresh(&self, skew: Duration) -> bool {
        match self.expires_at {
            None => false,
            Some(at) => SystemTime::now() + skew >= at,
        }
    }

    /// Whether account-scoped calls can be made.
    pub fn can_use_account(&self) -> bool {
        self.user_token.as_deref().is_some_and(|t| !t.is_empty())
    }
}

/// Finds the current web bundle path in the storefront html.
pub fn find_bundle_path(html: &str) -> Option<String> {
    let re = regex::Regex::new(r#"/assets/index~[^"'\s]+\.js"#).expect("static regex");
    re.find(html).map(|m| m.as_str().to_string())
}

/// Extracts the first JWT in a JavaScript bundle.
pub fn find_jwt(js: &str) -> Option<String> {
    let re = regex::Regex::new(r"eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+")
        .expect("static regex");
    re.find(js).map(|m| m.as_str().to_string())
}

/// Reads the `exp` claim of a JWT without verifying the signature.
///
/// Verification is pointless here: the token is used against Apple exactly as issued,
/// and Apple rejects it if it is wrong. We only need `exp` to schedule a refresh.
pub fn jwt_expiry(token: &str) -> Option<SystemTime> {
    let payload = token.split('.').nth(1)?;
    let decoded =
        base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, payload).ok()?;
    let json: serde_json::Value = serde_json::from_slice(&decoded).ok()?;
    let exp = json.get("exp")?.as_u64()?;
    Some(SystemTime::UNIX_EPOCH + Duration::from_secs(exp))
}

/// Builds the full url of a bundle path.
pub fn bundle_url(path: &str) -> Result<String> {
    let joined = url::Url::parse(WEB_ORIGIN)?.join(path)?;
    Ok(joined.to_string())
}

/// Parses the `media-user-token` value out of a raw `Cookie:` header.
pub fn user_token_from_cookie(cookie: &str) -> Option<String> {
    for part in cookie.split(';') {
        let part = part.trim();
        if let Some(rest) = part.strip_prefix("media-user-token=") {
            let value = rest.trim_matches('"').trim();
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

/// Parses a Netscape `cookies.txt` export, keeping only `media-user-token`.
pub fn user_token_from_netscape(text: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        let mut fields = line.split('\t');
        let _domain = fields.next()?;
        let _flag = fields.next()?;
        let _path = fields.next()?;
        let _secure = fields.next()?;
        let _expiry = fields.next()?;
        let name = fields.next()?;
        let value = fields.next()?;
        if name == "media-user-token" && !value.is_empty() {
            return Some(value.to_string());
        }
    }
    None
}

/// Storefront of a storefront-scoped url path (`/it/album/...`).
pub fn storefront_from_path(path: &str) -> Option<String> {
    let seg = path.trim_start_matches('/').split('/').next()?;
    (seg.len() == 2 && seg.chars().all(|c| c.is_ascii_alphabetic()))
        .then(|| seg.to_ascii_lowercase())
}

/// Validates a developer token's shape before use.
pub fn validate_token(token: &str) -> Result<()> {
    if token.split('.').count() != 3 {
        return Err(AppleError::BadToken);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_path_is_found() {
        let html = r#"<script src="/assets/index~ab12cd34.js"></script>"#;
        assert_eq!(
            find_bundle_path(html),
            Some("/assets/index~ab12cd34.js".into())
        );
    }

    #[test]
    fn bundle_path_missing_is_none() {
        assert_eq!(find_bundle_path("<html></html>"), None);
    }

    #[test]
    fn jwt_is_extracted_from_bundle() {
        let js = r#"const t="eyJhbGciOiJFUzI1NiJ9.eyJpc3MiOiJBTVBXZWJQbGF5In0.sig-part_1";"#;
        let found = find_jwt(js).expect("jwt");
        assert!(found.starts_with("eyJhbGciOiJFUzI1NiJ9."));
    }

    #[test]
    fn jwt_expiry_is_read() {
        // {"exp": 2000000000}
        let token = "eyJhbGciOiJub25lIn0.eyJleHAiOjIwMDAwMDAwMDB9.";
        let exp = jwt_expiry(token).expect("exp");
        assert_eq!(
            exp,
            SystemTime::UNIX_EPOCH + Duration::from_secs(2_000_000_000)
        );
    }

    #[test]
    fn user_token_parsed_from_cookie() {
        let header = "foo=1; media-user-token=abc.def.ghi; bar=2";
        assert_eq!(user_token_from_cookie(header), Some("abc.def.ghi".into()));
        assert_eq!(user_token_from_cookie("foo=1"), None);
    }

    #[test]
    fn user_token_parsed_from_netscape() {
        let text = "# Netscape HTTP Cookie File\n.music.apple.com\tTRUE\t/\tTRUE\t0\tmedia-user-token\tabc\n";
        assert_eq!(user_token_from_netscape(text), Some("abc".into()));
    }

    #[test]
    fn storefront_from_path_validates() {
        assert_eq!(
            storefront_from_path("/it/browse/featured"),
            Some("it".into())
        );
        assert_eq!(storefront_from_path("/italy/x"), None);
    }

    #[test]
    fn refresh_policy() {
        let mut c = Credentials::new("t");
        assert!(!c.needs_refresh(DEFAULT_REFRESH_SKEW));
        c.expires_at = Some(SystemTime::now() + Duration::from_secs(10));
        assert!(c.needs_refresh(DEFAULT_REFRESH_SKEW));
    }
}
