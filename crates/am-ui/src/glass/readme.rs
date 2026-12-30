//! Records the pictures of the README: the real interface, with the pages of
//! the account in `AM_SESSION` (the path of its `session.json`), or with
//! invented songs and covers without one. Needs a GPU and ffmpeg.
//!
//! `cargo test -p am-ui --lib record_readme -- --ignored`, with the names of the
//! clips in `AM_CLIPS` to make only those, and `AM_LIGHT=1` to make them in the
//! light appearance.

use std::io::Write;
use std::process::{Child, Command, Stdio};

use am_applemusic::browse::{BrowseBlock, Feature};
use am_applemusic::home::{HomeItem, HomeSection, ItemKind};
use am_core::{Artwork, Id as SongId, Track};
use rust_glass::headless::Headless;
use rust_glass::input::{Event, Key};
use tokio::sync::mpsc::UnboundedReceiver;

use super::preview_tests::{preview_app, services};
use super::*;
use crate::song_sound::SoundMsg;

mod live;
use live::{live, Reel};

const FRAME: f64 = 1.0 / 60.0;
/// One frame of the clip every so many of the interface.
const EACH: u32 = 3;
/// The clips shown as wide as the page.
const WIDE: [&str; 5] = [
    "02-home",
    "14-lyrics",
    "19-colors",
    "24-lossless",
    "25-in-sync",
];
const SIZE: (u32, u32) = (1200, 750);
const COVERS: usize = 12;
const QUALITY: &str = "74";

/// Whether the clips are made in the light appearance.
fn light() -> bool {
    std::env::var_os("AM_LIGHT").is_some()
}

/// The albums of these songs, in the order of the songs.
fn albums(tracks: &[Track]) -> Vec<am_core::Album> {
    let mut albums: Vec<am_core::Album> = Vec::new();
    for track in tracks {
        if albums.iter().any(|album| album.title == track.album) {
            continue;
        }
        albums.push(am_core::Album {
            id: SongId::new(format!("album-{}", albums.len())),
            title: track.album.clone(),
            artist: track.artist.clone(),
            artwork: track.artwork.clone(),
            track_count: None,
            release_date: None,
            best_quality: None,
            about: Default::default(),
        });
    }
    albums
}

const SONGS: [(&str, &str, &str); 12] = [
    ("Paper Lanterns", "Nora Vale", "Harbour Lights"),
    ("Velvet Static", "Studio Aurora", "Chromatic Studies"),
    ("Slow Tide", "Marlow & Finch", "Low Water"),
    ("Night Drive", "Neon Atlas", "Kilometre Zero"),
    ("Glasshouse", "Ivy Calder", "Greenroom"),
    ("Ember", "The Quiet Hours", "Kindling"),
    ("Orbit", "Studio Aurora", "Far Side"),
    ("Lavender Hour", "Nora Vale", "Harbour Lights"),
    ("Undertow", "Marlow & Finch", "Low Water"),
    ("Say Less", "Kito Reyes", "Say Less"),
    ("Northern Line", "Neon Atlas", "Kilometre Zero"),
    ("Almost June", "Ivy Calder", "Greenroom"),
];

fn art(index: usize) -> Artwork {
    match real(index) {
        Some(song) => song.artwork.clone().expect("a cover"),
        None => demo_art(index),
    }
}

/// A song of the account being filmed, if there is one.
fn real(index: usize) -> Option<&'static Track> {
    let songs = live::songs();
    (!songs.is_empty()).then(|| &songs[index % songs.len()])
}

fn demo_art(index: usize) -> Artwork {
    Artwork {
        url_template: format!("demo://{}/{{w}}/{{h}}", index % COVERS),
        width: Some(320),
        height: Some(320),
    }
}

fn song(index: usize) -> Track {
    real(index).cloned().unwrap_or_else(|| demo_song(index))
}

fn demo_song(index: usize) -> Track {
    let (title, artist, album) = SONGS[index % SONGS.len()];
    Track {
        id: SongId::new(format!("demo-{index}")),
        title: title.into(),
        artist: artist.into(),
        album: album.into(),
        artwork: Some(demo_art(index)),
        info: am_core::TrackInfo {
            genre: Some("Electronic".into()),
            explicit: index % 5 == 2,
            ..super::preview_tests::track(index).info
        },
        duration_ms: Some(165_000 + (index as u64 * 37 % 90) * 1000),
        track_number: Some(index as u32 + 1),
        ..super::preview_tests::track(index)
    }
}

/// An invented cover; `time` moves it, from 0 to 1 and back to the beginning.
fn picture(index: usize, side: u32, time: f32) -> Vec<u8> {
    const PALETTES: [[[f32; 3]; 3]; COVERS] = [
        [[250., 120., 80.], [120., 30., 90.], [255., 214., 140.]],
        [[110., 60., 230.], [20., 16., 60.], [240., 90., 200.]],
        [[30., 130., 160.], [8., 32., 64.], [170., 230., 220.]],
        [[255., 60., 110.], [30., 10., 60.], [80., 200., 255.]],
        [[70., 160., 90.], [14., 50., 40.], [230., 240., 160.]],
        [[230., 90., 30.], [50., 14., 20.], [255., 190., 60.]],
        [[60., 90., 200.], [10., 12., 34.], [220., 220., 250.]],
        [[180., 140., 230.], [70., 50., 120.], [250., 220., 240.]],
        [[20., 90., 110.], [6., 18., 30.], [90., 200., 190.]],
        [[240., 200., 60.], [200., 90., 40.], [40., 30., 40.]],
        [[40., 40., 60.], [12., 12., 20.], [255., 80., 60.]],
        [[250., 180., 190.], [220., 110., 130.], [255., 246., 230.]],
    ];
    let [light, deep, mark] = PALETTES[index % COVERS];
    let turn = time * std::f32::consts::TAU;
    let mut pixels = Vec::with_capacity((side * side * 4) as usize);
    for y in 0..side {
        for x in 0..side {
            let (u, v) = (x as f32 / side as f32, y as f32 / side as f32);
            let wave = ((u * 3.0 + v * 2.0) * 2.0 + turn).sin() * 0.12;
            let k = (v * 0.8 + u * 0.2 + wave).clamp(0.0, 1.0);
            let (dx, dy) = (u - 0.5 - turn.sin() * 0.05, v - 0.46 - turn.cos() * 0.04);
            let far = dx.hypot(dy);
            let edge = |distance: f32| (distance * side as f32 * 0.5 + 0.5).clamp(0.0, 1.0);
            let shape = match index % 6 {
                0 => edge(0.24 - far),
                1 => {
                    edge(0.035 - ((far * 7.0 - time).rem_euclid(1.0) - 0.5).abs() * 0.14)
                        * edge(0.42 - far)
                }
                2 => edge(0.02 - (v - 0.6 - ((u * 9.0 + turn).sin()) * 0.05).abs()).max(edge(
                    0.02 - (v - 0.72 - ((u * 9.0 + turn + 1.4).sin()) * 0.05).abs(),
                )),
                3 => edge(0.3 - dx.abs() - dy.abs()) - edge(0.2 - dx.abs() - dy.abs()),
                4 => edge(0.2 - dx.abs().max(dy.abs())).max(edge(0.05 - (far - 0.36).abs())),
                _ => edge((v - 0.25) * 0.5 - dx.abs()) * edge(0.8 - v),
            };
            for channel in 0..3 {
                let ground = light[channel] + (deep[channel] - light[channel]) * k;
                let value = ground + (mark[channel] - ground) * shape * 0.92;
                pixels.push(value.clamp(0.0, 255.0) as u8);
            }
            pixels.push(255);
        }
    }
    pixels
}

