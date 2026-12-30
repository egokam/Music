//! The window as a screen for music videos.
//!
//! They are protected, and only Apple's player may show them: it runs in a web
//! view that covers the window under its title bar, with the controls of
//! `video.js` over the picture.

use std::sync::Arc;
use std::time::{Duration, Instant};

use am_applemusic::link::Video;
use parking_lot::Mutex;
use rust_glass::prelude::*;

use super::GlassApp;
use crate::chrome::{self, TITLE_BAR};
use crate::lang::tr;
use crate::theme::colors;
use crate::video::VideoMsg;
use crate::widgets;
use crate::{App, Message};

/// Kept for the next video, which then starts at once, but not for ever: it
/// takes the memory of a browser.
const KEPT: Duration = Duration::from_secs(180);
/// How long a menu with a video in it has been open when the page is made ready:
/// making it stops the window for a moment, which its opening would show.
const SETTLED: Duration = Duration::from_millis(450);
/// Left free at the sides, where the window is resized from.
const EDGE: f32 = 5.0;

/// What the page needs to know, taken from the app before drawing.
pub(super) struct Request {
    video: Video,
    title: String,
    artist: String,
    volume: f32,
    toggles: u32,
    token: Option<String>,
    /// What the player of Apple's site introduces itself with.
    developer: String,
    /// Only to be made ready.
    ahead: bool,
    hopes: u32,
    storefront: String,
    data: std::path::PathBuf,
}

impl Request {
    pub(super) fn of(app: &App) -> Option<Self> {
        let open = app.video.open.clone();
        let ahead = open.is_none();
        let video = open.or_else(|| app.video.expected.clone())?;
        let credentials = app.services.apple.read().as_ref().map(|c| c.credentials());
        Some(Self {
            video,
            title: app.video.title.clone(),
            artist: app.video.artist.clone(),
            volume: app.volume.clamp(0.0, 1.0),
            toggles: app.video.toggles,
            developer: credentials
                .as_ref()
                .map(|known| known.developer_token.clone())
                .unwrap_or_default(),
            token: credentials.and_then(|known| known.user_token.clone()),
            ahead,
            hopes: app.video.hopes,
            storefront: app.services.storefront.lock().0.clone(),
            data: app.services.paths.cache_dir.join("video"),
        })
    }
}

type Events = Arc<Mutex<Vec<serde_json::Value>>>;

struct Expected {
    video: Video,
    hopes: u32,
    since: Instant,
    ready: bool,
}

#[derive(Default)]
pub(super) struct VideoView {
    page: Option<page::Page>,
    events: Events,
    /// The one the page was asked for.
    shown: Option<Video>,
    toggles: u32,
    closed_at: Option<Instant>,
    /// The one made ready, and since when it could be asked for.
    expected: Option<Expected>,
    /// The page has started and can be told what to open.
    here: bool,
    /// What it has to open was not told to it yet.
    waiting: bool,
    pub(super) full: bool,
    /// Only the first seconds: the account has no subscription.
    preview: bool,
}

impl VideoView {
    pub(super) fn on_screen(&self) -> bool {
        self.shown.is_some()
    }
}

impl GlassApp {
    /// Draws the video that is open, if any, instead of everything else.
    pub(super) fn draw_video(&mut self, ctx: &mut Context, request: Option<Request>) -> bool {
        let Some(request) = request.filter(|request| {
            if request.ahead {
                self.put_video_away(ctx);
                self.expect_video(ctx, request);
            }
            !request.ahead
        }) else {
            self.put_video_away(ctx);
            return false;
        };
        // The immersive player gives its screen back first.
        self.follow_fullscreen(ctx, false);
        self.video_events(ctx);
        self.video.closed_at = None;

        let screen = rect(0.0, 0.0, ctx.screen.width(), ctx.screen.height());
        let layer = ctx.layer(Id::new("video"), Order::Content);
        {
            let mut ui = Ui::new(ctx, layer, Id::new("video"), screen);
            ui.painter().fill(screen, 0.0, Color::BLACK);
            if !self.video.full {
                self.video_title(&mut ui, &request);
            }
        }

        let top = if self.video.full { 0.0 } else { TITLE_BAR };
        let edge = if self.video.full || self.window_maximized {
            0.0
        } else {
            EDGE
        };
        let place = rect(
            edge,
            top,
            (screen.width() - edge * 2.0).max(1.0),
            (screen.height() - top - edge).max(1.0),
        );
        self.show_page(ctx, &request, place);
        true
    }

