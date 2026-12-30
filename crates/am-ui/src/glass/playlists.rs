//! The playlist overview and the page of one collection of tracks (playlist or
//! artist).

use crate::lang::{fill, tr};
use rust_glass::prelude::*;

use super::album::{description, format_facts, line, Head, Page};
use super::GlassApp;
use crate::collections::local_playlist_row;
use crate::playlist_view::PlaylistSort;
use crate::theme::{colors, rounded, spacing, Metrics};
use crate::widgets;
use crate::{App, Message, Screen};

/// Width from which the cover sits beside the titles instead of above them.
const SIDE_BY_SIDE: f32 = 620.0;
const BUTTONS: f32 = 44.0;
/// Height of the search field and of the order.
const TOOLS: f32 = 40.0;

enum Card<'a> {
    New,
    Local(&'a am_db::Playlist),
    Remote(&'a am_core::Playlist),
}

impl GlassApp {
    pub(super) fn draw_my_playlists(&mut self, ui: &mut Ui, app: &App, metrics: Metrics) {
        widgets::page_title(ui, tr("My Playlists"), None, app.dark);
        widgets::section_title(ui, tr("Created by You"), app.dark);
        let local: Vec<_> = std::iter::once(Card::New)
            .chain(app.local_playlists.iter().map(Card::Local))
            .collect();
        self.playlist_grid(ui, app, &local, metrics);
        if !app.playlists.is_empty() {
            ui.space(spacing::LG);
            let provider = if app.services.catalog.has_spotify() {
                "Spotify"
            } else {
                "Apple Music"
            };
            widgets::section_title(ui, provider, app.dark);
            let remote: Vec<_> = app.playlists.iter().map(Card::Remote).collect();
            self.playlist_grid(ui, app, &remote, metrics);
        }
    }

    fn playlist_grid(&mut self, ui: &mut Ui, app: &App, cards: &[Card<'_>], metrics: Metrics) {
        let columns = metrics.album_columns();
        for row in cards.chunks(columns) {
            ui.grid(columns, spacing::XL, |ui, column| {
                if let Some(card) = row.get(column) {
                    self.playlist_card(ui, app, card);
                }
            });
            ui.space(spacing::XL);
        }
    }

    fn playlist_card(&mut self, ui: &mut Ui, app: &App, card: &Card<'_>) {
        match card {
            Card::New => {
                if new_playlist_card(ui, app.dark).clicked() {
                    self.send(Message::Navigate(Screen::NewPlaylist));
                }
            }
            Card::Local(playlist) => {
                let artwork = app.local_covers.get(&playlist.id);
                let image = self.listed_artwork(artwork);
                let count = track_count(playlist.items.len());
                let response = widgets::album_card(ui, &playlist.name, &count, image, app.dark);
                self.request_card_artwork(response.rect.intersects(&ui.clip), artwork);
                if response.clicked() {
                    self.send(Message::OpenPlaylist(crate::local_playlist_id(playlist.id)));
                }
            }
            Card::Remote(playlist) => {
                let image = self.listed_artwork(playlist.artwork.as_ref());
                let count = playlist.track_count.map(|n| track_count(n as usize));
                let subtitle = count
                    .as_deref()
                    .or(playlist.description.as_deref())
                    .unwrap_or(if app.services.catalog.has_spotify() {
                        "Spotify"
                    } else {
                        "Apple Music"
                    });
                let response = widgets::album_card(ui, &playlist.name, subtitle, image, app.dark);
                self.request_card_artwork(
                    response.rect.intersects(&ui.clip),
                    playlist.artwork.as_ref(),
                );
                if response.clicked() {
                    self.send(Message::OpenPlaylist(playlist.id.0.clone()));
                }
            }
        }
    }

    pub(super) fn draw_detail(&mut self, ui: &mut Ui, app: &App, metrics: Metrics) {
        // Only a playlist can be searched and reordered.
        let playlist = match &app.screen {
            Screen::Playlist(id) => {
                let sort = app.playlist_sort(id);
                let (ordered, shown) = self.playlist_view.arrange(id, &app.detail_tracks, sort);
                Some((id, sort, ordered, shown))
            }
            _ => None,
        };
        // The rows of a playlist in their own order, without a search on, are
        // the ones a drag can move. A local playlist keeps the order in the
        // database; an account playlist saves it on Apple's servers when it
        // is the user's own (`editable`). A sort or a search shows another
        // order than the one stored.
        self.drag_reorder = match playlist.as_ref() {
            Some((id, sort, ..))
                if *sort == PlaylistSort::default()
                    && self.playlist_view.query.trim().is_empty()
                    && (local_playlist_row(id).is_some()
                        || app
                            .detail_playlist
                            .as_ref()
                            .is_some_and(|p| p.id.0 == id.as_str() && p.editable)) =>
            {
                Some((*id).clone())
            }
            _ => None,
        };
        let all = playlist
            .as_ref()
            .map_or(app.detail_tracks.as_slice(), |(_, _, ordered, _)| {
                ordered.as_slice()
            });
        let mut page = None;
        if let Some((id, ..)) = &playlist {
            let head = self.draw_head(ui, app, metrics, &playlist_head(app, id, all));
            page = Some(head);
            super::downloads::draw_playlist_progress(ui, app);
            let about = app.detail_playlist.as_ref();
            if let Some(text) = about.and_then(|p| p.description.as_deref()) {
                description(ui, head, id, &plain_text(text));
            }
        } else {
            self.detail_header(ui, app, metrics, all);
            ui.space(spacing::XL);
        }
        if let (Some((id, sort, ..)), Some(page)) = (&playlist, page) {
            if !app.detail_tracks.is_empty() {
                self.playlist_tools(ui, page, id, *sort);
                ui.space(spacing::MD);
            }
            line(ui, page, 0.0);
        } else {
            widgets::divider(ui);
        }
        ui.space(spacing::SM);
        if app.detail_tracks.is_empty() {
            let (title, subtitle) = if app.detail_loading {
                (
                    tr("Loading songs…"),
                    tr("The first page will appear as soon as it is ready."),
                )
            } else {
                (tr("No Songs"), tr("Add songs with a right-click."))
            };
            widgets::empty_state(ui, title, subtitle, app.dark);
        } else if let Some((_, _, ordered, shown)) = playlist {
            if shown.is_empty() {
                widgets::empty_state(
                    ui,
                    tr("No Results"),
                    tr("Try another title, artist or album."),
                    app.dark,
                );
            } else {
                self.playlist_view.queue = Some(ordered);
                self.draw_tracks(ui, &shown, usize::MAX, app);
                self.playlist_view.queue = None;
            }
        } else {
            self.draw_tracks(ui, &app.detail_tracks, usize::MAX, app);
        }
        if matches!(app.screen, Screen::Playlist(_)) && !app.detail_tracks.is_empty() {
            footer(ui, app);
        }
    }

    /// Search field and order of a playlist, as flat as the buttons above.
    fn playlist_tools(&mut self, ui: &mut Ui, page: Page, id: &str, sort: PlaylistSort) {
        let available = ui.available_width();
        // One line when there is room, or the songs start too far down.
        let one_line = available >= 660.0;
        let height = if one_line {
            TOOLS
        } else {
            TOOLS * 2.0 + spacing::SM
        };
        let area = ui.allocate(vec2(available, height));
        let search = if one_line { 300.0 } else { available };
        let search = rect(area.min.x, area.min.y, search, TOOLS);
        ui.row_in_rect("playlist-search", search, |ui| {
            let usual = std::mem::replace(&mut ui.ctx.theme.control_height, TOOLS);
            let field = ui.add(
                TextEdit::new(&mut self.playlist_view.query)
                    .hint(tr("Search in Playlist"))
                    .search()
                    .flat(Corner::Capsule, page.ink.alpha(0.1))
                    .width(search.width()),
            );
            ui.ctx.theme.control_height = usual;
            self.text_editing |= field.focused;
        });
        let width = if one_line { 318.0 } else { available };
        let picker = rect(area.max.x - width, area.max.y - TOOLS, width, TOOLS);
        let chosen = sort_picker(ui, page, picker, sort);
        if chosen != sort {
            self.send(Message::SetPlaylistSort(id.to_owned(), chosen));
        }
    }

    /// Cover, titles and actions of an artist without a page of their own.
    /// `tracks` is what the buttons play: the collection in the order shown.
    fn detail_header(
        &mut self,
        ui: &mut Ui,
        app: &App,
        metrics: Metrics,
        tracks: &[am_core::Track],
    ) {
        let width = ui.available_width();
        let side = width >= SIDE_BY_SIDE;
        let cover_size = if side {
            232.0
        } else if metrics.compact {
            180.0
        } else {
            200.0
        };
        let height = if side { cover_size } else { cover_size + 168.0 };
        let area = ui.allocate(vec2(width, height));

        let cover = if side {
            rect(area.min.x, area.min.y, cover_size, cover_size)
        } else {
            rect(
                area.center().x - cover_size * 0.5,
                area.min.y,
                cover_size,
                cover_size,
            )
        };
        ui.painter().shadow(
            cover.translate(vec2(0.0, 8.0)),
            Corner::Radius(rounded::COVER),
            24.0,
            Color::rgba(0.0, 0.0, 0.0, 0.18),
        );
        let image = self.large_artwork(app.detail_artwork.as_ref());
        widgets::cover(ui, cover, image, rounded::COVER, app.dark);

        let title = if app.detail_title.is_empty() {
            app.detail_tracks
                .first()
                .map_or(tr("Album"), |track| track.album.as_str())
        } else {
            app.detail_title.as_str()
        };
        let subtitle = match &app.screen {
            Screen::Artist(_) => tr("Artist"),
            _ => app
                .detail_tracks
                .first()
                .map_or("Apple Music", |track| track.artist.as_str()),
        };
        let meta = summary(app).join(" · ");

        let text_left = if side { cover.max.x + 28.0 } else { area.min.x };
        let text_width = area.max.x - text_left;
        let top = if side {
            area.min.y + 56.0
        } else {
            cover.max.y + 20.0
        };
        let lines = [
            (title, 30.0, Weight::Bold, colors::label(app.dark), 0.0),
            (
                subtitle,
                20.0,
                Weight::Regular,
                crate::song_tone::accent(colors::SYSTEM_BLUE),
                42.0,
            ),
            (
                meta.as_str(),
                13.0,
                Weight::Semibold,
                colors::secondary(app.dark),
                72.0,
            ),
        ];
        for (value, size, weight, color, offset) in lines {
            let value = widgets::fitted(value, text_width, size);
            let layout = ui.layout_text(&value, &TextStyle::new(size).weight(weight));
            let x = if side {
                text_left
            } else {
                area.center().x - layout.size.x * 0.5
            };
            ui.painter().text(vec2(x, top + offset), &layout, color);
        }

        let row_width = 150.0 + spacing::MD + 130.0;
        let row_width = row_width.min(width);
        let row_left = if side {
            text_left
        } else {
            area.center().x - row_width * 0.5
        };
        let row = rect(row_left, area.max.y - BUTTONS, row_width, BUTTONS);
        ui.row_in_rect("detail-actions", row, |ui| {
            ui.spacing = spacing::MD;
            ui.add_enabled(!app.detail_tracks.is_empty(), |ui| {
                if ui
                    .add(
                        Button::new(tr("Play"))
                            .icon(Icon::Play)
                            .prominent()
                            .width(150.0),
                    )
                    .clicked()
                {
                    // "Play" plays in order; "Shuffle" is the other button.
                    if app.shuffle {
                        self.send(Message::ToggleShuffle);
                    }
                    self.send(Message::PlayTracks {
                        tracks: tracks.to_vec(),
                        start: 0,
                    });
                }
                if ui
                    .add(
                        Button::new(tr("Shuffle"))
                            .icon(Icon::Flash)
                            .width(130.0)
                            .clear(),
                    )
                    .clicked()
                {
                    self.send(Message::PlayShuffled(tracks.to_vec()));
                }
            });
        });
    }
}

/// What the songs are ordered by. The chosen key carries an arrow, and choosing
/// it again turns the order around.
fn sort_picker(ui: &mut Ui, page: Page, area: Rect, sort: PlaylistSort) -> PlaylistSort {
    let mut chosen = sort;
    let base = ui.make_id("playlist-sort");
    ui.painter()
        .fill(area, Corner::Capsule, page.ink.alpha(0.1));
    let width = area.width() / 3.0;
    let slot = ui
        .ctx
        .animate(base, sort.index() as f32, Tuning::SMOOTH)
        .clamp(0.0, 2.0);
    let thumb = rect(area.min.x + width * slot, area.min.y, width, TOOLS);
    ui.painter()
        .fill(thumb.shrink(3.0), Corner::Capsule, page.ink.alpha(0.18));
    for (index, name) in [tr("Added"), tr("Title"), tr("Artist")]
        .into_iter()
        .enumerate()
    {
        let part = rect(area.min.x + width * index as f32, area.min.y, width, TOOLS);
        let response = ui.interact(base.with(index), part, Sense::Click);
        ui.ctx.focusable(response.id);
        let active = index == sort.index();
        let order = if sort.descending {
            tr("descending")
        } else {
            tr("ascending")
        };
        let label = if active {
            fill("{0}, {1} order: reverse", &[&name, &order])
        } else {
            fill("Sort by {0}", &[&name.to_lowercase()])
        };
        ui.ctx.access_label(response.id, &label);
        if response.hovered {
            ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
            tooltip(ui.ctx, response.id, response.rect, &label);
        }
        let weight = if active {
            Weight::Semibold
        } else {
            Weight::Medium
        };
        let color = if active || response.hovered {
            page.ink
        } else {
            page.soft()
        };
        let layout = ui.layout_text(name, &TextStyle::new(14.0).weight(weight));
        let arrow = if active { 18.0 } else { 0.0 };
        let left = part.center().x - (layout.size.x + arrow) * 0.5;
        let middle = part.center().y;
        ui.painter()
            .text(vec2(left, middle - layout.size.y * 0.5), &layout, color);
        if active {
            let icon = if sort.descending {
                Icon::ChevronDown
            } else {
                Icon::ChevronUp
            };
            let at = vec2(left + layout.size.x + 11.0, middle);
            ui.painter().icon(at, 14.0, icon, color);
        }
        ui.focus_ring(response.id, part.shrink(3.0), Corner::Capsule);
        if response.clicked() {
            if active {
                chosen.descending = !sort.descending;
            } else {
                chosen.key = PlaylistSort::key_at(index);
            }
        }
    }
    chosen
}

pub(super) fn track_count(count: usize) -> String {
    if count == 1 {
        tr("1 song").into()
    } else {
        fill("{0} songs", &[&count])
    }
}

/// Wrapped text across the page.
fn paragraph(ui: &mut Ui, text: &str, color: Color) {
    if text.is_empty() {
        return;
    }
    let width = ui.available_width();
    let layout = ui.layout_text(text, &TextStyle::new(13.0).wrap(width));
    let area = ui.allocate(vec2(width, layout.size.y));
    ui.painter().text(area.min, &layout, color);
    ui.space(spacing::MD);
}

/// Editorial copy without its HTML tags and common entities.
pub(super) fn plain_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        let Some(close) = rest[open..].find('>') else {
            rest = &rest[open..];
            break;
        };
        if rest[open + 1..].starts_with("br") {
            out.push('\n');
        }
        rest = &rest[open + close + 1..];
    }
    out.push_str(rest);
    out.replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .trim()
        .to_string()
}

