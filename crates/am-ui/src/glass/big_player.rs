//! The large player that slides in from the right, opened by the arrow over the
//! cover of the mini player.

use crate::lang::tr;
use am_config::PlayerStyle;
use am_core::QualityTier;
use rust_glass::prelude::*;

use super::immersive::Immersive;
use super::marquee;
use super::motion::MotionPlayer;
use super::GlassApp;
use crate::chrome::TITLE_BAR;
use crate::theme;
use crate::widgets;
use crate::{App, Message, MotionSlot, Screen};

/// How long the quality badge glows after the quality changes, in seconds.
const GLOW: f64 = 1.8;
const CONTROLS: f32 = 32.0;

#[derive(Default)]
pub(super) struct BigPlayer {
    pub(super) open: bool,
    /// The immersive player hides everything else: the page is not drawn.
    pub(super) covers: bool,
    /// Some of the immersive player is on screen.
    pub(super) risen: bool,
    /// The window fills the monitor, as it does for the immersive player.
    pub(super) fullscreen: bool,
    pub(super) motion: Motion,
    pub(super) immersive: Immersive,
    badge: Badge,
    /// The page behind the panel in the last frame.
    page: Option<Screen>,
}

/// The animated cover of one song.
#[derive(Default)]
pub(super) struct Motion {
    pub(super) song: String,
    /// Whether the music video was asked for, rather than the cover.
    clip: bool,
    /// Filled once the download ends; empty when Apple has no video.
    slot: MotionSlot,
    video: Option<Vec<u8>>,
    player: Option<MotionPlayer>,
    pub(super) image: Option<ImageId>,
    /// Width and height of the picture.
    pub(super) size: Vec2,
    /// Height of the black band above and below a film, as a share of the
    /// picture: the smallest one seen, since a dark scene looks like a band.
    pub(super) bands: Option<f32>,
}

impl Motion {
    /// The frame shown is gone; the film goes on with the next one.
    pub(super) fn forget_image(&mut self) {
        self.image = None;
    }
}

impl Drop for Motion {
    fn drop(&mut self) {
        self.slot.cancel();
    }
}

#[derive(Default)]
struct Badge {
    tier: Option<QualityTier>,
    changed_at: f64,
}

impl Badge {
    /// A quality not yet measured keeps the badge as it is, so skipping between
    /// two songs of the same quality does not animate it again.
    fn follow(&mut self, measured: Option<QualityTier>, now: f64) {
        match measured {
            Some(tier @ (QualityTier::Lossless | QualityTier::HiResLossless)) => {
                if self.tier != Some(tier) {
                    self.tier = Some(tier);
                    self.changed_at = now;
                }
            }
            Some(QualityTier::Standard) => self.tier = None,
            Some(QualityTier::Unknown) | None => {}
        }
    }

    fn label(&self) -> Option<&'static str> {
        match self.tier? {
            QualityTier::HiResLossless => Some("HI-RES"),
            _ => Some("LOSSLESS"),
        }
    }
}

impl GlassApp {
    /// The arrow that shows over the cover of the mini player.
    pub(super) fn cover_arrow(&mut self, ui: &mut Ui, app: &App, area: Rect) {
        if app.now.is_none() {
            return;
        }
        let id = ui.make_id("player-expand");
        let response = ui.interact(id, area, Sense::Click);
        ui.ctx.focusable(response.id);
        ui.ctx.access_label(
            response.id,
            if self.big_player.open {
                tr("Close the Large Player")
            } else {
                tr("Open the Large Player")
            },
        );
        let shown = ui
            .ctx
            .animate_bool(id.with("arrow"), response.hovered, Tuning::PRESS);
        if shown > 0.01 {
            let alpha = shown.clamp(0.0, 1.0);
            ui.painter()
                .fill(area, Corner::Capsule, Color::BLACK.fade(0.45 * alpha));
            let at = area.center() - vec2(10.0 * (1.0 - shown), 0.0);
            ui.painter()
                .icon(at, 22.0, Icon::ChevronRight, Color::WHITE.fade(alpha));
        }
        ui.focus_ring(response.id, area, Corner::Capsule);
        if response.clicked {
            self.big_player.open = !self.big_player.open;
        }
        if let Some(track) = app.now.clone() {
            if response.secondary_clicked || ui.ctx.popup_open(response.id.with("ctx")) {
                self.track_menu(ui, &response, &track, app);
            }
        }
    }