    fn video_title(&mut self, ui: &mut Ui, request: &Request) {
        let width = ui.ctx.screen.width();
        let middle = TITLE_BAR * 0.5;
        let disc = Rect::from_center_size(vec2(108.0, middle), vec2(28.0, 28.0));
        let id = ui.make_id("video-back");
        let back = ui.interact(id, disc, Sense::Click);
        ui.ctx.focusable(id);
        ui.ctx.access_label(id, tr("Close the video"));
        if back.hovered {
            ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
        }
        let shade = Color::white(if back.hovered { 0.24 } else { 0.12 });
        ui.painter().fill(disc, Corner::Capsule, shade);
        ui.painter()
            .icon(disc.center(), 14.0, Icon::ChevronLeft, Color::WHITE);
        ui.focus_ring(id, disc, Corner::Capsule);
        if back.clicked {
            self.send(Message::Video(VideoMsg::Close));
        }
        let mut name = request.title.clone();
        if !request.artist.is_empty() {
            name = format!("{name} — {}", request.artist);
        }
        if self.video.preview {
            name = format!("{name} · {}", tr("Preview"));
        }
        let name = widgets::fitted(&name, (width - 290.0).max(40.0), 13.0);
        let layout = ui.layout_text(&name, &TextStyle::new(13.0).weight(Weight::Semibold));
        let at = vec2((width - layout.size.x) * 0.5, middle - layout.size.y * 0.5);
        ui.painter().text(at, &layout, colors::LABEL_ON_COLOR);
    }

    /// Loads the player, out of sight, and has it find a video that may be asked
    /// for in a moment.
    fn expect_video(&mut self, ctx: &mut Context, request: &Request) {
        let now = Instant::now();
        let expected = &mut self.video.expected;
        let expected = match expected {
            Some(old) if old.video == request.video && old.hopes == request.hopes => old,
            _ => expected.insert(Expected {
                video: request.video.clone(),
                hopes: request.hopes,
                since: now,
                ready: false,
            }),
        };
        if expected.ready {
            return;
        }
        if now.duration_since(expected.since) < SETTLED {
            ctx.request_repaint_after(SETTLED);
            return;
        }
        expected.ready = true;
        match &mut self.video.page {
            Some(page) => page.expect(request),
            None => {
                let bounds = [0, 0, 960, 540];
                if let Err(error) = self.make_page(bounds, request) {
                    tracing::warn!(%error, "no web view for the videos");
                    return;
                }
            }
        }
        self.video.closed_at = Some(now);
        ctx.request_repaint_after(KEPT + Duration::from_secs(1));
    }

    fn make_page(&mut self, bounds: [i32; 4], request: &Request) -> Result<(), String> {
        let Some(window) = self.window else {
            return Err("no window".into());
        };
        self.video.here = false;
        self.video.events.lock().clear();
        let events = self.video.events.clone();
        let waker = self.waker.clone();
        let tell = move |event| {
            events.lock().push(event);
            if let Some(waker) = waker.lock().as_ref() {
                waker.wake();
            }
        };
        let page = page::Page::new(window, bounds, request, tell);
        self.video.page = Some(page.map_err(|error| error.to_string())?);
        Ok(())
    }

    fn show_page(&mut self, ctx: &Context, request: &Request, place: Rect) {
        if self.window.is_none() {
            return;
        }
        let scale = ctx.pixels_per_point;
        let bounds = [
            (place.min.x * scale).round() as i32,
            (place.min.y * scale).round() as i32,
            (place.width() * scale).round() as i32,
            (place.height() * scale).round() as i32,
        ];
        let first = self.video.page.is_none();
        if first {
            if let Err(error) = self.make_page(bounds, request) {
                tracing::warn!(%error, "no web view for the videos");
                self.send(Message::Video(VideoMsg::Unavailable));
                return;
            }
        }
        let video = &mut self.video;
        let Some(page) = &mut video.page else {
            return;
        };
        page.place(bounds);
        if video.shown.as_ref() != Some(&request.video) {
            video.shown = Some(request.video.clone());
            video.toggles = request.toggles;
            video.preview = false;
            video.waiting = !first;
        }
        if video.waiting && video.here {
            video.waiting = false;
            page.open(request);
        }
        if video.toggles != request.toggles {
            video.toggles = request.toggles;
            page.run("window.__watch && window.__watch.flip()");
        }
    }