/// `2024-05-31T10:00:00Z` as "31 May 2024".
pub(super) fn long_date(iso: &str) -> Option<String> {
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    let mut parts = iso.get(..10)?.split('-');
    let year: u32 = parts.next()?.parse().ok()?;
    let month: usize = parts.next()?.parse().ok()?;
    let day: u32 = parts.next()?.parse().ok()?;
    let month = MONTHS.get(month.checked_sub(1)?)?;
    Some(fill("{0} {1} {2}", &[&day, &tr(month), &year]))
}

pub(super) fn length(minutes: u64) -> String {
    let (hours, rest) = (minutes / 60, minutes % 60);
    match hours {
        0 => fill("{0} minutes", &[&rest]),
        1 => fill("1 hour, {0} minutes", &[&rest]),
        _ => fill("{0} hours, {1} minutes", &[&hours, &rest]),
    }
}

/// Date, size and rights, under the last track of a playlist.
fn footer(ui: &mut Ui, app: &App) {
    let about = app.detail_playlist.as_ref();
    let mut lines = Vec::new();
    if let Some(date) = about.and_then(|p| long_date(p.modified.as_deref()?)) {
        lines.push(date);
    }
    // Partial sums would mislead while pages are still arriving.
    if !app.detail_loading {
        let millis: u64 = app
            .detail_tracks
            .iter()
            .filter_map(|track| track.duration_ms)
            .sum();
        lines.push(format!(
            "{}, {}",
            track_count(app.detail_tracks.len()),
            length(millis / 60_000)
        ));
    }
    if let Some(rights) = about.and_then(|p| p.copyright.as_deref()) {
        lines.push(rights.to_string());
    } else if let Some(curator) = about.and_then(|p| p.curator.as_deref()) {
        lines.push(fill("By {0}", &[&curator]));
    }
    ui.space(spacing::MD);
    paragraph(ui, &lines.join("\n"), colors::secondary(app.dark));
}

