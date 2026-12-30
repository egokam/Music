//! The search page, laid out like Apple Music on the web.

use crate::lang::{fill, tr};
use crate::video::VideoMsg;
use am_applemusic::link::Video;
use am_applemusic::search::{Item, Kind, Section, SectionKind};
use rust_glass::paint::Feather;
use rust_glass::prelude::*;
use rust_glass::widgets::scroll::set_scroll_offset;

use super::GlassApp;
use crate::search::{Filter, SearchMsg};
use crate::theme::{colors, rounded, spacing, Metrics};
use crate::widgets;
use crate::{App, Message};

/// Side of the card of the best result, beside `SONG_ROWS` rows.
const BEST: f32 = 300.0;
/// Width from which the best result stands beside the others.
const BESIDE: f32 = 720.0;
const CHIP: f32 = 34.0;
/// The buttons that turn the page of a shelf.
const ROUND: f32 = 32.0;
/// Height of the head of a category.
const BANNER: f32 = 220.0;
/// Songs per column of the songs shelf.
const SONG_ROWS: usize = 4;
/// Height of a horizontal row: cover, title and subtitle.
const ROW: f32 = 64.0;

impl GlassApp {
    pub(super) fn draw_search(&mut self, ui: &mut Ui, app: &App, metrics: Metrics) {
        widgets::page_title(ui, tr("Search"), None, app.dark);
        let mut query = app.search.clone();
        let edit = widgets::search_field(ui, &mut query, ui.available_width());
        self.text_editing |= edit.response.focused;
        if edit.response.changed() {
            self.send(Message::SearchChanged(query.clone()));
        }
        if edit.submitted {
            self.send(Message::SearchSubmitted);
        }
        ui.space(spacing::LG);

        let state = &app.search_state;
        let term = app.search.trim();
        if !term.is_empty() && term != state.submitted {
            self.draw_suggestions(ui, app);
        } else if state.searching {
            waiting(ui, app.dark);
        } else if let Some(results) = &app.results {
            self.draw_results(ui, app, metrics, results);
        } else if let Some((category, playlists)) = &state.category {
            self.category_head(ui, app, category);
            ui.space(spacing::XL);
            match playlists {
                Some(items) => self.draw_cards(ui, app, metrics.album_columns(), items),
                None => waiting(ui, app.dark),
            }
        } else {
            self.draw_recents(ui, app);
            widgets::section_title(ui, tr("Browse Categories"), app.dark);
            if state.categories.is_empty() {
                self.draw_genres(ui, metrics, usize::MAX);
            } else {
                self.draw_categories(ui, metrics, &state.categories);
            }
        }
    }

    fn draw_results(
        &mut self,
        ui: &mut Ui,
        app: &App,
        metrics: Metrics,
        results: &am_catalog::SearchResults,
    ) {
        if results.sections.is_empty() && results.local.is_empty() {
            widgets::empty_state(
                ui,
                tr("No Results"),
                tr("Try a different artist, song or genre."),
                app.dark,
            );
            return;
        }
        let shown = app.search_state.filter;
        let mut filters = vec![(Filter::All, tr("All|everything"))];
        for section in &results.sections {
            if section.kind != SectionKind::Top {
                filters.push((Filter::Only(section.kind), tr(section.kind.title())));
            }
        }
        if !results.local.is_empty() {
            filters.push((Filter::Local, tr("In Your Library")));
        }
        if filters.len() > 2 {
            let names: Vec<_> = filters.iter().map(|(_, name)| *name).collect();
            let active = filters.iter().position(|(filter, _)| *filter == shown);
            if let Some(chosen) = chips(ui, "search-filters", &names, active, app.dark) {
                self.send(Message::Search(SearchMsg::Filter(filters[chosen].0)));
            }
            ui.space(spacing::LG);
        }
        for (index, section) in results.sections.iter().enumerate() {
            match shown {
                Filter::All => self.draw_section(ui, app, metrics, index, section),
                Filter::Only(kind) if kind == section.kind => {
                    self.draw_whole_section(ui, app, metrics, section);
                }
                _ => continue,
            }
            ui.space(spacing::LG);
        }
        if !results.local.is_empty() && matches!(shown, Filter::All | Filter::Local) {
            widgets::section_title(ui, tr("In Your Library"), app.dark);
            let limit = if shown == Filter::All { 20 } else { usize::MAX };
            self.draw_tracks(ui, &results.local, limit, app);
        }
    }