    fn video_events(&mut self, ctx: &mut Context) {
        let events = std::mem::take(&mut *self.video.events.lock());
        for event in events {
            let text = |key: &str| event[key].as_str().unwrap_or_default().to_string();
            match event["kind"].as_str() {
                Some("here") => self.video.here = true,
                Some("named") => self.send(Message::Video(VideoMsg::Named {
                    title: text("title"),
                    artist: text("artist"),
                })),
                Some("playing") => {
                    self.video.preview = event["whole"] == false;
                    tracing::info!(preview = self.video.preview, "video playing");
                }
                Some("full") => self.fill_screen(ctx, !self.video.full),
                Some("escape") if self.video.full => self.fill_screen(ctx, false),
                Some("escape") => self.send(Message::Video(VideoMsg::Close)),
                Some("picture") => tracing::info!(
                    size = text("size"),
                    shown = event["shown"].as_u64(),
                    dropped = event["dropped"].as_u64(),
                    "video picture"
                ),
                Some("seen") => tracing::info!(after = event["after"].as_u64(), "video seen"),
                Some("asleep") => tracing::info!(why = text("why"), "video protection not started"),
                Some("spare") => tracing::info!("video started again without PlayReady"),
                Some("failed") => tracing::warn!(why = text("why"), "video not played"),
                _ => {}
            }
        }
    }

    fn fill_screen(&mut self, ctx: &mut Context, on: bool) {
        if self.video.full == on {
            return;
        }
        self.video.full = on;
        if let Some(window) = self.window {
            window.set_fullscreen(on);
        }
        ctx.fullscreen_window(on);
        ctx.request_repaint();
    }

    fn put_video_away(&mut self, ctx: &mut Context) {
        self.fill_screen(ctx, false);
        let video = &mut self.video;
        let Some(page) = &mut video.page else {
            video.shown = None;
            return;
        };
        if video.shown.take().is_some() {
            page.hide();
            let events = std::mem::take(&mut *video.events.lock());
            video.here |= events.iter().any(|event| event["kind"] == "here");
            video.closed_at = Some(Instant::now());
            ctx.request_repaint_after(KEPT + Duration::from_secs(1));
        }
        if video.closed_at.is_some_and(|at| at.elapsed() >= KEPT) {
            video.page = None;
            video.closed_at = None;
        }
    }

    /// Another account must not find what this one left.
    pub(super) fn forget_videos(&mut self) {
        if let Some(page) = self.video.page.take() {
            page.forget();
        }
        self.video.expected = None;
        self.video.shown = None;
    }
}

pub(super) fn title_insets() {
    chrome::set_title_bar_insets(128.0, 0.0);
}

fn asked(request: &Request) -> String {
    serde_json::json!({
        "id": request.video.id,
        "post": request.video.post,
        "volume": request.volume,
        "ahead": request.ahead,
    })
    .to_string()
}

fn script(request: &Request) -> String {
    let words = serde_json::json!({
        "play": tr("Play"),
        "pause": tr("Pause"),
        "seek": tr("Position in the video"),
        "mute": tr("Sound"),
        "volume": tr("Volume"),
        "full": tr("Full Screen"),
        "quality": tr("Video quality"),
        "high": tr("High · up to 1080p"),
        "low": tr("Compatible · up to 480p"),
        "failed": tr("This video can’t be played right now."),
    });
    let keys = serde_json::json!({
        "token": request.developer,
        "storefront": request.storefront,
        "page": format!("https://music.apple.com/{}/", request.storefront),
    });
    include_str!("video.js")
        .replacen("__KEYS__", &keys.to_string(), 1)
        .replacen("__WORDS__", &words.to_string(), 1)
        .replacen("__FIRST__", &asked(request), 1)
}

#[cfg(windows)]
mod page {
    use rust_glass::winit::raw_window_handle::{HandleError, HasWindowHandle, WindowHandle};
    use wry::dpi::{PhysicalPosition, PhysicalSize};
    use wry::{NewWindowResponse, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows};

    use super::{asked, script, Request};