/// The arrow of the pointer, over the picture.
fn pointer(pixels: &mut [u8], size: (u32, u32), at: Vec2, sharp: f32, pressed: bool) {
    const SHAPE: [(f32, f32); 7] = [
        (0.0, 0.0),
        (0.0, 17.0),
        (4.0, 13.4),
        (6.8, 19.6),
        (9.4, 18.4),
        (6.7, 12.4),
        (12.0, 12.2),
    ];
    let scale = if pressed { 1.15 } else { 1.35 } * sharp;
    let inside = |x: f32, y: f32| {
        let mut odd = false;
        for (index, a) in SHAPE.iter().enumerate() {
            let b = SHAPE[(index + 1) % SHAPE.len()];
            if (a.1 > y) != (b.1 > y) && x < (b.0 - a.0) * (y - a.1) / (b.1 - a.1) + a.0 {
                odd = !odd;
            }
        }
        odd
    };
    // Around the arrow too: that is its white border.
    let near = |x: f32, y: f32| {
        (0..8).any(|step| {
            let turn = step as f32 * std::f32::consts::FRAC_PI_4;
            inside(x + turn.cos() * 1.1, y + turn.sin() * 1.1)
        })
    };
    for row in -3..36i32 {
        for column in -3..27i32 {
            let (x, y) = ((at.x * sharp) as i32 + column, (at.y * sharp) as i32 + row);
            if x < 0 || y < 0 || x >= size.0 as i32 || y >= size.1 as i32 {
                continue;
            }
            let (mut ink, mut edge) = (0.0, 0.0);
            for part in 0..9 {
                let px = (column as f32 + (part % 3) as f32 / 3.0) / scale;
                let py = (row as f32 + (part / 3) as f32 / 3.0) / scale;
                if inside(px, py) {
                    ink += 1.0 / 9.0;
                } else if near(px, py) {
                    edge += 1.0 / 9.0;
                }
            }
            let start = ((y as u32 * size.0 + x as u32) * 4) as usize;
            for value in &mut pixels[start..start + 3] {
                let under = f32::from(*value) * (1.0 - ink - edge);
                *value = (under + ink * 18.0 + edge * 255.0) as u8;
            }
        }
    }
}

struct Film {
    app: GlassApp,
    messages: UnboundedReceiver<Message>,
    headless: Headless,
    size: (u32, u32),
    /// Pixels of the clip for each point of the interface.
    sharp: f32,
    at: Vec2,
    shown: bool,
    pressed: bool,
    frame: u32,
    out: Option<Child>,
    name: String,
    /// The covers that move, by the address of their film.
    moving: Vec<(String, usize)>,
    /// The same of a real account, and the picture each one shows.
    reels: Vec<(String, Reel, Option<ImageId>)>,
    /// The film of the large player.
    large: Option<Reel>,
}

impl Film {
    async fn new(name: &str) -> Self {
        Self::sized(name, SIZE).await
    }

    async fn sized(name: &str, size: (u32, u32)) -> Self {
        crate::lang::tests::only_here("en-GB");
        let services = services().await;
        services.config.lock().ui.language = Some("en-GB".into());
        let client = am_applemusic::AppleClient::new(Default::default()).expect("client");
        *services.apple.write() = Some(Arc::new(client));
        let mut app = preview_app(services);
        let (input, messages) = tokio::sync::mpsc::unbounded_channel();
        app.input = input;
        {
            let mut state = app.app.lock();
            state.dark = !light();
            state.library.tracks = (0..24).map(song).collect();
            state.library.albums = (0..12)
                .map(|index| am_core::Album {
                    id: SongId::new(format!("album-{index}")),
                    title: SONGS[index].2.into(),
                    artist: SONGS[index].1.into(),
                    artwork: Some(art(index)),
                    track_count: Some(10),
                    release_date: None,
                    best_quality: None,
                    about: Default::default(),
                })
                .collect();
            state.queue = (0..12).map(song).collect();
            state.queue_index = 0;
            state.volume = 0.6;
        }
        let sharp = if WIDE.contains(&name) { 1.2 } else { 1.0 };
        let pixels = |points: u32| (points as f32 * sharp).round() as u32;
        let mut film = Self {
            app,
            messages,
            headless: Headless::new(pixels(size.0), pixels(size.1), sharp)
                .expect("GPU headless renderer"),
            size,
            sharp,
            at: vec2(size.0 as f32 * 0.5, size.1 as f32 * 0.6),
            shown: true,
            pressed: false,
            frame: 0,
            out: None,
            name: name.into(),
            moving: Vec::new(),
            reels: Vec::new(),
            large: None,
        };
        rust_glass::App::setup(&mut film.app, &mut film.headless.ctx);
        film.app.covers = Default::default();
        for index in 0..COVERS {
            let pixels = picture(index, 320, 0.0);
            let whole = image::RgbaImage::from_raw(320, 320, pixels.clone()).expect("cover");
            let soft = lyrics::backdrop(&image::DynamicImage::ImageRgba8(whole));
            let color = crate::song_tone::dominant(&soft);
            let (wide, tall) = soft.dimensions();
            let ctx = &mut film.headless.ctx;
            let cover = ctx.add_image(320, 320, pixels);
            let soft = ctx.add_image(wide, tall, soft.into_raw());
            let url = artwork_cache_key(&demo_art(index).sized(ARTWORK_THUMBNAIL_SIZE));
            film.app.covers.insert(url.clone(), cover, Some(soft));
            film.app.covers.set_color(&url, color);
        }
        if let Some(live) = live() {
            let (playlists, pins, tracks) = (live.playlists(), live.pins(), live.library());
            film.state(|state| {
                state.playlists = playlists;
                state.pinned_playlists = pins;
                state.library.albums = albums(&tracks);
                state.library.tracks = tracks;
                state.queue = (0..live::songs().len()).map(song).collect();
            });
        }
        // A dark cover would dull the light appearance: the last one is bright.
        let last = live::songs().len().saturating_sub(1);
        film.play(if light() { last } else { 0 });
        film.state(|state| state.transport = am_audio::Transport::Playing);
        film
    }

    fn pixels(&self) -> (u32, u32) {
        let pixels = |points: u32| (points as f32 * self.sharp).round() as u32;
        (pixels(self.size.0), pixels(self.size.1))
    }

    fn state<T>(&mut self, change: impl FnOnce(&mut App) -> T) -> T {
        change(&mut self.app.app.lock())
    }