    fn draw_recents(&mut self, ui: &mut Ui, app: &App) {
        let recents = &app.search_state.recents;
        if recents.is_empty() {
            return;
        }
        let width = ui.available_width();
        let area = ui.allocate(vec2(width, ROUND));
        heading(ui, area, tr("Recently Searched"), app.dark);
        let clear = ui.layout_text(tr("Clear"), &TextStyle::new(14.0).weight(Weight::Medium));
        let place = rect(
            area.max.x - clear.size.x - 24.0,
            area.min.y,
            clear.size.x + 24.0,
            ROUND,
        );
        let id = ui.make_id("search-clear-recents");
        let response = pressable(ui, id, place, tr("Clear Recent Searches"), Corner::Capsule);
        let color = if response.hovered {
            colors::label(app.dark)
        } else {
            colors::secondary(app.dark)
        };
        let at = place.center() - clear.size * 0.5;
        ui.painter().text(at, &clear, color);
        if response.clicked() {
            self.send(Message::Search(SearchMsg::ClearRecents));
        }
        ui.space(spacing::MD);
        let names: Vec<_> = recents.iter().map(String::as_str).collect();
        if let Some(chosen) = chips(ui, "search-recents", &names, None, app.dark) {
            self.send(Message::SearchChanged(recents[chosen].clone()));
            self.send(Message::SearchSubmitted);
        }
        ui.space(spacing::XL);
    }

    fn draw_suggestions(&mut self, ui: &mut Ui, app: &App) {
        let Some((term, suggestions)) = &app.search_state.suggestions else {
            return;
        };
        // Answers for the previous letters stay until the new ones arrive.
        if !app.search.trim().starts_with(term.as_str()) {
            return;
        }
        let gap = std::mem::replace(&mut ui.spacing, 0.0);
        let width = ui.available_width();
        for (shown, term) in &suggestions.terms {
            let area = ui.allocate(vec2(width, 44.0));
            let id = ui.make_id(("search-suggestion", shown.as_str()));
            let response = pressable(ui, id, area, shown, Corner::Radius(10.0));
            if response.hovered {
                let wash = colors::label(app.dark).alpha(0.06);
                ui.painter().fill(area, Corner::Radius(10.0), wash);
            }
            let middle = area.center().y;
            ui.painter().icon(
                vec2(area.min.x + 22.0, middle),
                16.0,
                Icon::Search,
                colors::secondary(app.dark),
            );
            let text = widgets::fitted(shown, width - 64.0, 15.0);
            let layout = ui.layout_text(&text, &TextStyle::new(15.0).weight(Weight::Medium));
            let at = vec2(area.min.x + 44.0, middle - layout.size.y * 0.5);
            ui.painter().text(at, &layout, colors::label(app.dark));
            hairline(ui, area, 44.0, app.dark);
            if response.clicked() {
                self.send(Message::SearchChanged(term.clone()));
                self.send(Message::SearchSubmitted);
            }
        }
        ui.space(spacing::MD);
        for item in &suggestions.items {
            self.draw_row(ui, app, item, std::slice::from_ref(item));
        }
        ui.spacing = gap;
    }

