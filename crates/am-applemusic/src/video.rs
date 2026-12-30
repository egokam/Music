//! The videos of songs and albums, and the pages of Apple's editors.

use reqwest::Method;
use serde_json::Value;

use crate::browse::card;
use crate::home::HomeItem;
use crate::link::Room;
use crate::search::{self, Item};
use crate::{AppleClient, Result};

impl AppleClient {
    async fn catalog_json(&self, path: &str, query: &[(&str, &str)]) -> Result<Value> {
        let path = format!("/v1/catalog/{}/{path}", self.config().storefront.0);
        let mut query: Vec<(&str, String)> =
            query.iter().map(|(k, v)| (*k, v.to_string())).collect();
        query.push(("l", self.language()));
        self.request(Method::GET, &path, &query, false, None).await
    }

    /// The videos Apple ties to a song. Often none, even when there is one.
    pub async fn song_videos(&self, id: &str) -> Result<Vec<HomeItem>> {
        let query = [("include", "music-videos")];
        let body = self.catalog_json(&format!("songs/{id}"), &query).await?;
        Ok(videos(&body["data"][0]["relationships"]["music-videos"]))
    }

    /// The videos of the songs of an album.
    pub async fn album_videos(&self, id: &str) -> Result<Vec<HomeItem>> {
        let query = [("views", "related-videos")];
        let body = self.catalog_json(&format!("albums/{id}"), &query).await?;
        Ok(videos(&body["data"][0]["views"]["related-videos"]))
    }

    pub async fn search_videos(&self, term: &str) -> Result<Vec<HomeItem>> {
        let query = [("term", term), ("types", "music-videos"), ("limit", "15")];
        let body = self.catalog_json("search", &query).await?;
        Ok(videos(&body["results"]["music-videos"]))
    }

    /// The name of a page of Apple's editors and everything on it.
    pub async fn room(&self, room: &Room) -> Result<(String, Vec<Item>)> {
        let body = match room {
            Room::Curator(id) => {
                let query = [("include", "playlists")];
                let path = format!("apple-curators/{id}");
                self.catalog_json(&path, &query).await?
            }
            Room::Collection(id) => {
                let path = format!("/v1/editorial/{}/rooms/{id}", self.config().storefront.0);
                let query = [
                    ("platform", "web".to_string()),
                    ("include", "contents".to_string()),
                    ("l", self.language()),
                ];
                self.request(Method::GET, &path, &query, false, None)
                    .await?
            }
            Room::Grouping(id) => self.grouping_by_id(id).await?,
        };
        let page = &body["data"][0];
        let name = ["title", "name"]
            .iter()
            .find_map(|key| page["attributes"][key].as_str());
        let mut found = Vec::new();
        collect(&page["relationships"], &mut found);
        Ok((name.unwrap_or("Apple Music").to_string(), found))
    }
}

fn videos(list: &Value) -> Vec<HomeItem> {
    let list = list["data"].as_array();
    list.into_iter().flatten().filter_map(card).collect()
}

/// What can be opened, wherever it is on the page, each thing once.
fn collect(value: &Value, found: &mut Vec<Item>) {
    match value {
        Value::Array(list) => list.iter().for_each(|value| collect(value, found)),
        Value::Object(fields) => {
            let item = search::item(value).filter(|item| !item.title.is_empty());
            match item {
                Some(item) => {
                    if !found.iter().any(|known| known.id == item.id) {
                        found.push(item);
                    }
                }
                None => fields.values().for_each(|value| collect(value, found)),
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_page_gives_each_thing_once() {
        let album = json!({"id": "1", "type": "albums", "attributes": {"name": "A"}});
        let page = json!({"tabs": {"data": [{"type": "editorial-elements", "id": "9",
            "relationships": {"contents": {"data": [album, album,
                {"id": "2", "type": "playlists", "attributes": {"name": "P"}}]}}}]}});
        let mut found = Vec::new();
        collect(&page, &mut found);
        let ids: Vec<&str> = found.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(ids, ["1", "2"]);
    }

    #[tokio::test]
    #[ignore = "needs a signed-in account and the network"]
    async fn reads_live_videos_and_rooms() {
        let session = std::env::var("AM_SESSION").expect("AM_SESSION");
        let session = crate::SessionStore::new(session).load().expect("session");
        let client = AppleClient::new(crate::ClientConfig {
            storefront: am_core::Storefront::new(session.storefront.clone().expect("storefront")),
            ..Default::default()
        })
        .expect("client");
        client.set_credentials(session.credentials());
        client.sign_in().await.expect("sign in");
        let (song, album, found) = tokio::join!(
            client.song_videos("1440887515"),
            client.album_videos("1440887343"),
            client.search_videos("Laugh Now Cry Later Drake")
        );
        for list in [song, album, found] {
            let list = list.expect("videos");
            println!("{:?}", list.iter().map(|v| &v.title).collect::<Vec<_>>());
            assert!(!list.is_empty());
            assert!(list.iter().all(|video| matches!(
                crate::link::AppleLink::parse(&video.id),
                Some(crate::link::AppleLink::Video(_))
            )));
        }
        for room in [
            Room::Collection("6456176471".into()),
            Room::Grouping("188749".into()),
            Room::Curator("1526866702".into()),
        ] {
            let (name, items) = client.room(&room).await.expect("room");
            println!("{room:?} {name} {}", items.len());
            assert!(!items.is_empty());
        }
    }
}
