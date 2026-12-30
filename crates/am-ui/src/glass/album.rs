//! The page of an album, laid out as Apple Music does on the iPhone: the cover
//! melts into a page of its own color, with the facts, the buttons and the
//! numbered songs below it. Every playlist opens with the same head.

use crate::lang::{fill, tr};
use am_applemusic::home::HomeSection;
use am_core::AudioBadge;
use rust_glass::paint::Feather;
use rust_glass::prelude::*;

use super::playlists::{length, long_date, plain_text, track_count};
use super::{icons, GlassApp};
use crate::chrome::TITLE_BAR;
use crate::collection_menu::CollectionMessage;
use crate::theme::{colors, spacing, Metrics, SIDEBAR_WIDTH};
use crate::widgets;
use crate::{glyphs, App, Message};

/// Distance of the page from the top of the window, which the cover reaches.
pub(super) const ABOVE: f32 = TITLE_BAR + spacing::SM;
/// Where the page of the videos is kept, among those of the shelves.
const VIDEOS_SHELF_PAGE: usize = usize::MAX - 2;
/// Share of the cover after which nothing of it is left.
const MELTED: f32 = 0.92;
/// How the sides of the cover go out of focus: the radius, where it starts and
/// the distance it takes to set in, as shares of the side of the cover.
const SOFTENING: [(f32, f32, f32); 3] = [(0.008, 0.0, 0.1), (0.022, 0.06, 0.25), (0.05, 0.2, 0.5)];
/// The edge of a cover its sides grow from, as a share of it: titles and logos
/// keep further in.
const STRIP: f32 = 0.02;
/// What is left out all around a cover: many have a pale line on their edge,
/// which its sides would double.
const TRIM: f32 = 0.006;
pub(super) const BUTTON: f32 = 48.0;
const PLAY_WIDTH: f32 = 168.0;
/// Rows with the artist under the title, and without.
const TALL_ROW: f32 = 58.0;
const SHORT_ROW: f32 = 46.0;
/// Where the titles start, after the numbers.
const TITLES: f32 = 44.0;
const META: f32 = 13.0;

/// The two colors of the page: what is written, and what it is written on.
#[derive(Clone, Copy)]
pub(super) struct Page {
    pub ink: Color,
    pub paper: Color,
}

/// A mark, for the formats, and a text.
type Fact = (Option<&'static glyphs::Glyph>, String);

/// What the head of an album and of a playlist do not share.
pub(super) struct Head<'a> {
    pub id: &'a str,
    /// The key of the animated cover, if the catalog may have one.
    pub motion: Option<String>,
    pub subtitle: &'a str,
    /// The subtitle opens the page of the artist of this song.
    pub artist: Option<&'a am_core::Track>,
    pub facts: Vec<Fact>,
    /// What the buttons play, in the order shown.
    pub tracks: &'a [am_core::Track],
    /// How Apple calls it, when it can enter the library.
    pub addable: Option<&'static str>,
    pub downloadable: bool,
}

impl Page {
    pub(super) fn soft(&self) -> Color {
        self.ink.alpha(0.62)
    }
}

fn centered(
    ui: &mut Ui,
    middle: f32,
    top: f32,
    text: &str,
    style: TextStyle,
    color: Color,
) -> Vec2 {
    let layout = ui.layout_text(text, &style.align(rust_glass::text::TextAlign::Center));
    let width = style.wrap.unwrap_or(layout.size.x);
    ui.painter()
        .text(vec2(middle - width * 0.5, top), &layout, color);
    layout.size
}

/// A round button of the page. The caller draws what is inside.
pub(super) fn round(ui: &mut Ui, page: Page, name: &str) -> Response {
    let response = ui.allocate_response(vec2(BUTTON, BUTTON), Sense::Click);
    ui.ctx.focusable(response.id);
    ui.ctx.access_label(response.id, name);
    if response.hovered {
        ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
        tooltip(ui.ctx, response.id, response.rect, name);
    }
    let hover = ui
        .ctx
        .animate_bool(response.id.with("hover"), response.hovered, Tuning::SNAP);
    let held = ui
        .ctx
        .animate_bool(response.id.with("held"), response.held, Tuning::PRESS);
    ui.painter().fill(
        response.rect.shrink(held * 2.0),
        Corner::Capsule,
        page.ink.alpha(0.12 + 0.08 * hover),
    );
    ui.focus_ring(response.id, response.rect, Corner::Capsule);
    response
}

