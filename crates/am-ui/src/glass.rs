use crate::lang::{fill, tr};
use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use rust_glass::prelude::*;
use rust_glass::widgets::scroll::{scroll_offset, set_scroll_offset};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::sync::oneshot;

use crate::chrome::{self, WindowHandle, TITLE_BAR};
use crate::collections::local_playlist_row;
use crate::theme::{self, colors, rounded, spacing, typography, Metrics};
use crate::widgets;
use crate::{
    artwork_cache_key, App, CoverMessage, Message, Screen, Services, Task, ARTWORK_DETAIL_SIZE,
    ARTWORK_THUMBNAIL_SIZE,
};
use rust_glass::Waker;
#[cfg(test)]
pub(crate) use welcome::LANGUAGES;

const NAV_ITEMS: [(Icon, &str); 7] = [
    (Icon::Home, "Home"),
    (Icon::Grid, "Discover"),
    (Icon::Music, "Library"),
    (Icon::Flash, "Stations"),
    (Icon::Layers, "Queue"),
    (Icon::Search, "Search"),
    (Icon::Download, "Downloaded|songs"),
];

struct Genre {
    label: &'static str,
    query: &'static str,
    color: Color,
    icon: Icon,
}

const GENRES: [Genre; 10] = [
    Genre {
        label: "Pop",
        query: "Pop",
        color: colors::CONTENT_PINK,
        icon: Icon::Star,
    },
    Genre {
        label: "Hip-Hop",
        query: "Hip-Hop",
        color: colors::CONTENT_PURPLE,
        icon: Icon::Music,
    },
    Genre {
        label: "Dance",
        query: "Dance Electronic",
        color: colors::CONTENT_BLUE,
        icon: Icon::Flash,
    },
    Genre {
        label: "Rock",
        query: "Rock",
        color: colors::CONTENT_CORAL,
        icon: Icon::Flash,
    },
    Genre {
        label: "Jazz",
        query: "Jazz",
        color: colors::CONTENT_ORANGE,
        icon: Icon::Music,
    },
    Genre {
        label: "Classical",
        query: "Classical",
        color: colors::CONTENT_YELLOW,
        icon: Icon::Layers,
    },
    Genre {
        label: "R&B",
        query: "R&B Soul",
        color: colors::CONTENT_MAGENTA,
        icon: Icon::Heart,
    },
    Genre {
        label: "Chill",
        query: "Chill",
        color: colors::CONTENT_GREEN,
        icon: Icon::Sun,
    },
    Genre {
        label: "Latin",
        query: "Latin",
        color: colors::CONTENT_OLIVE,
        icon: Icon::Music,
    },
    Genre {
        label: "Focus",
        query: "Focus Instrumental",
        color: colors::CONTENT_BLUE,
        icon: Icon::Drop,
    },
];

mod account;
mod album;
mod artist;
mod artwork;
mod big_player;
mod card_motion;
mod clock;
mod collection_menu;
mod collections;
mod downloads;
mod effects;
mod equalizer;
mod form;
mod glow;
mod home;
mod icons;
mod immersive;
mod local_editor;
mod lyrics;
mod marquee;
mod motion;
mod new_playlist;
mod player;
mod playlists;
mod properties;
mod queue;
#[cfg(test)]
mod readme;
mod search;
mod settings;
mod shell;
mod sound;
mod video;
mod welcome;

type SharedApp = Arc<Mutex<App>>;
type SharedWaker = Arc<Mutex<Option<Waker>>>;
type PendingArtwork = Arc<Mutex<Vec<DecodedArtwork>>>;

/// A cover ready for the renderer.
struct DecodedArtwork {
    url: String,
    image: image::RgbaImage,
    backdrop: image::RgbaImage,
    color: Color,
}

fn decode_artwork(url: String, bytes: &[u8]) -> Option<DecodedArtwork> {
    let decoded = image::load_from_memory(bytes).ok()?;
    // `thumbnail` also enlarges, which would cost four times the memory for the
    // small covers.
    // An upright cover fills the height of the window.
    let tall = decoded.height() * 4 > decoded.width() * 5;
    let limit = if tall { 1600 } else { ARTWORK_DETAIL_SIZE };
    let image = if decoded.width() > limit || decoded.height() > limit {
        decoded.thumbnail(limit, limit).to_rgba8()
    } else {
        decoded.to_rgba8()
    };
    let backdrop = lyrics::backdrop(&decoded);
    Some(DecodedArtwork {
        url,
        image,
        color: crate::song_tone::dominant(&backdrop),
        backdrop,
    })
}

/// Decodes away from the interface thread, then asks for a frame.
fn spawn_decode(url: String, bytes: Vec<u8>, pending: &PendingArtwork, waker: &SharedWaker) {
    let (pending, waker) = (pending.clone(), waker.clone());
    tokio::task::spawn_blocking(move || {
        let Some(artwork) = decode_artwork(url, &bytes) else {
            return;
        };
        pending.lock().push(artwork);
        if let Some(waker) = waker.lock().clone() {
            waker.wake();
        }
    });
}

/// The timeline moves under a pixel in this time, so ticks that stay within
/// one step do not redraw the window (it was 12 redraws a second of blur and
/// glass for nothing).
const POSITION_REDRAW_MS: u64 = 250;

fn should_wake_renderer(is_tick: bool, is_account_sync: bool, changed: bool) -> bool {
    changed || (!is_tick && !is_account_sync)
}

fn dispatch_message(
    app: &SharedApp,
    input: &UnboundedSender<Message>,
    waker: &SharedWaker,
    pending_artwork: &PendingArtwork,
    message: Message,
) {
    match &message {
        Message::ArtworkLoaded { url, bytes } => {
            spawn_decode(url.clone(), bytes.clone(), pending_artwork, waker);
        }
        Message::ArtworksLoaded(artworks) => {
            for (url, bytes) in artworks {
                spawn_decode(url.clone(), bytes.clone(), pending_artwork, waker);
            }
        }
        _ => {}
    }

    let is_tick = matches!(&message, Message::Tick);
    let is_account_sync = matches!(&message, Message::AccountSyncLoaded { .. });
    // Progress messages change download state without changing transport or
    // status. Wake the renderer explicitly so bars and spinners stay live.
    let is_download = matches!(
        &message,
        Message::LoadDownloads
            | Message::DownloadsLoaded { .. }
            | Message::DownloadMetadataLoaded(_)
            | Message::DownloadMetadataUpdated(_)
            | Message::DownloadRecordUpdated(_)
            | Message::DownloadTrack(_)
            | Message::DownloadTrackProgress { .. }
            | Message::DownloadFinished { .. }
            | Message::DownloadPlaylist(_)
            | Message::PlaylistDownloadProgress { .. }
            | Message::PlaylistDownloadFinished { .. }
            | Message::RemoveDownload(_)
            | Message::RemoveDownloadFinished { .. }
    );
    let before = {
        let app = app.lock();
        (
            app.transport,
            app.position_ms / POSITION_REDRAW_MS,
            app.status.clone(),
            app.error.clone(),
            app.notification_count(),
            app.dark,
            app.now.as_ref().map(|track| track.id.clone()),
        )
    };
    let task = app.lock().update(message);
    let changed = {
        let mut app = app.lock();
        app.hush_missing_account();
        if app.error.as_ref() != before.3.as_ref() {
            if let Some(text) = app.error.clone() {
                app.notify(Icon::Warning, text);
            }
        }
        before
            != (
                app.transport,
                app.position_ms / POSITION_REDRAW_MS,
                app.status.clone(),
                app.error.clone(),
                app.notification_count(),
                app.dark,
                app.now.as_ref().map(|track| track.id.clone()),
            )
            || (is_account_sync && app.account_sync_changed)
    };
    // An unchanged account poll must not redraw every cover on screen.
    if is_download || should_wake_renderer(is_tick, is_account_sync, changed) {
        if let Some(waker) = waker.lock().clone() {
            waker.wake();
        }
    }
    task.spawn(input.clone());
}

async fn dispatch_loop(
    app: SharedApp,
    input: UnboundedSender<Message>,
    mut receiver: UnboundedReceiver<Message>,
    waker: SharedWaker,
    pending_artwork: PendingArtwork,
    initial_task: Task<Message>,
    mut shutdown: oneshot::Receiver<()>,
) {
    initial_task.spawn(input.clone());
    let mut ticks = tokio::time::interval_at(
        tokio::time::Instant::now() + Duration::from_millis(80),
        Duration::from_millis(80),
    );

    loop {
        tokio::select! {
            _ = &mut shutdown => {
                // Apply messages that were queued just before the native close
                // event, then collect the final engine position once more.
                let mut drained = 0;
                while drained < 256 {
                    match receiver.try_recv() {
                        Ok(message) => dispatch_message(
                            &app,
                            &input,
                            &waker,
                            &pending_artwork,
                            message,
                        ),
                        Err(_) => break,
                    }
                    drained += 1;
                }
                dispatch_message(
                    &app,
                    &input,
                    &waker,
                    &pending_artwork,
                    Message::Tick,
                );
                break;
            }
            message = receiver.recv() => {
                let Some(message) = message else { break };
                dispatch_message(&app, &input, &waker, &pending_artwork, message);
            }
            _ = ticks.tick() => {
                dispatch_message(&app, &input, &waker, &pending_artwork, Message::Tick);
            }
        }
        // Here rather than in a frame: a minimised window draws none.
        let app = app.lock();
        crate::taskbar::sync(
            app.now.is_some(),
            app.transport == am_audio::Transport::Playing,
        );
        crate::media_session::sync(&app);
    }
    // A change made right before closing has not seen a tick yet.
    {
        let mut app = app.lock();
        app.save_config_if_changed();
        app.save_session_state();
    }
}

#[derive(Clone)]
struct PlaylistDeletion {
    id: String,
    name: String,
    local: bool,
}

#[derive(Clone)]
struct TrackDeletion {
    track: am_core::Track,
}

/// What is asked twice before it is done.
#[derive(Clone)]
enum Confirm {
    SignOut,
    SpotifySignOut,
    ClearHistory,
    /// A downloaded playlist or album.
    RemoveDownloads {
        id: String,
        title: String,
    },
}

struct GlassApp {
    app: SharedApp,
    input: UnboundedSender<Message>,
    video: video::VideoView,
    sound: sound::Sound,
    turn: sound::Turn,
    waker: SharedWaker,
    pending_artwork: PendingArtwork,
    lyrics_view: lyrics::LyricsView,
    glow: glow::Glow,
    covers: artwork::ArtworkCache,
    /// Thumbnails already asked for, so a frame does not ask twice.
    artwork_requested: RefCell<HashSet<String>>,
    window: Option<WindowHandle>,
    window_maximized: bool,
    last_window_size: Option<(f32, f32)>,
    /// Size of the window in the points of the system, whatever the size chosen
    /// for the app.
    window_points: Vec2,
    fonts: crate::fonts::Fonts,
    /// The size chosen for the app, as far as the window has room for it.
    chosen_zoom: f32,
    seeking: bool,
    nav_index: usize,
    library_tab: usize,
    text_editing: bool,
    /// Track whose artist and album ids were last asked for.
    links_requested: std::collections::HashMap<String, std::time::Instant>,
    playlist_view: crate::playlist_view::PlaylistView,
    big_player: big_player::BigPlayer,
    card_motion: card_motion::CardMotion,
    /// Playlist page whose rows can be dragged into a new order, if any.
    /// Set while the page is drawn and cleared at the start of every frame.
    drag_reorder: Option<String>,
    /// The row being carried to another place of the list.
    track_drag: Option<crate::track_drag::TrackDrag>,
    /// The rows of the reorderable list laid out this frame, for the drag.
    drag_rows: Vec<(usize, Rect)>,
    /// The page on screen, and how many are behind it.
    on_screen: Option<(Screen, usize)>,
    /// Where the pages left were scrolled to, for who goes back to them.
    left_at: Vec<(Screen, f32)>,
    /// Playlist waiting for the delete confirmation, if any.
    playlist_deletion: Option<PlaylistDeletion>,
    /// What waits for a yes, if anything.
    confirm: Option<Confirm>,
    /// Track waiting for the library deletion confirmation, if any.
    track_deletion: Option<TrackDeletion>,
    /// The Properties window of a track, while it is open.
    properties: Option<properties::PropertiesWindow>,
    /// What is shown in place of the app while nobody is signed in.
    welcome: welcome::Welcome,
}

impl GlassApp {
    fn send(&self, message: Message) {
        let _ = self.input.send(message);
    }

    /// Captures the native client size in logical points. This is the same
    /// unit used to create the window, so DPI changes do not create a second
    /// source of truth for the saved size.
    fn capture_window_size(&mut self, window: &rust_glass::winit::window::Window) {
        let logical = window.inner_size().to_logical::<f32>(window.scale_factor());
        let size = (logical.width, logical.height);
        if size.0.is_finite()
            && size.1.is_finite()
            && size.0 > 0.0
            && size.1 > 0.0
            && self.last_window_size != Some(size)
            // The size to come back to is the one before filling the monitor.
            && !self.big_player.fullscreen
        {
            self.last_window_size = Some(size);
            self.send(Message::WindowResized(size.0, size.1));
        }
    }

    fn cover(&self, artwork: &am_core::Artwork) -> Option<&artwork::Cover> {
        self.covers
            .get(&artwork_cache_key(&artwork.sized(ARTWORK_DETAIL_SIZE)))
            .or_else(|| {
                self.covers
                    .get(&artwork_cache_key(&artwork.sized(ARTWORK_THUMBNAIL_SIZE)))
            })
    }

    fn install_fonts(&mut self, ctx: &mut Context) -> bool {
        let folder = crate::apple_fonts::folder(&self.app.lock().services.paths.data_dir);
        let there = self.fonts.load(&mut ctx.text, &folder);
        self.choose_fonts(ctx);
        there
    }

    /// Draws with the fonts of the settings.
    fn choose_fonts(&mut self, ctx: &mut Context) {
        let app = self.app.lock();
        let config = app.services.config.lock();
        self.fonts
            .choose(&mut ctx.text, &config.ui.font, &config.ui.emoji);
    }

    /// Takes the fonts that have arrived, and chooses the one just added.
    fn receive_fonts(&mut self, ctx: &mut Context) {
        let (arrived, picked) = {
            let mut app = self.app.lock();
            (
                std::mem::take(&mut app.fonts_arrived),
                app.font_picked.take(),
            )
        };
        if arrived || picked.is_some() {
            self.install_fonts(ctx);
            ctx.request_repaint();
        }
        if let Some((emoji, file)) = picked {
            let families = ctx.text.families_in(&file);
            let drawn = |family: &&String| !emoji || self.fonts.emoji.contains(family);
            match families.iter().find(drawn).cloned() {
                Some(family) if emoji => self.send(Message::SetEmoji(Some(family))),
                Some(family) => self.send(Message::SetFont(Some(family))),
                None => {
                    let text = tr("There are no emoji the app can draw in this file.");
                    self.app.lock().error = Some(text.into());
                }
            }
        }
        self.choose_fonts(ctx);
    }

    /// The image of something on screen. A missing one is asked for, as it may
    /// have been freed since it was first loaded.
    fn artwork(&self, artwork: Option<&am_core::Artwork>) -> Option<ImageId> {
        let artwork = artwork?;
        if let Some(cover) = self.cover(artwork) {
            return Some(cover.image);
        }
        let key = artwork_cache_key(&artwork.sized(ARTWORK_THUMBNAIL_SIZE));
        if self.artwork_requested.borrow_mut().insert(key) {
            self.send(Message::PrefetchArtworks(vec![artwork.clone()]));
        }
        None
    }

    /// The image of something drawn large: the thumbnail stands in until the
    /// full size has arrived.
    fn large_artwork(&self, artwork: Option<&am_core::Artwork>) -> Option<ImageId> {
        let artwork = artwork?;
        let url = artwork_cache_key(&artwork.sized(ARTWORK_DETAIL_SIZE));
        if let Some(cover) = self.covers.get(&url) {
            return Some(cover.image);
        }
        if self.artwork_requested.borrow_mut().insert(url) {
            self.send(Message::LoadArtwork(artwork.clone()));
        }
        self.covers
            .get(&artwork_cache_key(&artwork.sized(ARTWORK_THUMBNAIL_SIZE)))
            .map(|cover| cover.image)
    }

    /// `request_visible_artwork` for a card, which needs the full size.
    fn request_card_artwork(&mut self, visible: bool, artwork: Option<&am_core::Artwork>) {
        if visible {
            self.large_artwork(artwork);
        }
    }

    /// The image for a row of a list, which may be scrolled out of sight: it is
    /// kept and asked for only through `request_visible_artwork`.
    fn listed_artwork(&self, artwork: Option<&am_core::Artwork>) -> Option<ImageId> {
        let artwork = artwork?;
        self.covers
            .peek(&artwork_cache_key(&artwork.sized(ARTWORK_DETAIL_SIZE)))
            .or_else(|| {
                self.covers
                    .peek(&artwork_cache_key(&artwork.sized(ARTWORK_THUMBNAIL_SIZE)))
            })
            .map(|cover| cover.image)
    }

    fn upload_artwork(&mut self, ctx: &mut Context) {
        self.sweep_card_motion(ctx);
        let evicted = self.covers.next_frame(artwork::CAPACITY);
        if !evicted.is_empty() {
            let mut urls = Vec::with_capacity(evicted.len());
            for (url, cover) in evicted {
                ctx.remove_image(cover.image);
                if let Some(backdrop) = cover.backdrop {
                    ctx.remove_image(backdrop);
                }
                self.artwork_requested.get_mut().remove(&url);
                urls.push(url);
            }
            self.send(Message::ArtworksEvicted(urls));
        }
        let pending = std::mem::take(&mut *self.pending_artwork.lock());
        for artwork in pending {
            if self.covers.contains(&artwork.url) {
                continue;
            }
            let (width, height) = artwork.image.dimensions();
            // Four bytes a pixel, and a third more for the smaller versions.
            let bytes = width as usize * height as usize * 16 / 3;
            let id = ctx.add_image(width, height, artwork.image.into_raw());
            let (width, height) = artwork.backdrop.dimensions();
            let soft = ctx.add_image(width, height, artwork.backdrop.into_raw());
            let previous = self.covers.insert(artwork.url.clone(), id, Some(soft));
            if let Some(previous) = previous {
                ctx.remove_image(previous.image);
                if let Some(backdrop) = previous.backdrop {
                    ctx.remove_image(backdrop);
                }
            }
            self.covers.set_color(&artwork.url, artwork.color);
            self.covers.set_bytes(&artwork.url, bytes);
        }
    }

    /// Requests a thumbnail once, when its row actually enters the viewport.
    /// Large playlists therefore cost a handful of image requests, not thousands.
    fn request_visible_artwork(&mut self, visible: bool, artwork: Option<&am_core::Artwork>) {
        if visible {
            self.artwork(artwork);
        }
    }