    /// What the engine and Apple would answer to a song that begins.
    fn play(&mut self, index: usize) {
        let invented = am_core::SourceQuality::new(
            am_core::Codec::Alac,
            am_core::SampleKind::S24,
            [44_100, 96_000, 192_000][index % 3],
            am_core::ChannelLayout::Stereo,
        );
        let quality = match live() {
            Some(live) => live.quality(&song(index).id.0),
            None => Some(invented),
        };
        self.state(|state| {
            state.now = Some(song(index));
            state.queue_index = index % state.queue.len().max(1);
            state.duration_ms = song(index).duration_ms;
            state.position_ms = 12_000;
            state.path.source = quality;
        });
    }

    fn go(&mut self, screen: Screen) {
        self.state(|state| {
            let before = std::mem::replace(&mut state.screen, screen);
            state.history.push(before);
        });
    }

    fn covers(&mut self, covers: Vec<Artwork>, size: u32) {
        let real = |cover: &Artwork| cover.url_template.starts_with("https://");
        let covers: Vec<_> = covers.into_iter().filter(real).collect();
        if let (Some(live), false) = (live(), covers.is_empty()) {
            let ready = live.covers(covers, size);
            self.app.pending_artwork.lock().extend(ready);
        }
    }

    fn answer(&mut self, message: Message) {
        match message {
            Message::PrefetchArtworks(covers) => self.covers(covers, ARTWORK_THUMBNAIL_SIZE),
            Message::LoadArtwork(cover) => self.covers(vec![cover], ARTWORK_DETAIL_SIZE),
            Message::LoadCardMotion(key, width, _slot) => {
                let known = self.reels.iter().any(|reel| reel.0 == key);
                if let (Some(live), false) = (live(), known) {
                    if let Some(reel) = live.motion(&key, width) {
                        self.reels.push((key, reel, None));
                    }
                }
            }
            Message::LoadMotion(song, _slot) | Message::LoadClip(song, _slot) => {
                self.large = live().and_then(|live| live.motion(&format!("songs/{song}"), 480));
            }
            Message::LoadTallCover(key) => {
                if let Some(live) = live() {
                    let asked = key.clone();
                    let tall = live.ask(async move { live.client.tall_cover(&asked).await });
                    self.state(|state| state.tall_covers.insert(key, tall.ok()));
                }
            }
            // On the screen only: nothing is changed on the account.
            Message::PlaylistEdit(crate::playlist_edit::PlaylistEdit::TogglePin {
                playlist,
                pin,
            }) => self.state(|state| {
                state.pinned_playlists.retain(|kept| kept.0 != playlist);
                if pin {
                    state.pinned_playlists.insert(0, (playlist, None));
                }
            }),
            Message::TrackMenu(crate::track_menu::TrackMenuMessage::Pin { id, pin }) => {
                self.state(|state| {
                    if pin {
                        state.pinned_songs.insert(id);
                    }
                });
            }
            Message::ToggleFavourite(track) => self.state(|state| {
                state.favourite_ids.insert(track.id.0.clone());
                state.favourites.insert(0, *track);
            }),
            Message::Navigate(screen) => self.go(screen),
            Message::Back => self.state(|state| {
                state.screen = state.history.pop().unwrap_or(Screen::Home);
            }),
            Message::TogglePlay => self.state(|state| {
                use am_audio::Transport::{Paused, Playing};
                let playing = state.transport == Playing;
                state.transport = if playing { Paused } else { Playing };
            }),
            Message::Next | Message::Previous => {
                let now = self.state(|state| state.queue_index);
                let back = matches!(message, Message::Previous);
                self.play(if back { now.saturating_sub(1) } else { now + 1 });
            }
            Message::PlayQueued(index) => self.play(index),
            Message::PlaylistEdit(crate::playlist_edit::PlaylistEdit::Reorder {
                from, to, ..
            }) => self.state(|state| {
                let moved = state.detail_tracks.remove(from);
                state.detail_tracks.insert(to, moved);
            }),
            Message::SearchChanged(text) => self.state(|state| state.search = text),
            Message::ScrubberMoved(to) => self.state(|state| state.position_ms = to as u64),
            Message::Sound(_)
            | Message::NewPlaylist(_)
            | Message::SetAppearance(_)
            | Message::ToggleShuffle
            | Message::CycleRepeat
            | Message::ToggleAutoplay
            | Message::SetVolume(_)
            | Message::SetTransition(_)
            | Message::SetMixLength(_)
            | Message::SetFade(_)
            | Message::SetFormat(_)
            | Message::SetPlayerStyle(_)
            | Message::MoveQueued { .. }
            | Message::Editor(_)
            | Message::LoginEmailChanged(_)
            | Message::LoginPasswordChanged(_) => {
                self.state(|state| drop(state.dispatch(message)));
            }
            // The language of the welcome too: this thread has its own.
            Message::SetLanguage(tag) => crate::lang::tests::only_here(&tag),
            _ => {}
        }
    }

    fn step(&mut self, events: &[Event]) {
        let third = self.frame.is_multiple_of(3);
        self.state(|state| {
            if state.transport == am_audio::Transport::Playing && third {
                state.position_ms += 50;
            }
        });
        if self.frame.is_multiple_of(4) {
            let time = (self.frame as f32 / 200.0).fract();
            for (key, index) in self.moving.clone() {
                let pixels = picture(index, 320, time);
                let image = self.headless.ctx.add_image(320, 320, pixels);
                self.app.card_motion.show_frame(&key, image);
            }
        }
        if self.frame.is_multiple_of(2) {
            for (key, reel, shown) in &mut self.reels {
                let Some(pixels) = reel.next() else { continue };
                let ctx = &mut self.headless.ctx;
                let image = ctx.add_image(reel.size.0, reel.size.1, pixels);
                self.app.card_motion.show_frame(key, image);
                if let Some(old) = shown.replace(image) {
                    ctx.remove_image(old);
                }
            }
            if let Some((pixels, size)) = self
                .large
                .as_mut()
                .and_then(|reel| Some((reel.next()?, reel.size)))
            {
                let ctx = &mut self.headless.ctx;
                let motion = &mut self.app.big_player.motion;
                motion.size = vec2(size.0 as f32, size.1 as f32);
                let image = ctx.add_image(size.0, size.1, pixels);
                if let Some(old) = motion.image.replace(image) {
                    ctx.remove_image(old);
                }
            }
        }
        self.headless.step(&mut self.app, FRAME, events);
        while let Ok(message) = self.messages.try_recv() {
            self.answer(message);
        }
        self.frame += 1;
        if self.out.is_some() && self.frame.is_multiple_of(EACH) {
            let mut pixels = self.headless.pixels();
            let size = self.pixels();
            if self.shown {
                pointer(&mut pixels, size, self.at, self.sharp, self.pressed);
            }
            let out = self.out.as_mut().and_then(|child| child.stdin.as_mut());
            out.expect("ffmpeg").write_all(&pixels).expect("a frame");
        }
    }

    /// Everything until here only prepared the scene.
    fn roll(&mut self) {
        self.step(&[Event::PointerMoved(self.at)]);
        self.wait(1.6);
        let (wide, tall) = self.pixels();
        let size = format!("{wide}x{tall}");
        let rate = (60 / EACH).to_string();
        let child = Command::new("ffmpeg")
            .args(["-y", "-loglevel", "error", "-f", "rawvideo"])
            .args(["-pix_fmt", "rgba", "-s", &size, "-r", &rate, "-i", "-"])
            .args(["-c:v", "libx264rgb", "-preset", "ultrafast", "-qp", "0"])
            .arg(self.whole())
            .stdin(Stdio::piped())
            .spawn()
            .expect("ffmpeg");
        self.out = Some(child);
    }