    fn draw_section(
        &mut self,
        ui: &mut Ui,
        app: &App,
        metrics: Metrics,
        index: usize,
        section: &Section,
    ) {
        if section.kind == SectionKind::Top {
            widgets::section_title(ui, tr(section.kind.title()), app.dark);
            self.draw_top(ui, app, &section.items);
            return;
        }
        let cards = metrics.album_columns();
        let rows = (cards / 2).clamp(1, 3);
        let count = section.items.len();
        let songs = section.kind == SectionKind::Songs;
        let step = if songs { rows * SONG_ROWS } else { cards };
        let first = app
            .search_state
            .pages
            .get(&index)
            .copied()
            .unwrap_or(0)
            .min(count.saturating_sub(1));

        let width = ui.available_width();
        let area = ui.allocate(vec2(width, ROUND));
        let end = heading(ui, area, tr(section.kind.title()), app.dark);
        if count > step {
            // The title opens the whole list.
            let title = rect(area.min.x, area.min.y, end + 22.0 - area.min.x, ROUND);
            let id = ui.make_id(("search-section", index));
            let label = fill("Show all: {0}", &[&tr(section.kind.title())]);
            let all = pressable(ui, id, title, &label, Corner::Radius(8.0));
            let color = if all.hovered {
                colors::label(app.dark)
            } else {
                colors::secondary(app.dark)
            };
            ui.painter().icon(
                vec2(end + 12.0, area.center().y),
                17.0,
                Icon::ChevronRight,
                color,
            );
            if all.clicked() {
                self.send(Message::Search(SearchMsg::Filter(Filter::Only(
                    section.kind,
                ))));
            }
            let last = (count - 1) / step * step;
            let turns = [
                (
                    1.5,
                    Icon::ChevronLeft,
                    tr("Previous|several"),
                    first.checked_sub(step).unwrap_or(last),
                ),
                (
                    0.5,
                    Icon::ChevronRight,
                    tr("Next|several"),
                    if first < last { first + step } else { 0 },
                ),
            ];
            for (place, icon, label, page) in turns {
                let center = vec2(
                    area.max.x - ROUND * place - (place - 0.5) * spacing::SM,
                    area.center().y,
                );
                let id = ui.make_id(("search-page", index, label));
                if round_button(ui, id, center, icon, label, app.dark).clicked() {
                    self.send(Message::Search(SearchMsg::Page(index, page)));
                }
            }
        }
        ui.space(spacing::MD);

        let shown = &section.items[first..(first + step).min(count)];
        if songs {
            self.draw_song_columns(ui, app, rows, SONG_ROWS, shown, &section.items);
        } else {
            self.draw_cards(ui, app, cards, shown);
        }
    }

    /// Every result of one type.
    fn draw_whole_section(&mut self, ui: &mut Ui, app: &App, metrics: Metrics, section: &Section) {
        let columns = metrics.album_columns();
        if section.kind == SectionKind::Songs {
            let columns = (columns / 2).clamp(1, 3);
            let rows = section.items.len().div_ceil(columns);
            self.draw_song_columns(ui, app, columns, rows, &section.items, &section.items);
        } else {
            self.draw_cards(ui, app, columns, &section.items);
        }
    }

    /// Songs in columns: Apple fills one before starting the next.
    fn draw_song_columns(
        &mut self,
        ui: &mut Ui,
        app: &App,
        columns: usize,
        rows: usize,
        shown: &[Item],
        list: &[Item],
    ) {
        ui.grid(columns, spacing::LG, |ui, column| {
            ui.spacing = 0.0;
            for item in shown.iter().skip(column * rows).take(rows) {
                self.draw_row(ui, app, item, list);
            }
        });
    }

    /// The best result on a card of its own, the others beside or under it.
    fn draw_top(&mut self, ui: &mut Ui, app: &App, items: &[Item]) {
        let Some((best, others)) = items.split_first() else {
            return;
        };
        let width = ui.available_width();
        if width < BESIDE {
            let area = ui.allocate(vec2(width, 132.0));
            self.draw_best(ui, app, area, best, items);
            ui.space(spacing::SM);
            self.draw_song_columns(
                ui,
                app,
                1,
                SONG_ROWS,
                &others[..others.len().min(SONG_ROWS)],
                items,
            );
            return;
        }
        let area = ui.allocate(vec2(width, ROW * SONG_ROWS as f32));
        let card = rect(area.min.x, area.min.y, BEST, area.height());
        self.draw_best(ui, app, card, best, items);
        let left = card.max.x + spacing::LG;
        let rest = rect(left, area.min.y, area.max.x - left, area.height());
        let columns = if rest.width() >= 520.0 { 2 } else { 1 };
        let shown = &others[..others.len().min(columns * SONG_ROWS)];
        ui.in_rect("search-top", rest, |ui| {
            self.draw_song_columns(ui, app, columns, SONG_ROWS, shown, items);
        });
    }