    fn destination(index: usize) -> Screen {
        match index {
            0 => Screen::Home,
            1 => Screen::Browse,
            2 => Screen::Library,
            3 => Screen::Stations,
            4 => Screen::Queue,
            6 => Screen::Downloaded,
            _ => Screen::Search,
        }
    }

    fn sync_nav(&mut self, screen: &Screen) {
        let index = match screen {
            Screen::Home => Some(0),
            Screen::Browse => Some(1),
            Screen::Library => Some(2),
            Screen::Stations => Some(3),
            Screen::Queue => Some(4),
            Screen::Search => Some(5),
            Screen::Downloaded => Some(6),
            _ => None,
        };
        if let Some(index) = index {
            self.nav_index = index;
        }
    }

    fn draw_compact_tabs(&mut self, ctx: &mut Context, metrics: Metrics) {
        let mut selected = self.nav_index;
        let center = vec2(ctx.screen.center().x, metrics.tab_y + 33.0);
        let items = NAV_ITEMS.map(|(icon, name)| (icon, tr(name)));
        if TabBar::new(&mut selected, &items).show_at(ctx, Id::new("liquid-tabs"), center) {
            self.nav_index = selected;
            self.send(Message::Navigate(Self::destination(selected)));
            ctx.request_relayout();
        }
    }

    fn draw_account_fab(&self, ctx: &mut Context, app: &App) {
        let width = ctx.screen.width();
        region(
            ctx,
            "account-lens",
            rect(width - 64.0, 20.0, 44.0, 44.0),
            |ui| {
                let response = ui.allocate_response(vec2(44.0, 44.0), Sense::Click);
                let surface = ui.glass(
                    response.id,
                    response.rect,
                    Corner::Capsule,
                    theme::regular(app.dark),
                    true,
                );
                ui.painter().icon(
                    response.rect.center(),
                    21.0,
                    Icon::User,
                    crate::song_tone::text(surface.text_color()),
                );
                ui.ctx.focusable(response.id);
                ui.ctx.access_label(response.id, tr("Account"));
                ui.focus_ring(response.id, response.rect, Corner::Capsule);
                if response.clicked() {
                    self.send(Message::Navigate(Screen::Account));
                }
            },
        );
    }

    fn draw_art(&self, ui: &mut Ui, artwork: Option<&am_core::Artwork>, size: f32) {
        let area = ui.allocate(vec2(size, size));
        let image = self.artwork(artwork);
        widgets::cover(ui, area, image, rounded::SMALL_COVER, ui.ctx.theme.dark);
    }

    fn draw_page(&mut self, ui: &mut Ui, app: &App, metrics: Metrics) {
        match &app.screen {
            Screen::Home => self.draw_home(ui, app, metrics),
            Screen::Stations => self.draw_stations(ui, app, metrics),
            Screen::Browse => self.draw_browse(ui, app, metrics),
            Screen::Search => self.draw_search(ui, app, metrics),
            Screen::Library => self.draw_library(ui, app, metrics),
            Screen::Radio => self.draw_radio(ui, app, metrics),
            Screen::Downloaded => self.draw_downloaded(ui, app, metrics),
            Screen::DownloadedGroup(_) if app.config().ui.skip_sign_in => {
                self.draw_downloaded(ui, app, metrics)
            }
            Screen::DownloadedGroup(id) => self.draw_downloaded_group(ui, app, id),
            Screen::Artist(name) if app.artists.pages.contains_key(name) => {
                self.draw_artist(ui, app, metrics, name)
            }
            Screen::Artist(name) if app.artists.loading.as_ref() == Some(name) => {
                widgets::empty_state(ui, name, tr("Loading…"), app.dark)
            }
            Screen::Album(id) => self.draw_album(ui, app, metrics, id),
            Screen::Playlist(_) | Screen::Artist(_) => self.draw_detail(ui, app, metrics),
            Screen::Queue => self.draw_queue(ui, app, metrics),
            // A full-bleed page of its own, drawn by `draw_lyrics`.
            Screen::Lyrics => {}
            Screen::Settings => self.draw_settings(ui, app),
            Screen::Diagnostics => self.draw_diagnostics(ui, app),
            Screen::Account => self.draw_account(ui, app),
            Screen::RecentlyAdded => self.draw_recently_added(ui, app),
            Screen::Favourites => self.draw_favourites(ui, app),
            Screen::History => self.draw_history(ui, app),
            Screen::Albums => self.draw_album_page(ui, app, metrics),
            Screen::Artists => self.draw_artists(ui, app),
            Screen::Songs => self.draw_songs(ui, app),
            Screen::LocalSongs => self.draw_local_songs(ui, app),
            Screen::Playlists => self.draw_my_playlists(ui, app, metrics),
            Screen::NewPlaylist => self.draw_new_playlist(ui, app),
            Screen::ImportTrack => self.draw_local_editor(ui, app),
            Screen::FullPlayer => self.draw_full_player(ui, app),
        }
        // Keep playlist progress visible while the listener moves to another
        // page. The downloaded and playlist pages draw it in their own layout.
        let local_playlist_progress = matches!(&app.screen, Screen::Downloaded)
            || matches!(&app.screen, Screen::Playlist(id) if app
                .playlist_download()
                .is_some_and(|state| &state.playlist == id));
        if !local_playlist_progress {
            downloads::draw_playlist_progress_global(ui, app);
        }
        downloads::draw_single_downloads_global(ui, app);
        if let Some(error) = app.error.as_deref() {
            ui.space(spacing::XL);
            ui.card(|ui| {
                ui.horizontal(|ui| {
                    let icon_position = ui.next_pos() + vec2(12.0, 12.0);
                    ui.painter()
                        .icon(icon_position, 22.0, Icon::Warning, colors::DANGER);
                    ui.allocate(vec2(26.0, 24.0));
                    ui.vertical((ui.available_width() - 110.0).max(100.0), |ui| {
                        ui.strong(tr("Something Went Wrong"));
                        ui.secondary(error);
                    });
                    if ui.button(tr("Close")).clicked() {
                        self.send(Message::DismissStatus);
                    }
                });
            });
        }
    }

    fn draw_home(&mut self, ui: &mut Ui, app: &App, metrics: Metrics) {
        widgets::page_title(ui, tr("Home"), None, app.dark);
        let apple_shelves = self.draw_shelves(ui, app, metrics);
        // This shelf is local and must remain visible with or without Apple
        // content; returning early for Apple shelves would hide it.
        self.draw_station_shelf(ui, app, metrics);
        if apple_shelves || !app.stations().is_empty() {
            return;
        }
        if app.home.loading {
            ui.secondary(tr("Loading your Home…"));
            return;
        }
        widgets::empty_state(
            ui,
            tr("Your Home Is Empty"),
            if app.services.catalog.has_spotify() {
                tr("Spotify did not return any Home shelves for this account.")
            } else {
                tr("Connect Spotify to load your music.")
            },
            app.dark,
        );
        ui.space(spacing::MD);
        if !app.services.catalog.has_spotify()
            && ui
                .add(Button::new(tr("Connect Spotify")).icon(Icon::User))
                .clicked()
        {
            self.send(Message::Navigate(Screen::Account));
        }
        if !app.library.albums.is_empty() {
            ui.space(spacing::XXL);
            widgets::section_title(ui, tr("Recently Added"), app.dark);
            self.draw_albums(ui, &app.library.albums, 10, metrics);
        }
    }

    fn draw_browse(&mut self, ui: &mut Ui, app: &App, metrics: Metrics) {
        widgets::page_title(ui, tr("New"), None, app.dark);
        if self.draw_browse_blocks(ui, app, metrics) {
            return;
        }
        if app.home.browse_loading {
            ui.secondary(tr("Loading New…"));
            return;
        }
        widgets::empty_state(
            ui,
            tr("New Is Not Available"),
            tr("Connect Apple Music to see new releases and charts."),
            app.dark,
        );
        ui.space(spacing::XXL);
        widgets::section_title(ui, tr("Browse by Genre"), app.dark);
        self.draw_genres(ui, metrics, usize::MAX);
    }

    fn draw_library(&mut self, ui: &mut Ui, app: &App, metrics: Metrics) {
        widgets::page_title(
            ui,
            tr("Library"),
            Some(&fill(
                "{0} songs · {1} albums · {2} artists",
                &[
                    &app.library.tracks.len(),
                    &app.library.albums.len(),
                    &app.library.artists.len(),
                ],
            )),
            app.dark,
        );
        ui.horizontal(|ui| {
            ui.segmented(
                &mut self.library_tab,
                &[tr("Albums"), tr("Songs"), tr("Playlists")],
            );
            if widgets::plain_icon(ui, Icon::Download).clicked() {
                self.send(Message::RefreshLibrary);
            }
        });
        ui.space(spacing::XL);
        match self.library_tab {
            0 => self.draw_albums(ui, &app.library.albums, usize::MAX, metrics),
            1 => self.draw_tracks(ui, &app.library.tracks, usize::MAX, app),
            _ => self.draw_playlists(ui, &app.playlists, usize::MAX, metrics),
        }
        if (self.library_tab == 0 && app.library.albums.is_empty())
            || (self.library_tab == 1 && app.library.tracks.is_empty())
            || (self.library_tab == 2 && app.playlists.is_empty())
        {
            widgets::empty_state(
                ui,
                tr("There’s Room Here for Your Music"),
                tr("Add a folder from Settings or connect Apple Music."),
                app.dark,
            );
        }
    }

    fn draw_full_player(&mut self, ui: &mut Ui, app: &App) {
        if ui
            .add(Button::icon_only(Icon::ChevronLeft).clear())
            .clicked()
        {
            self.send(Message::Back);
        }
        ui.space(spacing::LG);
        if let Some(track) = app.now.as_ref() {
            ui.align = Align::Center;
            let size = ui.available_width().min(330.0);
            self.draw_art(ui, track.artwork.as_ref(), size);
            ui.space(spacing::XL);
            ui.styled_text(
                &track.title,
                TextStyle::new(typography::TITLE_ALBUM)
                    .weight(Weight::Bold)
                    .wrap(ui.available_width())
                    .align(rust_glass::text::TextAlign::Center),
                colors::label(app.dark),
            );
            let width = ui.available_width().min(560.0);
            let row = ui.allocate(vec2(width, 22.0));
            self.credits_line(ui, app, "full-credits", row, typography::SUBTITLE, true);
            if let Some(tier) = track.tier().badge() {
                ui.caption(tier);
            }
            ui.space(spacing::XL);
            let duration = app.duration_ms().unwrap_or(1).max(1) as f32;
            let mut position = app.position_ms() as f32;
            if app.on_air() {
                position = 0.0;
                ui.caption(tr("Live"));
            }
            let scrubber = ui.add_enabled(!app.on_air(), |ui| {
                ui.add(
                    Slider::new(&mut position, 0.0..=duration)
                        .width(ui.available_width().min(560.0))
                        .tint(crate::song_tone::accent(colors::SYSTEM_BLUE)),
                )
            });
            if app.on_air() {
                self.seeking = false;
            } else if scrubber.changed() {
                self.seeking = true;
                self.send(Message::ScrubberMoved(position));
            } else if self.seeking && !scrubber.held {
                self.seeking = false;
                self.send(Message::SeekReleased);
            }
            ui.horizontal_centered(|ui| {
                self.shuffle_button(ui, app);
                if widgets::plain_icon(ui, Icon::Backward).clicked() {
                    self.send(Message::Previous);
                }
                let playing = app.transport == am_audio::Transport::Playing;
                if widgets::solid_button(
                    ui,
                    if playing {
                        tr("Pause")
                    } else {
                        tr("Play|button")
                    },
                    if playing { Icon::Pause } else { Icon::Play },
                    190.0,
                )
                .clicked()
                {
                    self.send(Message::TogglePlay);
                }
                if widgets::plain_icon(ui, Icon::Forward).clicked() {
                    self.send(Message::Next);
                }
                self.repeat_button(ui, app);
            });
            ui.space(spacing::LG);
            let show_lyrics = ui.add_enabled(app.lyrics_available(), |ui| {
                ui.add(Button::new(tr("Show Lyrics")).icon(Icon::Music))
                    .clicked()
            });
            if show_lyrics {
                self.send(Message::Navigate(Screen::Lyrics));
                self.send(Message::LoadLyrics(track.id.0.clone()));
            }
        } else {
            widgets::empty_state(
                ui,
                tr("Nothing Playing"),
                tr("Choose a song from the library or from search."),
                app.dark,
            );
        }
    }

    fn draw_genres(&mut self, ui: &mut Ui, metrics: Metrics, limit: usize) {
        let columns = metrics.genre_columns();
        for chunk in GENRES
            .iter()
            .take(limit)
            .collect::<Vec<_>>()
            .chunks(columns)
        {
            ui.grid(columns, spacing::MD, |ui, column| {
                if let Some(genre) = chunk.get(column) {
                    if widgets::genre_tile(ui, tr(genre.label), genre.color, genre.icon).clicked() {
                        self.send(Message::SearchChanged(genre.query.into()));
                        self.send(Message::SearchSubmitted);
                    }
                }
            });
            ui.space(spacing::MD);
        }
    }

    fn draw_albums(
        &mut self,
        ui: &mut Ui,
        albums: &[am_core::Album],
        limit: usize,
        metrics: Metrics,
    ) {
        let columns = metrics.album_columns();
        for chunk in albums
            .iter()
            .take(limit)
            .collect::<Vec<_>>()
            .chunks(columns)
        {
            ui.grid(columns, spacing::XL, |ui, column| {
                if let Some(album) = chunk.get(column) {
                    let image = self.listed_artwork(album.artwork.as_ref());
                    let response =
                        widgets::album_card(ui, &album.title, &album.artist, image, app_dark(ui));
                    self.request_card_artwork(
                        response.rect.intersects(&ui.clip),
                        album.artwork.as_ref(),
                    );
                    if response.clicked() {
                        self.send(Message::OpenAlbum(album.id.0.clone()));
                    }
                }
            });
            ui.space(spacing::XL);
        }
    }

    fn draw_playlists(
        &mut self,
        ui: &mut Ui,
        playlists: &[am_core::Playlist],
        limit: usize,
        metrics: Metrics,
    ) {
        let columns = metrics.album_columns();
        for chunk in playlists
            .iter()
            .take(limit)
            .collect::<Vec<_>>()
            .chunks(columns)
        {
            ui.grid(columns, spacing::XL, |ui, column| {
                if let Some(playlist) = chunk.get(column) {
                    let image = self.listed_artwork(playlist.artwork.as_ref());
                    let subtitle = playlist.description.as_deref().unwrap_or(tr("Playlist"));
                    let response = widgets::album_card(
                        ui,
                        &playlist.name,
                        &widgets::fitted(subtitle, 120.0, 14.0),
                        image,
                        app_dark(ui),
                    );
                    self.request_card_artwork(
                        response.rect.intersects(&ui.clip),
                        playlist.artwork.as_ref(),
                    );
                    if response.clicked() {
                        self.send(Message::OpenPlaylist(playlist.id.0.clone()));
                    }
                }
            });
            ui.space(spacing::XL);
        }
    }

    fn track_audio(&mut self, app: &App, track: &am_core::Track) -> Option<am_core::AudioBadge> {
        if am_applemusic::radio::is_radio(&track.id.0) {
            return None;
        }
        if am_catalog::is_local(&track.id.0) && !app.local_quality_known(&track.id.0) {
            self.send(Message::ProbeLocalQuality(track.id.0.clone()));
        }
        app.audio_badge(track)
    }

    fn draw_tracks(&mut self, ui: &mut Ui, tracks: &[am_core::Track], limit: usize, app: &App) {
        let count = tracks.len().min(limit);
        let reorderable = self.drag_reorder.is_some();
        if reorderable {
            self.drag_rows.clear();
            // A drag that lost its page or its rows ends without a move.
            let alive = self.track_drag.as_ref().is_some_and(|drag| {
                self.drag_reorder.as_deref() == Some(drag.playlist.as_str()) && drag.from < count
            });
            if !alive {
                self.track_drag = None;
            }
        } else {
            // No page here can reorder: a drag in flight ends without a move.
            self.track_drag = None;
        }
        // Rows touch each other: only the hairline separates them.
        let spacing = std::mem::replace(&mut ui.spacing, 0.0);
        for (index, track) in tracks.iter().take(count).enumerate() {
            let divider = index + 1 < count;
            // A row far from the screen only takes its space. The margin keeps
            // the next rows reachable with the keyboard.
            let row = Rect::from_min_size(
                ui.next_pos(),
                vec2(ui.available_width(), widgets::TRACK_ROW),
            );
            if reorderable {
                // Even a row out of sight says where the list goes on, so a
                // carried row can land before or after it.
                self.drag_rows.push((index, row));
            }
            if !row.expand(192.0).intersects(&ui.clip) && !ui.ctx.accessibility() {
                let response = ui.allocate_response(row.size(), Sense::Hover);
                if ui.ctx.popup_open(response.id.with("ctx")) {
                    self.track_menu(ui, &response, track, app);
                }
                if divider {
                    widgets::track_divider(ui);
                }
                continue;
            }
            let active = app
                .now
                .as_ref()
                .is_some_and(|current| current.id == track.id);
            let image = self.listed_artwork(track.artwork.as_ref());
            let duration = am_platform::format_duration(track.duration_ms);
            let audio = self.track_audio(app, track);
            let row = widgets::TrackRow {
                title: &track.title,
                artist: &track.artist,
                duration: &duration,
                info: &track.info,
                audio,
                upload: app.upload_badge(&track.id.0),
                downloaded: app.is_downloaded(&track.id.0),
                playing: active && app.transport == am_audio::Transport::Playing,
            };
            // The row stays in its place, faded, while its copy is carried.
            let carried = self
                .track_drag
                .as_ref()
                .is_some_and(|drag| drag.from == index);
            let opacity = ui.opacity;
            if carried {
                ui.opacity = opacity * 0.3;
            }
            let (response, artist_clicked) = widgets::track_row(ui, &row, image, active, app.dark);
            if carried {
                ui.opacity = opacity;
            }
            if artist_clicked {
                self.send(Message::OpenTrackArtist {
                    id: track.id.0.clone(),
                    name: track.artist.clone(),
                });
            }
            self.request_visible_artwork(
                response.rect.intersects(&ui.clip),
                track.artwork.as_ref(),
            );
            if reorderable && self.track_drag.is_none() {
                if response.hovered {
                    ui.ctx.cursor = rust_glass::context::Cursor::Grab;
                }
                // A press that moves picks the row up; a click never does.
                let moved = response.pointer.is_some_and(|at| {
                    (at - ui.ctx.input.press_origin).length() > crate::track_drag::SLOP
                });
                if response.held && ui.ctx.dragged_id().is_none() && moved {
                    self.track_drag = Some(crate::track_drag::TrackDrag {
                        playlist: self.drag_reorder.clone().unwrap_or_default(),
                        from: index,
                        grab: ui.ctx.input.press_origin.y - response.rect.min.y,
                        zone: 0.0,
                        target: index,
                    });
                }
            }
            // A click that became a drag plays nothing.
            if self.track_drag.is_none() && response.clicked() {
                let (tracks, start) = self
                    .playlist_view
                    .queue_from(track, index)
                    .unwrap_or_else(|| (tracks.iter().take(count).cloned().collect(), index));
                self.send(if app.screen == Screen::Search {
                    Message::PlayFound { tracks, start }
                } else {
                    Message::PlayTracks { tracks, start }
                });
            }
            if response.rect.intersects(&ui.clip) || ui.ctx.popup_open(response.id.with("ctx")) {
                self.track_menu(ui, &response, track, app);
            }
            if divider {
                widgets::track_divider(ui);
            }
        }
        ui.spacing = spacing;
        if reorderable {
            self.finish_track_drag(ui, tracks, count, app);
        }
    }

