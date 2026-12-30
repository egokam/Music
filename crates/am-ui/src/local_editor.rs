//! The form that adds a local file to the library with fields chosen by hand.
//! Once there, it is corrected in the Properties window like any other song.

use crate::lang::{fill, tr};
use std::path::{Path, PathBuf};

use am_local::CustomTrack;
use rust_glass::icon::Icon;

use crate::pictures::{self, IMAGES};
use crate::{App, Message, Screen, Task};

pub(crate) const AUDIO: [&str; 9] = [
    "flac", "m4a", "alac", "mp3", "aac", "wav", "aiff", "ogg", "opus",
];

/// What is typed in the form.
#[derive(Debug, Clone, Default)]
pub struct LocalEditor {
    pub audio: String,
    /// A newly chosen cover; empty keeps the current or embedded one.
    pub cover: String,
    /// The cover it has without a new one, only to be shown.
    pub picture: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    pub composer: String,
    pub genre: String,
    pub year: String,
    pub track_number: String,
    pub disc_number: String,
    pub comment: String,
}

#[derive(Debug, Clone, Copy)]
pub enum Field {
    Audio,
    Title,
    Artist,
    Album,
    AlbumArtist,
    Composer,
    Genre,
    Year,
    TrackNumber,
    DiscNumber,
    Comment,
}

impl LocalEditor {
    pub(crate) fn get(&self, field: Field) -> &str {
        match field {
            Field::Audio => &self.audio,
            Field::Title => &self.title,
            Field::Artist => &self.artist,
            Field::Album => &self.album,
            Field::AlbumArtist => &self.album_artist,
            Field::Composer => &self.composer,
            Field::Genre => &self.genre,
            Field::Year => &self.year,
            Field::TrackNumber => &self.track_number,
            Field::DiscNumber => &self.disc_number,
            Field::Comment => &self.comment,
        }
    }

    fn set(&mut self, field: Field, value: String) {
        *match field {
            Field::Audio => &mut self.audio,
            Field::Title => &mut self.title,
            Field::Artist => &mut self.artist,
            Field::Album => &mut self.album,
            Field::AlbumArtist => &mut self.album_artist,
            Field::Composer => &mut self.composer,
            Field::Genre => &mut self.genre,
            Field::Year => &mut self.year,
            Field::TrackNumber => &mut self.track_number,
            Field::DiscNumber => &mut self.disc_number,
            Field::Comment => &mut self.comment,
        } = value;
    }

    fn from_track(track: CustomTrack, picture: Option<String>) -> Self {
        let number = |n: Option<u32>| n.map(|n| n.to_string()).unwrap_or_default();
        Self {
            audio: track.audio.display().to_string(),
            cover: String::new(),
            picture: picture.unwrap_or_default(),
            title: track.title,
            artist: track.artist,
            album: track.album,
            album_artist: track.album_artist,
            composer: track.composer,
            genre: track.genre,
            year: number(track.year),
            track_number: number(track.track_number),
            disc_number: number(track.disc_number),
            comment: track.comment,
        }
    }

    fn to_track(&self) -> Result<CustomTrack, String> {
        let number = |value: &str, label: &str| {
            let value = value.trim();
            if value.is_empty() {
                return Ok(None);
            }
            value
                .parse::<u32>()
                .map(Some)
                .map_err(|_| fill("{0}: numbers only", &[&label]))
        };
        let audio = unquoted(&self.audio);
        if audio.is_empty() {
            return Err(tr("Choose an audio file").into());
        }
        let cover = unquoted(&self.cover);
        Ok(CustomTrack {
            audio: PathBuf::from(audio),
            cover: (!cover.is_empty()).then(|| PathBuf::from(cover)),
            title: self.title.clone(),
            artist: self.artist.clone(),
            album: self.album.clone(),
            album_artist: self.album_artist.clone(),
            composer: self.composer.clone(),
            genre: self.genre.clone(),
            comment: self.comment.clone(),
            year: number(&self.year, tr("Year"))?,
            track_number: number(&self.track_number, tr("Track number"))?,
            disc_number: number(&self.disc_number, tr("Disc number"))?,
        })
    }
}

/// Explorer's "copy as path" wraps the path in quotes.
fn unquoted(path: &str) -> &str {
    path.trim().trim_matches('"')
}

