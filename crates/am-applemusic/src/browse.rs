//! The web player's "Browse" page: the editorial grouping `music`.

use am_core::Artwork;
use reqwest::Method;
use serde_json::Value;

use crate::home::{item, list, text, HomeItem, HomeSection, ItemKind};
use crate::model::SongResource;
use crate::{AppleClient, Result};

/// A large card: a small label over the title, and a wide picture.
#[derive(Debug, Clone)]
pub struct Feature {
    pub label: String,
    pub item: HomeItem,
}

/// One block of the page, in Apple's order.
#[derive(Debug, Clone)]
pub enum BrowseBlock {
    /// The cards at the top.
    Features(Vec<Feature>),
    /// The very wide pictures half way down.
    Banners(Vec<Feature>),
    Shelf(HomeSection),
    /// A shelf of videos, drawn with wide cards.
    Videos(HomeSection),
    /// "Explore More": label and address of a page on Apple's site.
    Links(String, Vec<(String, String)>),
}

impl AppleClient {
    /// The page as the web player receives it. It needs no account.
    pub async fn browse_json(&self) -> Result<Value> {
        self.grouping_json("music").await
    }

    pub(crate) async fn grouping_json(&self, name: &str) -> Result<Value> {
        self.groupings("", ("name", name)).await
    }

    pub(crate) async fn grouping_by_id(&self, id: &str) -> Result<Value> {
        self.groupings(&format!("/{id}"), ("tabs", "subscriber"))
            .await
    }

    async fn groupings(&self, which: &str, (key, value): (&str, &str)) -> Result<Value> {
        let storefront = &self.config().storefront.0;
        let path = format!("/v1/editorial/{storefront}/groupings{which}");
        let query = [
            (key, value.to_string()),
            ("platform", "web".to_string()),
            (
                "extend",
                "editorialArtwork,editorialNotes,artistUrl".to_string(),
            ),
            ("include[albums]", "artists".to_string()),
            ("art[url]", "f".to_string()),
            ("l", self.language()),
        ];
        self.request(Method::GET, &path, &query, false, None).await
    }

    pub async fn browse(&self) -> Result<Vec<BrowseBlock>> {
        Ok(blocks(&self.browse_json().await?))
    }
}

fn blocks(body: &Value) -> Vec<BrowseBlock> {
    tab_blocks(body, None)
}

/// The blocks of the first `tabs` tabs, or of all of them.
pub(crate) fn tab_blocks(body: &Value, tabs: Option<usize>) -> Vec<BrowseBlock> {
    list(body, "/data/0/relationships/tabs/data")
        .iter()
        .take(tabs.unwrap_or(usize::MAX))
        .flat_map(|tab| list(tab, "/relationships/children/data"))
        .filter_map(block)
        .collect()
}

fn block(element: &Value) -> Option<BrowseBlock> {
    let name = text(element, "/attributes/name")
        .unwrap_or_default()
        .to_string();
    let children = list(element, "/relationships/children/data");
    let contents = list(element, "/relationships/contents/data");
    match text(element, "/attributes/editorialElementKind")? {
        "316" => {
            let cards: Vec<Feature> = children.iter().filter_map(hero).collect();
            (!cards.is_empty()).then_some(BrowseBlock::Features(cards))
        }
        "385" => {
            let cards: Vec<Feature> = children.iter().filter_map(banner).collect();
            (!cards.is_empty()).then_some(BrowseBlock::Banners(cards))
        }
        "391" => {
            let links: Vec<(String, String)> = list(element, "/attributes/links")
                .iter()
                .filter_map(|link| {
                    let url = text(link, "/url").filter(|url| apple_page(url))?;
                    Some((text(link, "/label")?.to_string(), url.to_string()))
                })
                .collect();
            (!links.is_empty()).then_some(BrowseBlock::Links(name, links))
        }
        _ => {
            let mut section = HomeSection {
                title: name,
                hero: text(element, "/attributes/displayStyle") == Some("expanded"),
                ..Default::default()
            };
            if contents.iter().all(|c| text(c, "/type") == Some("songs")) {
                section.tracks = contents
                    .iter()
                    .filter_map(|song| serde_json::from_value::<SongResource>(song.clone()).ok())
                    .map(|song| song.to_track())
                    .collect();
            } else {
                section.items = contents.iter().filter_map(card).collect();
            }
            if section.items.is_empty() && section.tracks.is_empty() {
                return None;
            }
            let videos = !contents.is_empty() && contents.iter().all(is_video);
            Some(if videos {
                BrowseBlock::Videos(section)
            } else {
                BrowseBlock::Shelf(section)
            })
        }
    }
}

fn apple_page(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|url| {
        url.scheme() == "https"
            && url
                .host_str()
                .is_some_and(|host| host.ends_with(".apple.com"))
    })
}

/// The picture at `template`, asked for at a fixed, non square size.
fn sized(template: &str, width: u32, height: u32) -> Artwork {
    Artwork {
        url_template: template
            .replace("{w}", &width.to_string())
            .replace("{h}", &height.to_string())
            .replace("{c}", "cc")
            .replace("{f}", "jpg"),
        width: None,
        height: None,
    }
}