    /// All the pages share one scrolled area: a page opened now starts from its
    /// top, one reached by going back from where it was left.
    fn start_page(&mut self, ui: &mut Ui, app: &App) {
        let behind = app.history.len();
        let before = self.on_screen.replace((app.screen.clone(), behind));
        let Some((before, depth)) = before.filter(|(before, _)| *before != app.screen) else {
            return;
        };
        let left = scroll_offset(ui, "apple-music-page").y;
        self.left_at.retain(|(screen, _)| *screen != before);
        self.left_at.push((before, left));
        if self.left_at.len() > 32 {
            self.left_at.remove(0);
        }
        let known = self
            .left_at
            .iter()
            .find(|(screen, _)| behind < depth && *screen == app.screen);
        let at = known.map_or(0.0, |(_, at)| *at);
        set_scroll_offset(ui, "apple-music-page", vec2(0.0, at));
    }

    /// Scrolls the page by itself while a row is carried to one of its edges,
    /// so a song travels inside a long playlist without the wheel. It runs
    /// before the page is laid out, with the same `ui` the area reads.
    fn scroll_for_drag(&mut self, ui: &mut Ui, app: &App, height: f32, metrics: Metrics) {
        // The drag lives only on the page it was picked up on. The page is
        // checked here, before it is drawn again, from what is open now.
        let open = self.track_drag.as_ref().is_some_and(|drag| {
            queue::carries(app, drag)
                || matches!(&app.screen, Screen::Playlist(id) if *id == drag.playlist)
                    && (local_playlist_row(&drag.playlist).is_some()
                        || app
                            .detail_playlist
                            .as_ref()
                            .is_some_and(|p| p.id.0 == drag.playlist && p.editable))
        });
        if self.track_drag.is_some() && !open {
            self.track_drag = None;
            return;
        }
        let Some(drag) = &mut self.track_drag else {
            return;
        };
        let Some(pointer) = ui.ctx.input.pointer else {
            return;
        };
        // The page itself: under the title bar, over the player bar.
        let view = rect(
            metrics.content_x,
            TITLE_BAR,
            metrics.content_width,
            height - TITLE_BAR,
        )
        .shrink2(vec2(0.0, metrics.bottom_inset));
        let delta = drag.auto_scroll(view, pointer.y, ui.ctx.dt);
        if delta == 0.0 {
            return;
        }
        let at = scroll_offset(ui, "apple-music-page");
        set_scroll_offset(ui, "apple-music-page", vec2(at.x, (at.y + delta).max(0.0)));
        ui.ctx.request_repaint();
    }

    /// Where the carried row would land, the line that shows it, the drop
    /// and the copy under the pointer. Runs once the rows are laid out.
    fn finish_track_drag(
        &mut self,
        ui: &mut Ui,
        tracks: &[am_core::Track],
        count: usize,
        app: &App,
    ) {
        let Some(pointer) = ui.ctx.input.pointer else {
            self.track_drag = None;
            return;
        };
        let Some(drag) = self.track_drag.clone() else {
            return;
        };
        let land = crate::track_drag::insertion(&self.drag_rows, drag.from, pointer, count);
        let target = land.unwrap_or(drag.from);
        if let Some(carried) = self.track_drag.as_mut() {
            carried.target = target;
        }
        if ui.ctx.input.released {
            self.track_drag = None;
            if let Some(to) = land.filter(|to| *to != drag.from) {
                self.send(Message::PlaylistEdit(
                    crate::playlist_edit::PlaylistEdit::Reorder {
                        playlist: drag.playlist,
                        from: drag.from,
                        to,
                    },
                ));
            }
            return;
        }
        if let Some(track) = tracks.get(drag.from) {
            self.draw_lifted_track(ui, app, track, &drag, pointer);
        }
        if let Some(y) = crate::track_drag::line_y(&self.drag_rows, drag.from, target) {
            let accent = crate::song_tone::accent(colors::SYSTEM_BLUE);
            let (x, width) = self.drag_rows.first().map_or_else(
                || (ui.max_rect.min.x, ui.available_width()),
                |(_, row)| (row.min.x, row.width()),
            );
            // On its own layer above the copy: the line stays visible even
            // where the plate of glass covers the rows.
            let layer = ui.ctx.layer(Id::new("carried line"), Order::Tooltip);
            let mut painter = ui.ctx.painter(layer, ui.clip);
            painter.fill(rect(x, y - 1.5, width, 3.0), Corner::Radius(1.5), accent);
            painter.fill(rect(x + 2.0, y - 5.0, 8.0, 8.0), Corner::Capsule, accent);
        }
    }

    /// The carried row on a plate of glass under the pointer. It is drawn on
    /// the tooltip layer, above every row: its widgets take the pointer first,
    /// so the rows under it stay still, and its response is dropped.
    fn draw_lifted_track(
        &mut self,
        ui: &mut Ui,
        app: &App,
        track: &am_core::Track,
        drag: &crate::track_drag::TrackDrag,
        pointer: Vec2,
    ) {
        let Some((x, width)) = self
            .drag_rows
            .iter()
            .find(|(index, _)| *index == drag.from)
            .or_else(|| self.drag_rows.first())
            .map(|(_, row)| (row.min.x, row.width()))
        else {
            return;
        };
        let at = Rect::from_min_size(
            vec2(x, pointer.y - drag.grab),
            vec2(width, widgets::TRACK_ROW),
        );
        let id = Id::new("carried track");
        let layer = ui.ctx.layer(id, Order::Tooltip);
        let mut material = ui.ctx.theme.regular;
        material.shadow *= 1.6;
        let mut glass = Glass::new(at.expand(8.0), Corner::Radius(12.0), material).presence(1.0);
        let surface = ui
            .ctx
            .prepare_glass(id.with("plate"), &mut glass, true)
            .surface();
        ui.painter().glass(&glass);
        let duration = am_platform::format_duration(track.duration_ms);
        let audio = self.track_audio(app, track);
        let view = widgets::TrackRow {
            title: &track.title,
            artist: &track.artist,
            duration: &duration,
            info: &track.info,
            audio,
            upload: app.upload_badge(&track.id.0),
            downloaded: app.is_downloaded(&track.id.0),
            playing: false,
        };
        let image = self.listed_artwork(track.artwork.as_ref());
        let dark = app.dark;
        // The copy sits on the tooltip layer above the page: drawn last, it
        // takes the pointer before the rows under it, which then stay still.
        // Its response is dropped: the row moves only when the pointer is let
        // go, and while it is held the rows ignore clicks anyway.
        let mut lifted = Ui::new(&mut *ui.ctx, layer, id.with("copy"), at);
        lifted.clip = ui.clip;
        lifted.spacing = 0.0;
        lifted.surface = surface;
        let _ = widgets::track_row(&mut lifted, &view, image, false, dark);
    }

    /// Asks for a yes, like the two below.
    fn draw_confirmation(&mut self, ctx: &mut Context) -> bool {
        let Some(confirm) = self.confirm.clone() else {
            return false;
        };
        let name;
        let (title, text, action, message) = match confirm {
            Confirm::RemoveDownloads { id, title } => {
                name = fill("Delete “{0}” from this PC?", &[&title]);
                (
                    name.as_str(),
                    tr(
                        "Only the downloaded files are deleted: the playlist or album stays \
                     on Apple Music.",
                    ),
                    tr("Delete"),
                    Message::RemoveDownloadGroup(id),
                )
            }
            Confirm::SignOut => (
                tr("Sign Out?"),
                tr(
                    "To listen to Apple Music you will have to sign in again. The music on \
                 this PC stays here.",
                ),
                tr("Sign Out"),
                Message::DisconnectAccount,
            ),
            Confirm::SpotifySignOut => (
                tr("Sign out of Spotify?"),
                tr("Spotify playlists will be removed from this view. Local songs and downloads stay on this PC."),
                tr("Sign Out"),
                Message::SpotifySignOut,
            ),
            Confirm::ClearHistory => (
                tr("Clear History?"),
                tr("The plays counted on this PC disappear. This cannot be undone."),
                tr("Clear"),
                Message::ClearHistory,
            ),
        };
        let mut open = true;
        let id = Id::new(("confirmation", title));
        let choice = alert(ctx, id, &mut open, title, text, &[tr("Cancel"), action]);
        if choice.is_some() || !open {
            self.confirm = None;
        }
        if choice == Some(1) {
            self.send(message);
        }
        choice.is_none() && open
    }

    /// Asks whether to install a new version now or later, and shows how far
    /// the download is. Returns true while the modal is open.
    fn draw_update(&mut self, ctx: &mut Context, app: &App) -> bool {
        use crate::update::Status;
        use crate::UpdateMessage;
        // The window has to close so that the new program can start.
        if app.updater.status == Status::Ready {
            ctx.close_window();
            return false;
        }
        // Not over the first start or a video.
        if !app.updater.asking || self.welcome.shown || self.video.on_screen() {
            return false;
        }
        let mut open = true;
        match &app.updater.status {
            Status::Available(release) => {
                let action = if release.installs_itself() {
                    tr("Install Now")
                } else {
                    tr("Download")
                };
                // One button under the other: side by side, "later" doesn't fit
                // in every language.
                let mut choice = None;
                let id = Id::new(("update", release.version.as_str()));
                modal(ctx, id, &mut open, 300.0, |ui| {
                    ui.align = Align::Center;
                    ui.subheading(tr("Update Available"));
                    let soft = ui.surface.secondary_color();
                    let style = TextStyle::new(ui.ctx.theme.body_size).align(TextAlign::Center);
                    let text = fill(
                        "Version {0} is ready. You are using version {1}.",
                        &[&release.version, &env!("CARGO_PKG_VERSION")],
                    );
                    ui.styled_text(&text, style, soft);
                    ui.space(8.0);
                    let width = ui.available_width();
                    let install = Button::new(action).kind(ButtonKind::Prominent).width(width);
                    if ui.add(install).clicked() {
                        choice = Some(UpdateMessage::Install);
                    }
                    let later = Button::new(tr("Remind Me Later")).width(width);
                    if ui.add(later).clicked() {
                        choice = Some(UpdateMessage::Later);
                    }
                });
                // Escape is "later" too.
                if let Some(choice) = choice.or((!open).then_some(UpdateMessage::Later)) {
                    self.send(Message::Update(choice));
                }
            }
            Status::Downloading(release, percent) => {
                let choice = alert(
                    ctx,
                    Id::new(("update-download", release.version.as_str())),
                    &mut open,
                    &fill("Downloading the update… {0}%", &[percent]),
                    tr("The app restarts by itself when the download is finished."),
                    &[tr("Cancel")],
                );
                if choice.is_some() || !open {
                    self.send(Message::Update(UpdateMessage::Cancel));
                }
            }
            _ => return false,
        }
        true
    }

    /// Draws the confirmation before a playlist delete edit is sent.
    /// Returns true while the modal is open, so global shortcuts stay inactive.
    fn draw_playlist_deletion_confirmation(&mut self, ctx: &mut Context) -> bool {
        let Some(confirmation) = self.playlist_deletion.clone() else {
            return false;
        };
        let mut open = true;
        let choice = alert(
            ctx,
            Id::new(("playlist-delete-confirmation", confirmation.id.clone())),
            &mut open,
            tr("Delete Playlist?"),
            &fill(
                "Delete the playlist “{0}”? This cannot be undone.",
                &[&confirmation.name],
            ),
            &[tr("Cancel"), tr("Delete")],
        );
        if choice.is_some() || !open {
            self.playlist_deletion = None;
        }
        if choice == Some(1) {
            let edit = if confirmation.local {
                crate::playlist_edit::PlaylistEdit::DeleteLocalPlaylist {
                    playlist: confirmation.id,
                }
            } else {
                crate::playlist_edit::PlaylistEdit::DeletePlaylist {
                    playlist: confirmation.id,
                }
            };
            self.send(Message::PlaylistEdit(edit));
        }
        choice.is_none() && open
    }

    /// Draws the confirmation before a track is removed from the library.
    /// Returns true while the modal is open, so global shortcuts stay inactive.
    fn draw_track_deletion_confirmation(&mut self, ctx: &mut Context) -> bool {
        let Some(confirmation) = self.track_deletion.clone() else {
            return false;
        };
        let mut open = true;
        let choice = alert(
            ctx,
            Id::new(("track-delete-confirmation", confirmation.track.id.0.clone())),
            &mut open,
            tr("Delete Song?"),
            &fill(
                "Delete “{0}” from the library? This cannot be undone. The audio file on \
                 this PC is not deleted.",
                &[&confirmation.track.title],
            ),
            &[tr("Cancel"), tr("Delete")],
        );
        if choice.is_some() || !open {
            self.track_deletion = None;
        }
        if choice == Some(1) {
            self.playlist_deletion = None;
            self.send(Message::RemoveTrackFromLibrary(Box::new(
                confirmation.track,
            )));
        }
        choice.is_none() && open
    }

    /// Ctrl+V where a cover can be chosen takes the picture that was copied.
    /// `words` were copied too, or instead: a field being written in gets them.
    fn paste_cover(&self, app: &App, words: bool) {
        if words && self.text_editing {
            return;
        }
        if let Some(window) = &self.properties {
            let id = window.track.id.0.clone();
            self.send(Message::TrackMenu(
                crate::track_menu::TrackMenuMessage::PastePicture(id),
            ));
        } else if app.screen == Screen::NewPlaylist {
            self.send(Message::PlaylistCover(CoverMessage::Paste));
        } else if app.screen == Screen::ImportTrack && !app.local_editor.audio.is_empty() {
            self.send(Message::Editor(
                crate::local_editor::EditorMessage::PasteCover,
            ));
        }
    }

    fn handle_keyboard(&self, ctx: &mut Context) {
        let held = ctx.input.modifiers;
        if held.command && ctx.input.take_key(rust_glass::input::Key::Char('f')) {
            self.send(Message::KeysPressed(vec!["find".to_string()]));
        }
        if self.text_editing || held.command || ctx.input.preedit.is_some() {
            return;
        }
        let shortcuts = [
            (rust_glass::input::Key::Space, "space"),
            (rust_glass::input::Key::Escape, "escape"),
            (rust_glass::input::Key::Left, "left"),
            (rust_glass::input::Key::Right, "right"),
            (rust_glass::input::Key::Char('n'), "n"),
            (rust_glass::input::Key::Char('p'), "p"),
            (rust_glass::input::Key::Char('m'), "m"),
            (rust_glass::input::Key::Char('s'), "s"),
            (rust_glass::input::Key::Char('r'), "r"),
            (rust_glass::input::Key::Char('+'), "+"),
            (rust_glass::input::Key::Char('-'), "-"),
        ];
        for (key, name) in shortcuts {
            if ctx.input.take_key(key) {
                self.send(Message::KeysPressed(vec![name.to_string()]));
            }
        }
    }
}

fn app_dark(ui: &Ui) -> bool {
    ui.ctx.theme.dark
}

impl AppTrait for GlassApp {
    fn window_created(&mut self, window: &rust_glass::winit::window::Window) {
        tracing::info!("native window created");
        self.window = WindowHandle::of(window);
        self.window_maximized = window.is_maximized();
        if let Some(handle) = self.window {
            handle.install(window);
        }
        self.capture_window_size(window);
        let input = self.input.clone();
        let commands = self.input.clone();
        crate::media_session::install(window, move |message| {
            let _ = commands.send(message);
        });
        crate::taskbar::install(window, move |button| {
            let _ = input.send(match button {
                crate::taskbar::Button::Previous => Message::Previous,
                crate::taskbar::Button::TogglePlay => Message::TogglePlay,
                crate::taskbar::Button::Next => Message::Next,
            });
        });
    }

    fn window_resized(&mut self, window: &rust_glass::winit::window::Window) {
        self.window_maximized = window.is_maximized();
        self.capture_window_size(window);
    }

    fn window_visibility_changed(&mut self, ctx: &mut Context, visible: bool) {
        if !visible {
            self.suspend_motion();
            self.card_motion.stop_all(ctx);
        }
    }

    fn file_dropped(&mut self, _ctx: &mut Context, path: &std::path::Path) {
        use crate::track_menu::TrackMenuMessage;
        // An image dropped on the open Properties window is the new cover.
        if let Some(window) = &self.properties {
            if crate::local_editor::has_extension(path, &crate::pictures::IMAGES) {
                self.send(Message::TrackMenu(TrackMenuMessage::DropPicture(
                    window.track.id.0.clone(),
                    path.to_path_buf(),
                )));
            }
            return;
        }
        let on_new_playlist = self.app.lock().screen == Screen::NewPlaylist;
        if on_new_playlist && crate::local_editor::has_extension(path, &crate::pictures::IMAGES) {
            self.send(Message::PlaylistCover(CoverMessage::Dropped(
                path.to_path_buf(),
            )));
            return;
        }
        let dropped = crate::local_editor::EditorMessage::Dropped(path.to_path_buf());
        self.send(Message::Editor(dropped));
    }

    fn close_requested(&mut self, _: &mut Context) -> bool {
        tracing::info!("native window close requested");
        let mut app = self.app.lock();
        let size = self
            .last_window_size
            .unwrap_or((self.window_points.x, self.window_points.y));
        if size.0.is_finite() && size.1.is_finite() && size.0 > 0.0 && size.1 > 0.0 {
            app.window_size = Some(size);
        }
        app.save_config_if_changed();
        app.save_session_state();
        true
    }