pub(crate) fn has_extension(path: &Path, list: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| list.contains(&e.to_ascii_lowercase().as_str()))
}

#[derive(Debug, Clone)]
pub enum EditorMessage {
    Changed(Field, String),
    BrowseAudio,
    BrowseCover,
    /// Takes the picture that was copied.
    PasteCover,
    PickedAudio(Option<PathBuf>),
    /// The chosen cover, ready to be used; an empty path takes it away.
    CoverReady(Option<Result<String, String>>),
    /// Starts again from the choice of the file.
    Clear,
    Dropped(PathBuf),
    Loaded(Result<Box<LocalEditor>, String>),
    /// Whether the song stays on this computer only.
    OnlyHere(bool),
    Save,
    /// Added, and whether the account has to receive it too.
    Saved(Result<bool, String>),
    Remove(i64),
}

impl App {
    pub(crate) fn update_local_editor(&mut self, message: EditorMessage) -> Task<Message> {
        match message {
            EditorMessage::Changed(field, value) => self.local_editor.set(field, value),
            EditorMessage::BrowseAudio => {
                return Task::perform(open(tr("Choose the song"), &AUDIO), |path| {
                    Message::Editor(EditorMessage::PickedAudio(path))
                });
            }
            EditorMessage::BrowseCover => {
                return Task::perform(self.choose_picture(), |picture| {
                    Message::Editor(EditorMessage::CoverReady(picture))
                });
            }
            EditorMessage::PasteCover => {
                return Task::perform(self.pasted_picture(), |picture| {
                    Message::Editor(EditorMessage::CoverReady(picture))
                });
            }
            EditorMessage::PickedAudio(None) | EditorMessage::CoverReady(None) => {}
            EditorMessage::PickedAudio(Some(path)) => return self.read_local_file(path),
            EditorMessage::CoverReady(Some(Ok(path))) => {
                self.local_editor.cover = path;
                self.error = None;
            }
            EditorMessage::CoverReady(Some(Err(error))) => self.error = Some(error),
            EditorMessage::Clear => {
                self.local_editor = LocalEditor::default();
                self.error = None;
            }
            EditorMessage::Dropped(path) => {
                if has_extension(&path, &AUDIO) {
                    let open = self.navigate(Screen::ImportTrack);
                    return Task::batch([open, self.read_local_file(path)]);
                }
                if self.screen == Screen::ImportTrack && has_extension(&path, &IMAGES) {
                    let covers = self.covers_dir();
                    return Task::perform(pictures::prepare(covers, path), |picture| {
                        Message::Editor(EditorMessage::CoverReady(Some(picture)))
                    });
                }
            }
            // The answer for a file that was changed or put away meanwhile.
            EditorMessage::Loaded(Ok(editor)) if editor.audio != self.local_editor.audio => {}
            EditorMessage::Loaded(Ok(editor)) => {
                // A cover chosen while the file was being read stays.
                let cover = std::mem::take(&mut self.local_editor.cover);
                self.local_editor = *editor;
                self.local_editor.cover = cover;
                self.error = None;
            }
            EditorMessage::Loaded(Err(error)) => {
                // A file that cannot be read cannot be added either.
                self.local_editor = LocalEditor::default();
                self.error = Some(error);
            }
            EditorMessage::OnlyHere(only) => self.add_only_here = only,
            EditorMessage::Save => {
                let form = match self.local_editor.to_track() {
                    Ok(form) => form,
                    Err(error) => {
                        self.error = Some(error);
                        return Task::none();
                    }
                };
                self.error = None;
                let db = self.services.catalog.db().clone();
                let covers = self.covers_dir();
                // Decided now: a later change of the choice is for the next one.
                let share = !self.add_only_here && self.services.apple.read().is_some();
                return Task::perform(
                    async move {
                        am_local::save_custom(&db, &covers, &form)
                            .await
                            .map(|_| share)
                            .map_err(|e| e.to_string())
                    },
                    |result| Message::Editor(EditorMessage::Saved(result)),
                );
            }
            EditorMessage::Saved(Ok(share)) => {
                let saved_path = self.local_editor.audio.clone();
                self.local_editor = LocalEditor::default();
                let status = if share {
                    tr("Song saved in the library")
                } else {
                    tr("Song saved only on this PC")
                }
                .to_string();
                self.status = Some(status.clone());
                self.notify(Icon::Check, status);
                let open = self.navigate(Screen::LocalSongs);
                if share && !saved_path.is_empty() {
                    let db = self.services.catalog.db().clone();
                    let catalog = self.services.catalog.clone_refs();
                    let find = Task::perform(
                        async move {
                            let rows = db.list_local_tracks().await.map_err(|e| e.to_string())?;
                            let row = rows
                                .into_iter()
                                .find(|r| r.path == saved_path)
                                .ok_or_else(|| tr("song not found").to_string())?;
                            let id = format!("local:{}", row.id);
                            let tracks = catalog.local_tracks().await.map_err(|e| e.to_string())?;
                            tracks
                                .into_iter()
                                .find(|t| t.id.0 == id)
                                .ok_or_else(|| tr("song not found").to_string())
                        },
                        |found| match found {
                            Ok(track) => Message::UploadToCloudThenAdd {
                                playlist: None,
                                track: Box::new(track),
                                front: false,
                                random: false,
                            },
                            Err(error) => Message::Scanned(Err(error)),
                        },
                    );
                    return Task::batch([open, Task::done(Message::RefreshLibrary), find]);
                }
                return Task::batch([open, Task::done(Message::RefreshLibrary)]);
            }
            EditorMessage::Saved(Err(error)) => self.error = Some(error),
            EditorMessage::Remove(row) => {
                let catalog = self.services.catalog.clone_refs();
                let db = catalog.db().clone();
                return Task::perform(
                    async move {
                        // The file itself stays where it is.
                        let path = catalog.local_path(row).await.map_err(|e| e.to_string())?;
                        db.delete_local_track(&path.display().to_string())
                            .await
                            .map_err(|e| e.to_string())?;
                        Ok(tr("Song removed from the library").to_string())
                    },
                    Message::Scanned,
                );
            }
        }
        Task::none()
    }

