//! Changing the tracks of the account's own playlists.

use reqwest::Method;

use crate::{AppleClient, AppleError, Result};

impl AppleClient {
    /// Creates one of the account's own playlists on Apple's servers, like the
    /// web player does: `POST /v1/me/library/playlists`. The web host expects
    /// a flat body with `attributes` only — the public API's `data`/`type`
    /// wrapper is rejected here with 40007. Returns the id Apple assigned.
    pub async fn create_playlist(&self, name: &str, description: Option<&str>) -> Result<String> {
        let mut attributes = serde_json::json!({ "name": name });
        if let Some(description) = description {
            attributes["description"] = description.into();
        }
        let response: serde_json::Value = self
            .request(
                Method::POST,
                "/v1/me/library/playlists",
                &[],
                true,
                Some(serde_json::json!({ "attributes": attributes })),
            )
            .await?;
        response
            .get("data")
            .and_then(|data| data.get(0))
            .and_then(|playlist| playlist.get("id"))
            .and_then(|id| id.as_str())
            .map(str::to_string)
            .ok_or_else(|| AppleError::Manifest("playlist created without id".to_string()))
    }

    /// Links a library playlist to its catalog counterpart:
    /// `POST /v1/me/library/playlists/{id}/catalog`, like the web player does
    /// after creating a playlist. Without this call the playlist has no
    /// catalog relationship (`hasCatalog` false, empty `catalog.data`), and
    /// the official clients hide its pin on other devices.
    pub async fn link_catalog(&self, playlist: &str) -> Result<()> {
        let _: serde_json::Value = self
            .request(
                Method::POST,
                &format!("/v1/me/library/playlists/{playlist}/catalog"),
                &[],
                true,
                Some(serde_json::json!({})),
            )
            .await?;
        Ok(())
    }

    /// Appends a song to one of the account's playlists. `id` is a catalog id,
    /// or a library one (`i.`) for a song that is not in the catalog.
    pub async fn add_playlist_track(&self, playlist: &str, id: &str) -> Result<()> {
        let kind = if id.starts_with("i.") {
            "library-songs"
        } else {
            "songs"
        };
        self.add_playlist_track_kind(playlist, id, kind).await
    }

    /// Appends a song with an explicit resource kind. This matters when a
    /// library song also has a catalog id: the id alone cannot describe the
    /// resource that the playlist endpoint expects.
    pub async fn add_playlist_track_kind(
        &self,
        playlist: &str,
        id: &str,
        kind: &str,
    ) -> Result<()> {
        let _: serde_json::Value = self
            .request(
                Method::POST,
                &format!("/v1/me/library/playlists/{playlist}/tracks"),
                &[],
                true,
                Some(serde_json::json!({ "data": [{ "id": id, "type": kind }] })),
            )
            .await?;
        Ok(())
    }

    /// Appends many songs at once, in their order.
    pub async fn add_playlist_tracks(&self, playlist: &str, ids: &[String]) -> Result<()> {
        let data: Vec<serde_json::Value> = ids
            .iter()
            .map(|id| {
                let kind = if id.starts_with("i.") {
                    "library-songs"
                } else {
                    "songs"
                };
                serde_json::json!({ "id": id, "type": kind })
            })
            .collect();
        let _: serde_json::Value = self
            .request(
                Method::POST,
                &format!("/v1/me/library/playlists/{playlist}/tracks"),
                &[],
                true,
                Some(serde_json::json!({ "data": data })),
            )
            .await?;
        Ok(())
    }

    /// Replaces the complete track list of an account playlist, preserving the
    /// supplied order and resource kinds. Apple's web player uses the same PUT
    /// for prepend and reorder operations.
    pub async fn replace_playlist_tracks(
        &self,
        playlist: &str,
        tracks: &[(String, String)],
    ) -> Result<()> {
        let data: Vec<serde_json::Value> = tracks
            .iter()
            .map(|(id, kind)| serde_json::json!({ "id": id, "type": kind }))
            .collect();
        let _: serde_json::Value = self
            .request(
                Method::PUT,
                &format!("/v1/me/library/playlists/{playlist}/tracks"),
                &[],
                true,
                Some(serde_json::json!({ "data": data })),
            )
            .await?;
        Ok(())
    }

    /// Adds a song at the beginning of an account playlist. Apple has no
    /// dedicated prepend call, so the existing order is read, the song is
    /// appended, and the complete order is put back with the new song first.
    pub async fn prepend_playlist_track(&self, playlist: &str, id: &str) -> Result<()> {
        let resource = self.library_playlist(playlist).await?;
        let count = resource.track_list().data.len();
        self.add_playlist_track(playlist, id).await?;
        if count == 0 {
            return Ok(());
        }
        self.reorder_playlist(playlist, count, 0).await
    }