    pub(super) fn draw_big_player(&mut self, ctx: &mut Context, app: &App) {
        if app.now.is_none() {
            self.big_player.open = false;
        }
        if self.big_player.open && ctx.input.take_key(rust_glass::input::Key::Escape) {
            self.big_player.open = false;
        }
        let screen = ctx.screen;
        let width = (screen.width() * 0.36)
            .clamp(360.0, 460.0)
            .min(screen.width());
        let immersive = app.services.config.lock().ui.player_style == PlayerStyle::Immersive;
        // A name opened its page: get out of the way if the player would hide it.
        if self.big_player.page.as_ref() != Some(&app.screen) {
            let hidden = immersive || screen.width() - width < 360.0;
            if self.big_player.page.is_some() && hidden {
                self.big_player.open = false;
            }
            self.big_player.page = Some(app.screen.clone());
        }
        let open = self.big_player.open;
        let shown = ctx.animate_bool(Id::new("big-player"), open && !immersive, Tuning::SMOOTH);
        let risen = ctx
            .animate_bool(
                Id::new("immersive-player-open"),
                open && immersive,
                Tuning::new(0.5, 1.0),
            )
            .clamp(0.0, 1.0);
        self.big_player.covers = open && immersive && risen > 0.998;
        self.big_player.risen = risen > 0.005;
        if !open && shown < 0.005 && risen < 0.005 {
            self.stop_motion(ctx);
            return;
        }
        self.follow_motion(ctx, app, immersive);
        if risen > 0.005 {
            self.draw_immersive(ctx, app, risen);
        }
        if shown < 0.005 {
            return;
        }
        let measured = app.path.source.as_ref();
        self.big_player.badge.follow(
            measured.map(|s| QualityTier::from_source(Some(s))),
            ctx.time,
        );

        let area = rect(
            screen.max.x - width * shown,
            screen.min.y,
            width,
            screen.height(),
        );
        // White on the blurred cover in both themes, like the lyrics.
        let dark = ctx.theme.dark;
        ctx.theme.dark = true;
        Panel::new("glass-big-player", area)
            .order(Order::Window)
            .corner(Corner::Radius(0.0))
            .material(theme::raised(true))
            .padding(0.0)
            .show(ctx, |ui| self.big_player_content(ui, app, area));
        ctx.theme.dark = dark;
    }

    fn big_player_content(&mut self, ui: &mut Ui, app: &App, area: Rect) {
        let Some(track) = app.now.as_ref() else {
            return;
        };
        // Nothing below the panel is to be clicked through it.
        ui.interact(ui.make_id("big-player-ground"), area, Sense::Click);
        let backdrop = track
            .artwork
            .as_ref()
            .and_then(|art| self.cover(art))
            .and_then(|cover| cover.backdrop);
        if let Some(backdrop) = backdrop {
            let aspect = area.width() / area.height().max(1.0);
            let uv = rect((1.0 - aspect.min(1.0)) * 0.5, 0.0, aspect.min(1.0), 1.0);
            ui.painter()
                .image(area, Corner::Radius(0.0), backdrop, uv, Color::WHITE);
        }
        ui.painter()
            .fill(area, Corner::Radius(0.0), Color::BLACK.fade(0.45));

        let close = rect(
            area.min.x + 16.0,
            area.min.y + TITLE_BAR,
            CONTROLS,
            CONTROLS,
        );
        let response = ui.interact(ui.make_id("big-player-close"), close, Sense::Click);
        ui.ctx.focusable(response.id);
        ui.ctx
            .access_label(response.id, tr("Close the Large Player"));
        if response.hovered {
            ui.painter()
                .fill(close, Corner::Capsule, Color::WHITE.fade(0.14));
        }
        ui.painter()
            .icon(close.center(), 17.0, Icon::ChevronRight, Color::WHITE);
        ui.focus_ring(response.id, close, Corner::Capsule);
        if response.clicked {
            self.big_player.open = false;
        }

        let switch = rect(
            area.max.x - 16.0 - CONTROLS,
            close.min.y,
            CONTROLS,
            CONTROLS,
        );
        let name = tr("Switch to the Immersive Player");
        let response = ui.interact(ui.make_id("big-player-style"), switch, Sense::Click);
        ui.ctx.focusable(response.id);
        ui.ctx.access_label(response.id, name);
        if response.hovered {
            tooltip(ui.ctx, response.id, switch, name);
            ui.painter()
                .fill(switch, Corner::Capsule, Color::WHITE.fade(0.14));
        }
        ui.painter()
            .icon(switch.center(), 17.0, Icon::Window, Color::WHITE);
        ui.focus_ring(response.id, switch, Corner::Capsule);
        if response.clicked {
            self.send(Message::SetPlayerStyle(PlayerStyle::Immersive));
        }

        let effects = rect(
            switch.min.x - 4.0 - CONTROLS,
            close.min.y,
            CONTROLS,
            CONTROLS,
        );
        ui.in_rect("big-player-effects", effects, |ui| {
            self.effects_button(ui, app, "big");
        });

        // The cover takes what the titles and the controls below leave.
        let inner = area.width() - 56.0;
        let side = inner
            .min(area.height() - TITLE_BAR - CONTROLS - 270.0)
            .max(120.0);
        let art = rect(area.center().x - side * 0.5, close.max.y + 14.0, side, side);
        ui.painter()
            .shadow(art, Corner::Radius(14.0), 24.0, Color::BLACK.fade(0.45));
        let image = self
            .big_player
            .motion
            .image
            .or_else(|| self.artwork(track.artwork.as_ref()));
        widgets::cover(ui, art, image, 14.0, true);

        let top = art.max.y + 20.0;
        let title = rect(area.min.x + 28.0, top, inner, 28.0);
        marquee::line(
            ui,
            "big-player-title",
            title,
            &[marquee::Segment::plain(track.title.as_str())],
            &TextStyle::new(22.0).weight(Weight::Bold),
            Color::WHITE,
            true,
        );
        let credits = rect(title.min.x, title.max.y + 4.0, inner, 20.0);
        self.credits_line(ui, app, "big-player-credits", credits, 15.0, true);
        let top = credits.max.y + 4.0;

        self.quality_badge(ui, vec2(area.center().x, top + 20.0));

        let timeline = rect(area.min.x + 28.0, top + 46.0, inner, 14.0);
        self.timeline(ui, app, timeline);

        let row_width = 5.0 * CONTROLS + 4.0 * 14.0;
        let row = rect(
            area.center().x - row_width * 0.5,
            timeline.max.y + 14.0,
            row_width,
            CONTROLS,
        );
        let control_height = ui.ctx.theme.control_height;
        ui.ctx.theme.control_height = CONTROLS;
        ui.row_in_rect("big-player-transport", row, |ui| {
            ui.spacing = 14.0;
            self.shuffle_button(ui, app);
            self.transport_buttons(ui, app, true);
            self.repeat_button(ui, app);
        });
        ui.ctx.theme.control_height = control_height;
    }