fn play_button(ui: &mut Ui, page: Page) -> Response {
    let response = ui.allocate_response(vec2(PLAY_WIDTH, BUTTON), Sense::Click);
    ui.ctx.focusable(response.id);
    ui.ctx.access_label(response.id, tr("Play"));
    if response.hovered {
        ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
    }
    let hover = ui
        .ctx
        .animate_bool(response.id.with("hover"), response.hovered, Tuning::SNAP);
    let held = ui
        .ctx
        .animate_bool(response.id.with("held"), response.held, Tuning::PRESS);
    ui.painter().fill(
        response.rect.shrink(held * 2.0),
        Corner::Capsule,
        page.ink.alpha(1.0 - 0.12 * hover),
    );
    let label = ui.layout_text(tr("Play"), &TextStyle::new(17.0).weight(Weight::Semibold));
    let left = response.rect.center().x - (label.size.x + 26.0) * 0.5;
    let middle = response.rect.center().y;
    ui.painter()
        .icon(vec2(left + 9.0, middle), 20.0, Icon::Play, page.paper);
    ui.painter().text(
        vec2(left + 26.0, middle - label.size.y * 0.5),
        &label,
        page.paper,
    );
    ui.focus_ring(response.id, response.rect, Corner::Capsule);
    response
}

impl GlassApp {
    pub(super) fn draw_album(&mut self, ui: &mut Ui, app: &App, metrics: Metrics, id: &str) {
        let album = app.detail_album.as_ref();
        // Only an album of the catalog has an animation or enters the library.
        let catalog = id.bytes().all(|b| b.is_ascii_digit());
        let head = Head {
            id,
            motion: catalog.then(|| format!("albums/{id}")),
            subtitle: album.map_or("", |album| album.artist.as_str()),
            artist: album_artist_track(app),
            facts: album_facts(app),
            tracks: &app.detail_tracks,
            addable: (catalog && app.connected()).then_some("albums"),
            downloadable: false,
        };
        let page = self.draw_head(ui, app, metrics, &head);

        if let Some(text) = album.and_then(|album| album.about.description.as_deref()) {
            description(ui, page, id, &plain_text(text));
        }
        if app.detail_tracks.is_empty() {
            let (title, subtitle) = if app.detail_loading {
                (
                    tr("Loading songs…"),
                    tr("They will appear as soon as they are ready."),
                )
            } else {
                (tr("No Songs"), tr("This album has no songs to show."))
            };
            widgets::empty_state(ui, title, subtitle, app.dark);
            return;
        }
        self.album_tracks(ui, app, page);
        album_footer(ui, app, page);
        self.album_videos(ui, app, metrics, id);
    }

    /// The videos of the songs of the album, paged like the shelves of the Home.
    fn album_videos(&mut self, ui: &mut Ui, app: &App, metrics: Metrics, id: &str) {
        let videos = app.album_videos(id);
        if videos.is_empty() {
            return;
        }
        ui.space(spacing::XL);
        let section = HomeSection {
            title: tr("Music videos").to_string(),
            items: videos.to_vec(),
            ..Default::default()
        };
        self.draw_shelf(ui, app, metrics, VIDEOS_SHELF_PAGE, &section, true);
    }

    /// The cover melting into the page, then title, facts and buttons.
    pub(super) fn draw_head(
        &mut self,
        ui: &mut Ui,
        app: &App,
        metrics: Metrics,
        head: &Head<'_>,
    ) -> Page {
        let artwork = app.page_artwork();
        let (page, loaded) = self.page_colors(app, artwork);

        let width = ui.available_width();
        let origin = ui.next_pos();
        let middle = origin.x + width * 0.5;
        let side = self.album_backdrop(
            ui,
            metrics,
            head.id,
            head.motion.as_deref(),
            artwork,
            loaded,
            page,
            middle,
            app.detail_loading,
        );

        self.page_back(ui, app, page, origin);

        // Title, artist and facts start where the cover is gone.
        let mut y = origin.y - ABOVE + side * MELTED;
        let text_width = width.min(620.0);
        if !app.detail_title.is_empty() {
            let title = TextStyle::new(28.0).weight(Weight::Bold).wrap(text_width);
            y += centered(ui, middle, y, &app.detail_title, title, page.ink).y + 4.0;
            let subtitle = widgets::fitted(head.subtitle, text_width, 20.0);
            self.album_artist(ui, head.artist, page, middle, y, &subtitle);
            y += 32.0;
            draw_facts(ui, page, middle, y, &head.facts);
            y += 34.0;
            self.album_buttons(ui, app, page, middle, y, head);
            y += BUTTON;
        }
        ui.allocate(vec2(width, y - origin.y));
        ui.space(spacing::LG);
        page
    }