    fn draw_best(&mut self, ui: &mut Ui, app: &App, area: Rect, item: &Item, list: &[Item]) {
        let dark = app.dark;
        let corner = Corner::Radius(rounded::TILE);
        let id = ui.make_id("search-best");
        let response = pressable(ui, id, area, &item.title, corner);
        let hover = ui
            .ctx
            .animate_bool(id.with("hover"), response.hovered, Tuning::SNAP);
        // The card takes the color of its cover, as the pages of the albums do.
        let image = self.large_artwork(item.artwork.as_ref());
        let color = item.artwork.as_ref().and_then(|art| {
            let key = super::artwork_cache_key(&art.sized(super::ARTWORK_DETAIL_SIZE));
            self.covers.peek(&key).and_then(|cover| cover.color)
        });
        let ink = colors::label(dark);
        ui.painter()
            .fill(area, corner, ink.alpha(0.06 + hover * 0.03));
        if let Some(color) = color {
            let (near, far) = (color.alpha(0.42 + hover * 0.08), color.alpha(0.1));
            ui.painter()
                .gradient(area, corner, near, far, vec2(0.6, 1.0));
        }
        let tall = area.height() > 200.0;
        let side = if tall { 124.0 } else { area.height() - 32.0 };
        let art = rect(
            area.min.x + 20.0,
            area.min.y + if tall { 20.0 } else { 16.0 },
            side,
            side,
        );
        let radius = if item.kind == Kind::Artist {
            side * 0.5
        } else {
            rounded::COVER
        };
        ui.painter().shadow(
            art.translate(vec2(0.0, 6.0)),
            Corner::Radius(radius),
            18.0,
            Color::black(0.25),
        );
        widgets::cover(ui, art, image, radius, dark);
        let plays = matches!(item.kind, Kind::Song | Kind::Station);
        let (left, top) = if tall {
            (area.min.x + 20.0, art.max.y + 24.0)
        } else {
            (art.max.x + 18.0, area.center().y - 26.0)
        };
        let room = area.max.x - left - if plays { 76.0 } else { 20.0 };
        let title = widgets::fitted(&item.title, room, 22.0);
        widgets::text(ui, vec2(left, top), &title, 22.0, Weight::Bold, ink);
        let line = widgets::fitted(&subtitle(item), room, 14.0);
        let at = vec2(left, top + 32.0);
        widgets::text(ui, at, &line, 14.0, Weight::Regular, ink.alpha(0.7));
        if plays {
            let center = vec2(area.max.x - 42.0, top + 26.0);
            let disc = Rect::from_center_size(center, vec2(44.0, 44.0));
            ui.painter().fill(disc, Corner::Capsule, ink);
            ui.painter()
                .icon(center, 20.0, Icon::Play, colors::canvas(dark));
        }
        if response.clicked() {
            self.open_item(item, list);
        }
        if let Some(track) = &item.track {
            self.track_menu(ui, &response, track, app);
        }
    }

