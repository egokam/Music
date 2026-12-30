//! The page of a catalog artist, laid out as Apple Music does on the iPhone:
//! the portrait melts into a page of its own color under the name, then come
//! the latest release, the top songs and one row per kind of release, the
//! similar artists last.

use crate::lang::{fill, tr};
use am_applemusic::artist::{ArtistCard, ArtistPage, ArtistShelf, CardLink, CardShape, Featured};
use rust_glass::prelude::*;

use super::album::{line, round, Page, ABOVE, BUTTON};
use super::GlassApp;
use crate::collection_menu::CollectionMessage;
use crate::theme::{colors, rounded, spacing, Metrics};
use crate::widgets;
use crate::{App, Message};

/// Top songs stacked in one column.
const SONG_ROWS: usize = 5;
const SONG_HEIGHT: f32 = 60.0;
/// Where the titles of the songs start, after the covers.
const SONG_TITLES: f32 = 62.0;
/// Share of the portrait above the name, which covers its last part.
const NAME_AT: f32 = 0.78;
const PLAY: f32 = 72.0;

fn open(link: &CardLink) -> Message {
    match link {
        CardLink::Album(id) => Message::OpenAlbum(id.clone()),
        CardLink::Playlist(id) => Message::OpenPlaylist(id.clone()),
        CardLink::Artist { id, name } => Message::OpenArtistPage {
            id: id.clone(),
            name: name.clone(),
        },
        CardLink::Web(url) => Message::OpenLink(url.clone()),
    }
}

/// A block of text on as many lines as it needs.
fn paragraph(ui: &mut Ui, text: &str, size: f32, color: Color) {
    let width = ui.available_width();
    let layout = ui.layout_text(text, &TextStyle::new(size).wrap(width));
    let area = ui.allocate(vec2(width, layout.size.y));
    ui.painter().text(area.min, &layout, color);
}

impl GlassApp {
    pub(super) fn draw_artist(&mut self, ui: &mut Ui, app: &App, metrics: Metrics, name: &str) {
        let Some(page) = app.artists.pages.get(name) else {
            return;
        };
        let colors = self.draw_artist_head(ui, app, metrics, page);
        if app.artists.info.as_deref() == Some(page.name.as_str()) {
            draw_artist_info(ui, app, page);
            ui.space(spacing::LG);
        }
        if let Some(featured) = &page.featured {
            ui.space(spacing::SM);
            // Only with an account is there a library to add to.
            let account = page.favourite.is_some();
            self.draw_featured(ui, app, colors, featured, account);
            ui.space(spacing::LG);
        }
        self.draw_top_songs(ui, app, colors, name, page);

        for (index, shelf) in page.shelves.iter().enumerate() {
            ui.space(spacing::XL);
            // Row 0 is the top songs.
            self.draw_artist_shelf(ui, app, metrics, name, index + 1, shelf);
        }
    }

    /// The portrait melting into the page, with the name and the buttons.
    fn draw_artist_head(
        &mut self,
        ui: &mut Ui,
        app: &App,
        metrics: Metrics,
        artist: &ArtistPage,
    ) -> Page {
        let artwork = artist.portrait.as_ref();
        let (page, loaded) = self.page_colors(app, artwork);
        let width = ui.available_width();
        let origin = ui.next_pos();
        let middle = origin.x + width * 0.5;
        let motion = artist.animated.then(|| format!("artists/{}", artist.id));
        let side = self.album_backdrop(
            ui,
            metrics,
            &artist.id,
            motion.as_deref(),
            artwork,
            loaded,
            page,
            middle,
            false,
        );
        self.page_back(ui, app, page, origin);

        // In a narrow window the corner belongs to the account.
        let corner = if metrics.sidebar { 0.0 } else { 56.0 };
        let wide = 2.0 * BUTTON + spacing::SM;
        let row = rect(origin.x + width - corner - wide, origin.y, wide, BUTTON);
        ui.row_in_rect("artist-corner", row, |ui| {
            ui.spacing = spacing::SM;
            if let Some(url) = &artist.url {
                let share = round(ui, page, tr("Share"));
                ui.painter()
                    .icon(share.rect.center(), 21.0, Icon::Share, page.ink);
                if share.clicked() {
                    share_link(ui, url);
                }
            } else {
                ui.allocate(vec2(BUTTON, BUTTON));
            }
            let more = round(ui, page, tr("More Options"));
            ui.painter()
                .icon(more.rect.center(), 22.0, Icon::Ellipsis, page.ink);
            self.artist_menu(ui, &more, artist);
        });

        let mut y = origin.y - ABOVE + side * NAME_AT;
        let size = if width < 560.0 { 36.0 } else { 52.0 };
        let name = widgets::fitted(&artist.name, width, size);
        let layout = ui.layout_text(&name, &TextStyle::new(size).weight(Weight::Bold));
        let at = vec2(middle - layout.size.x * 0.5, y);
        ui.painter().text(at, &layout, page.ink);
        y += layout.size.y + spacing::MD;

        self.artist_buttons(ui, app, page, artist, middle, y);
        y += PLAY;
        ui.allocate(vec2(width, y - origin.y));
        ui.space(spacing::LG);
        page
    }