    pub struct Page {
        // Dropped before the context it was made with.
        view: WebView,
        _context: WebContext,
        bounds: [i32; 4],
        visible: bool,
    }

    struct Parent(crate::chrome::WindowHandle);

    impl HasWindowHandle for Parent {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            self.0.borrowed()
        }
    }

    fn area([x, y, width, height]: [i32; 4]) -> wry::Rect {
        wry::Rect {
            position: PhysicalPosition::new(x, y).into(),
            size: PhysicalSize::new(width, height).into(),
        }
    }

    fn allowed(url: &str) -> bool {
        url == "about:blank" || url.starts_with("https://music.apple.com/")
    }

    impl Page {
        pub fn new(
            window: crate::chrome::WindowHandle,
            bounds: [i32; 4],
            request: &Request,
            tell: impl Fn(serde_json::Value) + 'static,
        ) -> wry::Result<Self> {
            let mut context = WebContext::new(Some(request.data.clone()));
            let view = WebViewBuilder::new_with_web_context(&mut context)
                .with_bounds(area(bounds))
                .with_background_color((0, 0, 0, 255))
                .with_autoplay(true)
                .with_visible(!request.ahead)
                .with_focused(!request.ahead)
                .with_devtools(false)
                .with_browser_accelerator_keys(false)
                .with_default_context_menus(false)
                .with_initialization_script(script(request))
                .with_navigation_handler(|url| allowed(&url))
                .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
                .with_ipc_handler(move |message| {
                    if let Ok(event) = serde_json::from_str(message.body()) {
                        tell(event);
                    }
                })
                .build_as_child(&Parent(window))?;
            let page = Self {
                view,
                _context: context,
                bounds,
                visible: !request.ahead,
            };
            page.sign_in(request);
            // The script brings the player to it: see there.
            page.view.load_url("https://music.apple.com/robots.txt")?;
            if page.visible {
                page.focus();
            }
            Ok(page)
        }

        /// The page of Apple knows its listener from this cookie, which goes to
        /// Apple alone and is not written to the disk.
        fn sign_in(&self, request: &Request) {
            let Some(token) = &request.token else {
                return;
            };
            let cookie = wry::cookie::Cookie::build(("media-user-token", token.clone()))
                .domain(".music.apple.com")
                .path("/")
                .secure(true)
                .build();
            if self.view.set_cookie(&cookie).is_err() {
                tracing::warn!("the video page does not know the account");
            }
        }

        pub fn open(&mut self, request: &Request) {
            self.run(&format!(
                "window.__watch && window.__watch.open({})",
                asked(request)
            ));
            self.focus();
        }

        pub fn expect(&self, request: &Request) {
            self.run(&format!(
                "window.__watch && window.__watch.expect({})",
                asked(request)
            ));
        }

        pub fn run(&self, script: &str) {
            if let Err(error) = self.view.evaluate_script(script) {
                tracing::warn!(%error, "the video page does not answer");
            }
        }

        fn focus(&self) {
            let _ = self.view.focus();
        }

        pub fn place(&mut self, bounds: [i32; 4]) {
            if self.bounds != bounds {
                self.bounds = bounds;
                let _ = self.view.set_bounds(area(bounds));
            }
            if !self.visible {
                self.visible = true;
                let _ = self.view.set_visible(true);
                self.focus();
            }
        }

        pub fn hide(&mut self) {
            self.run("window.__watch && window.__watch.close()");
            self.visible = false;
            let _ = self.view.set_visible(false);
            let _ = self.view.focus_parent();
        }

        pub fn forget(self) {
            let _ = self.view.clear_all_browsing_data();
        }
    }
}

#[cfg(not(windows))]
mod page {
    pub struct Page;

    impl Page {
        pub fn new(
            _: crate::chrome::WindowHandle,
            _: [i32; 4],
            request: &super::Request,
            _: impl Fn(serde_json::Value) + 'static,
        ) -> Result<Self, String> {
            let _ = (super::script(request), &request.token, &request.data);
            let _ = (&request.storefront, &request.developer);
            Err("not supported on this system".into())
        }

        pub fn open(&mut self, _: &super::Request) {}
        pub fn expect(&self, _: &super::Request) {}
        pub fn run(&self, _: &str) {}
        pub fn place(&mut self, _: [i32; 4]) {}
        pub fn hide(&mut self) {}
        pub fn forget(self) {}
    }
}