    /// Fills the monitor while the immersive player is open, unless it was put
    /// back in its window by hand.
    pub(super) fn follow_fullscreen(&mut self, ctx: &mut Context, allowed: bool) {
        let player = &mut self.big_player;
        let immersive = allowed && player.open && player.risen;
        if !immersive {
            player.immersive.windowed = false;
        }
        let wanted = immersive && !player.immersive.windowed;
        if player.fullscreen != wanted {
            player.fullscreen = wanted;
            if let Some(window) = self.window {
                window.set_fullscreen(wanted);
            }
            ctx.fullscreen_window(wanted);
        }
        // Seen from further away than a window: a large monitor shows about
        // as many points as a large window.
        let mut zoom = self.chosen_zoom;
        if wanted {
            zoom *= (self.window_points.y / 960.0).clamp(1.0, 1.8);
        }
        if (ctx.zoom - zoom).abs() > 0.01 {
            ctx.zoom = zoom;
            ctx.request_repaint();
        }
    }

    /// LOSSLESS or HI-RES, popping in with a white glow when it has just changed.
    fn quality_badge(&mut self, ui: &mut Ui, centre: Vec2) {
        let Some(label) = self.big_player.badge.label() else {
            return;
        };
        let age = ((ui.ctx.time - self.big_player.badge.changed_at) / GLOW).clamp(0.0, 1.0) as f32;
        if age < 1.0 {
            ui.ctx.request_repaint();
        }
        // A quick rise, then a slow fade to nothing.
        let glow = (age / 0.15).min(1.0) * (1.0 - age).powi(2);
        let pop = 1.0 + 0.22 * glow;
        let layout = ui.layout_text(label, &TextStyle::new(13.0).weight(Weight::Bold));
        let size = (layout.size + vec2(22.0, 8.0)) * pop;
        let chip = Rect::from_center_size(centre, size);
        if glow > 0.005 {
            ui.painter()
                .shadow(chip, Corner::Capsule, 20.0, Color::WHITE.fade(glow));
        }
        ui.painter()
            .fill(chip, Corner::Capsule, Color::hex(0x16161A).fade(0.85));
        ui.painter().stroke(
            chip,
            Corner::Capsule,
            1.0,
            Color::WHITE.fade(0.25 + 0.6 * glow),
        );
        let position = centre - layout.size * 0.5;
        ui.painter()
            .text_scaled(position, &layout, Color::WHITE, pop, centre);
    }