    /// The film before it is made small enough for a page.
    fn whole(&self) -> std::path::PathBuf {
        let target = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
        target.join(format!("readme-{}.mkv", self.name))
    }

    fn cut(mut self) {
        let mut child = self.out.take().expect("a clip");
        drop(child.stdin.take());
        assert!(child.wait().expect("ffmpeg").success());
        self.state(|state| state.services.engine.shutdown());
        let media = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/media");
        std::fs::create_dir_all(&media).expect("directory");
        let done = Command::new("ffmpeg")
            .args(["-y", "-loglevel", "error", "-i"])
            .arg(self.whole())
            .args(["-vf", "mpdecimate=hi=1:lo=1:frac=0,format=yuv420p"])
            .args(["-c:v", "libwebp", "-quality", QUALITY, "-loop", "0"])
            .args(["-compression_level", "5", "-fps_mode", "vfr"])
            .arg(media.join(format!(
                "{}{}.webp",
                self.name,
                if light() { "-light" } else { "" }
            )))
            .status();
        assert!(done.expect("ffmpeg").success());
        println!("{} recorded", self.name);
    }

    fn wait(&mut self, seconds: f64) {
        for _ in 0..(seconds / FRAME) as usize {
            self.step(&[]);
        }
    }

    fn find(&mut self, label: &str) -> Rect {
        self.headless.ctx.set_accessibility(true);
        self.step(&[]);
        let nodes = self.headless.ctx.access_nodes();
        let node = nodes.iter().rev().find(|node| node.label == label);
        let rect = node.map(|node| node.rect);
        rect.unwrap_or_else(|| {
            let known: Vec<_> = nodes.iter().map(|node| node.label.clone()).collect();
            panic!("{}: no widget called {label} in {known:?}", self.name)
        })
    }

    /// The rows of the sidebar and the buttons of the player draw themselves:
    /// they are found by where they are.
    fn row(&mut self, name: &str) {
        let y = match name {
            "Radio" => 156.0,
            "Recently Added" => 250.0,
            "Favourites" => 280.0,
            "History" => 310.0,
            "Artists" => 370.0,
            "Songs" => 400.0,
            "Local Songs" => 430.0,
            _ => panic!("no row {name}"),
        };
        self.click_at(vec2(84.0, y));
    }

    fn button(&mut self, from_left: f32, from_right: f32) {
        let bar = self.size.1 as f32 - 52.0;
        let x = if from_left > 0.0 {
            from_left
        } else {
            self.size.0 as f32 - from_right
        };
        self.click_at(vec2(x, bar));
    }

    fn glide(&mut self, to: Vec2, seconds: f64) {
        let from = self.at;
        let steps = (seconds / FRAME) as usize;
        for step in 1..=steps {
            let k = step as f32 / steps as f32;
            let k = k * k * (3.0 - 2.0 * k);
            self.at = from + (to - from) * k;
            self.step(&[Event::PointerMoved(self.at)]);
        }
    }

    fn press(&mut self) {
        self.pressed = true;
        self.step(&[Event::PointerDown]);
        self.wait(0.08);
        self.pressed = false;
        self.step(&[Event::PointerUp]);
    }

    fn click_at(&mut self, to: Vec2) {
        self.glide(to, 0.55);
        self.wait(0.1);
        self.press();
    }

    fn click(&mut self, label: &str) {
        let to = self.find(label).center();
        self.click_at(to);
    }

    fn drag(&mut self, to: Vec2, seconds: f64) {
        self.pressed = true;
        self.step(&[Event::PointerDown]);
        self.glide(to, seconds);
        self.pressed = false;
        self.step(&[Event::PointerUp]);
    }

    fn scroll(&mut self, distance: f32, seconds: f64) {
        let steps = (seconds / FRAME) as usize;
        for step in 0..steps {
            let k = (step as f32 + 0.5) / steps as f32;
            let speed = (k * std::f32::consts::PI).sin() * std::f32::consts::FRAC_PI_2;
            let by = distance / steps as f32 * speed;
            self.step(&[Event::Scroll(vec2(0.0, -by))]);
        }
    }

    fn write(&mut self, text: &str) {
        for letter in text.chars() {
            self.step(&[Event::Text(letter.to_string())]);
            self.wait(0.07);
        }
    }

    fn screen(&self, screen: Screen) {
        self.app.app.lock().screen = screen;
    }
}

fn card(index: usize, kind: ItemKind, title: &str, subtitle: &str) -> HomeItem {
    HomeItem {
        kind,
        id: format!("card-{index}"),
        title: title.into(),
        subtitle: subtitle.into(),
        artwork: Some(art(index)),
        motion: Some(format!("film-{index}")),
    }
}

fn shelf(title: &str, hero: bool, from: usize, names: &[(&str, &str)]) -> HomeSection {
    let cards = names.iter().enumerate();
    HomeSection {
        title: title.into(),
        hero,
        items: cards
            .map(|(index, (name, text))| card(from + index, ItemKind::Playlist, name, text))
            .collect(),
        ..Default::default()
    }
}

fn home() -> Vec<HomeSection> {
    if let Some(live) = live() {
        return live.home();
    }
    let albums: Vec<_> = SONGS.iter().map(|song| (song.2, song.1)).collect();
    vec![
        shelf(
            "Top Picks for You",
            true,
            0,
            &[
                ("Nora Vale & Similar Artists", "Station"),
                ("Your Heavy Rotation", "Updated today"),
                ("Low Light", "For the end of the day"),
                ("Kilometre Zero", "Neon Atlas"),
                ("New Music", "Updated on Friday"),
            ],
        ),
        shelf("Recently Played", false, 4, &albums[4..10]),
        shelf("Made for You", false, 2, &albums[..6]),
    ]
}

async fn welcome() {
    let mut film = Film::new("01-welcome").await;
    film.state(|state| {
        *state.services.apple.write() = None;
        state.now = None;
        state.dark = false;
    });
    film.app.welcome = welcome::Welcome::default();
    // From the first stroke of the pen.
    film.out = None;
    film.roll();
    film.wait(2.0);
    film.glide(vec2(600.0, 700.0), 0.5);
    film.drag(vec2(600.0, 260.0), 0.8);
    film.wait(1.6);
    film.click("English");
    film.wait(1.6);
    for x in [600.0, 362.0] {
        film.click_at(vec2(x, 402.0));
        film.wait(0.7);
    }
    film.step(&[Event::Key(Key::Enter)]);
    film.wait(1.2);
    let field = film.find("Email").center();
    film.click_at(field);
    film.write("you@example.com");
    film.step(&[Event::Key(Key::Enter)]);
    film.wait(0.5);
    film.write("not-a-real-one");
    film.wait(1.4);
    film.cut();
}

