//! The fixed frame of the window: grey sidebar, separator and window buttons.

use crate::lang::tr;
use rust_glass::prelude::*;

use super::{GlassApp, PlaylistDeletion};
use crate::chrome::TITLE_BAR;
#[cfg(target_os = "linux")]
use crate::theme::Metrics;
use crate::theme::{colors, SIDEBAR_WIDTH};
use crate::widgets;
use crate::{App, Message, Screen};
#[cfg(target_os = "linux")]
use rust_glass::winit::window::ResizeDirection;

const ROW: f32 = 30.0;
const HEADER: f32 = 34.0;
const FOOTER: f32 = 80.0;
const INSET: f32 = 10.0;
const BRAND_HEIGHT: f32 = 21.0;

enum Entry {
    Header(&'static str),
    Item {
        icon: Icon,
        label: String,
        screen: Screen,
        artwork: Option<am_core::Artwork>,
    },
}

impl Entry {
    fn item(icon: Icon, label: &str, screen: Screen) -> Self {
        Self::Item {
            icon,
            label: label.to_string(),
            screen,
            artwork: None,
        }
    }

    fn cover(mut self, artwork: Option<am_core::Artwork>) -> Self {
        if let Self::Item { artwork: slot, .. } = &mut self {
            *slot = artwork;
        }
        self
    }

    fn height(&self) -> f32 {
        match self {
            Self::Header(_) => HEADER,
            Self::Item { .. } => ROW,
        }
    }
}

fn entries(app: &App) -> Vec<Entry> {
    let mut entries = vec![Entry::item(Icon::Home, tr("Home"), Screen::Home)];
    // Mystify does not expose the Apple-style New/Browse feed yet. Keep the
    // original entry for Apple sessions, and omit it in Spotify mode.
    if !app.services.catalog.has_spotify() {
        entries.push(Entry::item(Icon::Grid, tr("New"), Screen::Browse));
    }
    entries.extend([
        Entry::item(Icon::Wifi, tr("Radio"), Screen::Radio),
        Entry::item(Icon::Search, tr("Search"), Screen::Search),
        Entry::Header(tr("Library")),
        Entry::item(Icon::Calendar, tr("Recently Added"), Screen::RecentlyAdded),
        Entry::item(Icon::Heart, tr("Favourites"), Screen::Favourites),
        Entry::item(Icon::Eye, tr("History"), Screen::History),
        Entry::item(Icon::Layers, tr("Albums"), Screen::Albums),
        Entry::item(Icon::User, tr("Artists"), Screen::Artists),
        Entry::item(Icon::Music, tr("Songs"), Screen::Songs),
        Entry::item(Icon::Window, tr("Local Songs"), Screen::LocalSongs),
        Entry::Header(tr("Downloads")),
        Entry::item(Icon::Download, tr("Downloaded"), Screen::Downloaded),
        Entry::item(Icon::Plus, tr("Add Song"), Screen::ImportTrack),
        Entry::Header(tr("Stations")),
        Entry::item(Icon::Flash, tr("My Stations"), Screen::Stations),
        Entry::Header(tr("Playlists")),
        Entry::item(Icon::Folder, tr("My Playlists"), Screen::Playlists),
        Entry::item(Icon::Plus, tr("Create Playlist"), Screen::NewPlaylist),
    ]);
    entries.extend(app.local_playlists.iter().map(|playlist| {
        Entry::item(
            Icon::Star,
            &playlist.name,
            Screen::Playlist(crate::local_playlist_id(playlist.id)),
        )
        .cover(app.local_covers.get(&playlist.id).cloned())
    }));
    // The account's playlists pinned on Apple's servers come first, in pin
    // order; the stable sort keeps every other playlist in its own order.
    let mut account: Vec<_> = app.playlists.iter().collect();
    account.sort_by_key(|playlist| {
        app.pinned_playlists
            .iter()
            .position(|(id, _)| *id == playlist.id.0)
            .unwrap_or(usize::MAX)
    });
    entries.extend(account.into_iter().map(|playlist| {
        let pinned = app
            .pinned_playlists
            .iter()
            .any(|(id, _)| *id == playlist.id.0);
        Entry::item(
            if pinned { Icon::Pin } else { Icon::Music },
            &playlist.name,
            Screen::Playlist(playlist.id.0.clone()),
        )
        .cover(playlist.artwork.clone())
    }));
    entries
}

impl GlassApp {
    pub(super) fn draw_sidebar(&mut self, ctx: &mut Context, app: &App, height: f32) {
        let (background, separator) = if app.dark {
            (colors::SIDEBAR_DARK, colors::SEPARATOR_DARK)
        } else {
            (colors::SIDEBAR, colors::SEPARATOR)
        };
        {
            let mut painter = ctx.background();
            painter.fill(
                rect(0.0, 0.0, SIDEBAR_WIDTH, height),
                Corner::Radius(0.0),
                // Lets the light of the song through.
                crate::song_tone::surface(background)
                    .fade(1.0 - 0.45 * crate::song_tone::strength()),
            );
            painter.fill(
                rect(SIDEBAR_WIDTH, 0.0, 1.0, height),
                Corner::Radius(0.0),
                crate::song_tone::surface(separator),
            );
        }

        let logo_color = if app.dark {
            colors::LABEL_DARK
        } else {
            colors::TEXT
        };
        let logo_color = crate::song_tone::text(logo_color);
        let top = TITLE_BAR + 4.0;
        let place = rect(0.0, top, SIDEBAR_WIDTH, BRAND_HEIGHT + 8.0);
        // Above the picture of the lyrics page, which reaches under it.
        let brand = if app.services.catalog.has_spotify() {
            tr("Musiqapp")
        } else {
            tr("Music")
        };
        region(ctx, "sidebar-logo", place, |ui| {
            widgets::text(
                ui,
                vec2(18.0, top + 2.0),
                brand,
                24.0,
                Weight::Bold,
                logo_color,
            );
        });

        let entries = entries(app);
        let top = TITLE_BAR + BRAND_HEIGHT + 20.0;
        let list = rect(0.0, top, SIDEBAR_WIDTH, (height - top - FOOTER).max(ROW));
        region(ctx, "sidebar-list", list, |ui| {
            ui.spacing = 0.0;
            ScrollArea::new()
                .id("sidebar-scroll")
                .show(ui, |ui| self.draw_entries(ui, app, &entries));
        });

        let footer = rect(0.0, height - FOOTER, SIDEBAR_WIDTH, FOOTER);
        region(ctx, "sidebar-footer", footer, |ui| {
            let account = [
                Entry::item(Icon::User, tr("Account"), Screen::Account)
                    .cover(app.avatar().cloned()),
                Entry::item(Icon::Gear, tr("Settings"), Screen::Settings),
            ];
            self.draw_entries(ui, app, &account);
        });
    }