    /// The colors of the page of `artwork`, and whether it has arrived.
    pub(super) fn page_colors(
        &self,
        app: &App,
        artwork: Option<&am_core::Artwork>,
    ) -> (Page, bool) {
        let cover = artwork.and_then(|artwork| self.cover(artwork));
        let paper = cover
            .and_then(|cover| cover.color)
            .map_or(colors::canvas(app.dark), |color| {
                crate::song_tone::paper(color, app.dark)
            });
        let ink = if app.dark { Color::WHITE } else { Color::BLACK };
        (Page { ink, paper }, cover.is_some())
    }

    pub(super) fn page_back(&self, ui: &mut Ui, app: &App, page: Page, origin: Vec2) {
        if app.can_go_back() {
            let row = rect(origin.x, origin.y, BUTTON, BUTTON);
            let back = ui.row_in_rect("album-back", row, |ui| round(ui, page, tr("Back")));
            ui.painter()
                .icon(back.rect.center(), 22.0, Icon::ChevronLeft, page.ink);
            if back.clicked() {
                self.send(Message::Back);
            }
        }
    }

    /// Paints the page behind the content and the cover fading into it. It
    /// returns how tall the cover is, from the top of the window.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn album_backdrop(
        &mut self,
        ui: &mut Ui,
        metrics: Metrics,
        id: &str,
        motion: Option<&str>,
        artwork: Option<&am_core::Artwork>,
        loaded: bool,
        page: Page,
        middle: f32,
        loading: bool,
    ) -> f32 {
        let screen = ui.ctx.screen;
        let left = if metrics.sidebar { SIDEBAR_WIDTH } else { 0.0 };
        let width = screen.width() - left;
        let side = width.min((screen.height() * 0.55).clamp(280.0, 520.0));
        let top = ui.next_pos().y - ABOVE;

        // Out of sight the animation is not asked for, which stops it.
        let image = motion
            .filter(|_| top + side > 0.0)
            .and_then(|key| self.motion_cover(ui.ctx, key, side))
            .or_else(|| self.large_artwork(artwork));
        let shown = ui
            .ctx
            .animate_bool(Id::new(("album-page", id)), loaded, Tuning::new(0.5, 1.0))
            .clamp(0.0, 1.0);

        let whole = rect(TRIM, TRIM, 1.0 - 2.0 * TRIM, 1.0 - 2.0 * TRIM);
        let density = ui.ctx.pixels_per_point.max(0.5);
        // The background layer, so the page also runs below the title bar.
        let mut painter = ui.ctx.background();
        painter.fill(
            rect(left, 0.0, width, screen.height()),
            Corner::Radius(0.0),
            page.paper.alpha(shown),
        );
        let spare = (width - side).max(0.0);
        if let Some(image) = image {
            let x = if spare > 1.0 {
                middle - side * 0.5
            } else {
                left
            };
            let end = left + width;
            // Whole pixels: an edge between two would show as a line.
            let snap = |value: f32| (value * density).round() / density;
            let x = snap(x);
            let side = snap(side);
            // The pieces at the sides stop at the sidebar.
            let page_area = rect(left, top, width, side);
            let inside = painter.add_mask(page_area, 0.0, false, Feather::default());
            let mut draw = |area: Rect, uv: Rect| {
                painter.with_mask(inside, |p| {
                    p.image(area, 0.0, image, uv, Color::white(shown))
                });
            };
            draw(rect(x, top, side, side), whole);
            // On a wide window the cover goes on at its sides. They grow
            // from the strip along its edge, where nothing is written:
            // back and forth, wider each time, so no seam shows.
            for before in [true, false] {
                let limit = if before { x - left } else { end - x - side };
                let (mut from, mut wide, mut back) = (0.0, snap(STRIP * side * 3.0), true);
                while from < limit {
                    let at = if before {
                        x - from - wide
                    } else {
                        x + side + from
                    };
                    // The strip from its outer end to its inner one.
                    let (outer, inner) = if before {
                        (TRIM, STRIP)
                    } else {
                        (1.0 - TRIM, 1.0 - STRIP)
                    };
                    // Along the page the nearer end comes last on the left.
                    let (near, far) = if back { (outer, inner) } else { (inner, outer) };
                    let (u0, u1) = if before { (far, near) } else { (near, far) };
                    let uv = Rect {
                        min: vec2(u0, whole.min.y),
                        max: vec2(u1, whole.max.y),
                    };
                    // One pixel over the piece before: two soft edges
                    // side by side would let the page through.
                    let over = 1.0 / density;
                    let at = if before { at } else { at - over };
                    draw(rect(at, top, wide + over, side), uv);
                    from += wide;
                    wide = snap(wide * 1.9);
                    back = !back;
                }
            }
            // The further from the cover, the more out of focus.
            let sides = [(left, x - left, true), (x + side, end - x - side, false)];
            for (from, wide, before) in sides {
                if wide < 1.0 {
                    continue;
                }
                let area = rect(from, top, wide, side * MELTED);
                for (radius, start, ramp) in SOFTENING {
                    let start = start * side;
                    if wide <= start {
                        continue;
                    }
                    let (at, ramp) = (if before { from } else { from + start }, ramp * side);
                    let part = rect(at, top, wide - start, area.height());
                    let feather = Feather {
                        left: if before { 0.0 } else { ramp },
                        right: if before { ramp } else { 0.0 },
                        ..Feather::default()
                    };
                    let mask = painter.add_mask(part, 0.0, false, feather);
                    painter.with_mask(mask, |p| p.blur(area, 0.0, radius * side));
                }
                // Dimmed towards the edges, so the eye stays on the cover.
                let (near, far) = (page.paper.alpha(0.0), page.paper.alpha(0.45 * shown));
                let (start, stop) = if before { (far, near) } else { (near, far) };
                painter.gradient(area, 0.0, start, stop, vec2(1.0, 0.0));
            }
            // The page closes over the cover, rather than the cover fading,
            // which would show where its pieces overlap. It is gone before the
            // title, or words on it would show behind.
            let melt = side * 0.36;
            let start = top + side * MELTED - melt;
            let closing = rect(left - 8.0, start, width + 16.0, side);
            let feather = Feather {
                top: melt,
                ..Feather::default()
            };
            let mask = painter.add_mask(closing, 0.0, false, feather);
            painter.with_mask(mask, |p| {
                let area = rect(left, start, width, top + side + 2.0 - start);
                p.fill(area, 0.0, page.paper.alpha(shown));
            });
        } else if artwork.is_none() && !loading {
            // Nothing to show: a light in the accent color instead.
            let glow = crate::song_tone::accent(colors::SYSTEM_BLUE);
            let area = rect(left, top, width, side);
            painter.gradient(area, 0.0, glow.alpha(0.55), glow.alpha(0.0), vec2(0.0, 1.0));
            painter.icon(
                vec2(middle, top + side * 0.5),
                side * 0.3,
                Icon::Music,
                page.ink.alpha(0.3),
            );
        }
        side
    }

    /// The artist, which opens their page when it is a single one.
    #[allow(clippy::too_many_arguments)]
    fn album_artist(
        &mut self,
        ui: &mut Ui,
        track: Option<&am_core::Track>,
        page: Page,
        middle: f32,
        y: f32,
        name: &str,
    ) {
        if name.is_empty() {
            return;
        }
        let layout = ui.layout_text(name, &TextStyle::new(20.0));
        let area = rect(
            middle - layout.size.x * 0.5,
            y,
            layout.size.x,
            layout.size.y,
        );
        let mut color = page.ink.alpha(0.9);
        if let Some(track) = track {
            let link = ui.interact(ui.make_id("album-artist"), area, Sense::Click);
            ui.ctx.focusable(link.id);
            ui.ctx.access_label(link.id, name);
            if link.hovered {
                ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
                color = page.soft();
            }
            if link.clicked() {
                self.open_track_artist(track);
            }
        }
        ui.painter().text(area.min, &layout, color);
    }

    pub(super) fn open_track_artist(&self, track: &am_core::Track) {
        self.send(Message::OpenTrackArtist {
            id: track.id.0.clone(),
            name: track.artist.clone(),
        });
    }

    fn album_buttons(
        &mut self,
        ui: &mut Ui,
        app: &App,
        page: Page,
        middle: f32,
        y: f32,
        head: &Head<'_>,
    ) {
        let id = head.id;
        let row_width = |circles: u8| PLAY_WIDTH + (BUTTON + spacing::MD) * circles as f32;
        let mut circles = 2 + head.addable.is_some() as u8;
        // Without room for it the download is only in the menu of the dots.
        let download = head.downloadable && row_width(circles + 1) <= ui.available_width();
        circles += download as u8;
        let width = row_width(circles);
        let row = rect(middle - width * 0.5, y, width, BUTTON);
        ui.row_in_rect("album-actions", row, |ui| {
            ui.spacing = spacing::MD;
            ui.add_enabled(!head.tracks.is_empty(), |ui| {
                let shuffle = round(ui, page, tr("Shuffle"));
                icons::SHUFFLE.draw(ui, shuffle.rect.center(), page.ink);
                if shuffle.clicked() {
                    self.send(Message::PlayShuffled(head.tracks.to_vec()));
                }
                if play_button(ui, page).clicked() {
                    // "Play" plays in order; the other button shuffles.
                    if app.shuffle {
                        self.send(Message::ToggleShuffle);
                    }
                    self.send(Message::PlayTracks {
                        tracks: head.tracks.to_vec(),
                        start: 0,
                    });
                }
            });
            if let Some(kind) = head.addable {
                let added = app.added_to_library(id);
                let (name, icon) = if added {
                    (tr("Added to the library"), Icon::Check)
                } else {
                    (tr("Add to Library"), Icon::Plus)
                };
                let add = round(ui, page, name);
                ui.painter().icon(add.rect.center(), 22.0, icon, page.ink);
                if add.clicked() && !added {
                    self.send(Message::Collection(CollectionMessage::AddToLibrary {
                        kind,
                        id: id.to_string(),
                    }));
                }
            }
            if download {
                let busy = app.playlist_download().is_some();
                ui.add_enabled(!busy, |ui| {
                    let name = if busy {
                        tr("Downloading…")
                    } else {
                        tr("Download")
                    };
                    let response = round(ui, page, name);
                    ui.painter()
                        .icon(response.rect.center(), 21.0, Icon::Download, page.ink);
                    if response.clicked() {
                        self.send(Message::DownloadPlaylist(id.to_string()));
                    }
                });
            }
            let more = round(ui, page, tr("More Options"));
            ui.painter()
                .icon(more.rect.center(), 22.0, Icon::Ellipsis, page.ink);
            self.collection_menu(ui, &more, app, head.tracks);
        });
    }

    fn album_tracks(&mut self, ui: &mut Ui, app: &App, page: Page) {
        // Nothing here can be reordered: a drag in flight ends without a move.
        self.track_drag = None;
        let tracks = &app.detail_tracks;
        let artist = app.detail_album.as_ref().map(|a| a.artist.as_str());
        // One artist for the whole album is not repeated under every song.
        let named = tracks.iter().any(|t| Some(t.artist.as_str()) != artist);
        let height = if named { TALL_ROW } else { SHORT_ROW };
        let discs = tracks.iter().any(|t| t.disc_number.unwrap_or(1) > 1);
        let mut disc = None;
        let spacing = std::mem::replace(&mut ui.spacing, 0.0);
        line(ui, page, 0.0);
        for (index, track) in tracks.iter().enumerate() {
            if discs && disc != track.disc_number {
                disc = track.disc_number;
                let area = ui.allocate(vec2(ui.available_width(), 44.0));
                let title = fill("Disc {0}", &[&disc.unwrap_or(1)]);
                let at = area.min + vec2(0.0, 16.0);
                widgets::text(ui, at, &title, 15.0, Weight::Bold, page.ink);
            }
            self.album_track(ui, app, page, index, track, height, named);
            if index + 1 < tracks.len() {
                line(ui, page, TITLES);
            }
        }
        ui.spacing = spacing;
    }

    #[allow(clippy::too_many_arguments)]
    fn album_track(
        &mut self,
        ui: &mut Ui,
        app: &App,
        page: Page,
        index: usize,
        track: &am_core::Track,
        height: f32,
        named: bool,
    ) {
        let width = ui.available_width();
        let mut row = ui.allocate_response(vec2(width, height), Sense::Click);
        let menu_open = ui.ctx.popup_open(row.id.with("ctx"));
        // A row far from the screen only takes its space. The margin keeps the
        // next rows reachable with the keyboard.
        if !row.rect.expand(192.0).intersects(&ui.clip) && !ui.ctx.accessibility() {
            if menu_open {
                self.track_menu(ui, &row, track, app);
            }
            return;
        }
        ui.ctx.focusable(row.id);
        if let Some(node) = ui.access(row.id, rust_glass::accessibility::Role::Button, row.rect) {
            node.label(&track.title);
        }
        if row.hovered || menu_open {
            ui.painter().fill(
                row.rect.expand2(vec2(8.0, 0.0)),
                Corner::Radius(10.0),
                page.ink.alpha(0.07),
            );
        }
        if app.is_linked_song(&track.id.0) && !row.hovered {
            ui.painter().fill(
                row.rect.expand2(vec2(8.0, 0.0)),
                Corner::Radius(10.0),
                page.ink.alpha(0.12),
            );
        }
        ui.focus_ring(row.id, row.rect, Corner::Radius(10.0));
        let center = row.rect.center().y;
        let left = row.rect.min.x;

        // Number, or the moving bars of the song in the player.
        let active = app.now.as_ref().is_some_and(|now| now.id == track.id);
        if active {
            let playing = app.transport == am_audio::Transport::Playing;
            widgets::playing_indicator(ui, vec2(left + 19.0, center), playing, page.ink);
        } else {
            let number = track.track_number.unwrap_or(index as u32 + 1).to_string();
            let layout = ui.layout_text(&number, &TextStyle::new(16.0));
            let at = vec2(left + 28.0 - layout.size.x, center - layout.size.y * 0.5);
            ui.painter().text(at, &layout, page.soft());
        }

        // From the right: the menu, then the length or the state of an upload.
        let dots = rect(row.rect.max.x - 36.0, center - 18.0, 36.0, 36.0);
        let more = ui.interact(row.id.with("more"), dots, Sense::Click);
        ui.ctx.focusable(more.id);
        ui.ctx
            .access_label(more.id, fill("Options for {0}", &[&track.title]));
        if more.hovered {
            ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
            ui.painter()
                .fill(dots, Corner::Capsule, page.ink.alpha(0.12));
        }
        ui.focus_ring(more.id, dots, Corner::Capsule);
        ui.painter()
            .icon(dots.center(), 19.0, Icon::Ellipsis, page.ink.alpha(0.8));
        let mut right = dots.min.x - 10.0;
        if let Some(upload) = app.upload_badge(&track.id.0) {
            widgets::draw_upload_badge(ui, vec2(right - 10.0, center), upload);
            right -= 30.0;
        } else {
            let duration = am_platform::format_duration(track.duration_ms);
            let layout = ui.layout_text(&duration, &TextStyle::new(14.0));
            let at = vec2(right - layout.size.x, center - layout.size.y * 0.5);
            ui.painter().text(at, &layout, page.soft());
            right -= layout.size.x + 12.0;
        }

        let text = left + TITLES;
        let downloaded = app.is_downloaded(&track.id.0);
        let badges = 18.0 * (track.info.explicit as u8 + downloaded as u8) as f32;
        let room = (right - text).max(40.0);
        let title = widgets::fitted(&track.title, room - badges, 16.0);
        let weight = if active {
            Weight::Semibold
        } else {
            Weight::Regular
        };
        let layout = ui.layout_text(&title, &TextStyle::new(16.0).weight(weight));
        let top = if named {
            row.rect.min.y + 9.0
        } else {
            center - layout.size.y * 0.5
        };
        ui.painter().text(vec2(text, top), &layout, page.ink);
        let mut badge = text + layout.size.x + 7.0;
        let badge_y = top + layout.size.y * 0.5;
        if track.info.explicit {
            glyphs::EXPLICIT.draw(ui, vec2(badge, badge_y - 5.5), 11.0, page.soft());
            badge += 18.0;
        }
        if downloaded {
            ui.painter().icon(
                vec2(badge + 6.0, badge_y),
                12.0,
                Icon::Download,
                page.soft(),
            );
        }
        if named && !track.artist.is_empty() {
            let artist = widgets::fitted(&track.artist, room, 13.0);
            let layout = ui.layout_text(&artist, &TextStyle::new(13.0));
            let area = rect(text, row.rect.min.y + 32.0, layout.size.x, layout.size.y);
            let link = ui.interact(row.id.with("artist"), area, Sense::Click);
            ui.ctx.access_label(link.id, &track.artist);
            let color = if link.hovered { page.ink } else { page.soft() };
            ui.painter().text(area.min, &layout, color);
            if link.clicked() {
                self.open_track_artist(track);
            }
        }

        if row.clicked() {
            self.send(Message::PlayTracks {
                tracks: app.detail_tracks.clone(),
                start: index,
            });
        }
        // The dots open the same menu as the secondary button.
        row.secondary_clicked |= more.clicked() || more.secondary_clicked;
        self.track_menu(ui, &row, track, app);
    }
}

