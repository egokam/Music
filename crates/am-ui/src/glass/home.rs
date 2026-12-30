//! Home and Browse: the shelves of Apple Music, one row each.

use crate::lang::tr;
use am_applemusic::browse::{BrowseBlock, Feature};
use am_applemusic::home::{HomeItem, HomeSection, ItemKind};
use rust_glass::prelude::*;

use super::GlassApp;
use crate::theme::{colors, rounded, spacing, Metrics};
use crate::widgets;
use crate::{App, Message, Screen};

/// Songs of a chart listed before "next".
const SONG_ROWS: usize = 5;

/// Reserved Home-page key for the local Stations shelf.
const STATIONS_SHELF_PAGE: usize = usize::MAX - 1;

/// Keeps the pages of Browse apart from those of Home.
const BROWSE_PAGES: usize = 1000;
const RADIO_PAGES: usize = 2000;

/// A station or a show that Apple says nothing about is called so by the app.
fn subtitle(item: &HomeItem) -> String {
    match item.kind {
        ItemKind::Station | ItemKind::Radio { .. } => crate::lang::known(item.subtitle.clone()),
        _ => item.subtitle.clone(),
    }
}

impl GlassApp {
    /// Draws the Apple Music shelves, if there are any.
    pub(super) fn draw_shelves(&mut self, ui: &mut Ui, app: &App, metrics: Metrics) -> bool {
        for (index, section) in app.home.sections.iter().enumerate() {
            self.draw_shelf(ui, app, metrics, index, section, false);
            ui.space(spacing::XL);
        }
        !app.home.sections.is_empty()
    }

    /// Draws the "Browse" page, if it has arrived.
    pub(super) fn draw_browse_blocks(&mut self, ui: &mut Ui, app: &App, metrics: Metrics) -> bool {
        self.draw_blocks(ui, app, metrics, &app.home.browse, BROWSE_PAGES)
    }

    pub(super) fn draw_radio(&mut self, ui: &mut Ui, app: &App, metrics: Metrics) {
        widgets::page_title(ui, tr("Radio"), None, app.dark);
        if self.draw_blocks(ui, app, metrics, &app.home.radio, RADIO_PAGES) {
            return;
        }
        if app.home.radio_loading {
            ui.secondary(tr("Loading Radio…"));
            return;
        }
        if app.services.catalog.has_spotify() {
            widgets::empty_state(
                ui,
                tr("Spotify Radio Is Not Available Here"),
                tr("Open Spotify to browse Radio and start a station."),
                app.dark,
            );
            ui.space(spacing::MD);
            if ui
                .add(Button::new(tr("Open Spotify")).icon(Icon::Link))
                .clicked()
            {
                self.send(Message::OpenLink("https://open.spotify.com/".into()));
            }
        } else {
            widgets::empty_state(
                ui,
                tr("Radio Is Not Available"),
                tr("Connect Spotify to listen to personalized stations."),
                app.dark,
            );
        }
    }

    fn draw_blocks(
        &mut self,
        ui: &mut Ui,
        app: &App,
        metrics: Metrics,
        blocks: &[BrowseBlock],
        pages: usize,
    ) -> bool {
        for (index, block) in blocks.iter().enumerate() {
            let index = pages + index;
            match block {
                BrowseBlock::Features(cards) => {
                    self.draw_features(ui, app, metrics, index, cards, 16.0 / 9.0)
                }
                BrowseBlock::Banners(cards) => {
                    self.draw_features(ui, app, metrics, index, cards, 4.0)
                }
                BrowseBlock::Shelf(section) => {
                    self.draw_shelf(ui, app, metrics, index, section, false)
                }
                BrowseBlock::Videos(section) => {
                    self.draw_shelf(ui, app, metrics, index, section, true)
                }
                BrowseBlock::Links(title, links) => {
                    widgets::section_title(ui, title, app.dark);
                    ui.grid(metrics.album_columns().min(4), spacing::MD, |ui, column| {
                        for (label, url) in links
                            .iter()
                            .skip(column)
                            .step_by(metrics.album_columns().min(4))
                        {
                            if ui
                                .add(Button::new(label).icon(Icon::ChevronRight))
                                .clicked()
                            {
                                self.send(Message::OpenLink(url.clone()));
                            }
                        }
                    });
                }
            }
            ui.space(spacing::XL);
        }
        !blocks.is_empty()
    }

