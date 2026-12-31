//! rust-glass desktop interface with Tokio-powered asynchronous tasks.
//!
//! ## Boundaries
//!
//! The UI owns no playback state of its own: transport, position and path verdict all
//! arrive from `am-audio` events and are rendered as they come. That is deliberate —
//! the interface can never show "playing" while the engine is stopped, or a bit-perfect
//! badge the engine did not confirm.
//!
//! ## Layout
//!
//! Content stays in the foreground while refractive navigation, controls and the
//! mini player float above it. Wide windows use a glass sidebar; compact windows
//! use the native liquid tab bar and keep the mini player above it.

mod app_icon;
mod apple_fonts;
mod artist;
mod artwork_disk;
mod chrome;
mod collection_menu;
mod collections;
mod download_groups;
mod downloads;
mod fonts;
mod glass;
mod glyphs;
mod home;
mod lang;
pub mod link_handler;
mod links;
mod local_editor;
mod media_session;
mod pictures;
mod playlist_cover;
mod playlist_edit;
mod playlist_view;
mod queue;
mod search;
mod session;
mod settings;
mod song_sound;
mod song_tone;
mod stations;
mod system_theme;
mod task;
mod taskbar;
mod theme;
mod track_drag;
mod track_edits;
mod track_menu;
mod track_sync;
mod transition;
mod update;
mod video;
mod widgets;

pub(crate) use collections::{
    local_playlist_id, Collections, CreatedPlaylist, NewPlaylist, NewPlaylistMessage,
};
pub(crate) use playlist_cover::CoverMessage;
pub use settings::{Listening, Storage};

pub use task::Task;
pub use update::{clean_up as clean_up_update, take_restart, UpdateMessage};

use crate::lang::{fill, tr};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use am_audio::{Engine, Event, PathReport, Transport};
use am_catalog::{Catalog, SearchResults};
use am_config::{Config, Paths};
use am_core::{Album, Artwork, Id, Playlist, QualityTier, Track};
use am_output::DeviceInfo;
use am_platform::PlatformInfo;
use parking_lot::Mutex;
use rust_glass::icon::Icon;
use serde::{Deserialize, Serialize};

/// What to say, in the user's language, when the app can't save its files because of
/// the folder it was opened from. Shown before the interface exists.
/// It asks for a copy: a moved file keeps the limits of the folder it came from.
pub fn copy_app_notice(language: Option<&str>, folder: &str) -> String {
    lang::set(language.unwrap_or(lang::DEFAULT));
    [
        tr("Copy the app to another folder.").to_string(),
        fill(
            "Windows doesn’t let it save anything from “{0}”: signing in, signing out and playing songs would not work.",
            &[&folder],
        ),
        tr("Copy it to Documents or the Desktop, for example, and open the copy. Moving it is not enough.").to_string(),
    ]
    .join("\n\n")
}

/// Shared slot used to carry a decoded source through a `Clone`-able message.
#[derive(Clone, Default)]
pub struct SourceSlot(Arc<Mutex<Option<Box<dyn am_audio::TrackSource>>>>);

impl std::fmt::Debug for SourceSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SourceSlot")
    }
}

impl SourceSlot {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn put(&self, source: Box<dyn am_audio::TrackSource>) {
        *self.0.lock() = Some(source);
    }

    pub fn take(&self) -> Option<Box<dyn am_audio::TrackSource>> {
        self.0.lock().take()
    }
}

/// Where the animated cover of a song lands once downloaded. The slot can be
/// cancelled when its card leaves the viewport, so an in-flight download does
/// not retain a video (or its decoder) after it is no longer visible.
#[derive(Clone)]
pub struct MotionSlot {
    value: Arc<Mutex<Option<Vec<u8>>>>,
    cancelled: Arc<std::sync::atomic::AtomicBool>,
    cancel_tx: Arc<tokio::sync::watch::Sender<bool>>,
}

impl Default for MotionSlot {
    fn default() -> Self {
        let (cancel_tx, _) = tokio::sync::watch::channel(false);
        Self {
            value: Arc::new(Mutex::new(None)),
            cancelled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            cancel_tx: Arc::new(cancel_tx),
        }
    }
}

impl std::fmt::Debug for MotionSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MotionSlot")
    }
}

impl MotionSlot {
    pub fn lock(&self) -> parking_lot::MutexGuard<'_, Option<Vec<u8>>> {
        self.value.lock()
    }

    pub fn cancel(&self) {
        self.cancelled
            .store(true, std::sync::atomic::Ordering::Release);
        self.cancel_tx.send_replace(true);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Resolves when `cancel` is called, including when it happened earlier.
    pub async fn cancelled(&self) {
        if self.is_cancelled() {
            return;
        }
        let mut receiver = self.cancel_tx.subscribe();
        if self.is_cancelled() || *receiver.borrow() {
            return;
        }
        while receiver.changed().await.is_ok() {
            if self.is_cancelled() || *receiver.borrow() {
                return;
            }
        }
    }
}

/// Asks for an animated cover until Apple answers: `None` only when there is
/// none. A network that is down, or an account still signing in, must not leave
/// a cover still for as long as it is on screen. The caller drops this when the
/// cover is gone.
async fn keep_trying<F, R, T>(
    apple: Arc<parking_lot::RwLock<Option<Arc<am_applemusic::AppleClient>>>>,
    ask: F,
) -> Option<T>
where
    F: Fn(Arc<am_applemusic::AppleClient>) -> R,
    R: std::future::Future<Output = am_applemusic::Result<Option<T>>>,
{
    let mut wait = Duration::from_secs(1);
    loop {
        let client = apple.read().clone();
        if let Some(client) = client {
            match ask(client).await {
                Ok(video) => return video,
                Err(error) if is_final(&error) => {
                    tracing::warn!(%error, "no animated cover");
                    return None;
                }
                Err(error) => tracing::warn!(%error, "animated cover asked again"),
            }
            wait = (wait * 2).min(Duration::from_secs(30));
        }
        tokio::time::sleep(wait).await;
    }
}

/// Whether asking again would get the same refusal.
fn is_final(error: &am_applemusic::AppleError) -> bool {
    use am_applemusic::AppleError;
    let refused = |status: u16| matches!(status, 400 | 403 | 404 | 410);
    match error {
        AppleError::Rejected { status, .. } => refused(*status),
        AppleError::Http(error) => error
            .status()
            .is_some_and(|status| refused(status.as_u16())),
        AppleError::Json(_) | AppleError::Url(_) => true,
        _ => false,
    }
}

/// Songs whose artists and album are remembered before starting over.
const LINKS_KEPT: usize = 500;

/// Live numbers shown by the debug panel.
#[derive(Debug, Clone)]
pub struct LiveStats {
    pub source: am_core::SourceQuality,
    pub sink: Option<am_output::DeviceFormat>,
    pub bit_perfect: bool,
    pub ring_bytes: u64,
    pub consumed_frames: u64,
    pub underruns: u64,
    pub frames_written: u64,
    pub volume: f32,
}

pub struct Services {
    pub catalog: Catalog,
    pub engine: Arc<Engine>,
    pub events: Mutex<std::sync::mpsc::Receiver<Event>>,
    pub config: Mutex<Config>,
    pub paths: Paths,
    /// Shared connection pool for artwork downloads.
    pub artwork_http: reqwest::Client,
    pub platform: PlatformInfo,
    pub key_source: Arc<dyn am_applemusic::KeySource>,
    /// Shared live switch for slow-connection RAM caching, read by every stream.
    pub ram_cache: Arc<am_applemusic::RamCachePolicy>,
    /// Shared with the catalog, so connecting an account is visible everywhere.
    pub apple: Arc<parking_lot::RwLock<Option<Arc<am_applemusic::AppleClient>>>>,
    pub session: am_applemusic::SessionStore,
    pub storefront: Mutex<am_core::Storefront>,
}

pub use download_groups::DownloadGroup;

pub(crate) const ARTWORK_THUMBNAIL_SIZE: u32 = 256;
/// Large enough for the cards and headers of a scaled display.
pub(crate) const ARTWORK_DETAIL_SIZE: u32 = 800;
const ARTWORK_DOWNLOAD_CONCURRENCY: usize = 8;
const ARTWORK_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(15);

/// Returns the stable key used for an artwork in memory and on disk.
///
/// Custom covers can be served from blobstore with a fresh AWS signature on
/// every API response. The signature is required for HTTP, but it must not
/// turn the same object into a new cache entry.
pub(crate) fn artwork_cache_key(url: &str) -> String {
    let Ok(mut parsed) = reqwest::Url::parse(url) else {
        return url.to_string();
    };
    let blobstore = parsed.host_str().is_some_and(|host| {
        host == "blobstore.apple.com" || host.ends_with(".blobstore.apple.com")
    });
    if !blobstore {
        return url.to_string();
    }
    let mut retained = Vec::new();
    let mut signed = false;
    for (key, value) in parsed.query_pairs() {
        if is_aws_signature(&key) {
            signed = true;
        } else {
            retained.push((key.into_owned(), value.into_owned()));
        }
    }
    if !signed {
        return url.to_string();
    }
    retained.sort();
    parsed.set_query(None);
    if !retained.is_empty() {
        let mut query = parsed.query_pairs_mut();
        for (key, value) in retained {
            query.append_pair(&key, &value);
        }
    }
    parsed.set_fragment(None);
    parsed.to_string()
}

fn is_aws_signature(key: &str) -> bool {
    key.starts_with("X-Amz-") || matches!(key, "AWSAccessKeyId" | "Signature" | "Expires")
}

/// The light or dark look of the interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Appearance {
    Light,
    Dark,
    /// The one chosen in Windows.
    System,
}