    fn read_local_file(&mut self, path: PathBuf) -> Task<Message> {
        self.local_editor.audio = path.display().to_string();
        let db = self.services.catalog.db().clone();
        let covers = self.covers_dir();
        Task::perform(
            async move {
                let track = am_local::load_custom(&db, &path).await;
                let track = track.map_err(|e| e.to_string())?;
                let info = db.custom_info(&path.display().to_string()).await;
                let picture = match info.ok().flatten().and_then(|info| info.cover) {
                    Some(cover) => Some(cover),
                    None => pictures::embedded(covers, path).await,
                };
                Ok(Box::new(LocalEditor::from_track(track, picture)))
            },
            |result| Message::Editor(EditorMessage::Loaded(result)),
        )
    }
}

impl App {
    pub(crate) fn covers_dir(&self) -> PathBuf {
        self.services.paths.data_dir.join("covers")
    }

    /// Makes a cover of the picture that was copied.
    pub(crate) fn pasted_picture(
        &self,
    ) -> impl std::future::Future<Output = Option<Result<String, String>>> + Send + 'static {
        let covers = self.covers_dir();
        async move { Some(pictures::pasted(covers).await) }
    }

    /// Asks for an image and makes a cover of it. `None` if none was chosen.
    pub(crate) fn choose_picture(
        &self,
    ) -> impl std::future::Future<Output = Option<Result<String, String>>> + Send + 'static {
        let covers = self.covers_dir();
        async move {
            let path = open(tr("Choose the cover"), &IMAGES).await?;
            Some(pictures::prepare(covers, path).await)
        }
    }
}

/// Asks the desktop for a file.
#[cfg(target_os = "linux")]
pub(crate) async fn open(
    title: &'static str,
    extensions: &'static [&'static str],
) -> Option<PathBuf> {
    // Some desktops tell capital letters apart.
    let mut names: Vec<String> = extensions.iter().map(|e| e.to_string()).collect();
    names.extend(extensions.iter().map(|e| e.to_uppercase()));
    let dialog = rfd::AsyncFileDialog::new()
        .set_title(title)
        .add_filter(tr("Supported files"), &names);
    Some(dialog.pick_file().await?.path().to_path_buf())
}