    fn setup(&mut self, ctx: &mut Context) {
        tracing::info!("glass app setup");
        *self.waker.lock() = ctx.waker();
        if !self.install_fonts(ctx) {
            self.send(Message::LoadFonts);
        }
        if !ctx.text.has_family(crate::fonts::APPLE_EMOJI) {
            self.send(Message::FindEmoji);
        }
        ctx.theme.accent = colors::SYSTEM_BLUE;
        ctx.theme.title_size = typography::TITLE_LARGE;
        ctx.theme.body_size = typography::BODY;
        ctx.theme.caption_size = typography::META;
        ctx.theme.control_height = 44.0;
        ctx.theme.spacing = spacing::MD;
        ctx.theme.glass_tint = 0.35;
        // The player bar goes over the covers and the lyrics, dark even in the
        // light appearance: its icons have to stay readable there.
        ctx.theme.adaptive = true;
    }

    /// The graphics driver was reset: every picture has to be sent again.
    fn images_lost(&mut self, _: &mut Context) {
        tracing::warn!("graphics device reset: uploading the pictures again");
        crate::glyphs::forget_images();
        let urls = self.covers.clear();
        self.artwork_requested.get_mut().clear();
        self.card_motion.forget_images();
        self.big_player.motion.forget_image();
        self.welcome.forget_images();
        self.send(Message::ArtworksEvicted(urls));
    }

    fn update(&mut self, ctx: &mut Context, _: &FrameInfo) {
        self.receive_fonts(ctx);
        let notifications = {
            let mut app = self.app.lock();
            app.announce_status();
            app.take_notifications()
        };
        for (icon, text) in notifications {
            ctx.toast(icon, text);
        }
        self.upload_artwork(ctx);
        self.text_editing = false;
        // Only the page being drawn can have its rows reordered.
        self.drag_reorder = None;
        self.window_points = ctx.screen.size() * ctx.zoom;
        let chosen = self.app.lock().config().ui.scale;
        self.chosen_zoom = zoom_in(self.window_points, chosen);
        if !self.big_player.fullscreen {
            let zoom = self.chosen_zoom;
            if (ctx.zoom - zoom).abs() > 0.01 {
                ctx.zoom = zoom;
                ctx.request_repaint();
            }
        }
        let shared = self.app.clone();
        let (request, signed_in) = {
            let app = shared.lock();
            let signed_in = app.services.apple.read().is_some();
            (video::Request::of(&app), signed_in)
        };
        if !signed_in {
            self.forget_videos();
        }
        if self.draw_video(ctx, request) {
            #[cfg(target_os = "linux")]
            self.handle_window_input(ctx, Metrics::new(ctx.screen.width(), ctx.screen.height()));
            if !self.video.full {
                self.draw_window_buttons(ctx);
            }
            video::title_insets();
            self.handle_keyboard(ctx);
            return;
        }
        let app = shared.lock();
        // Read before a text field takes the words.
        let words = !ctx.input.text.is_empty();
        let pasted =
            ctx.input.modifiers.command && ctx.input.take_key(rust_glass::input::Key::Char('v'));
        let playing = app.transport == am_audio::Transport::Playing;
        widgets::follow_music(ctx, playing.then(|| app.services.engine.levels()));
        self.prepare_pictures(&app);
        self.sync_nav(&app.screen);
        let width = ctx.screen.width();
        let height = ctx.screen.height();
        let window_size = (self.window_points.x, self.window_points.y);
        if self.last_window_size != Some(window_size)
            && !self.big_player.fullscreen
            && !self.video.full
        {
            self.last_window_size = Some(window_size);
            self.send(Message::WindowResized(window_size.0, window_size.1));
        }
        let metrics = Metrics::new(width, height);
        ctx.theme.dark = app.dark;
        self.draw_glow(ctx, &app);
        ctx.theme.accent = crate::song_tone::fill(colors::SYSTEM_BLUE);
        ctx.theme.title_size = typography::TITLE_LARGE;
        ctx.theme.body_size = typography::BODY;
        ctx.theme.caption_size = typography::META;
        ctx.theme.control_height = 44.0;
        ctx.theme.spacing = spacing::MD;
        ctx.theme.regular = theme::button(app.dark);
        ctx.theme.thick = theme::raised(app.dark);
        ctx.theme.clear = theme::control();
        ctx.theme.lens = theme::lens();
        ctx.theme.blob = Material {
            tint: Some(colors::GLASS_LENS),
            ..Material::BLOB
        };
        ctx.clear_color = colors::canvas(app.dark);

        if self.draw_welcome(ctx, &app) {
            #[cfg(target_os = "linux")]
            self.handle_window_input(ctx, metrics);
            self.draw_window_buttons(ctx);
            chrome::set_title_bar_insets(84.0, 0.0);
            return;
        }

        let full_player = matches!(app.screen, Screen::FullPlayer);
        // Nothing of the page shows below the immersive player.
        let covered = self.big_player.covers && !full_player;
        if covered {
        } else if matches!(app.screen, Screen::Lyrics) {
            self.draw_lyrics(ctx, &app, metrics);
        } else {
            region(
                ctx,
                "page-content",
                rect(
                    metrics.content_x,
                    TITLE_BAR,
                    metrics.content_width,
                    height - TITLE_BAR,
                ),
                |ui| {
                    // While a row is carried to an edge, the page scrolls by
                    // itself: it moves the page this frame is drawn with.
                    self.scroll_for_drag(ui, &app, height, metrics);
                    self.start_page(ui, &app);
                    search::back_to_top(ui, &app);
                    let content_width = ui.available_width().min(1280.0);
                    ScrollArea::new()
                        .id("apple-music-page")
                        .content_width(content_width)
                        .insets(
                            spacing::SM,
                            if full_player {
                                spacing::XL
                            } else {
                                metrics.bottom_inset
                            },
                        )
                        // These covers run behind the title bar.
                        .fade(
                            if matches!(app.screen, Screen::Album(_) | Screen::Playlist(_)) {
                                24.0
                            } else {
                                0.0
                            },
                            24.0,
                        )
                        .show(ui, |ui| self.draw_page(ui, &app, metrics));
                },
            );
        }

        if covered {
        } else if metrics.sidebar {
            self.draw_sidebar(ctx, &app, height);
        } else if !full_player {
            self.draw_compact_tabs(ctx, metrics);
        }
        if !full_player {
            // The sidebar already has an account entry.
            if !metrics.sidebar && !covered {
                self.draw_account_fab(ctx, &app);
            }
            if !covered {
                self.draw_player(ctx, &app, metrics);
            }
            self.draw_big_player(ctx, &app);
        }
        self.follow_fullscreen(ctx, !full_player);
        #[cfg(target_os = "linux")]
        self.handle_window_input(ctx, metrics);
        self.draw_window_buttons(ctx);
        chrome::set_title_bar_insets(84.0, if metrics.sidebar { 0.0 } else { 72.0 });
        // A carried row keeps the hand closed wherever the pointer goes.
        if self.track_drag.is_some() {
            ctx.cursor = rust_glass::context::Cursor::Grab;
        }
        drop(app);
        let confirming_playlist_delete =
            self.draw_confirmation(ctx) | self.draw_playlist_deletion_confirmation(ctx);
        let confirming_track_delete = self.draw_track_deletion_confirmation(ctx);
        let showing_properties = self.draw_properties(ctx);
        let showing_update = self.draw_update(ctx, &shared.lock());
        if pasted && !confirming_playlist_delete && !confirming_track_delete {
            self.paste_cover(&shared.lock(), words);
        }
        if !confirming_playlist_delete
            && !confirming_track_delete
            && !showing_properties
            && !showing_update
        {
            self.handle_keyboard(ctx);
        }
    }
}

/// The narrowest and lowest window the pages are drawn for.
const SMALLEST: Vec2 = vec2(390.0, 480.0);

/// How much larger everything is drawn: the size `chosen`, but never so large that
/// the pages no longer fit in the window.
fn zoom_in(window: Vec2, chosen: f32) -> f32 {
    if !chosen.is_finite() {
        return 1.0;
    }
    let chosen = chosen.clamp(0.5, 3.0);
    let room = (window.x / SMALLEST.x).min(window.y / SMALLEST.y);
    chosen.min(room.max(1.0))
}

use rust_glass::App as AppTrait;

pub fn run(services: Arc<Services>, link: Option<String>) -> Result<(), String> {
    let (app, initial_task) = App::new(services);
    let saved_window_size = app.window_size;
    let window_size = saved_window_size.unwrap_or((1440.0, 900.0));
    // A saved size is a preference, not a reason to open off-screen or with
    // a transient platform size. Always fit the initial request to the monitor.
    let shrink_to_fit = true;
    // Never let the minimum override a size the user explicitly saved.
    let min_size = match saved_window_size {
        Some((width, height)) => (390.0_f32.min(width), 480.0_f32.min(height)),
        None => (390.0, 600.0),
    };
    let shared_app = Arc::new(Mutex::new(app));
    let (input, receiver) = tokio::sync::mpsc::unbounded_channel();
    let waker = Arc::new(Mutex::new(None));
    let pending_artwork = Arc::new(Mutex::new(Vec::new()));
    let initial_task = Task::batch([
        initial_task,
        Task::done(Message::LoadPlaylists),
        Task::done(Message::LoadCollections),
        Task::done(Message::Update(crate::UpdateMessage::Check {
            asked: false,
        })),
        link.map_or_else(Task::none, |link| Task::done(Message::OutsideLink(link))),
    ]);
    crate::links::listen(input.clone());
    let dispatcher_app = shared_app.clone();
    let dispatcher_input = input.clone();
    let dispatcher_waker = waker.clone();
    let dispatcher_artwork = pending_artwork.clone();
    let (shutdown, shutdown_receiver) = oneshot::channel();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;

    let dispatcher = std::thread::Builder::new()
        .name("apple-music-async-ui".into())
        .spawn(move || {
            runtime.block_on(dispatch_loop(
                dispatcher_app,
                dispatcher_input,
                receiver,
                dispatcher_waker,
                dispatcher_artwork,
                initial_task,
                shutdown_receiver,
            ));
        })
        .map_err(|error| error.to_string())?;

    let options = Options {
        title: "Apple Music".into(),
        size: window_size,
        decorations: !cfg!(any(target_os = "windows", target_os = "linux")),
        // On the Mac the title bar is the system's own, in the system's colours.
        title_bar_follows_theme: !cfg!(target_os = "macos"),
        shrink_to_fit,
        min_size: Some(min_size),
        icon: crate::app_icon::load(),
        // On Linux use the high-performance adapter. There is no frame cap: the
        // window follows the refresh rate of the monitor it is on.
        low_power: !cfg!(target_os = "linux"),
        ..Options::default()
    };
    tracing::info!("starting native event loop");
    let session_app = shared_app.clone();
    let result = rust_glass::run(
        options,
        GlassApp {
            app: shared_app,
            input,
            waker,
            pending_artwork,
            lyrics_view: Default::default(),
            glow: Default::default(),
            covers: Default::default(),
            artwork_requested: Default::default(),
            window: None,
            window_maximized: false,
            last_window_size: None,
            window_points: vec2(1440.0, 900.0),
            fonts: crate::fonts::Fonts::default(),
            chosen_zoom: 1.0,
            seeking: false,
            nav_index: 0,
            library_tab: 0,
            text_editing: false,
            links_requested: Default::default(),
            playlist_view: Default::default(),
            big_player: Default::default(),
            card_motion: Default::default(),
            drag_reorder: None,
            track_drag: None,
            drag_rows: Vec::new(),
            on_screen: None,
            left_at: Vec::new(),
            playlist_deletion: None,
            confirm: None,
            track_deletion: None,
            properties: None,
            welcome: Default::default(),
            video: Default::default(),
            sound: Default::default(),
            turn: Default::default(),
        },
    );
    tracing::info!(?result, "native event loop returned");
    let _ = shutdown.send(());
    dispatcher
        .join()
        .map_err(|_| "asynchronous dispatcher stopped".to_string())?;
    // The dispatcher is stopped: no later tick can overwrite this final state.
    {
        let mut app = session_app.lock();
        app.save_config_if_changed();
        app.save_session_state();
    }
    result
}

#[cfg(test)]
pub(crate) mod preview_tests {
    use super::*;
    use rust_glass::headless::Headless;

    fn artwork() -> am_core::Artwork {
        am_core::Artwork {
            url_template: "preview://cover/{w}/{h}".into(),
            width: Some(256),
            height: Some(256),
        }
    }

    pub(super) fn track(index: usize) -> am_core::Track {
        let titles = ["Velvet Lights", "Blue Hour", "Afterglow", "Night Drive"];
        am_core::Track {
            id: am_core::Id::new(format!("preview-{index}")),
            title: titles[index % titles.len()].into(),
            artist: "Studio Aurora".into(),
            album: "Chromatic Studies".into(),
            album_id: None,
            artist_id: None,
            artwork: Some(artwork()),
            duration_ms: Some(224_000),
            disc_number: Some(1),
            track_number: Some(index as u32 + 1),
            qualities: Vec::new(),
            has_lyrics: false,
            is_favourite: false,
            info: am_core::TrackInfo {
                explicit: index % 3 == 1,
                genre: Some("Electronic".into()),
                audio: Some(if index % 4 == 3 {
                    am_core::AudioBadge::DolbyAtmos
                } else {
                    am_core::AudioBadge::Lossless
                }),
            },
        }
    }

    fn cover_pixels() -> Vec<u8> {
        let mut pixels = Vec::with_capacity(256 * 256 * 4);
        for y in 0..256 {
            for x in 0..256 {
                let dx = x as f32 - 188.0;
                let dy = y as f32 - 76.0;
                let rgb = if dx * dx + dy * dy < 110.0 * 110.0 {
                    [91, 134, 240]
                } else if x + y < 230 {
                    [232, 48, 138]
                } else {
                    [38, 30, 58]
                };
                pixels.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
            }
        }
        pixels
    }

    pub(crate) async fn services() -> Arc<Services> {
        let db = am_db::Db::open_memory().await.expect("preview database");
        let apple = Arc::new(parking_lot::RwLock::new(
            None::<Arc<am_applemusic::AppleClient>>,
        ));
        let config = am_config::Config::default();
        let (engine, events) = am_audio::Engine::spawn(am_audio::EngineConfig::default())
            .expect("preview audio engine");
        let root =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/ui-preview-state");
        let session = am_applemusic::SessionStore::new(root.join("session.json"));
        let key_source: Arc<dyn am_applemusic::KeySource> =
            Arc::new(am_applemusic::FpsKeySource::new(
                reqwest::Client::new(),
                session.clone(),
                root.join("fps.der"),
            ));
        Arc::new(Services {
            catalog: am_catalog::Catalog::with_shared(db, apple.clone()),
            engine,
            events: Mutex::new(events),
            config: Mutex::new(config),
            paths: am_config::Paths {
                config_file: root.join("config.toml"),
                data_dir: root.clone(),
                cache_dir: root.clone(),
                log_dir: root.clone(),
                artwork_cache: root.clone(),
                token_cache: root,
            },
            artwork_http: reqwest::Client::new(),
            platform: am_platform::PlatformInfo::current(),
            key_source,
            ram_cache: Arc::new(am_applemusic::RamCachePolicy::new(false)),
            apple,
            session,
            storefront: Mutex::new(am_core::Storefront::default()),
        })
    }

    #[test]
    fn the_app_grows_only_as_far_as_the_window_allows() {
        let large = vec2(1440.0, 960.0);
        assert_eq!(zoom_in(large, 1.5), 1.5);
        assert_eq!(zoom_in(large, 3.0), 2.0);
        assert_eq!(zoom_in(large, 0.8), 0.8);
        // The smallest window keeps the usual size, and a broken file too.
        assert_eq!(zoom_in(SMALLEST * 0.9, 2.0), 1.0);
        assert_eq!(zoom_in(large, f32::NAN), 1.0);
    }

    #[test]
    fn a_small_cover_is_not_enlarged() {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(256, 256)
            .write_to(&mut png, image::ImageFormat::Png)
            .expect("png");
        let cover = decode_artwork("small".into(), png.get_ref()).expect("decoded");
        assert_eq!(cover.image.dimensions(), (256, 256));
        assert!(decode_artwork("broken".into(), b"not an image").is_none());
    }

    #[tokio::test]
    async fn signed_artwork_variants_are_deduplicated() {
        let services = services().await;
        let (mut app, _) = App::new(services);
        let art = |signature: &str| {
            am_core::Artwork {
            url_template: format!(
                "https://store-033.blobstore.apple.com/sq/image?X-Amz-Date=20261220T120000Z&X-Amz-Signature={signature}"
            ),
            width: None,
            height: None,
        }
        };
        drop(app.dispatch(Message::PrefetchArtworks(vec![art("one"), art("two")])));
        assert_eq!(app.artwork_pending.len(), 1);
        drop(app.dispatch(Message::PrefetchArtworks(vec![art("three")])));
        assert_eq!(app.artwork_pending.len(), 1);
    }

    #[tokio::test]
    async fn account_sync_wakes_only_when_visible_data_changes() {
        let services = services().await;
        let (mut app, _) = App::new(services.clone());
        let snapshot = |pins| crate::AccountSyncSnapshot {
            playlists: Vec::new(),
            pins: Ok(pins),
            song_pins: None,
            library: None,
            favourites: None,
            open_playlist: None,
            open_playlist_edit_generation: 0,
        };

        let _ = app.dispatch(Message::AccountSyncLoaded {
            generation: 0,
            result: Ok(snapshot(Vec::new())),
        });
        assert!(!app.account_sync_changed);
        assert!(!should_wake_renderer(false, true, app.account_sync_changed));

        let _ = app.dispatch(Message::AccountSyncLoaded {
            generation: 0,
            result: Ok(snapshot(vec![("p.1".to_string(), None)])),
        });
        assert!(app.account_sync_changed);
        assert!(should_wake_renderer(false, true, app.account_sync_changed));

        assert!(!should_wake_renderer(true, false, false));
        assert!(should_wake_renderer(false, false, false));
        services.engine.shutdown();
    }

    #[tokio::test]
    async fn a_partial_read_of_the_favourites_takes_none_away() {
        let services = services().await;
        let (mut app, _) = App::new(services.clone());
        let mut read = |rows: &[usize], complete| {
            let tracks = rows.iter().map(|&row| track(row)).collect();
            let _ = app.dispatch(Message::AccountSyncLoaded {
                generation: 0,
                result: Ok(crate::AccountSyncSnapshot {
                    playlists: Vec::new(),
                    pins: Ok(Vec::new()),
                    song_pins: None,
                    library: None,
                    favourites: Some(Ok(am_catalog::AppleFavourites { tracks, complete })),
                    open_playlist: None,
                    open_playlist_edit_generation: 0,
                }),
            });
            app.favourites.len()
        };
        assert_eq!(read(&[1, 2], true), 2);
        assert_eq!(read(&[3], false), 3);
        assert_eq!(read(&[3], true), 1);
        services.engine.shutdown();
    }

