//! Actions on one song of the account that Apple's own clients offer in the
//! context menu: "Suggest less like this" and the pin of a library song.

use reqwest::Method;

use crate::{AppleClient, Result};

/// The rating of a favourite song.
pub const LOVE: i8 = 1;
/// The rating Apple stores for "Suggest less like this".
pub const DISLIKE: i8 = -1;

impl AppleClient {
    /// Rates a song: `PUT /v1/me/ratings/{songs|library-songs}/{id}` with
    /// `value` 1 (love) or -1 (dislike). Apple's clients send the dislike when
    /// the user picks "Suggest less like this", and the recommendations of
    /// every device of the account follow it.
    pub async fn rate_song(&self, id: &str, value: i8) -> Result<()> {
        let kind = if id.starts_with("i.") {
            "library-songs"
        } else {
            "songs"
        };
        let _: serde_json::Value = self
            .request(
                Method::PUT,
                &format!("/v1/me/ratings/{kind}/{id}"),
                &[],
                true,
                Some(serde_json::json!({
                    "type": "rating",
                    "attributes": { "value": value }
                })),
            )
            .await?;
        Ok(())
    }

    /// Takes a song back out of the pins of the account, by its library id.
    pub async fn unpin_song(&self, id: &str) -> Result<()> {
        self.unpin_playlist(id).await
    }

    /// Pins a library song (`i.…`) on the account, with the same resource the
    /// web player uses for the playlists: `POST /v1/me/library/pins/{id}`.
    pub async fn pin_song(&self, id: &str) -> Result<()> {
        self.pin_playlist(id).await
    }
}
