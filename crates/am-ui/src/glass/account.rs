//! The page of the account: who it is, what they listen to, and the way out.

use crate::lang::{fill, tr};
use rust_glass::prelude::*;

use super::settings::{button, figures, group, page, row};
use super::{Confirm, GlassApp};
use crate::theme::{colors, spacing};
use crate::{widgets, App, Message};

const PICTURE: f32 = 112.0;
const SUBSCRIPTION: &str = "https://apps.apple.com/account/subscriptions";
const APPLE_ACCOUNT: &str = "https://account.apple.com";

/// Name of the country of a store, or its code for the less common ones.
fn country(code: &str) -> String {
    let name = match code {
        "it" => tr("Italy"),
        "us" => tr("United States"),
        "gb" => tr("United Kingdom"),
        "fr" => tr("France"),
        "de" => tr("Germany"),
        "es" => tr("Spain"),
        "ch" => tr("Switzerland"),
        "at" => tr("Austria"),
        "be" => tr("Belgium"),
        "nl" => tr("Netherlands"),
        "pt" => tr("Portugal"),
        "pl" => tr("Poland"),
        "ro" => tr("Romania"),
        "ua" => tr("Ukraine"),
        "ca" => tr("Canada"),
        "br" => tr("Brazil"),
        "jp" => tr("Japan"),
        _ => return code.to_uppercase(),
    };
    name.to_string()
}

/// How long ago something was done.
fn ago(elapsed: std::time::Duration) -> String {
    match elapsed.as_secs() / 60 {
        0 => tr("Updated just now").to_string(),
        1 => tr("Updated a minute ago").to_string(),
        minutes @ 2..=59 => fill("Updated {0} minutes ago", &[&minutes]),
        minutes if minutes < 120 => tr("Updated an hour ago").to_string(),
        minutes => fill("Updated {0} hours ago", &[&(minutes / 60)]),
    }
}