fn is_video(resource: &Value) -> bool {
    matches!(
        text(resource, "/type"),
        Some("music-videos" | "uploaded-videos")
    )
}

/// Videos and editorial pages are known by the address of Apple's page.
pub(crate) fn card(resource: &Value) -> Option<HomeItem> {
    let video = is_video(resource);
    if !video {
        if let Some(item) = item(resource) {
            return Some(item);
        }
    }
    let url = text(resource, "/attributes/url")
        .or_else(|| text(resource, "/attributes/postUrl"))
        .filter(|url| apple_page(url))?;
    let height = if video { 360 } else { 640 };
    Some(HomeItem {
        kind: ItemKind::Link,
        id: url.to_string(),
        title: text(resource, "/attributes/name")?.to_string(),
        subtitle: text(resource, "/attributes/artistName")
            .unwrap_or("Apple Music")
            .to_string(),
        artwork: text(resource, "/attributes/artwork/url").map(|url| sized(url, 640, height)),
        motion: None,
    })
}

fn hero(element: &Value) -> Option<Feature> {
    let content = list(element, "/relationships/contents/data").first()?;
    let mut item = card(content)?;
    if let Some(wide) = ["subscriptionHero", "superHeroWide", "storeFlowcase"]
        .iter()
        .find_map(|key| text(content, &format!("/attributes/editorialArtwork/{key}/url")))
    {
        item.artwork = Some(sized(wide, 1060, 596));
    }
    Some(Feature {
        label: text(element, "/attributes/designBadge")
            .unwrap_or_default()
            .to_string(),
        item,
    })
}

fn banner(element: &Value) -> Option<Feature> {
    let mut item = card(list(element, "/relationships/contents/data").first()?)?;
    if let Some(wide) = text(element, "/attributes/artwork/url") {
        item.artwork = Some(sized(wide, 1200, 300));
    }
    Some(Feature {
        label: text(element, "/attributes/designTag")
            .unwrap_or_default()
            .to_string(),
        item,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn page_keeps_apple_order_and_only_apple_links() {
        let body = json!({"data": [{"relationships": {"tabs": {"data": [{"relationships": {
            "children": {"data": [
                {"attributes": {"editorialElementKind": "316"}, "relationships": {"children": {"data": [
                    {"attributes": {"designBadge": "NEW ALBUM"}, "relationships": {"contents": {"data": [
                        {"id": "1", "type": "albums", "attributes": {"name": "A", "editorialArtwork": {
                            "subscriptionHero": {"url": "https://a/{w}x{h}sr.{f}"}}}}
                    ]}}}
                ]}}},
                {"attributes": {"editorialElementKind": "327", "name": "Songs"}, "relationships": {
                    "contents": {"data": [{"id": "2", "type": "songs", "attributes": {"name": "S"}}]}}},
                {"attributes": {"editorialElementKind": "385"}, "relationships": {"children": {"data": [
                    {"attributes": {"designTag": "Listen Now"}, "relationships": {"contents": {"data": [
                        {"id": "ra.1", "type": "stations", "attributes": {"name": "Radio", "isLive": true,
                            "url": "https://music.apple.com/it/station/radio/ra.1"}}
                    ]}}}
                ]}}},
                {"attributes": {"editorialElementKind": "391", "name": "Other", "links": [
                    {"label": "Yes", "url": "https://music.apple.com/concerts"},
                    {"label": "No", "url": "https://apple.com.example.org/"}
                ]}}
            ]}
        }}]}}}]});

        let page = blocks(&body);

        assert_eq!(page.len(), 4);
        let BrowseBlock::Features(cards) = &page[0] else {
            panic!("hero");
        };
        assert_eq!(cards[0].label, "NEW ALBUM");
        assert_eq!(
            cards[0].item.artwork.as_ref().map(|art| art.sized(1)),
            Some("https://a/1060x596sr.jpg".to_string())
        );
        assert!(matches!(&page[1], BrowseBlock::Shelf(s) if s.tracks.len() == 1));
        assert!(matches!(&page[2], BrowseBlock::Banners(c) if c[0].item.kind == ItemKind::Link));
        assert!(matches!(&page[3], BrowseBlock::Links(_, links) if links.len() == 1));
    }
}

#[cfg(test)]
mod live {
    use crate::{AppleClient, ClientConfig, SessionStore};

    /// Writes the live answer to `AM_DUMP_DIR`, using the saved session.
    #[tokio::test]
    #[ignore = "needs a signed-in account and the network"]
    async fn dump_browse() {
        let session = std::env::var("AM_SESSION").expect("AM_SESSION");
        let out = std::path::PathBuf::from(std::env::var("AM_DUMP_DIR").expect("AM_DUMP_DIR"));
        let session = SessionStore::new(session).load().expect("session");
        let client = AppleClient::new(ClientConfig {
            storefront: am_core::Storefront::new(session.storefront.clone().expect("storefront")),
            language: "it".to_string(),
            ..Default::default()
        })
        .expect("client");
        client.set_credentials(session.credentials());
        client
            .ensure_token(std::time::Duration::from_secs(600))
            .await
            .expect("token");
        let body = client.browse_json().await.expect("browse");
        std::fs::write(out.join("browse.json"), body.to_string()).expect("write");
    }
}