    fn artist_buttons(
        &mut self,
        ui: &mut Ui,
        app: &App,
        page: Page,
        artist: &ArtistPage,
        middle: f32,
        y: f32,
    ) {
        const GAP: f32 = 24.0;
        let small = y + (PLAY - BUTTON) * 0.5;
        // "Play" stays in the middle, with or without the star.
        let info = rect(middle - PLAY * 0.5 - GAP - BUTTON, small, BUTTON, BUTTON);
        let info = ui.row_in_rect("artist-info", info, |ui| round(ui, page, tr("Info")));
        let letter = ui.layout_text("i", &TextStyle::new(23.0).weight(Weight::Bold));
        ui.painter()
            .text(info.rect.center() - letter.size * 0.5, &letter, page.ink);
        if info.clicked() {
            self.send(Message::ArtistInfo(artist.name.clone()));
        }

        let play = rect(middle - PLAY * 0.5, y, PLAY, PLAY);
        ui.row_in_rect("artist-play", play, |ui| {
            ui.add_enabled(!artist.top.is_empty(), |ui| {
                let play = ui.allocate_response(vec2(PLAY, PLAY), Sense::Click);
                ui.ctx.focusable(play.id);
                ui.ctx.access_label(play.id, tr("Play"));
                if play.hovered {
                    ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
                }
                let hover = ui
                    .ctx
                    .animate_bool(play.id.with("hover"), play.hovered, Tuning::SNAP);
                let held = ui
                    .ctx
                    .animate_bool(play.id.with("held"), play.held, Tuning::PRESS);
                ui.painter().fill(
                    play.rect.shrink(held * 3.0),
                    Corner::Capsule,
                    page.ink.alpha(1.0 - 0.12 * hover),
                );
                ui.painter()
                    .icon(play.rect.center(), 32.0, Icon::Play, page.paper);
                ui.focus_ring(play.id, play.rect, Corner::Capsule);
                if play.clicked() {
                    if app.shuffle {
                        self.send(Message::ToggleShuffle);
                    }
                    self.send(Message::PlayTracks {
                        tracks: artist.top.clone(),
                        start: 0,
                    });
                }
            });
        });

        if let Some(favourite) = artist.favourite {
            let star = rect(middle + PLAY * 0.5 + GAP, small, BUTTON, BUTTON);
            let (name, icon) = favourite_action(favourite);
            let star = ui.row_in_rect("artist-star", star, |ui| round(ui, page, name));
            ui.painter().icon(star.rect.center(), 23.0, icon, page.ink);
            if star.clicked() {
                self.send(Message::ToggleFavouriteArtist(artist.name.clone()));
            }
        }
    }

    fn artist_menu(&mut self, ui: &mut Ui, target: &Response, artist: &ArtistPage) {
        let menu = target.id.with("ctx");
        let mut target = *target;
        target.secondary_clicked |= target.clicked;
        context_menu(ui.ctx, &target, 300.0, |ui| {
            let item = |ui: &mut Ui, label: &str, icon: Icon| {
                let clicked = ui.add(MenuItem::new(label).icon(icon)).clicked();
                if clicked {
                    ui.ctx.set_popup(menu, false);
                }
                clicked
            };
            ui.add_enabled(!artist.top.is_empty(), |ui| {
                if item(ui, tr("Play Shuffled"), Icon::Play) {
                    self.send(Message::PlayShuffled(artist.top.clone()));
                }
                if item(ui, tr("Play Next"), Icon::Forward) {
                    self.send(Message::Collection(CollectionMessage::QueueNext(
                        artist.top.clone(),
                    )));
                }
                if item(ui, tr("Add to Queue"), Icon::Layers) {
                    self.send(Message::QueueAdd(artist.top.clone()));
                }
            });
            if let Some(favourite) = artist.favourite {
                let (name, icon) = favourite_action(favourite);
                if item(ui, name, icon) {
                    self.send(Message::ToggleFavouriteArtist(artist.name.clone()));
                }
            }
            if let Some(url) = &artist.url {
                if item(ui, tr("Share"), Icon::Share) {
                    share_link(ui, url);
                }
            }
        });
    }