async fn home_page() {
    let mut film = Film::new("02-home").await;
    film.state(|state| state.home.sections = home());
    film.moving = (0..12)
        .map(|index| (format!("film-{index}"), index))
        .collect();
    film.roll();
    film.wait(1.6);
    film.scroll(620.0, 1.8);
    film.wait(1.4);
    film.scroll(-620.0, 1.4);
    film.wait(0.6);
    film.cut();
}

async fn browse() {
    let mut film = Film::new("03-browse-radio").await;
    let feature = |index: usize, label: &str, title: &str| Feature {
        label: label.into(),
        item: card(index, ItemKind::Album, title, SONGS[index].1),
    };
    let channel = |index: usize, title: &str, text: &str| Feature {
        label: "Live".into(),
        item: card(index, ItemKind::Radio { live: true }, title, text),
    };
    let albums: Vec<_> = SONGS.iter().map(|song| (song.2, song.1)).collect();
    let tracks = HomeSection {
        title: "Top Songs".into(),
        tracks: (0..12).map(song).collect(),
        ..Default::default()
    };
    film.state(|state| {
        state.home.browse = vec![
            BrowseBlock::Features(vec![
                feature(3, "New Album", "Kilometre Zero"),
                feature(4, "Exclusive", "Greenroom"),
                feature(5, "Updated Playlist", "Kindling"),
            ]),
            BrowseBlock::Shelf(tracks),
            BrowseBlock::Videos(HomeSection {
                title: "New Music Videos".into(),
                items: (5..11)
                    .map(|index| card(index, ItemKind::Link, SONGS[index].0, SONGS[index].1))
                    .collect(),
                ..Default::default()
            }),
            BrowseBlock::Shelf(shelf("New Releases", false, 1, &albums[1..8])),
        ];
        state.home.radio = vec![
            BrowseBlock::Features(vec![
                channel(6, "Channel One", "The new music that matters"),
                channel(7, "Hits Channel", "Songs you know and love"),
            ]),
            BrowseBlock::Shelf(shelf("Stations by Genre", false, 2, &albums[2..9])),
        ];
        state.screen = Screen::Browse;
        if let Some(live) = live() {
            state.home.browse = live.browse();
            state.home.radio = live.radio();
        }
    });
    film.roll();
    film.wait(1.0);
    film.scroll(760.0, 2.2);
    film.wait(1.0);
    film.row("Radio");
    film.wait(1.8);
    film.cut();
}

async fn search() {
    use am_applemusic::search::{Item, Kind, Section, SectionKind, Suggestions};
    let item = |kind: Kind, index: usize| {
        let song = song(index);
        let title = match kind {
            Kind::Artist => song.artist.clone(),
            Kind::Album | Kind::Playlist => song.album.clone(),
            _ => song.title.clone(),
        };
        Item {
            kind,
            id: song.id.0.clone(),
            title,
            subtitle: song.artist.clone(),
            artwork: song.artwork.clone(),
            url: None,
            explicit: false,
            track: (kind == Kind::Song).then_some(song),
        }
    };
    // What is typed, and the name it leads to.
    let term = if live().is_some() { "gucci" } else { "nora" };
    let mut film = Film::new("04-search").await;
    film.state(|state| {
        state.screen = Screen::Search;
        let names = [
            "Pop",
            "Electronic",
            "Chill",
            "Focus",
            "Jazz",
            "Rock",
            "Party",
            "Soul",
        ];
        state.search_state.categories = names
            .iter()
            .enumerate()
            .map(|(index, name)| Item {
                title: (*name).into(),
                ..item(Kind::Category, index)
            })
            .collect();
        state.search_state.recents = vec!["neon atlas".into(), "slow tide".into()];
        if let Some(live) = live() {
            state.search_state.categories = live.categories();
            state.search_state.recents = vec!["21 savage".into(), "darci".into()];
        }
    });
    film.roll();
    film.wait(0.8);
    let field = vec2(620.0, 145.0);
    film.click_at(field);
    film.wait(0.3);
    film.state(|state| {
        state.search_state.suggestions = Some((
            "nora".into(),
            Suggestions {
                terms: ["nora vale", "nora vale harbour lights"]
                    .map(|term| (term.to_string(), term.to_string()))
                    .to_vec(),
                items: [0, 7].map(|index| item(Kind::Song, index)).to_vec(),
            },
        ));
        if let Some(live) = live() {
            state.search_state.suggestions = Some((term.into(), live.suggestions(term)));
        }
    });
    film.write(term);
    film.wait(1.2);
    let all = |kind: Kind, from: usize, count: usize| -> Vec<Item> {
        (from..from + count)
            .map(|index| item(kind, index))
            .collect()
    };
    film.state(|state| {
        state.search_state.submitted = term.into();
        let mut top = vec![item(Kind::Artist, 0)];
        top.extend(all(Kind::Song, 0, 6));
        let section = |kind, items| Section { kind, items };
        state.results = Some(am_catalog::SearchResults {
            sections: vec![
                section(SectionKind::Top, top),
                section(SectionKind::Songs, all(Kind::Song, 0, 12)),
                section(SectionKind::Artists, all(Kind::Artist, 0, 6)),
                section(SectionKind::Albums, all(Kind::Album, 0, 8)),
            ],
            ..Default::default()
        });
        if let (Some(live), Some(results)) = (live(), &mut state.results) {
            results.sections = live.search(term);
        }
    });
    film.wait(1.2);
    film.at = vec2(700.0, 520.0);
    film.scroll(640.0, 2.0);
    film.wait(1.2);
    film.cut();
}

fn album_page(state: &mut App) {
    if let Some(live) = live() {
        let (album, tracks) = live.album("1859497204");
        state.screen = Screen::Album(album.id.0.clone());
        state.detail_title = album.title.clone();
        state.detail_artwork = album.artwork.clone();
        state.detail_tracks = tracks;
        state.detail_album = Some(album);
        return;
    }
    state.screen = Screen::Album("album-4".into());
    state.detail_title = "Greenroom".into();
    state.detail_tracks = (0..12)
        .map(|index| Track {
            artist: "Ivy Calder".into(),
            album: "Greenroom".into(),
            artwork: Some(art(4)),
            ..song(index)
        })
        .collect();
    state.detail_artwork = Some(art(4));
    state.detail_album = Some(am_core::Album {
        id: SongId::new("album-4"),
        title: "Greenroom".into(),
        artist: "Ivy Calder".into(),
        artwork: Some(art(4)),
        track_count: Some(12),
        release_date: Some("2026-05-08".into()),
        best_quality: None,
        about: am_core::AlbumAbout {
            genre: Some("Alternative".into()),
            formats: vec![
                am_core::AudioBadge::DolbyAtmos,
                am_core::AudioBadge::Lossless,
            ],
            description: Some("Twelve songs written in the hour before the doors open.".into()),
            copyright: Some("An invented record".into()),
            url: None,
        },
    });
}

async fn album() {
    let mut film = Film::new("05-album").await;
    film.state(album_page);
    film.roll();
    film.wait(1.4);
    film.scroll(420.0, 1.4);
    film.wait(0.5);
    film.scroll(-420.0, 1.0);
    film.click_at(vec2(847.0, 518.0));
    film.wait(1.8);
    film.cut();
}

