//! State of the search page: typing suggestions, category tiles and the
//! position of every paged shelf.

use std::collections::HashMap;

use am_applemusic::search::{Item, SectionKind, Suggestions};

use crate::{App, Message, Task};

/// Searches kept on this computer, newest first.
const RECENTS: usize = 8;
const RECENTS_KEY: &str = "search-recents";

/// Which results are shown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    /// Every result of one type.
    Only(SectionKind),
    /// The matches of the local library.
    Local,
}

#[derive(Debug, Clone)]
pub enum SearchMsg {
    RecentsLoaded(Vec<String>),
    RecentsSaved(Result<(), String>),
    ClearRecents,
    Filter(Filter),
    Suggested(String, Result<Suggestions, String>),
    LoadCategories,
    Categories(Result<Vec<Item>, String>),
    OpenCategory(Box<Item>),
    CategoryLoaded(String, Result<Vec<Item>, String>),
    RoomLoaded(String, Result<(String, Vec<Item>), String>),
    CloseCategory,
    /// First entry shown by the shelf of a section.
    Page(usize, usize),
}

#[derive(Debug, Default)]
pub struct SearchState {
    /// The term the results on screen belong to.
    pub submitted: String,
    /// Suggestions and the term they were asked for.
    pub suggestions: Option<(String, Suggestions)>,
    pub categories: Vec<Item>,
    /// The open category and its playlists, `None` while they load.
    pub category: Option<(Item, Option<Vec<Item>>)>,
    pub pages: HashMap<usize, usize>,
    pub filter: Filter,
    /// The results of `submitted` are on their way.
    pub searching: bool,
    pub recents: Vec<String>,
    /// Until the saved ones are read, new ones are not written over them.
    recents_loaded: bool,
}

/// `newest` on top of `older`, each term once whatever its capitals.
fn merge_recents(newest: Vec<String>, older: Vec<String>) -> Vec<String> {
    let mut merged: Vec<String> = Vec::new();
    for term in newest.into_iter().chain(older) {
        let same = |kept: &String| kept.to_lowercase() == term.to_lowercase();
        if merged.len() < RECENTS && !merged.iter().any(same) {
            merged.push(term);
        }
    }
    merged
}

