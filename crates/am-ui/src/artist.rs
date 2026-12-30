//! Loading the page of a catalog artist.

use crate::lang::fill;
use std::collections::HashMap;

use am_applemusic::artist::ArtistPage;
use rust_glass::icon::Icon;

use crate::{App, Message, Screen, Task};

/// Pages kept so that "back" finds them without retaining an unbounded set.
const KEPT: usize = 8;

#[derive(Default)]
pub(crate) struct Artists {
    /// By name, which is what `Screen::Artist` carries.
    pub pages: HashMap<String, ArtistPage>,
    pub loading: Option<String>,
    /// First card shown, per artist and row.
    pub first: HashMap<(String, usize), usize>,
    /// Whose "i" panel is open.
    pub info: Option<String>,
    /// Whose favourite state is on its way to Apple.
    favouring: Option<String>,
    /// Least recently used first; the last entry is the current page.
    order: Vec<String>,
    /// Catalog ids remain available even after a page is evicted, so Back can
    /// reload it without keeping the page itself in memory.
    ids: HashMap<String, String>,
}

impl Artists {
    fn touch(&mut self, name: &str) {
        self.order.retain(|entry| entry != name);
        self.order.push(name.to_string());
    }

    pub(crate) fn remove_page(&mut self, name: &str) {
        self.pages.remove(name);
        self.order.retain(|entry| entry != name);
        self.first.retain(|(artist, _), _| artist != name);
    }

    pub(crate) fn remove_route(&mut self, name: &str) {
        self.remove_page(name);
        self.ids.remove(name);
    }

    fn make_room(&mut self) {
        if self.pages.len() < KEPT {
            return;
        }
        let oldest = self
            .order
            .first()
            .cloned()
            .or_else(|| self.pages.keys().next().cloned());
        if let Some(oldest) = oldest {
            self.remove_page(&oldest);
        }
    }
}

impl App {
    pub(crate) fn open_artist_route(&mut self, name: String) -> Task<Message> {
        match self.artists.ids.get(&name).cloned() {
            Some(id) => self.open_artist_page(id, name),
            None => self.update(Message::OpenArtist(name)),
        }
    }

    pub(crate) fn open_artist_page(&mut self, id: String, name: String) -> Task<Message> {
        self.error = None;
        self.artists.ids.insert(name.clone(), id.clone());
        let navigate = self.navigate(Screen::Artist(name.clone()));
        if self.artists.pages.contains_key(&name) {
            self.artists.touch(&name);
            return navigate;
        }
        self.artists.loading = Some(name.clone());
        let catalog = self.services.catalog.clone_refs();
        let load = Task::perform(
            async move {
                if id.starts_with("spotify:artist:") {
                    catalog.spotify_artist_page(&id).await
                } else {
                    catalog.apple_artist_page(&id).await
                }
                .map_err(|e| e.to_string())
            },
            move |result| Message::ArtistLoaded {
                name: name.clone(),
                result: result.map(Box::new),
            },
        );
        Task::batch([navigate, load])
    }

    pub(crate) fn artist_loaded(&mut self, name: String, result: Result<Box<ArtistPage>, String>) {
        if self.artists.loading.as_ref() == Some(&name) {
            self.artists.loading = None;
        }
        match result {
            Ok(page) => {
                if !self.artists.pages.contains_key(&name) {
                    self.artists.make_room();
                }
                self.artists.pages.insert(name.clone(), *page);
                self.artists.touch(&name);
            }
            Err(error) => self.error = Some(error),
        }
    }

    /// Shown at once; a refusal takes it back.
    pub(crate) fn toggle_favourite_artist(&mut self, name: String) -> Task<Message> {
        if self.artists.favouring.is_some() {
            return Task::none();
        }
        let Some(page) = self.artists.pages.get_mut(&name) else {
            return Task::none();
        };
        let Some(before) = page.favourite else {
            return Task::none();
        };
        page.favourite = Some(!before);
        let id = page.id.clone();
        self.artists.favouring = Some(name.clone());
        let catalog = self.services.catalog.clone_refs();
        Task::perform(
            async move {
                catalog
                    .set_apple_favourite_artist(&id, !before)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |result| Message::ArtistFavourited {
                name: name.clone(),
                favourite: !before,
                result,
            },
        )
    }

    pub(crate) fn artist_favourited(
        &mut self,
        name: String,
        favourite: bool,
        result: Result<(), String>,
    ) {
        self.artists.favouring = None;
        match result {
            Ok(()) if favourite => {
                self.notify(Icon::Star, fill("{0} is in your favourites", &[&name]));
            }
            Ok(()) => {
                self.notify(
                    Icon::StarOutline,
                    fill("{0} is no longer in your favourites", &[&name]),
                );
            }
            Err(error) => {
                if let Some(page) = self.artists.pages.get_mut(&name) {
                    page.favourite = Some(!favourite);
                }
                self.error = Some(fill("Favourites not updated: {0}", &[&error]));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_refused_favourite_is_taken_back() {
        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        let page = ArtistPage {
            id: "7".into(),
            name: "Name".into(),
            favourite: Some(false),
            ..ArtistPage::default()
        };
        app.artists.pages.insert("Name".into(), page);
        let state = |app: &App| app.artists.pages["Name"].favourite;

        let _ = app.toggle_favourite_artist("Name".into());
        assert_eq!(state(&app), Some(true));
        // A second click waits for the answer to the first one.
        let _ = app.toggle_favourite_artist("Name".into());
        assert_eq!(state(&app), Some(true));

        app.artist_favourited("Name".into(), true, Err("no".into()));
        assert_eq!(state(&app), Some(false));
        assert!(app.error.is_some());

        let _ = app.toggle_favourite_artist("Name".into());
        app.artist_favourited("Name".into(), true, Ok(()));
        assert_eq!(state(&app), Some(true));
    }
}