    /// The picture of a category melting into its own colors, with the name.
    fn category_head(&mut self, ui: &mut Ui, app: &App, category: &Item) {
        let width = ui.available_width();
        let area = ui.allocate(vec2(width, BANNER));
        let corner = Corner::Radius(rounded::TILE);
        let image = self.large_artwork(category.artwork.as_ref());
        let soft = category.artwork.as_ref().and_then(|art| {
            let key = super::artwork_cache_key(&art.sized(super::ARTWORK_DETAIL_SIZE));
            self.covers.peek(&key).and_then(|cover| cover.backdrop)
        });
        let mut painter = ui.painter();
        painter.fill(area, corner, colors::grouped(app.dark));
        if let Some(soft) = soft {
            // Its left edge, where the pictures only have their background.
            let uv = rect(0.0, 0.0, 0.12, 0.5);
            painter.image(area, corner, soft, uv, Color::WHITE);
        }
        if let Some(image) = image {
            let wide = (BANNER * 1.7).min(width);
            let place = rect(area.max.x - wide, area.min.y, wide, BANNER);
            let inside = painter.add_mask(area, corner, false, Feather::default());
            painter.with_mask(inside, |p| {
                let feather = Feather {
                    left: if wide < width { wide * 0.35 } else { 0.0 },
                    ..Feather::default()
                };
                let melting = p.add_mask(place, 0.0, false, feather);
                let shown = BANNER / wide;
                // The faces are in the upper half.
                let uv = rect(0.0, (1.0 - shown) * 0.3, 1.0, shown);
                p.with_mask(melting, |p| p.image(place, 0.0, image, uv, Color::WHITE));
            });
        }
        painter.gradient(
            area,
            corner,
            Color::black(0.0),
            Color::black(0.5),
            vec2(0.0, 1.0),
        );
        let title = widgets::fitted(&category.title, width - 48.0, 34.0);
        widgets::text(
            ui,
            vec2(area.min.x + 24.0, area.max.y - 62.0),
            &title,
            34.0,
            Weight::Bold,
            colors::LABEL_ON_COLOR,
        );
        let center = area.min + vec2(38.0, 38.0);
        let disc = Rect::from_center_size(center, vec2(36.0, 36.0));
        let id = ui.make_id("search-category-back");
        let back = pressable(ui, id, disc, tr("Back to Categories"), Corner::Capsule);
        let shade = Color::black(if back.hovered { 0.5 } else { 0.32 });
        ui.painter().fill(disc, Corner::Capsule, shade);
        ui.painter()
            .icon(center, 18.0, Icon::ChevronLeft, Color::WHITE);
        if back.clicked() {
            self.send(Message::Search(SearchMsg::CloseCategory));
        }
    }

    fn draw_cards(&mut self, ui: &mut Ui, app: &App, columns: usize, items: &[Item]) {
        for chunk in items.chunks(columns) {
            ui.grid(columns, spacing::XL, |ui, column| {
                let Some(item) = chunk.get(column) else {
                    return;
                };
                let image = self.listed_artwork(item.artwork.as_ref());
                let response = if item.kind == Kind::Artist {
                    artist_card(ui, &item.title, image, app.dark)
                } else {
                    widgets::album_card(ui, &item.title, &item.subtitle, image, app.dark)
                };
                self.request_card_artwork(
                    response.rect.intersects(&ui.clip),
                    item.artwork.as_ref(),
                );
                if response.clicked() {
                    self.open_item(item, items);
                }
            });
            ui.space(spacing::MD);
        }
    }