async fn playlist() {
    let mut film = Film::new("06-playlist").await;
    film.state(|state| {
        state.screen = Screen::Playlist("db:1".into());
        state.detail_title = "Summer Road".into();
        state.detail_tracks = (0..12).map(song).collect();
        state.detail_artwork = Some(art(9));
        state.detail_playlist = Some(am_core::Playlist {
            id: SongId::new("db:1"),
            name: "Summer Road".into(),
            description: Some("From the first coffee to the last petrol station".into()),
            artwork: Some(art(9)),
            track_count: Some(12),
            curator: None,
            modified: None,
            copyright: None,
            editable: true,
        });
        if let Some(cover) = live().map(|_| song(3).artwork) {
            state.detail_artwork = cover.clone();
            if let Some(playlist) = &mut state.detail_playlist {
                playlist.artwork = cover;
            }
        }
    });
    film.roll();
    film.wait(0.8);
    film.scroll(330.0, 1.0);
    film.wait(0.4);
    let rows = &film.app.drag_rows;
    let row = rows.iter().map(|row| row.1).find(|row| row.min.y > 250.0);
    let row = row.expect("rows to drag");
    // Aside from the title, which is a link.
    let from = vec2(row.min.x + row.width() * 0.62, row.center().y);
    film.glide(from, 0.6);
    film.drag(from + vec2(0.0, 130.0), 1.6);
    film.wait(1.2);
    film.cut();
}

async fn new_playlist() {
    let mut film = Film::new("07-new-playlist").await;
    film.state(|state| {
        state.screen = Screen::NewPlaylist;
        state.played = (0..10).map(song).collect();
    });
    film.roll();
    film.wait(0.8);
    film.click_at(vec2(640.0, 165.0));
    film.write("Summer Road");
    film.wait(0.4);
    for y in [545.0, 600.0] {
        film.click_at(vec2(995.0, y));
        film.wait(0.5);
    }
    film.scroll(150.0, 0.7);
    for y in [505.0, 560.0] {
        film.click_at(vec2(995.0, y));
        film.wait(0.5);
    }
    film.scroll(-150.0, 0.7);
    film.wait(1.2);
    film.cut();
}

async fn artist() {
    use am_applemusic::artist::*;
    let card = |index: usize| ArtistCard {
        title: SONGS[index].2.into(),
        subtitle: "2026".into(),
        artwork: Some(art(index)),
        link: CardLink::Album(index.to_string()),
    };
    let page = ArtistPage {
        id: "7".into(),
        name: "Neon Atlas".into(),
        portrait: Some(art(3)),
        favourite: Some(true),
        genre: Some("Electronic".into()),
        featured: Some(Featured {
            card: card(3),
            date: "2026-04-24".into(),
            tracks: Some(11),
        }),
        top: (0..10).map(song).collect(),
        top_years: vec!["2026".into(); 10],
        shelves: vec![ArtistShelf {
            title: "Albums".into(),
            shape: CardShape::Cover,
            cards: (0..9).map(card).collect(),
        }],
        ..ArtistPage::default()
    };
    let mut film = Film::new("08-artist").await;
    let page = live().map_or(page, live::Live::artist);
    film.state(|state| {
        state.screen = Screen::Artist(page.name.clone());
        state.artists.pages.insert(page.name.clone(), page);
        state.history.push(Screen::Home);
    });
    film.play(if live().is_some() { 0 } else { 3 });
    film.roll();
    film.wait(1.2);
    film.scroll(700.0, 2.0);
    film.wait(1.2);
    film.cut();
}

async fn library() {
    let mut film = Film::new("09-library").await;
    film.state(|state| {
        state.screen = Screen::Albums;
        state.favourites = (2..11).map(song).collect();
        state.played = (0..12).map(song).collect();
        state.recently_added = (4..16).map(song).collect();
        if let Some(live) = live() {
            state.favourites = live.favourites();
        }
    });
    film.roll();
    film.wait(1.0);
    for page in ["Songs", "Recently Added", "Favourites", "History"] {
        film.row(page);
        film.wait(1.0);
    }
    film.wait(0.5);
    film.cut();
}

async fn context_menu() {
    use crate::track_menu::PropertiesData;
    let mut film = Film::new("10-song-options").await;
    film.state(album_page);
    film.state(|state| state.screen = Screen::Songs);
    film.roll();
    film.wait(0.6);
    // Inside a row: between two of them there is no song to ask about.
    film.glide(vec2(520.0, 345.0), 0.6);
    film.step(&[Event::SecondaryDown]);
    film.wait(1.8);
    film.step(&[Event::Key(Key::Escape)]);
    film.wait(0.5);
    let song = song(1);
    let data = PropertiesData {
        track: song.clone(),
        props: Default::default(),
        plays: 27,
        last_play: None,
        local: None,
        cloud: crate::track_sync::CloudState::Ready(Box::new(
            am_cloudsync::track_tags::TrackTags {
                cloud_id: 1,
                title: song.title.clone(),
                artist: song.artist.clone(),
                album: song.album.clone(),
                genre: "Electronic".into(),
                year: 2026,
                track_number: 3,
                rating: 80,
                catalog_id: Some(1),
                ..Default::default()
            },
        )),
    };
    film.state(|state| {
        use crate::track_menu::TrackMenuMessage::PropertiesLoaded;
        drop(state.dispatch(Message::TrackMenu(PropertiesLoaded(Box::new(data)))));
        let text = "Paper lanterns over the quiet harbour\nWe count the windows one by one";
        state.properties_lyrics = Some((song.id.0.clone(), text.into()));
    });
    film.app.properties = Some(properties::PropertiesWindow::new(song));
    film.wait(1.4);
    for tab in [1, 2] {
        film.app.properties.as_mut().expect("window").tab = tab;
        film.wait(1.3);
    }
    film.cut();
}

async fn mini_player() {
    let mut film = Film::new("11-mini-player").await;
    film.state(|state| state.home.sections = home());
    film.roll();
    film.wait(0.8);
    for _ in 0..4 {
        film.button(409.0, 0.0);
        film.wait(1.0);
    }
    let badge = film.app.sound.place.center();
    film.click_at(badge);
    film.wait(1.6);
    film.cut();
}

async fn big_player() {
    let mut film = Film::new("12-big-player").await;
    film.state(|state| state.home.sections = home());
    film.play(6);
    film.roll();
    film.wait(0.6);
    film.glide(vec2(505.0, 698.0), 0.6);
    film.wait(0.3);
    film.press();
    film.wait(2.6);
    film.cut();
}

/// Words of our own, sung one by one. Those of the songs belong to their
/// authors: the clips never show them.
fn verses() -> Vec<am_applemusic::lyrics::LyricLine> {
    let lines = [
        (12.0, "These words are made up for this clip"),
        (15.0, "Each one lights up as it is sung"),
        (18.0, "In the app you see the real lyrics"),
        (21.0, "Big, soft and right on time"),
        (24.0, "Click a line and the song goes there"),
        (27.0, "The cover moves behind them"),
        (30.0, "And the page takes its colours"),
    ];
    let text: String = lines
        .iter()
        .map(|(begin, words)| {
            let count = words.split(' ').count() as f64;
            let each = 2.5 / count;
            let spans: Vec<String> = words
                .split(' ')
                .enumerate()
                .map(|(index, word)| {
                    let from = begin + index as f64 * each;
                    format!(
                        r#"<span begin="{from}" end="{}">{word}</span>"#,
                        from + each
                    )
                })
                .collect();
            let end = begin + 2.5;
            format!(
                r#"<p begin="{begin}" end="{end}" ttm:agent="v1">{}</p>"#,
                spans.join(" ")
            )
        })
        .collect();
    am_applemusic::lyrics::parse_ttml(&text)
}