    /// The latest release, on a card of its own.
    fn draw_featured(
        &mut self,
        ui: &mut Ui,
        app: &App,
        page: Page,
        featured: &Featured,
        account: bool,
    ) {
        const INSET: f32 = 14.0;
        const ART: f32 = 104.0;
        let width = ui.available_width();
        let response = ui.allocate_response(vec2(width, ART + 2.0 * INSET), Sense::Click);
        ui.ctx.focusable(response.id);
        ui.ctx.access_label(response.id, &featured.card.title);
        if response.hovered {
            ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
        }
        let area = response.rect;
        let corner = Corner::Radius(rounded::TILE);
        let hover = ui
            .ctx
            .animate_bool(response.id.with("hover"), response.hovered, Tuning::SNAP);
        // A pale rim around the fill, as on the iPhone.
        ui.painter().fill(area, corner, page.ink.alpha(0.1));
        ui.painter().fill(
            area.shrink(1.0),
            Corner::Radius(rounded::TILE - 1.0),
            page.paper.alpha(0.6),
        );
        ui.painter()
            .fill(area, corner, page.ink.alpha(0.06 + 0.04 * hover));

        let art = rect(area.min.x + INSET, area.min.y + INSET, ART, ART);
        let image = self.listed_artwork(featured.card.artwork.as_ref());
        widgets::cover(ui, art, image, rounded::COVER, app.dark);
        self.request_card_artwork(area.intersects(&ui.clip), featured.card.artwork.as_ref());

        let left = art.max.x + spacing::LG;
        let mut right = area.max.x - spacing::LG;
        let mut opened = response.clicked();
        if let (CardLink::Album(id), true) = (&featured.card.link, account) {
            let added = app.added_to_library(id);
            let (name, icon) = if added {
                (tr("Added to the library"), Icon::Check)
            } else {
                (tr("Add to Library"), Icon::Plus)
            };
            let at = rect(
                right - BUTTON,
                area.center().y - BUTTON * 0.5,
                BUTTON,
                BUTTON,
            );
            let add = ui.row_in_rect("release-add", at, |ui| round(ui, page, name));
            ui.painter().icon(add.rect.center(), 21.0, icon, page.ink);
            if add.clicked() {
                opened = false;
                if !added {
                    self.send(Message::Collection(CollectionMessage::AddToLibrary {
                        kind: "albums",
                        id: id.clone(),
                    }));
                }
            }
            right = at.min.x - spacing::MD;
        }
        let room = (right - left - spacing::SM).max(40.0);
        let date = super::playlists::long_date(&featured.date);
        let date = date.unwrap_or_else(|| featured.date.clone());
        let tracks = match featured.tracks {
            Some(1) => tr("1 song").to_string(),
            Some(count) => fill("{0} songs", &[&count]),
            None => String::new(),
        };
        let lines = [
            (&date, 14.0, Weight::Regular, page.soft(), -34.0),
            (
                &featured.card.title,
                18.0,
                Weight::Semibold,
                page.ink,
                -13.0,
            ),
            (&tracks, 14.0, Weight::Regular, page.soft(), 15.0),
        ];
        for (value, size, weight, color, top) in lines {
            let value = widgets::fitted(value, room, size);
            let at = vec2(left, area.center().y + top);
            widgets::text(ui, at, &value, size, weight, color);
        }
        ui.focus_ring(response.id, area, corner);
        if opened {
            self.send(open(&featured.card.link));
        }
    }

    /// The title of a row with its arrows. Returns the first card to draw.
    #[allow(clippy::too_many_arguments)]
    fn artist_row_header(
        &mut self,
        ui: &mut Ui,
        app: &App,
        artist: &str,
        row: usize,
        title: &str,
        count: usize,
        step: usize,
    ) -> usize {
        let first = app
            .artists
            .first
            .get(&(artist.to_string(), row))
            .copied()
            .unwrap_or(0)
            .min(count.saturating_sub(1));
        let page = |first| Message::ArtistRow {
            artist: artist.to_string(),
            row,
            first,
        };
        ui.horizontal(|ui| {
            widgets::section_title(ui, title, app.dark);
            if count > step {
                if widgets::plain_icon(ui, Icon::ChevronLeft).clicked() {
                    // From the first page, back goes to the last one.
                    let back = first.checked_sub(step);
                    self.send(page(back.unwrap_or((count - 1) / step * step)));
                }
                if widgets::plain_icon(ui, Icon::ChevronRight).clicked() {
                    let next = if first + step < count {
                        first + step
                    } else {
                        0
                    };
                    self.send(page(next));
                }
            }
        });
        first
    }