    /// Cover on the left, title and type on the right.
    fn draw_row(&mut self, ui: &mut Ui, app: &App, item: &Item, list: &[Item]) {
        let width = ui.available_width();
        let response = ui.allocate_response(vec2(width, ROW), Sense::Click);
        ui.ctx.focusable(response.id);
        ui.ctx.access_label(response.id, &item.title);
        let visible = response.rect.intersects(&ui.clip);
        if visible {
            let dark = app.dark;
            if response.hovered {
                ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
                ui.painter().fill(
                    response.rect,
                    Corner::Radius(10.0),
                    colors::label(dark).alpha(0.06),
                );
            }
            ui.focus_ring(response.id, response.rect, Corner::Radius(10.0));
            let art = rect(
                response.rect.min.x + 8.0,
                response.rect.min.y + 8.0,
                48.0,
                48.0,
            );
            let radius = if item.kind == Kind::Artist {
                24.0
            } else {
                rounded::SMALL_COVER
            };
            let image = self.listed_artwork(item.artwork.as_ref());
            widgets::cover(ui, art, image, radius, dark);
            let active =
                item.kind == Kind::Song && app.now.as_ref().is_some_and(|now| now.id.0 == item.id);
            if active {
                let playing = app.transport == am_audio::Transport::Playing;
                widgets::playing_cover(ui, art, playing);
            }
            let mut room = width - 80.0;
            if let Some(track) = item.track.as_ref().filter(|_| width >= 300.0) {
                let time = am_platform::format_duration(track.duration_ms);
                let time = ui.layout_text(&time, &TextStyle::new(13.0));
                let at = vec2(
                    response.rect.max.x - 10.0 - time.size.x,
                    response.rect.center().y - time.size.y * 0.5,
                );
                ui.painter().text(at, &time, colors::secondary(dark));
                room -= time.size.x + 14.0;
            }
            hairline(ui, response.rect, 68.0, dark);
            let badge = if item.explicit { 17.0 } else { 0.0 };
            let title = widgets::fitted(&item.title, room - badge, 15.0);
            let layout = ui.layout_text(&title, &TextStyle::new(15.0).weight(Weight::Semibold));
            let at = response.rect.min + vec2(68.0, 12.0);
            ui.painter().text(at, &layout, colors::label(dark));
            if item.explicit {
                let at = at + vec2(layout.size.x + 6.0, 4.0);
                crate::glyphs::EXPLICIT.draw(ui, at, 11.0, colors::secondary(dark));
            }
            let subtitle = widgets::fitted(&subtitle(item), room, 13.0);
            let at = response.rect.min + vec2(68.0, 36.0);
            widgets::text(
                ui,
                at,
                &subtitle,
                13.0,
                Weight::Regular,
                colors::secondary(dark),
            );
        }
        self.request_visible_artwork(visible, item.artwork.as_ref());
        if response.clicked() {
            self.open_item(item, list);
        }
        if let Some(track) = &item.track {
            if visible || ui.ctx.popup_open(response.id.with("ctx")) {
                self.track_menu(ui, &response, track, app);
            }
        }
    }

    fn draw_categories(&mut self, ui: &mut Ui, metrics: Metrics, categories: &[Item]) {
        let columns = metrics.genre_columns();
        for chunk in categories.chunks(columns) {
            ui.grid(columns, spacing::MD, |ui, column| {
                let Some(item) = chunk.get(column) else {
                    return;
                };
                let width = ui.available_width();
                let response = ui.allocate_response(vec2(width, width * 0.6), Sense::Click);
                ui.ctx.focusable(response.id);
                ui.ctx.access_label(response.id, &item.title);
                let visible = response.rect.intersects(&ui.clip);
                if visible {
                    let image = self.listed_artwork(item.artwork.as_ref());
                    widgets::cover(ui, response.rect, image, rounded::TILE, true);
                    let hover = ui.ctx.animate_bool(
                        response.id.with("hover"),
                        response.hovered,
                        Tuning::SNAP,
                    );
                    if response.hovered {
                        ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
                    }
                    // A shade under the name, which white pictures would hide.
                    let corner = Corner::Radius(rounded::TILE);
                    let mut painter = ui.painter();
                    painter.gradient(
                        response.rect,
                        corner,
                        Color::black(0.0),
                        Color::black(0.45),
                        vec2(0.0, 1.0),
                    );
                    if hover > 0.01 {
                        painter.fill(response.rect, corner, Color::white(hover * 0.1));
                    }
                    ui.focus_ring(response.id, response.rect, Corner::Radius(rounded::TILE));
                    widgets::text(
                        ui,
                        vec2(response.rect.min.x + 14.0, response.rect.max.y - 32.0),
                        &widgets::fitted(&item.title, width - 28.0, 17.0),
                        17.0,
                        Weight::Bold,
                        colors::LABEL_ON_COLOR,
                    );
                }
                self.request_card_artwork(visible, item.artwork.as_ref());
                if response.clicked() {
                    self.send(Message::Search(SearchMsg::OpenCategory(Box::new(
                        item.clone(),
                    ))));
                }
            });
            ui.space(spacing::MD);
        }
    }