/// A song by the artist the album is credited to, to find their page.
pub(super) fn album_artist_track(app: &App) -> Option<&am_core::Track> {
    let artist = &app.detail_album.as_ref()?.artist;
    app.detail_tracks.iter().find(|t| t.artist == *artist)
}

pub(super) fn line(ui: &mut Ui, page: Page, inset: f32) {
    let width = ui.available_width();
    let area = ui.allocate(vec2(width, 1.0));
    ui.painter().fill(
        rect(
            area.min.x + inset,
            area.min.y,
            (width - inset).max(0.0),
            1.0,
        ),
        0.0,
        page.ink.alpha(0.13),
    );
}

/// The formats of the catalog, or for a local album those of its files.
fn album_formats(app: &App) -> Vec<AudioBadge> {
    let listed = app.detail_album.as_ref().map(|a| a.about.formats.clone());
    if let Some(formats) = listed.filter(|formats| !formats.is_empty()) {
        return formats;
    }
    let mut formats = [
        AudioBadge::DolbyAtmos,
        AudioBadge::HiResLossless,
        AudioBadge::Lossless,
    ]
    .into_iter()
    .filter(|format| {
        app.detail_tracks
            .iter()
            .any(|track| app.audio_badge(track) == Some(*format))
    })
    .collect::<Vec<_>>();
    // The better of the two says it all.
    if formats.contains(&AudioBadge::HiResLossless) {
        formats.retain(|format| *format != AudioBadge::Lossless);
    }
    formats
}