    /// A row of wide cards, paged like the shelves.
    fn draw_features(
        &mut self,
        ui: &mut Ui,
        app: &App,
        metrics: Metrics,
        index: usize,
        cards: &[Feature],
        aspect: f32,
    ) {
        let columns = (metrics.album_columns() / 2).max(1);
        let first = app
            .home
            .pages
            .get(&index)
            .copied()
            .unwrap_or(0)
            .min(cards.len().saturating_sub(1));
        if cards.len() > columns {
            ui.horizontal(|ui| self.draw_pager(ui, index, first, cards.len(), columns));
        }
        ui.grid(columns, spacing::XL, |ui, column| {
            if let Some(card) = cards.get(first + column) {
                self.draw_wide_card(ui, app, &card.label, &card.item, aspect);
            }
        });
    }

    fn draw_wide_card(
        &mut self,
        ui: &mut Ui,
        app: &App,
        label: &str,
        item: &HomeItem,
        aspect: f32,
    ) {
        let width = ui.available_width();
        let head = if label.is_empty() { 0.0 } else { 18.0 };
        let height = width / aspect;
        let response = ui.allocate_response(vec2(width, head + height + 52.0), Sense::Click);
        ui.ctx.focusable(response.id);
        ui.ctx.access_label(response.id, &item.title);
        ui.focus_ring(response.id, response.rect, Corner::Radius(rounded::COVER));
        let visible = response.rect.intersects(&ui.clip);
        self.request_card_artwork(visible, item.artwork.as_ref());
        if response.clicked() {
            self.open_home_item(item);
        }
        if !visible {
            return;
        }
        let top = response.rect.min;
        if head > 0.0 {
            widgets::text(
                ui,
                top,
                &widgets::fitted(label, width, 11.0),
                11.0,
                Weight::Semibold,
                colors::secondary(app.dark),
            );
        }
        let area = rect(top.x, top.y + head, width, height);
        match self.listed_artwork(item.artwork.as_ref()) {
            // The picture was asked for in the shape of the card.
            Some(image) => ui.painter().image(
                area,
                Corner::Radius(rounded::COVER),
                image,
                rect(0.0, 0.0, 1.0, 1.0),
                Color::WHITE,
            ),
            None => widgets::cover(ui, area, None, rounded::COVER, app.dark),
        }
        widgets::text(
            ui,
            top + vec2(0.0, head + height + 8.0),
            &widgets::fitted(&item.title, width, 15.0),
            15.0,
            Weight::Semibold,
            colors::label(app.dark),
        );
        widgets::text(
            ui,
            top + vec2(0.0, head + height + 30.0),
            &widgets::fitted(&subtitle(item), width, 14.0),
            14.0,
            Weight::Regular,
            colors::secondary(app.dark),
        );
    }

    /// The two arrows that move a row by one screenful.
    fn draw_pager(&mut self, ui: &mut Ui, index: usize, first: usize, count: usize, step: usize) {
        if widgets::plain_icon(ui, Icon::ChevronLeft).clicked() {
            // From the first page, back goes to the last one.
            let page = first.checked_sub(step).unwrap_or((count - 1) / step * step);
            self.send(Message::HomePage { index, first: page });
        }
        if widgets::plain_icon(ui, Icon::ChevronRight).clicked() {
            let page = if first + step < count {
                first + step
            } else {
                0
            };
            self.send(Message::HomePage { index, first: page });
        }
    }

    fn open_home_item(&self, item: &HomeItem) {
        self.send(match item.kind {
            ItemKind::Playlist => Message::OpenHomePlaylist(item.id.clone()),
            ItemKind::Album => Message::OpenAlbum(item.id.clone()),
            ItemKind::Station => Message::PlayStation(item.id.clone()),
            ItemKind::Radio { .. } => Message::PlayRadio(Box::new(item.clone())),
            ItemKind::Link => Message::OpenLink(item.id.clone()),
        });
    }

    pub(super) fn draw_shelf(
        &mut self,
        ui: &mut Ui,
        app: &App,
        metrics: Metrics,
        index: usize,
        section: &HomeSection,
        videos: bool,
    ) {
        let columns = if section.hero {
            metrics.album_columns().saturating_sub(1).max(2)
        } else {
            metrics.album_columns()
        };
        let songs = section.items.is_empty();
        let (count, step) = if songs {
            (section.tracks.len(), SONG_ROWS)
        } else {
            (section.items.len(), columns)
        };
        let first = app
            .home
            .pages
            .get(&index)
            .copied()
            .unwrap_or(0)
            .min(count.saturating_sub(1));

        ui.horizontal(|ui| {
            widgets::section_title(ui, &section.title, app.dark);
            if count > step {
                self.draw_pager(ui, index, first, count, step);
            }
        });

        if songs {
            let end = (first + SONG_ROWS).min(count);
            self.draw_tracks(ui, &section.tracks[first..end], SONG_ROWS, app);
            return;
        }
        let columns = if videos {
            columns.saturating_sub(1).max(1)
        } else {
            columns
        };
        ui.grid(columns, spacing::XL, |ui, column| {
            if let Some(item) = section.items.get(first + column) {
                if videos {
                    self.draw_wide_card(ui, app, "", item, 16.0 / 9.0);
                } else {
                    self.draw_home_card(ui, app, item);
                }
            }
        });
    }