async fn immersive() {
    let mut film = Film::new("13-immersive").await;
    film.play(if live().is_some() { 1 } else { 3 });
    film.state(|state| {
        state.lyrics = verses();
        state.services.config.lock().ui.player_style = am_config::PlayerStyle::Immersive;
    });
    film.app.big_player.open = true;
    film.shown = false;
    film.wait(1.5);
    film.state(|state| state.position_ms = 11_000);
    film.roll();
    film.wait(7.0);
    film.cut();
}

async fn lyrics_page() {
    let mut film = Film::new("14-lyrics").await;
    film.state(|state| {
        state.lyrics = verses();
        state.screen = Screen::Lyrics;
    });
    film.shown = false;
    for (index, start) in [(0, 10_600), (1, 14_800), (2, 23_800)] {
        film.play(index);
        film.state(|state| state.position_ms = start);
        if index == 0 {
            film.roll();
        }
        film.wait(3.7);
    }
    film.cut();
}

async fn queue() {
    let mut film = Film::new("15-queue").await;
    film.state(|state| {
        state.screen = Screen::Queue;
        state.queue_source = Some("Summer Road".into());
    });
    film.roll();
    film.wait(0.8);
    let row = film.app.drag_rows[1].1.center();
    film.glide(row, 0.6);
    film.drag(row + vec2(0.0, 125.0), 1.2);
    film.wait(0.8);
    film.click_at(vec2(1123.0, 68.0));
    film.wait(1.4);
    film.click_at(vec2(995.0, 112.0));
    film.wait(1.6);
    film.cut();
}

async fn effects() {
    let mut film = Film::new("16-effects").await;
    film.play(9);
    film.state(|state| state.home.sections = home());
    film.roll();
    film.wait(0.6);
    film.button(0.0, 140.0);
    film.wait(1.0);
    film.click_at(vec2(985.0, 542.0));
    film.wait(1.2);
    film.click_at(vec2(815.0, 500.0));
    film.wait(1.2);
    // The knob of the reverb, which starts at the left.
    let knob = vec2(752.0, 654.0);
    film.glide(knob, 0.6);
    film.drag(knob + vec2(150.0, 0.0), 1.2);
    film.wait(1.6);
    film.cut();
}

async fn equalizer() {
    use am_core::equalizer::{Point, PointKind};
    let mut film = Film::new("17-equalizer").await;
    film.state(|state| {
        state.screen = Screen::Settings;
        let audio = &mut state.services.config.lock().audio;
        audio.equalizer_on = true;
    });
    film.wait(1.0);
    film.glide(vec2(700.0, 420.0), 0.2);
    let place = film.find(tr("10 bands"));
    film.scroll(place.min.y - 120.0, 0.8);
    film.roll();
    for goal in [16, 5, 9] {
        let from = film.state(|state| state.config().audio.equalizer);
        let to = am_audio::tone::PRESETS[goal].1;
        for step in 1..=36 {
            let k = step as f32 / 36.0;
            let k = k * k * (3.0 - 2.0 * k);
            let gains = std::array::from_fn(|band| from[band] + (to[band] - from[band]) * k);
            film.state(|state| {
                drop(state.dispatch(Message::Sound(SoundMsg::Equalizer(gains))));
            });
            film.step(&[]);
        }
        film.wait(0.7);
    }
    film.click(tr("Professional"));
    let point = |kind, frequency, gain, q| Point {
        on: true,
        kind,
        frequency,
        gain,
        q,
    };
    for step in 0..150 {
        let k = (step as f32 / 40.0).min(1.0);
        let sway = (step as f32 / 24.0).sin();
        let points = vec![
            point(PointKind::LowShelf, 105.0, 7.0 * k, 0.7),
            point(PointKind::Peak, 420.0 + 160.0 * sway, -5.0 * k, 1.2),
            point(PointKind::Peak, 3_100.0, 6.0 * k * (0.7 + 0.3 * sway), 3.0),
            point(PointKind::HighShelf, 9_000.0, -4.0 * k, 0.7),
        ];
        film.state(|state| drop(state.dispatch(Message::Sound(SoundMsg::Points(points)))));
        film.step(&[]);
    }
    film.wait(1.0);
    film.cut();
}

async fn automix() {
    let mut film = Film::new("18-automix").await;
    film.state(|state| {
        state.screen = Screen::Settings;
        drop(state.dispatch(Message::SetTransition(am_config::Transition::Fade)));
        state.expect_mix(150.0);
        state.duration_ms = Some(200_000);
        state.position_ms = 142_000;
    });
    film.wait(0.6);
    film.glide(vec2(700.0, 420.0), 0.2);
    let place = film.find("AutoMix");
    film.scroll(place.min.y - 260.0, 0.6);
    film.roll();
    film.wait(0.8);
    film.click("AutoMix");
    film.wait(1.4);
    film.state(|state| state.mixing = Some(std::time::Duration::ZERO));
    film.wait(1.8);
    film.play(3);
    film.state(|state| {
        state.mixing = None;
        state.expect_mix(120.0);
    });
    film.wait(1.6);
    film.cut();
}

async fn colors() {
    let mut film = Film::new("19-colors").await;
    film.state(|state| state.home.sections = home());
    film.shown = false;
    film.roll();
    for index in [4, 3, 2, 9, 0] {
        film.play(index);
        film.wait(1.4);
    }
    film.state(|state| drop(state.dispatch(Message::SetAppearance(crate::Appearance::Light))));
    film.wait(1.6);
    film.cut();
}

async fn own_songs() {
    use crate::local_editor::EditorMessage;
    let mut film = Film::new("20-your-files").await;
    film.state(|state| state.screen = Screen::ImportTrack);
    film.roll();
    film.wait(1.2);
    film.state(|state| {
        state.local_editor.audio = "C:/Music/Demos/03 - Velvet Static.flac".into();
        state.local_editor.title = "Velvet Static".into();
        state.local_editor.artist = "Studio Aurora".into();
        state.local_editor.album = "Chromatic Studies".into();
        state.local_editor.genre = "Electronic".into();
        state.local_editor.year = "2026".into();
    });
    film.wait(1.4);
    film.state(|state| drop(state.dispatch(Message::Editor(EditorMessage::OnlyHere(true)))));
    film.wait(1.2);
    film.state(|state| {
        let mut songs: Vec<_> = (0..8).map(demo_song).collect();
        for (row, song) in songs.iter_mut().enumerate() {
            song.id = SongId::new(format!("local:{row}"));
        }
        state.library.local_tracks = songs.clone();
        state.recently_added = songs;
        state.rebuild_library_tracks();
    });
    film.row("Local Songs");
    film.wait(1.6);
    film.cut();
}