const THEME_CHECK_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Screen {
    /// The form of a local track.
    ImportTrack,
    Home,
    Stations,
    Browse,
    Radio,
    Search,
    Library,
    Album(String),
    Artist(String),
    RecentlyAdded,
    Favourites,
    History,
    Albums,
    Artists,
    Songs,
    /// The songs of this computer, on the account or not.
    LocalSongs,
    /// Persistent offline downloads, including failed and in-progress records.
    Downloaded,
    /// A downloaded playlist or album.
    DownloadedGroup(String),
    Playlists,
    NewPlaylist,
    Playlist(String),
    Queue,
    Lyrics,
    /// The outputs used to have a page of their own.
    #[serde(alias = "devices")]
    Settings,
    Diagnostics,
    Account,
    FullPlayer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Repeat {
    Off,
    All,
    One,
}

#[derive(Debug, Clone)]
pub enum Message {
    Navigate(Screen),

    Update(UpdateMessage),
    Editor(local_editor::EditorMessage),
    /// Confirmed in the dialog: removes the local song and its cloud twin.
    RemoveTrackFromLibrary(Box<Track>),
    TrackRemovalFinished {
        id: String,
        result: Result<String, String>,
    },
    Back,
    SearchChanged(String),
    SearchSubmitted,
    /// The searched term and what was found.
    SearchDone(String, Result<SearchResults, String>),
    Search(search::SearchMsg),
    QualitiesLoaded(Vec<(String, QualityTier)>),
    ProbeLocalQuality(String),
    LocalQualityLoaded {
        id: String,
        result: Result<QualityTier, String>,
    },
    LoadPlaylists,
    LoadHome,
    HomeLoaded(Result<Vec<am_applemusic::home::HomeSection>, String>),
    BrowseLoaded(Result<Vec<am_applemusic::browse::BrowseBlock>, String>),
    RadioLoaded(Result<Vec<am_applemusic::browse::BrowseBlock>, String>),
    /// A channel or a show of the radio, which is a single stream.
    PlayRadio(Box<am_applemusic::home::HomeItem>),
    DownloadGroupsLoaded(Result<(Vec<DownloadGroup>, bool), String>),
    /// A playlist or an album is about to be downloaded.
    DownloadGroupFound(DownloadGroup),
    OldDownloadsMatched(Vec<DownloadGroup>),
    RemoveDownloadGroup(String),
    DownloadGroupRemoved(Result<(), String>),
    /// Opens a page of Apple's site in the system browser.
    OpenLink(String),
    HomePage {
        index: usize,
        first: usize,
    },
    PlayStation(String),
    /// Creates and saves a station from the selected seed track.
    CreateStation(Box<Track>),
    StationCreated {
        track: Box<Track>,
        result: Result<am_applemusic::home::StationDetails, String>,
    },
    /// Starts a saved station definition by its persistent id.
    PlaySavedStation(String),
    DeleteStation(String),
    StationDeleted {
        id: String,
        result: Result<(), String>,
    },
    LoadNativeStations,
    NativeStationsLoaded(Result<Vec<am_cloudsync::daap::PlaylistRef>, String>),
    /// Loads the persistent offline-download registry.
    LoadDownloads,
    DownloadsLoaded {
        generation: u64,
        result: Result<Vec<am_db::DownloadRecord>, String>,
    },
    /// Metadata cached under the existing `track_meta:` keys.
    DownloadMetadataLoaded(Result<HashMap<String, Track>, String>),
    /// Real metadata obtained while starting a download.
    DownloadMetadataUpdated(Track),
    /// A track finished inside a playlist; update the visible registry at once.
    DownloadRecordUpdated(am_db::DownloadRecord),
    /// Downloads an Apple track for offline playback.
    DownloadTrack(Box<Track>),
    DownloadTrackProgress {
        id: String,
        bytes: u64,
        total: Option<u64>,
    },
    DownloadFinished {
        id: String,
        result: Result<am_db::DownloadRecord, String>,
    },
    /// Downloads every page of an Apple Music playlist, sequentially.
    DownloadPlaylist(String),
    PlaylistDownloadProgress {
        playlist: String,
        generation: u64,
        loading: bool,
        completed: usize,
        total: usize,
        current: Option<String>,
        bytes: u64,
        total_bytes: Option<u64>,
    },
    PlaylistDownloadFinished {
        playlist: String,
        generation: u64,
        result: Result<usize, String>,
    },
    RemoveDownload(String),
    RemoveDownloadFinished {
        id: String,
        result: Result<(), String>,
    },
    /// Opens a playlist and starts it as soon as its first page is in.
    PlayPlaylist {
        id: String,
        shuffle: bool,
    },
    /// Adds the track at a random place of a playlist kept here.
    AddToPlaylistRandom {
        playlist: i64,
        track: Box<Track>,
    },
    TrackMenu(track_menu::TrackMenuMessage),
    StationLoaded {
        id: String,
        generation: u64,
        result: Result<am_applemusic::home::StationPage, String>,
    },
    /// The account's playlists and, alongside, the ids of the pinned ones
    /// in pin order, as saved on Apple's servers.
    /// `None` pins means that both pin readers failed; keep the old pins.
    PlaylistsLoaded(Result<(Vec<am_core::Playlist>, Option<Pins>), String>),
    SyncAccount,
    /// One step of the DAAP change listener has finished.
    DaapWatchStep {
        generation: u64,
        handoff: WatchHandoff,
    },
    /// Connect to the library again, after a failure.
    RetryLibraryLink,
    /// Give up on the saved credentials and ask for new ones.
    SignInAgain,
    /// Start Spotify's device-code login flow.
    SpotifySignInStart,
    SpotifySignInStarted {
        generation: u64,
        result: Result<am_catalog::SpotifyDeviceCode, String>,
    },
    SpotifySignInFinished {
        generation: u64,
        result: Result<am_catalog::SpotifySession, String>,
    },
    SpotifySignInCancelled,
    SpotifySignOut,
    LoadSpotifyAccount,
    SpotifyAccountLoaded {
        generation: u64,
        result: Result<am_catalog::SpotifyAccountInfo, String>,
    },
    LoadSpotifySongs,
    SpotifySongsLoaded {
        generation: u64,
        result: Result<Vec<Track>, String>,
    },
    AccountSyncLoaded {
        generation: u64,
        result: Result<AccountSyncSnapshot, String>,
    },
    RefreshLibrary,
    LibraryLoaded(Box<LibrarySnapshot>),
    OpenAlbum(String),
    /// An action on a whole album or playlist.
    Collection(collection_menu::CollectionMessage),
    LoadTrackLinks(String),
    LoadAvatar,
    /// San Francisco is missing: it is taken from Apple.
    LoadFonts,
    FontsLoaded(Result<(), String>),
    /// Apple's emoji are missing: they are looked for in the downloads.
    FindEmoji,
    EmojiFound(Option<PathBuf>),
    /// Font family of the text, or `None` for San Francisco.
    SetFont(Option<String>),
    /// Font family of the emoji, or `None` for Apple's, if there.
    SetEmoji(Option<String>),
    /// Asks for a font file, for the emoji or for the text.
    PickFont {
        emoji: bool,
    },
    FontPicked {
        emoji: bool,
        file: Option<Result<PathBuf, String>>,
    },
    AvatarLoaded(usize, Result<am_applemusic::AccountProfile, String>),
    TrackLinksLoaded {
        id: String,
        result: Result<am_applemusic::client::SongLinks, String>,
    },
    ArtistLoaded {
        name: String,
        result: Result<Box<am_applemusic::artist::ArtistPage>, String>,
    },
    /// First card shown of one row of an artist page.
    ArtistRow {
        artist: String,
        row: usize,
        first: usize,
    },
    /// Shows or hides what the "i" of an artist page tells.
    ArtistInfo(String),
    /// The star of an artist page.
    ToggleFavouriteArtist(String),
    ArtistFavourited {
        name: String,
        favourite: bool,
        result: Result<(), String>,
    },
    /// A link another program has passed to the app.
    OutsideLink(String),
    /// A song a link leads to, with its album.
    LinkedSong(Result<(String, Option<String>), String>),
    /// The name of the artist a link leads to.
    LinkedArtist {
        id: String,
        result: Result<String, String>,
    },
    Video(video::VideoMsg),
    Sound(song_sound::SoundMsg),
    OpenArtistPage {
        id: String,
        name: String,
    },
    AlbumLoaded {
        id: String,
        generation: u64,
        result: Result<(Album, Vec<Track>), String>,
    },
    OpenPlaylist(String),
    /// Opens a playlist card from Home. Apple can represent its generated
    /// radio station as a playlist resource rather than a station resource.
    OpenHomePlaylist(String),
    PlaylistLoaded {
        id: String,
        result: Result<(Playlist, Vec<Track>, Option<String>), String>,
    },
    LoadPlaylistPage {
        generation: u64,
        id: String,
        next: String,
    },
    PlaylistPageLoaded {
        generation: u64,
        id: String,
        result: Result<(Vec<Track>, Option<String>), String>,
    },
    PlayTrack(Box<Track>),
    /// Plays a song found with the search, then songs like it.
    PlayFound {
        tracks: Vec<Track>,
        start: usize,
    },
    PlayTracks {
        tracks: Vec<Track>,
        start: usize,
    },
    QueueAdd(Vec<Track>),
    QueueAddFirst(Track),
    QueueAddRandom(Track),
    QueueRemove(String),
    /// Takes every song to come out of the queue.
    QueueClear,
    TrackReady {
        track: Box<Track>,
        source: SourceSlot,
    },
    LocalPathReady {
        track: Box<Track>,
        path: PathBuf,
    },
    /// The song after the current one is ready to begin over its end.
    NextSongOpened {
        id: String,
        result: Result<(), String>,
        source: SourceSlot,
    },
    SetTransition(am_config::Transition),
    /// AutoMix listened to two songs and chose how to pass from the one to the
    /// other.
    MixChosen {
        from: String,
        id: String,
        result: Result<(), String>,
        choice: transition::ChoiceSlot,
    },
    /// The mix of the current song with the next one is ready, or failed.
    MixMade {
        from: String,
        id: String,
        result: Result<(), String>,
        mix: transition::MixSlot,
    },
    /// Seconds two songs overlap.
    SetFade(f32),
    SetMixLength(am_config::MixLength),
    TrackFailed {
        track: Box<Track>,
        error: String,
    },
    TogglePlay,
    Pause,
    Next,
    Previous,
    Seek(f32),
    SeekReleased,
    SetVolume(f32),
    SetVolumeStep(f32),
    ToggleSlowNetwork,
    ToggleShuffle,
    PlayShuffled(Vec<Track>),
    CycleRepeat,
    /// Similar songs after the end of the queue.
    ToggleAutoplay,
    ToggleLineSyncedKaraoke,
    /// Moves an upcoming song; both places count from the next one.
    MoveQueued {
        from: usize,
        to: usize,
    },
    SetAppearance(Appearance),
    /// Size of everything in the window: 1 is the usual one.
    SetScale(f32),
    LoadDevices,
    DevicesLoaded(Result<Vec<DeviceInfo>, String>),
    SelectDevice(Option<String>),
    ToggleBitPerfect,
    /// The outputs of the mode just chosen, with the key and the name of the one in use.
    OutputsChanged {
        mode: am_output::OpenMode,
        key: Option<String>,
        name: Option<String>,
        result: Result<Vec<DeviceInfo>, String>,
    },
    LoadLyrics(String),
    LyricsLoaded {
        id: String,
        result: Result<LoadedLyrics, String>,
    },
    Tick,
    WindowResized(f32, f32),
    RestoreSession,
    Engine(Event),
    ScrubberMoved(f32),
    SetFormat(am_core::AudioFormat),
    /// The song of now, open in the format just chosen.
    FormatOpened {
        id: String,
        format: am_core::AudioFormat,
        source: SourceSlot,
        error: Option<String>,
    },
    /// Whether the queue of the last time is there again at the next start.
    ToggleResume,
    /// Asks the system for a folder of songs to add.
    PickFolder,
    /// Looks for new songs in the folders already added.
    RescanFolders,
    MeasureStorage,
    StorageMeasured(Storage),
    ClearCovers,
    OpenLogs,
    ClearHistory,
    LoadListening,
    ListeningLoaded(Result<Listening, String>),
    Scanned(Result<String, String>),
    ImportFolder,
    FolderPicked(Option<PathBuf>),
    FolderChanged(String),
    PrefetchArtworks(Vec<Artwork>),
    ArtworkLoaded {
        url: String,
        bytes: Vec<u8>,
    },
    ArtworksLoaded(Vec<(String, Vec<u8>)>),
    /// The interface freed these images; they can be loaded again.
    ArtworksEvicted(Vec<String>),
    /// Downloads the animated cover of a song into the slot.
    LoadMotion(String, MotionSlot),
    /// The music video of a song, or its animated cover when it has none.
    LoadClip(String, MotionSlot),
    /// The animated cover of a card: its key and the width wanted.
    LoadCardMotion(String, u32, MotionSlot),
    /// The upright version of the cover behind this key, for the lyrics.
    LoadTallCover(String),
    /// `None` when there was no answer.
    TallCoverLoaded(String, Option<am_applemusic::motion::TallCover>),
    /// The large version of one cover.
    LoadArtwork(Artwork),
    OpenAccount,
    /// Continue into the local library without connecting an account.
    SkipSignIn,
    LoginEmailChanged(String),
    LoginPasswordChanged(String),
    LoginCodeChanged(String),
    LoginSubmit,
    LoginStarted(Result<am_auth::Outcome, String>),
    LoginCodeSubmit,
    /// Asks for the verification code by SMS.
    LoginSendSms,
    /// Goes back from the verification code to the email and password.
    LoginCancelled,
    /// Language asked to the Apple Music catalog.
    SetLanguage(String),
    ConnectAccount,
    AccountConnected(Box<ConnectedAccount>),
    DisconnectAccount,
    KeysPressed(Vec<String>),
    DismissStatus,
    LoadCollections,
    CollectionsLoaded(Result<Box<Collections>, String>),
    /// Result of the best-effort MusicKit recent-played telemetry write.
    /// Whether Apple was told of a play, and so has a new "recent" shelf.
    PlayActivitySent(Result<bool, String>),
    ToggleFavourite(Box<Track>),
    /// Apple refused the change: the songs taken out of its favourites, and why.
    FavouriteFailed(Vec<Track>, String),
    OpenArtist(String),
    /// The artist clicked on a track row: looked up by the song id.
    OpenTrackArtist {
        id: String,
        name: String,
    },
    /// The album of an Apple song whose links are not known yet.
    OpenTrackAlbum(String),
    AlbumNotFound(Option<String>),
    NewPlaylist(NewPlaylistMessage),
    PlaylistCover(CoverMessage),
    SetPlaylistSort(String, playlist_view::PlaylistSort),
    SetPlayerStyle(am_config::PlayerStyle),
    /// Jumps to a place of the queue, which stays as it is.
    PlayQueued(usize),
    CreatePlaylist,
    /// A playlist was created locally: `(row id, name, result of the creation
    /// on Apple's servers)`. The cloud result is the new playlist id or the
    /// error; a cloud failure does not undo the local playlist.
    PlaylistCreated(Result<CreatedPlaylist, String>),
    AddToPlaylist {
        playlist: i64,
        track: Box<Track>,
        front: bool,
    },
    /// A local playlist mutation has been saved. The collections are loaded
    /// first; the cloud reconciliation starts only after a successful write.
    LocalPlaylistChanged {
        playlist: i64,
        collections: Result<Box<Collections>, String>,
        upload_id: Option<String>,
    },
    /// Reconciles a local playlist with its linked Apple playlist. Uploading
    /// missing local tracks is limited to the explicit add/random operations.
    SyncLocalPlaylist {
        playlist: i64,
        upload_id: Option<String>,
    },
    LocalPlaylistSynced {
        playlist: i64,
        result: Result<bool, String>,
    },
    /// Uploads a local track's file into the cloud library and, when the
    /// upload lands, adds it to the account playlist named here.
    UploadToCloudThenAdd {
        playlist: Option<String>,
        track: Box<Track>,
        front: bool,
        random: bool,
    },
    TrackUploadFinished {
        id: String,
        playlist: Option<String>,
        track: Box<Track>,
        front: bool,
        random: bool,
        result: Result<(), String>,
    },
    PlaylistEdit(playlist_edit::PlaylistEdit),
}

#[derive(Debug, Clone, Default)]
pub struct LoadedLyrics {
    pub lines: Vec<am_applemusic::lyrics::LyricLine>,
    pub provider: Option<String>,
}

/// Payload of a successful sign-in.
#[derive(Debug, Clone)]
pub struct ConnectedAccount {
    pub client: Option<Arc<am_applemusic::AppleClient>>,
    pub storefront: String,
    pub failure: Option<String>,
}

impl ConnectedAccount {
    fn failed(reason: String) -> Self {
        Self {
            client: None,
            storefront: String::new(),
            failure: Some(reason),
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct LibrarySnapshot {
    /// The rows currently shown. It contains the local rows plus cloud rows
    /// that do not have a local twin.
    pub tracks: Vec<Track>,
    /// The device-local rows, retained separately during cloud refreshes.
    pub local_tracks: Vec<Track>,
    /// The last successfully read Apple account library.
    pub account_tracks: Vec<Track>,
    pub albums: Vec<Album>,
    pub artists: Vec<am_core::Artist>,
    pub playlists: Vec<Playlist>,
    pub local_folders: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct AccountPlaylistSnapshot {
    pub id: String,
    pub result: Result<(am_core::Playlist, Vec<Track>, Option<String>), String>,
}

#[derive(Debug, Clone)]
pub struct AccountSyncSnapshot {
    pub playlists: Vec<am_core::Playlist>,
    /// `Err` means that both pin readers failed; it must not erase the pins
    /// already shown while the network is unavailable.
    pub pins: Result<Vec<(String, Option<String>)>, String>,
    /// Library-song pins, refreshed with the same interval as playlist pins.
    pub song_pins: Option<Result<Vec<String>, String>>,
    /// Requested only on library screens, so a background playlist refresh
    /// does not download the whole cloud library.
    pub library: Option<Result<Vec<Track>, String>>,
    /// Apple's favourite songs, requested only on the favourites screen.
    pub favourites: Option<Result<am_catalog::AppleFavourites, String>>,
    pub open_playlist: Option<AccountPlaylistSnapshot>,
    /// Incremented by a local edit after this request started. A stale open
    /// playlist snapshot must not undo that edit.
    pub open_playlist_edit_generation: u64,
}

/// Failed tracks skipped in a row before playback stops.
const MAX_CONSECUTIVE_SKIPS: u32 = 3;
const MAX_HISTORY: usize = 32;
const ACCOUNT_SYNC_INTERVAL: Duration = Duration::from_secs(5);
const PINS_SYNC_INTERVAL: Duration = Duration::from_secs(30);
/// While the DAAP change listener works, the account is downloaded again only
/// when Apple reports a change; this is just a safety net.
const WATCHED_SYNC_SAFETY_INTERVAL: Duration = Duration::from_secs(180);
/// Pause before the change listener reconnects after a failure.
const WATCH_RETRY_DELAY: Duration = Duration::from_secs(60);

/// Pause before trying again while the app is closed off for lack of a library.
const LINK_RETRY_DELAY: Duration = Duration::from_secs(15);
/// How many times an overloaded library is tried before the app closes: more
/// than a minute.
const LINK_TRIES: u32 = 9;
/// Longest wait for the first connection, and for a later step of the listener.
const LINK_TIMEOUT: Duration = Duration::from_secs(45);
const WATCH_TIMEOUT: Duration = Duration::from_secs(90);

/// Whether the account's library answers over DAAP. The app needs it: without
/// it only the sign-in or a page to try again is shown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum LibraryLink {
    /// Not known yet: the first connection is under way.
    #[default]
    Checking,
    Ready,
    /// Apple refuses the saved credentials: only the user can help.
    SignInNeeded,
    /// Apple's servers are overloaded, as they can be right after a sign-in.
    /// The app opens anyway while it is tried again: so many times until now.
    Delayed(u32),
    /// It has not answered since the app started.
    Unreachable,
}

impl LibraryLink {
    pub(crate) fn blocked(self) -> bool {
        matches!(self, Self::SignInNeeded | Self::Unreachable)
    }

    /// The state after a failed connection. A library that has answered once
    /// may drop for a while without closing the app.
    fn failed(self, needs_sign_in: bool, busy: bool) -> Self {
        match self {
            _ if needs_sign_in => Self::SignInNeeded,
            Self::Ready => Self::Ready,
            Self::Checking if busy => Self::Delayed(1),
            Self::Delayed(tries) if busy && tries < LINK_TRIES => Self::Delayed(tries + 1),
            _ => Self::Unreachable,
        }
    }
}

/// Why a step of the change listener failed.
struct WatchFailure {
    reason: String,
    needs_sign_in: bool,
    busy: bool,
}

/// Hands the change listener (not `Clone`) from a background task back to the
/// app through a `Message`.
#[derive(Clone)]
pub struct WatchHandoff(Arc<parking_lot::Mutex<Option<Watched>>>);

/// The listener and what it heard.
type Watched = (
    am_cloudsync::daap::DaapWatcher,
    Result<am_cloudsync::daap::WatchOutcome, WatchFailure>,
);

/// Ids of the pinned playlists in pin order, as Apple's servers save them.
type Pins = Vec<(String, Option<String>)>;

impl std::fmt::Debug for WatchHandoff {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WatchHandoff")
    }
}

/// State of a local track whose file is being loaded in the cloud library.
#[derive(Debug, Clone, Copy)]
enum UploadPhase {
    /// The Genius Fiber conversation is running.
    Running,
    /// The server took the track in; the checkmark stays a few seconds.
    Done(std::time::Instant),
}

/// A toast waiting for the next rust-glass frame.
pub(crate) type Notification = (Option<Icon>, String);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum ContinuationSource {
    Station,
    Local,
    Daap,
    Playlist {
        personal: bool,
    },
    /// Songs like the one in `next`, until Apple says which station has them.
    Similar,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StationPlayback {
    id: String,
    #[serde(default)]
    hash: Option<String>,
    next: Option<String>,
    generation: u64,
    loading: bool,
    ready: bool,
    play_when_loaded: bool,
    source: ContinuationSource,
    /// Last playlist page returned, used to stop a repeated pagination link.
    last_page_ids: Option<Vec<String>>,
    /// Songs of the queue that Apple chose to go on with, not the user.
    #[serde(default)]
    similar: Vec<String>,
    /// The song those are like: the next ones are looked for from it again.
    #[serde(default)]
    seed: Option<String>,
}

#[derive(Debug, Clone)]
struct PlaylistContinuation {
    id: String,
    next: String,
    personal: bool,
    last_page_ids: Vec<String>,
}

/// Apple's generated radio stations are localized as “Stazione di …” or
/// “Station of …”. They can be playlist resources even though their track
/// list is open-ended.
pub(crate) fn is_generated_station_title(title: &str) -> bool {
    let title = title.trim().to_lowercase();
    title.starts_with("stazione")
        || title.starts_with("station of ")
        || title.starts_with("station ")
}

#[derive(Debug, Clone)]
struct PendingRestore {
    track_id: String,
    position_ms: u64,
    transport: session::SessionTransport,
    /// True while a source/load request is in flight. A missing Apple client
    /// resets this so a later successful login can retry the restore.
    started: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct PlaylistDownloadState {
    pub playlist: String,
    pub generation: u64,
    pub title: String,
    pub loading: bool,
    pub completed: usize,
    pub total: usize,
    pub current: Option<String>,
    pub bytes: u64,
    pub total_bytes: Option<u64>,
}

pub struct App {
    home: home::Home,
    stations: Vec<stations::StationDefinition>,
    station_create_pending: bool,
    station_native_loading: bool,
    station_delete_pending: HashSet<String>,
    artists: artist::Artists,
    /// The upright covers known so far; `None` while one is on its way.
    tall_covers: HashMap<String, Option<am_applemusic::motion::TallCover>>,
    services: Arc<Services>,
    downloads: am_catalog::DownloadManager,
    /// The registry is the single source of truth for persistent download state.
    download_records: Vec<am_db::DownloadRecord>,
    /// Incremented for every registry request so stale responses are ignored.
    download_load_generation: u64,
    /// Track metadata already stored by the collections `track_meta:` cache.
    download_metadata: HashMap<String, Track>,
    /// The playlists and albums the downloads came with, the last one first.
    download_groups: Vec<DownloadGroup>,
    downloads_matched: bool,
    download_groups_asked: bool,
    video: video::VideoState,
    /// The song the link of the open album was about.
    linked_song: Option<String>,
    upcoming_song: Option<transition::Upcoming>,
    /// How long the end of a song and the beginning of the next have been heard
    /// together.
    mixing: Option<Duration>,
    /// The last mix made.
    mix: Option<am_audio::Mix>,
    heard: transition::Heard,
    /// Ephemeral byte counters for single-track downloads.
    download_progress: HashMap<String, (u64, Option<u64>)>,
    download_pending: HashSet<String>,
    /// Removals are separate from downloads: they must not show a download
    /// spinner or make an ephemeral download row appear.
    download_removing: HashSet<String>,
    playlist_download: Option<PlaylistDownloadState>,
    playlist_download_generation: u64,
    screen: Screen,
    history: Vec<Screen>,
    search: String,
    results: Option<SearchResults>,
    search_state: search::SearchState,
    playlists: Vec<am_core::Playlist>,
    /// The account playlists pinned to the top, in pin order: each entry is
    /// the playlist id and the pin's positionUUID, used to move it.
    pinned_playlists: Vec<(String, Option<String>)>,
    /// Library songs the account has pinned.
    pinned_songs: std::collections::HashSet<String>,
    /// Song pin toggles still waiting for Apple's response.
    song_pin_pending: std::collections::HashSet<String>,
    /// What the Properties window asked for, until it takes it.
    properties_loaded: Option<track_menu::PropertiesData>,
    /// The lyrics of Apple Music for the Properties window of a song.
    properties_lyrics: Option<(String, String)>,
    /// The cover just chosen in the Properties window of a song.
    properties_picture: Option<(String, Result<String, String>)>,
    /// What was changed there since the app started.
    track_edits: Vec<track_edits::TrackEdit>,
    /// Playlist to start once its page is loaded, and whether shuffled.
    play_after_load: Option<(String, bool)>,
    account_sync_running: bool,
    account_sync_generation: u64,
    last_account_sync: Option<std::time::Instant>,
    /// When the pin list was last downloaded: it needs a full DAAP session.
    last_pins_sync: Option<std::time::Instant>,
    /// Listens for library changes made by other clients (DAAP long-poll).
    daap_watcher: Option<am_cloudsync::daap::DaapWatcher>,
    daap_watch_running: bool,
    /// The listener answered correctly the last time: periodic polling is off.
    daap_watch_healthy: bool,
    daap_watch_retry_at: Option<std::time::Instant>,
    /// Grows when the account changes: older answers no longer count.
    daap_watch_generation: u64,
    pub(crate) library_link: LibraryLink,
    /// The fonts have just arrived, for the window to take up.
    pub(crate) fonts_arrived: bool,
    /// A font file just added, to be chosen for the emoji or for the text.
    pub(crate) font_picked: Option<(bool, PathBuf)>,
    /// Playlists the DAAP delta reported as changed: the next sync refreshes
    /// only those instead of the whole account.
    pending_changed_playlists: Option<Vec<String>>,
    /// A change without a usable delta is waiting: the next sync is complete.
    pending_full_sync: bool,
    /// Whether the last account snapshot changed data visible in the interface.
    account_sync_changed: bool,
    /// Playlist with a pin, unpin or move operation still running.
    pin_pending: HashSet<String>,
    library: LibrarySnapshot,
    /// Deduplicated Spotify tracks from Liked Songs and every saved playlist.
    spotify_songs: Vec<Track>,
    spotify_songs_loading: bool,
    spotify_songs_error: Option<String>,
    spotify_songs_generation: u64,
    detail_tracks: Vec<Track>,
    detail_title: String,
    /// The open album: artist, formats and the facts of its page.
    detail_album: Option<Album>,
    /// Albums and playlists added to the library in this session.
    library_added: HashSet<String>,
    /// Catalog ids behind the names of the current track.
    track_links: HashMap<String, am_applemusic::client::SongLinks>,
    /// The picture of the account; the outer `None` until Apple has answered.
    profile: Option<am_applemusic::AccountProfile>,
    detail_loading: bool,
    /// Size of the open playlist as Apple reports it, before every track is here.
    detail_total: Option<u32>,
    /// Following page of the open playlist, when Apple provides one.
    detail_next: Option<String>,
    /// Whether this playlist was opened from a Home card.
    detail_from_home: bool,
    /// Playlist whose tracks `detail_tracks` holds, on screen or not.
    detail_owner: Option<String>,
    /// Changes when the list is replaced, so older page requests are dropped.
    detail_generation: u64,
    /// Invalidates an in-flight account snapshot after a local playlist edit.
    playlist_edit_generation: u64,
    /// Number of account playlist edits still waiting for their result.
    playlist_edit_pending: usize,
    /// The open playlist: description and the facts under its tracks.
    detail_playlist: Option<am_core::Playlist>,
    queue: Vec<Track>,
    queue_index: usize,
    /// The station whose next page should be requested when its queue ends.
    station: Option<StationPlayback>,
    /// Album or playlist the queue was started from.
    pub(crate) queue_source: Option<String>,
    /// Where the songs added from this computer go: here, or also on the
    /// account. The last choice is proposed again.
    pub(crate) add_only_here: bool,
    /// The songs of this computer that the account has too.
    shared_songs: std::collections::HashSet<String>,
    station_generation: u64,
    /// Logical client size used when the next window is created.
    window_size: Option<(f32, f32)>,
    /// Restores the saved position only for the track that requested it.
    pending_restore: Option<PendingRestore>,
    /// The first session restore waits for the offline registry.
    startup_restore_pending: bool,
    /// A non-playing restored track must not advance the queue on its first
    /// late TrackEnded event.
    suppress_track_end: bool,
    session_saved: Option<session::SessionState>,
    last_session_save: Option<std::time::Instant>,
    /// Failed tracks skipped since one last played to its end or was chosen by hand.
    skipped: u32,
    now: Option<Track>,
    pub(crate) sound: song_sound::SongSound,
    /// Start timestamp and container of the current remote play activity.
    activity_started_at_ms: Option<u64>,
    activity_container: Option<am_applemusic::activity::ActivityContainer>,
    transport: Transport,
    position_ms: u64,
    duration_ms: Option<u64>,
    scrubbing: Option<f32>,
    volume: f32,
    /// The volume before the sound was turned off.
    unmuted: f32,
    debug: bool,
    stats: Option<LiveStats>,
    shuffle: bool,
    /// The queue in its own order, while shuffle is on.
    unshuffled: Option<Vec<Track>>,
    repeat: Repeat,
    /// The song of now was gone back to: the player turns the other way.
    pub(crate) turned_back: bool,
    turning_back: bool,
    dark: bool,
    /// When the theme of the system was last looked up.
    theme_checked: Instant,
    path: PathReport,
    devices: Vec<DeviceInfo>,
    lyrics: Vec<am_applemusic::lyrics::LyricLine>,
    lyrics_provider: Option<String>,
    lyrics_error: Option<String>,
    /// The current provider lookup answered with no lyrics.
    lyrics_missing: bool,
    /// Addresses whose image the interface already holds.
    artwork_loaded: HashSet<String>,
    recently_added: Vec<Track>,
    artwork_pending: HashSet<String>,
    detail_artwork: Option<Artwork>,
    status: Option<String>,
    error: Option<String>,
    /// Toast notifications waiting for the next rust-glass frame.
    notifications: Vec<Notification>,
    progress: Option<(u64, Option<u64>)>,
    cookie_input: String,
    login_email: String,
    login_password: String,
    login_code: String,
    pending_2fa: Option<am_auth::PendingTwoFactor>,
    /// Store session returned by the password sign-in, persisted with the catalog session.
    pending_store: Option<am_auth::store::StoreSession>,
    pending_store_windows: Option<am_auth::store::StoreSession>,
    account_busy: bool,
    spotify_device_code: Option<am_catalog::SpotifyDeviceCode>,
    spotify_login_generation: u64,
    spotify_login_cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    spotify_account: Option<am_catalog::SpotifyAccountInfo>,
    spotify_account_error: Option<String>,
    spotify_account_loading: bool,
    spotify_account_generation: u64,
    account_note: Option<String>,
    folder_input: String,
    /// Measured tier per track id, filled in the background after a search.
    quality_hint: HashMap<String, QualityTier>,
    /// Quality measured from the actual local audio file. Local rows do not
    /// use the catalog's advertised badge until this probe has completed.
    local_quality: HashMap<String, QualityTier>,
    local_quality_pending: HashSet<String>,
    favourites: Vec<Track>,
    /// Favourites stored in this device's database, kept separate from the
    /// account ratings so a cloud refresh cannot delete local rows.
    local_favourites: Vec<Track>,
    /// Last successfully read Apple ratings; `None` means not loaded yet.
    account_favourites: Option<Vec<Track>>,
    favourite_ids: HashSet<String>,
    /// Recently played tracks, newest first.
    played: Vec<Track>,
    local_playlists: Vec<am_db::Playlist>,
    /// Local tracks on their way to (or just arrived in) the cloud library.
    uploads: std::collections::HashMap<String, UploadPhase>,
    /// ID of tracks whose removal from the library is still running.
    removal_pending: HashSet<String>,
    local_covers: HashMap<i64, Artwork>,
    local_editor: local_editor::LocalEditor,
    pub(crate) new_playlist: NewPlaylist,
    /// Room taken on the disk, once measured.
    pub(crate) storage: Option<Storage>,
    pub(crate) listening: Option<Listening>,
    /// What `config.toml` last received, to write it only when a setting changes.
    saved_config: String,
    updater: update::Updater,
}

impl App {
    pub fn new(services: Arc<Services>) -> (Self, Task<Message>) {
        let config = services.config.lock().clone();
        lang::set(config.ui.language.as_deref().unwrap_or(lang::DEFAULT));
        let session = session::load(&services.paths.data_dir);
        let (stations, station_error) = match stations::load(&services.paths.data_dir) {
            Ok(stations) => (stations, None),
            Err(error) => {
                tracing::warn!(%error, "the stations can't be read");
                (Vec::new(), Some(fill("Stations not read: {0}", &[&error])))
            }
        };
        let resume = config.audio.resume_last_queue;
        // Opening the client must never autoplay: keep the saved position and
        // queue, but restore the current track in Paused state.
        let startup_transport = session::SessionTransport::Paused;
        let pending_restore = if resume {
            session.current_track.as_ref().map(|track| PendingRestore {
                track_id: track.id.0.clone(),
                position_ms: session.position_ms,
                transport: startup_transport,
                started: false,
            })
        } else {
            None
        };
        let covers = services.paths.artwork_cache.clone();
        std::thread::spawn(move || artwork_disk::prune(&covers, artwork_disk::LIMIT));
        // The queue can outlive the process. Keep its open-ended source too,
        // otherwise a restored station queue stops at its last saved track.
        let restored_station = if resume {
            session.station.clone().and_then(|mut station| {
                if session.queue.is_empty() || station.id.is_empty() {
                    return None;
                }
                station.generation = 1;
                station.loading = false;
                station.ready = true;
                station.play_when_loaded = false;
                if matches!(&station.source, ContinuationSource::Station) {
                    // MusicKit's next-tracks action is stateful; its response
                    // link can be identical for every batch.
                    station.next = Some(format!("/v1/me/stations/next-tracks/{}", station.id));
                } else if matches!(&station.source, ContinuationSource::Local) {
                    if !stations
                        .iter()
                        .any(|definition| definition.id.as_str() == station.id.as_str())
                    {
                        return None;
                    }
                    if station.next.is_none() {
                        station.next = Some(crate::stations::initial_local_cursor());
                    }
                } else if station.next.is_none() {
                    return None;
                }
                Some(station)
            })
        } else {
            None
        };
        let station_generation = if restored_station.is_some() { 1 } else { 0 };
        let downloads = services.catalog.downloads(services.paths.downloads_dir());
        let initial_library_link = if services.catalog.has_spotify() {
            LibraryLink::Ready
        } else {
            LibraryLink::default()
        };
        let app = Self {
            home: Default::default(),
            stations,
            station_create_pending: false,
            station_native_loading: false,
            station_delete_pending: HashSet::new(),
            artists: Default::default(),
            tall_covers: HashMap::new(),
            services,
            downloads,
            download_records: Vec::new(),
            download_load_generation: 0,
            download_metadata: HashMap::new(),
            download_groups: Vec::new(),
            // Known once the groups are read.
            downloads_matched: true,
            download_groups_asked: false,
            mixing: None,
            mix: None,
            heard: Default::default(),
            video: Default::default(),
            sound: Default::default(),
            linked_song: None,
            upcoming_song: None,
            download_progress: HashMap::new(),
            download_pending: HashSet::new(),
            download_removing: HashSet::new(),
            playlist_download: None,
            playlist_download_generation: 0,
            screen: session.screen.clone(),
            history: Vec::new(),
            search: String::new(),
            results: None,
            search_state: Default::default(),
            playlists: Vec::new(),
            pinned_playlists: Vec::new(),
            pinned_songs: Default::default(),
            song_pin_pending: std::collections::HashSet::new(),
            properties_loaded: None,
            properties_lyrics: None,
            properties_picture: None,
            track_edits: Vec::new(),
            play_after_load: None,
            account_sync_running: false,
            account_sync_generation: 0,
            last_account_sync: None,
            last_pins_sync: None,
            daap_watcher: Some(am_cloudsync::daap::DaapWatcher::new()),
            daap_watch_running: false,
            daap_watch_healthy: false,
            daap_watch_retry_at: None,
            daap_watch_generation: 0,
            library_link: initial_library_link,
            fonts_arrived: false,
            font_picked: None,
            pending_changed_playlists: None,
            pending_full_sync: false,
            account_sync_changed: false,
            pin_pending: HashSet::new(),
            library: LibrarySnapshot::default(),
            spotify_songs: Vec::new(),
            spotify_songs_loading: false,
            spotify_songs_error: None,
            spotify_songs_generation: 0,
            detail_tracks: Vec::new(),
            detail_title: String::new(),
            detail_album: None,
            library_added: HashSet::new(),
            track_links: HashMap::new(),
            profile: None,
            detail_loading: false,
            detail_total: None,
            detail_next: None,
            detail_from_home: false,
            detail_owner: None,
            detail_generation: 0,
            playlist_edit_generation: 0,
            playlist_edit_pending: 0,
            detail_playlist: None,
            queue: if resume {
                session.queue.clone()
            } else {
                Vec::new()
            },
            queue_index: if resume { session.queue_index } else { 0 },
            station: restored_station,
            queue_source: session.queue_source.clone().filter(|_| resume),
            add_only_here: session.add_only_here,
            shared_songs: std::collections::HashSet::new(),
            station_generation,
            window_size: session.window_size,
            pending_restore,
            startup_restore_pending: true,
            suppress_track_end: false,
            session_saved: Some(session.clone()),
            last_session_save: None,
            skipped: 0,
            now: if resume {
                session.current_track.clone()
            } else {
                None
            },
            activity_started_at_ms: None,
            activity_container: None,
            transport: if resume && session.current_track.is_some() {
                startup_transport.into()
            } else if resume {
                session.transport.into()
            } else {
                Transport::Idle
            },
            position_ms: if resume { session.position_ms } else { 0 },
            duration_ms: if resume {
                session
                    .current_track
                    .as_ref()
                    .and_then(|track| track.duration_ms)
            } else {
                None
            },
            scrubbing: None,
            volume: config.audio.volume,
            unmuted: config.audio.volume,
            debug: config.ui.debug,
            stats: None,
            shuffle: if resume { session.shuffle } else { false },
            unshuffled: if resume {
                session.unshuffled.clone()
            } else {
                None
            },
            repeat: if resume { session.repeat } else { Repeat::Off },
            turned_back: false,
            turning_back: false,
            dark: system_theme::prefers_dark()
                .filter(|_| config.ui.follow_system_theme)
                .unwrap_or(config.ui.dark),
            theme_checked: Instant::now(),
            path: PathReport::empty(),
            devices: Vec::new(),
            lyrics: Vec::new(),
            lyrics_provider: None,
            lyrics_error: None,
            lyrics_missing: false,
            artwork_loaded: HashSet::new(),
            recently_added: Vec::new(),
            artwork_pending: HashSet::new(),
            detail_artwork: None,
            status: None,
            error: station_error,
            notifications: Vec::new(),
            progress: None,
            cookie_input: String::new(),
            login_email: String::new(),
            login_password: String::new(),
            login_code: String::new(),
            pending_2fa: None,
            pending_store: None,
            pending_store_windows: None,
            account_busy: false,
            spotify_device_code: None,
            spotify_login_generation: 0,
            spotify_login_cancel: None,
            spotify_account: None,
            spotify_account_error: None,
            spotify_account_loading: false,
            spotify_account_generation: 0,
            account_note: None,
            folder_input: String::new(),
            quality_hint: HashMap::new(),
            local_quality: HashMap::new(),
            local_quality_pending: HashSet::new(),
            favourites: Vec::new(),
            local_favourites: Vec::new(),
            account_favourites: None,
            favourite_ids: HashSet::new(),
            played: Vec::new(),
            local_playlists: Vec::new(),
            removal_pending: HashSet::new(),
            uploads: std::collections::HashMap::new(),
            local_covers: HashMap::new(),
            local_editor: Default::default(),
            new_playlist: NewPlaylist::default(),
            storage: None,
            listening: None,
            updater: Default::default(),
            saved_config: format!("{config:?}"),
        };
        let saved = app.load_song_sound();
        let spotify_songs =
            if matches!(&app.screen, Screen::Songs) && app.services.catalog.has_spotify() {
                Task::done(Message::LoadSpotifySongs)
            } else {
                Task::none()
            };
        (
            app,
            Task::batch([
                saved,
                Task::done(Message::RefreshLibrary),
                Task::done(Message::LoadDownloads),
                Task::done(Message::LoadDevices),
                Task::done(Message::LoadAvatar),
                Task::done(Message::LoadHome),
                Task::done(Message::LoadPlaylists),
                Task::done(Message::LoadNativeStations),
                spotify_songs,
            ]),
        )
    }

    /// Writes the settings to disk as soon as they differ from the last write.
    /// Runs on every tick, so dragging a slider costs one write per tick at most.
    pub(crate) fn save_config_if_changed(&mut self) {
        let config = self.services.config.lock().clone();
        let snapshot = format!("{config:?}");
        if snapshot == self.saved_config {
            return;
        }
        // Recorded even on failure, so one bad write is not retried every tick.
        self.saved_config = snapshot;
        let path = &self.services.paths.config_file;
        // A file that does not parse was loaded as defaults: keep a copy of it.
        if path.exists() && am_config::Config::load_strict(path).is_err() {
            if let Err(error) = std::fs::copy(path, path.with_extension("toml.bak")) {
                self.error = Some(fill("Settings not saved: {0}", &[&error]));
                return;
            }
        }
        if let Err(error) = config.save(path) {
            self.error = Some(fill("Settings not saved: {0}", &[&error]));
        }
    }

    fn session_state(&self) -> session::SessionState {
        session::SessionState {
            window_size: self.window_size,
            screen: self.screen.clone(),
            queue: self.queue.clone(),
            queue_index: self.queue_index,
            current_track: self.now.clone(),
            position_ms: self.position_ms(),
            shuffle: self.shuffle,
            unshuffled: self.unshuffled.clone(),
            repeat: self.repeat,
            transport: self.transport.into(),
            station: self.station.clone(),
            queue_source: self.queue_source.clone(),
            add_only_here: self.add_only_here,
        }
    }

    /// Writes the complete interface state, including the final playback
    /// position. The volume remains in `config.toml`, where it was already
    /// persisted by `SetVolume`.
    pub(crate) fn save_session_state(&mut self) {
        let state = self.session_state().normalized();
        self.last_session_save = Some(std::time::Instant::now());
        match session::save(&self.services.paths.data_dir, &state) {
            Ok(()) => self.session_saved = Some(state),
            Err(error) => {
                tracing::warn!(%error, "saving the UI state failed");
                self.error = Some(fill("Window state not saved: {0}", &[&error]));
            }
        }
    }

    /// Avoids a disk write on every engine position event. The close path
    /// calls `save_session_state` directly and therefore never loses the last
    /// few milliseconds.
    pub(crate) fn save_session_state_if_changed(&mut self) {
        if self
            .last_session_save
            .is_some_and(|last| last.elapsed() < Duration::from_secs(2))
        {
            return;
        }
        let state = self.session_state().normalized();
        if self.session_saved.as_ref() == Some(&state) {
            return;
        }
        self.last_session_save = Some(std::time::Instant::now());
        match session::save(&self.services.paths.data_dir, &state) {
            Ok(()) => self.session_saved = Some(state),
            Err(error) => {
                tracing::warn!(%error, "periodic saving of the UI state failed")
            }
        }
    }

    fn navigate(&mut self, screen: Screen) -> Task<Message> {
        if self.screen == screen {
            // Re-selecting the current route must not duplicate requests.
            return Task::none();
        }
        if Self::is_detail_screen(&self.screen) && !Self::is_detail_screen(&screen) {
            self.invalidate_detail();
        }
        self.history.push(self.screen.clone());
        if self.history.len() > MAX_HISTORY {
            let excess = self.history.len() - MAX_HISTORY;
            self.history.drain(..excess);
        }
        self.screen = screen.clone();
        self.load_screen(&screen)
    }

    fn load_screen(&mut self, screen: &Screen) -> Task<Message> {
        match screen {
            Screen::Home => Task::batch([
                Task::done(Message::LoadAvatar),
                Task::done(Message::LoadPlaylists),
                Task::done(Message::LoadHome),
            ]),
            Screen::Browse => self.load_browse(),
            Screen::Radio => self.load_radio(),
            Screen::Library
            | Screen::RecentlyAdded
            | Screen::Albums
            | Screen::Artists
            | Screen::LocalSongs => Task::batch([
                Task::done(Message::RefreshLibrary),
                Task::done(Message::SyncAccount),
            ]),
            Screen::Songs if self.services.catalog.has_spotify() => {
                Task::done(Message::LoadSpotifySongs)
            }
            Screen::Songs => Task::batch([
                Task::done(Message::RefreshLibrary),
                Task::done(Message::SyncAccount),
            ]),
            Screen::Favourites => Task::batch([
                Task::done(Message::LoadCollections),
                Task::done(Message::SyncAccount),
            ]),
            Screen::History => Task::done(Message::LoadCollections),
            Screen::Playlists => Task::batch([
                Task::done(Message::LoadCollections),
                Task::done(Message::LoadPlaylists),
            ]),
            Screen::Downloaded | Screen::DownloadedGroup(_) if self.config().ui.skip_sign_in => {
                Task::done(Message::RefreshLibrary)
            }
            Screen::Downloaded | Screen::DownloadedGroup(_) => Task::done(Message::LoadDownloads),
            Screen::Stations => Task::done(Message::LoadNativeStations),
            Screen::Settings => Task::batch([
                Task::done(Message::LoadDevices),
                Task::done(Message::LoadDownloads),
                Task::done(Message::MeasureStorage),
            ]),
            Screen::Account => Task::batch([
                Task::done(Message::LoadAvatar),
                Task::done(Message::LoadCollections),
                Task::done(Message::LoadListening),
                Task::done(Message::LoadSpotifyAccount),
            ]),
            Screen::NewPlaylist => Task::done(Message::LoadCollections),
            Screen::Search => Task::done(Message::Search(search::SearchMsg::LoadCategories)),
            _ => Task::none(),
        }
    }

    /// Reopens the saved page without adding a spurious Back entry.
    fn restore_screen(&mut self) -> Task<Message> {
        match self.screen.clone() {
            Screen::Album(id) => Task::done(Message::OpenAlbum(id)),
            Screen::Playlist(id) => Task::done(Message::OpenPlaylist(id)),
            Screen::Artist(name) => self.open_artist_route(name),
            // The other pages are already loaded by the startup tasks. Browse
            // and Search are the only ones that need an additional request.
            Screen::Browse => self.load_browse(),
            Screen::Radio => self.load_radio(),
            Screen::Search => Task::done(Message::Search(search::SearchMsg::LoadCategories)),
            Screen::Downloaded | Screen::DownloadedGroup(_) => Task::done(Message::LoadDownloads),
            _ => Task::none(),
        }
    }

    fn back(&mut self) -> Task<Message> {
        let Some(previous) = self.history.pop() else {
            return Task::none();
        };
        if Self::is_detail_screen(&self.screen) && !Self::is_detail_screen(&previous) {
            self.invalidate_detail();
        }
        self.screen = previous.clone();
        match &previous {
            Screen::Album(id) => Task::done(Message::OpenAlbum(id.clone())),
            Screen::Playlist(id) => Task::done(Message::OpenPlaylist(id.clone())),
            Screen::Artist(name) => self.open_artist_route(name.clone()),
            _ => self.load_screen(&previous),
        }
    }

    fn is_detail_screen(screen: &Screen) -> bool {
        matches!(
            screen,
            Screen::Album(_) | Screen::Playlist(_) | Screen::Artist(_)
        )
    }

    /// Drops the detail working set when its route is left. Returning to the
    /// route loads a fresh page instead of retaining hidden pagination.
    fn invalidate_detail(&mut self) {
        self.detail_generation += 1;
        self.detail_owner = None;
        self.detail_tracks.clear();
        self.detail_playlist = None;
        self.detail_album = None;
        self.detail_artwork = None;
        self.detail_total = None;
        self.detail_next = None;
        self.detail_from_home = false;
        self.detail_loading = false;
    }

    /// Makes `owner` the playlist being loaded and drops older page requests.
    fn replace_detail(&mut self, owner: Option<String>) {
        if owner.is_none() {
            self.detail_next = None;
            self.detail_from_home = false;
        }
        self.detail_owner = owner;
        self.detail_generation += 1;
    }

    /// Two rows represent the same song when they have the same identity or
    /// the same metadata and a compatible duration. Local rows are inserted
    /// first, so the already available file wins over its cloud twin.
    fn same_song(left: &Track, right: &Track) -> bool {
        if left.id == right.id {
            return true;
        }
        let albums_match = left.album.is_empty()
            || right.album.is_empty()
            || left.album.to_lowercase() == right.album.to_lowercase();
        if left.title.to_lowercase() != right.title.to_lowercase()
            || left.artist.to_lowercase() != right.artist.to_lowercase()
            || !albums_match
        {
            return false;
        }
        match (left.duration_ms, right.duration_ms) {
            (Some(left), Some(right)) => left.abs_diff(right) <= 3_000,
            _ => true,
        }
    }

    /// Rebuilds the visible library without discarding either local or cloud
    /// rows. This is called after either source changes.
    fn rebuild_library_tracks(&mut self) {
        self.library.tracks =
            merge_library_tracks(&self.library.local_tracks, &self.library.account_tracks);
        self.shared_songs = shared_songs(&self.library.local_tracks, &self.library.account_tracks);
    }

    /// Combines device-local favourites with the latest Apple ratings. The
    /// ids of equivalent local/cloud twins are marked too, so the heart is
    /// consistent whichever row is being drawn.
    fn rebuild_favourites(&mut self) {
        let mut favourites = self.local_favourites.clone();
        if let Some(account) = &self.account_favourites {
            for track in account {
                if !favourites
                    .iter()
                    .any(|existing| Self::same_song(existing, track))
                {
                    favourites.push(track.clone());
                }
            }
        }
        let mut ids: HashSet<String> = favourites.iter().map(|track| track.id.0.clone()).collect();
        // Twins always share title and artist, so bucketing by those turns the
        // favourites x library comparison (millions of lower-casing pairs on a
        // big library) into a handful of comparisons per favourite.
        let key = |track: &Track| (track.title.to_lowercase(), track.artist.to_lowercase());
        let mut buckets: HashMap<(String, String), Vec<&Track>> = HashMap::new();
        for track in self.library.tracks.iter().chain(favourites.iter()) {
            buckets.entry(key(track)).or_default().push(track);
        }
        for favourite in &favourites {
            if let Some(candidates) = buckets.get(&key(favourite)) {
                for track in candidates {
                    if Self::same_song(favourite, track) {
                        ids.insert(track.id.0.clone());
                    }
                }
            }
        }
        self.favourite_ids = ids;
        self.favourites = favourites;
    }

    /// Starts the next step of the library change listener, if it is idle.
    fn start_daap_watch(&mut self) -> Option<Task<Message>> {
        if self.daap_watch_running
            || self.services.apple.read().is_none()
            || self.library_link == LibraryLink::SignInNeeded
        {
            return None;
        }
        if self
            .daap_watch_retry_at
            .is_some_and(|at| std::time::Instant::now() < at)
        {
            return None;
        }
        let watcher = self.daap_watcher.take()?;
        self.daap_watch_running = true;
        let data_dir = self.services.paths.data_dir.clone();
        let generation = self.daap_watch_generation;
        let limit = if self.library_link == LibraryLink::Ready {
            WATCH_TIMEOUT
        } else {
            LINK_TIMEOUT
        };
        Some(Task::perform(
            async move {
                let step = tokio::time::timeout(limit, watcher.step(&data_dir)).await;
                let (watcher, outcome) = match step {
                    Ok((watcher, outcome)) => (
                        watcher,
                        outcome.map_err(|error| WatchFailure {
                            reason: error.to_string(),
                            needs_sign_in: error.needs_sign_in(),
                            busy: error.is_busy(),
                        }),
                    ),
                    Err(_) => (
                        am_cloudsync::daap::DaapWatcher::new(),
                        Err(WatchFailure {
                            reason: tr("no answer in time").into(),
                            needs_sign_in: false,
                            busy: false,
                        }),
                    ),
                };
                WatchHandoff(Arc::new(parking_lot::Mutex::new(Some((watcher, outcome)))))
            },
            move |handoff| Message::DaapWatchStep {
                generation,
                handoff,
            },
        ))
    }

    /// Forgets what is known about the library: the account has changed.
    fn reset_library_link(&mut self) {
        self.daap_watch_generation += 1;
        self.daap_watcher = Some(am_cloudsync::daap::DaapWatcher::new());
        self.daap_watch_running = false;
        self.daap_watch_healthy = false;
        self.daap_watch_retry_at = None;
        self.library_link = LibraryLink::Checking;
    }

    fn start_account_sync(&mut self) -> Option<Task<Message>> {
        if self.account_sync_running
            || self.services.apple.read().is_none()
            || self.library_link.blocked()
        {
            return None;
        }
        self.account_sync_running = true;
        self.account_sync_generation += 1;
        let generation = self.account_sync_generation;
        let catalog = self.services.catalog.clone_refs();
        let data_dir = self.services.paths.data_dir.clone();
        let open_playlist = if self.playlist_edit_pending == 0 {
            match &self.screen {
                Screen::Playlist(id) if !id.starts_with("db:") => Some(id.clone()),
                _ => None,
            }
        } else {
            // Do not fetch a page while a local edit is still in flight: the
            // server may not have applied that edit yet.
            None
        };
        // A DAAP delta that names the changed playlists limits the download to
        // them: no library, no ratings, and the open playlist only if it is
        // one of those.
        let targeted = if self.pending_full_sync {
            None
        } else {
            self.pending_changed_playlists.take()
        };
        self.pending_full_sync = false;
        self.pending_changed_playlists = None;
        let open_playlist = match (&targeted, open_playlist) {
            (Some(changed), Some(id)) => changed.contains(&id).then_some(id),
            (_, open) => open,
        };
        let open_playlist_edit_generation = self.playlist_edit_generation;
        // Pins come from a complete DAAP handshake and snapshot: on the five-second
        // poll that was a heavy exchange for a list that rarely changes. A forced
        // sync (`last_account_sync` cleared) still refreshes them at once.
        let include_pins = self.last_account_sync.is_none()
            || self
                .last_pins_sync
                .is_none_or(|last| last.elapsed() >= PINS_SYNC_INTERVAL);
        if include_pins {
            self.last_pins_sync = Some(std::time::Instant::now());
        }
        let include_favourites = targeted.is_none() && matches!(self.screen, Screen::Favourites);
        let include_library = include_favourites
            || (targeted.is_none()
                && matches!(
                    self.screen,
                    Screen::Home
                        | Screen::Library
                        | Screen::RecentlyAdded
                        | Screen::Songs
                        | Screen::LocalSongs
                ));
        Some(Task::perform(
            async move {
                sync_account(
                    catalog,
                    data_dir,
                    open_playlist,
                    include_library,
                    include_favourites,
                    include_pins,
                    open_playlist_edit_generation,
                )
                .await
            },
            move |result| Message::AccountSyncLoaded { generation, result },
        ))
    }

    fn open_playlist(&mut self, id: String, from_home: bool) -> Task<Message> {
        tracing::info!(playlist_id = %id, from_home, "opening playlist");
        self.detail_from_home = from_home;
        self.detail_next = None;
        self.detail_loading = true;
        self.detail_tracks.clear();
        self.replace_detail(Some(id.clone()));
        self.detail_artwork = None;
        self.error = None;
        let known = self
            .playlists
            .iter()
            .find(|playlist| playlist.id.0 == id)
            .or_else(|| {
                self.results.as_ref().and_then(|results| {
                    results
                        .playlists
                        .iter()
                        .find(|playlist| playlist.id.0 == id)
                })
            });
        self.detail_playlist = known.cloned();
        self.detail_title = known
            .map(|playlist| playlist.name.clone())
            .unwrap_or_else(|| tr("Playlist").into());
        self.detail_artwork = known.and_then(|playlist| playlist.artwork.clone());
        if let Some(row) = collections::local_playlist_row(&id) {
            return self.open_local_playlist(row);
        }
        let catalog = self.services.catalog.clone_refs();
        let result_id = id.clone();
        Task::batch([
            self.navigate(Screen::Playlist(id.clone())),
            Task::perform(
                async move {
                    if catalog.has_spotify() {
                        let (playlist, tracks) = catalog
                            .spotify_playlist(&id)
                            .await
                            .map_err(|error| error.to_string())?;
                        Ok((playlist, tracks, None))
                    } else {
                        catalog
                            .apple_playlist_first_page(&id)
                            .await
                            .map_err(|error| error.to_string())
                    }
                },
                move |result| Message::PlaylistLoaded {
                    id: result_id,
                    result,
                },
            ),
        ])
    }

    /// Whether a background playlist snapshot contains something new. The
    /// first page is compared with the prefix already displayed: a playlist
    /// with several pages is not reloaded on every five-second poll when its
    /// first page is unchanged.
    fn open_playlist_changed(&self, open: &AccountPlaylistSnapshot) -> bool {
        let Ok((playlist, tracks, next)) = &open.result else {
            return false;
        };
        let Some(current) = self.detail_playlist.as_ref() else {
            return true;
        };
        // While the remaining pages are still downloading, the displayed list is
        // partial by design: do not restart the download.
        if self.detail_loading {
            return false;
        }
        // `detail_next` is deliberately not compared: once every page is loaded
        // it is `None`, whereas the first page always carries a cursor, so the
        // comparison would report a change on every poll and reload a
        // multi-page playlist in an endless loop.
        let _ = next;
        let shown = self.detail_tracks.len();
        let total_differs = match (self.detail_total, playlist.track_count) {
            (Some(local), Some(remote)) => local != remote,
            _ => false,
        };
        current.id.0 != open.id
            || current != playlist
            || total_differs
            || tracks.len() > shown
            || tracks
                .iter()
                .zip(self.detail_tracks.iter())
                .any(|(remote, local)| remote != local)
    }

    fn apply_account_sync(&mut self, mut snapshot: AccountSyncSnapshot) -> Task<Message> {
        if let Some(Ok(tracks)) = &mut snapshot.library {
            self.freshen(tracks);
        }
        if let Some(Ok(favourites)) = &mut snapshot.favourites {
            self.freshen(&mut favourites.tracks);
        }
        if let Some(open) = &mut snapshot.open_playlist {
            if let Ok((_, tracks, _)) = &mut open.result {
                self.freshen(tracks);
            }
        }
        let playlists_changed = self.playlists != snapshot.playlists;
        let pins_changed = match &snapshot.pins {
            Ok(pins) => self.pinned_playlists != *pins,
            Err(_) => false,
        };
        let song_pins_changed = match &snapshot.song_pins {
            Some(Ok(pins)) => {
                let remote: std::collections::HashSet<String> = pins.iter().cloned().collect();
                self.song_pin_pending.is_empty() && self.pinned_songs != remote
            }
            _ => false,
        };
        let open_is_stale = snapshot.open_playlist.is_some()
            && snapshot.open_playlist_edit_generation != self.playlist_edit_generation;
        let open_is_current = !open_is_stale
            && snapshot
                .open_playlist
                .as_ref()
                .is_some_and(|open| matches!(&self.screen, Screen::Playlist(id) if *id == open.id));
        let missing_open = open_is_current
            && snapshot.open_playlist.as_ref().is_some_and(|open| {
                open.id.starts_with("p.")
                    && !snapshot
                        .playlists
                        .iter()
                        .any(|playlist| playlist.id.0.as_str() == open.id.as_str())
            });
        let mut artworks: Vec<Artwork> = if playlists_changed {
            snapshot
                .playlists
                .iter()
                .filter_map(|playlist| playlist.artwork.clone())
                .collect()
        } else {
            Vec::new()
        };
        if playlists_changed {
            self.playlists = snapshot.playlists.clone();
        }
        if pins_changed && self.pin_pending.is_empty() {
            if let Ok(pins) = snapshot.pins {
                self.pinned_playlists = pins;
            }
        }
        if let Some(Ok(pins)) = snapshot.song_pins {
            if self.song_pin_pending.is_empty() {
                self.pinned_songs = pins.into_iter().collect();
            }
        }
        let mut library_changed = false;
        if let Some(result) = snapshot.library {
            match result {
                Ok(tracks) => {
                    library_changed = self.library.account_tracks != tracks;
                    if library_changed {
                        self.library.account_tracks = tracks;
                        self.rebuild_library_tracks();
                        artworks.extend(
                            self.library
                                .account_tracks
                                .iter()
                                .filter_map(|track| track.artwork.clone()),
                        );
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "cloud library sync failed; keeping the previous list");
                }
            }
        }
        let mut favourites_changed = false;
        if let Some(result) = snapshot.favourites {
            match result {
                Ok(read) => {
                    let mut tracks = read.tracks;
                    // A partial answer adds songs but takes none away.
                    if !read.complete {
                        for known in self.account_favourites.iter().flatten() {
                            if !tracks.iter().any(|track| track.id == known.id) {
                                tracks.push(known.clone());
                            }
                        }
                    }
                    favourites_changed = self.account_favourites.as_ref() != Some(&tracks);
                    if favourites_changed {
                        self.account_favourites = Some(tracks);
                        self.rebuild_favourites();
                        artworks.extend(
                            self.favourites
                                .iter()
                                .filter_map(|track| track.artwork.clone()),
                        );
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "Apple favourites sync failed; keeping the previous ones");
                }
            }
        }
        self.account_sync_changed = playlists_changed
            || (pins_changed && self.pin_pending.is_empty())
            || song_pins_changed
            || library_changed
            || favourites_changed
            || missing_open;
        let mut tasks = Vec::new();
        if playlists_changed || library_changed || favourites_changed {
            tasks.push(self.prefetch_artworks(artworks));
        }
        if let Some(open) = snapshot.open_playlist {
            // The request may have started before the user changed screens.
            // Never navigate away or replace a page the user left behind.
            if !open_is_current {
                return Task::batch(tasks);
            }
            if missing_open {
                let title = if self.detail_title.is_empty() {
                    open.id.clone()
                } else {
                    self.detail_title.clone()
                };
                self.detail_tracks.clear();
                self.detail_loading = false;
                self.detail_playlist = None;
                self.status = Some(fill("Playlist removed by another device: {0}", &[&title]));
                tasks.push(Task::done(Message::Navigate(Screen::Playlists)));
            } else if self.open_playlist_changed(&open)
                || (open.result.is_err() && self.detail_playlist.is_none())
            {
                tasks.push(Task::done(Message::PlaylistLoaded {
                    id: open.id,
                    result: open.result,
                }));
            }
        }
        Task::batch(tasks)
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            // The media keys still arrive while the app is closed off.
            Message::TogglePlay | Message::Next | Message::Previous
                if self.library_link.blocked() => {}
            Message::SkipSignIn => {
                self.services.config.lock().ui.skip_sign_in = true;
                return self.navigate(Screen::LocalSongs);
            }
            Message::Navigate(screen) => return self.navigate(screen),
            Message::Back => return self.back(),
            Message::Editor(message) => return self.update_local_editor(message),
            Message::RemoveTrackFromLibrary(track) => {
                let id = track.id.0.clone();
                self.removal_pending.insert(id.clone());
                self.status = Some(fill("Removing “{0}” from the library…", &[&track.title]));
                self.error = None;
                let catalog = self.services.catalog.clone_refs();
                let title = track.title.clone();
                return Task::perform(
                    async move {
                        catalog
                            .remove_track_from_library(&track)
                            .await
                            .map_err(|error| error.to_string())?;
                        Ok(fill("“{0}” removed from the library", &[&title]))
                    },
                    move |result| Message::TrackRemovalFinished { id, result },
                );
            }
            Message::TrackRemovalFinished { id, result } => {
                self.removal_pending.remove(&id);
                match result {
                    Ok(status) => {
                        self.status = Some(status.clone());
                        self.notify(Icon::Check, status);
                        self.error = None;
                        return Task::batch([
                            Task::done(Message::RefreshLibrary),
                            Task::done(Message::SyncAccount),
                        ]);
                    }
                    Err(error) => {
                        self.status = None;
                        self.error = Some(error);
                    }
                }
            }

            Message::UploadToCloudThenAdd {
                playlist,
                track,
                front,
                random,
            } => {
                self.uploads
                    .insert(track.id.0.clone(), UploadPhase::Running);
                self.status = Some(fill(
                    "Uploading “{0}” to your cloud library…",
                    &[&track.title],
                ));
                let catalog = self.services.catalog.clone_refs();
                let data_dir = self.services.paths.data_dir.clone();
                let local_id = track.id.0.clone();
                return Task::perform(
                    async move {
                        // The twin has the library ID (`i.…`) once Apple has taken the
                        // song.
                        match catalog.upload_track_to_cloud(&track, &data_dir).await {
                            Ok(cloud) => (Box::new(cloud), playlist, Ok(())),
                            Err(error) => (track, playlist, Err(error.to_string())),
                        }
                    },
                    move |(track, playlist, result)| Message::TrackUploadFinished {
                        id: local_id,
                        playlist,
                        track,
                        front,
                        random,
                        result,
                    },
                );
            }
            Message::TrackUploadFinished {
                id,
                playlist,
                track,
                front,
                random,
                result,
            } => {
                match result {
                    Ok(()) => {
                        // A twin with a library ID (`i.…`) means that Apple already has
                        // the song: it behaves like a normal one.
                        let cloud_twin = track.id.0 != id;
                        if cloud_twin {
                            // Known at once, without reading the account again.
                            let account = &mut self.library.account_tracks;
                            if !account.iter().any(|known| known.id == track.id) {
                                account.push((*track).clone());
                                self.rebuild_library_tracks();
                            }
                        }
                        self.uploads
                            .insert(id.clone(), UploadPhase::Done(std::time::Instant::now()));
                        self.status = Some(if cloud_twin {
                            match &playlist {
                                Some(name) => fill(
                                    "“{0}” is in your cloud library and in “{1}”",
                                    &[&track.title, &name],
                                ),
                                None => fill(
                                    "“{0}” is in your cloud library: it works like any other song",
                                    &[&track.title],
                                ),
                            }
                        } else {
                            fill(
                                "“{0}” sent: it will appear in your songs when Apple has \
                                 finished processing it",
                                &[&track.title],
                            )
                        });
                        if let Some(status) = self.status.clone() {
                            self.notify(Icon::Check, status);
                        }
                        if let Some(playlist) = playlist {
                            if cloud_twin {
                                if random {
                                    return self.update_track_menu(
                                        track_menu::TrackMenuMessage::AddRandomToAccount {
                                            playlist,
                                            track,
                                        },
                                    );
                                }
                                return self.update_playlist_edit(
                                    playlist_edit::PlaylistEdit::AddToAccount {
                                        playlist,
                                        track,
                                        front,
                                    },
                                );
                            }
                        }
                    }
                    Err(error) => {
                        self.uploads.remove(&id);
                        self.error = Some(error);
                    }
                }
            }
            Message::PlaylistEdit(message) => return self.update_playlist_edit(message),
            Message::TrackMenu(message) => return self.update_track_menu(message),
            Message::Collection(message) => return self.update_collection_menu(message),
            Message::PlayPlaylist { id, shuffle } => {
                self.play_after_load = Some((id.clone(), shuffle));
                return Task::done(Message::OpenPlaylist(id));
            }
            message @ (Message::LoadCollections
            | Message::CollectionsLoaded(_)
            | Message::PlayActivitySent(_)
            | Message::LocalPlaylistChanged { .. }
            | Message::SyncLocalPlaylist { .. }
            | Message::LocalPlaylistSynced { .. }
            | Message::ToggleFavourite(_)
            | Message::FavouriteFailed(..)
            | Message::OpenArtist(_)
            | Message::NewPlaylist(_)
            | Message::CreatePlaylist
            | Message::PlaylistCreated(_)
            | Message::AddToPlaylistRandom { .. }
            | Message::AddToPlaylist { .. }) => return self.update_collections(message),
            Message::PlaylistCover(message) => return self.update_playlist_cover(message),
            Message::DismissStatus => {
                self.status = None;
                self.error = None;
            }
            Message::LoadHome => return self.load_home(),
            Message::HomeLoaded(result) => {
                self.home_loaded(result);
                let artworks: Vec<Artwork> = self
                    .home
                    .sections
                    .iter()
                    .take(2)
                    .flat_map(|section| section.items.iter().take(5))
                    .filter_map(|item| item.artwork.clone())
                    .collect();
                let artworks = self.prefetch_artworks(artworks);
                // Something else was played while this answer was on its way.
                return Task::batch([artworks, self.refresh_open_home()]);
            }
            Message::BrowseLoaded(result) => self.browse_loaded(result),
            Message::RadioLoaded(result) => self.radio_loaded(result),
            Message::PlayRadio(item) => return self.play_radio(*item),
            Message::OpenLink(url) => return self.open_link(&url),
            Message::OutsideLink(url) => {
                let _ = self.update_video(video::VideoMsg::Close);
                return self.open_outside_link(&url);
            }
            Message::LinkedSong(result) => return self.linked_song(result),
            Message::LinkedArtist { id, result } => match result {
                Ok(name) => return self.open_artist_page(id, name),
                Err(error) => self.error = Some(error),
            },
            Message::Video(message) => return self.update_video(message),
            Message::Sound(message) => return self.update_sound(message),
            Message::HomePage { index, first } => {
                self.home.pages.insert(index, first);
            }
            Message::PlayStation(id) => return self.play_station(id),
            Message::CreateStation(track) => return self.create_station(*track),
            Message::StationCreated { track, result } => {
                return self.station_created(*track, result);
            }
            Message::PlaySavedStation(id) => return self.play_saved_station(id),
            Message::DeleteStation(id) => return self.delete_station(id),
            Message::StationDeleted { id, result } => self.station_deleted(id, result),
            Message::LoadNativeStations => return self.load_native_stations(),
            Message::NativeStationsLoaded(result) => self.native_stations_loaded(result),
            Message::StationLoaded {
                id,
                generation,
                result,
            } => return self.station_loaded(id, generation, result),
            message @ (Message::LoadDownloads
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
            | Message::DownloadGroupsLoaded(_)
            | Message::DownloadGroupFound(_)
            | Message::OldDownloadsMatched(_)
            | Message::RemoveDownloadGroup(_)
            | Message::DownloadGroupRemoved(_)
            | Message::RemoveDownloadFinished { .. }) => return self.update_downloads(message),
            Message::SyncAccount => {
                if let Some(task) = self.start_account_sync() {
                    return task;
                }
                return Task::none();
            }
            Message::RetryLibraryLink => {
                self.library_link = LibraryLink::Checking;
                self.daap_watch_retry_at = None;
                return self.start_daap_watch().unwrap_or_else(Task::none);
            }
            Message::SignInAgain => {
                self.library_link = LibraryLink::SignInNeeded;
                self.silence_if_closed();
            }
            Message::SpotifySignInStart => {
                self.spotify_login_generation = self.spotify_login_generation.wrapping_add(1);
                let generation = self.spotify_login_generation;
                if let Some(cancel) = self.spotify_login_cancel.take() {
                    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                self.spotify_device_code = None;
                self.account_busy = true;
                self.error = None;
                self.status = Some(tr("Connecting to Spotify…").into());
                return Task::perform(
                    async {
                        am_catalog::start_spotify_sign_in()
                            .await
                            .map_err(|e| e.to_string())
                    },
                    move |result| Message::SpotifySignInStarted { generation, result },
                );
            }
            Message::SpotifySignInStarted { generation, result } => {
                if generation != self.spotify_login_generation {
                    return Task::none();
                }
                let code = match result {
                    Ok(code) => code,
                    Err(error) => {
                        self.account_busy = false;
                        self.status = None;
                        self.error = Some(fill("Spotify sign-in could not start: {0}", &[&error]));
                        return Task::none();
                    }
                };
                self.error = None;
                self.status =
                    Some(tr("Approve the code in your browser to finish signing in.").into());
                let device_code = code.device_code.clone();
                let interval = Duration::from_secs(code.interval.max(1));
                let deadline =
                    tokio::time::Instant::now() + Duration::from_secs(code.expires_in.max(1));
                let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
                self.spotify_login_cancel = Some(cancel.clone());
                self.spotify_device_code = Some(code);
                return Task::perform(
                    async move {
                        let mut interval = interval;
                        loop {
                            if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                                return Err("Spotify sign-in cancelled".to_string());
                            }
                            if tokio::time::Instant::now() >= deadline {
                                return Err(
                                    "Spotify's sign-in code expired. Start again for a new code."
                                        .to_string(),
                                );
                            }
                            tokio::time::sleep(interval).await;
                            if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                                return Err("Spotify sign-in cancelled".to_string());
                            }
                            match am_catalog::poll_spotify_sign_in(&device_code).await {
                                Ok(am_catalog::SpotifyDevicePoll::Pending) => {}
                                Ok(am_catalog::SpotifyDevicePoll::SlowDown) => {
                                    interval += Duration::from_secs(5);
                                }
                                Ok(am_catalog::SpotifyDevicePoll::Approved(session)) => {
                                    return am_catalog::approve_spotify_session(session)
                                        .await
                                        .map_err(|error| error.to_string());
                                }
                                Ok(am_catalog::SpotifyDevicePoll::Expired) => {
                                    return Err("Spotify's sign-in code expired. Start again for a new code.".to_string());
                                }
                                Ok(am_catalog::SpotifyDevicePoll::Denied) => {
                                    return Err("Spotify sign-in was declined.".to_string());
                                }
                                Err(error) => return Err(error.to_string()),
                            }
                        }
                    },
                    move |result| Message::SpotifySignInFinished { generation, result },
                );
            }
            Message::SpotifySignInFinished { generation, result } => {
                if generation != self.spotify_login_generation {
                    return Task::none();
                }
                self.spotify_login_cancel = None;
                self.spotify_device_code = None;
                self.account_busy = false;
                match result {
                    Ok(session) => {
                        self.services.catalog.connect_spotify(session);
                        self.spotify_songs_generation =
                            self.spotify_songs_generation.wrapping_add(1);
                        self.spotify_songs.clear();
                        self.spotify_songs_loading = false;
                        self.spotify_songs_error = None;
                        self.spotify_account_generation =
                            self.spotify_account_generation.wrapping_add(1);
                        self.spotify_account = None;
                        self.spotify_account_error = None;
                        self.spotify_account_loading = false;
                        self.library_link = LibraryLink::Ready;
                        self.home = Default::default();
                        self.account_note = Some(tr("Spotify connected").into());
                        self.status = Some(tr("Spotify connected").into());
                        self.error = None;
                        let songs = if matches!(&self.screen, Screen::Songs) {
                            Task::done(Message::LoadSpotifySongs)
                        } else {
                            Task::none()
                        };
                        return Task::batch([
                            Task::done(Message::LoadHome),
                            Task::done(Message::LoadPlaylists),
                            Task::done(Message::LoadSpotifyAccount),
                            songs,
                        ]);
                    }
                    Err(error) if error == "Spotify sign-in cancelled" => {
                        self.status = None;
                    }
                    Err(error) => {
                        self.status = None;
                        self.error = Some(error);
                    }
                }
            }
            Message::SpotifySignInCancelled => {
                self.spotify_login_generation = self.spotify_login_generation.wrapping_add(1);
                if let Some(cancel) = self.spotify_login_cancel.take() {
                    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                self.spotify_device_code = None;
                self.account_busy = false;
                self.status = None;
            }
            Message::SpotifySignOut => {
                self.spotify_login_generation = self.spotify_login_generation.wrapping_add(1);
                self.spotify_account_generation = self.spotify_account_generation.wrapping_add(1);
                if let Some(cancel) = self.spotify_login_cancel.take() {
                    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                if let Err(error) = am_catalog::sign_out_spotify() {
                    self.error = Some(fill("Couldn’t sign out: {0}", &[&error.to_string()]));
                    return Task::none();
                }
                self.services.catalog.disconnect_spotify();
                self.spotify_songs_generation = self.spotify_songs_generation.wrapping_add(1);
                self.spotify_songs.clear();
                self.spotify_songs_loading = false;
                self.spotify_songs_error = None;
                self.spotify_device_code = None;
                self.account_busy = false;
                self.spotify_account = None;
                self.spotify_account_error = None;
                self.spotify_account_loading = false;
                self.home = Default::default();
                self.playlists.clear();
                self.pinned_playlists.clear();
                self.library_link = if self.services.catalog.has_apple() {
                    LibraryLink::Ready
                } else {
                    LibraryLink::SignInNeeded
                };
                self.status = Some(tr("Signed out of Spotify").into());
                if self.services.catalog.has_apple() {
                    return Task::batch([
                        Task::done(Message::LoadHome),
                        Task::done(Message::LoadPlaylists),
                    ]);
                }
                return Task::none();
            }
            Message::LoadSpotifyAccount => {
                if !self.services.catalog.has_spotify()
                    || self.spotify_account_loading
                    || self.spotify_account.is_some()
                {
                    return Task::none();
                }
                self.spotify_account_loading = true;
                self.spotify_account_error = None;
                let generation = self.spotify_account_generation;
                let catalog = self.services.catalog.clone_refs();
                return Task::perform(
                    async move {
                        catalog
                            .spotify_account_info()
                            .await
                            .map_err(|e| e.to_string())
                    },
                    move |result| Message::SpotifyAccountLoaded { generation, result },
                );
            }
            Message::SpotifyAccountLoaded { generation, .. }
                if generation != self.spotify_account_generation =>
            {
                return Task::none();
            }
            Message::SpotifyAccountLoaded { result, .. } => {
                self.spotify_account_loading = false;
                match result {
                    Ok(account) => {
                        let avatar = account.avatar.clone();
                        self.spotify_account = Some(account);
                        return self.load_artwork(avatar.as_ref());
                    }
                    Err(error) => {
                        tracing::warn!(%error, "Spotify account profile unavailable");
                        self.spotify_account_error = Some(error);
                    }
                }
            }
            Message::LoadSpotifySongs => {
                if !self.services.catalog.has_spotify() || self.spotify_songs_loading {
                    return Task::none();
                }
                self.spotify_songs_loading = true;
                self.spotify_songs_error = None;
                self.spotify_songs_generation = self.spotify_songs_generation.wrapping_add(1);
                let generation = self.spotify_songs_generation;
                let catalog = self.services.catalog.clone_refs();
                return Task::perform(
                    async move {
                        catalog
                            .spotify_library_tracks()
                            .await
                            .map_err(|error| error.to_string())
                    },
                    move |result| Message::SpotifySongsLoaded { generation, result },
                );
            }
            Message::SpotifySongsLoaded { generation, .. }
                if generation != self.spotify_songs_generation =>
            {
                return Task::none();
            }
            Message::SpotifySongsLoaded { result, .. } => {
                self.spotify_songs_loading = false;
                match result {
                    Ok(songs) => {
                        self.spotify_songs = songs;
                        self.spotify_songs_error = None;
                    }
                    Err(error) => {
                        tracing::warn!(%error, "Spotify library songs unavailable");
                        self.spotify_songs_error = Some(error);
                    }
                }
            }
            Message::DaapWatchStep {
                generation,
                handoff,
            } => {
                if generation != self.daap_watch_generation {
                    return Task::none();
                }
                self.daap_watch_running = false;
                let Some((watcher, outcome)) = handoff.0.lock().take() else {
                    return Task::none();
                };
                self.daap_watcher = Some(watcher);
                // The user may be signing in again right now: only a new
                // account ends that.
                let mut late = Task::none();
                if outcome.is_ok() && self.library_link != LibraryLink::SignInNeeded {
                    // What only the library knows could not be read before.
                    if matches!(self.library_link, LibraryLink::Delayed(_)) {
                        self.last_account_sync = None;
                        self.last_pins_sync = None;
                        late = Task::done(Message::LoadNativeStations);
                    }
                    self.library_link = LibraryLink::Ready;
                }
                match outcome {
                    Ok(am_cloudsync::daap::WatchOutcome::Baseline(_)) => {
                        self.sound.stale = true;
                        self.daap_watch_healthy = true;
                    }
                    Ok(am_cloudsync::daap::WatchOutcome::Changed {
                        revision,
                        playlists,
                    }) => {
                        tracing::info!(revision, ?playlists, "library changed by another client");
                        self.daap_watch_healthy = true;
                        // Only the playlists listed by the DAAP delta are
                        // refreshed; without a usable delta (or with an empty
                        // one: songs or ratings changed) everything is.
                        match playlists.filter(|list| !list.is_empty()) {
                            Some(list) if !self.pending_full_sync => {
                                let pending =
                                    self.pending_changed_playlists.get_or_insert_with(Vec::new);
                                for id in list {
                                    if !pending.contains(&id) {
                                        pending.push(id);
                                    }
                                }
                            }
                            _ => {
                                self.sound.stale = true;
                                self.pending_full_sync = true;
                                self.pending_changed_playlists = None;
                            }
                        }
                        // Same as a forced sync: the next tick downloads the
                        // account data (pins included) at once.
                        self.last_account_sync = None;
                    }
                    Ok(am_cloudsync::daap::WatchOutcome::Quiet) => {
                        self.daap_watch_healthy = true;
                    }
                    Err(WatchFailure {
                        reason,
                        needs_sign_in,
                        busy,
                    }) => {
                        tracing::warn!(%reason, needs_sign_in, "DAAP does not answer");
                        self.daap_watch_healthy = false;
                        self.library_link = self.library_link.failed(needs_sign_in, busy);
                        let delay = if let LibraryLink::Delayed(tries) = self.library_link {
                            Duration::from_secs(u64::from(tries) * 2 + 1).min(LINK_RETRY_DELAY)
                        } else if self.library_link.blocked() {
                            self.video.open = None;
                            self.silence_if_closed();
                            LINK_RETRY_DELAY
                        } else {
                            WATCH_RETRY_DELAY
                        };
                        self.daap_watch_retry_at = Some(std::time::Instant::now() + delay);
                    }
                }
                let next = self.start_daap_watch().unwrap_or_else(Task::none);
                return Task::batch([next, late]);
            }
            Message::AccountSyncLoaded { generation, result } => {
                self.account_sync_changed = false;
                if generation != self.account_sync_generation {
                    return Task::none();
                }
                self.account_sync_running = false;
                self.last_account_sync = Some(std::time::Instant::now());
                return match result {
                    Ok(snapshot) => self.apply_account_sync(snapshot),
                    Err(error) => {
                        tracing::warn!(%error, "account sync failed");
                        Task::none()
                    }
                };
            }
            Message::LoadPlaylists => {
                let catalog = self.services.catalog.clone_refs();
                if catalog.has_spotify() {
                    return Task::perform(
                        async move {
                            let playlists = catalog
                                .spotify_library_playlists()
                                .await
                                .map_err(|error| error.to_string())?;
                            Ok((playlists, Some(Vec::new())))
                        },
                        Message::PlaylistsLoaded,
                    );
                }
                let data_dir = self.services.paths.data_dir.clone();
                return Task::perform(
                    async move {
                        let playlists = catalog
                            .library_playlists(100)
                            .await
                            .map_err(|e| e.to_string())?;
                        // Prefer the native DAAP pin list used by iOS and the
                        // desktop clients. REST remains only a read fallback.
                        let pins = match catalog.apple_pins_native(&data_dir).await {
                            Ok(pins) => Some(pins),
                            Err(error) => {
                                tracing::warn!(%error, "DAAP pin list failed; using REST fallback");
                                match catalog.apple_pins().await {
                                    Ok(pins) => Some(pins),
                                    Err(fallback) => {
                                        tracing::warn!(%fallback, "both pin readers failed");
                                        None
                                    }
                                }
                            }
                        };
                        Ok((playlists, pins))
                    },
                    Message::PlaylistsLoaded,
                );
            }
            Message::PlaylistsLoaded(result) => match result {
                Ok((playlists, pins)) => {
                    tracing::info!(
                        count = playlists.len(),
                        pins = pins.as_ref().map_or(0, Vec::len),
                        "account playlists loaded"
                    );
                    let artworks: Vec<Artwork> = playlists
                        .iter()
                        .filter_map(|playlist| playlist.artwork.clone())
                        .collect();
                    self.playlists = playlists;
                    if let Some(pins) = pins {
                        if self.pin_pending.is_empty() {
                            self.pinned_playlists = pins;
                        }
                    }
                    return Task::batch([self.prefetch_artworks(artworks), self.load_song_pins()]);
                }
                Err(error) => {
                    tracing::error!(%error, "loading the account playlists failed");
                    self.error = Some(error);
                }
            },
            Message::SearchChanged(value) => {
                self.search = value;
                return self.suggest();
            }
            Message::Search(message) => return self.update_search(message),
            Message::SearchSubmitted => {
                let term = self.search.trim().to_string();
                if term.is_empty() {
                    return Task::none();
                }
                let recents = self.submit_search(&term);
                let catalog = self.services.catalog.clone_refs();
                let asked = term.clone();
                let search = Task::perform(
                    async move { catalog.search(&asked, 50).await.map_err(|e| e.to_string()) },
                    move |result| Message::SearchDone(term.clone(), result),
                );
                return Task::batch([recents, search]);
            }
            // The answer to an older search, or to one that was cleared.
            Message::SearchDone(term, _) if !self.search_answered(&term) => {}
            Message::SearchDone(_, result) => match result {
                Ok(results) => {
                    let ids: Vec<String> = results
                        .tracks
                        .iter()
                        .take(40)
                        .map(|t| t.id.0.clone())
                        .collect();
                    let mut artworks: Vec<Artwork> = results
                        .tracks
                        .iter()
                        .take(30)
                        .filter_map(|track| track.artwork.clone())
                        .collect();
                    artworks.extend(
                        results
                            .albums
                            .iter()
                            .take(15)
                            .filter_map(|album| album.artwork.clone()),
                    );
                    artworks.extend(
                        results
                            .playlists
                            .iter()
                            .take(10)
                            .filter_map(|playlist| playlist.artwork.clone()),
                    );
                    self.results = Some(results);
                    return Task::batch([
                        self.probe_qualities(ids),
                        self.prefetch_artworks(artworks),
                    ]);
                }
                Err(e) => {
                    // The suggestions come back, to try again from.
                    self.search_state.submitted.clear();
                    self.error = Some(e);
                }
            },
            Message::QualitiesLoaded(rows) => {
                for (id, tier) in rows {
                    if tier != QualityTier::Unknown {
                        self.quality_hint.insert(id, tier);
                    }
                }
            }
            Message::ProbeLocalQuality(id) => {
                if self.local_quality.contains_key(&id)
                    || !self.local_quality_pending.insert(id.clone())
                {
                    return Task::none();
                }
                let Some(row) = am_catalog::local_row(&id) else {
                    self.local_quality_pending.remove(&id);
                    return Task::none();
                };
                let catalog = self.services.catalog.clone_refs();
                return Task::perform(
                    async move {
                        let path = catalog.local_path(row).await.map_err(|e| e.to_string())?;
                        let probed = tokio::task::spawn_blocking(move || {
                            let source = am_audio::source::FileTrackSource::open(&path)
                                .map_err(|e| e.to_string())?;
                            let quality = am_audio::TrackSource::quality(&source);
                            Ok(QualityTier::from_source(Some(&quality)))
                        })
                        .await;
                        match probed {
                            Ok(result) => result,
                            Err(error) => Err(error.to_string()),
                        }
                    },
                    move |result| Message::LocalQualityLoaded { id, result },
                );
            }
            Message::LocalQualityLoaded { id, result } => {
                self.local_quality_pending.remove(&id);
                match result {
                    Ok(tier) => {
                        self.local_quality.insert(id, tier);
                    }
                    Err(error) => {
                        tracing::warn!(track = %id, error = %error, "local quality probe failed");
                        // Cache the failure too: do not probe the same broken file
                        // again on every frame. A library refresh can retry it later.
                        self.local_quality.insert(id, QualityTier::Unknown);
                    }
                }
            }
            Message::RefreshLibrary => {
                // A scan or a custom edit may have replaced the file: measure
                // its quality again instead of keeping a stale badge.
                self.local_quality.clear();
                let catalog = self.services.catalog.clone_refs();
                let db = self.services.catalog.db().clone();
                let covers_dir = self.covers_dir();
                return Task::perform(load_library(catalog, db, covers_dir), |r| {
                    Message::LibraryLoaded(Box::new(r))
                });
            }
            Message::LibraryLoaded(snapshot) => {
                let account_tracks = self.library.account_tracks.clone();
                let mut snapshot = *snapshot;
                if snapshot.local_tracks.is_empty() && !snapshot.tracks.is_empty() {
                    snapshot.local_tracks = snapshot.tracks.clone();
                }
                self.freshen(&mut snapshot.local_tracks);
                snapshot.account_tracks = account_tracks;
                self.library = snapshot;
                self.rebuild_library_tracks();
                self.rebuild_favourites();
                // Local rows are numbered as they are imported: the highest is
                // newest. Sorted here rather than at every frame.
                self.recently_added = self.library.local_tracks.clone();
                self.recently_added.sort_by_key(|track| {
                    std::cmp::Reverse(am_catalog::local_row(track.id.as_str()))
                });
                // A restored local artist page may have opened before this
                // snapshot arrived. Do not replace a catalog artist page that
                // is loaded or still loading.
                if let Screen::Artist(name) = self.screen.clone() {
                    if self.detail_tracks.is_empty()
                        && !self.artists.pages.contains_key(&name)
                        && self.artists.loading.as_ref() != Some(&name)
                    {
                        return self.open_artist_route(name);
                    }
                }
            }
            Message::LoadFonts => {
                let client = self.services.artwork_http.clone();
                let folder = apple_fonts::folder(&self.services.paths.data_dir);
                return Task::perform(apple_fonts::download(client, folder), Message::FontsLoaded);
            }
            Message::FontsLoaded(Ok(())) => {
                tracing::info!("San Francisco taken from Apple");
                self.fonts_arrived = true;
            }
            // The font of the system stays, and the next start tries again.
            Message::FontsLoaded(Err(error)) => {
                tracing::warn!(%error, "San Francisco can't be taken from Apple");
            }
            Message::FindEmoji => {
                let folder = apple_fonts::folder(&self.services.paths.data_dir);
                let search = tokio::task::spawn_blocking(move || fonts::find_apple_emoji(&folder));
                return Task::perform(async { search.await.ok().flatten() }, Message::EmojiFound);
            }
            Message::EmojiFound(found) => self.fonts_arrived |= found.is_some(),
            Message::SetFont(font) => self.services.config.lock().ui.font = font,
            Message::SetEmoji(emoji) => self.services.config.lock().ui.emoji = emoji,
            Message::PickFont { emoji } => {
                let folder = apple_fonts::folder(&self.services.paths.data_dir);
                let pick = async move {
                    let file = local_editor::open(tr("Choose a font"), &fonts::KINDS).await?;
                    let kept = tokio::task::spawn_blocking(move || fonts::keep(&folder, &file));
                    Some(kept.await.unwrap_or_else(|error| Err(error.to_string())))
                };
                return Task::perform(pick, move |file| Message::FontPicked { emoji, file });
            }
            Message::FontPicked { emoji, file } => match file {
                Some(Ok(file)) => self.font_picked = Some((emoji, file)),
                Some(Err(error)) => self.error = Some(error),
                None => {}
            },
            Message::LoadAvatar => {
                let account = self.connected_client();
                if self.profile.is_some() || account == 0 {
                    return Task::none();
                }
                let catalog = self.services.catalog.clone_refs();
                return Task::perform(
                    async move { catalog.apple_profile().await.map_err(|e| e.to_string()) },
                    move |result| Message::AvatarLoaded(account, result),
                );
            }
            // An answer for an account left in the meantime is dropped.
            Message::AvatarLoaded(account, _) if account != self.connected_client() => {}
            Message::AvatarLoaded(_, result) => match result {
                Ok(profile) => {
                    tracing::info!(picture = profile.picture.is_some(), "account profile");
                    let load = self.load_artwork(profile.picture.as_ref());
                    self.profile = Some(profile);
                    return load;
                }
                // Asked for again with the next visit to Home.
                Err(error) => tracing::warn!(%error, "account picture not available"),
            },
            Message::LoadTrackLinks(id) => {
                if am_catalog::is_local(&id) {
                    return Task::none();
                }
                let catalog = self.services.catalog.clone_refs();
                let track = id.clone();
                return Task::perform(
                    async move { catalog.song_links(&track).await.map_err(|e| e.to_string()) },
                    move |result| Message::TrackLinksLoaded {
                        id: id.clone(),
                        result,
                    },
                );
            }
            Message::TrackLinksLoaded { id, result } => match result {
                Ok(links) => {
                    if self.track_links.len() >= LINKS_KEPT {
                        self.track_links.clear();
                    }
                    self.track_links.insert(id, links);
                }
                // The names stay usable through their local fallbacks.
                Err(error) => tracing::warn!(%error, "links of the song unavailable"),
            },
            Message::OpenTrackArtist { id, name } => {
                if am_catalog::is_local(&id) {
                    return Task::done(Message::OpenArtist(name));
                }
                let catalog = self.services.catalog.clone_refs();
                return Task::perform(
                    async move { catalog.song_links(&id).await.ok() },
                    move |links| match links.and_then(|l| l.artists.into_iter().next()) {
                        Some((id, name)) => Message::OpenArtistPage { id, name },
                        None => Message::OpenArtist(name.clone()),
                    },
                );
            }
            Message::OpenTrackAlbum(id) => {
                let catalog = self.services.catalog.clone_refs();
                return Task::perform(
                    async move { catalog.song_links(&id).await.map_err(|e| e.to_string()) },
                    |result| match result.map(|links| links.album) {
                        Ok(Some(album)) => Message::OpenAlbum(album),
                        Ok(None) => Message::AlbumNotFound(None),
                        Err(error) => Message::AlbumNotFound(Some(error)),
                    },
                );
            }
            Message::AlbumNotFound(error) => {
                if let Some(error) = error {
                    tracing::warn!(%error, "album of the song not found");
                }
                self.error = Some(tr("The album of this song is not available.").into());
            }
            Message::OpenArtistPage { id, name } => return self.open_artist_page(id, name),
            Message::ArtistLoaded { name, result } => self.artist_loaded(name, result),
            Message::ArtistRow { artist, row, first } => {
                self.artists.first.insert((artist, row), first);
            }
            Message::ArtistInfo(name) => {
                let open = self.artists.info.as_ref() != Some(&name);
                self.artists.info = open.then_some(name);
            }
            Message::ToggleFavouriteArtist(name) => return self.toggle_favourite_artist(name),
            Message::ArtistFavourited {
                name,
                favourite,
                result,
            } => self.artist_favourited(name, favourite, result),
            Message::OpenAlbum(id) => {
                self.detail_loading = true;
                self.detail_tracks.clear();
                self.replace_detail(None);
                self.detail_title.clear();
                self.detail_album = None;
                self.detail_artwork = None;
                self.error = None;
                let catalog = self.services.catalog.clone_refs();
                let generation = self.detail_generation;
                let result_id = id.clone();
                let videos = if id.starts_with("spotify:album:") {
                    Task::none()
                } else {
                    self.load_album_videos(&id)
                };
                return Task::batch([
                    self.navigate(Screen::Album(id.clone())),
                    videos,
                    Task::perform(
                        async move {
                            if am_catalog::is_local(&id) {
                                let title = id.strip_prefix("local:").unwrap_or(&id).to_string();
                                let tracks = catalog
                                    .local_album_tracks(&title)
                                    .await
                                    .map_err(|e| e.to_string())?;
                                let album = Album {
                                    id: Id::new(id.clone()),
                                    title: title.clone(),
                                    artist: tracks
                                        .first()
                                        .map(|t| t.artist.clone())
                                        .unwrap_or_default(),
                                    artwork: None,
                                    track_count: Some(tracks.len() as u32),
                                    release_date: None,
                                    best_quality: None,
                                    about: Default::default(),
                                };
                                Ok((album, tracks))
                            } else if id.starts_with("spotify:album:") {
                                catalog.spotify_album(&id).await.map_err(|e| e.to_string())
                            } else {
                                catalog.apple_album(&id).await.map_err(|e| e.to_string())
                            }
                        },
                        move |result| Message::AlbumLoaded {
                            id: result_id,
                            generation,
                            result,
                        },
                    ),
                ]);
            }
            Message::AlbumLoaded {
                id,
                generation,
                result,
            } => {
                if generation != self.detail_generation
                    || !matches!(&self.screen, Screen::Album(current) if current == &id)
                {
                    return Task::none();
                }
                match result {
                    Ok((album, mut tracks)) => {
                        self.freshen(&mut tracks);
                        self.detail_loading = false;
                        self.detail_title = album.title.clone();
                        self.detail_tracks = tracks;
                        self.detail_artwork = album.artwork.clone();
                        let task = self.load_artwork(album.artwork.as_ref());
                        self.detail_album = Some(album);
                        return task;
                    }
                    Err(e) => {
                        self.detail_loading = false;
                        self.error = Some(e);
                    }
                }
            }
            Message::OpenPlaylist(id) => return self.open_playlist(id, false),
            Message::OpenHomePlaylist(id) => return self.open_playlist(id, true),
            Message::PlaylistLoaded { id, result } => {
                // Kept while the user is elsewhere, or coming back would show
                // a partial list.
                if self.detail_owner.as_deref() != Some(id.as_str())
                    || !matches!(&self.screen, Screen::Playlist(current) if current == &id)
                {
                    return Task::none();
                }
                match result {
                    Ok((playlist, mut tracks, next)) => {
                        self.freshen(&mut tracks);
                        tracing::info!(
                            playlist_id = %id,
                            count = tracks.len(),
                            has_more = next.is_some(),
                            "first playlist page loaded"
                        );
                        self.replace_detail(Some(id.clone()));
                        let generation = self.detail_generation;
                        self.detail_title = playlist.name.clone();
                        self.detail_tracks = tracks;
                        self.detail_total = playlist.track_count;
                        self.detail_next = next.clone();
                        self.detail_artwork = playlist.artwork.clone();
                        self.detail_playlist = Some(playlist.clone());
                        let generated_station = is_generated_station_title(&playlist.name);
                        // An open-ended generated station must be paginated by
                        // playback, not downloaded in full while its page is open.
                        self.detail_loading = next.is_some() && !generated_station;
                        let artwork = self.load_artwork(playlist.artwork.as_ref());
                        // Started from the menu of the sidebar: play it now.
                        let start = match self.play_after_load.take() {
                            Some((pending, shuffle)) if pending == id => {
                                let tracks = self.detail_tracks.clone();
                                Some(if shuffle {
                                    Message::PlayShuffled(tracks)
                                } else {
                                    Message::PlayTracks { tracks, start: 0 }
                                })
                            }
                            other => {
                                self.play_after_load = other;
                                None
                            }
                        };
                        let start = start.map_or_else(Task::none, Task::done);
                        if let Some(next) = next.filter(|_| !generated_station) {
                            return Task::batch([
                                artwork,
                                start,
                                Task::done(Message::LoadPlaylistPage {
                                    generation,
                                    id,
                                    next,
                                }),
                            ]);
                        }
                        return Task::batch([artwork, start]);
                    }
                    Err(error) => {
                        self.detail_loading = false;
                        tracing::error!(playlist_id = %id, %error, "loading the playlist failed");
                        self.error = Some(error);
                    }
                }
            }
            Message::LoadPlaylistPage {
                generation,
                id,
                next,
            } => {
                if generation != self.detail_generation
                    || self.detail_owner.as_deref() != Some(id.as_str())
                    || !matches!(&self.screen, Screen::Playlist(current) if current == &id)
                {
                    return Task::none();
                }
                let personal = id.starts_with("p.");
                let catalog = self.services.catalog.clone_refs();
                let total = self.detail_total;
                return Task::perform(
                    async move {
                        catalog
                            .apple_playlist_track_block(&next, total, personal)
                            .await
                            .map_err(|e| e.to_string())
                    },
                    move |result| Message::PlaylistPageLoaded {
                        generation,
                        id,
                        result,
                    },
                );
            }
            Message::PlaylistPageLoaded {
                generation,
                id,
                result,
            } => {
                if generation != self.detail_generation
                    || self.detail_owner.as_deref() != Some(id.as_str())
                    || !matches!(&self.screen, Screen::Playlist(current) if current == &id)
                {
                    return Task::none();
                }
                match result {
                    Ok((mut tracks, next)) => {
                        self.freshen(&mut tracks);
                        tracing::info!(
                            playlist_id = %id,
                            count = tracks.len(),
                            has_more = next.is_some(),
                            "playlist page added"
                        );
                        self.detail_next = next.clone();
                        self.detail_tracks.extend(tracks);
                        self.detail_loading = next.is_some();
                        if let Some(next) = next {
                            return Task::done(Message::LoadPlaylistPage {
                                generation,
                                id,
                                next,
                            });
                        }
                    }
                    Err(error) => {
                        self.detail_loading = false;
                        tracing::error!(playlist_id = %id, %error, "playlist page failed");
                        self.error = Some(error);
                    }
                }
            }
            Message::PlayTrack(track) => {
                self.skipped = 0;
                let station_track = self.station_queue_track(track.as_ref()).filter(|_| {
                    matches!(&self.screen, Screen::Queue)
                        || self.now.as_ref().is_some_and(|now| now.id == track.id)
                });
                if let Some(index) = station_track {
                    self.queue_index = index;
                    if let Some(station) = self.station.as_mut() {
                        station.play_when_loaded = false;
                    }
                    return self.play(*track);
                }
                self.station = None;
                return self.play(*track);
            }
            Message::PlayFound { tracks, start } => return self.play_found(tracks, start),
            Message::PlayTracks { tracks, start } => {
                if tracks.is_empty() {
                    return self.play_tracks(tracks, start);
                }
                let replay_station = self.station_queue_replay(&tracks);
                let continuation = if replay_station.is_none() {
                    self.playlist_continuation()
                } else {
                    None
                };
                let replay = tracks.len() == self.queue.len()
                    && tracks.iter().zip(&self.queue).all(|(a, b)| a.id == b.id);
                let source = if replay {
                    self.queue_source.clone()
                } else {
                    self.page_title()
                };
                let task = self.play_tracks(tracks, start);
                self.queue_source = source;
                if let Some(mut station) = replay_station {
                    // A pending refill must not override this explicit choice.
                    station.play_when_loaded = false;
                    self.station = Some(station);
                    return task;
                }
                return self.finish_playlist_playback(task, continuation);
            }
            Message::PlayShuffled(tracks) => {
                if tracks.is_empty() {
                    return self.play_shuffled(tracks);
                }
                let continuation = self.playlist_continuation();
                let source = self.page_title();
                let task = self.play_shuffled(tracks);
                self.queue_source = source;
                return self.finish_playlist_playback(task, continuation);
            }
            Message::QueueAdd(tracks) => {
                let count = tracks.len();
                self.enqueue(tracks);
                let status = if count == 1 {
                    tr("Song added to the end of the queue").into()
                } else {
                    fill("{0} songs added to the end of the queue", &[&count])
                };
                self.status = Some(status.clone());
                self.notify(Icon::Check, status);
            }
            Message::QueueAddFirst(track) => {
                self.enqueue_first(track.clone());
                let status = fill("“{0}” will play next", &[&track.title]);
                self.status = Some(status.clone());
                self.notify(Icon::Check, status);
            }
            Message::QueueAddRandom(track) => {
                self.enqueue_random(track.clone());
                let status = fill(
                    "“{0}” added to a random place in the queue",
                    &[&track.title],
                );
                self.status = Some(status.clone());
                self.notify(Icon::Check, status);
            }
            Message::QueueRemove(id) => {
                if self.remove_upcoming(&id) {
                    let status = tr("Song removed from the queue").to_string();
                    self.status = Some(status.clone());
                    self.notify(Icon::Check, status);
                }
            }
            Message::QueueClear => {
                if self.clear_upcoming() {
                    let status = tr("Queue cleared").to_string();
                    self.status = Some(status.clone());
                    self.notify(Icon::Check, status);
                }
            }
            Message::TrackReady { track, source } => {
                // A slow stream answer for a track the user already left must
                // not replace the current track.
                if self.now.as_ref().is_some_and(|now| now.id != track.id) {
                    return Task::none();
                }
                let restoring = self
                    .pending_restore
                    .clone()
                    .filter(|pending| pending.track_id == track.id.0);
                if let Some(decoded) = source.take() {
                    let decoded = self.ruled(&track.id.0, decoded);
                    self.services
                        .engine
                        .set_effect(self.effect_for(Some(&track)));
                    if let Some(pending) = restoring.clone() {
                        self.services.engine.resume(
                            decoded,
                            Duration::from_millis(pending.position_ms),
                            pending.transport.into(),
                        );
                    } else {
                        self.services.engine.load(decoded, true);
                    }
                    // The player says what plays: older notices end here.
                    self.status = None;
                    self.position_ms = restoring.as_ref().map_or(0, |pending| pending.position_ms);
                    let played = if restoring.is_some() {
                        Task::none()
                    } else {
                        Task::batch([self.record_play(&track), self.expect_similar(&track)])
                    };
                    self.now = Some(*track);
                    if let Some(pending) = restoring {
                        self.transport = pending.transport.into();
                    }
                    return played;
                }
            }
            Message::LocalPathReady { track, path } => {
                if self.now.as_ref().is_some_and(|now| now.id != track.id) {
                    return Task::none();
                }
                let restoring = self
                    .pending_restore
                    .clone()
                    .filter(|pending| pending.track_id == track.id.0);
                let rules = self.engine_rules(&track.id.0);
                self.services
                    .engine
                    .set_effect(self.effect_for(Some(&track)));
                if let Some(pending) = restoring.clone() {
                    self.services.engine.resume_file(
                        path,
                        Duration::from_millis(pending.position_ms),
                        pending.transport.into(),
                        rules,
                    );
                } else {
                    self.services.engine.load_file_with(path, true, rules);
                }
                // The player says what plays: older notices end here.
                self.status = None;
                self.position_ms = restoring.as_ref().map_or(0, |pending| pending.position_ms);
                let played = if restoring.is_some() {
                    Task::none()
                } else {
                    Task::batch([self.record_play(&track), self.expect_similar(&track)])
                };
                self.now = Some(*track);
                if let Some(pending) = restoring {
                    self.transport = pending.transport.into();
                }
                return played;
            }
            Message::NextSongOpened { id, result, source } => {
                self.next_song_opened(id, result, source)
            }
            Message::TrackFailed { track, error } => {
                // A late answer for a track the user already left changes nothing.
                if self.now.as_ref().is_some_and(|now| now.id == track.id) {
                    self.cancel_restore();
                    return self.skip_failed(&error);
                }
            }
            // The keys that stop the music stop the video in front of it.
            Message::TogglePlay if self.video.open.is_some() => self.video.toggles += 1,
            Message::TogglePlay => {
                self.cancel_restore();
                match self.transport {
                    Transport::Playing => {
                        self.services.engine.pause();
                    }
                    Transport::Ended | Transport::Idle => {
                        // The engine can still be Playing internally after the
                        // last track ended, so play() alone would emit nothing
                        // and leave the UI stuck. Load the current track again.
                        let track = self
                            .now
                            .clone()
                            .or_else(|| self.queue.get(self.queue_index).cloned());
                        if let Some(track) = track {
                            return self.play(track);
                        }
                        self.services.engine.play();
                    }
                    Transport::Paused => self.services.engine.play(),
                }
            }
            Message::Pause => {
                self.cancel_restore();
                self.services.engine.pause();
            }
            Message::Next => {
                self.cancel_restore();
                self.skipped = 0;
                if self.should_refill_station() {
                    return self.refill_station();
                }
                if let Some(next) = self.advance() {
                    return self.play(next);
                }
                return self.queue_ended();
            }
            Message::Previous => {
                self.cancel_restore();
                self.skipped = 0;
                self.queue_index = self.queue_index.saturating_sub(1);
                self.turning_back = true;
                if let Some(previous) = self.queue.get(self.queue_index).cloned() {
                    return self.play_with_end_reason(previous, 14);
                }
            }
            Message::Seek(ms) => {
                self.cancel_restore();
                self.scrubbing = None;
                self.position_ms = f32_to_ms(ms);
                self.moved_in_song();
                self.services
                    .engine
                    .seek(Duration::from_millis(f32_to_ms(ms)));
            }
            Message::SeekReleased => {
                self.cancel_restore();
                if let Some(ms) = self.scrubbing.take() {
                    let target = Duration::from_millis(f32_to_ms(ms));
                    // Show the new point immediately; the engine confirms it right after.
                    self.position_ms = f32_to_ms(ms);
                    self.moved_in_song();
                    self.services.engine.seek(target);
                }
            }
            Message::ScrubberMoved(ms) => self.scrubbing = Some(ms),
            Message::SetVolume(value) => {
                self.volume = value;
                self.services.engine.set_volume(value);
                self.services.config.lock().audio.volume = value;
            }
            Message::SetVolumeStep(value) => {
                self.services.config.lock().audio.volume_step = value.clamp(0.01, 0.5);
            }
            Message::ToggleSlowNetwork => {
                let enabled = {
                    let mut config = self.services.config.lock();
                    config.apple_music.cache_track_in_ram = !config.apple_music.cache_track_in_ram;
                    config.apple_music.cache_track_in_ram
                };
                self.services.ram_cache.set_enabled(enabled);
            }
            Message::ToggleShuffle => self.toggle_shuffle(),
            Message::CycleRepeat => {
                self.repeat = match self.repeat {
                    Repeat::Off => Repeat::All,
                    Repeat::All => Repeat::One,
                    Repeat::One => Repeat::Off,
                }
            }
            Message::ToggleAutoplay => {
                let on = !self.goes_on();
                self.services.config.lock().audio.autoplay = on;
                if !on {
                    self.drop_similar();
                } else if let Some(track) = self.now.clone() {
                    return self.expect_similar(&track);
                }
            }
            Message::MoveQueued { from, to } => self.move_upcoming(from, to),
            Message::SetPlaylistSort(id, sort) => self.set_playlist_sort(id, sort),
            Message::PlayQueued(index) => {
                let Some(track) = self.queue.get(index).cloned() else {
                    return Task::none();
                };
                self.cancel_restore();
                self.skipped = 0;
                self.turning_back = index < self.queue_index;
                self.queue_index = index;
                if let Some(station) = self.station.as_mut() {
                    station.play_when_loaded = false;
                }
                return self.play(track);
            }
            Message::SetPlayerStyle(style) => {
                self.services.config.lock().ui.player_style = style;
            }
            Message::SetScale(scale) => self.services.config.lock().ui.scale = scale,
            Message::SetAppearance(appearance) => {
                self.dark = match appearance {
                    Appearance::Light => false,
                    Appearance::Dark => true,
                    Appearance::System => system_theme::prefers_dark().unwrap_or(self.dark),
                };
                let mut config = self.services.config.lock();
                config.ui.dark = self.dark;
                config.ui.follow_system_theme = appearance == Appearance::System;
            }
            Message::LoadDevices => {
                let mode = self.open_mode();
                return Task::perform(
                    async move { am_output::enumerate_for(mode).map_err(|e| e.to_string()) },
                    Message::DevicesLoaded,
                );
            }
            Message::DevicesLoaded(result) => match result {
                Ok(devices) => self.devices = devices,
                Err(e) => self.error = Some(e),
            },
            Message::SelectDevice(key) => {
                let device = {
                    let mut config = self.services.config.lock();
                    config.audio.device = key;
                    config.audio.device.clone()
                };
                self.services.engine.reconfigure(self.open_mode(), device);
            }
            Message::LoadLyrics(id) => {
                if am_applemusic::radio::is_radio(&id) {
                    self.lyrics_missing = true;
                    return Task::none();
                }
                let catalog = self.services.catalog.clone_refs();
                let result_id = id.clone();
                let local_track = self.now.as_ref().filter(|track| track.id.0 == id).cloned();
                let duration = self.now.as_ref().and_then(|t| t.duration_ms).unwrap_or(0);
                return Task::perform(
                    async move {
                        // Lyrics written by hand in the Properties window win
                        // over the ones of Apple.
                        let own = catalog.db().track_props(&id).await.ok().flatten();
                        let own = own
                            .and_then(|json| {
                                serde_json::from_str::<track_menu::TrackProps>(&json).ok()
                            })
                            .map(|props| props.lyrics)
                            .filter(|text| !text.trim().is_empty());
                        if let Some(text) = own {
                            // Only corrected here and there, they still
                            // follow the music as Apple's do.
                            let timed = if am_catalog::is_local(&id)
                                || id.starts_with("spotify:track:")
                            {
                                None
                            } else {
                                let limit = Duration::from_secs(8);
                                let apple = tokio::time::timeout(limit, catalog.lyrics(&id)).await;
                                let apple = apple.ok().and_then(Result::ok).unwrap_or_default();
                                track_menu::timed_lyrics(&text, &apple)
                            };
                            return Ok(LoadedLyrics {
                                lines: timed
                                    .unwrap_or_else(|| track_menu::plain_lyrics(&text, duration)),
                                provider: None,
                            });
                        }
                        if am_catalog::is_local(&id) {
                            if local_track.is_none() {
                                return Ok(LoadedLyrics::default());
                            }
                            let Some(row) = am_catalog::local_row(&id) else {
                                return Ok(LoadedLyrics::default());
                            };
                            let path = catalog.local_path(row).await.map_err(|e| e.to_string())?;
                            let cache_key = path.display().to_string();
                            if let Ok(Some(payload)) =
                                catalog.db().local_lyrics_cache(&cache_key).await
                            {
                                if let Ok(lines) = serde_json::from_str::<
                                    Vec<am_applemusic::lyrics::LyricLine>,
                                >(&payload)
                                {
                                    return Ok(LoadedLyrics {
                                        provider: (!lines.is_empty())
                                            .then(|| "Local file".to_string()),
                                        lines,
                                    });
                                }
                            }
                            let result = am_catalog::local_file_lyrics(&path);
                            if let Ok(payload) = serde_json::to_string(&result.lines) {
                                let _ = catalog
                                    .db()
                                    .set_local_lyrics_cache(&cache_key, &payload)
                                    .await;
                            }
                            return Ok(LoadedLyrics {
                                lines: result.lines,
                                provider: result.provider,
                            });
                        }
                        if id.starts_with("spotify:track:") {
                            return catalog
                                .spotify_lyrics(&id)
                                .await
                                .map(|result| LoadedLyrics {
                                    lines: result.lines,
                                    provider: result.provider,
                                })
                                .map_err(|e| e.to_string());
                        }
                        catalog
                            .lyrics(&id)
                            .await
                            .map(|lines| LoadedLyrics {
                                lines,
                                provider: None,
                            })
                            .map_err(|e| e.to_string())
                    },
                    move |result| Message::LyricsLoaded {
                        id: result_id,
                        result,
                    },
                );
            }
            Message::LyricsLoaded { id, result } => match result {
                // A slow answer for the previous song must not replace the
                // lyrics of the one now playing.
                _ if self.now.as_ref().is_none_or(|now| now.id.0 != id) => {}
                Ok(loaded) => {
                    // An empty list is shown by the lyrics page itself.
                    self.lyrics_missing = loaded.lines.is_empty();
                    self.lyrics = loaded.lines;
                    self.lyrics_provider = loaded.provider;
                    self.lyrics_error = None;
                }
                Err(e) => {
                    self.lyrics_missing = true;
                    self.lyrics_provider = None;
                    self.lyrics_error = Some(e);
                }
            },
            Message::WindowResized(width, height) => {
                if width.is_finite()
                    && height.is_finite()
                    && (1.0..=16_384.0).contains(&width)
                    && (1.0..=16_384.0).contains(&height)
                {
                    self.window_size = Some((width, height));
                }
            }
            Message::RestoreSession => {
                self.startup_restore_pending = false;
                let screen_task = self.restore_screen();
                let Some(track) = self.now.clone() else {
                    return screen_task;
                };
                let Some(pending) = self.pending_restore.clone() else {
                    return screen_task;
                };
                if pending.started {
                    return screen_task;
                }
                if let Some(pending) = self.pending_restore.as_mut() {
                    pending.started = true;
                }
                let task = self.play_inner(track);
                self.position_ms = pending.position_ms;
                self.transport = pending.transport.into();
                return Task::batch([screen_task, task]);
            }
            Message::Update(message) => return self.update_updater(message),
            Message::Tick => {
                self.follow_system_theme();
                self.save_config_if_changed();
                self.save_session_state_if_changed();
                if self.update_due() {
                    let check = UpdateMessage::Check { asked: false };
                    return Task::batch([self.update_updater(check), Task::done(Message::Tick)]);
                }
                let events: Vec<Event> = {
                    let receiver = self.services.events.lock();
                    let mut drained = Vec::new();
                    while let Ok(event) = receiver.try_recv() {
                        drained.push(event);
                        if drained.len() > 64 {
                            break;
                        }
                    }
                    drained
                };
                let mut tasks = Vec::new();
                for event in events {
                    tasks.push(self.apply_engine_event(event));
                }
                self.follow_diagnostics();
                tasks.extend(self.follow_library_rules());
                tasks.extend(self.keep_reached());
                tasks.extend(self.follow_timer());
                if let Some(task) = self.start_daap_watch() {
                    tasks.push(task);
                }
                let sync_interval = if self.daap_watch_healthy {
                    WATCHED_SYNC_SAFETY_INTERVAL
                } else {
                    ACCOUNT_SYNC_INTERVAL
                };
                if self
                    .last_account_sync
                    .is_none_or(|last| last.elapsed() >= sync_interval)
                {
                    if let Some(task) = self.start_account_sync() {
                        tasks.push(task);
                    }
                }
                return Task::batch(tasks);
            }
            Message::Engine(event) => return self.apply_engine_event(event),
            Message::MixMade {
                from,
                id,
                result,
                mix,
            } => return self.mix_made(&from, id, result, &mix),
            Message::MixChosen {
                from,
                id,
                result,
                choice,
            } => return self.mix_chosen(&from, &id, result, &choice),
            Message::FormatOpened {
                id,
                format,
                source,
                error,
            } => self.format_opened(&id, format, &source, error),
            message @ (Message::SetFormat(_)
            | Message::ToggleBitPerfect
            | Message::OutputsChanged { .. }
            | Message::SetTransition(_)
            | Message::SetFade(_)
            | Message::SetMixLength(_)
            | Message::ToggleLineSyncedKaraoke
            | Message::ToggleResume
            | Message::PickFolder
            | Message::RescanFolders
            | Message::MeasureStorage
            | Message::StorageMeasured(_)
            | Message::ClearCovers
            | Message::OpenLogs
            | Message::ClearHistory
            | Message::LoadListening
            | Message::ListeningLoaded(_)) => return self.update_settings(message),
            Message::Scanned(result) => match result {
                Ok(text) => {
                    self.status = Some(text);
                    return Task::done(Message::RefreshLibrary);
                }
                Err(e) => self.error = Some(e),
            },
            Message::FolderChanged(value) => self.folder_input = value,
            Message::ImportFolder => {
                let path = self.folder_input.trim().to_string();
                if path.is_empty() {
                    return Task::none();
                }
                return Task::done(Message::FolderPicked(Some(PathBuf::from(path))));
            }
            Message::FolderPicked(Some(path)) => {
                self.folder_input.clear();
                return self.scan_folders(vec![path]);
            }
            Message::FolderPicked(None) => {}
            Message::PrefetchArtworks(artworks) => return self.prefetch_artworks(artworks),
            Message::ArtworkLoaded { url, bytes } => {
                self.artwork_pending.remove(&url);
                if !bytes.is_empty() {
                    self.artwork_loaded.insert(url);
                }
            }
            Message::ArtworksLoaded(items) => {
                for (url, bytes) in items {
                    self.artwork_pending.remove(&url);
                    if !bytes.is_empty() {
                        self.artwork_loaded.insert(url);
                    }
                }
            }
            message @ (Message::LoadMotion(..) | Message::LoadClip(..)) => {
                let (song, slot, clip) = match message {
                    Message::LoadMotion(song, slot) => (song, slot, false),
                    Message::LoadClip(song, slot) => (song, slot, true),
                    _ => return Task::none(),
                };
                let apple = self.services.apple.clone();
                let download = keep_trying(apple, move |client| {
                    let song = song.clone();
                    async move {
                        if clip {
                            match client.video_preview(&song).await {
                                Ok(Some(video)) => return Ok(Some(video)),
                                Ok(None) => {}
                                Err(error) => tracing::warn!(%error, %song, "no music video"),
                            }
                        }
                        client.motion_video(&song).await
                    }
                });
                let cancel_slot = slot.clone();
                let request = async move {
                    tokio::select! {
                        video = download => video,
                        _ = cancel_slot.cancelled() => None,
                    }
                };
                return Task::perform(request, move |video| {
                    if !slot.is_cancelled() {
                        *slot.lock() = Some(video.unwrap_or_default());
                    }
                    Message::Tick
                });
            }
            Message::LoadArtwork(artwork) => return self.load_artwork(Some(&artwork)),
            Message::LoadTallCover(key) => {
                if self.tall_covers.contains_key(&key) {
                    return Task::none();
                }
                self.tall_covers.insert(key.clone(), None);
                let apple = self.services.apple.clone();
                let dir = self.services.paths.artwork_cache.clone();
                let asked = key.clone();
                let request = async move {
                    // Kept on disk with the covers, so a known song has it at once.
                    let name = format!("tall:{asked}");
                    let kept = artwork_disk::read(&dir, &name).await;
                    if let Some(kept) = kept.and_then(|kept| serde_json::from_slice(&kept).ok()) {
                        return Some(kept);
                    }
                    let found = keep_trying(apple, move |client| {
                        let key = asked.clone();
                        async move { client.tall_cover(&key).await.map(Some) }
                    });
                    // Without an answer the ordinary cover stays, and it is
                    // asked again; a refusal is final.
                    let limit = Duration::from_secs(60);
                    let found: am_applemusic::motion::TallCover =
                        tokio::time::timeout(limit, found)
                            .await
                            .ok()?
                            .unwrap_or_default();
                    if found.picture.is_some() {
                        if let Ok(kept) = serde_json::to_vec(&found) {
                            artwork_disk::write(&dir, &name, &kept).await;
                        }
                    }
                    Some(found)
                };
                return Task::perform(request, move |found| {
                    Message::TallCoverLoaded(key.clone(), found)
                });
            }
            Message::TallCoverLoaded(key, Some(cover)) => {
                self.tall_covers.insert(key, Some(cover));
            }
            Message::TallCoverLoaded(key, None) => {
                self.tall_covers.remove(&key);
            }
            Message::LoadCardMotion(key, width, slot) => {
                let apple = self.services.apple.clone();
                let dir = self.services.paths.artwork_cache.clone();
                let download = async move {
                    // Kept on disk with the covers, so scrolling back is free.
                    let name = format!("motion:{width}:{key}");
                    if let Some(video) = artwork_disk::read(&dir, &name).await {
                        return video;
                    }
                    let video = keep_trying(apple, move |client| {
                        let key = key.clone();
                        async move { client.cover_motion(&key, width).await }
                    })
                    .await;
                    if let Some(video) = &video {
                        artwork_disk::write(&dir, &name, video).await;
                    }
                    video.unwrap_or_default()
                };
                let cancel_slot = slot.clone();
                let request = async move {
                    tokio::select! {
                        video = download => Some(video),
                        _ = cancel_slot.cancelled() => None,
                    }
                };
                return Task::perform(request, move |video| {
                    if let Some(video) = video {
                        if !slot.is_cancelled() {
                            *slot.lock() = Some(video);
                        }
                    }
                    Message::Tick
                });
            }
            Message::ArtworksEvicted(urls) => {
                for url in urls {
                    self.artwork_loaded.remove(&url);
                }
            }
            Message::OpenAccount => {
                return self.navigate(Screen::Account);
            }
            Message::ConnectAccount => {
                let cookie = self.cookie_input.trim().to_string();
                if cookie.is_empty() {
                    self.account_busy = false;
                    self.error = Some("paste the value of the media-user-token cookie".into());
                    return Task::none();
                }
                let pending_store = self.pending_store.clone();
                let pending_store_windows = self.pending_store_windows.clone();
                let config = self.config();
                let storefront = self.services.storefront.lock().clone();
                let store = self.services.session.clone();
                let previous_store = store.load().and_then(|session| session.store);
                // After a new sign-in the old Windows session may belong to
                // another account: it must not be mixed in.
                let previous_windows = store
                    .load()
                    .filter(|_| pending_store.is_none())
                    .and_then(|session| session.store_windows);
                let language = config.apple_music.language.clone();
                self.account_busy = true;
                self.account_note = Some(tr("signing in…").into());
                return Task::perform(
                    async move {
                        let client_config = am_applemusic::ClientConfig {
                            storefront: storefront.clone(),
                            language: language.clone(),
                            ..Default::default()
                        };
                        let client = am_applemusic::AppleClient::new(client_config)
                            .map_err(|e| e.to_string())?;
                        client.sign_in().await.map_err(|e| e.to_string())?;
                        client.set_user_token(cookie.clone());
                        let info = am_applemusic::account::validate(&client)
                            .await
                            .map_err(|e| e.to_string())?;
                        // The account can belong to a different storefront than the
                        // configured one; rebuild the client so catalog requests and
                        // the account cookie use the storefront Apple just reported.
                        let client = if info.storefront != storefront.0 {
                            let rebuilt =
                                am_applemusic::AppleClient::new(am_applemusic::ClientConfig {
                                    storefront: am_core::Storefront::new(info.storefront.clone()),
                                    language,
                                    ..Default::default()
                                })
                                .map_err(|e| e.to_string())?;
                            rebuilt.set_credentials(client.credentials());
                            rebuilt
                        } else {
                            client
                        };

                        let mut session = am_applemusic::Session::new(
                            cookie,
                            client.credentials().developer_token,
                        );
                        session.storefront = Some(info.storefront.clone());
                        session.store = pending_store.or(previous_store);
                        // The Windows session made at sign-in (MZFinance cookies) is the
                        // one that enable/cloud-info and uploads need.
                        session.store_windows = pending_store_windows.or(previous_windows);
                        store.save(&session).map_err(|e| e.to_string())?;

                        Ok::<Box<ConnectedAccount>, String>(Box::new(ConnectedAccount {
                            client: Some(Arc::new(client)),
                            storefront: info.storefront,
                            failure: None,
                        }))
                    },
                    |result| match result {
                        Ok(account) => Message::AccountConnected(account),
                        Err(e) => Message::AccountConnected(Box::new(ConnectedAccount::failed(e))),
                    },
                );
            }
            Message::AccountConnected(payload) => {
                self.account_busy = false;
                self.account_sync_running = false;
                self.account_sync_generation += 1;
                self.last_account_sync = None;
                self.pin_pending.clear();
                self.playlist_edit_pending = 0;
                self.playlists.clear();
                self.profile = None;
                self.pinned_playlists.clear();
                self.library.account_tracks.clear();
                self.rebuild_library_tracks();
                self.account_favourites = None;
                self.rebuild_favourites();
                let mut reload = Task::none();
                match payload.failure.clone() {
                    Some(reason) => {
                        self.account_note = None;
                        self.error = Some(fill("sign-in failed: {0}", &[&reason]));
                    }
                    None => {
                        *self.services.apple.write() = payload.client.clone();
                        // Its credentials are new: the library is tried at once.
                        self.reset_library_link();
                        *self.services.storefront.lock() =
                            am_core::Storefront::new(payload.storefront.clone());
                        self.account_note =
                            Some(fill("connected · storefront {0}", &[&payload.storefront]));
                        self.status = Some(tr("Account connected").into());
                        self.cookie_input.clear();
                        self.home = Default::default();
                        let link = self.start_daap_watch().unwrap_or_else(Task::none);
                        reload = Task::batch([
                            link,
                            Task::done(Message::LoadAvatar),
                            Task::done(Message::LoadPlaylists),
                            Task::done(Message::LoadHome),
                        ]);
                        if matches!(
                            self.screen,
                            Screen::History | Screen::Playlists | Screen::Favourites
                        ) {
                            reload = Task::batch([reload, Task::done(Message::LoadCollections)]);
                        }
                        if self
                            .pending_restore
                            .as_ref()
                            .is_some_and(|pending| !pending.started)
                        {
                            reload = Task::batch([reload, Task::done(Message::RestoreSession)]);
                        }
                    }
                }
                return reload;
            }
            Message::DisconnectAccount => {
                // First of all: saying "signed out" with the session still on disk
                // would bring the account back at the next start.
                if let Err(error) = self.services.session.clear() {
                    tracing::error!(%error, "the saved session cannot be deleted");
                    self.error = Some(tr("Couldn’t sign out: this PC doesn’t let the app delete the saved session.").into());
                    return Task::none();
                }
                self.account_sync_running = false;
                self.account_sync_generation += 1;
                self.last_account_sync = None;
                self.pin_pending.clear();
                self.playlist_edit_pending = 0;
                self.playlists.clear();
                self.profile = None;
                self.pinned_playlists.clear();
                self.library.account_tracks.clear();
                self.rebuild_library_tracks();
                self.account_favourites = None;
                self.rebuild_favourites();
                self.home = Default::default();
                *self.services.apple.write() = None;
                self.reset_library_link();
                // Drop every trace, otherwise the field would offer the old token back.
                self.cookie_input.clear();
                self.account_note = Some(tr("signed out: no saved session").into());
                self.status = Some(tr("Signed out").into());
            }
            Message::LoginEmailChanged(value) => self.login_email = value,
            Message::LoginPasswordChanged(value) => self.login_password = value,
            Message::LoginCodeChanged(value) => self.login_code = value,
            Message::LoginSubmit => {
                let email = self.login_email.trim().to_string();
                let password = self.login_password.clone();
                if email.is_empty() || password.is_empty() {
                    self.error = Some(tr("email and password are needed").into());
                    return Task::none();
                }
                self.account_busy = true;
                self.error = None;
                tracing::info!(email = %email, "signing in");
                let data_dir = self.services.paths.data_dir.clone();
                let storefront = self.services.storefront.lock().clone();
                let language = self.config().apple_music.language;
                return Task::perform(
                    async move {
                        login_client(email, password, data_dir, storefront, language)
                            .await?
                            .begin()
                            .await
                            .map_err(|e| e.to_string())
                    },
                    Message::LoginStarted,
                );
            }
            Message::LoginStarted(result) => {
                self.account_busy = false;
                match result {
                    Ok(am_auth::Outcome::Done(signed)) => {
                        // Still busy until the account is connected, right after.
                        self.account_busy = true;
                        self.login_password.clear();
                        self.login_code.clear();
                        self.pending_2fa = None;
                        if let Some(country) =
                            am_auth::catalog_storefront(signed.storefront.as_deref())
                        {
                            *self.services.storefront.lock() = am_core::Storefront::new(country);
                        }
                        if let Some(warning) = &signed.store_warning {
                            tracing::warn!(%warning, "Store sign-in with a fallback");
                        }
                        self.error = signed
                            .store_warning
                            .map(|warning| fill("Signed in, but {0}", &[&warning]));
                        self.pending_store = signed.store;
                        self.pending_store_windows = signed.store_windows;
                        self.cookie_input = signed.media_user_token;
                        return Task::done(Message::ConnectAccount);
                    }
                    Ok(am_auth::Outcome::NeedsSetup(step)) => {
                        self.pending_2fa = None;
                        self.error =
                            Some(fill("Apple asks for a device setup step ({0})", &[&step]));
                    }
                    Ok(am_auth::Outcome::TwoFactor(pending)) => {
                        self.pending_2fa = Some(pending);
                        self.status = Some(tr("enter the two-factor code").into());
                    }
                    Err(error) => {
                        self.pending_2fa = None;
                        tracing::warn!(%error, "sign-in failed");
                        self.error = Some(lang::known(error));
                    }
                }
            }
            Message::LoginSendSms => {
                let Some(pending) = self.pending_2fa.clone() else {
                    return Task::none();
                };
                let email = self.login_email.trim().to_string();
                let password = self.login_password.clone();
                self.account_busy = true;
                self.error = None;
                let data_dir = self.services.paths.data_dir.clone();
                let storefront = self.services.storefront.lock().clone();
                let language = self.config().apple_music.language;
                return Task::perform(
                    async move {
                        login_client(email, password, data_dir, storefront, language)
                            .await?
                            .send_sms(pending)
                            .await
                            .map(am_auth::Outcome::TwoFactor)
                            .map_err(|e| e.to_string())
                    },
                    Message::LoginStarted,
                );
            }
            Message::LoginCancelled => {
                self.pending_2fa = None;
                self.login_code.clear();
            }
            Message::SetLanguage(tag) => return self.set_language(tag),
            Message::LoginCodeSubmit => {
                let Some(pending) = self.pending_2fa.clone() else {
                    return Task::none();
                };
                let email = self.login_email.trim().to_string();
                let password = self.login_password.clone();
                let code = self.login_code.trim().to_string();
                if code.is_empty() {
                    return Task::none();
                }
                self.account_busy = true;
                self.error = None;
                let data_dir = self.services.paths.data_dir.clone();
                let storefront = self.services.storefront.lock().clone();
                let language = self.config().apple_music.language;
                return Task::perform(
                    async move {
                        login_client(email, password, data_dir, storefront, language)
                            .await?
                            .verify(pending, &code)
                            .await
                            .map(am_auth::Outcome::Done)
                            .map_err(|e| e.to_string())
                    },
                    Message::LoginStarted,
                );
            }
            Message::KeysPressed(keys)
                if self.video.open.is_some() && keys.iter().any(|key| key == "escape") =>
            {
                return self.update_video(video::VideoMsg::Close);
            }
            Message::KeysPressed(keys) => {
                let volume_step = self.services.config.lock().audio.volume_step;
                for key in keys {
                    match key.as_str() {
                        "space" => return Task::done(Message::TogglePlay),
                        "n" => return Task::done(Message::Next),
                        "p" => return Task::done(Message::Previous),
                        "escape" => return Task::done(Message::Back),
                        "find" => return Task::done(Message::Navigate(Screen::Search)),
                        "s" => return Task::done(Message::ToggleShuffle),
                        "r" => return Task::done(Message::CycleRepeat),
                        "m" => {
                            let silent = self.volume <= 0.0;
                            let before = std::mem::replace(&mut self.unmuted, self.volume);
                            let volume = if silent { before.max(volume_step) } else { 0.0 };
                            return Task::done(Message::SetVolume(volume));
                        }
                        "+" => {
                            let volume = (self.volume + volume_step).min(1.0);
                            return Task::done(Message::SetVolume(volume));
                        }
                        "-" => {
                            let volume = (self.volume - volume_step).max(0.0);
                            return Task::done(Message::SetVolume(volume));
                        }
                        "left" => {
                            let target = self.position_ms().saturating_sub(5_000);
                            return Task::done(Message::Seek(target as f32));
                        }
                        "right" => {
                            let duration = self.duration_ms().unwrap_or(0);
                            let target =
                                (self.position_ms() + 5_000).min(duration.saturating_sub(1));
                            return Task::done(Message::Seek(target as f32));
                        }
                        _ => {}
                    }
                }
            }
        }
        Task::none()
    }

    /// Applies one engine event and hands back the work it started.
    ///
    /// The returned task must be spawned by the caller: dropping it would leave the
    /// UI on the next track while the engine keeps playing the old one (or nothing).
    fn apply_engine_event(&mut self, event: Event) -> Task<Message> {
        // While a saved track is being restored, early engine events must not
        // replace its position or transport. SeekCompleted is the confirmation
        // emitted by the engine's atomic resume operation.
        let restoring = self.pending_restore.clone().filter(|pending| {
            self.now
                .as_ref()
                .is_some_and(|now| now.id.0 == pending.track_id)
        });
        if let Some(pending) = restoring {
            match &event {
                Event::SeekCompleted {
                    position_ms,
                    duration_ms,
                } => {
                    self.position_ms = *position_ms;
                    self.duration_ms = *duration_ms;
                    self.transport = pending.transport.into();
                    self.suppress_track_end =
                        pending.transport != session::SessionTransport::Playing;
                    self.pending_restore = None;
                    return Task::none();
                }
                Event::TransportChanged(_) => return Task::none(),
                Event::Position { duration_ms, .. } => {
                    if duration_ms.is_some() {
                        self.duration_ms = *duration_ms;
                    }
                    return Task::none();
                }
                Event::TrackFailed(reason) => {
                    self.cancel_restore();
                    return self.skip_failed(reason);
                }
                Event::OutputFailed(reason) => {
                    self.cancel_restore();
                    tracing::warn!(%reason, "audio output unavailable");
                    self.error = Some(reason.clone());
                    self.stop_playback();
                    return Task::none();
                }
                Event::TrackEnded => {
                    // Do not advance the queue in the middle of a restore.
                    if pending.transport == session::SessionTransport::Ended {
                        self.transport = Transport::Ended;
                    }
                    return Task::none();
                }
                _ => {}
            }
        }
        match event {
            Event::TransportChanged(transport) => {
                // A song that was still loading does not play over a video.
                if transport == Transport::Playing && self.video.open.is_some() {
                    self.services.engine.pause();
                }
                self.transport = transport;
                self.silence_if_closed();
                self.suppress_track_end = false;
                if transport == Transport::Paused {
                    self.stay_awake();
                }
            }
            Event::SeekCompleted {
                position_ms,
                duration_ms,
            } => {
                if self.scrubbing.is_none() {
                    self.position_ms = position_ms;
                }
                self.duration_ms = duration_ms;
            }
            Event::Position {
                position_ms,
                duration_ms,
            } => {
                if self.scrubbing.is_none() {
                    self.position_ms = position_ms;
                }
                self.duration_ms = duration_ms;
                self.follow_position();
                return self.prepare_transition();
            }
            Event::NextStarted { id } => return self.next_song_started(&id),
            Event::Mixing(since) => self.mixing = since,
            Event::Prepared { quality, path, .. } => {
                self.path = path;
                self.path.source = Some(quality);
            }
            Event::PathChanged(path) => self.path = path,
            Event::Stats {
                quality,
                sink_format,
                bit_perfect,
                ring_bytes,
                consumed_frames,
                underruns,
                frames_written,
                volume,
            } => {
                self.stats = Some(LiveStats {
                    source: quality,
                    sink: sink_format,
                    bit_perfect,
                    ring_bytes,
                    consumed_frames,
                    underruns,
                    frames_written,
                    volume,
                });
            }
            Event::TrackEnded => {
                if std::mem::take(&mut self.suppress_track_end)
                    || self.transport == Transport::Ended
                {
                    return Task::none();
                }
                self.skipped = 0;
                let end = self.finish_activity(7);
                if self.ends_with_song() {
                    // Play begins the next one.
                    let next = self.advance();
                    let shown = next.map_or_else(Task::none, |next| self.show_song(&next));
                    self.transport = Transport::Ended;
                    return Task::batch([end, shown]);
                }
                match self.repeat {
                    Repeat::One => match self.now.clone() {
                        Some(track) => {
                            let play = self.play(track);
                            return Task::batch([end, play]);
                        }
                        None => return end,
                    },
                    _ if self.should_refill_station() => {
                        return Task::batch([end, self.refill_station()]);
                    }
                    _ => match self.advance() {
                        Some(next) => {
                            let play = self.play(next);
                            return Task::batch([end, play]);
                        }
                        None => {
                            let task = self.queue_ended();
                            if self.station.is_none() {
                                self.transport = Transport::Ended;
                            }
                            return Task::batch([end, task]);
                        }
                    },
                }
            }
            Event::Warning(text) => self.status = Some(lang::known(text)),
            Event::Error(text) => self.error = Some(text),
            Event::TrackFailed(reason) => return self.skip_failed(&reason),
            Event::OutputFailed(reason) => {
                tracing::warn!(%reason, "audio output unavailable");
                self.error = Some(reason);
                self.stop_playback();
            }
        }
        Task::none()
    }

    /// Moves past the current track after it failed, giving up after
    /// [`MAX_CONSECUTIVE_SKIPS`] so a systematic fault cannot run down the queue.
    fn skip_failed(&mut self, reason: &str) -> Task<Message> {
        let Some(track) = self.now.clone() else {
            self.error = Some(reason.to_string());
            return Task::none();
        };
        tracing::warn!(track_id = %track.id.0, %reason, "the song can't be played");
        if track.id.as_str().starts_with("spotify:track:") && reason.contains("429") {
            // The backend has already put the licensing endpoint into a shared
            // cooldown. Treating each locally rejected track as a bad file
            // burns through the queue without making another request.
            self.skipped = 0;
            self.error = Some(format!(
                "Spotify playback is rate-limited. Wait for the cooldown, then press Play. {}: {reason}",
                track.title
            ));
            self.cancel_restore();
            self.services.engine.stop();
            self.transport = Transport::Idle;
            return Task::none();
        }
        self.error = Some(format!("{}: {reason}", track.title));
        if self.skipped < MAX_CONSECUTIVE_SKIPS {
            if let Some(next) = self.queue.get(self.queue_index + 1).cloned() {
                self.skipped += 1;
                self.queue_index += 1;
                return self.play(next);
            }
            if self.station.is_some() {
                self.skipped += 1;
                return self.refill_station();
            }
        } else {
            self.error = Some(fill(
                "Playback stopped: too many songs in a row cannot be played. {0}: {1}",
                &[&track.title, &reason],
            ));
        }
        self.skipped = 0;
        self.stop_playback();
        Task::none()
    }

    fn cancel_restore(&mut self) {
        self.pending_restore = None;
        self.suppress_track_end = false;
        self.stay_awake();
    }

    /// Nothing plays behind the page that closes the app, not even a song that
    /// was still loading when it appeared.
    fn silence_if_closed(&self) {
        if self.transport == Transport::Playing && self.library_link.blocked() {
            self.services.engine.pause();
        }
    }

    /// Stops the engine and leaves the queue where it is.
    fn stop_playback(&mut self) {
        self.cancel_restore();
        self.station = None;
        self.services.engine.stop();
        self.transport = Transport::Idle;
    }

    /// Starts a track, resolving an Apple stream first when needed.
    fn play(&mut self, track: Track) -> Task<Message> {
        self.play_with_end_reason(track, 2)
    }

    fn play_with_end_reason(&mut self, track: Track, end_reason_type: u8) -> Task<Message> {
        // Any explicit play action supersedes a startup restore.
        self.cancel_restore();
        let end_reason_type = if self.transport == Transport::Ended {
            7
        } else {
            end_reason_type
        };
        let end = self.finish_activity(end_reason_type);
        self.prune_station_history();
        let task = self.play_inner(track);
        Task::batch([end, task])
    }

    /// Makes `track` the current one, with its picture and its words.
    fn show_song(&mut self, track: &Track) -> Task<Message> {
        self.now = Some(track.clone());
        self.turned_back = std::mem::take(&mut self.turning_back);
        self.position_ms = 0;
        self.duration_ms = track.duration_ms;
        self.path = PathReport::empty();
        let art = self.load_artwork(track.artwork.as_ref());
        // `hasLyrics` is often missing on library songs, so every Apple song
        // is tried: Apple answers 404 when there really are none.
        self.lyrics.clear();
        self.lyrics_provider = None;
        self.lyrics_error = None;
        self.lyrics_missing = false;
        let lyrics = self.update(Message::LoadLyrics(track.id.0.clone()));
        Task::batch([art, lyrics])
    }

    fn play_inner(&mut self, track: Track) -> Task<Message> {
        self.forget_transition();
        let shown = self.show_song(&track);
        if let Some(row) = am_catalog::local_row(track.id.as_str()) {
            // The previous engine deck may still be marked Playing after it
            // ended. Mark the new load so the UI cannot remain stuck.
            self.transport = Transport::Playing;
            let catalog = self.services.catalog.clone_refs();
            let load = Task::perform(
                async move { catalog.local_path(row).await.map_err(|e| e.to_string()) },
                move |result| match result {
                    Ok(path) => Message::LocalPathReady {
                        track: Box::new(track.clone()),
                        path,
                    },
                    Err(error) => Message::TrackFailed {
                        track: Box::new(track.clone()),
                        error,
                    },
                },
            );
            return Task::batch([shown, load]);
        }
        if self.is_downloaded(&track.id.0) {
            self.transport = Transport::Playing;
            let catalog = self.services.catalog.clone_refs();
            let id = track.id.0.clone();
            let load = Task::perform(
                async move {
                    match catalog.offline_path(&id).await {
                        Ok(Some(path)) => Ok(path),
                        Ok(None) => Err(fill("Download no longer available for {0}", &[&id])),
                        Err(error) => Err(error.to_string()),
                    }
                },
                move |result| match result {
                    Ok(path) => Message::LocalPathReady {
                        track: Box::new(track.clone()),
                        path,
                    },
                    Err(error) => Message::TrackFailed {
                        track: Box::new(track.clone()),
                        error,
                    },
                },
            );
            return Task::batch([shown, load]);
        }
        if track.id.as_str().starts_with("spotify:track:") {
            let catalog = self.services.catalog.clone_refs();
            let slot = SourceSlot::new();
            let slot_in = slot.clone();
            self.transport = Transport::Playing;
            let load = Task::perform(
                async move {
                    match catalog.spotify_track_source(&track).await {
                        Ok(source) => {
                            slot_in.put(source);
                            Message::TrackReady {
                                track: Box::new(track),
                                source: slot,
                            }
                        }
                        Err(error) => Message::TrackFailed {
                            track: Box::new(track),
                            error: error.to_string(),
                        },
                    }
                },
                |message| message,
            );
            return Task::batch([shown, load]);
        }
        let apple = self.services.apple.read().clone();
        let keys = self.services.key_source.clone();
        let ram_cache = self.services.ram_cache.clone();
        let Some(apple) = apple else {
            if self
                .pending_restore
                .as_ref()
                .is_some_and(|pending| pending.track_id == track.id.0)
            {
                if let Some(pending) = self.pending_restore.as_mut() {
                    pending.started = false;
                }
                self.status = Some(tr("Waiting for Apple Music to resume…").into());
            } else {
                self.error = Some(tr("Apple Music is not connected").into());
            }
            return shown;
        };
        // As above, do not wait for an event the engine may suppress because
        // its internal transport is already Playing.
        self.transport = Transport::Playing;
        let slot = SourceSlot::new();
        let slot_in = slot.clone();
        let format = self.config().apple_music.format;
        let load = Task::perform(
            async move {
                let source = am_applemusic::AppleTrackSource::open(
                    &apple,
                    track.id.as_str(),
                    keys.clone(),
                    None,
                    format,
                    None,
                    Some(ram_cache),
                )
                .await;
                match source {
                    Ok(source) => {
                        slot_in.put(Box::new(source));
                        Message::TrackReady {
                            track: Box::new(track),
                            source: slot,
                        }
                    }
                    Err(e) => Message::TrackFailed {
                        track: Box::new(track),
                        error: e.to_string(),
                    },
                }
            },
            |message| message,
        );
        Task::batch([shown, load])
    }

    /// Resolves the real quality of `ids` in the background, a few at a time.
    ///
    /// Search results start with no measured quality: badges only appear once Apple's
    /// manifest has actually been read, never from a guess.
    fn probe_qualities(&mut self, ids: Vec<String>) -> Task<Message> {
        let Some(client) = self.services.apple.read().clone() else {
            return Task::none();
        };
        let pending: Vec<String> = ids
            .into_iter()
            .filter(|id| !self.quality_hint.contains_key(id))
            .collect();
        if pending.is_empty() {
            return Task::none();
        }
        let concurrency = 6;
        Task::perform(
            async move {
                use futures_util::stream::StreamExt;
                let results = futures_util::stream::iter(pending.into_iter().map(move |id| {
                    let client = client.clone();
                    async move {
                        let qualities = am_applemusic::account::available_qualities(&client, &id)
                            .await
                            .unwrap_or_default();
                        (id, QualityTier::from_source(qualities.first()))
                    }
                }))
                .buffer_unordered(concurrency)
                .collect::<Vec<_>>()
                .await;
                results
            },
            Message::QualitiesLoaded,
        )
    }

    /// Starts loading artwork in the background; already-cached urls are skipped.
    fn load_artwork(&mut self, artwork: Option<&Artwork>) -> Task<Message> {
        let Some(artwork) = artwork else {
            return Task::none();
        };
        let url = artwork.sized(ARTWORK_DETAIL_SIZE);
        let key = artwork_cache_key(&url);
        if self.artwork_loaded.contains(&key) || self.artwork_pending.contains(&key) {
            return Task::none();
        }
        self.artwork_pending.insert(key.clone());
        let client = self.services.artwork_http.clone();
        let dir = self.services.paths.artwork_cache.clone();
        Task::perform(download_artwork(client, dir, url, key), |(url, bytes)| {
            Message::ArtworkLoaded { url, bytes }
        })
    }

    /// Loads many thumbnails at once after a search or a playlist refresh.
    fn prefetch_artworks(&mut self, artworks: Vec<Artwork>) -> Task<Message> {
        let mut unique = HashSet::new();
        let urls: Vec<(String, String)> = artworks
            .iter()
            .map(|artwork| {
                let url = artwork.sized(ARTWORK_THUMBNAIL_SIZE);
                let key = artwork_cache_key(&url);
                (url, key)
            })
            .filter(|(_, key)| {
                !self.artwork_loaded.contains(key)
                    && !self.artwork_pending.contains(key)
                    && unique.insert(key.clone())
            })
            .collect();
        if urls.is_empty() {
            return Task::none();
        }
        self.artwork_pending
            .extend(urls.iter().map(|(_, key)| key.clone()));
        let client = self.services.artwork_http.clone();
        let dir = self.services.paths.artwork_cache.clone();
        use futures_util::StreamExt;
        let downloads = futures_util::stream::iter(urls.into_iter().map(move |(url, key)| {
            let client = client.clone();
            download_artwork(client, dir.clone(), url, key)
        }))
        .buffer_unordered(ARTWORK_DOWNLOAD_CONCURRENCY)
        .map(|(url, bytes)| Message::ArtworkLoaded { url, bytes });
        Task::stream(downloads)
    }

    /// Takes the library as answering, for tests of the player without one.
    #[doc(hidden)]
    pub fn trust_library(&mut self) {
        self.library_link = LibraryLink::Ready;
    }

    /// Sends a message through the real update loop, for tests and automation.
    pub fn dispatch(&mut self, message: Message) -> Task<Message> {
        self.update(message)
    }

    /// Current position in milliseconds (scrub cursor included).
    pub fn position(&self) -> u64 {
        self.position_ms()
    }

    /// Position of the current track in the queue, for tests.
    /// The whole queue, the songs already played included.
    pub fn queued(&self) -> &[Track] {
        &self.queue
    }

    /// Counts the sources that continued the queue: answers carry it.
    pub fn continuation(&self) -> u64 {
        self.station_generation
    }

    pub fn queue_index(&self) -> usize {
        self.queue_index
    }

    /// The track the UI considers current, for tests.
    pub fn now_playing(&self) -> Option<&Track> {
        self.now.as_ref()
    }

    /// The error shown to the user, for tests.
    pub fn error_message(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Transport state, for tests.
    pub fn transport_state(&self) -> Transport {
        self.transport
    }
}

/// Fetches one image without allowing a stalled CDN connection to occupy a worker
/// forever. `url` is the possibly signed HTTP address; `cache_key` is stable
/// across signatures. Failures leave the placeholder in place and are retried
/// on the next explicit load instead of poisoning the cache.
async fn download_artwork(
    client: reqwest::Client,
    dir: PathBuf,
    url: String,
    cache_key: String,
) -> (String, Vec<u8>) {
    // The cover of a local track.
    if let Some(path) = url.strip_prefix("file:") {
        let bytes = tokio::fs::read(path).await.unwrap_or_default();
        return (cache_key, bytes);
    }
    if let Some(bytes) = artwork_disk::read(&dir, &cache_key).await {
        return (cache_key, bytes);
    }
    // Cache written by older versions used the complete signed URL. Reuse
    // that entry when the session still has the same URL, then migrate it.
    if cache_key != url {
        if let Some(bytes) = artwork_disk::read(&dir, &url).await {
            artwork_disk::write(&dir, &cache_key, &bytes).await;
            return (cache_key, bytes);
        }
    }
    let result = tokio::time::timeout(ARTWORK_DOWNLOAD_TIMEOUT, async {
        let response = client.get(&url).send().await?.error_for_status()?;
        response.bytes().await
    })
    .await;
    let bytes = match result {
        Ok(Ok(bytes)) => bytes.to_vec(),
        Ok(Err(error)) => {
            tracing::debug!(%url, error = %am_core::error_chain(&error), "artwork download failed");
            Vec::new()
        }
        Err(_) => {
            tracing::debug!(%url, "artwork download timed out");
            Vec::new()
        }
    };
    if !bytes.is_empty() {
        artwork_disk::write(&dir, &cache_key, &bytes).await;
    }
    (cache_key, bytes)
}

/// Merges the two library sources without duplicating a local/cloud twin.
fn merge_library_tracks(local: &[Track], account: &[Track]) -> Vec<Track> {
    let mut tracks = local.to_vec();
    for track in account {
        if !tracks
            .iter()
            .any(|existing| App::same_song(existing, track))
        {
            tracks.push(track.clone());
        }
    }
    tracks
}

/// The ids of the songs of this computer that the account has too.
fn shared_songs(local: &[Track], account: &[Track]) -> std::collections::HashSet<String> {
    local
        .iter()
        .filter(|track| account.iter().any(|other| App::same_song(track, other)))
        .map(|track| track.id.0.clone())
        .collect()
}

/// Rounds a float millisecond value into `u64`.
fn f32_to_ms(value: f32) -> u64 {
    value.max(0.0).round() as u64
}

async fn sync_account(
    catalog: Catalog,
    data_dir: PathBuf,
    open_playlist: Option<String>,
    include_library: bool,
    include_favourites: bool,
    include_pins: bool,
    open_playlist_edit_generation: u64,
) -> Result<AccountSyncSnapshot, String> {
    let playlists = catalog
        .library_playlists(100)
        .await
        .map_err(|e| e.to_string())?;
    let pins = if !include_pins {
        // An error leaves the pins as they are (see `apply_account_sync`).
        Err(String::new())
    } else {
        match catalog.apple_pins_native(&data_dir).await {
            Ok(pins) => Ok(pins),
            Err(error) => {
                tracing::warn!(%error, "DAAP pin list failed during account sync; using REST fallback");
                match catalog.apple_pins().await {
                    Ok(pins) => Ok(pins),
                    Err(fallback) => Err(format!("{error}; REST fallback: {fallback}")),
                }
            }
        }
    };
    let song_pins = if include_pins {
        Some(
            catalog
                .pinned_library_songs()
                .await
                .map_err(|error| error.to_string()),
        )
    } else {
        None
    };
    // The complete library is expensive (several pages), so it is requested
    // only while a screen that displays it is open.
    let library = if include_library || include_favourites {
        Some(
            catalog
                .apple_library_songs()
                .await
                .map_err(|e| e.to_string()),
        )
    } else {
        None
    };
    let favourites = if include_favourites {
        let tracks = library.as_ref().and_then(|library| library.as_deref().ok());
        Some(
            catalog
                .apple_favourites(tracks)
                .await
                .map_err(|e| e.to_string()),
        )
    } else {
        None
    };
    let open_playlist = match open_playlist {
        Some(id) => {
            let result = catalog
                .apple_playlist_first_page(&id)
                .await
                .map_err(|e| e.to_string());
            Some(AccountPlaylistSnapshot { id, result })
        }
        None => None,
    };
    Ok(AccountSyncSnapshot {
        playlists,
        pins,
        song_pins,
        library,
        favourites,
        open_playlist,
        open_playlist_edit_generation,
    })
}

async fn load_library(catalog: Catalog, db: am_db::Db, covers_dir: PathBuf) -> LibrarySnapshot {
    if let Ok(rows) = db.list_local_tracks().await {
        for row in rows {
            if matches!(db.embedded_cover(&row.path).await, Ok(Some(_))) {
                continue;
            }
            if let Err(error) =
                am_local::cache_embedded_cover(&db, &covers_dir, std::path::Path::new(&row.path))
                    .await
            {
                tracing::debug!(track = %row.path, %error, "local artwork refresh failed");
            }
        }
    }
    let tracks = catalog.local_tracks().await.unwrap_or_default();
    let albums = catalog.local_albums().await.unwrap_or_default();
    let artists = catalog.local_artists().await.unwrap_or_default();
    LibrarySnapshot {
        tracks: tracks.clone(),
        local_tracks: tracks,
        account_tracks: Vec::new(),
        albums,
        artists,
        playlists: Vec::new(),
        local_folders: db.folders().await.unwrap_or_default(),
    }
}

/// Starts the rust-glass UI. `services` is shared with the app shell.
pub use links::open_from_outside;

/// Opens the window, on `link` when there is one.
pub fn run(services: Arc<Services>, link: Option<String>) -> Result<(), String> {
    glass::run(services, link)
}

// Accessors used by the glass frontend.
#[allow(dead_code)]
impl App {
    pub(crate) fn screen(&self) -> &Screen {
        &self.screen
    }

    pub(crate) fn library(&self) -> &LibrarySnapshot {
        &self.library
    }

    pub(crate) fn stations(&self) -> &[crate::stations::StationDefinition] {
        &self.stations
    }

    pub(crate) fn is_downloaded(&self, id: &str) -> bool {
        self.download_records.iter().any(|record| {
            record.apple_id == id
                && record.status == am_db::DownloadStatus::Completed
                && std::path::Path::new(&record.path).is_file()
        })
    }

    pub(crate) fn download_removing(&self, id: &str) -> bool {
        self.download_removing.contains(id)
    }

    pub(crate) fn download_pending(&self, id: &str) -> bool {
        self.download_pending.contains(id)
            || self
                .playlist_download
                .as_ref()
                .is_some_and(|state| state.current.as_deref() == Some(id))
    }

    /// Whether a pin operation is still running for this playlist.
    pub(crate) fn pin_operation_pending(&self, id: &str) -> bool {
        self.pin_pending.contains(id)
    }

    pub(crate) fn local_quality_known(&self, id: &str) -> bool {
        self.local_quality.contains_key(id)
    }

    /// The audio badge shown beside a track. A local file is labelled only
    /// after its decoder has measured the actual file; an advertised catalog
    /// badge is never enough for a local row.
    pub(crate) fn audio_badge(&self, track: &Track) -> Option<am_core::AudioBadge> {
        if am_catalog::is_local(&track.id.0) {
            return match self.local_quality.get(&track.id.0) {
                Some(QualityTier::Lossless) => Some(am_core::AudioBadge::Lossless),
                Some(QualityTier::HiResLossless) => Some(am_core::AudioBadge::HiResLossless),
                _ => None,
            };
        }
        track.info.audio.or(match track.tier() {
            QualityTier::Lossless => Some(am_core::AudioBadge::Lossless),
            QualityTier::HiResLossless => Some(am_core::AudioBadge::HiResLossless),
            _ => None,
        })
    }

    /// Queues an animated rust-glass notification.
    pub(crate) fn notify(&mut self, icon: Icon, text: impl Into<String>) {
        self.notifications.push((Some(icon), text.into()));
    }

    /// Shows the last status as a notification, unless one says it already.
    /// What is still going on (it ends in "…") has signs of its own.
    pub(crate) fn announce_status(&mut self) {
        let Some(status) = self.status.take() else {
            return;
        };
        let told = self.notifications.iter().any(|(_, text)| *text == status);
        if !told && !status.ends_with('…') {
            self.notifications.push((None, status));
        }
    }

    /// Without an account the sign-in is on screen: what could not be loaded
    /// behind it for that reason is not worth a notice.
    pub(crate) fn hush_missing_account(&mut self) {
        if self.services.apple.read().is_some() {
            return;
        }
        let reasons = [
            am_catalog::CatalogError::NotConnected.to_string(),
            tr("Apple Music is not connected").to_string(),
        ];
        let expected = |text: &str| reasons.iter().any(|reason| text.contains(reason));
        self.error.take_if(|error| expected(error));
        self.status.take_if(|status| expected(status));
        self.notifications.retain(|(_, text)| !expected(text));
    }

    pub(crate) fn take_notifications(&mut self) -> Vec<Notification> {
        std::mem::take(&mut self.notifications)
    }

    pub(crate) fn notification_count(&self) -> usize {
        self.notifications.len()
    }

    /// Whether a song of this computer is on the account too.
    pub(crate) fn is_shared(&self, id: &str) -> bool {
        self.shared_songs.contains(id)
    }

    /// Whether a song of this computer can be sent to the account.
    pub(crate) fn can_share(&self, id: &str) -> bool {
        am_catalog::is_local(id)
            && self.services.apple.read().is_some()
            && !self.is_shared(id)
            && !matches!(self.uploads.get(id), Some(UploadPhase::Running))
    }

    /// The activity badge a row of `id` shows now, if any.
    pub(crate) fn upload_badge(&self, id: &str) -> Option<widgets::UploadBadge> {
        if self.removal_pending.contains(id) {
            return Some(widgets::UploadBadge::Uploading);
        }
        match self.uploads.get(id)? {
            UploadPhase::Running => Some(widgets::UploadBadge::Uploading),
            UploadPhase::Done(at) => {
                let fresh = at.elapsed() < std::time::Duration::from_secs(5);
                fresh.then_some(widgets::UploadBadge::Done)
            }
        }
    }

    pub(crate) fn results(&self) -> Option<&SearchResults> {
        self.results.as_ref()
    }

    pub(crate) fn detail(&self) -> (&str, &[Track]) {
        (&self.detail_title, &self.detail_tracks)
    }

    pub(crate) fn now(&self) -> Option<&Track> {
        self.now.as_ref()
    }

    pub(crate) fn transport(&self) -> Transport {
        self.transport
    }

    pub(crate) fn position_ms(&self) -> u64 {
        self.scrubbing.map(f32_to_ms).unwrap_or(self.position_ms)
    }

    /// The radio is on instead of a song.
    pub(crate) fn on_radio(&self) -> bool {
        let now = self.now.as_ref();
        now.is_some_and(|track| am_applemusic::radio::is_radio(track.id.as_str()))
    }

    /// What plays has neither a length nor a point to go back to.
    pub(crate) fn on_air(&self) -> bool {
        self.on_radio()
            && self
                .now
                .as_ref()
                .is_some_and(|track| track.album == home::ON_AIR)
    }

    pub(crate) fn duration_ms(&self) -> Option<u64> {
        self.duration_ms
            .or(self.now.as_ref().and_then(|t| t.duration_ms))
    }

    pub(crate) fn volume(&self) -> f32 {
        self.volume
    }

    pub(crate) fn shuffle(&self) -> bool {
        self.shuffle
    }

    pub(crate) fn repeat(&self) -> Repeat {
        self.repeat
    }

    pub(crate) fn appearance(&self) -> Appearance {
        if self.services.config.lock().ui.follow_system_theme {
            Appearance::System
        } else if self.dark {
            Appearance::Dark
        } else {
            Appearance::Light
        }
    }

    /// Picks up a change of the system theme while the app is open.
    fn follow_system_theme(&mut self) {
        if self.theme_checked.elapsed() < THEME_CHECK_INTERVAL {
            return;
        }
        self.theme_checked = Instant::now();
        let mut config = self.services.config.lock();
        if !config.ui.follow_system_theme {
            return;
        }
        if let Some(dark) = system_theme::prefers_dark() {
            self.dark = dark;
            config.ui.dark = dark;
        }
    }

    pub(crate) fn dark(&self) -> bool {
        self.dark
    }

    pub(crate) fn path(&self) -> &PathReport {
        &self.path
    }

    pub(crate) fn devices(&self) -> &[DeviceInfo] {
        &self.devices
    }

    /// Whether the current song has lyrics to show.
    pub(crate) fn lyrics_available(&self) -> bool {
        !self.lyrics_missing && self.now.is_some()
    }

    pub(crate) fn lyrics(&self) -> &[am_applemusic::lyrics::LyricLine] {
        &self.lyrics
    }

    pub(crate) fn lyrics_provider(&self) -> Option<&str> {
        self.lyrics_provider.as_deref()
    }

    pub(crate) fn lyrics_error(&self) -> Option<&str> {
        self.lyrics_error.as_deref()
    }

    pub(crate) fn can_go_back(&self) -> bool {
        !self.history.is_empty()
    }

    /// The cover of the open album or playlist. Without one of its own, that
    /// of its first song that has one.
    pub(crate) fn page_artwork(&self) -> Option<&Artwork> {
        if let Screen::Artist(name) = &self.screen {
            if let Some(page) = self.artists.pages.get(name) {
                return page.portrait.as_ref();
            }
        }
        self.detail_artwork
            .as_ref()
            .or_else(|| self.detail_tracks.iter().find_map(|t| t.artwork.as_ref()))
    }

    pub(crate) fn queue(&self) -> &[Track] {
        &self.queue
    }

    /// Tells one connected account from the next; 0 without one.
    fn connected_client(&self) -> usize {
        let client = self.services.apple.read();
        client
            .as_ref()
            .map_or(0, |client| Arc::as_ptr(client) as usize)
    }

    /// The picture of the account, if it has one.
    pub(crate) fn avatar(&self) -> Option<&Artwork> {
        self.profile.as_ref()?.picture.as_ref()
    }

    pub(crate) fn links_for(&self, track: &Track) -> Option<&am_applemusic::client::SongLinks> {
        self.track_links.get(&track.id.0)
    }

    pub(crate) fn search_term(&self) -> &str {
        &self.search
    }

    pub(crate) fn config(&self) -> Config {
        self.services.config.lock().clone()
    }

    pub(crate) fn platform(&self) -> &PlatformInfo {
        &self.services.platform
    }

    pub(crate) fn progress(&self) -> Option<(u64, Option<u64>)> {
        self.progress
    }

    pub(crate) fn account_busy(&self) -> bool {
        self.account_busy
    }

    pub(crate) fn account_note(&self) -> Option<&str> {
        self.account_note.as_deref()
    }

    pub(crate) fn connected(&self) -> bool {
        self.services.apple.read().is_some() && self.services.session.load().is_some()
    }
}

/// Builds the sign-in client the way the CLI does: device state, store device, store
/// session fallback, and a developer token as the assertion for the music token.
async fn login_client(
    email: String,
    password: String,
    data_dir: std::path::PathBuf,
    storefront: am_core::Storefront,
    language: String,
) -> Result<am_auth::SignIn, String> {
    let report = am_auth::provision::ensure_device_state(&data_dir)
        .await
        .map_err(|error| fill("device preparation failed: {0}", &[&error]))?;
    if report.windows_provisioned || report.store_provisioned {
        tracing::info!(
            windows = report.windows_provisioned,
            store = report.store_provisioned,
            "ADI profiles prepared"
        );
    }
    let state = std::fs::read_to_string(data_dir.join("auth_device.json"))
        .map_err(|_| "the device state is missing".to_string())?;
    let device = am_auth::adi::State::from_json(&state).map_err(|e| e.to_string())?;
    let mut sign_in = am_auth::SignIn::new(email, password)
        .map_err(|e| e.to_string())?
        .with_device(device);
    if let Ok(text) = std::fs::read_to_string(data_dir.join("store_device.json")) {
        if let Ok(store) = am_auth::adi::State::from_json(&text) {
            sign_in = sign_in.with_store_device(store);
        }
    }
    let saved = am_applemusic::SessionStore::new(data_dir.join("session.json")).load();
    if let Some(store_session) = saved.and_then(|session| session.store) {
        sign_in = sign_in.with_store_session(store_session);
    }
    let client_config = am_applemusic::ClientConfig {
        storefront,
        language,
        ..Default::default()
    };
    if let Ok(client) = am_applemusic::AppleClient::new(client_config) {
        let _ = client.sign_in().await;
        let assertion = client.credentials().developer_token;
        if !assertion.is_empty() {
            sign_in = sign_in.with_assertion(assertion);
        }
    }
    Ok(sign_in)
}

#[cfg(test)]
mod account_sync_tests {
    use super::*;

    fn track(id: &str, title: &str, duration_ms: u64) -> Track {
        Track {
            id: am_core::Id::new(id),
            title: title.into(),
            artist: "Artist".into(),
            album: "Album".into(),
            album_id: None,
            artist_id: None,
            artwork: None,
            duration_ms: Some(duration_ms),
            disc_number: None,
            track_number: None,
            qualities: Vec::new(),
            has_lyrics: false,
            is_favourite: false,
            info: Default::default(),
        }
    }

    #[test]
    fn cloud_refresh_keeps_the_local_twin_and_adds_new_cloud_rows() {
        let local = track("local:1", "Song", 1_000);
        let cloud_twin = track("i.cloud", "Song", 1_000);
        let new_cloud = track("i.other", "Other", 2_000);
        let merged = merge_library_tracks(&[local], &[cloud_twin, new_cloud.clone()]);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].id.0, "local:1");
        let only_here = track("local:2", "Mine", 3_000);
        let local = [track("local:1", "Song", 1_000), only_here];
        let shared = super::shared_songs(&local, &[track("i.cloud", "Song", 1_000)]);
        assert!(shared.contains("local:1") && shared.len() == 1);
        assert_eq!(merged[1].id, new_cloud.id);
    }

    #[test]
    fn different_durations_are_not_treated_as_the_same_song() {
        let local = track("local:1", "Song", 1_000);
        let different = track("i.other", "Song", 5_000);
        let merged = merge_library_tracks(&[local], std::slice::from_ref(&different));
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[1].id, different.id);
    }
}

#[cfg(test)]
mod artwork_cache_tests {
    use super::{artwork_cache_key, artwork_disk, download_artwork};

    #[test]
    fn signed_blobstore_urls_share_a_stable_key() {
        let first = "https://store-033.blobstore.apple.com/sq-mq-us-033-000002/f8/93/0e/f8930ef7-8364-7e9f-c3ea-ef142c546bfa/image?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Date=20261220T120000Z&X-Amz-SignedHeaders=host&X-Amz-Expires=300&X-Amz-Credential=first&X-Amz-Signature=one";
        let second = "https://store-033.blobstore.apple.com/sq-mq-us-033-000002/f8/93/0e/f8930ef7-8364-7e9f-c3ea-ef142c546bfa/image?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Date=20261220T120100Z&X-Amz-SignedHeaders=host&X-Amz-Expires=300&X-Amz-Credential=second&X-Amz-Signature=two";
        let key = artwork_cache_key(first);
        assert_eq!(key, artwork_cache_key(second));
        assert!(key.ends_with("/image"), "{key}");
        assert!(!key.contains("X-Amz"), "{key}");
    }

    #[test]
    fn ordinary_urls_and_unsigned_blobstore_urls_are_unchanged() {
        let ordinary = "https://is1-ssl.mzstatic.com/image/thumb/a.jpg/256x256bb.jpg?l=it-IT";
        assert_eq!(artwork_cache_key(ordinary), ordinary);
        let unsigned = "https://store-033.blobstore.apple.com/sq/image?version=2";
        assert_eq!(artwork_cache_key(unsigned), unsigned);
    }

    #[tokio::test]
    async fn old_signed_cache_entry_is_migrated() {
        let dir =
            std::env::temp_dir().join(format!("am-ui-artwork-migration-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("test directory");
        let old_url = "http://127.0.0.1:9/image?X-Amz-Signature=old";
        artwork_disk::write(&dir, old_url, b"cached").await;
        let (key, bytes) = download_artwork(
            reqwest::Client::new(),
            dir.clone(),
            old_url.into(),
            "stable-key".into(),
        )
        .await;
        assert_eq!(key, "stable-key");
        assert_eq!(bytes, b"cached");
        assert_eq!(
            artwork_disk::read(&dir, "stable-key").await,
            Some(b"cached".to_vec())
        );
        std::fs::remove_dir_all(dir).expect("clean up");
    }

    #[tokio::test]
    async fn a_song_that_starts_behind_the_sign_in_is_paused() {
        use am_audio::{Event, Transport};
        let services = crate::glass::preview_tests::services().await;
        let (mut app, _) = crate::App::new(services.clone());
        app.library_link = crate::LibraryLink::SignInNeeded;
        drop(app.apply_engine_event(Event::TransportChanged(Transport::Playing)));
        let limit = std::time::Duration::from_secs(5);
        let paused = Event::TransportChanged(Transport::Paused);
        let events = services.events.lock();
        while events.recv_timeout(limit).expect("the engine pauses") != paused {}
        drop(events);
        services.engine.shutdown();
    }

    #[test]
    fn only_a_library_that_never_answered_or_refuses_closes_the_app() {
        use crate::LibraryLink;
        assert!(!LibraryLink::Checking.blocked() && !LibraryLink::Ready.blocked());
        assert_eq!(
            LibraryLink::Checking.failed(false, false),
            LibraryLink::Unreachable
        );
        assert_eq!(LibraryLink::Ready.failed(false, true), LibraryLink::Ready);
        // Overloaded servers are waited for with the app open, but not forever.
        let mut link = LibraryLink::Checking;
        for _ in 0..crate::LINK_TRIES {
            link = link.failed(false, true);
            assert!(!link.blocked());
        }
        assert_eq!(link.failed(false, true), LibraryLink::Unreachable);
        for link in [LibraryLink::Checking, LibraryLink::Ready] {
            assert_eq!(link.failed(true, false), LibraryLink::SignInNeeded);
            assert!(link.failed(true, false).blocked());
        }
    }

    #[test]
    fn non_signature_blobstore_query_is_retained() {
        let url = "https://store-033.blobstore.apple.com/sq/image?version=2&X-Amz-Date=20261220T120000Z&X-Amz-Signature=abc";
        let key = artwork_cache_key(url);
        assert!(key.contains("version=2"), "{key}");
        assert!(!key.contains("X-Amz"), "{key}");
    }
}