/// Number of tracks and total length of the open collection.
fn summary(app: &App) -> Vec<String> {
    let loaded = app.detail_tracks.len();
    let mut parts = vec![track_count(loaded)];
    if app.detail_loading {
        if let Some(total) = app.detail_total.filter(|total| *total as usize > loaded) {
            parts = vec![fill("{0} of {1} songs", &[&loaded, &total])];
        }
        parts.push(tr("loading…").into());
        return parts;
    }
    let minutes = app
        .detail_tracks
        .iter()
        .filter_map(|track| track.duration_ms)
        .sum::<u64>()
        / 60_000;
    if minutes > 0 {
        parts.push(fill("{0} min", &[&minutes]));
    }
    parts
}

/// The head of any playlist: of Apple Music, of the account or of this
/// computer.
fn playlist_head<'a>(app: &'a App, id: &'a str, tracks: &'a [am_core::Track]) -> Head<'a> {
    // Editorial playlists of the catalog may have an animation.
    let catalog = id.starts_with("pl.");
    let owned = app.playlists.iter().any(|p| p.id.0 == id);
    let curator = app
        .detail_playlist
        .as_ref()
        .and_then(|p| p.curator.as_deref());
    let written = summary(app).into_iter().map(|text| (None, text));
    Head {
        id,
        motion: catalog.then(|| format!("playlists/{id}")),
        subtitle: curator.unwrap_or(tr("Playlist")),
        artist: None,
        facts: written.chain(format_facts(app)).collect(),
        tracks,
        addable: (catalog && !owned && app.connected()).then_some("playlists"),
        // A playlist of this computer has nothing to download as a whole.
        downloadable: local_playlist_row(id).is_none(),
    }
}