impl App {
    /// Called on every change of the search field.
    pub(crate) fn suggest(&mut self) -> Task<Message> {
        let term = self.search.trim().to_string();
        if term.is_empty() {
            // An emptied field goes back to the landing page.
            self.results = None;
            self.search_state.suggestions = None;
            self.search_state.submitted.clear();
            self.search_state.searching = false;
            return Task::none();
        }
        let catalog = self.services.catalog.clone_refs();
        let asked = term.clone();
        Task::perform(
            async move {
                catalog
                    .search_suggestions(&asked)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |result| Message::Search(SearchMsg::Suggested(term.clone(), result)),
        )
    }

    pub(crate) fn submit_search(&mut self, term: &str) -> Task<Message> {
        // The results of another search do not stand under this one.
        self.results = None;
        let state = &mut self.search_state;
        state.submitted = term.to_string();
        state.searching = true;
        state.category = None;
        state.filter = Filter::All;
        state.pages.clear();
        state.recents = merge_recents(vec![term.to_string()], std::mem::take(&mut state.recents));
        self.save_recents()
    }

    /// Whether an answer for `term` is still the one awaited.
    pub(crate) fn search_answered(&mut self, term: &str) -> bool {
        let state = &mut self.search_state;
        let awaited = state.searching && state.submitted == term;
        if awaited {
            state.searching = false;
        }
        awaited
    }

    fn save_recents(&self) -> Task<Message> {
        if !self.search_state.recents_loaded {
            return Task::none();
        }
        let db = self.db();
        let json = serde_json::json!(self.search_state.recents).to_string();
        Task::perform(
            async move {
                db.set_kv(RECENTS_KEY, &json)
                    .await
                    .map_err(|e| e.to_string())
            },
            |result| Message::Search(SearchMsg::RecentsSaved(result)),
        )
    }

    fn load_recents(&self) -> Task<Message> {
        if self.search_state.recents_loaded {
            return Task::none();
        }
        let db = self.db();
        Task::perform(
            async move {
                let saved = db.get_kv(RECENTS_KEY).await.ok().flatten();
                saved
                    .and_then(|json| serde_json::from_str(&json).ok())
                    .unwrap_or_default()
            },
            |recents| Message::Search(SearchMsg::RecentsLoaded(recents)),
        )
    }

    pub(crate) fn update_search(&mut self, message: SearchMsg) -> Task<Message> {
        match message {
            SearchMsg::Suggested(term, result) => match result {
                // A slower answer for an older term is dropped.
                Ok(suggestions) if term == self.search.trim() => {
                    self.search_state.suggestions = Some((term, suggestions));
                }
                Ok(_) => {}
                Err(error) => tracing::debug!(%error, "suggestions unavailable"),
            },
            SearchMsg::LoadCategories => {
                let recents = self.load_recents();
                if !self.search_state.categories.is_empty() {
                    return recents;
                }
                let catalog = self.services.catalog.clone_refs();
                let categories = Task::perform(
                    async move { catalog.search_categories().await.map_err(|e| e.to_string()) },
                    |result| Message::Search(SearchMsg::Categories(result)),
                );
                return Task::batch([recents, categories]);
            }
            SearchMsg::RecentsLoaded(saved) => {
                let state = &mut self.search_state;
                if !state.recents_loaded {
                    state.recents_loaded = true;
                    let searched = !state.recents.is_empty();
                    state.recents = merge_recents(std::mem::take(&mut state.recents), saved);
                    if searched {
                        return self.save_recents();
                    }
                }
            }
            SearchMsg::RecentsSaved(result) => {
                if let Err(error) = result {
                    tracing::warn!(%error, "recent searches not saved");
                }
            }
            SearchMsg::ClearRecents => {
                self.search_state.recents.clear();
                return self.save_recents();
            }
            SearchMsg::Filter(filter) => self.search_state.filter = filter,
            SearchMsg::Categories(result) => match result {
                Ok(categories) => self.search_state.categories = categories,
                // Without an account the genre tiles stay.
                Err(error) => tracing::warn!(%error, "search categories unavailable"),
            },
            SearchMsg::OpenCategory(category) => {
                let id = category.id.clone();
                self.search_state.pages.clear();
                self.search_state.category = Some((*category, None));
                let catalog = self.services.catalog.clone_refs();
                let asked = id.clone();
                return Task::perform(
                    async move {
                        catalog
                            .category_playlists(&asked)
                            .await
                            .map_err(|e| e.to_string())
                    },
                    move |result| Message::Search(SearchMsg::CategoryLoaded(id.clone(), result)),
                );
            }
            SearchMsg::CategoryLoaded(id, result) => {
                let Some((category, playlists)) = &mut self.search_state.category else {
                    return Task::none();
                };
                if category.id != id {
                    return Task::none();
                }
                match result {
                    Ok(found) => *playlists = Some(found),
                    Err(error) => {
                        self.search_state.category = None;
                        self.error = Some(error);
                    }
                }
            }
            SearchMsg::RoomLoaded(id, result) => {
                let list = match result {
                    Ok((name, items)) => {
                        if let Some((room, _)) = &mut self.search_state.category {
                            if room.id == id {
                                room.title = name;
                            }
                        }
                        Ok(items)
                    }
                    Err(error) => Err(error),
                };
                return Task::done(Message::Search(SearchMsg::CategoryLoaded(id, list)));
            }
            SearchMsg::CloseCategory => self.search_state.category = None,
            SearchMsg::Page(section, first) => {
                self.search_state.pages.insert(section, first);
            }
        }
        Task::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_searches_are_kept_once_newest_first() {
        let list = |terms: &[&str]| terms.iter().map(|t| t.to_string()).collect::<Vec<_>>();
        assert_eq!(
            merge_recents(list(&["Geolier"]), list(&["Dua Lipa", "geolier", "Sfera"])),
            list(&["Geolier", "Dua Lipa", "Sfera"])
        );
        let many: Vec<String> = (0..20).map(|n| n.to_string()).collect();
        assert_eq!(merge_recents(Vec::new(), many).len(), RECENTS);
    }
}
