//! The light behind the whole window: the blurred cover of the open playlist or
//! album, or elsewhere of the song, stretched under the glass and fading from
//! one to the next.

use rust_glass::prelude::*;

use super::GlassApp;
use crate::{song_tone, App, Screen};

#[derive(Default)]
pub(super) struct Glow {
    /// The last cover color seen, kept while the next cover loads and while the
    /// interface fades back to its defaults.
    color: Option<Color>,
    current: Option<am_core::Artwork>,
    previous: Option<am_core::Artwork>,
    /// Counts the covers, so every change starts its own fade.
    change: u32,
    /// How far the current cover has replaced the previous one.
    fade: f32,
}

impl GlassApp {
    /// The cover the window takes its colors from: that of the open playlist
    /// or album, elsewhere that of the song. Also whether the page does not
    /// know its own yet: the colors then stay as they are, rather than passing
    /// through those of the song.
    fn leading_artwork<'a>(&self, app: &'a App) -> (Option<&'a am_core::Artwork>, bool) {
        // The immersive player hides the page: there the song leads again.
        let on_page = !self.big_player.risen
            && matches!(
                app.screen,
                Screen::Playlist(_) | Screen::Album(_) | Screen::Artist(_)
            );
        let own = if on_page { app.page_artwork() } else { None };
        let waiting =
            on_page && own.is_none() && (app.detail_loading || app.artists.loading.is_some());
        let song = app.now.as_ref().and_then(|track| track.artwork.as_ref());
        (own.or(if waiting { None } else { song }), waiting)
    }

    /// The blurred covers behind the window, with the share of each while one
    /// fades into the next.
    pub(super) fn leading_backdrops(&self) -> impl Iterator<Item = (ImageId, f32)> + '_ {
        let fade = self.glow.fade;
        [
            (&self.glow.previous, 1.0 - fade),
            (&self.glow.current, fade),
        ]
        .into_iter()
        .filter_map(|(artwork, share)| Some((self.cover(artwork.as_ref()?)?.backdrop?, share)))
    }

    /// Sets the colors of this frame and paints the light. Call it before
    /// anything else is drawn.
    pub(super) fn draw_glow(&mut self, ctx: &mut Context, app: &App) {
        let (artwork, waiting) = self.leading_artwork(app);
        // Asks for the cover if it is not loaded and keeps it from eviction.
        self.artwork(artwork);
        let loaded = artwork.and_then(|artwork| {
            let cover = self.cover(artwork)?;
            Some((artwork.clone(), cover.color?))
        });
        if let Some((artwork, color)) = loaded {
            self.glow.color = Some(color);
            if self.glow.current.as_ref() != Some(&artwork) {
                self.glow.previous = self.glow.current.replace(artwork);
                self.glow.change += 1;
            }
        }

        let tuning = Tuning::new(0.9, 1.0);
        let lit = (artwork.is_some() || waiting) && self.glow.color.is_some();
        let strength = ctx.animate_bool(Id::new("song-strength"), lit, tuning);
        let target = self.glow.color.unwrap_or(Color::WHITE);
        let mut channel = |name: &str, value: f32| ctx.animate(Id::new(name), value, tuning);
        let color = Color::rgb(
            channel("song-red", target.r),
            channel("song-green", target.g),
            channel("song-blue", target.b),
        );
        song_tone::set(color, strength, app.dark);

        let fade = ctx.animate(Id::new(("song-glow", self.glow.change)), 1.0, tuning);
        self.glow.fade = fade;

        // The lyrics page and the immersive player cover the window with their
        // own backdrop.
        let covered = matches!(app.screen, Screen::Lyrics) || self.big_player.covers;
        if strength <= 0.01 || covered {
            return;
        }
        let opacity = strength * if app.dark { 0.5 } else { 0.26 };
        let area = ctx.screen;
        let layers = [
            (&self.glow.previous, 1.0 - fade),
            (&self.glow.current, fade),
        ];
        for (artwork, share) in layers {
            let Some(cover) = artwork.as_ref().and_then(|artwork| self.cover(artwork)) else {
                continue;
            };
            let Some(backdrop) = cover.backdrop else {
                continue;
            };
            // A pale cover is dimmed, so the text above it stays readable.
            let luma = cover.color.map_or(0.5, |color| color.luma());
            let dim = if app.dark {
                (0.45 / luma.max(0.45)).min(1.0)
            } else {
                1.0
            };
            ctx.background().image(
                area,
                Corner::Radius(0.0),
                backdrop,
                rect(0.0, 0.0, 1.0, 1.0),
                Color::white((opacity * share * dim).clamp(0.0, 1.0)),
            );
        }
    }
}