/// The tile that opens the "new playlist" page, sized like the other cards.
fn new_playlist_card(ui: &mut Ui, dark: bool) -> Response {
    let width = ui.available_width();
    let response = ui.allocate_response(vec2(width, width + 62.0), Sense::Click);
    ui.ctx.focusable(response.id);
    ui.ctx.access_label(response.id, tr("New Playlist"));
    let tile = rect(response.rect.min.x, response.rect.min.y, width, width);
    let fill = if response.hovered {
        colors::label(dark).alpha(0.10)
    } else {
        colors::grouped(dark)
    };
    ui.painter()
        .fill(tile, Corner::Radius(rounded::COVER), fill);
    ui.painter().icon(
        tile.center(),
        width * 0.24,
        Icon::Plus,
        crate::song_tone::accent(colors::SYSTEM_BLUE),
    );
    widgets::text(
        ui,
        response.rect.min + vec2(0.0, width + 10.0),
        tr("New Playlist"),
        15.0,
        Weight::Semibold,
        colors::label(dark),
    );
    ui.focus_ring(response.id, tile, Corner::Radius(rounded::COVER));
    response
}

#[cfg(test)]
mod tests {
    #[test]
    fn footer_and_description_text() {
        assert_eq!(
            super::long_date("2024-05-31T10:00:00Z").as_deref(),
            Some("31 May 2024")
        );
        assert_eq!(super::long_date("unknown"), None);
        assert_eq!(super::length(135), "2 hours, 15 minutes");
        assert_eq!(super::plain_text("<b>A &amp; B</b><br/>C"), "A & B\nC");
    }
}