    /// Draws one column of entries, with a highlight that slides to the
    /// selected one.
    fn draw_entries(&mut self, ui: &mut Ui, app: &App, entries: &[Entry]) {
        let width = ui.available_width();
        let total: f32 = entries.iter().map(Entry::height).sum();
        let area = ui.allocate(vec2(width, total));
        let (label, secondary, selection) = if app.dark {
            (
                colors::LABEL_DARK,
                colors::LABEL_SECONDARY_DARK,
                colors::SELECTION_DARK,
            )
        } else {
            (colors::TEXT, colors::TEXT_SECONDARY, colors::SELECTION)
        };
        let label = crate::song_tone::text(label);
        let secondary = crate::song_tone::text(secondary);
        let selection = crate::song_tone::surface(selection);

        let mut offset = 0.0;
        let mut target = None;
        for entry in entries {
            if matches!(entry, Entry::Item { screen, .. } if *screen == app.screen) {
                target = Some(offset);
            }
            offset += entry.height();
        }
        if let Some(target) = target {
            let id = ui.make_id("sidebar-highlight");
            let y = ui.ctx.animate(id, target, Tuning::SMOOTH);
            let highlight = rect(area.min.x + INSET, area.min.y + y, width - INSET * 2.0, ROW);
            ui.painter().fill(highlight, Corner::Radius(8.0), selection);
        }

        let mut top = area.min.y;
        for (index, entry) in entries.iter().enumerate() {
            let row = rect(area.min.x + INSET, top, width - INSET * 2.0, entry.height());
            top += entry.height();
            match entry {
                Entry::Header(title) => widgets::text(
                    ui,
                    vec2(row.min.x + 8.0, row.min.y + 14.0),
                    title,
                    12.0,
                    Weight::Semibold,
                    secondary,
                ),
                Entry::Item {
                    icon,
                    label: title,
                    screen,
                    artwork,
                } => {
                    let id = ui.make_id(("sidebar-item", index));
                    let response = ui.interact(id, row, Sense::Press);
                    ui.ctx.focusable(response.id);
                    ui.ctx.access_label(response.id, title.as_str());
                    let selected = *screen == app.screen;
                    if response.hovered && !selected {
                        ui.painter()
                            .fill(row, Corner::Radius(8.0), selection.alpha(0.45));
                    }
                    let tint = if selected {
                        crate::song_tone::accent(colors::SYSTEM_BLUE)
                    } else {
                        secondary
                    };
                    if let Some(artwork) = artwork {
                        self.request_visible_artwork(row.intersects(&ui.clip), Some(artwork));
                    }
                    let cover = self.listed_artwork(artwork.as_ref());
                    let pin_pending = match screen {
                        Screen::Playlist(pid) => app.pin_operation_pending(pid),
                        _ => false,
                    };
                    if pin_pending {
                        widgets::draw_upload_badge(
                            ui,
                            vec2(row.min.x + 18.0, row.center().y),
                            widgets::UploadBadge::Uploading,
                        );
                    } else if let Some(image) = cover {
                        widgets::cover(
                            ui,
                            rect(row.min.x + 7.0, row.center().y - 11.0, 22.0, 22.0),
                            Some(image),
                            // The picture of a person is round.
                            if *screen == Screen::Account {
                                11.0
                            } else {
                                5.0
                            },
                            app.dark,
                        );
                        if *icon == Icon::Pin {
                            let pin = vec2(row.min.x + 27.0, row.center().y - 7.0);
                            ui.painter().fill(
                                Rect::from_center_size(pin, Vec2::splat(14.0)),
                                Corner::Capsule,
                                Color::black(0.55),
                            );
                            ui.painter().icon(pin, 10.0, Icon::Pin, Color::WHITE);
                        }
                    } else {
                        ui.painter().icon(
                            vec2(row.min.x + 18.0, row.center().y),
                            16.0,
                            *icon,
                            tint,
                        );
                    }
                    widgets::text(
                        ui,
                        vec2(row.min.x + 36.0, row.center().y - 9.0),
                        &widgets::fitted(title, row.width() - 44.0, 14.0),
                        14.0,
                        if selected {
                            Weight::Semibold
                        } else {
                            Weight::Regular
                        },
                        label,
                    );
                    ui.focus_ring(response.id, row, Corner::Radius(8.0));
                    if response.clicked && !selected {
                        // A playlist has to be loaded, not only shown.
                        self.send(match screen {
                            Screen::Playlist(id) => Message::OpenPlaylist(id.clone()),
                            screen => Message::Navigate(screen.clone()),
                        });
                    }
                    // Secondary click on a playlist: the menu offers to delete
                    // it, locally or on Apple's servers for account playlists.
                    if let Screen::Playlist(pid) = screen {
                        let local = crate::collections::local_playlist_row(pid).is_some();
                        let account = app.playlists.iter().any(|p| p.id.0 == *pid);
                        if local || account {
                            let menu = response.id.with("ctx");
                            let pid = pid.clone();
                            let pin_index =
                                app.pinned_playlists.iter().position(|(id, _)| *id == pid);
                            let pinned = pin_index.is_some();
                            // The pins around this one, to move it up or down.
                            let (prev_pin, next_pin, pin_pos) = match pin_index {
                                Some(i) => (
                                    i.checked_sub(1)
                                        .and_then(|p| app.pinned_playlists.get(p).cloned()),
                                    app.pinned_playlists.get(i + 1).cloned(),
                                    app.pinned_playlists[i].1.clone(),
                                ),
                                None => (None, None, None),
                            };
                            context_menu(ui.ctx, &response, 220.0, |ui| {
                                if ui.add(MenuItem::new(tr("Play")).icon(Icon::Play)).clicked() {
                                    self.send(Message::PlayPlaylist {
                                        id: pid.clone(),
                                        shuffle: false,
                                    });
                                    ui.ctx.set_popup(menu, false);
                                }
                                if ui
                                    .add(MenuItem::new(tr("Shuffle|action")).icon(Icon::Flash))
                                    .clicked()
                                {
                                    self.send(Message::PlayPlaylist {
                                        id: pid.clone(),
                                        shuffle: true,
                                    });
                                    ui.ctx.set_popup(menu, false);
                                }
                                if ui
                                    .add(MenuItem::new(tr("Open")).icon(Icon::Folder))
                                    .clicked()
                                {
                                    self.send(Message::OpenPlaylist(pid.clone()));
                                    ui.ctx.set_popup(menu, false);
                                }
                                if account {
                                    let label = if pinned {
                                        tr("Unpin")
                                    } else {
                                        tr("Pin Playlist")
                                    };
                                    if ui.add(MenuItem::new(label).icon(Icon::Pin)).clicked() {
                                        self.send(Message::PlaylistEdit(
                                            crate::playlist_edit::PlaylistEdit::TogglePin {
                                                playlist: pid.clone(),
                                                pin: !pinned,
                                            },
                                        ));
                                        ui.ctx.set_popup(menu, false);
                                    }
                                    // Reordering the pins is shared with the
                                    // other clients through Apple's servers.
                                    if pinned
                                        && pin_index.is_some_and(|i| i > 0)
                                        && ui
                                            .add(MenuItem::new(tr("Move to Top")).icon(Icon::Pin))
                                            .clicked()
                                    {
                                        self.send(Message::PlaylistEdit(
                                            crate::playlist_edit::PlaylistEdit::MovePin {
                                                playlist: pid.clone(),
                                                after: "top".to_string(),
                                            },
                                        ));
                                        ui.ctx.set_popup(menu, false);
                                    }
                                    // Move the previous pin after this one: the
                                    // two swap their places.
                                    if let (Some((prev_id, _)), Some(pos)) = (&prev_pin, &pin_pos) {
                                        if ui
                                            .add(MenuItem::new(tr("Move Up")).icon(Icon::ChevronUp))
                                            .clicked()
                                        {
                                            self.send(Message::PlaylistEdit(
                                                crate::playlist_edit::PlaylistEdit::MovePin {
                                                    playlist: prev_id.clone(),
                                                    after: pos.clone(),
                                                },
                                            ));
                                            ui.ctx.set_popup(menu, false);
                                        }
                                    }
                                    // Move this pin after the next one: the two
                                    // swap their places.
                                    if let Some(next_pos) =
                                        next_pin.as_ref().and_then(|p| p.1.clone())
                                    {
                                        if ui
                                            .add(
                                                MenuItem::new(tr("Move Down"))
                                                    .icon(Icon::ChevronDown),
                                            )
                                            .clicked()
                                        {
                                            self.send(Message::PlaylistEdit(
                                                crate::playlist_edit::PlaylistEdit::MovePin {
                                                    playlist: pid.clone(),
                                                    after: next_pos,
                                                },
                                            ));
                                            ui.ctx.set_popup(menu, false);
                                        }
                                    }
                                }
                                if ui
                                    .add(
                                        MenuItem::new(tr("Delete")).icon(Icon::Trash).destructive(),
                                    )
                                    .clicked()
                                {
                                    self.playlist_deletion = Some(PlaylistDeletion {
                                        id: pid.clone(),
                                        name: title.to_string(),
                                        local,
                                    });
                                    self.track_deletion = None;
                                    ui.ctx.set_popup(menu, false);
                                }
                            });
                        }
                    }
                }
            }
        }
    }