/// The formats as facts, with their marks.
pub(super) fn format_facts(app: &App) -> impl Iterator<Item = Fact> {
    album_formats(app).into_iter().map(|format| match format {
        AudioBadge::DolbyAtmos => (Some(&glyphs::DOLBY), "Dolby Atmos".to_string()),
        AudioBadge::HiResLossless => (Some(&glyphs::LOSSLESS), "Hi-Res Lossless".to_string()),
        AudioBadge::Lossless => (Some(&glyphs::LOSSLESS), "Lossless".to_string()),
    })
}

/// "Dance · 2026 · Dolby Atmos · Lossless".
fn album_facts(app: &App) -> Vec<Fact> {
    let album = app.detail_album.as_ref();
    let genre = album.and_then(|a| a.about.genre.clone()).or_else(|| {
        app.detail_tracks
            .iter()
            .find_map(|track| track.info.genre.clone())
    });
    let year = album
        .and_then(|a| a.release_date.as_deref())
        .and_then(|date| date.get(..4))
        .map(str::to_string);
    let written = [genre, year].into_iter().flatten().map(|text| (None, text));
    written.chain(format_facts(app)).collect()
}

/// One line of facts, with a dot between them.
fn draw_facts(ui: &mut Ui, page: Page, middle: f32, y: f32, parts: &[Fact]) {
    const MARK: f32 = 9.0;
    const GAP: f32 = 4.0;
    let style = TextStyle::new(META).weight(Weight::Semibold);
    let dot = ui.layout_text(" · ", &style);
    let layouts: Vec<_> = parts
        .iter()
        .map(|(glyph, text)| {
            let mark = glyph.map_or(0.0, |glyph| glyph.width(MARK) + GAP);
            (*glyph, mark, ui.layout_text(text, &style))
        })
        .collect();
    let total: f32 = layouts
        .iter()
        .map(|(_, mark, l)| mark + l.size.x)
        .sum::<f32>()
        + dot.size.x * layouts.len().saturating_sub(1) as f32;
    let mut x = middle - total * 0.5;
    for (index, (glyph, mark, layout)) in layouts.iter().enumerate() {
        if index > 0 {
            ui.painter().text(vec2(x, y), &dot, page.soft());
            x += dot.size.x;
        }
        if let Some(glyph) = glyph {
            let at = vec2(x, y + (layout.size.y - MARK) * 0.5);
            glyph.draw(ui, at, MARK, page.soft());
            x += mark;
        }
        ui.painter().text(vec2(x, y), layout, page.soft());
        x += layout.size.x;
    }
}