    #[tokio::test]
    async fn local_audio_badge_waits_for_file_measurement() {
        let services = services().await;
        let (mut app, _) = App::new(services.clone());
        let mut local = track(0);
        local.id = am_core::Id::new("local:1");
        // The advertised badge must not be enough for a local row.
        local.info.audio = Some(am_core::AudioBadge::Lossless);
        assert_eq!(app.audio_badge(&local), None);

        app.local_quality
            .insert(local.id.0.clone(), am_core::QualityTier::Standard);
        assert_eq!(app.audio_badge(&local), None);
        app.local_quality
            .insert(local.id.0.clone(), am_core::QualityTier::HiResLossless);
        assert_eq!(
            app.audio_badge(&local),
            Some(am_core::AudioBadge::HiResLossless)
        );
        services.engine.shutdown();
    }

    #[tokio::test]
    async fn settings_are_saved_without_a_button() {
        let mut services = services().await;
        let dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/autosave-test");
        std::fs::create_dir_all(&dir).expect("test directory");
        let path = dir.join("config.toml");
        Arc::get_mut(&mut services)
            .expect("sole owner")
            .paths
            .config_file = path.clone();
        std::fs::write(&path, "not valid toml [").expect("broken config");
        let (mut app, _) = App::new(services.clone());

        let _ = app.dispatch(Message::Tick);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "not valid toml [");