impl GlassApp {
    pub(super) fn draw_account(&mut self, ui: &mut Ui, app: &App) {
        if app.services.catalog.has_spotify() {
            page(ui, |ui| {
                widgets::page_title(ui, tr("Account"), None, app.dark);
                ui.space(spacing::XL);
                self.spotify_account_card(ui, app);
                ui.space(spacing::LG);
                let plays = app
                    .listening
                    .as_ref()
                    .map_or_else(|| "–".to_string(), |listening| listening.plays.to_string());
                figures(
                    ui,
                    &[
                        (app.playlists.len().to_string(), tr("Playlists")),
                        (
                            app.library.local_tracks.len().to_string(),
                            tr("Local Songs"),
                        ),
                        (app.download_records.len().to_string(), tr("Downloads")),
                        (plays, tr("Plays Here")),
                    ],
                );
                ui.space(spacing::XL);
                self.most_played(ui, app);
            });
            return;
        }
        if !app.services.catalog.has_spotify() {
            widgets::page_title(ui, tr("Account"), None, app.dark);
            let mut start = false;
            let mut cancel = false;
            let mut open = None;
            group(ui, "Spotify", |ui| {
                ui.label(tr("Connect your Spotify account to load music in the app."));
                ui.space(spacing::MD);
                if let Some(code) = app.spotify_device_code.as_ref() {
                    ui.strong(&code.user_code);
                    ui.secondary(tr("Enter this code on Spotify to finish signing in."));
                    ui.space(spacing::SM);
                    let uri = if code.verification_uri_complete.is_empty() {
                        code.verification_uri.clone()
                    } else {
                        code.verification_uri_complete.clone()
                    };
                    if ui.button(tr("Open Spotify sign-in")).clicked() {
                        open = Some(uri);
                    }
                    if ui.button(tr("Cancel sign-in")).clicked() {
                        cancel = true;
                    }
                } else {
                    let label = if app.account_busy {
                        tr("Connecting…")
                    } else {
                        tr("Connect Spotify")
                    };
                    start = ui.add(Button::new(label).icon(Icon::User)).clicked();
                }
                if let Some(error) = app.error.as_deref() {
                    ui.space(spacing::SM);
                    ui.label(error);
                }
            });
            if let Some(uri) = open {
                self.send(Message::OpenLink(uri));
            }
            if cancel {
                self.send(Message::SpotifySignInCancelled);
            } else if start {
                self.send(Message::SpotifySignInStart);
            }
            return;
        }
        page(ui, |ui| {
            self.account_card(ui, app);
            ui.space(spacing::XL);
            let count = |count: usize| count.to_string();
            let playlists = app.playlists.len()
                + app
                    .local_playlists
                    .iter()
                    .filter(|playlist| playlist.apple_id.is_none())
                    .count();
            let plays = app.listening.as_ref().map(|listening| listening.plays);
            figures(
                ui,
                &[
                    (count(app.library.tracks.len()), tr("Songs")),
                    (count(playlists), tr("Playlists")),
                    (count(app.favourites.len()), tr("Favourites")),
                    (
                        plays.map_or("–".into(), |n| n.to_string()),
                        tr("Plays Here"),
                    ),
                ],
            );
            ui.space(spacing::XL);
            self.most_played(ui, app);
            group(ui, tr("Library"), |ui| {
                let text = match app.last_account_sync {
                    _ if app.account_sync_running => tr("Updating…").to_string(),
                    Some(at) => ago(at.elapsed()),
                    None => tr("Waiting for the first update.").to_string(),
                };
                if button(ui, tr("Apple Music Library"), &text, tr("Update"))
                    && !app.account_sync_running
                {
                    self.send(Message::SyncAccount);
                    self.send(Message::LoadPlaylists);
                }
            });
            group(ui, "Apple", |ui| {
                let text = tr("Plan, renewal and payments, on Apple’s website.");
                if button(ui, tr("Subscription"), text, tr("Manage")) {
                    self.send(Message::OpenLink(SUBSCRIPTION.into()));
                }
                let text = tr("Personal details, password and devices.");
                if button(ui, tr("Apple Account"), text, tr("Open")) {
                    self.send(Message::OpenLink(APPLE_ACCOUNT.into()));
                }
                let text = tr("The music on this PC stays here.");
                let leave = row(ui, tr("Sign Out on This PC"), text, 130.0, |ui, width| {
                    let button = Button::new(tr("Sign Out"))
                        .tinted(colors::DANGER)
                        .width(width);
                    ui.add(button).clicked()
                });
                if leave {
                    self.confirm = Some(Confirm::SignOut);
                }
            });
        });
    }