    /// Takes every copy of a song out of one of the account's playlists, as the
    /// web player does: Apple's public API has no call for this. `id` is the one
    /// the interface shows, catalog or library.
    pub async fn remove_playlist_track(&self, playlist: &str, id: &str) -> Result<()> {
        let resource = self.library_playlist(playlist).await?;
        let entry = resource
            .track_list()
            .data
            .iter()
            .find(|song| song.id == id || song.playback_id() == id)
            .ok_or_else(|| AppleError::NoRendition(id.to_string()))?;
        let _: serde_json::Value = self
            .request(
                Method::DELETE,
                &format!("/v1/me/library/playlists/{playlist}/tracks"),
                &[
                    ("ids[library-songs]", entry.id.clone()),
                    ("mode", "all".to_string()),
                ],
                true,
                None,
            )
            .await?;
        Ok(())
    }

    /// Moves the song at `from` to the place `to` of one of the account's own
    /// playlists, saving the order on Apple's servers. This is what the web
    /// player itself does, as the public API has no call that moves a single
    /// one: the whole order is read from the playlist, the carried song is
    /// taken out and put back at its new place, and every track is sent back
    /// in order with a `PUT`.
    pub async fn reorder_playlist(&self, playlist: &str, from: usize, to: usize) -> Result<()> {
        let resource = self.library_playlist(playlist).await?;
        let mut order: Vec<(String, String)> = resource
            .track_list()
            .data
            .iter()
            .map(|song| {
                (
                    song.id.clone(),
                    song.kind
                        .clone()
                        .unwrap_or_else(|| "library-songs".to_string()),
                )
            })
            .collect();
        let count = order.len();
        if from >= count || to >= count {
            return Err(AppleError::BadMove { from, to, count });
        }
        let moved = order.remove(from);
        order.insert(to, moved);
        self.replace_playlist_tracks(playlist, &order).await
    }
    /// Deletes one of the account's own playlists on Apple's servers, like the
    /// web player does: `DELETE /v1/me/library/playlists/{id}`. The playlist
    /// disappears from the cloud library as well, not only locally.
    pub async fn delete_playlist(&self, playlist: &str) -> Result<()> {
        let _: serde_json::Value = self
            .request(
                Method::DELETE,
                &format!("/v1/me/library/playlists/{playlist}"),
                &[],
                true,
                None,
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

    /// Answers one connection per reply and returns the requests received.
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
    async fn adding_accepts_apples_empty_answer() {
        let (client, handle) = server(vec![("204 No Content", String::new())]).await;
        client.add_playlist_track("p.1", "101").await.expect("add");
        let requests = handle.await.expect("server task");
        assert!(requests[0].starts_with("POST /v1/me/library/playlists/p.1/tracks "));
    }

    #[tokio::test]
    async fn removing_finds_the_library_song_behind_a_catalog_id() {
        let playlist = serde_json::json!({"data": [{
            "id": "p.1",
            "relationships": {"tracks": {"data": [{
                "id": "i.one",
                "type": "library-songs",
                "attributes": {"playParams": {"catalogId": "101", "isLibrary": true}}
            }]}}
        }]})
        .to_string();
        let (client, handle) = server(vec![
            ("200 OK", playlist),
            ("204 No Content", String::new()),
        ])
        .await;
        client
            .remove_playlist_track("p.1", "101")
            .await
            .expect("remove");
        let requests = handle.await.expect("server task");
        assert!(requests[1].starts_with(
            "DELETE /v1/me/library/playlists/p.1/tracks?ids%5Blibrary-songs%5D=i.one&mode=all "
        ));
    }

    #[tokio::test]
    async fn reordering_puts_the_whole_order_back() {
        let playlist = serde_json::json!({"data": [{
            "id": "p.1",
            "relationships": {"tracks": {"data": [
                {"id": "i.a", "type": "library-songs", "attributes": {}},
                {"id": "i.b", "type": "library-songs", "attributes": {}},
                {"id": "i.c", "type": "library-songs", "attributes": {}}
            ]}}
        }]})
        .to_string();
        let (client, handle) = server(vec![
            ("200 OK", playlist),
            ("200 OK", "{\"data\":[]}".to_string()),
        ])
        .await;
        // The third song goes to the first place.
        client.reorder_playlist("p.1", 2, 0).await.expect("reorder");
        let requests = handle.await.expect("server task");
        assert!(requests[1].starts_with("PUT /v1/me/library/playlists/p.1/tracks "));
        let body = requests[1].rsplit("\r\n\r\n").next().expect("body");
        let sent: serde_json::Value = serde_json::from_str(body).expect("json body");
        let ids: Vec<&str> = sent["data"]
            .as_array()
            .expect("data")
            .iter()
            .map(|song| song["id"].as_str().expect("id"))
            .collect();
        assert_eq!(ids, ["i.c", "i.a", "i.b"]);
        assert_eq!(sent["data"][0]["type"], "library-songs");
    }

    #[tokio::test]
    async fn prepending_puts_the_new_song_first() {
        let before = serde_json::json!({"data": [{
            "id": "p.1",
            "relationships": {"tracks": {"data": [
                {"id": "i.a", "type": "library-songs", "attributes": {}},
                {"id": "i.b", "type": "library-songs", "attributes": {}}
            ]}}
        }]})
        .to_string();
        let after = serde_json::json!({"data": [{
            "id": "p.1",
            "relationships": {"tracks": {"data": [
                {"id": "i.a", "type": "library-songs", "attributes": {}},
                {"id": "i.b", "type": "library-songs", "attributes": {}},
                {"id": "i.new", "type": "library-songs", "attributes": {}}
            ]}}
        }]})
        .to_string();
        let (client, handle) = server(vec![
            ("200 OK", before),
            ("204 No Content", String::new()),
            ("200 OK", after),
            ("200 OK", "{\"data\":[]}".to_string()),
        ])
        .await;
        client
            .prepend_playlist_track("p.1", "i.new")
            .await
            .expect("prepend");
        let requests = handle.await.expect("server task");
        assert!(requests[1].starts_with("POST /v1/me/library/playlists/p.1/tracks "));
        assert!(requests[3].starts_with("PUT /v1/me/library/playlists/p.1/tracks "));
        let body = requests[3].rsplit("\r\n\r\n").next().expect("body");
        let sent: serde_json::Value = serde_json::from_str(body).expect("json body");
        let ids: Vec<&str> = sent["data"]
            .as_array()
            .expect("data")
            .iter()
            .map(|song| song["id"].as_str().expect("id"))
            .collect();
        assert_eq!(ids, ["i.new", "i.a", "i.b"]);
    }

    #[tokio::test]
    async fn deleting_playlist_sends_delete_to_the_playlist_resource() {
        let (client, handle) = server(vec![("204 No Content", String::new())]).await;
        client.delete_playlist("p.1").await.expect("delete");
        let requests = handle.await.expect("server task");
        assert!(requests[0].starts_with("DELETE /v1/me/library/playlists/p.1 "));
    }

    #[tokio::test]
    async fn linking_catalog_posts_to_the_playlist_catalog_resource() {
        let created =
            serde_json::json!({"data": [{"id": "pl.u-1", "type": "playlists"}]}).to_string();
        let (client, handle) = server(vec![("200 OK", created)]).await;
        client.link_catalog("p.1").await.expect("link catalog");
        let requests = handle.await.expect("server task");
        assert!(requests[0].starts_with("POST /v1/me/library/playlists/p.1/catalog "));
    }

    #[tokio::test]
    async fn creating_playlist_posts_to_the_library_playlists() {
        let created =
            serde_json::json!({"data": [{"id": "p.new", "type": "library-playlists"}]}).to_string();
        let (client, handle) = server(vec![("200 OK", created)]).await;
        let id = client
            .create_playlist("My Playlist", None)
            .await
            .expect("create");
        assert_eq!(id, "p.new");
        let requests = handle.await.expect("server task");
        assert!(requests[0].starts_with("POST /v1/me/library/playlists "));
        let body = requests[0].rsplit("\r\n\r\n").next().expect("body");
        let sent: serde_json::Value = serde_json::from_str(body).expect("json body");
        // The web host wants a flat body: no `data` wrapper, no `type`.
        assert_eq!(sent["attributes"]["name"], "My Playlist");
        assert!(sent.get("data").is_none());
    }

    #[tokio::test]
    async fn reordering_rejects_a_place_outside_the_playlist() {
        let playlist = serde_json::json!({"data": [{
            "id": "p.1",
            "relationships": {"tracks": {"data": [
                {"id": "i.a", "type": "library-songs", "attributes": {}}
            ]}}
        }]})
        .to_string();
        let (client, handle) = server(vec![("200 OK", playlist)]).await;
        let error = client
            .reorder_playlist("p.1", 0, 7)
            .await
            .expect_err("out of range");
        assert!(error.to_string().contains("from 0 to 7"));
        // Nothing was sent to Apple.
        assert_eq!(handle.await.expect("server task").len(), 1);
    }
}