/// Asks the desktop for a folder.
#[cfg(target_os = "linux")]
pub(crate) async fn pick_folder(title: &'static str) -> Option<PathBuf> {
    let dialog = rfd::AsyncFileDialog::new().set_title(title);
    Some(dialog.pick_folder().await?.path().to_path_buf())
}

/// Asks the system for a file, away from the interface thread.
#[cfg(not(target_os = "linux"))]
pub(crate) async fn open(
    title: &'static str,
    extensions: &'static [&'static str],
) -> Option<PathBuf> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let _ = sender.send(open_dialog(title, extensions));
    });
    receiver.await.ok().flatten()
}

/// Asks the system for a folder, away from the interface thread.
#[cfg(not(target_os = "linux"))]
pub(crate) async fn pick_folder(title: &'static str) -> Option<PathBuf> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let _ = sender.send(folder_dialog(title));
    });
    receiver.await.ok().flatten()
}

#[cfg(windows)]
fn folder_dialog(title: &str) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Com::{
        CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED,
    };
    use windows_sys::Win32::UI::Shell::{
        SHBrowseForFolderW, SHGetPathFromIDListW, BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS,
        BROWSEINFOW,
    };

    let title: Vec<u16> = title.encode_utf16().chain([0]).collect();
    // The length the shell writes at most.
    let mut path = [0u16; 260];
    // SAFETY: the title and the path buffer outlive the calls, and the list the
    // shell returns is freed once, after its last use.
    let chosen = unsafe {
        let com = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let mut dialog: BROWSEINFOW = std::mem::zeroed();
        dialog.lpszTitle = title.as_ptr();
        dialog.ulFlags = BIF_NEWDIALOGSTYLE | BIF_RETURNONLYFSDIRS;
        let list = SHBrowseForFolderW(&dialog);
        let chosen = !list.is_null() && SHGetPathFromIDListW(list, path.as_mut_ptr()) != 0;
        if !list.is_null() {
            CoTaskMemFree(list as *const _);
        }
        if com >= 0 {
            CoUninitialize();
        }
        chosen
    };
    let length = path.iter().position(|&c| c == 0)?;
    chosen.then(|| std::ffi::OsString::from_wide(&path[..length]).into())
}

/// Elsewhere the path is typed.
#[cfg(not(any(windows, target_os = "linux")))]
fn folder_dialog(_title: &str) -> Option<PathBuf> {
    None
}

#[cfg(windows)]
fn open_dialog(title: &str, extensions: &[&str]) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED,
    };
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST,
        OPENFILENAMEW,
    };

    let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let pattern = extensions
        .iter()
        .map(|e| format!("*.{e}"))
        .collect::<Vec<_>>()
        .join(";");
    // Pairs of name and pattern, closed by an empty string.
    let filter = wide(&format!("{}\0{pattern}\0", tr("Supported files")));
    let title = wide(title);
    let mut file = vec![0u16; 32_768];

    // SAFETY: every pointer in the structure refers to a buffer that outlives
    // the call, and the file buffer's length is the one declared.
    unsafe {
        // The shell's extensions expect a single-threaded apartment.
        let com = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let mut dialog: OPENFILENAMEW = std::mem::zeroed();
        dialog.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
        dialog.lpstrFilter = filter.as_ptr();
        dialog.lpstrTitle = title.as_ptr();
        dialog.lpstrFile = file.as_mut_ptr();
        dialog.nMaxFile = file.len() as u32;
        dialog.Flags = OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
        let chosen = GetOpenFileNameW(&mut dialog) != 0;
        if com >= 0 {
            CoUninitialize();
        }
        if !chosen {
            return None;
        }
    }
    let length = file.iter().position(|&c| c == 0)?;
    Some(std::ffi::OsString::from_wide(&file[..length]).into())
}

/// Elsewhere the path is typed or the file is dropped on the window.
#[cfg(not(any(windows, target_os = "linux")))]
fn open_dialog(_title: &str, _extensions: &[&str]) -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_form_checks_numbers_and_strips_quotes() {
        let mut editor = LocalEditor {
            audio: "\"C:\\m\\a.mp3\"".into(),
            ..LocalEditor::default()
        };
        assert_eq!(
            editor.to_track().expect("form").audio,
            PathBuf::from("C:\\m\\a.mp3")
        );
        editor.year = "two thousand".into();
        assert!(editor.to_track().is_err());
    }
}