        let _ = app.dispatch(Message::SetAppearance(crate::Appearance::Dark));
        let _ = app.dispatch(Message::Tick);
        let saved = am_config::Config::load_strict(&path).expect("saved config");
        assert_eq!(saved.ui.dark, app.dark);
        let backup = std::fs::read_to_string(path.with_extension("toml.bak")).unwrap();
        assert_eq!(backup, "not valid toml [");
        services.engine.shutdown();
    }

    pub(super) fn preview_app(services: Arc<Services>) -> GlassApp {
        let (mut app, _) = App::new(services);
        let tracks = (0..4).map(track).collect::<Vec<_>>();
        app.library.tracks = tracks.clone();
        app.library.albums = (0..5)
            .map(|index| am_core::Album {
                id: am_core::Id::new(format!("album-{index}")),
                title: [
                    "Chromatic Studies",
                    "Soft Focus",
                    "Blue Hour",
                    "New Shapes",
                    "Afterglow",
                ][index]
                    .into(),
                artist: "Studio Aurora".into(),
                artwork: Some(artwork()),
                track_count: Some(4),
                release_date: None,
                best_quality: None,
                about: Default::default(),
            })
            .collect();
        app.now = tracks.first().cloned();
        app.duration_ms = tracks.first().and_then(|track| track.duration_ms);
        app.position_ms = 68_000;
        app.transport = am_audio::Transport::Paused;
        let (input, _receiver) = tokio::sync::mpsc::unbounded_channel();
        GlassApp {
            app: Arc::new(Mutex::new(app)),
            input,
            waker: Arc::new(Mutex::new(None)),
            video: Default::default(),
            sound: Default::default(),
            turn: Default::default(),
            pending_artwork: Arc::new(Mutex::new(Vec::new())),
            lyrics_view: Default::default(),
            glow: Default::default(),
            covers: Default::default(),
            artwork_requested: Default::default(),
            window: None,
            window_maximized: false,
            last_window_size: None,
            window_points: vec2(1440.0, 900.0),
            fonts: crate::fonts::Fonts::default(),
            chosen_zoom: 1.0,
            seeking: false,
            nav_index: 0,
            library_tab: 0,
            text_editing: false,
            links_requested: Default::default(),
            playlist_view: Default::default(),
            big_player: Default::default(),
            card_motion: Default::default(),
            drag_reorder: None,
            track_drag: None,
            drag_rows: Vec::new(),
            on_screen: None,
            left_at: Vec::new(),
            playlist_deletion: None,
            confirm: None,
            track_deletion: None,
            properties: None,
            welcome: welcome::Welcome::dismissed(),
        }
    }

    fn render(app: &mut GlassApp, width: u32, height: u32, name: &str) {
        let mut headless = Headless::new(width, height, 1.0).expect("GPU headless renderer");
        app.setup(&mut headless.ctx);
        app.covers = Default::default();
        let cover = headless.ctx.add_image(256, 256, cover_pixels());
        let soft = lyrics::backdrop(&image::DynamicImage::ImageRgba8(
            image::RgbaImage::from_raw(256, 256, cover_pixels()).expect("cover"),
        ));
        let color = crate::song_tone::dominant(&soft);
        let soft = headless.ctx.add_image(64, 64, soft.into_raw());
        app.covers
            .insert("preview://cover/800/800".into(), cover, Some(soft));
        app.covers.set_color("preview://cover/800/800", color);
        // The same picture, as one chosen on this computer.
        let chosen = headless.ctx.add_image(256, 256, cover_pixels());
        app.covers.insert("file:preview".into(), chosen, None);
        // A green cover, for the song of another album.
        let other = image::RgbaImage::from_pixel(64, 64, image::Rgba([20, 160, 70, 255]));
        let color = crate::song_tone::dominant(&other);
        let other = other.into_raw();
        let cover = headless.ctx.add_image(64, 64, other.clone());
        let soft = headless.ctx.add_image(64, 64, other);
        app.covers
            .insert("preview://other/800/800".into(), cover, Some(soft));
        app.covers.set_color("preview://other/800/800", color);
        // Long enough for the springs to settle.
        for _ in 0..90 {
            headless.step(app, 1.0 / 60.0, &[]);
        }
        headless.step(app, 1.0 / 60.0, &[]);
        headless.step(app, 1.0 / 60.0, &[]);
        let pixels = headless.pixels();
        let directory =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/ui-previews");
        std::fs::create_dir_all(&directory).expect("preview directory");
        image::save_buffer(
            directory.join(format!("{name}.png")),
            &pixels,
            width,
            height,
            image::ColorType::Rgba8,
        )
        .expect("save UI preview");
        assert!(pixels.iter().any(|channel| *channel != 255));
    }

    /// Renders the page with the track menu opened at `at`.
    fn render_menu(app: &mut GlassApp, width: u32, height: u32, at: Vec2, name: &str) {
        use rust_glass::input::Event;
        let mut headless = Headless::new(width, height, 1.0).expect("GPU headless renderer");
        app.setup(&mut headless.ctx);
        app.covers = Default::default();
        headless.step(app, 1.0 / 60.0, &[]);
        headless.step(app, 1.0 / 60.0, &[Event::PointerMoved(at)]);
        headless.step(app, 1.0 / 60.0, &[Event::SecondaryDown]);
        for _ in 0..60 {
            headless.step(app, 1.0 / 60.0, &[]);
        }
        let directory =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/ui-previews");
        image::save_buffer(
            directory.join(format!("{name}.png")),
            &headless.pixels(),
            width,
            height,
            image::ColorType::Rgba8,
        )
        .expect("save UI preview");
    }

    #[tokio::test]
    #[ignore = "requires a GPU; writes visual previews under target/ui-previews"]
    async fn render_liquid_glass_previews() {
        let services = services().await;
        let mut app = preview_app(services.clone());
        render(&mut app, 1440, 900, "desktop-light");
        app.app.lock().screen = Screen::Search;
        render(&mut app, 430, 860, "compact-search");
        app.app.lock().screen = Screen::Home;
        app.app.lock().dark = true;
        render(&mut app, 1280, 800, "desktop-dark");
        {
            let mut state = app.app.lock();
            state.dark = false;
            state.screen = Screen::Album("preview-album".into());
            state.detail_title = "Music, Fashion, Film".into();
            state.detail_tracks = state.library.tracks.clone();
            state.detail_artwork = Some(artwork());
        }
        render(&mut app, 390, 844, "compact-album");
        {
            let mut state = app.app.lock();
            state.screen = Screen::Favourites;
            state.favourites = state.library.tracks.clone();
            state.favourite_ids = state.favourites.iter().map(|t| t.id.0.clone()).collect();
            state.local_playlists = vec![am_db::Playlist {
                id: 1,
                name: "Summer Trip".into(),
                description: None,
                apple_id: None,
                items: Vec::new(),
            }];
        }
        render(&mut app, 1440, 900, "desktop-favourites");
        render_menu(
            &mut app,
            1440,
            900,
            vec2(600.0, 250.0),
            "desktop-track-menu",
        );
        app.app.lock().screen = Screen::NewPlaylist;
        render(&mut app, 900, 600, "small-new-playlist");
        {
            let mut state = app.app.lock();
            state.screen = Screen::Playlists;
            state.local_covers.insert(1, artwork());
        }
        render(&mut app, 1440, 900, "desktop-playlists");
        {
            let mut state = app.app.lock();
            state.screen = Screen::Playlist("db:1".into());
            state.detail_title = "Summer Trip".into();
            state.detail_tracks = state.library.tracks.clone();
            state.detail_artwork = Some(artwork());
            state.detail_loading = false;
            state.detail_playlist = Some(am_core::Playlist {
                id: am_core::Id::new("db:1"),
                name: "Summer Trip".into(),
                description: Some("Songs for the road, from morning to night.".into()),
                artwork: None,
                track_count: None,
                curator: Some("Apple Music".into()),
                modified: Some("2026-12-01T10:00:00Z".into()),
                copyright: None,
                editable: true,
            });
        }
        render(&mut app, 1440, 900, "desktop-playlist");
        {
            let mut state = app.app.lock();
            state.screen = Screen::Lyrics;
            state.lyrics = am_applemusic::lyrics::parse_ttml(&preview_lyrics());
            state.position_ms = 68_000;
        }
        render(&mut app, 1440, 900, "desktop-lyrics");
        render(&mut app, 430, 860, "compact-lyrics");
        app.app.lock().position_ms = 82_000;
        render(&mut app, 1280, 800, "desktop-lyrics-interlude");
        services.engine.shutdown();
    }

    #[tokio::test]
    #[ignore = "requires a GPU; writes visual previews under target/ui-previews"]
    async fn the_lyrics_picture_stays_under_the_sidebar() {
        // The same page, opened at once and coming from another one.
        let mut shots = Vec::new();
        for first in [Screen::Lyrics, Screen::Home] {
            let mut app = preview_app(services().await);
            let shared = app.app.clone();
            {
                let mut state = shared.lock();
                state.dark = true;
                state.screen = first;
                let song = state.now.as_mut().expect("song");
                song.album_id = Some(am_core::Id::new("1"));
                let cover = am_applemusic::motion::TallCover {
                    picture: Some(am_core::Artwork {
                        url_template: "preview://red".into(),
                        width: None,
                        height: None,
                    }),
                    extended: true,
                    video: None,
                };
                state.tall_covers.insert("albums/1".into(), Some(cover));
            }
            let mut headless = Headless::new(1280, 800, 1.0).expect("GPU headless renderer");
            app.setup(&mut headless.ctx);
            let red = headless.ctx.add_image(4, 4, [190, 0, 0, 255].repeat(16));
            app.covers.insert("preview://red".into(), red, Some(red));
            for _ in 0..5 {
                headless.step(&mut app, 1.0 / 60.0, &[]);
            }
            shared.lock().screen = Screen::Lyrics;
            for _ in 0..90 {
                headless.step(&mut app, 1.0 / 60.0, &[]);
            }
            shots.push(headless.pixels());
        }
        // The end of "Recently Added", over the fading picture.
        let words = |pixels: &[u8]| {
            let mut bright = 0;
            for y in 242..258 {
                for x in 130..172 {
                    let at = (y * 1280 + x) * 4;
                    bright += usize::from(pixels[at + 1] > 150);
                }
            }
            bright
        };
        for pixels in &shots {
            // No edge where the sidebar ends.
            let red = |x: usize| pixels[(660 * 1280 + x) * 4];
            assert!(
                red(232).abs_diff(red(248)) < 30,
                "{} {}",
                red(232),
                red(248)
            );
        }
        let (at_once, after) = (words(&shots[0]), words(&shots[1]));
        assert!(at_once > 40, "no words: {at_once}");
        assert!(after * 10 >= at_once * 9, "covered: {after} of {at_once}");
    }

    #[tokio::test]
    #[ignore = "requires a GPU; writes visual previews under target/ui-previews"]
    async fn the_next_lyrics_picture_comes_in_one_step() {
        let mut app = preview_app(services().await);
        let shared = app.app.clone();
        let tall = |name: &str| am_applemusic::motion::TallCover {
            picture: Some(am_core::Artwork {
                url_template: format!("preview://{name}"),
                width: None,
                height: None,
            }),
            extended: true,
            video: None,
        };
        let play = |song: &str| {
            let mut state = shared.lock();
            let now = state.now.as_mut().expect("song");
            now.id = am_core::Id::new(song);
            now.album_id = Some(am_core::Id::new(song));
        };
        shared.lock().screen = Screen::Lyrics;
        play("1");
        shared
            .lock()
            .tall_covers
            .insert("albums/1".into(), Some(tall("green")));
        let mut headless = Headless::new(1280, 800, 1.0).expect("GPU headless renderer");
        app.setup(&mut headless.ctx);
        let green = headless.ctx.add_image(4, 4, [20, 200, 60, 255].repeat(16));
        app.covers
            .insert("preview://green".into(), green, Some(green));
        let step = |app: &mut GlassApp, headless: &mut Headless| {
            headless.step(app, 1.0 / 60.0, &[]);
            let at = (340 * 1280 + 428) * 4;
            headless.pixels()[at..at + 3].to_vec()
        };
        let pixel = step(&mut app, &mut headless);
        assert!(pixel[1] > 150, "not there at once: {pixel:?}");
        // The next song: the picture stays until the new one is ready.
        play("2");
        for _ in 0..20 {
            let pixel = step(&mut app, &mut headless);
            assert!(pixel[1] > 150, "changed too early: {pixel:?}");
        }
        shared
            .lock()
            .tall_covers
            .insert("albums/2".into(), Some(tall("blue")));
        let blue = headless.ctx.add_image(4, 4, [20, 40, 220, 255].repeat(16));
        app.covers.insert("preview://blue".into(), blue, Some(blue));
        let pixel = step(&mut app, &mut headless);
        assert!(pixel[2] > 180 && pixel[1] < 80, "faded in: {pixel:?}");
    }

    #[tokio::test]
    #[ignore = "requires a GPU; writes visual previews under target/ui-previews"]
    async fn the_lyrics_page_never_cuts_the_cover() {
        // Red along the left edge, green elsewhere, in a window nearly square.
        let mut app = preview_app(services().await);
        {
            let mut state = app.app.lock();
            state.screen = Screen::Lyrics;
            let song = state.now.as_mut().expect("song");
            song.album_id = Some(am_core::Id::new("1440857781"));
            let cover = am_applemusic::motion::TallCover {
                picture: None,
                extended: false,
                video: Some("https://v/a.m3u8".into()),
            };
            state
                .tall_covers
                .insert("albums/1440857781".into(), Some(cover));
        }
        let mut headless = Headless::new(1194, 812, 1.0).expect("GPU headless renderer");
        app.setup(&mut headless.ctx);
        let mut row = [220, 20, 20, 255].to_vec();
        row.extend([20, 200, 60, 255].repeat(19));
        let frame = headless.ctx.add_image(20, 4, row.repeat(4));
        app.card_motion.show_frame("https://v/a.m3u8", frame);
        // Past the wait for a still cover, which never comes here.
        for _ in 0..120 {
            headless.step(&mut app, 1.0 / 60.0, &[]);
        }
        let at = (300 * 1194 + 249) * 4;
        let pixel = headless.pixels()[at..at + 3].to_vec();
        assert!(
            pixel[0] > 150 && pixel[1] < 80,
            "cut on the left: {pixel:?}"
        );
    }

    #[tokio::test]
    #[ignore = "requires a GPU; writes visual previews under target/ui-previews"]
    async fn render_lyrics_page_previews() {
        let mut app = preview_app(services().await);
        {
            let mut state = app.app.lock();
            state.dark = true;
            state.screen = Screen::Lyrics;
            state.transport = am_audio::Transport::Paused;
            state.position_ms = 12_500;
            let song = state.now.as_mut().expect("song");
            song.info.explicit = true;
            song.artwork = Some(artwork());
            let words = [
                "A light upon the sea",
                "When the summer comes around",
                "We will stay awake until tomorrow, as you know",
                "Under a sky of glass",
                "And the night takes us far away",
                "As if it were the first time",
            ];
            state.lyrics = words
                .iter()
                .enumerate()
                .map(|(index, text)| am_applemusic::lyrics::LyricLine {
                    begin: 4.0 + 4.0 * index as f64,
                    text: (*text).into(),
                    ..Default::default()
                })
                .collect();
        }
        render(&mut app, 1280, 800, "lyrics-page");
        render(&mut app, 1680, 1000, "lyrics-page-wide");
        render(&mut app, 390, 844, "lyrics-page-compact");
    }

    #[tokio::test]
    #[ignore = "requires a GPU; writes visual previews under target/ui-previews"]
    async fn the_lyrics_page_shows_the_animated_cover() {
        let mut app = preview_app(services().await);
        {
            let mut state = app.app.lock();
            state.screen = Screen::Lyrics;
            let song = state.now.as_mut().expect("song");
            song.album_id = Some(am_core::Id::new("1440857781"));
            let cover = am_applemusic::motion::TallCover {
                picture: None,
                extended: false,
                video: Some("https://v/a.m3u8".into()),
            };
            state
                .tall_covers
                .insert("albums/1440857781".into(), Some(cover));
        }
        let mut headless = Headless::new(1280, 800, 1.0).expect("GPU headless renderer");
        app.setup(&mut headless.ctx);
        let green = [20, 200, 60, 255].repeat(16);
        let frame = headless.ctx.add_image(4, 4, green);
        app.card_motion.show_frame("https://v/a.m3u8", frame);
        // Past the wait for a still cover, which never comes here.
        for _ in 0..120 {
            headless.step(&mut app, 1.0 / 60.0, &[]);
        }
        // The picture beside the lyrics, before it melts into the page.
        let at = (340 * 1280 + 428) * 4;
        let pixel = headless.pixels()[at..at + 3].to_vec();
        assert!(pixel[1] > 150 && pixel[0] < 80, "still cover: {pixel:?}");
    }

    #[tokio::test]
    #[ignore = "requires a GPU; writes visual previews under target/ui-previews"]
    async fn render_effects_previews() {
        use am_core::effect::{Effect, SavedEffect};
        let services = services().await;
        let client = am_applemusic::AppleClient::new(Default::default()).expect("client");
        *services.apple.write() = Some(Arc::new(client));
        {
            let audio = &mut services.config.lock().audio;
            audio.effect = Effect::new(0.8, 0.62);
            audio.effects = vec![SavedEffect {
                name: "Night Drive".into(),
                effect: Effect::new(0.9, 0.3),
            }];
        }
        let mut app = preview_app(services);
        app.app.lock().screen = Screen::Queue;
        for (dark, width, name) in [
            (true, 1207, "effects-dark"),
            (false, 1207, "effects-light"),
            (true, 880, "effects-narrow"),
            (true, 1208, "effects-chosen"),
            (true, 1209, "effects-closed"),
        ] {
            app.app.lock().dark = dark;
            if width > 1207 {
                let state = app.app.lock();
                state.services.config.lock().audio.effect = Effect::new(0.86, 0.5);
            }
            let mut headless = Headless::new(width, 787, 1.0).expect("GPU headless renderer");
            app.setup(&mut headless.ctx);
            app.covers = Default::default();
            headless.step(&mut app, 1.0 / 60.0, &[]);
            headless
                .ctx
                .set_popup(Id::new("player-effects").with("bar"), width != 1209);
            for _ in 0..90 {
                headless.step(&mut app, 1.0 / 60.0, &[]);
            }
            let directory =
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/ui-previews");
            image::save_buffer(
                directory.join(format!("{name}.png")),
                &headless.pixels(),
                width,
                787,
                image::ColorType::Rgba8,
            )
            .expect("save UI preview");
        }
    }

    #[tokio::test]
    #[ignore = "requires a GPU; writes visual previews under target/ui-previews"]
    async fn render_queue_previews() {
        use rust_glass::input::Event;
        let services = services().await;
        let client = am_applemusic::AppleClient::new(Default::default()).expect("client");
        *services.apple.write() = Some(Arc::new(client));
        let mut app = preview_app(services);
        {
            let mut state = app.app.lock();
            state.dark = true;
            state.screen = Screen::Queue;
            state.queue = (0..5).map(track).collect();
            state.queue_source = Some("2026 Megamix: Powered by AutoMix (DJ Mix)".into());
            state.mark_similar((20..30).map(track).collect());
        }
        render(&mut app, 1207, 787, "queue-dark");
        render(&mut app, 1920, 1080, "queue-wide");
        render(&mut app, 390, 844, "queue-compact");
        // A row carried two places down.
        let mut headless = Headless::new(1207, 787, 1.0).expect("GPU headless renderer");
        app.setup(&mut headless.ctx);
        app.covers = Default::default();
        headless.step(&mut app, 1.0 / 60.0, &[]);
        let grab = app.drag_rows[0].1.center();
        headless.step(&mut app, 1.0 / 60.0, &[Event::PointerMoved(grab)]);
        headless.step(&mut app, 1.0 / 60.0, &[Event::PointerDown]);
        for step in 1..=20 {
            let at = grab + vec2(0.0, step as f32 * 6.5);
            headless.step(&mut app, 1.0 / 60.0, &[Event::PointerMoved(at)]);
        }
        assert!(app.track_drag.is_some(), "the row was not picked up");
        let directory =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/ui-previews");
        image::save_buffer(
            directory.join("queue-drag.png"),
            &headless.pixels(),
            1207,
            787,
            image::ColorType::Rgba8,
        )
        .expect("save UI preview");
        {
            let mut state = app.app.lock();
            state.dark = false;
            state.queue.truncate(1);
        }
        render(&mut app, 1207, 787, "queue-last");
    }

    #[tokio::test]
    #[ignore = "requires a GPU"]
    async fn search_cards_ask_for_full_size_pictures() {
        use am_applemusic::search::{Item, Kind};
        let item = |kind: Kind| Item {
            kind,
            id: "card".into(),
            title: "Card".into(),
            subtitle: String::new(),
            // A picture of its own, apart from those of the player.
            artwork: Some(am_core::Artwork {
                url_template: "preview://card/{w}/{h}".into(),
                width: None,
                height: None,
            }),
            url: None,
            explicit: false,
            track: None,
        };
        let mut app = preview_app(services().await);
        {
            let mut state = app.app.lock();
            state.screen = Screen::Search;
            state.search_state.categories = vec![item(Kind::Category)];
        }
        for open in [false, true] {
            if open {
                // The playlists of a category are cards too.
                app.app.lock().search_state.category =
                    Some((item(Kind::Category), Some(vec![item(Kind::Playlist)])));
            }
            app.covers = Default::default();
            app.artwork_requested.get_mut().clear();
            let (input, mut messages) = tokio::sync::mpsc::unbounded_channel();
            app.input = input;
            let mut headless = Headless::new(1207, 787, 1.0).expect("GPU headless renderer");
            app.setup(&mut headless.ctx);
            headless.step(&mut app, 1.0 / 60.0, &[]);
            let sent: Vec<_> = std::iter::from_fn(|| messages.try_recv().ok()).collect();
            let card = |a: &am_core::Artwork| a.url_template.starts_with("preview://card");
            assert!(
                sent.iter()
                    .any(|m| matches!(m, Message::LoadArtwork(a) if card(a))),
                "no full picture asked for, category open: {open}"
            );
            assert!(
                !sent.iter().any(|m| matches!(
                    m,
                    Message::PrefetchArtworks(list) if list.iter().any(card)
                )),
                "a thumbnail asked for, category open: {open}"
            );
        }
    }

    #[tokio::test]
    #[ignore = "requires a GPU; writes visual previews under target/ui-previews"]
    async fn render_search_previews() {
        use crate::search::Filter;
        use am_applemusic::search::{Item, Kind, Section, SectionKind, Suggestions};
        let item = |kind: Kind, index: usize| {
            let song = track(index);
            Item {
                kind,
                id: song.id.0.clone(),
                title: song.title.clone(),
                subtitle: song.artist.clone(),
                artwork: song.artwork.clone(),
                url: None,
                explicit: song.info.explicit,
                track: (kind == Kind::Song).then_some(song),
            }
        };
        let items =
            |kind: Kind, count: usize| (0..count).map(|n| item(kind, n)).collect::<Vec<_>>();
        let services = services().await;
        let mut app = preview_app(services);
        {
            let mut state = app.app.lock();
            state.dark = true;
            state.screen = Screen::Search;
            state.search_state.categories = items(Kind::Category, 12);
            state.search_state.recents = ["Geolier", "Travis Scott", "LOST FOREVER"]
                .map(String::from)
                .to_vec();
        }
        render(&mut app, 1207, 787, "search-landing");
        app.app.lock().search_state.category =
            Some((item(Kind::Category, 0), Some(items(Kind::Playlist, 10))));
        render(&mut app, 1207, 787, "search-category");
        {
            let mut state = app.app.lock();
            state.search = "velvet".into();
            state.search_state.category = None;
            state.search_state.suggestions = Some((
                "velvet".into(),
                Suggestions {
                    terms: ["velvet lights", "velvet underground"]
                        .map(|term| (term.to_string(), term.to_string()))
                        .to_vec(),
                    items: items(Kind::Song, 3),
                },
            ));
        }
        render(&mut app, 1207, 787, "search-typing");
        {
            let mut state = app.app.lock();
            state.search_state.submitted = "velvet".into();
            let mut top = vec![item(Kind::Artist, 0)];
            top.extend(items(Kind::Song, 9));
            state.results = Some(am_catalog::SearchResults {
                sections: vec![
                    Section {
                        kind: SectionKind::Top,
                        items: top,
                    },
                    Section {
                        kind: SectionKind::Songs,
                        items: items(Kind::Song, 25),
                    },
                    Section {
                        kind: SectionKind::Artists,
                        items: items(Kind::Artist, 9),
                    },
                    Section {
                        kind: SectionKind::Albums,
                        items: items(Kind::Album, 9),
                    },
                    Section {
                        kind: SectionKind::Playlists,
                        items: items(Kind::Playlist, 9),
                    },
                ],
                ..Default::default()
            });
        }
        render(&mut app, 1207, 1300, "search-results");
        render(&mut app, 430, 1100, "search-results-compact");
        app.app.lock().dark = false;
        render(&mut app, 1207, 1300, "search-results-light");
        app.app.lock().search_state.filter = Filter::Only(SectionKind::Songs);
        render(&mut app, 1207, 787, "search-filtered");
        app.app.lock().search_state.searching = true;
        render(&mut app, 1207, 787, "search-waiting");
    }

    #[tokio::test]
    #[ignore = "requires a GPU; writes visual previews under target/ui-previews"]
    async fn render_artist_previews() {
        use am_applemusic::artist::*;
        use rust_glass::input::Event;
        let mut app = preview_app(services().await);
        let card = |title: &str, link| ArtistCard {
            title: title.into(),
            subtitle: "1982".into(),
            artwork: Some(artwork()),
            link,
        };
        let album = |index: u32| card("Chromatic Studies", CardLink::Album(index.to_string()));
        let page = ArtistPage {
            id: "7".into(),
            name: "Studio Aurora".into(),
            portrait: Some(artwork()),
            favourite: Some(false),
            url: Some("https://music.apple.com/it/artist/7".into()),
            bio: Some("An electronic music duo born in a studio in Turin.".into()),
            origin: Some("Turin, Italy".into()),
            genre: Some("Electronic".into()),
            featured: Some(Featured {
                card: card("Songs From The Motion Picture", CardLink::Album("1".into())),
                date: "2026-04-24".into(),
                tracks: Some(13),
            }),
            top: (0..10).map(track).collect(),
            top_years: vec!["1982".into(); 10],
            shelves: vec![ArtistShelf {
                title: "Albums".into(),
                shape: CardShape::Cover,
                cards: (0..9).map(album).collect(),
            }],
            ..ArtistPage::default()
        };
        {
            let mut state = app.app.lock();
            state.dark = true;
            state.history.push(Screen::Home);
            state.artists.pages.insert(page.name.clone(), page);
            state.screen = Screen::Artist("Studio Aurora".into());
        }
        render(&mut app, 1207, 1100, "artist-dark");
        render(&mut app, 1920, 1080, "artist-wide");
        render(&mut app, 390, 844, "artist-compact");
        {
            let mut state = app.app.lock();
            state.dark = false;
            state.artists.info = Some("Studio Aurora".into());
        }
        render(&mut app, 1207, 1100, "artist-light");
        app.app.lock().dark = true;

        // The dots in the corner open the menu.
        let mut headless = Headless::new(1207, 787, 1.0).expect("GPU headless renderer");
        app.setup(&mut headless.ctx);
        app.covers = Default::default();
        let at = vec2(1163.0, 70.0);
        headless.step(&mut app, 1.0 / 60.0, &[Event::PointerMoved(at)]);
        headless.step(&mut app, 1.0 / 60.0, &[Event::PointerDown]);
        headless.step(&mut app, 1.0 / 60.0, &[Event::PointerUp]);
        for _ in 0..60 {
            headless.step(&mut app, 1.0 / 60.0, &[]);
        }
        save_preview(&headless, 1207, 787, "artist-menu");

        // The plus adds the release, and does not also open it.
        let (input, mut messages) = tokio::sync::mpsc::unbounded_channel();
        app.input = input;
        app.app.lock().artists.info = None;
        let mut headless = Headless::new(1207, 1100, 1.0).expect("GPU headless renderer");
        app.setup(&mut headless.ctx);
        let plus = vec2(1145.0, 659.0);
        headless.step(&mut app, 1.0 / 60.0, &[Event::PointerMoved(plus)]);
        headless.step(&mut app, 1.0 / 60.0, &[Event::PointerDown]);
        headless.step(&mut app, 1.0 / 60.0, &[Event::PointerUp]);
        let sent: Vec<_> = std::iter::from_fn(|| messages.try_recv().ok()).collect();
        let added = |m: &Message| {
            use crate::collection_menu::CollectionMessage::AddToLibrary;
            matches!(m, Message::Collection(AddToLibrary { id, .. }) if id == "1")
        };
        assert!(sent.iter().any(added), "the plus adds the release");
        assert!(!sent.iter().any(|m| matches!(m, Message::OpenAlbum(_))));
    }

    #[tokio::test]
    #[ignore = "requires a GPU; writes visual previews under target/ui-previews"]
    async fn render_album_previews() {
        use am_core::AudioBadge;
        use rust_glass::input::Event;
        let services = services().await;
        let mut app = preview_app(services.clone());
        {
            let mut state = app.app.lock();
            state.dark = true;
            state.history.push(Screen::Home);
            state.screen = Screen::Album("album-preview".into());
            state.detail_title = "2026 Megamix: Powered by AutoMix (DJ Mix)".into();
            state.detail_tracks = (0..21).map(track).collect();
            state.detail_artwork = Some(artwork());
            state.detail_album = Some(am_core::Album {
                id: am_core::Id::new("album-preview"),
                title: "2026 Megamix: Powered by AutoMix (DJ Mix)".into(),
                artist: "Various Artists".into(),
                artwork: Some(artwork()),
                track_count: Some(21),
                release_date: Some("2026-12-18".into()),
                best_quality: None,
                about: am_core::AlbumAbout {
                    genre: Some("Dance".into()),
                    formats: vec![AudioBadge::DolbyAtmos, AudioBadge::Lossless],
                    description: Some(
                        "A selection of the year\u{2019}s biggest hits in spatial audio, picked by our \
                         editors and powered by AutoMix. A journey without interruptions through \
                         the songs that marked the last twelve months, mixed one after the other."
                            .into(),
                    ),
                    copyright: Some("\u{2117} 2026 Studio Aurora".into()),
                    url: None,
                },
            });
        }
        render(&mut app, 1207, 787, "album-dark");
        render(&mut app, 1920, 1080, "album-wide");
        render(&mut app, 390, 844, "album-compact");
        {
            let mut state = app.app.lock();
            state.detail_tracks.truncate(4);
            let video = |index: u32| am_applemusic::home::HomeItem {
                kind: am_applemusic::home::ItemKind::Link,
                id: format!("https://music.apple.com/it/music-video/x/{index}"),
                title: format!("Video {index}"),
                subtitle: "Various Artists".into(),
                artwork: Some(artwork()),
                motion: None,
            };
            let videos = (0..5).map(video).collect();
            state.video.album = Some(("album-preview".into(), videos));
            state.mixing = Some(std::time::Duration::ZERO);
            state.expect_mix(150.0);
        }
        render(&mut app, 1207, 1500, "album-videos");
        {
            let mut state = app.app.lock();
            state.mixing = None;
            state.upcoming_song = None;
            state.detail_tracks = (0..21).map(track).collect();
        }
        app.app.lock().dark = false;
        render(&mut app, 1207, 787, "album-light");
        app.app.lock().dark = true;

        // The dots of the page and of a row open their menus.
        for (at, name) in [
            (vec2(847.0, 518.0), "album-menu"),
            (vec2(1169.0, 660.0), "album-track-menu"),
        ] {
            let mut headless = Headless::new(1207, 787, 1.0).expect("GPU headless renderer");
            app.setup(&mut headless.ctx);
            app.covers = Default::default();
            headless.step(&mut app, 1.0 / 60.0, &[Event::PointerMoved(at)]);
            headless.step(&mut app, 1.0 / 60.0, &[Event::PointerDown]);
            headless.step(&mut app, 1.0 / 60.0, &[Event::PointerUp]);
            for _ in 0..60 {
                headless.step(&mut app, 1.0 / 60.0, &[]);
            }
            save_preview(&headless, 1207, 787, name);
        }
        {
            let mut state = app.app.lock();
            state.screen = Screen::Playlist("pl.preview".into());
            state.detail_album = None;
        }
        render(&mut app, 1207, 787, "playlist-dark");
        render(&mut app, 390, 844, "playlist-compact");
        // The page gives the colors, not a song whose cover is another one;
        // elsewhere that song does.
        {
            let mut state = app.app.lock();
            let now = state.now.as_mut().expect("a song in the player");
            now.artwork = Some(am_core::Artwork {
                url_template: "preview://other/{w}/{h}".into(),
                ..artwork()
            });
        }
        render(&mut app, 1207, 787, "tone-playlist");
        let page = std::mem::replace(&mut app.app.lock().screen, Screen::Settings);
        app.app.lock().profile = Some(am_applemusic::AccountProfile {
            picture: Some(artwork()),
            ..Default::default()
        });
        render(&mut app, 1207, 787, "tone-elsewhere");
        {
            let mut state = app.app.lock();
            state.screen = page;
            state.now.as_mut().expect("a song in the player").artwork = Some(artwork());
        }
        // One of this computer, whose only cover is that of a song.
        {
            let mut state = app.app.lock();
            state.screen = Screen::Playlist("db:1".into());
            state.detail_title = "Summer Trip".into();
            state.detail_artwork = None;
        }
        render(&mut app, 1207, 787, "playlist-local");
        // And one without any cover at all.
        {
            let mut state = app.app.lock();
            state.screen = Screen::Playlist("db:2".into());
            for track in &mut state.detail_tracks {
                track.artwork = None;
            }
        }
        render(&mut app, 1207, 787, "playlist-bare");
        services.engine.shutdown();
    }

    #[tokio::test]
    #[ignore = "requires a GPU; writes visual previews under target/ui-previews"]
    async fn render_big_player_previews() {
        use rust_glass::input::Event;
        let services = services().await;
        let mut app = preview_app(services.clone());
        for dark in [false, true] {
            app.app.lock().dark = dark;
            app.app.lock().path.source = Some(am_core::SourceQuality::new(
                am_core::Codec::Alac,
                am_core::SampleKind::S24,
                96_000,
                am_core::ChannelLayout::Stereo,
            ));
            app.big_player = Default::default();
            let mut headless = Headless::new(1280, 800, 1.0).expect("GPU headless renderer");
            app.setup(&mut headless.ctx);
            app.covers = Default::default();
            let cover = headless.ctx.add_image(256, 256, cover_pixels());
            let soft = lyrics::backdrop(&image::DynamicImage::ImageRgba8(
                image::RgbaImage::from_raw(256, 256, cover_pixels()).expect("cover"),
            ));
            let color = crate::song_tone::dominant(&soft);
            let soft = headless.ctx.add_image(64, 64, soft.into_raw());
            app.covers
                .insert("preview://cover/800/800".into(), cover, Some(soft));
            app.covers.set_color("preview://cover/800/800", color);
            let metrics = Metrics::new(1280.0, 800.0);
            let side = metrics.player_height - 28.0;
            let over_cover = vec2(
                metrics.player_x + 214.0 + side * 0.5,
                metrics.player_y + metrics.player_height * 0.5,
            );
            let theme = if dark { "dark" } else { "light" };
            let mut step = |app: &mut GlassApp, events: &[Event], frames: usize| {
                headless.step(app, 1.0 / 60.0, events);
                for _ in 0..frames {
                    headless.step(app, 1.0 / 60.0, &[]);
                }
                headless.pixels()
            };
            let save = |pixels: Vec<u8>, name: &str| {
                let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../target/ui-previews");
                image::save_buffer(
                    directory.join(format!("{name}-{theme}.png")),
                    &pixels,
                    1280,
                    800,
                    image::ColorType::Rgba8,
                )
                .expect("save UI preview");
            };
            save(
                step(&mut app, &[Event::PointerMoved(over_cover)], 30),
                "player-arrow",
            );
            step(&mut app, &[Event::PointerDown], 1);
            save(step(&mut app, &[Event::PointerUp], 12), "big-player-glow");
            save(step(&mut app, &[], 150), "big-player");
        }
        services.engine.shutdown();
    }

    /// The format beside the titles, what opens on it, and a song that gives its
    /// place to the next.
    #[tokio::test]
    #[ignore = "requires a GPU; writes visual previews under target/ui-previews"]
    async fn render_sound_previews() {
        use rust_glass::input::Event;
        let services = services().await;
        let mut app = preview_app(services.clone());
        for (width, dark) in [(1280u32, true), (1280, false), (620, true)] {
            app.app.lock().dark = dark;
            let mut headless = Headless::new(width, 800, 1.0).expect("GPU headless renderer");
            app.setup(&mut headless.ctx);
            app.covers = Default::default();
            let cover = headless.ctx.add_image(256, 256, cover_pixels());
            app.covers
                .insert("preview://cover/800/800".into(), cover, None);
            let mut quality = am_core::SourceQuality::new(
                am_core::Codec::Alac,
                am_core::SampleKind::S24,
                96_000,
                am_core::ChannelLayout::Stereo,
            );
            {
                let mut state = app.app.lock();
                state.now = Some(track(1));
                state.path.source = Some(quality);
                state.path.sink_format = Some(am_output::DeviceFormat::new(
                    am_core::SampleKind::F32,
                    48_000,
                    2,
                ));
            }
            app.sound = Default::default();
            app.turn = Default::default();
            let mut step = |app: &mut GlassApp, events: &[Event], frames: usize| {
                headless.step(app, 1.0 / 60.0, events);
                for _ in 0..frames {
                    headless.step(app, 1.0 / 60.0, &[]);
                }
                headless.pixels()
            };
            let name = format!("sound-{width}-{}", if dark { "dark" } else { "light" });
            let save = |pixels: Vec<u8>, moment: &str| {
                let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../target/ui-previews");
                let image = image::RgbaImage::from_raw(width, 800, pixels).expect("picture");
                let player = image::imageops::crop_imm(&image, 0, 520, width, 280).to_image();
                player
                    .save(directory.join(format!("{name}-{moment}.png")))
                    .expect("save UI preview");
            };
            save(step(&mut app, &[], 60), "still");
            app.app.lock().now = Some(track(2));
            save(step(&mut app, &[], 7), "turn");
            let pill = step(&mut app, &[], 60);
            drop(pill);
            quality = am_core::SourceQuality::new(
                am_core::Codec::Aac,
                am_core::SampleKind::S16,
                48_000,
                am_core::ChannelLayout::Stereo,
            );
            quality.dolby = true;
            quality.bitrate = Some(256_000);
            app.app.lock().path.source = Some(quality);
            step(&mut app, &[], 60);
            let at = app.sound.place.center();
            step(&mut app, &[Event::PointerMoved(at)], 2);
            step(&mut app, &[Event::PointerDown], 1);
            save(step(&mut app, &[Event::PointerUp], 60), "details");
            assert!(app.turn.old.is_none(), "the passage has ended");
        }
        services.engine.shutdown();
    }

    /// The immersive player in its moments and sizes. `AM_FRAME` may name a
    /// picture to stand in for the music video.
    #[tokio::test]
    #[ignore = "requires a GPU; writes visual previews under target/ui-previews"]
    async fn render_immersive_previews() {
        let services = services().await;
        services.config.lock().ui.player_style = am_config::PlayerStyle::Immersive;
        let mut app = preview_app(services.clone());
        {
            let mut state = app.app.lock();
            state.queue = [
                "Harbour Lights",
                "Lavender Hour",
                "Glasshouse",
                "The Colour Blue",
                "Say Less",
                "Ember",
                "In For It (feat. Nora Vale)",
                "Paper Lanterns",
                "The Long Way Home (feat. Studio Aurora)",
                "Undertow",
                "Slow Tide",
            ]
            .into_iter()
            .enumerate()
            .map(|(index, title)| am_core::Track {
                title: title.into(),
                id: am_core::Id::new(format!("queue-{index}")),
                artwork: (index % 4 != 1)
                    .then(|| am_core::Artwork {
                        url_template: format!("preview://queue{}/{{w}}/{{h}}", index % 4),
                        ..artwork()
                    })
                    .or_else(|| Some(artwork())),
                ..track(0)
            })
            .collect();
            state.queue_index = 1;
            state.now = state.queue.get(1).cloned();
            state.lyrics = am_applemusic::lyrics::parse_ttml(&preview_lyrics());
        }
        for (name, position, size, dark, playing) in [
            ("covers", 82_000, (1440, 900), false, false),
            ("words", 68_000, (1440, 900), true, true),
            ("cards", 63_900, (1280, 800), false, true),
            ("shout", 72_500, (900, 600), false, true),
            ("compact", 68_000, (430, 860), true, true),
            ("monitor", 68_000, (2560, 1440), true, true),
            ("monitor-covers", 82_000, (2560, 1440), true, false),
            ("long", 5_000, (1440, 900), false, true),
            ("long-compact", 5_000, (430, 860), false, true),
        ] {
            {
                let mut state = app.app.lock();
                if name.starts_with("long") {
                    // The fourth line is in capital letters.
                    state.lyrics = (1..=4)
                        .map(|begin| am_applemusic::lyrics::LyricLine {
                            begin: f64::from(begin),
                            text: "Extraordinarily yours".into(),
                            ..Default::default()
                        })
                        .collect();
                }
                state.position_ms = position;
                state.dark = dark;
                state.transport = if playing {
                    am_audio::Transport::Playing
                } else {
                    am_audio::Transport::Paused
                };
            }
            app.big_player = Default::default();
            app.big_player.open = true;
            let (width, height) = size;
            // The zoom of a full screen this large.
            let zoom = (height as f32 / 960.0).max(1.0);
            let mut headless = Headless::new(width, height, zoom).expect("GPU headless renderer");
            app.setup(&mut headless.ctx);
            app.covers = Default::default();
            let cover = headless.ctx.add_image(256, 256, cover_pixels());
            let soft = lyrics::backdrop(&image::DynamicImage::ImageRgba8(
                image::RgbaImage::from_raw(256, 256, cover_pixels()).expect("cover"),
            ));
            let color = crate::song_tone::dominant(&soft);
            let soft = headless.ctx.add_image(64, 64, soft.into_raw());
            app.covers
                .insert("preview://cover/800/800".into(), cover, Some(soft));
            app.covers.set_color("preview://cover/800/800", color);
            for (number, [r, g, b]) in
                [(0, [214, 206, 188]), (2, [58, 74, 120]), (3, [150, 70, 40])]
            {
                let shade = image::RgbaImage::from_fn(64, 64, |x, y| {
                    let k = 0.45 + 0.55 * ((x + y) as f32 / 126.0);
                    image::Rgba([r, g, b, 255].map(|c: u8| (f32::from(c) * k) as u8))
                });
                let shade = headless.ctx.add_image(64, 64, shade.into_raw());
                app.covers
                    .insert(format!("preview://queue{number}/800/800"), shade, None);
            }
            // Past the moment in which the covers follow a new song.
            for _ in 0..300 {
                headless.step(&mut app, 1.0 / 60.0, &[]);
                if let Ok(path) = std::env::var("AM_FRAME") {
                    if app.big_player.motion.image.is_none() && playing {
                        let frame = image::open(path).expect("AM_FRAME").to_rgba8();
                        let (w, h) = frame.dimensions();
                        app.big_player.motion.size = vec2(w as f32, h as f32);
                        app.big_player.motion.bands = big_player::black_band(w, h, frame.as_raw());
                        app.big_player.motion.image =
                            Some(headless.ctx.add_image(w, h, frame.into_raw()));
                    }
                }
            }
            assert!(app.big_player.covers, "the page below is still drawn");
            assert!(app.big_player.fullscreen, "it fills the monitor");
            if !playing {
                // The backdrop goes on drifting, at its own slow pace.
                assert!(
                    !headless.ctx.wants_repaint(),
                    "paused, yet it keeps drawing"
                );
                let next = headless.ctx.repaint_deadline().unwrap_or(f64::INFINITY);
                let pace = immersive::DRIFT.as_secs_f64();
                assert!(
                    next - headless.ctx.time > pace * 0.9,
                    "paused, yet it hurries"
                );
            }
            save_preview(&headless, width, height, &format!("immersive-{name}"));
            use rust_glass::input::Event;
            if name == "words" {
                // The second row below the card, where the tilt shows it.
                let (input, mut sent) = tokio::sync::mpsc::unbounded_channel();
                app.input = input;
                for event in [
                    Event::PointerMoved(vec2(170.0, 372.0)),
                    Event::PointerDown,
                    Event::PointerUp,
                ] {
                    headless.step(&mut app, 1.0 / 60.0, &[event]);
                }
                let played = std::iter::from_fn(|| sent.try_recv().ok())
                    .any(|message| matches!(message, Message::PlayQueued(3)));
                assert!(played, "a row of the queue plays its song");
            }
            // The arrow over the bar closes it, and the page comes back.
            let (wide, tall) = (width as f32 / zoom, height as f32 / zoom);
            let bar = (wide - 32.0).min((wide * 0.46).max(900.0));
            let arrow = vec2((wide + bar) * 0.5 - 20.0, tall - 72.0 - 34.0 - 26.0);
            for event in [
                Event::PointerMoved(arrow),
                Event::PointerDown,
                Event::PointerUp,
            ] {
                headless.step(&mut app, 1.0 / 60.0, &[event]);
            }
            assert!(!app.big_player.open, "the arrow closes the player");
            for frame in 0..120 {
                headless.step(&mut app, 1.0 / 60.0, &[]);
                if frame == 10 && name == "words" {
                    save_preview(&headless, width, height, "immersive-closing");
                }
            }
            assert!(!app.big_player.covers && app.big_player.motion.image.is_none());
            assert!(!app.big_player.fullscreen, "the window comes back");
        }
        services.engine.shutdown();
    }

    /// The Home of the account saved on this computer, for a look at real shelves.
    #[tokio::test]
    #[ignore = "needs a GPU, a signed-in account in AM_SESSION and the network"]
    async fn render_live_home_preview() {
        let path = std::env::var("AM_SESSION").expect("AM_SESSION");
        let session = am_applemusic::SessionStore::new(path)
            .load()
            .expect("session");
        let client = am_applemusic::AppleClient::new(am_applemusic::ClientConfig {
            storefront: am_core::Storefront::new(session.storefront.clone().expect("storefront")),
            language: "it".into(),
            ..Default::default()
        })
        .expect("client");
        client.set_credentials(session.credentials());
        client
            .ensure_token(Duration::from_secs(600))
            .await
            .expect("token");
        let sections = client.home().await.expect("home");
        let radio = client.radio().await.expect("radio");

        let services = services().await;
        let mut app = preview_app(services.clone());
        app.app.lock().dark = true;
        for (width, height, name) in [(1440, 2400, "home-live"), (430, 860, "home-live-compact")] {
            let mut headless = Headless::new(width, height, 1.0).expect("GPU headless renderer");
            app.setup(&mut headless.ctx);
            app.covers = Default::default();
            for item in sections
                .iter()
                .flat_map(|section| section.items.iter().take(5))
            {
                let Some(art) = &item.artwork else { continue };
                let url = artwork_cache_key(&art.sized(ARTWORK_THUMBNAIL_SIZE));
                let bytes = reqwest::get(&url)
                    .await
                    .expect("cover")
                    .bytes()
                    .await
                    .expect("cover bytes");
                let Some(decoded) = decode_artwork(url.clone(), &bytes) else {
                    continue;
                };
                let (w, h) = decoded.image.dimensions();
                let id = headless.ctx.add_image(w, h, decoded.image.into_raw());
                let _ = app.covers.insert(url, id, None);
            }
            app.app.lock().home.sections = sections.clone();
            for _ in 0..90 {
                headless.step(&mut app, 1.0 / 60.0, &[]);
            }
            image::save_buffer(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join(format!("../../target/ui-previews/{name}.png")),
                &headless.pixels(),
                width,
                height,
                image::ColorType::Rgba8,
            )
            .expect("save UI preview");
        }
        {
            let mut state = app.app.lock();
            state.screen = Screen::Radio;
            state.home.radio = radio;
        }
        render(&mut app, 1440, 2400, "radio-live");
        render(&mut app, 430, 1400, "radio-live-compact");
        services.engine.shutdown();
    }

    /// Invented lines: word timing, a background vocal, a duet voice and a gap.
    fn preview_lyrics() -> String {
        let line = |begin: f64, voice: &str, words: &str, extra: &str| {
            let spans: Vec<String> = words
                .split(' ')
                .enumerate()
                .map(|(index, word)| {
                    let from = begin + index as f64 * 0.6;
                    format!(r#"<span begin="{from}" end="{}">{word}</span>"#, from + 0.6)
                })
                .collect();
            format!(
                r#"<p begin="{begin}" end="{}" ttm:agent="{voice}">{}{extra}</p>"#,
                begin + 4.0,
                spans.join(" ")
            )
        };
        [
            line(58.0, "v1", "Paper lanterns over the quiet harbour", ""),
            line(62.0, "v1", "We count the windows one by one", ""),
            line(
                66.0,
                "v1",
                "And every light is calling me back home tonight",
                r#"<span ttm:role="x-bg"><span begin="68" end="69">(back</span> <span begin="69" end="70">home)</span></span>"#,
            ),
            line(70.0, "v2", "I kept a candle for you", ""),
            line(74.0, "v1", "Slow tide, silver morning", ""),
            line(90.0, "v1", "The harbour wakes again", ""),
            line(94.0, "v1", "And I am already there", ""),
        ]
        .concat()
    }

    /// A whole drag, from the press to the database: the row is picked up,
    /// lands under the pointer, the move reaches the playlist, and a drag
    /// held on the bottom edge scrolls the page by itself. Writes previews
    /// under `target/ui-previews`.
    #[tokio::test]
    #[ignore = "requires a GPU; writes visual previews under target/ui-previews"]
    async fn a_drag_reorders_a_playlist_and_the_page_scrolls_itself() {
        use rust_glass::input::Event;

        let services = services().await;
        // Thirty songs in a local playlist, so the page has to scroll.
        let db = services.catalog.db().clone();
        let playlist_row = db
            .create_playlist("Summer Trip", None)
            .await
            .expect("create playlist");
        for index in 0..30 {
            db.append_playlist_item(playlist_row, "track", &format!("preview-{index}"))
                .await
                .expect("add track");
        }
        let (input, mut messages) = tokio::sync::mpsc::unbounded_channel();
        let (mut state, _) = App::new(services.clone());
        state.screen = Screen::Playlist("db:1".into());
        state.detail_title = "Summer Trip".into();
        state.detail_tracks = (0..30).map(track).collect();
        state.detail_loading = false;
        state.detail_playlist = Some(am_core::Playlist {
            id: am_core::Id::new("db:1"),
            name: "Summer Trip".into(),
            description: None,
            artwork: None,
            track_count: Some(30),
            curator: None,
            modified: None,
            copyright: None,
            editable: true,
        });
        let mut app = GlassApp {
            app: Arc::new(Mutex::new(state)),
            input,
            waker: Arc::new(Mutex::new(None)),
            video: Default::default(),
            sound: Default::default(),
            turn: Default::default(),
            pending_artwork: Arc::new(Mutex::new(Vec::new())),
            lyrics_view: Default::default(),
            glow: Default::default(),
            covers: Default::default(),
            artwork_requested: Default::default(),
            window: None,
            window_maximized: false,
            last_window_size: None,
            window_points: vec2(1440.0, 900.0),
            fonts: crate::fonts::Fonts::default(),
            chosen_zoom: 1.0,
            seeking: false,
            nav_index: 0,
            library_tab: 0,
            text_editing: false,
            links_requested: Default::default(),
            playlist_view: Default::default(),
            big_player: Default::default(),
            card_motion: Default::default(),
            drag_reorder: None,
            track_drag: None,
            drag_rows: Vec::new(),
            on_screen: None,
            left_at: Vec::new(),
            playlist_deletion: None,
            confirm: None,
            track_deletion: None,
            properties: None,
            welcome: welcome::Welcome::dismissed(),
        };
        let mut headless = Headless::new(1440, 1300, 1.0).expect("GPU headless renderer");
        app.setup(&mut headless.ctx);
        let _ = app.covers.insert(
            "preview://cover/800/800".into(),
            headless.ctx.add_image(256, 256, cover_pixels()),
            None,
        );
        headless.step(&mut app, 1.0 / 60.0, &[]);
        let rows = app.drag_rows.clone();
        assert_eq!(rows.len(), 30, "the rows of the playlist are measured");

        // Another key is chosen; the one in use turns the order around.
        for (at, sort) in [
            (vec2(1261.0, 680.0), "title:asc"),
            (vec2(1155.0, 680.0), "added:desc"),
        ] {
            headless.step(&mut app, 1.0 / 60.0, &[Event::PointerMoved(at)]);
            headless.step(&mut app, 1.0 / 60.0, &[Event::PointerDown]);
            headless.step(&mut app, 1.0 / 60.0, &[Event::PointerUp]);
            let chosen =
                std::iter::from_fn(|| messages.try_recv().ok()).find_map(|message| match message {
                    Message::SetPlaylistSort(_, chosen) => Some(chosen.encode()),
                    _ => None,
                });
            assert_eq!(chosen.as_deref(), Some(sort));
        }

        // The third row is pressed and carried onto the sixth one.
        let picked = rows[2].1.center();
        headless.step(&mut app, 1.0 / 60.0, &[Event::PointerMoved(picked)]);
        headless.step(&mut app, 1.0 / 60.0, &[Event::PointerDown]);
        headless.step(
            &mut app,
            1.0 / 60.0,
            &[Event::PointerMoved(picked + vec2(0.0, 60.0))],
        );
        let drag = app.track_drag.clone().expect("the row is picked up");
        assert_eq!(drag.from, 2);
        assert_eq!(drag.playlist, "db:1");
        // Over the lower half of the sixth row: it lands after it.
        let over = rows[5].1.center() + vec2(0.0, 12.0);
        headless.step(&mut app, 1.0 / 60.0, &[Event::PointerMoved(over)]);
        assert_eq!(
            app.track_drag.as_ref().expect("carried").target,
            5,
            "the line sits under the sixth row"
        );
        save_preview(&headless, 1440, 1300, "desktop-playlist-drag");
        headless.step(&mut app, 1.0 / 60.0, &[Event::PointerUp]);
        assert!(app.track_drag.is_none(), "the drop ends the drag");
        // The window also reports its size and asks for covers.
        let message = std::iter::from_fn(|| messages.try_recv().ok())
            .find(|message| matches!(message, Message::PlaylistEdit(_)))
            .expect("the move is sent");
        let Message::PlaylistEdit(edit) = &message else {
            panic!("a move was expected: {message:?}");
        };
        let crate::playlist_edit::PlaylistEdit::Reorder { playlist, from, to } = edit else {
            panic!("a move was expected: {message:?}");
        };
        assert_eq!((playlist.as_str(), *from, *to), ("db:1", 2, 5));
        {
            let mut state = app.app.lock();
            state.dispatch(message).spawn(app.input.clone());
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        {
            let state = app.app.lock();
            assert_eq!(state.detail_tracks[5].id.0, "preview-2");
            assert_eq!(state.detail_tracks[2].id.0, "preview-3");
        }
        let items = db.playlist_items(playlist_row).await.expect("items");
        assert_eq!(items[5].1, "preview-2");

        // The same row again, held on the bottom edge: the page scrolls by
        // itself, faster and faster.
        headless.step(
            &mut app,
            1.0 / 60.0,
            &[Event::PointerMoved(rows[2].1.center())],
        );
        headless.step(&mut app, 1.0 / 60.0, &[Event::PointerDown]);
        let edge = vec2(rows[2].1.center().x, 1150.0);
        headless.step(&mut app, 1.0 / 60.0, &[Event::PointerMoved(edge)]);
        let before = app.drag_rows[10].1.min.y;
        for _ in 0..120 {
            headless.step(&mut app, 1.0 / 60.0, &[]);
        }
        let drag = app.track_drag.as_ref().expect("still carried");
        assert!(
            drag.zone > 1.0,
            "the edge zone has been held: {}",
            drag.zone
        );
        let after = app.drag_rows[10].1.min.y;
        assert!(
            after < before - 100.0,
            "the page scrolled by itself: {before} -> {after}"
        );
        save_preview(&headless, 1440, 1300, "desktop-playlist-drag-scroll");
        headless.step(&mut app, 1.0 / 60.0, &[Event::PointerUp]);
        services.engine.shutdown();
    }

    /// The Properties window of a song of the account's library, with the tags
    /// of the server in the form.
    #[tokio::test]
    #[ignore = "requires a GPU; writes visual previews under target/ui-previews"]
    async fn render_properties_previews() {
        use crate::track_menu::{PropertiesData, TrackMenuMessage};
        let services = services().await;
        let mut app = preview_app(services.clone());
        let song = track(0);
        for (tab, size, dark, name) in [
            (0, (1280, 800), false, "properties-details"),
            (0, (1280, 800), true, "properties-dark"),
            (1, (1280, 800), true, "properties-listening"),
            (2, (1280, 800), true, "properties-lyrics"),
            (1, (390, 844), true, "properties-listening-compact"),
            (0, (390, 844), true, "properties-compact"),
        ] {
            app.app.lock().dark = dark;
            let data = PropertiesData {
                track: song.clone(),
                props: Default::default(),
                plays: 3,
                last_play: None,
                local: None,
                cloud: crate::track_sync::CloudState::Ready(Box::new(
                    am_cloudsync::track_tags::TrackTags {
                        cloud_id: 1,
                        title: "Title on the server".into(),
                        artist: "Artist on the server".into(),
                        rating: 80,
                        catalog_id: Some(1),
                        start_ms: 12_000,
                        equalizer: "#!#109#!#".into(),
                        ..Default::default()
                    },
                )),
            };
            let _ =
                app.app
                    .lock()
                    .dispatch(Message::TrackMenu(TrackMenuMessage::PropertiesLoaded(
                        Box::new(data),
                    )));
            let text: Vec<String> = (1..=40).map(|n| format!("Line number {n}")).collect();
            app.app.lock().properties_lyrics = Some((song.id.0.clone(), text.join("\n")));
            let mut window = properties::PropertiesWindow::new(song.clone());
            window.tab = tab;
            app.properties = Some(window);
            render(&mut app, size.0, size.1, name);
            if tab == 2 {
                // Long lyrics move with the wheel, and stay where it left them.
                use rust_glass::input::Event;
                let mut headless = Headless::new(1280, 800, 1.0).expect("GPU headless renderer");
                app.setup(&mut headless.ctx);
                let mut steps = |events: &[Event]| {
                    headless.step(&mut app, 1.0 / 60.0, events);
                    for _ in 0..60 {
                        headless.step(&mut app, 1.0 / 60.0, &[]);
                    }
                    let pixels = headless.pixels();
                    save_preview(&headless, 1280, 800, "properties-lyrics-scrolled");
                    let row =
                        |y: usize| pixels[(y * 1280 + 335) * 4..(y * 1280 + 500) * 4].to_vec();
                    (240..540).flat_map(row).collect::<Vec<u8>>()
                };
                let top = steps(&[Event::PointerMoved(vec2(640.0, 400.0))]);
                let below = steps(&[Event::Scroll(vec2(0.0, -205.0))]);
                let differ = |a: &[u8], b: &[u8]| {
                    a.iter()
                        .zip(b)
                        .filter(|(a, b)| a.abs_diff(**b) > 60)
                        .count()
                };
                assert!(differ(&top, &below) > 2_000, "the lyrics did not move");
                let back = steps(&[Event::Scroll(vec2(0.0, 900.0))]);
                assert!(differ(&top, &back) < 500, "the lyrics did not go back");
            }
        }
        services.engine.shutdown();
    }

    /// Ctrl+V asks for the copied picture, unless a field takes copied words.
    #[tokio::test]
    #[ignore = "requires a GPU"]
    async fn paste_takes_a_picture_where_a_cover_is_chosen() {
        use rust_glass::input::{Event, Key, Modifiers};
        let services = services().await;
        let mut app = preview_app(services.clone());
        let (input, mut sent) = tokio::sync::mpsc::unbounded_channel();
        app.input = input;
        let mut headless = Headless::new(1280, 900, 1.0).expect("GPU headless renderer");
        app.setup(&mut headless.ctx);
        let command = Event::Modifiers(Modifiers {
            ctrl: true,
            command: true,
            ..Default::default()
        });
        for (screen, wanted) in [(Screen::NewPlaylist, true), (Screen::Home, false)] {
            app.app.lock().screen = screen;
            headless.step(&mut app, 1.0 / 60.0, &[]);
            while sent.try_recv().is_ok() {}
            let paste = [command.clone(), Event::Key(Key::Char('v'))];
            headless.step(&mut app, 1.0 / 60.0, &paste);
            let mut asked = 0;
            while let Ok(message) = sent.try_recv() {
                if matches!(message, Message::PlaylistCover(CoverMessage::Paste)) {
                    asked += 1;
                }
            }
            assert_eq!(asked, usize::from(wanted));
        }
        app.app.lock().screen = Screen::NewPlaylist;
        app.text_editing = true;
        app.paste_cover(&app.app.lock(), true);
        assert!(sent.try_recv().is_err(), "the words go to the field");
        services.engine.shutdown();
    }

    /// Settings, account and the page that creates a playlist.
    #[tokio::test]
    #[ignore = "requires a GPU; writes visual previews under target/ui-previews"]
    async fn render_settings_previews() {
        use crate::collections::NewPlaylistMessage as Change;
        let services = services().await;
        let client = am_applemusic::AppleClient::new(am_applemusic::ClientConfig::default());
        *services.apple.write() = Some(Arc::new(client.expect("client")));
        let mut app = preview_app(services.clone());
        {
            let mut state = app.app.lock();
            state.dark = true;
            state.screen = Screen::Settings;
            state.library.local_folders = vec!["C:/Music".into(), "D:/Vinyl".into()];
            state.storage = Some(crate::Storage { covers: 236 << 20 });
            state.services.config.lock().audio.equalizer_on = true;
            state.services.config.lock().audio.equalizer = am_audio::tone::PRESETS[16].1;
            let format = Message::SetFormat(am_core::AudioFormat::Dolby);
            let _ = state.dispatch(format);
            let mixes = Message::SetTransition(am_config::Transition::AutoMix);
            let _ = state.dispatch(mixes);
            assert_eq!(
                state.config().apple_music.format,
                am_core::AudioFormat::Dolby
            );
            let device = |key: &str, name: &str, is_default| am_output::DeviceInfo {
                key: key.into(),
                name: name.into(),
                is_default,
                formats: Vec::new(),
                max_channels: 2,
                exclusive_capable: true,
                open_modes: Vec::new(),
            };
            state.devices = vec![
                device("a", "Speakers (Realtek Audio)", true),
                device("b", "USB headphones", false),
            ];
        }
        render(&mut app, 1280, 2000, "settings");
        {
            let mut state = app.app.lock();
            state.services.config.lock().audio.output_mode = am_config::OutputMode::Exclusive;
            state.transport = am_audio::Transport::Playing;
            let quality = am_core::SourceQuality::new(
                am_core::Codec::Alac,
                am_core::SampleKind::S24,
                96_000,
                am_core::ChannelLayout::Stereo,
            );
            state.path.source = Some(quality);
            state.path.caps = Some(am_output::SinkCaps {
                format_matches_source: true,
                path_untouched: true,
                exclusive: true,
                open_mode: am_output::OpenMode::Exclusive,
            });
        }
        render(&mut app, 1280, 2700, "settings-bit-perfect");
        {
            let mut state = app.app.lock();
            state.services.config.lock().audio.output_mode = am_config::OutputMode::Shared;
            state.path = am_audio::PathReport::empty();
            state.transport = am_audio::Transport::Idle;
        }
        {
            // Another font, picked from what this computer has.
            let mut text = rust_glass::text::TextEngine::new();
            let mut fonts = crate::fonts::Fonts::default();
            fonts.load(&mut text, std::path::Path::new(""));
            println!("text {:?}, emoji {:?}", fonts.families, fonts.emoji);
            let state = app.app.lock();
            state.services.config.lock().ui.font = fonts.families.last().cloned();
        }
        render(&mut app, 1280, 900, "settings-font");
        app.app.lock().services.config.lock().ui.font = None;
        {
            use am_core::equalizer::{Point, PointKind};
            let point = |kind, frequency, gain, q| Point {
                on: true,
                kind,
                frequency,
                gain,
                q,
            };
            let state = app.app.lock();
            let audio = &mut state.services.config.lock().audio;
            audio.equalizer_expert = true;
            audio.preamp = -3.0;
            audio.equalizer_points = vec![
                point(PointKind::LowShelf, 105.0, 7.0, 0.7),
                point(PointKind::Peak, 420.0, -4.0, 1.2),
                point(PointKind::Peak, 3_100.0, 5.0, 3.0),
                point(PointKind::HighShelf, 9_000.0, -3.0, 0.7),
            ];
        }
        render(&mut app, 1280, 2400, "settings-expert");
        render(&mut app, 390, 2800, "settings-expert-compact");
        {
            let mut state = app.app.lock();
            state.dark = false;
            state.services.config.lock().audio.equalizer_expert = false;
        }
        render(&mut app, 1280, 2000, "settings-light");
        render(&mut app, 390, 2400, "settings-compact");
        {
            let mut state = app.app.lock();
            state.dark = true;
            state.screen = Screen::Account;
            state.profile = Some(am_applemusic::AccountProfile {
                picture: Some(artwork()),
                name: Some("Ada Rossi".into()),
                handle: Some("adarossi".into()),
                subscribed: Some(true),
                storefront: Some("it".into()),
            });
            state.last_account_sync = Some(std::time::Instant::now());
            state.listening = Some(crate::Listening {
                plays: 1284,
                most_played: (0..5).map(|n| (track(n), 42 - n as i64 * 7)).collect(),
            });
        }
        render(&mut app, 1280, 1300, "account");
        app.app.lock().dark = false;
        render(&mut app, 390, 1400, "account-compact");
        app.confirm = Some(super::Confirm::SignOut);
        render(&mut app, 1280, 800, "account-leave");
        app.confirm = None;
        {
            let mut state = app.app.lock();
            state.dark = true;
            state.screen = Screen::NewPlaylist;
            state.played = (0..8).map(track).collect();
        }
        render(&mut app, 1280, 900, "new-playlist-empty");
        {
            let mut state = app.app.lock();
            let _ = state.dispatch(Message::NewPlaylist(Change::Toggle(Box::new(track(1)))));
            state.new_playlist.cover = "preview".into();
        }
        render(&mut app, 1280, 900, "new-playlist-cover");
        app.app.lock().new_playlist = Default::default();
        {
            let mut state = app.app.lock();
            for change in [
                Change::Name("Summer Trip".into()),
                Change::Description("For the road, from morning to night".into()),
                Change::Toggle(Box::new(track(1))),
                Change::Toggle(Box::new(track(3))),
                Change::Toggle(Box::new(track(4))),
                Change::Toggle(Box::new(track(4))),
            ] {
                let _ = state.dispatch(Message::NewPlaylist(change));
            }
            assert_eq!(state.new_playlist.songs.len(), 2);
            let mut own = track(9);
            own.id = am_core::Id::new("local:9");
            state.played.insert(0, own);
            // A song that is only here waits for a playlist that is only here.
            let offers = |state: &App| {
                let choices = state.new_playlist_choices(30);
                choices.iter().any(|track| track.id.0 == "local:9")
            };
            assert!(!offers(&state));
            let _ = state.dispatch(Message::NewPlaylist(Change::OnlyHere(true)));
            assert!(offers(&state));
            let _ = state.dispatch(Message::NewPlaylist(Change::OnlyHere(false)));
        }
        render(&mut app, 1280, 900, "new-playlist");
        app.app.lock().dark = false;
        render(&mut app, 390, 1000, "new-playlist-compact");
        services.engine.shutdown();
    }

    #[tokio::test]
    #[ignore = "requires a GPU; writes visual previews under target/ui-previews"]
    async fn render_downloads_previews() {
        use crate::download_groups::DownloadGroup;
        let services = services().await;
        let mut app = preview_app(services.clone());
        {
            let mut state = app.app.lock();
            state.dark = true;
            state.screen = Screen::Downloaded;
            let songs: Vec<_> = (0..24).map(track).collect();
            let group = |id: &str, title: &str, songs: &[am_core::Track]| {
                DownloadGroup::new(id, title.into(), Some(artwork()), songs)
            };
            state.download_groups = vec![
                group("p.1", "Summer Trip", &songs[..12]),
                group("p.2", "Workout", &songs[10..20]),
                group("album:7", "Chromatic Studies", &songs[14..18]),
            ];
            for (n, song) in songs.iter().enumerate() {
                let status = match n {
                    0..=17 | 20..=22 => am_db::DownloadStatus::Completed,
                    23 => am_db::DownloadStatus::Failed,
                    _ => continue,
                };
                state.download_records.push(am_db::DownloadRecord {
                    apple_id: song.id.0.clone(),
                    path: concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml").into(),
                    quality: None,
                    status,
                    size_bytes: 8 << 20,
                    error: None,
                });
                let id = song.id.0.clone();
                state.download_metadata.insert(id, song.clone());
            }
        }
        render(&mut app, 1280, 1300, "downloads");
        render(&mut app, 390, 1500, "downloads-compact");
        app.app.lock().screen = Screen::DownloadedGroup("p.2".into());
        render(&mut app, 1280, 1000, "downloads-playlist");
        services.engine.shutdown();
    }

    #[tokio::test]
    #[ignore = "requires a GPU; writes visual previews under target/ui-previews"]
    async fn render_language_previews() {
        let services = services().await;
        let mut app = preview_app(services.clone());
        for language in super::LANGUAGES {
            crate::lang::tests::only_here(language.tag);
            {
                let mut state = app.app.lock();
                state.dark = true;
                state.screen = Screen::Settings;
                let mut config = state.services.config.lock();
                config.ui.language = Some(language.tag.into());
                config.audio.transition = am_config::Transition::AutoMix;
            }
            let name = format!("language-{}", language.tag);
            render(&mut app, 1280, 2150, &name);
            app.app.lock().screen = Screen::Library;
            render(&mut app, 1000, 800, &format!("{name}-library"));
        }
        services.engine.shutdown();
    }

    /// The page that adds a song, before and after the file is chosen.
    #[tokio::test]
    #[ignore = "requires a GPU; writes visual previews under target/ui-previews"]
    async fn render_import_previews() {
        use crate::local_editor::EditorMessage;
        let services = services().await;
        let client = am_applemusic::AppleClient::new(am_applemusic::ClientConfig::default());
        *services.apple.write() = Some(Arc::new(client.expect("client")));
        let mut app = preview_app(services.clone());
        app.app.lock().screen = Screen::ImportTrack;
        app.app.lock().dark = true;
        render(&mut app, 1280, 800, "import-empty");
        render(&mut app, 390, 844, "import-empty-compact");
        {
            let mut state = app.app.lock();
            state.local_editor.audio = "C:/Music/Summer/03 - Velvet Lights.flac".into();
            state.local_editor.title = "Velvet Lights".into();
            state.local_editor.artist = "Studio Aurora".into();
            state.local_editor.album = "Chromatic Studies".into();
            state.local_editor.genre = "Electronic".into();
            state.local_editor.year = "2026".into();
        }
        render(&mut app, 1280, 800, "import-no-cover");
        {
            let mut state = app.app.lock();
            let cover = EditorMessage::CoverReady(Some(Ok("preview".into())));
            let _ = state.dispatch(Message::Editor(cover));
            state.dark = false;
        }
        render(&mut app, 1280, 800, "import-cover");
        render(&mut app, 390, 844, "import-compact");
        {
            // The choice is remembered, and the songs added are listed apart.
            let mut state = app.app.lock();
            state.dark = true;
            let only_here = EditorMessage::OnlyHere(true);
            let _ = state.dispatch(Message::Editor(only_here));
            assert!(state.session_state().add_only_here);
        }
        render(&mut app, 1280, 1000, "import-only-here");
        {
            let mut state = app.app.lock();
            let mut songs: Vec<_> = (0..4).map(track).collect();
            for (row, song) in songs.iter_mut().enumerate() {
                song.id = am_core::Id::new(format!("local:{row}"));
            }
            let mut twin = songs[1].clone();
            twin.id = am_core::Id::new("i.twin");
            state.library.account_tracks = vec![twin];
            state.library.local_tracks = songs.clone();
            state.recently_added = songs;
            state.rebuild_library_tracks();
            assert!(state.is_shared("local:1") && !state.can_share("local:1"));
            assert!(state.can_share("local:0"));
            state.screen = Screen::LocalSongs;
        }
        render(&mut app, 1280, 800, "local-songs");
        services.engine.shutdown();
    }

    fn save_preview(headless: &Headless, width: u32, height: u32, name: &str) {
        let directory =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/ui-previews");
        std::fs::create_dir_all(&directory).expect("preview directory");
        image::save_buffer(
            directory.join(format!("{name}.png")),
            &headless.pixels(),
            width,
            height,
            image::ColorType::Rgba8,
        )
        .expect("save UI preview");
    }
}