async fn settings() {
    let mut film = Film::new("21-settings").await;
    film.state(|state| state.screen = Screen::Settings);
    film.roll();
    film.wait(0.8);
    film.glide(vec2(700.0, 420.0), 0.3);
    film.scroll(900.0, 2.6);
    film.wait(0.6);
    film.scroll(-900.0, 1.4);
    for tag in ["ja", "fr-FR", "de-DE", "es-ES", "en-GB"] {
        crate::lang::tests::only_here(tag);
        film.state(|state| state.services.config.lock().ui.language = Some(tag.into()));
        film.wait(0.9);
    }
    film.cut();
}

async fn account() {
    let mut film = Film::new("22-account").await;
    film.state(|state| {
        state.screen = Screen::Account;
        state.profile = Some(am_applemusic::AccountProfile {
            picture: Some(art(7)),
            name: Some("Alex Demo".into()),
            handle: Some("alexdemo".into()),
            subscribed: Some(true),
            storefront: Some("us".into()),
        });
        state.favourites = (0..9).map(song).collect();
        state.last_account_sync = Some(std::time::Instant::now());
        state.listening = Some(crate::Listening {
            plays: 1284,
            most_played: (0..5).map(|n| (song(n), 42 - n as i64 * 7)).collect(),
        });
    });
    film.roll();
    film.wait(1.2);
    film.scroll(500.0, 1.6);
    film.wait(1.4);
    film.cut();
}

/// The format is chosen in the settings; the badge says what is really heard.
async fn lossless() {
    let mut film = Film::new("24-lossless").await;
    film.state(|state| {
        state.screen = Screen::Settings;
        state.services.config.lock().apple_music.format = am_core::AudioFormat::Normal;
    });
    // The first song of the list with more than a CD holds.
    let best = (0..18).find(|index| {
        let rate = |live: &'static live::Live| live.quality(&song(*index).id.0);
        match live() {
            Some(live) => rate(live).is_some_and(|best| best.sample_rate > 48_000),
            None => index % 3 == 2,
        }
    });
    film.play(best.unwrap_or(2));
    film.wait(0.6);
    film.glide(vec2(700.0, 420.0), 0.2);
    let place = film.find("Lossless");
    film.scroll(place.min.y - 260.0, 0.6);
    film.roll();
    film.wait(0.6);
    for format in ["Lossless", "Hi-Res"] {
        film.click(format);
        film.wait(0.9);
    }
    let badge = film.app.sound.place.center();
    film.click_at(badge);
    film.wait(2.2);
    film.cut();
}

/// What is pinned and liked here goes to the account.
async fn in_sync() {
    let mut film = Film::new("25-in-sync").await;
    film.state(|state| {
        state.home.sections = home();
        if live().is_none() {
            let named = |index: usize| am_core::Playlist {
                id: SongId::new(format!("p.{index}")),
                name: SONGS[index].2.into(),
                description: None,
                artwork: Some(art(index)),
                track_count: Some(12),
                curator: None,
                modified: None,
                copyright: None,
                editable: true,
            };
            state.playlists = (0..8).map(named).collect();
        }
    });
    film.wait(0.6);
    film.glide(vec2(84.0, 500.0), 0.3);
    film.scroll(330.0, 0.6);
    film.roll();
    film.wait(0.6);
    // The heart of the song that is playing.
    let bar = film.size.1 as f32 - 52.0;
    film.click_at(vec2(894.0, bar - 7.0));
    film.wait(0.9);
    // The fourth playlist of the sidebar.
    let to = vec2(84.0, 472.0);
    film.glide(to, 0.7);
    film.step(&[Event::SecondaryDown]);
    film.wait(0.9);
    film.click(tr("Pin Playlist"));
    film.wait(2.0);
    film.cut();
}

async fn compact() {
    let mut film = Film::sized("23-compact", (430, 800)).await;
    film.state(|state| state.home.sections = home());
    film.shown = false;
    film.roll();
    film.wait(1.0);
    for screen in [Screen::Albums, Screen::Queue, Screen::Settings] {
        film.screen(screen);
        film.wait(1.1);
    }
    film.cut();
}

#[tokio::test]
#[ignore = "requires a GPU and ffmpeg; writes docs/media"]
async fn record_readme() {
    let wanted = std::env::var("AM_CLIPS").unwrap_or_default();
    macro_rules! record {
        ($($number:literal $clip:ident,)*) => {$(
            let asked = |name: &str| wanted.split(',').any(|clip| clip == name);
            if wanted.is_empty() || asked(stringify!($clip)) || asked($number) {
                $clip().await;
            }
        )*};
    }
    record!(
        "01" welcome,
        "02" home_page,
        "03" browse,
        "04" search,
        "05" album,
        "06" playlist,
        "07" new_playlist,
        "08" artist,
        "09" library,
        "10" context_menu,
        "11" mini_player,
        "12" big_player,
        "13" immersive,
        "14" lyrics_page,
        "15" queue,
        "16" effects,
        "17" equalizer,
        "18" automix,
        "19" colors,
        "20" own_songs,
        "21" settings,
        "22" account,
        "23" compact,
        "24" lossless,
        "25" in_sync,
    );
}

/// A page opened now starts from its top; going back finds the old place.
#[tokio::test]
#[ignore = "requires a GPU"]
async fn a_page_opens_at_its_top_and_back_returns_to_its_place() {
    let mut film = Film::new("scroll").await;
    film.state(|state| state.home.sections = home());
    film.wait(0.5);
    film.step(&[Event::PointerMoved(film.at)]);
    film.scroll(400.0, 0.5);
    film.wait(0.5);
    let first = |film: &mut Film| film.find("Top Picks for You").min.y;
    let left = first(&mut film);
    film.answer(Message::Navigate(Screen::Songs));
    film.wait(0.3);
    assert!(film.find("Songs").min.y > 0.0, "the title is in sight");
    film.answer(Message::Back);
    film.wait(0.3);
    assert!(left < 0.0, "the page was scrolled: {left}");
    assert!((first(&mut film) - left).abs() < 2.0);
    film.state(|state| state.services.engine.shutdown());
}

/// What the real pages hold, to choose what to film.
#[tokio::test]
#[ignore = "needs an account in AM_SESSION and the network"]
async fn list_the_account() {
    let live = live().expect("AM_SESSION");
    for section in live
        .ask(async move { live.catalog.apple_home().await })
        .expect("home")
    {
        println!("# {} hero={}", section.title, section.hero);
        for item in section.items.iter().take(12) {
            println!(
                "   {} | {} | {}",
                item.title,
                item.subtitle,
                item.motion.is_some()
            );
        }
    }
    let pins = live.pins();
    for playlist in live.playlists() {
        let pinned = pins.iter().any(|pin| pin.0 == playlist.id.0);
        println!(
            "= {} {:?} {} {pinned}",
            playlist.name,
            playlist.track_count,
            playlist.artwork.is_some()
        );
    }
    println!("library {}", live.library().len());
    for song in live::songs().iter().take(40) {
        let best = live.quality(&song.id.0);
        println!(
            "- {} | {} | {} | {:?} | {best:?}",
            song.title, song.artist, song.album, song.album_id
        );
    }
}