    /// Handles title-bar dragging and edge resizing without native Linux decorations.
    #[cfg(target_os = "linux")]
    pub(super) fn handle_window_input(&mut self, ctx: &mut Context, metrics: Metrics) {
        if !ctx.input.pressed {
            return;
        }
        let Some(pointer) = ctx.input.pointer else {
            return;
        };
        let width = ctx.screen.width();
        let height = ctx.screen.height();
        const BORDER: f32 = 6.0;
        let left = pointer.x < BORDER;
        let right = pointer.x >= width - BORDER;
        let top = pointer.y < BORDER;
        let bottom = pointer.y >= height - BORDER;
        let direction = if self.window_maximized {
            None
        } else {
            match (left, right, top, bottom) {
                (true, _, true, _) => Some(ResizeDirection::NorthWest),
                (_, true, true, _) => Some(ResizeDirection::NorthEast),
                (true, _, _, true) => Some(ResizeDirection::SouthWest),
                (_, true, _, true) => Some(ResizeDirection::SouthEast),
                (true, _, _, _) => Some(ResizeDirection::West),
                (_, true, _, _) => Some(ResizeDirection::East),
                (_, _, true, _) => Some(ResizeDirection::North),
                (_, _, _, true) => Some(ResizeDirection::South),
                _ => None,
            }
        };
        if let Some(direction) = direction {
            ctx.resize_window(direction);
            return;
        }
        if pointer.y >= TITLE_BAR {
            return;
        }
        let right_inset = if metrics.sidebar { 0.0 } else { 72.0 };
        let drag = rect(84.0, 0.0, (width - 84.0 - right_inset).max(0.0), TITLE_BAR);
        let buttons = rect(12.0, 10.0, 64.0, 20.0);
        if drag.contains(pointer) && !buttons.contains(pointer) {
            if ctx.input.double_clicked {
                self.window_maximized = !self.window_maximized;
                ctx.toggle_maximize_window();
            } else {
                ctx.drag_window();
            }
        }
    }