    fn open_item(&mut self, item: &Item, list: &[Item]) {
        let id = item.id.clone();
        match item.kind {
            Kind::Song => {
                // Songs like the chosen one play after it.
                let songs: Vec<_> = list.iter().filter_map(|i| i.track.clone()).collect();
                if let Some(start) = songs.iter().position(|track| track.id.0 == id) {
                    self.send(Message::PlayFound {
                        tracks: songs,
                        start,
                    });
                }
            }
            Kind::Album => self.send(Message::OpenAlbum(id)),
            Kind::Playlist => self.send(Message::OpenPlaylist(id)),
            Kind::Station => self.send(Message::PlayStation(id)),
            Kind::Artist => self.send(Message::OpenArtistPage {
                id,
                name: item.title.clone(),
            }),
            Kind::Category => {
                self.send(Message::Search(SearchMsg::OpenCategory(Box::new(
                    item.clone(),
                ))));
            }
            Kind::Video => self.send(Message::Video(VideoMsg::Open(Video { id, post: false }))),
        }
    }
}

/// "Song · Artist", as Apple Music describes a mixed result.
fn subtitle(item: &Item) -> String {
    let kind = match item.kind {
        Kind::Artist => tr("Artist"),
        Kind::Song => tr("Song"),
        Kind::Album => tr("Album"),
        Kind::Playlist => tr("Playlist"),
        Kind::Station => return tr("Station").into(),
        Kind::Video => tr("Music Video"),
        Kind::Category => tr("Category"),
    };
    if item.kind == Kind::Artist || item.subtitle.is_empty() {
        kind.into()
    } else {
        format!("{kind} · {}", item.subtitle)
    }
}

/// A round portrait with the name centred under it.
fn artist_card(ui: &mut Ui, name: &str, image: Option<ImageId>, dark: bool) -> Response {
    let width = ui.available_width();
    let response = ui.allocate_response(vec2(width, width + 40.0), Sense::Click);
    ui.ctx.focusable(response.id);
    ui.ctx.access_label(response.id, name);
    if !response.rect.intersects(&ui.clip) {
        return response;
    }
    if response.hovered {
        ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
    }
    let art = rect(response.rect.min.x, response.rect.min.y, width, width);
    widgets::cover(ui, art, image, width * 0.5, dark);
    ui.focus_ring(response.id, response.rect, Corner::Radius(rounded::COVER));
    let layout = ui.layout_text(
        &widgets::fitted(name, width, 14.0),
        &TextStyle::new(14.0).weight(Weight::Semibold),
    );
    let x = response.rect.center().x - layout.size.x * 0.5;
    ui.painter().text(
        vec2(x, response.rect.min.y + width + 12.0),
        &layout,
        colors::label(dark),
    );
    response
}

/// Another view of the search page starts from its top.
pub(super) fn back_to_top(ui: &mut Ui, app: &App) {
    if app.screen != crate::Screen::Search {
        return;
    }
    let state = &app.search_state;
    let category = state.category.as_ref().map(|(category, _)| &category.id);
    let view = format!("{category:?} {:?} {:?}", state.submitted, state.filter);
    let id = ui.make_id("search-view");
    let last: String = ui.ctx.get(id);
    if last != view {
        if !last.is_empty() {
            set_scroll_offset(ui, "apple-music-page", vec2(0.0, 0.0));
        }
        ui.ctx.set(id, view);
    }
}

/// A place to click, with what the keyboard and screen readers need.
fn pressable(ui: &mut Ui, id: Id, area: Rect, label: &str, corner: Corner) -> Response {
    let response = ui.interact(id, area, Sense::Click);
    ui.ctx.focusable(id);
    ui.ctx.access_label(id, label);
    if response.hovered {
        ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
    }
    ui.focus_ring(id, area, corner);
    response
}