/// Two lines of the editorial notes, the rest behind "MORE".
pub(super) fn description(ui: &mut Ui, page: Page, id: &str, text: &str) {
    if text.is_empty() {
        return;
    }
    let width = ui.available_width();
    let color = page.ink.alpha(0.75);
    let layout = ui.layout_text(text, &TextStyle::new(15.0).wrap(width));
    let line = ui
        .layout_text("A", &TextStyle::new(15.0).wrap(width))
        .size
        .y;
    let open_id = Id::new(("album-notes", id));
    let open: bool = ui.ctx.get(open_id);
    let long = layout.size.y > line * 2.5;
    if open || !long {
        let area = ui.allocate_response(vec2(width, layout.size.y), Sense::Click);
        ui.painter().text(area.rect.min, &layout, color);
        if open && area.clicked() {
            ui.ctx.set(open_id, false);
            ui.ctx.request_relayout();
        }
    } else {
        let response = ui.allocate_response(vec2(width, line * 2.0), Sense::Click);
        ui.ctx.focusable(response.id);
        ui.ctx
            .access_label(response.id, tr("Show the whole description"));
        let more = ui.layout_text(tr("MORE"), &TextStyle::new(13.0).weight(Weight::Bold));
        let area = response.rect;
        let first = rect(area.min.x, area.min.y, width, line);
        let second = rect(
            area.min.x,
            area.min.y + line,
            width - more.size.x - 10.0,
            line,
        );
        let mut painter = ui.painter();
        let fade = Feather {
            right: 70.0,
            ..Feather::default()
        };
        for (part, feather) in [(first, Feather::default()), (second, fade)] {
            let mask = painter.add_mask(part, 0.0, false, feather);
            painter.with_mask(mask, |p| p.text(area.min, &layout, color));
        }
        painter.text(
            vec2(
                area.max.x - more.size.x,
                area.max.y - line * 0.5 - more.size.y * 0.5,
            ),
            &more,
            page.ink,
        );
        if response.hovered {
            ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
        }
        ui.focus_ring(response.id, area, Corner::Radius(6.0));
        if response.clicked() {
            ui.ctx.set(open_id, true);
            ui.ctx.request_relayout();
        }
    }
    ui.space(spacing::MD);
}

/// Release date, size and rights, under the last song.
fn album_footer(ui: &mut Ui, app: &App, page: Page) {
    let album = app.detail_album.as_ref();
    let mut lines = Vec::new();
    if let Some(date) = album.and_then(|a| long_date(a.release_date.as_deref()?)) {
        lines.push(date);
    }
    let millis: u64 = app.detail_tracks.iter().filter_map(|t| t.duration_ms).sum();
    lines.push(format!(
        "{}, {}",
        track_count(app.detail_tracks.len()),
        length(millis / 60_000)
    ));
    if let Some(rights) = album.and_then(|a| a.about.copyright.clone()) {
        lines.push(rights);
    }
    ui.space(spacing::LG);
    let width = ui.available_width();
    let layout = ui.layout_text(&lines.join("\n"), &TextStyle::new(13.0).wrap(width));
    let area = ui.allocate(vec2(width, layout.size.y));
    ui.painter().text(area.min, &layout, page.soft());
}