    /// Close, minimise and maximise inside the client on Windows and Linux.
    pub(super) fn draw_window_buttons(&mut self, ctx: &mut Context) {
        if !cfg!(any(target_os = "windows", target_os = "linux")) {
            return;
        }
        let maximized = self.window_maximized;
        let mut toggle_maximize = false;
        // Above the immersive player, the welcome and the videos, which cover
        // the whole window.
        let covered = self.big_player.risen || self.welcome.shown || self.video.on_screen();
        let order = if covered {
            Order::Modal
        } else {
            Order::Content
        };
        let layer = ctx.layer(Id::new("window-buttons"), order);
        let place = rect(12.0, 10.0, 70.0, 20.0);
        let mut ui = Ui::new(ctx, layer, Id::new("window-buttons"), place);
        ui.scope(|ui| {
            let buttons = [
                (tr("Close"), Color::hex(0xFF5F57), Icon::Close),
                (tr("Minimise"), Color::hex(0xFEBC2E), Icon::Minus),
                (
                    if maximized {
                        tr("Restore")
                    } else {
                        tr("Maximise")
                    },
                    Color::hex(0x28C840),
                    if maximized {
                        Icon::ChevronsUpDown
                    } else {
                        Icon::Plus
                    },
                ),
            ];
            let group = rect(12.0, 10.0, 64.0, 20.0);
            let group_hovered = ui
                .ctx
                .input
                .pointer
                .is_some_and(|pointer| group.contains(pointer));
            for (index, (name, color, icon)) in buttons.into_iter().enumerate() {
                let area = rect(12.0 + index as f32 * 22.0, 10.0, 20.0, 20.0);
                let id = ui.make_id(("window-button", index));
                let response = ui.interact(id, area, Sense::Click);
                ui.ctx.focusable(response.id);
                ui.ctx.access_label(response.id, name);
                let pressed = ui
                    .ctx
                    .animate_bool(response.id, response.held, Tuning::PRESS);
                let dot = Rect::from_center_size(area.center(), vec2(13.0, 13.0));
                ui.painter().fill(
                    dot,
                    Corner::Capsule,
                    color.lerp(Color::hex(0x000000), pressed * 0.3),
                );
                if group_hovered {
                    ui.painter()
                        .icon(area.center(), 10.0, icon, Color::rgba(0.0, 0.0, 0.0, 0.65));
                }
                ui.focus_ring(response.id, area, Corner::Capsule);
                if response.clicked {
                    match index {
                        0 => ui.ctx.close_window(),
                        1 => ui.ctx.minimize_window(),
                        _ if self.big_player.fullscreen => {
                            self.big_player.immersive.windowed = true;
                            ui.ctx.request_repaint();
                        }
                        _ => {
                            toggle_maximize = true;
                            ui.ctx.toggle_maximize_window();
                        }
                    }
                }
            }
        });
        if toggle_maximize {
            self.window_maximized = !self.window_maximized;
        }
    }
}