    /// Downloads and plays the animated cover of the current song, or its music
    /// video with `clip`.
    fn follow_motion(&mut self, ctx: &mut Context, app: &App, clip: bool) {
        let song = app
            .now
            .as_ref()
            .map(|track| track.id.0.as_str())
            .filter(|id| !am_catalog::is_local(id))
            .unwrap_or_default();
        if self.big_player.motion.song != song || self.big_player.motion.clip != clip {
            self.stop_motion(ctx);
            let motion = &mut self.big_player.motion;
            motion.song = song.to_string();
            motion.clip = clip;
            motion.bands = None;
            motion.video = None;
            motion.slot = MotionSlot::default();
            if !song.is_empty() {
                let slot = motion.slot.clone();
                self.send(if clip {
                    Message::LoadClip(song.to_string(), slot)
                } else {
                    Message::LoadMotion(song.to_string(), slot)
                });
            }
        }
        let motion = &mut self.big_player.motion;
        if motion.video.is_none() {
            motion.video = motion.slot.lock().take();
            if motion.video.is_none() && !motion.song.is_empty() {
                ctx.request_repaint_after(std::time::Duration::from_millis(200));
            }
        }
        if motion.player.is_none() {
            if let Some(video) = motion.video.as_ref().filter(|video| !video.is_empty()) {
                motion.player = Some(MotionPlayer::start(video.clone(), ctx.waker()));
            }
        }
        if let Some(frame) = motion.player.as_ref().and_then(MotionPlayer::take_frame) {
            if let Some(old) = motion.image.take() {
                ctx.remove_image(old);
            }
            if clip {
                if let Some(band) = black_band(frame.width, frame.height, &frame.rgba) {
                    motion.bands = Some(motion.bands.map_or(band, |old| old.min(band)));
                }
            }
            motion.size = vec2(frame.width as f32, frame.height as f32);
            motion.image = Some(ctx.add_image(frame.width, frame.height, frame.rgba));
        }
    }

    /// Frees the decoder while the window is hidden. The film stays, so it is
    /// playing again as soon as the window is back.
    pub(super) fn suspend_motion(&mut self) {
        self.big_player.motion.player = None;
    }

    pub(super) fn stop_motion(&mut self, ctx: &mut Context) {
        let motion = &mut self.big_player.motion;
        motion.slot.cancel();
        motion.player = None;
        motion.video = None;
        // A later opening must request a fresh slot; reusing a cancelled one
        // would leave the panel permanently without an animation.
        motion.song.clear();
        if let Some(image) = motion.image.take() {
            ctx.remove_image(image);
        }
    }
}

/// The share of the picture that is black both above and below it, or `None`
/// for a frame too dark to tell.
pub(super) fn black_band(width: u32, height: u32, rgba: &[u8]) -> Option<f32> {
    const DARK: u8 = 26;
    let row = width as usize * 4;
    let rows = height as usize;
    let black = |y: usize| {
        rgba[y * row..(y + 1) * row]
            .as_chunks::<32>()
            .0
            .iter()
            .all(|pixel| pixel[..3].iter().all(|channel| *channel < DARK))
    };
    let limit = rows / 4;
    let above = (0..limit).find(|y| !black(*y))?;
    let below = (0..limit).find(|y| !black(rows - 1 - y))?;
    let band = above.min(below);
    // One more line hides the soft edge that compression leaves.
    let band = if band == 0 { 0 } else { band + 2 };
    Some(band as f32 / rows as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_black_bands_of_a_film() {
        let (width, height) = (16_u32, 100_u32);
        let picture = |band: usize| -> Vec<u8> {
            (0..100)
                .flat_map(|y| {
                    let light = if y < band || y >= 100 - band { 0 } else { 200 };
                    [light; 16 * 4]
                })
                .collect()
        };
        assert_eq!(black_band(width, height, &picture(10)), Some(0.12));
        assert_eq!(black_band(width, height, &picture(0)), Some(0.0));
        assert_eq!(black_band(width, height, &picture(50)), None);
    }

    #[test]
    fn the_badge_animates_only_when_the_quality_changes() {
        let mut badge = Badge::default();
        badge.follow(Some(QualityTier::Lossless), 1.0);
        assert_eq!((badge.label(), badge.changed_at), (Some("LOSSLESS"), 1.0));
        // Skipping: the next song is measured a moment later.
        badge.follow(None, 2.0);
        badge.follow(Some(QualityTier::Lossless), 3.0);
        assert_eq!((badge.label(), badge.changed_at), (Some("LOSSLESS"), 1.0));
        badge.follow(Some(QualityTier::HiResLossless), 4.0);
        assert_eq!((badge.label(), badge.changed_at), (Some("HI-RES"), 4.0));
        badge.follow(Some(QualityTier::Standard), 5.0);
        assert_eq!(badge.label(), None);
    }
}