    /// Spotify identity and the account actions that belong with it.
    fn spotify_account_card(&mut self, ui: &mut Ui, app: &App) {
        let profile = app.spotify_account.as_ref();
        let image = profile.and_then(|profile| self.artwork(profile.avatar.as_ref()));
        let mut manage = false;
        let mut sign_out = false;
        group(ui, tr("Spotify account"), |ui| {
            let width = ui.available_width();
            let area = ui.allocate(vec2(width, 104.0));
            let (ink, soft) = (ui.surface.text_color(), ui.surface.secondary_color());
            let avatar = rect(area.min.x + 16.0, area.center().y - 34.0, 68.0, 68.0);
            if let Some(image) = image {
                widgets::cover(ui, avatar, Some(image), 34.0, ui.ctx.theme.dark);
            } else {
                ui.painter().fill(avatar, Corner::Capsule, ink.alpha(0.08));
                ui.painter().icon(avatar.center(), 32.0, Icon::User, soft);
            }

            let status = tr("Connected");
            let status_layout =
                ui.layout_text(status, &TextStyle::new(12.5).weight(Weight::Semibold));
            let chip = rect(
                area.max.x - status_layout.size.x - 48.0,
                area.min.y + 16.0,
                status_layout.size.x + 32.0,
                26.0,
            );
            ui.painter()
                .fill(chip, Corner::Capsule, colors::CONTENT_GREEN.alpha(0.16));
            ui.painter().icon(
                vec2(chip.min.x + 12.0, chip.center().y),
                12.0,
                Icon::Check,
                colors::CONTENT_GREEN,
            );
            ui.painter().text(
                vec2(
                    chip.min.x + 21.0,
                    chip.center().y - status_layout.size.y * 0.5,
                ),
                &status_layout,
                ink,
            );

            let left = avatar.max.x + 16.0;
            let room = (chip.min.x - left - 12.0).max(80.0);
            let name = profile
                .map(|profile| profile.display_name.as_str())
                .filter(|name| !name.is_empty())
                .unwrap_or(tr("Your Spotify account"));
            let name = widgets::fitted(name, room, 23.0);
            widgets::text(
                ui,
                vec2(left, area.min.y + 31.0),
                &name,
                23.0,
                Weight::Bold,
                ink,
            );
            let details = profile.map_or_else(
                || {
                    app.spotify_account_error
                        .as_ref()
                        .map(|_| tr("Profile details couldn’t be loaded.").to_string())
                        .unwrap_or_else(|| tr("Loading your Spotify profile…").to_string())
                },
                |profile| {
                    let mut details = Vec::new();
                    if !profile.username.is_empty() {
                        details.push(format!("@{}", profile.username));
                    }
                    if let Some(product) = profile.product.as_deref() {
                        let lower = product.to_ascii_lowercase();
                        let product = match lower.as_str() {
                            "premium" => tr("Premium"),
                            "free" => tr("Free"),
                            _ => product,
                        };
                        details.push(product.to_string());
                    }
                    if let Some(country) = profile.country.as_deref() {
                        if !country.is_empty() {
                            details.push(country.to_uppercase());
                        }
                    }
                    if details.is_empty() {
                        tr("Spotify account connected on this device.").to_string()
                    } else {
                        details.join(" · ")
                    }
                },
            );
            let details = widgets::fitted(&details, room, 13.0);
            widgets::text(
                ui,
                vec2(left, area.min.y + 62.0),
                &details,
                13.0,
                Weight::Regular,
                soft,
            );

            manage = button(
                ui,
                tr("Spotify account"),
                tr("Profile, plan and privacy settings on Spotify."),
                tr("Manage"),
            );
            sign_out = row(
                ui,
                tr("Sign out on this PC"),
                tr("Your local songs and downloads stay here."),
                130.0,
                |ui, width| {
                    ui.add(
                        Button::new(tr("Sign Out"))
                            .tinted(colors::DANGER)
                            .width(width),
                    )
                    .clicked()
                },
            );
        });
        if manage {
            self.send(Message::OpenLink("https://www.spotify.com/account/".into()));
        }
        if sign_out {
            self.confirm = Some(Confirm::SpotifySignOut);
        }
    }

    /// The picture, the name and the state of the subscription.
    fn account_card(&mut self, ui: &mut Ui, app: &App) {
        let width = ui.available_width();
        let area = ui.allocate(vec2(width, PICTURE));
        let place = Rect::from_min_size(area.min, vec2(PICTURE, PICTURE));
        let (ink, soft) = (colors::label(app.dark), colors::secondary(app.dark));
        if let Some(image) = self.artwork(app.avatar()) {
            widgets::cover(ui, place, Some(image), PICTURE * 0.5, app.dark);
        } else {
            ui.painter().fill(place, Corner::Capsule, ink.alpha(0.1));
            ui.painter().icon(place.center(), 52.0, Icon::User, soft);
        }
        let profile = app.profile.clone().unwrap_or_default();
        let left = place.max.x + 24.0;
        let room = (area.max.x - left).max(40.0);
        let name = profile.name.as_deref().unwrap_or(tr("Your Account"));
        let size = if room < 300.0 { 24.0 } else { 32.0 };
        let name = widgets::fitted(name, room, size);
        let middle = area.center().y;
        widgets::text(
            ui,
            vec2(left, middle - 42.0),
            &name,
            size,
            Weight::Bold,
            ink,
        );
        let mut details = Vec::new();
        details.extend(profile.handle.map(|handle| format!("@{handle}")));
        details.extend(profile.storefront.map(|code| country(&code)));
        let details = widgets::fitted(&details.join(" · "), room, 14.0);
        let at = vec2(left, middle);
        widgets::text(ui, at, &details, 14.0, Weight::Regular, soft);
        let Some(active) = profile.subscribed else {
            return;
        };
        let text = if active {
            tr("Active subscription")
        } else {
            tr("No subscription")
        };
        let layout = ui.layout_text(text, &TextStyle::new(12.5).weight(Weight::Semibold));
        let chip = rect(left, middle + 24.0, layout.size.x + 34.0, 24.0);
        ui.painter().fill(chip, Corner::Capsule, ink.alpha(0.1));
        let icon = if active { Icon::Check } else { Icon::Info };
        ui.painter()
            .icon(vec2(chip.min.x + 14.0, chip.center().y), 13.0, icon, ink);
        let at = vec2(chip.min.x + 24.0, chip.center().y - layout.size.y * 0.5);
        ui.painter().text(at, &layout, ink);
    }

