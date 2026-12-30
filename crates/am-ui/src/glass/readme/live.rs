//! What the clips show of a real account. It only reads: the app being filmed
//! has a client without an account, and this one only asks for pages.

use std::future::Future;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, OnceLock};

use am_applemusic::artist::ArtistPage;
use am_applemusic::browse::BrowseBlock;
use am_applemusic::home::HomeSection;
use am_applemusic::search::{Item, Section, Suggestions};
use am_applemusic::AppleClient;
use am_core::{Album, Artwork, Playlist, SourceQuality, Track};

use crate::glass::{decode_artwork, DecodedArtwork};

/// The songs that open the list.
const FIRST: [&str; 3] = ["1271424414", "1869449562", "1859497427"];

pub(super) struct Live {
    /// Its own threads: the film stands still until an answer is there.
    net: tokio::runtime::Runtime,
    pub client: Arc<AppleClient>,
    pub catalog: am_catalog::Catalog,
    http: reqwest::Client,
    kept: PathBuf,
}

/// The account saved in `AM_SESSION`, if one was given.
pub(super) fn live() -> Option<&'static Live> {
    static LIVE: OnceLock<Option<Live>> = OnceLock::new();
    LIVE.get_or_init(|| {
        let path = std::env::var("AM_SESSION").ok()?;
        let session = am_applemusic::SessionStore::new(path).load()?;
        let net = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(6)
            .enable_all()
            .build()
            .expect("threads");
        let client = AppleClient::new(am_applemusic::ClientConfig {
            storefront: am_core::Storefront::new(session.storefront.clone()?),
            language: "en-GB".into(),
            ..Default::default()
        })
        .expect("client");
        client.set_credentials(session.credentials());
        let client = Arc::new(client);
        let asked = client.clone();
        let db = answer(&net, async move {
            let hour = std::time::Duration::from_secs(3600);
            asked.ensure_token(hour).await.expect("token");
            am_db::Db::open_memory().await.expect("database")
        });
        let shared = Arc::new(parking_lot::RwLock::new(Some(client.clone())));
        let kept = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/readme");
        std::fs::create_dir_all(&kept).expect("directory");
        Some(Live {
            net,
            client,
            catalog: am_catalog::Catalog::with_shared(db, shared),
            http: reqwest::Client::new(),
            kept,
        })
    })
    .as_ref()
}

fn answer<T: Send + 'static>(
    net: &tokio::runtime::Runtime,
    question: impl Future<Output = T> + Send + 'static,
) -> T {
    let (done, wait) = std::sync::mpsc::channel();
    net.spawn(async move { done.send(question.await) });
    wait.recv().expect("an answer")
}