/// The title of a shelf, centred in the height of `area`; returns its end.
fn heading(ui: &mut Ui, area: Rect, title: &str, dark: bool) -> f32 {
    let style = TextStyle::new(crate::theme::typography::SUBTITLE).weight(Weight::Bold);
    let layout = ui.layout_text(title, &style);
    let at = vec2(area.min.x, area.center().y - layout.size.y * 0.5);
    ui.painter().text(at, &layout, colors::label(dark));
    at.x + layout.size.x
}

fn round_button(
    ui: &mut Ui,
    id: Id,
    center: Vec2,
    icon: Icon,
    label: &str,
    dark: bool,
) -> Response {
    let area = Rect::from_center_size(center, vec2(ROUND, ROUND));
    let response = pressable(ui, id, area, label, Corner::Capsule);
    let ink = colors::label(dark);
    let fill = ink.alpha(if response.hovered { 0.18 } else { 0.1 });
    ui.painter().fill(area, Corner::Capsule, fill);
    ui.painter().icon(center, 16.0, icon, ink);
    response
}

fn hairline(ui: &mut Ui, row: Rect, inset: f32, dark: bool) {
    let line = rect(row.min.x + inset, row.max.y - 1.0, row.width() - inset, 1.0);
    ui.painter()
        .fill(line, 0.0, colors::label(dark).alpha(0.08));
}

/// Flat pills on as many lines as they need; returns the one clicked.
fn chips(
    ui: &mut Ui,
    name: &str,
    labels: &[&str],
    active: Option<usize>,
    dark: bool,
) -> Option<usize> {
    let width = ui.available_width();
    let mut placed = Vec::with_capacity(labels.len());
    let mut at = Vec2::ZERO;
    for (index, label) in labels.iter().enumerate() {
        let weight = if active == Some(index) {
            Weight::Semibold
        } else {
            Weight::Medium
        };
        let label = widgets::fitted(label, (width - 32.0).min(280.0), 14.0);
        let layout = ui.layout_text(&label, &TextStyle::new(14.0).weight(weight));
        let wide = layout.size.x + 32.0;
        if at.x > 0.0 && at.x + wide > width {
            at = vec2(0.0, at.y + CHIP + spacing::SM);
        }
        placed.push((at, wide, layout));
        at.x += wide + spacing::SM;
    }
    let area = ui.allocate(vec2(width, at.y + CHIP));
    let base = ui.make_id(name);
    let ink = colors::label(dark);
    let mut clicked = None;
    for (index, (at, wide, layout)) in placed.into_iter().enumerate() {
        let chip = Rect::from_min_size(area.min + at, vec2(wide, CHIP));
        let response = pressable(ui, base.with(index), chip, labels[index], Corner::Capsule);
        let chosen = active == Some(index);
        let (fill, text) = if chosen {
            (ink, colors::canvas(dark))
        } else {
            (ink.alpha(if response.hovered { 0.16 } else { 0.1 }), ink)
        };
        ui.painter().fill(chip, Corner::Capsule, fill);
        let at = chip.center() - layout.size * 0.5;
        ui.painter().text(at, &layout, text);
        if response.clicked() {
            clicked = Some(index);
        }
    }
    clicked
}

/// The shape of the rows that are on their way.
fn waiting(ui: &mut Ui, dark: bool) {
    let width = ui.available_width();
    let breath = (ui.ctx.time as f32 * 3.0).sin() * 0.5 + 0.5;
    let color = colors::label(dark).alpha(0.05 + breath * 0.05);
    for index in 0..6 {
        let row = ui.allocate(vec2(width, ROW));
        let mut painter = ui.painter();
        let (x, y) = (row.min.x + 8.0, row.min.y);
        let small = Corner::Radius(rounded::SMALL_COVER);
        painter.fill(rect(x, y + 8.0, 48.0, 48.0), small, color);
        let long = (width * 0.4).min(260.0) - (index % 3) as f32 * 30.0;
        painter.fill(rect(x + 60.0, y + 16.0, long, 12.0), Corner::Capsule, color);
        painter.fill(
            rect(x + 60.0, y + 38.0, long * 0.6, 10.0),
            Corner::Capsule,
            color,
        );
    }
    ui.ctx.request_repaint();
}