    /// The songs played most on this computer.
    fn most_played(&mut self, ui: &mut Ui, app: &App) {
        let Some(listening) = &app.listening else {
            return;
        };
        if listening.most_played.is_empty() {
            return;
        }
        group(ui, tr("Most Played on This PC"), |ui| {
            ui.space(6.0);
            for (track, plays) in &listening.most_played {
                let text = match plays {
                    1 => tr("1 play").to_string(),
                    plays => fill("{0} plays", &[&plays]),
                };
                let response = self.song_line(ui, track, |ui, area| {
                    let soft = ui.surface.secondary_color();
                    let layout = ui.layout_text(&text, &TextStyle::new(13.0));
                    let at = vec2(area.max.x - layout.size.x, area.center().y);
                    let at = at - vec2(0.0, layout.size.y * 0.5);
                    ui.painter().text(at, &layout, soft);
                });
                if response.clicked() {
                    self.send(Message::PlayTrack(Box::new(track.clone())));
                }
                self.track_menu(ui, &response, track, app);
            }
            ui.space(6.0);
        });
    }

    /// A short row for a song: cover, title, artist, and what `end` draws in
    /// the last 90 points.
    pub(super) fn song_line(
        &mut self,
        ui: &mut Ui,
        track: &am_core::Track,
        end: impl FnOnce(&mut Ui, Rect),
    ) -> Response {
        const END: f32 = 90.0;
        let width = ui.available_width();
        let area = ui.allocate(vec2(width, 54.0));
        let id = ui.make_id(("song-line", &track.id.0));
        let response = ui.interact(id, area, Sense::Click);
        if !area.intersects(&ui.clip) {
            return response;
        }
        ui.ctx.focusable(id);
        ui.ctx.access_label(id, &track.title);
        let (ink, soft) = (ui.surface.text_color(), ui.surface.secondary_color());
        if response.hovered {
            ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
            ui.painter().fill(area.shrink(4.0), 12.0, ink.alpha(0.05));
        }
        let middle = area.center().y;
        let cover = rect(area.min.x + 14.0, middle - 20.0, 40.0, 40.0);
        let image = self.artwork(track.artwork.as_ref());
        widgets::cover(ui, cover, image, 6.0, ui.ctx.theme.dark);
        let left = cover.max.x + 14.0;
        let room = (area.max.x - left - END - 24.0).max(40.0);
        let title = widgets::fitted(&track.title, room, 14.5);
        let artist = widgets::fitted(&track.artist, room, 12.5);
        let at = vec2(left, middle - 18.0);
        widgets::text(ui, at, &title, 14.5, Weight::Medium, ink);
        let at = vec2(left, middle + 2.0);
        widgets::text(ui, at, &artist, 12.5, Weight::Regular, soft);
        end(
            ui,
            rect(area.max.x - END - 18.0, area.min.y, END, area.height()),
        );
        ui.focus_ring(id, area, Corner::Radius(12.0));
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_time_since_the_last_update_is_in_words() {
        let ago = |seconds| ago(std::time::Duration::from_secs(seconds));
        assert_eq!(ago(20), "Updated just now");
        assert_eq!(ago(60), "Updated a minute ago");
        assert_eq!(ago(59 * 60), "Updated 59 minutes ago");
        assert_eq!(ago(100 * 60), "Updated an hour ago");
        assert_eq!(ago(3 * 3600), "Updated 3 hours ago");
    }
}