    fn draw_top_songs(
        &mut self,
        ui: &mut Ui,
        app: &App,
        colors: Page,
        artist: &str,
        page: &ArtistPage,
    ) {
        if page.top.is_empty() {
            return;
        }
        let columns = if ui.available_width() >= 760.0 { 2 } else { 1 };
        let step = columns * SONG_ROWS;
        let first =
            self.artist_row_header(ui, app, artist, 0, tr("Top Songs"), page.top.len(), step);
        ui.grid(columns, spacing::XL, |ui, column| {
            let spacing = std::mem::replace(&mut ui.spacing, 0.0);
            let start = first + column * SONG_ROWS;
            let end = (start + SONG_ROWS).min(page.top.len());
            for index in start..end {
                self.draw_top_song(ui, app, colors, page, index);
                if index + 1 < end {
                    line(ui, colors, SONG_TITLES);
                }
            }
            ui.spacing = spacing;
        });
    }

    fn draw_top_song(
        &mut self,
        ui: &mut Ui,
        app: &App,
        colors: Page,
        page: &ArtistPage,
        index: usize,
    ) {
        let track = &page.top[index];
        let width = ui.available_width();
        let mut row = ui.allocate_response(vec2(width, SONG_HEIGHT), Sense::Click);
        ui.ctx.focusable(row.id);
        ui.ctx.access_label(row.id, &track.title);
        let menu_open = ui.ctx.popup_open(row.id.with("ctx"));
        if row.hovered || menu_open {
            ui.painter().fill(
                row.rect.expand2(vec2(8.0, 0.0)),
                Corner::Radius(10.0),
                colors.ink.alpha(0.07),
            );
        }
        ui.focus_ring(row.id, row.rect, Corner::Radius(10.0));
        let min = row.rect.min;
        let art = rect(min.x, min.y + 6.0, 48.0, 48.0);
        let image = self.listed_artwork(track.artwork.as_ref());
        widgets::cover(ui, art, image, rounded::SMALL_COVER, app.dark);
        let visible = row.rect.intersects(&ui.clip);
        self.request_visible_artwork(visible, track.artwork.as_ref());
        let active = app.now.as_ref().is_some_and(|now| now.id == track.id);
        if active {
            let playing = app.transport == am_audio::Transport::Playing;
            widgets::playing_cover(ui, art, playing);
        }

        let dots = rect(
            row.rect.max.x - 36.0,
            row.rect.center().y - 18.0,
            36.0,
            36.0,
        );
        let more = ui.interact(row.id.with("more"), dots, Sense::Click);
        ui.ctx.focusable(more.id);
        ui.ctx
            .access_label(more.id, fill("Options for {0}", &[&track.title]));
        if more.hovered {
            ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
            ui.painter()
                .fill(dots, Corner::Capsule, colors.ink.alpha(0.12));
        }
        ui.focus_ring(more.id, dots, Corner::Capsule);
        ui.painter()
            .icon(dots.center(), 19.0, Icon::Ellipsis, colors.ink.alpha(0.8));

        let left = min.x + SONG_TITLES;
        let room = (dots.min.x - 10.0 - left).max(40.0);
        let badge = if track.info.explicit { 18.0 } else { 0.0 };
        let title = widgets::fitted(&track.title, room - badge, 16.0);
        let weight = if active {
            Weight::Semibold
        } else {
            Weight::Regular
        };
        let layout = ui.layout_text(&title, &TextStyle::new(16.0).weight(weight));
        ui.painter()
            .text(vec2(left, min.y + 10.0), &layout, colors.ink);
        if track.info.explicit {
            let middle = min.y + 10.0 + layout.size.y * 0.5;
            let at = vec2(left + layout.size.x + 7.0, middle - 5.5);
            crate::glyphs::EXPLICIT.draw(ui, at, 11.0, colors.soft());
        }
        let year = page.top_years.get(index).map_or("", String::as_str);
        let subtitle = if year.is_empty() {
            track.album.clone()
        } else {
            format!("{} · {year}", track.album)
        };
        widgets::text(
            ui,
            vec2(left, min.y + 33.0),
            &widgets::fitted(&subtitle, room, 13.0),
            13.0,
            Weight::Regular,
            colors.soft(),
        );

        if row.clicked() {
            self.send(Message::PlayTracks {
                tracks: page.top.clone(),
                start: index,
            });
        }
        // The dots open the same menu as the secondary button.
        row.secondary_clicked |= more.clicked() || more.secondary_clicked;
        if visible || menu_open {
            self.track_menu(ui, &row, track, app);
        }
    }

