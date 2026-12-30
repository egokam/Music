//! Pinning the account's library playlists to the top of the sidebar.
//!
//! This is what the web player does with its `addLibraryPinAction`,
//! `deleteLibraryPinAction` and `getLibraryPinsAction` intents: the pins live
//! on Apple's servers (`/v1/me/library/pins`), so they follow the account to
//! every other client. Adding a pin is answered `202 Accepted` and applied
//! asynchronously; reading the pins back confirms it.

use reqwest::Method;

use crate::{AppleClient, Result};

impl AppleClient {
    /// The account's pinned library playlists, in pin order, as returned by
    /// `GET /v1/me/library/pins` with `meta=libraryPin`. Each entry is the
    /// playlist id and, when present, the pin's `positionUUID` used to move
    /// it after another pin.
    pub async fn library_pins(&self) -> Result<Vec<(String, Option<String>)>> {
        let response: serde_json::Value = self
            .request(
                Method::GET,
                "/v1/me/library/pins",
                &[
                    ("meta", "libraryPin".to_string()),
                    ("limit", "25".to_string()),
                ],
                true,
                None,
            )
            .await?;
        let mut pins = Vec::new();
        if let Some(data) = response.get("data").and_then(|d| d.as_array()) {
            for item in data {
                if let Some(id) = item.get("id").and_then(|i| i.as_str()) {
                    let position = item
                        .get("meta")
                        .and_then(|m| m.get("libraryPin"))
                        .and_then(|lp| lp.get("positionUUID"))
                        .and_then(|p| p.as_str())
                        .map(str::to_string);
                    pins.push((id.to_string(), position));
                }
            }
        }
        Ok(pins)
    }

    /// Pins a library playlist to the top of the account's sidebar:
    /// `POST /v1/me/library/pins/{id}` with an empty body. Apple answers
    /// `202 Accepted` and applies the change asynchronously.
    pub async fn pin_playlist(&self, playlist: &str) -> Result<()> {
        let _: serde_json::Value = self
            .request(
                Method::POST,
                &format!("/v1/me/library/pins/{playlist}"),
                &[],
                true,
                Some(serde_json::json!({})),
            )
            .await?;
        Ok(())
    }

    /// Removes a playlist from the account's pins:
    /// `DELETE /v1/me/library/pins/{id}`.
    pub async fn unpin_playlist(&self, playlist: &str) -> Result<()> {
        let _: serde_json::Value = self
            .request(
                Method::DELETE,
                &format!("/v1/me/library/pins/{playlist}"),
                &[],
                true,
                None,
            )
            .await?;
        Ok(())
    }

    /// Moves a pinned playlist in the pin order, like the web player's
    /// `moveLibraryPinAction`: `POST /v1/me/library/pins/{id}?after=...`.
    /// `after` is `"top"` to move it to the top, or the `positionUUID` of
    /// another pin to place it right after that one.
    pub async fn move_pin(&self, playlist: &str, after: &str) -> Result<()> {
        let _: serde_json::Value = self
            .request(
                Method::POST,
                &format!("/v1/me/library/pins/{playlist}"),
                &[("after", after.to_string())],
                true,
                Some(serde_json::json!({})),
            )
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use crate::{auth::Credentials, AppleClient, ClientConfig};

    async fn server(
        replies: Vec<(&'static str, String)>,
    ) -> (AppleClient, tokio::task::JoinHandle<Vec<String>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("test server");
        let address = listener.local_addr().expect("server address");
        let handle = tokio::spawn(async move {
            let mut requests = Vec::new();
            for (status, body) in replies {
                let (mut socket, _) = listener.accept().await.expect("connection");
                let mut buffer = [0u8; 4096];
                let read = socket.read(&mut buffer).await.expect("request");
                requests.push(String::from_utf8_lossy(&buffer[..read]).into_owned());
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket
                    .write_all(response.as_bytes())
                    .await
                    .expect("response");
            }
            requests
        });
        let client = AppleClient::new(ClientConfig {
            host: format!("http://{address}"),
            timeout: Duration::from_secs(2),
            ..ClientConfig::default()
        })
        .expect("client");
        client.set_credentials(Credentials::new("developer"));
        client.set_user_token("user");
        (client, handle)
    }

    #[tokio::test]
    async fn pinning_posts_to_the_pins_resource() {
        let (client, handle) = server(vec![("202 Accepted", String::new())]).await;
        client.pin_playlist("p.1").await.expect("pin");
        let requests = handle.await.expect("server task");
        assert!(requests[0].starts_with("POST /v1/me/library/pins/p.1 "));
    }

    #[tokio::test]
    async fn unpinning_deletes_the_pins_resource() {
        let (client, handle) = server(vec![("204 No Content", String::new())]).await;
        client.unpin_playlist("p.1").await.expect("unpin");
        let requests = handle.await.expect("server task");
        assert!(requests[0].starts_with("DELETE /v1/me/library/pins/p.1 "));
    }

    #[tokio::test]
    async fn reading_pins_returns_the_playlist_ids_in_order() {
        let pins = serde_json::json!({"data": [
            {"id": "p.b", "type": "library-playlists", "meta": {"libraryPin": {"positionUUID": "UUID-B"}}},
            {"id": "p.a", "type": "library-playlists"}
        ]})
        .to_string();
        let (client, handle) = server(vec![("200 OK", pins)]).await;
        let pins = client.library_pins().await.expect("pins");
        assert_eq!(
            pins,
            [
                ("p.b".to_string(), Some("UUID-B".to_string())),
                ("p.a".to_string(), None)
            ]
        );
        let requests = handle.await.expect("server task");
        assert!(requests[0].starts_with("GET /v1/me/library/pins?"));
        assert!(requests[0].contains("meta=libraryPin"));
    }

    #[tokio::test]
    async fn moving_a_pin_posts_with_the_after_parameter() {
        let (client, handle) = server(vec![("202 Accepted", String::new())]).await;
        client.move_pin("p.1", "top").await.expect("move");
        let requests = handle.await.expect("server task");
        assert!(requests[0].starts_with("POST /v1/me/library/pins/p.1?"));
        assert!(requests[0].contains("after=top"));
    }
}