    fn draw_home_card(&mut self, ui: &mut Ui, app: &App, item: &HomeItem) {
        let image = self.listed_artwork(item.artwork.as_ref());
        let response = widgets::album_card(ui, &item.title, &subtitle(item), image, app.dark);
        let visible = response.rect.intersects(&ui.clip);
        self.request_card_artwork(visible, item.artwork.as_ref());
        if let Some(motion) = item.motion.as_deref().filter(|_| visible) {
            let side = response.rect.width();
            if let Some(frame) = self.motion_cover(ui.ctx, motion, side) {
                let min = response.rect.min;
                let area = rect(min.x, min.y, side, side);
                widgets::cover(ui, area, Some(frame), rounded::COVER, app.dark);
                if response.hovered {
                    let light = Color::white(0.08);
                    ui.painter()
                        .fill(area, Corner::Radius(rounded::COVER), light);
                }
            }
        }
        if response.clicked() {
            self.open_home_item(item);
        }
    }

    /// The user's stations are a local shelf, independent of Apple's Home
    /// response. It is drawn even when Apple returned several shelves.
    pub(super) fn draw_station_shelf(&mut self, ui: &mut Ui, app: &App, metrics: Metrics) {
        let stations = app.stations();
        let columns = metrics.album_columns().max(1);
        let count = stations.len();
        let first = app
            .home
            .pages
            .get(&STATIONS_SHELF_PAGE)
            .copied()
            .unwrap_or(0)
            .min(count.saturating_sub(1));
        ui.horizontal(|ui| {
            widgets::section_title(ui, tr("Stations"), app.dark);
            if ui
                .add(
                    Button::new(if stations.is_empty() {
                        tr("Open")
                    } else {
                        tr("See All")
                    })
                    .icon(Icon::ChevronRight),
                )
                .clicked()
            {
                self.send(Message::Navigate(Screen::Stations));
            }
            if count > columns {
                self.draw_pager(ui, STATIONS_SHELF_PAGE, first, count, columns);
            }
        });
        if !stations.is_empty() {
            ui.grid(columns, spacing::XL, |ui, column| {
                if let Some(station) = stations.get(first + column) {
                    self.station_card(ui, app, station);
                }
            });
        }
        ui.space(spacing::XL);
    }

    /// The complete Stations page, with every saved definition available to
    /// start again after a restart.
    pub(super) fn draw_stations(&mut self, ui: &mut Ui, app: &App, metrics: Metrics) {
        widgets::page_title(
            ui,
            tr("Stations"),
            Some(tr("The stations you create are saved on this device.")),
            app.dark,
        );
        if app.stations().is_empty() {
            widgets::empty_state(
                ui,
                tr("No Saved Stations"),
                tr("Open the menu of a song and choose “Create Station”."),
                app.dark,
            );
            return;
        }
        let columns = metrics.album_columns().max(1);
        for row in app.stations().chunks(columns) {
            ui.grid(columns, spacing::XL, |ui, column| {
                if let Some(station) = row.get(column) {
                    self.station_card(ui, app, station);
                }
            });
            ui.space(spacing::XL);
        }
    }

    fn station_card(
        &mut self,
        ui: &mut Ui,
        app: &App,
        station: &crate::stations::StationDefinition,
    ) {
        let artwork = station.seed.artwork.as_ref();
        let image = self.listed_artwork(artwork);
        let subtitle = if station.seed.artist.is_empty() {
            station.seed.title.clone()
        } else {
            format!("{} · {}", station.seed.title, station.seed.artist)
        };
        let response = widgets::album_card(ui, &station.name, &subtitle, image, app.dark);
        let visible = response.rect.intersects(&ui.clip);
        self.request_card_artwork(visible, artwork);
        if response.clicked() {
            self.send(Message::PlaySavedStation(station.id.clone()));
        }
        if ui
            .add(Button::new(tr("Delete")).icon(Icon::Trash))
            .clicked()
        {
            self.send(Message::DeleteStation(station.id.clone()));
        }
    }
}