    fn draw_artist_shelf(
        &mut self,
        ui: &mut Ui,
        app: &App,
        metrics: Metrics,
        artist: &str,
        row: usize,
        shelf: &ArtistShelf,
    ) {
        let albums = metrics.album_columns();
        let columns = match shelf.shape {
            CardShape::Cover => albums,
            CardShape::Video => albums.saturating_sub(1).max(2),
            CardShape::Circle => albums + 1,
        };
        let count = shelf.cards.len();
        let title = crate::lang::known(shelf.title.clone());
        let first = self.artist_row_header(ui, app, artist, row, &title, count, columns);
        ui.grid(columns, spacing::XL, |ui, column| {
            let Some(card) = shelf.cards.get(first + column) else {
                return;
            };
            match shelf.shape {
                CardShape::Cover => self.draw_cover_card(ui, app, card),
                shape => self.draw_shaped_card(ui, app, card, shape),
            }
        });
    }

    fn draw_cover_card(&mut self, ui: &mut Ui, app: &App, card: &ArtistCard) {
        let image = self.listed_artwork(card.artwork.as_ref());
        let response = widgets::album_card(ui, &card.title, &card.subtitle, image, app.dark);
        let visible = response.rect.intersects(&ui.clip);
        self.request_card_artwork(visible, card.artwork.as_ref());
        if response.clicked() {
            self.send(open(&card.link));
        }
    }

    /// A 16:9 video still, or the round portrait of an artist.
    fn draw_shaped_card(&mut self, ui: &mut Ui, app: &App, card: &ArtistCard, shape: CardShape) {
        let width = ui.available_width();
        let round = shape == CardShape::Circle;
        let picture = if round { width } else { width * 9.0 / 16.0 };
        let below = if round { 36.0 } else { 52.0 };
        let response = ui.allocate_response(vec2(width, picture + below), Sense::Click);
        ui.ctx.focusable(response.id);
        ui.ctx.access_label(response.id, &card.title);
        if response.hovered {
            ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
        }
        let area = rect(response.rect.min.x, response.rect.min.y, width, picture);
        let image = self.listed_artwork(card.artwork.as_ref());
        self.request_card_artwork(response.rect.intersects(&ui.clip), card.artwork.as_ref());
        let corner = if round {
            Corner::Capsule
        } else {
            Corner::Radius(rounded::COVER)
        };
        match image {
            // The still already has the shape of its frame.
            Some(image) => {
                let uv = rect(0.0, 0.0, 1.0, 1.0);
                ui.painter().image(area, corner, image, uv, Color::WHITE);
            }
            None => ui.painter().fill(area, corner, colors::grouped(app.dark)),
        }
        let title = widgets::fitted(&card.title, width, 14.0);
        let layout = ui.layout_text(&title, &TextStyle::new(14.0).weight(Weight::Medium));
        let indent = if round {
            ((width - layout.size.x) * 0.5).max(0.0)
        } else {
            0.0
        };
        ui.painter().text(
            response.rect.min + vec2(indent, picture + 10.0),
            &layout,
            colors::label(app.dark),
        );
        if !round {
            widgets::text(
                ui,
                response.rect.min + vec2(0.0, picture + 32.0),
                &card.subtitle,
                13.0,
                Weight::Regular,
                colors::secondary(app.dark),
            );
        }
        ui.focus_ring(response.id, area, corner);
        if response.clicked() {
            self.send(open(&card.link));
        }
    }
}

fn favourite_action(favourite: bool) -> (&'static str, Icon) {
    if favourite {
        (tr("Remove from Favourites"), Icon::Star)
    } else {
        (tr("Add to Favourites"), Icon::StarOutline)
    }
}

fn share_link(ui: &mut Ui, url: &str) {
    ui.ctx.copy_text(url.to_string());
    ui.ctx.toast(Some(Icon::Check), tr("Link copied"));
}

fn draw_artist_info(ui: &mut Ui, app: &App, page: &ArtistPage) {
    widgets::section_title(ui, &fill("About {0}", &[&page.name]), app.dark);
    if let Some(bio) = &page.bio {
        paragraph(ui, bio, 14.0, colors::label(app.dark));
        ui.space(spacing::MD);
    }
    let facts = [
        (tr("From"), &page.origin),
        (tr("Born"), &page.born),
        (tr("Genre"), &page.genre),
    ];
    for (label, value) in facts {
        if let Some(value) = value {
            paragraph(
                ui,
                &format!("{label}: {value}"),
                13.0,
                colors::secondary(app.dark),
            );
        }
    }
}