impl Live {
    pub fn ask<T: Send + 'static>(
        &'static self,
        question: impl Future<Output = T> + Send + 'static,
    ) -> T {
        answer(&self.net, question)
    }

    /// The covers at `size`, ready for the renderer.
    pub(in crate::glass) fn covers(
        &'static self,
        covers: Vec<Artwork>,
        size: u32,
    ) -> Vec<DecodedArtwork> {
        self.ask(async move {
            let all = covers.into_iter().map(|cover| async move {
                let url = cover.sized(size);
                let key = crate::artwork_cache_key(&url);
                let load = crate::download_artwork(self.http.clone(), self.kept.clone(), url, key);
                let (key, bytes) = load.await;
                let decode = tokio::task::spawn_blocking(move || decode_artwork(key, &bytes));
                decode.await.expect("decoded")
            });
            let all = futures_util::future::join_all(all).await;
            all.into_iter().flatten().collect()
        })
    }

    /// The film of an animated cover, `None` when Apple has no such film.
    pub fn motion(&'static self, key: &str, width: u32) -> Option<Reel> {
        let name: String = key
            .chars()
            .map(|letter| {
                if letter.is_alphanumeric() {
                    letter
                } else {
                    '-'
                }
            })
            .rev()
            .take(90)
            .collect();
        let file = self.kept.join(format!("{width}-{name}.mp4"));
        if !file.exists() {
            let key = key.to_string();
            let film = self.ask(async move { self.client.cover_motion(&key, width).await });
            // Two clips at once may ask for the same one.
            let part = file.with_extension(std::process::id().to_string());
            std::fs::write(&part, film.ok().flatten().unwrap_or_default()).expect("film");
            let _ = std::fs::rename(&part, &file);
        }
        Reel::open(&file)
    }

    /// The best rendition Apple lists for a song, read from its own list.
    pub fn quality(&'static self, id: &str) -> Option<SourceQuality> {
        let id = id.to_string();
        self.ask(async move {
            let song = self.client.song(&id).await.ok()?;
            let list = song.attributes.extended_asset_urls?.enhanced_hls?;
            let text = self.http.get(list).send().await.ok()?.text().await.ok()?;
            let master = am_applemusic::manifest::parse_master(&text);
            let all = am_applemusic::manifest::all_qualities(&master);
            all.into_iter().find(|quality| quality.is_lossless())
        })
    }

    pub fn playlists(&'static self) -> Vec<Playlist> {
        self.ask(async move { self.catalog.library_playlists(100).await })
            .expect("playlists")
    }

    pub fn pins(&'static self) -> Vec<(String, Option<String>)> {
        self.ask(async move { self.catalog.apple_pins().await })
            .unwrap_or_default()
    }

    /// The real Home, without the name of the listener and of their friends.
    pub fn home(&'static self) -> Vec<HomeSection> {
        let name = self.ask(async move { self.catalog.apple_profile().await });
        let name = name.expect("profile").name.unwrap_or_default();
        let sections = self.ask(async move { self.catalog.apple_home().await });
        let mut sections = sections.expect("home");
        sections.retain(|section| !section.title.contains("Friends"));
        let hide = |text: &mut String| {
            // Apple writes "Apple Music for <handle>" and "<handle>'s Station".
            if let Some(start) = text.strip_prefix("Apple Music for ") {
                debug_assert!(!start.is_empty());
                *text = "Made for you".into();
            } else if text.ends_with("’s Station") {
                *text = "Your Station".into();
            }
            if !name.is_empty() && text.contains(&name) {
                *text = text.replace(&name, "you");
            }
        };
        for section in &mut sections {
            hide(&mut section.title);
            for item in &mut section.items {
                hide(&mut item.title);
                hide(&mut item.subtitle);
            }
        }
        sections
    }

    pub fn browse(&'static self) -> Vec<BrowseBlock> {
        self.ask(async move { self.catalog.apple_browse().await })
            .expect("new")
    }

    pub fn radio(&'static self) -> Vec<BrowseBlock> {
        self.ask(async move { self.catalog.apple_radio().await })
            .expect("radio")
    }

    pub fn categories(&'static self) -> Vec<Item> {
        self.ask(async move { self.catalog.search_categories().await })
            .expect("categories")
    }

    pub fn suggestions(&'static self, term: &'static str) -> Suggestions {
        self.ask(async move { self.catalog.search_suggestions(term).await })
            .expect("suggestions")
    }

    pub fn search(&'static self, term: &'static str) -> Vec<Section> {
        self.ask(async move { self.client.search_page(term).await })
            .expect("results")
    }

    pub fn album(&'static self, id: &'static str) -> (Album, Vec<Track>) {
        self.ask(async move { self.catalog.apple_album(id).await })
            .expect("album")
    }

    /// The artist of the first song.
    pub fn artist(&'static self) -> ArtistPage {
        self.ask(async move {
            let links = self.client.song_links(FIRST[0]).await?;
            self.client.artist_page(&links.artists[0].0).await
        })
        .expect("artist")
    }

    pub fn favourites(&'static self) -> Vec<Track> {
        let library = self.library();
        self.ask(async move {
            let read = self.catalog.apple_favourites(Some(&library)).await;
            read.map(|read| read.tracks)
        })
        .ok()
        .filter(|songs| !songs.is_empty())
        .unwrap_or_else(|| songs()[2..].to_vec())
    }

    pub fn library(&'static self) -> Vec<Track> {
        static LIBRARY: OnceLock<Vec<Track>> = OnceLock::new();
        let songs = LIBRARY.get_or_init(|| {
            self.ask(async move { self.catalog.apple_library_songs().await })
                .expect("library")
        });
        songs.clone()
    }
}

/// A film read one picture at a time, over and over.
pub(super) struct Reel {
    child: Child,
    pub size: (u32, u32),
}

impl Reel {
    fn open(file: &std::path::Path) -> Option<Self> {
        if std::fs::metadata(file).ok()?.len() == 0 {
            return None;
        }
        let probe = Command::new("ffprobe")
            .args(["-v", "error", "-select_streams", "v:0", "-of", "csv=p=0"])
            .args(["-show_entries", "stream=width,height"])
            .arg(file)
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&probe.stdout).trim().to_string();
        let (wide, tall) = text.trim_end_matches(',').split_once(',')?;
        let size = (wide.parse().ok()?, tall.parse().ok()?);
        let child = Command::new("ffmpeg")
            .args(["-loglevel", "error", "-stream_loop", "-1", "-i"])
            .arg(file)
            .args(["-r", "30", "-f", "rawvideo", "-pix_fmt", "rgba", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .ok()?;
        Some(Self { child, size })
    }

    pub fn next(&mut self) -> Option<Vec<u8>> {
        let mut pixels = vec![0; self.size.0 as usize * self.size.1 as usize * 4];
        let out = self.child.stdout.as_mut()?;
        out.read_exact(&mut pixels).ok()?;
        Some(pixels)
    }
}

impl Drop for Reel {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The songs of the clips: three known ones first, then those of the library.
pub(super) fn songs() -> &'static [Track] {
    static SONGS: OnceLock<Vec<Track>> = OnceLock::new();
    SONGS.get_or_init(|| {
        let Some(live) = live() else {
            return Vec::new();
        };
        let mut songs: Vec<Track> = FIRST
            .into_iter()
            .map(|id| {
                let song = live.ask(async move { live.client.song(id).await });
                song.expect("song").to_track()
            })
            .collect();
        // Covers and moods far from one another.
        const WANTED: [&str; 15] = [
            "After Hours",
            "All The Stars",
            "Account",
            "After Dark",
            "Am I Dreaming",
            "Black Out Days",
            "AUTORITÀ",
            "Bodies",
            "Now",
            "A Milli",
            "Afterglow",
            "BEG FORGIVENESS",
            "Alors on danse (Radio Edit)",
            "Antarctica",
            "About Damn Time",
        ];
        let library = live.library();
        for title in WANTED {
            let named = |song: &&Track| song.title == title && song.artwork.is_some();
            songs.extend(library.iter().find(named).cloned());
        }
        songs
    })
}
