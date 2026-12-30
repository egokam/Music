//! Who the account belongs to, as the web player shows it.

use am_core::Artwork;
use reqwest::Method;
use serde_json::Value;

use crate::client::AppleClient;
use crate::error::Result;

/// The signed-in account. What Apple does not say is left out.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AccountProfile {
    pub picture: Option<Artwork>,
    pub name: Option<String>,
    /// The name friends find it by, without the `@`.
    pub handle: Option<String>,
    pub subscribed: Option<bool>,
    /// Two-letter code of the country of the store.
    pub storefront: Option<String>,
}

impl AppleClient {
    pub async fn profile(&self) -> Result<AccountProfile> {
        let query = [("meta", "subscription".to_string())];
        let account: Value = self
            .request(Method::GET, "/v1/me/account", &query, true, None)
            .await?;
        // The profile shared with friends has the name, and a picture of its
        // own. Apple refuses it for an account that never made one.
        let social = self
            .request::<Value>(Method::GET, "/v1/me/social/profile", &[], true, None)
            .await
            .unwrap_or_else(|error| {
                tracing::debug!(%error, "no social profile");
                Value::Null
            });
        Ok(profile(&account, &social))
    }
}

fn profile(account: &Value, social: &Value) -> AccountProfile {
    let text = |key: &str| {
        let text = social.pointer("/data/0/attributes")?.get(key)?.as_str()?;
        (!text.trim().is_empty()).then(|| text.trim().to_string())
    };
    let subscription = account.pointer("/meta/subscription");
    AccountProfile {
        picture: picture(account, "avatarArtwork").or_else(|| picture(social, "artwork")),
        name: text("name"),
        handle: text("handle"),
        subscribed: subscription.and_then(|s| s.get("active")?.as_bool()),
        storefront: subscription.and_then(|s| Some(s.get("storefront")?.as_str()?.to_string())),
    }
}

fn picture(body: &Value, key: &str) -> Option<Artwork> {
    let artwork = body.pointer("/data/0/attributes")?.get(key)?;
    let side = |key: &str| artwork.get(key)?.as_u64()?.try_into().ok();
    Some(Artwork {
        // `{c}` is the crop and `{f}` the format, which covers do not have.
        url_template: artwork
            .get("url")?
            .as_str()
            .filter(|url| url.starts_with("https://"))?
            .replace("{c}", "cc")
            .replace("{f}", "jpg"),
        width: side("width"),
        height: side("height"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_picture_of_the_account() {
        let account = serde_json::json!({"data": [{"id": "me", "attributes": {
            "avatarArtwork": {"url": "https://host/a/{w}x{h}{c}.{f}", "width": 640, "height": 640}
        }}]});
        let picture = picture(&account, "avatarArtwork").expect("picture");
        assert_eq!(picture.sized(80), "https://host/a/80x80cc.jpg");
        assert_eq!(picture.width, Some(640));
    }

    #[test]
    fn the_name_comes_from_the_social_profile() {
        let account = serde_json::json!({"data": [{"attributes": {}}],
            "meta": {"subscription": {"active": true, "storefront": "it"}}});
        let social = serde_json::json!({"data": [{"attributes": {
            "name": "Ada", "handle": " ", "artwork": {"url": "https://host/{w}x{h}.{f}"}
        }}]});
        let found = profile(&account, &social);
        assert_eq!(found.name.as_deref(), Some("Ada"));
        assert_eq!(found.handle, None);
        assert_eq!(found.subscribed, Some(true));
        assert_eq!(found.storefront.as_deref(), Some("it"));
        assert!(found.picture.is_some());
        assert_eq!(profile(&account, &Value::Null).name, None);
    }

    #[test]
    fn an_account_without_a_picture_has_none() {
        for body in [
            serde_json::json!({"data": []}),
            serde_json::json!({"data": [{"attributes": {}}]}),
            serde_json::json!({"data": [{"attributes": {"avatarArtwork": {"url": ""}}}]}),
        ] {
            assert_eq!(picture(&body, "avatarArtwork"), None);
        }
    }
}
